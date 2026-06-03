// Copyright 2026, The Android Open Source Project
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! This module is responsible for spawning and managing the lifecycle of crosvm processes.

use super::utils::{shared_dir_for_user, uid_to_user_id};
use super::{CrosvmCommand, CrosvmConfig};
use anyhow::{Error, Result, bail};
use command_fds::CommandFdExt;
use libc::{_SC_CLK_TCK, sysconf};
use log::{debug, info, warn};
use regex::{Captures, Regex};
use shared_child::SharedChild;
use std::fs::read_to_string;
use std::io;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::{Command, ExitStatus};
use std::time::Instant;

const CROSVM_PATH: &str = "/apex/com.android.virt/bin/crosvm";
const CROSVM_MINIMAL_PATH: &str = "/apex/com.android.virt/bin/crosvm_minimal";
const CROSVM_VU_FS_PATH: &str = "/apex/com.android.virt/bin/crosvm_vu_fs";
const CROSVM_VU_SND_PATH: &str = "/apex/com.android.virt/bin/crosvm_vu_snd";

/// The exit status which crosvm returns when it has an error starting a VM.
pub const CROSVM_START_ERROR_STATUS: i32 = 1;
/// The exit status which crosvm returns when a VM requests a reboot.
pub const CROSVM_REBOOT_STATUS: i32 = 32;
/// The exit status which crosvm returns when it crashes due to an error.
pub const CROSVM_CRASH_STATUS: i32 = 33;
/// The exit status which crosvm returns when the guest panics.
pub const CROSVM_GUEST_PANIC_STATUS: i32 = 34;
/// The exit status which crosvm returns when vcpu is stalled.
pub const CROSVM_WATCHDOG_REBOOT_STATUS: i32 = 36;

const MILLIS_PER_SEC: i64 = 1000;

/// Metrics regarding the VM.
#[derive(Debug, Default)]
pub struct VmMetric {
    /// Recorded timestamp when the VM is started.
    pub start_timestamp: Option<Instant>,
    /// Cumulative guest CPU time measured before the VM is killed
    pub cpu_guest_time: Option<i64>,
    /// RSS high watermark measured before the VM is killed
    pub rss: Option<i64>,
}

pub(crate) fn measure_vm_status(pid: u32, metric: &mut VmMetric) {
    match get_guest_time(pid) {
        Ok(guest_time) => metric.cpu_guest_time = Some(guest_time),
        Err(e) => warn!("Failed to get guest CPU time: {e}"),
    }

    match get_rss(pid) {
        Ok(rss) => metric.rss = Some(rss),
        Err(e) => warn!("Failed to get guest RSS: {e}"),
    }
}

// Get guest time from /proc/[crosvm pid]/stat
fn get_guest_time(pid: u32) -> Result<i64> {
    let file = read_to_string(format!("/proc/{pid}/stat"))?;
    let data_list: Vec<_> = file.split_whitespace().collect();

    // Information about guest_time is at 43th place of the file split with the whitespace.
    // Example of /proc/[pid]/stat :
    // 6603 (kworker/104:1H-kblockd) I 2 0 0 0 -1 69238880 0 0 0 0 0 88 0 0 0 -20 1 0 1845 0 0
    // 18446744073709551615 0 0 0 0 0 0 0 2147483647 0 0 0 0 17 104 0 0 0 0 0 0 0 0 0 0 0 0 0
    if data_list.len() < 43 {
        bail!("Failed to parse command result for getting guest time : {}", file);
    }

    let guest_time_ticks = data_list[42].parse::<i64>()?;
    if guest_time_ticks == 0 {
        bail!("zero value is measured on elapsed CPU guest_time");
    }
    // SAFETY: sysconf is always safe to call; it has no safety requirements.
    let ticks_per_sec = unsafe { sysconf(_SC_CLK_TCK) };
    Ok(guest_time_ticks * MILLIS_PER_SEC / ticks_per_sec)
}

// Get rss from VmHWM of /proc/[crosvm pid]/status
fn get_rss(pid: u32) -> Result<i64> {
    let file = read_to_string(format!("/proc/{pid}/status"))?;
    let lines: Vec<_> = file.split('\n').collect();

    for line in lines {
        // VmHWM:  12345 kB
        if line.starts_with("VmHWM:") {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() != 3 {
                bail!("Failed to parse line: {}", line);
            }
            let rss = parts[1].parse::<i64>()?;
            // We no longer distinguish memory used by the VM itself and the containint crosvm
            // process. The former is not available as /proc/<pid>/smaps is not available when
            // the process is in zombie state.
            return Ok(rss);
        }
    }
    bail!("can't find VmHWM in the status file");
}

pub(crate) fn exit_signal(result: &Result<ExitStatus, io::Error>) -> Option<i32> {
    match result {
        Ok(status) => status.signal(),
        Err(_) => None,
    }
}

pub(crate) fn run_virtiofs(
    config: &CrosvmConfig,
    requester_uid: u32,
    temporary_directory: &std::path::Path,
) -> io::Result<(Vec<SharedChild>, Vec<(std::path::PathBuf, std::path::PathBuf)>)> {
    let mut devices = Vec::new();
    let mut control_sockets = Vec::new();

    if avf_aconfig::selective_host_file_sharing() {
        let user_id = uid_to_user_id(requester_uid);
        let shared_dir = shared_dir_for_user(user_id);
        let shared_dir_str = shared_dir.to_string_lossy();
        for (i, shared_path) in config.shared_paths.iter().enumerate() {
            let ugid_map_value = format!(
                "{} {} {} {} {} /",
                shared_path.guest_uid,
                shared_path.guest_gid,
                shared_path.host_uid,
                shared_path.host_gid,
                shared_path.mask,
            );

            let mut cfg_arg = format!("ugid_map='{ugid_map_value}'");
            if config.protected {
                cfg_arg.push_str(",unmap_guest_memory_on_fork=true");
            }

            let socket_name = format!("allowlist_fs_{}.sock", i);
            let socket_path = temporary_directory.join(socket_name);

            let shared_dir_path = std::path::PathBuf::from(if shared_path.tag == "android" {
                &shared_dir
            } else {
                std::path::Path::new(&shared_path.path)
            });

            let mut command = Command::new(CROSVM_VU_FS_PATH);
            command
                .arg("device")
                .arg("fs")
                .arg(format!("--socket-path={}", &shared_path.socket_path))
                .arg(format!("--tag={}", &shared_path.tag))
                .arg(format!(
                    "--shared-dir={}",
                    if shared_path.tag == "android" {
                        shared_dir_str.as_ref()
                    } else {
                        shared_path.path.as_str()
                    }
                ))
                .arg(format!("--allowlist-socket-path={}", socket_path.to_string_lossy()))
                .arg("--cfg")
                .arg(cfg_arg.as_str())
                .arg("--disable-sandbox")
                .arg("--skip-pivot-root=true");

            print_crosvm_args(&command);

            let result = SharedChild::spawn(&mut command)?;
            info!("Spawned virtiofs crosvm_vu_fs({})", result.id());
            devices.push(result);
            control_sockets.push((socket_path, shared_dir_path));
        }
    } else {
        for shared_path in &config.shared_paths {
            let ugid_map_value = format!(
                "{} {} {} {} {} /; {} {} {} {} {} /Android",
                shared_path.guest_uid,
                shared_path.guest_gid,
                shared_path.host_uid,
                shared_path.host_gid,
                shared_path.mask,
                0,
                0,
                0,
                0,
                0o777,
            );

            let mut cfg_arg = format!("ugid_map='{ugid_map_value}'");
            if config.protected {
                cfg_arg.push_str(",unmap_guest_memory_on_fork=true");
            }

            let mut command = Command::new(CROSVM_VU_FS_PATH);
            command
                .arg("device")
                .arg("fs")
                .arg(format!("--socket-path={}", &shared_path.socket_path))
                .arg(format!("--tag={}", &shared_path.tag))
                .arg(format!("--shared-dir={}", &shared_path.path))
                .arg("--cfg")
                .arg(cfg_arg.as_str())
                .arg("--disable-sandbox")
                .arg("--skip-pivot-root=true");

            print_crosvm_args(&command);

            let result = SharedChild::spawn(&mut command)?;
            info!("Spawned virtiofs crosvm_vu_fs({})", result.id());
            devices.push(result);
        }
    }

    Ok((devices, control_sockets))
}

pub(crate) fn maybe_run_virtiosnd(config: &CrosvmConfig) -> io::Result<Option<SharedChild>> {
    let Some(audio) = &config.audio else {
        return Ok(None); // Exit if None
    };

    if !cfg!(paravirtualized_devices) {
        warn!("Audio configuration not supported. Skip running vhost user sound.");
        return Ok(None);
    }

    let mut cfg_arg = format!(
        "backend=aaudio,num_input_devices={},num_output_devices={}",
        if audio.use_microphone { 1 } else { 0 },
        if audio.use_speaker { 1 } else { 0 },
    );

    if config.protected {
        cfg_arg.push_str(",unmap_guest_memory_on_fork=true");
    }

    let mut command = Command::new(CROSVM_VU_SND_PATH);
    command
        .arg("device")
        .arg("snd")
        .arg(format!("--socket-path={}", &audio.socket_path))
        .arg("--config")
        .arg(cfg_arg.as_str());

    print_crosvm_args(&command);

    let result = SharedChild::spawn(&mut command)?;
    info!("Spawned virtiosnd crosvm_vu_snd({})", result.id());

    Ok(Some(result))
}

/// Starts an instance of `crosvm` to manage a new VM.
pub(crate) fn run_vm(command: CrosvmCommand) -> Result<SharedChild, Error> {
    let binary_path = if command.use_crosvm_minimal { CROSVM_MINIMAL_PATH } else { CROSVM_PATH };
    let mut cmd = Command::new(binary_path);

    cmd.arg0(command.arg0);
    cmd.args(command.args);
    cmd.preserved_fds(command.preserved_fds);

    print_crosvm_args(&cmd);

    let result = SharedChild::spawn(&mut cmd)?;
    debug!("Spawned crosvm({}).", result.id());
    Ok(result)
}

/// Print arguments of the crosvm command. In doing so, /proc/self/fd/XX is annotated with the
/// actual file path if the FD is backed by a regular file. If not, the /proc path is printed
/// unmodified.
fn print_crosvm_args(command: &Command) {
    let re = Regex::new(r"/proc/self/fd/[\d]+").unwrap();
    info!(
        "Running crosvm with args: {:?}",
        command
            .get_args()
            .map(|s| s.to_string_lossy())
            .map(|s| {
                re.replace_all(&s, |caps: &Captures| {
                    let path = &caps[0];
                    if let Ok(link_target) = std::fs::read_link(path) {
                        format!("{} ({})", path, link_target.to_string_lossy())
                    } else {
                        path.to_owned()
                    }
                })
                .into_owned()
            })
            .collect::<Vec<_>>()
    );
}
