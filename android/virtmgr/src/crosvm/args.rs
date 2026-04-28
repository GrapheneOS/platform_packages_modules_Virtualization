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

//! This module is responsible for constructing the command-line arguments for `crosvm`.
//!
//! As part of the Tier 3 (Infrastructure) layer in the `virtmgr` architecture, its primary
//! responsibility is to translate high-level VM configurations (`RunContext`) into a concrete
//! set of string arguments and file descriptors required to spawn a `crosvm` process.
//!
//! ### Architectural Constraints:
//! - **Unidirectional Dependency**: This module should not depend on the lifecycle management logic
//!   in `mod.rs`. It purely deals with configuration-to-argument mapping.
//! - **Testability**: Logic within this module should be structured to be 100% unit-testable on
//!   host environments by minimizing direct dependencies on Android-specific system services where
//!   possible, or by abstracting them behind the `RunContext`.
//! - **Encapsulation**: Most types and functions are marked `pub` to allow re-exporting by the
//!   parent `crosvm` module, while maintaining a clear interface.

use super::utils::*;
use super::{
    AudioConfig, Cleaner, CleanerContext, RunContext, SharedPathConfig, CONSOLE_RX_QUEUE_SIZE,
    CONSOLE_TX_QUEUE_SIZE,
};
use crate::aidl;
use crate::atom::get_num_cpus;
use crate::composite;
use crate::virtualmachine;
use crate::virtualmachine::BorrowedOrOwned;
use crate::vm_profiles;
use crate::vm_profiles::VmSchedProfile;
use anyhow::{anyhow, bail, Context, Result};
use avflog::LogResult;
use log::{error, info, warn};
use rustutils::android::system_properties;
use semver::{Version, VersionReq};
use std::collections::{HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs::{canonicalize, File, OpenOptions};
use std::io::Read;
use std::num::NonZeroU32;
use std::os::unix::io::{AsRawFd, OwnedFd};
use std::path::Path;
use std::thread::JoinHandle;

/// Version of the platform that crosvm currently implements. The format follows SemVer. This
/// should be updated when there is a platform change in the crosvm side. Having this value here is
/// fine because virtualizationservice and crosvm are supposed to be updated together in the virt
/// APEX.
const CROSVM_PLATFORM_VERSION: &str = "1.0.0";

const SYSPROP_CUSTOM_PVMFW_PATH: &str = "hypervisor.pvmfw.path";

/// Serial device for VM console input.
/// Hypervisor (virtio-console)
const CONSOLE_HVC0: &str = "hvc0";
/// Serial (emulated uart)
const CONSOLE_TTYS0: &str = "ttyS0";

/// Parses RunContext into raw arguments which will be used to construct a crosvm command. The
/// parsing is done when the virtual machine is created, and the construction of the crosvm command
/// is done when the virtual machine is started.
pub struct CrosvmCommand {
    pub(crate) arg0: OsString,
    pub(crate) args: Vec<OsString>,
    pub(crate) preserved_fds: Vec<OwnedFd>,
    // List of lambdas which need to run after crosvm exits. Option is added since this will be
    // moved out of this struct when the VM gets run. Box is needed to satisfy the fixed-size
    // requirement of Vec.
    pub(crate) cleaners: Option<HashMap<String, Box<Cleaner>>>,
    pub(crate) balloon_enabled: bool,
}

impl CrosvmCommand {
    pub fn build_from(context: RunContext) -> Result<Self> {
        Self::check_platform_version(&context)?;

        let mut command = Self {
            arg0: OsString::new(),
            args: Vec::new(),
            preserved_fds: Vec::new(),
            cleaners: Some(HashMap::new()),
            balloon_enabled: false,
        };
        command
            .arg("--extended-status")
            // Logs are further filtered in logcat per process, debug logs won't show unless
            // crosvm is configured to show debug logs.
            .args(["--log-level", "debug,disk=warn"])
            .arg("run")
            .arg("--disable-sandbox") // TODO(qwandor): Remove --disable-sandbox.
            .args(["--cid", &context.cid.to_string()]);

        command.add_name_arg(&context);
        command.add_pvm_arg(&context)?;
        command.add_kernel_arg(&context)?;
        command.add_pflash_arg(&context)?;
        command.add_cpu_arg(&context, check_if_all_cpus_allowed, get_num_cpus)?;
        #[cfg(target_arch = "aarch64")]
        command.add_aarch64_specific_args(&context);
        command.add_memory_arg(&context);
        command.add_balloon_arg(&context);
        command.add_console_arg(&context)?;
        command.add_log_arg(&context)?;
        command.add_failure_pipe()?;
        command.add_ramdump_arg(&context)?;
        command.add_disk_arg(&context)?;
        command.add_gpu_arg(&context)?;
        command.add_input_devices_arg(&context)?;
        command.add_usb_arg(&context);
        command.add_network_arg(&context)?;
        command.add_file_backed_mapping_arg(&context)?;
        command.add_assigned_devices_arg(&context)?;
        command.add_dump_dtb_arg(&context)?;
        command.add_gdb_arg(&context)?;
        command.add_smbios_arg(&context)?;
        command.add_gunyah_specific_arg(&context)?;
        command.add_teeservices_arg(&context)?;

        command.add_device_tree_overlays_arg(context.device_tree_overlays);
        command.add_shared_paths_arg(&context.shared_paths);
        command.add_audio_arg(&context.audio);
        command.add_suspended_arg(context.start_suspended);

        Ok(command)
    }

    fn arg<S: AsRef<OsStr>>(&mut self, arg: S) -> &mut Self {
        self.args.push(arg.as_ref().into());
        self
    }

    fn args<I: IntoIterator<Item = S>, S: AsRef<OsStr>>(&mut self, args: I) -> &mut Self {
        for arg in args {
            self.arg(arg.as_ref());
        }
        self
    }

    #[allow(unused)]
    pub(crate) fn add_preserved_fd<F: Into<OwnedFd>>(&mut self, file: F) -> String {
        let fd = file.into();
        let raw_fd = fd.as_raw_fd();
        self.preserved_fds.push(fd);
        format!("/proc/self/fd/{raw_fd}")
    }

    pub fn add_control_socket_arg(&mut self, socket_fd: OwnedFd) {
        let arg = self.add_preserved_fd(socket_fd);
        self.arg("--socket").arg(arg);
    }

    fn add_device_tree_overlays_arg(&mut self, overlays: Vec<File>) {
        for dt_overlay in overlays {
            let arg = self.add_preserved_fd(dt_overlay);
            self.arg("--device-tree-overlay").arg(arg);
        }
    }

    fn add_shared_paths_arg(&mut self, shared_paths: &[SharedPathConfig]) {
        for shared_path in shared_paths {
            self.arg("--vhost-user").arg(format!("fs,socket={}", shared_path.socket_path));
        }
    }

    fn add_audio_arg(&mut self, audio: &Option<AudioConfig>) {
        if let Some(audio) = audio {
            if cfg!(paravirtualized_devices) {
                self.arg("--vhost-user").arg(format!("sound,socket={}", audio.socket_path));
            } else {
                warn!("Audio configuration not supported. Ignore sound args.");
            }
        }
    }

    fn add_suspended_arg(&mut self, suspended: bool) {
        if suspended {
            self.arg("--suspended");
        }
    }

    fn add_cleaner(&mut self, name: &str, cleaner: Box<Cleaner>) -> Result<()> {
        if self.cleaners.as_mut().unwrap().insert(name.to_owned(), cleaner).is_some() {
            Err(anyhow!("cleaner with name {name} already exists."))
        } else {
            Ok(())
        }
    }

    fn check_platform_version(context: &RunContext) -> Result<()> {
        let ver = &context.config.platformVersion;
        let requested = VersionReq::parse(ver)
            .context(format!("Invalid platform version requirement {ver}"))?;

        let supported = Version::parse(CROSVM_PLATFORM_VERSION).unwrap();
        if !requested.matches(&supported) {
            bail!(
                "Incompatible platform version. The config is compatible with platform version(s) \
                  {}, but the actual platform version is {}",
                requested,
                supported
            );
        }
        Ok(())
    }

    fn add_name_arg(&mut self, context: &RunContext) {
        let name = "crosvm_".to_owned() + &context.config.name;
        self.arg0 = OsString::from(name.clone());
        self.args(["--name", &name]);
    }

    fn add_pvm_arg(&mut self, context: &RunContext) -> Result<()> {
        if !context.config.protectedVm {
            if let Some(custom_pvmfw) = &context.config.customPvmfw {
                let custom_pvmfw_fd = self.add_preserved_fd(custom_pvmfw.as_ref().try_clone()?);
                self.arg("--unprotected-vm-with-firmware").arg(&custom_pvmfw_fd);
            }
            return Ok(());
        }

        match system_properties::read(SYSPROP_CUSTOM_PVMFW_PATH)? {
            Some(pvmfw_path) if !pvmfw_path.is_empty() => {
                if pvmfw_path == "none" {
                    self.arg("--protected-vm-without-firmware")
                } else {
                    self.args(["--protected-vm-with-firmware", &pvmfw_path])
                }
            }
            _ => {
                if let Some(custom_pvmfw) = &context.config.customPvmfw {
                    let custom_pvmfw_fd = self.add_preserved_fd(custom_pvmfw.as_ref().try_clone()?);
                    self.arg("--protected-vm-with-firmware").arg(&custom_pvmfw_fd)
                } else {
                    self.arg("--protected-vm")
                }
            }
        };

        // Workaround to keep crash_dump from trying to read protected guest memory.
        // Context in b/238324526.
        self.arg("--unmap-guest-memory-on-fork");

        // Lock the guest memory to improve memory accounting. More context in b/407786138
        self.arg("--lock-guest-memory");

        Ok(())
    }

    fn add_kernel_arg(&mut self, context: &RunContext) -> Result<()> {
        let config = context.config;
        if config.bootloader.is_none() && config.kernel.is_none() {
            bail!("VM must have either a bootloader or a kernel image.");
        }
        if config.bootloader.is_some() && (config.kernel.is_some() || config.initrd.is_some()) {
            bail!("Can't have both bootloader and kernel/initrd image.");
        }

        if let Some(bootloader) = &config.bootloader {
            let file = self.add_preserved_fd(bootloader.as_ref().try_clone()?);
            self.args(["--bios", &file]);
        }

        if let Some(kernel) = &config.kernel {
            let file = self.add_preserved_fd(kernel.as_ref().try_clone()?);
            self.arg(file);
        }

        if let Some(params) = &config.params {
            self.args(["--params", params]);
        }

        if !config.name.is_empty() {
            let hostname_param = format!("hostname={}", config.name);
            self.args(["--params", &hostname_param]);
        }

        if let Some(initrd) = &config.initrd {
            let file = self.add_preserved_fd(initrd.as_ref().try_clone()?);
            self.args(["--initrd", &file]);
        }

        // To ensure deterministic output of the microdroid image, we don't include build identity
        // information in the image (see
        // packages/modules/Virtualization/build/microdroid/Android.bp). Instead, we inject
        // them as kernel parameters here.
        if context.config.osName.starts_with("microdroid") {
            if let Some(id) = system_properties::read("ro.build.id")? {
                self.args(["--params", &format!("androidboot.microdroid.build_id={id}")]);
            }
            if let Some(version) = system_properties::read("ro.build.version.incremental")? {
                self.args([
                    "--params",
                    &format!("androidboot.microdroid.build_version_incremental={version}"),
                ]);
            }
        }

        Ok(())
    }

    fn add_pflash_arg(&mut self, context: &RunContext) -> Result<()> {
        for pflash in &context.config.pflash {
            let file = self.add_preserved_fd(pflash.as_ref().try_clone()?);
            self.args(["--pflash", &file]);
        }
        Ok(())
    }

    fn add_cpu_arg<CheckAllCpusAllowedFn, GetNumCpuFn>(
        &mut self,
        context: &RunContext,
        check_all_cpus_allowed_fn: CheckAllCpusAllowedFn,
        get_num_cpus_fn: GetNumCpuFn,
    ) -> Result<()>
    where
        CheckAllCpusAllowedFn: FnOnce() -> Result<bool>,
        GetNumCpuFn: FnOnce() -> Option<usize>,
    {
        let config = context.config;
        // TODO(ioffe): move this to an upper layer.
        let sched_profile = match context.vm_profile {
            Some(vm_profile) => BorrowedOrOwned::Borrowed(&vm_profile.sched),
            None => BorrowedOrOwned::Owned(VmSchedProfile::from(&config.cpuOptions)),
        };
        let sched_profile = sched_profile.as_ref();

        let num_cores: Option<usize> = match sched_profile.cpu_topology {
            vm_profiles::CpuTopology::MatchHost => {
                if check_all_cpus_allowed_fn()? {
                    None
                } else {
                    Some(get_num_cpus_fn().context("can't get number of CPUs")?)
                }
            }
            vm_profiles::CpuTopology::NumCpus(count) => Some(count.try_into().unwrap()),
        };

        let mut cpu_args = Vec::new();
        if let Some(num_cores) = num_cores {
            cpu_args.push(format!("num-cores={num_cores}"));
        } else {
            self.arg("--host-cpu-topology");
            #[cfg(target_arch = "aarch64")]
            if sched_profile.use_virtfreq {
                if cfg!(virt_cpufreq_upstream) {
                    self.arg("--virt-cpufreq-upstream");
                } else {
                    self.arg("--virt-cpufreq");
                }
            }
        }

        #[cfg(target_arch = "aarch64")]
        cpu_args.push("sve=[auto=true]".to_string());

        if !cpu_args.is_empty() {
            self.args(["--cpus", &cpu_args.join(",")]);
        }

        if context.config.boostUclamp {
            self.arg("--boost-uclamp");
        }

        Ok(())
    }

    fn add_gunyah_specific_arg(&mut self, context: &RunContext) -> Result<()> {
        if !hypervisor_props::is_gunyah()? {
            if context.config.enableHypervisorSpecificAuthMethod {
                bail!("hypervisor specific auth method not supported for current hypervisor");
            }
            return Ok(());
        }

        if context.config.enableHypervisorSpecificAuthMethod {
            if !context.config.protectedVm {
                bail!("hypervisor specific auth method only supported for protected VMs");
            }

            // "QCOM Trusted VM" compatibility mode.
            //
            // When this mode is enabled, two hypervisor specific IDs are expected to be packed
            // into the instance ID. We extract them here and pass along to crosvm so they can be
            // given to the hypervisor driver via an ioctl.
            let pas_id = u32::from_le_bytes(context.config.instanceId[60..64].try_into().unwrap());
            let vm_id = u16::from_le_bytes(context.config.instanceId[58..60].try_into().unwrap());
            self.args(["--hypervisor",
                &format!("gunyah[device=/dev/gunyah,qcom_trusted_vm_id={vm_id},qcom_trusted_vm_pas_id={pas_id}]")]);
            // Put the FDT close to the payload (default is end of RAM) to so that CMA can be used
            // without bloating memory usage.
            self.args(["--fdt-position", "after-payload"]);
        }
        Ok(())
    }

    #[cfg(target_arch = "aarch64")]
    fn add_aarch64_specific_args(&mut self, context: &RunContext) {
        // Move the PCI MMIO regions to near the end of the low-MMIO space.
        // This is done to accommodate a limitation in a partner's hypervisor.
        self.args([
            "--pci",
            "mem=[start=0x2c000000,size=0x2000000],cam=[start=0x2e000000,size=0x1000000]",
        ]);
        self.arg("--no-pmu");

        let allow_vgic_its = !context.config.protectedVm || context.config.allowVgicItsInPvm;
        self.arg(format!("--irqchip=kernel[allow-vgic-its={allow_vgic_its}]"));
    }

    fn add_memory_arg(&mut self, context: &RunContext) {
        let config = context.config;
        let mut memory_mib = config
            .memoryMib
            .try_into()
            .ok()
            .and_then(NonZeroU32::new)
            .unwrap_or(NonZeroU32::new(256).unwrap());

        // b/346770542 for consistent "usable" memory across protected and non-protected VMs.
        memory_mib = memory_mib.saturating_add(context.swiotlb_mib);
        // For consistent "usable" memory across debuggable and non-debuggable VMs.
        memory_mib = memory_mib.saturating_add(context.ramdump_mib);
        self.args(["--mem", &memory_mib.get().to_string()]);

        // b/316956218: Some pKVM versions incorrectly advertise KVM_CAP_READONLY_MEM, even for
        // non-protected VMs, so force it off.
        self.arg("--force-disable-readonly-mem");

        // TODO(b/462545596): Enable on x86 once crosvm supports it. It is inentional that we
        // continue to pad the RAM size with `swiotlb_size_mib`.
        #[cfg(target_arch = "aarch64")]
        if context.swiotlb_mib > 0 {
            self.args(["--swiotlb", &context.swiotlb_mib.to_string()]);
        }

        if context.config.hugePages {
            self.arg("--hugepages");
        }

        // b/432329937#comment3; At the moment, microdroid kernels do not interface with other
        // peripherals/DMA engines, so there should not be a need for coherent DMA pools.
        // We can't completely eliminate them, so reduce them to be as small as possible.
        //
        // Without this, the kernel will default to allocating 128 KB of memory for each GB
        // provisioned to a VM, which could result in several pools being created depending
        // on the IPA space layout of the VM.
        //
        // For instance, on a VM that has memory in both ZONE_DMA and ZONE_NORMAL, two pools
        // will be allocated to service allocations that target each zone. On a small VM (less than
        // 1 GB in size), that results in 256 KB being used. The same thing can also happen on a VM
        // that has all of memory in ZONE_DMA and is under investigation as well in b/432329937.
        //
        // TODO: This should really be the guest's page size.
        self.args(["--params", "coherent_pool=4096"]);

        // b/437196556. The kernel maintains a linear mapping of all of RAM (i.e. virtually and
        // physically contiguous mapping). Any pages that aren't kernel code are mapped as
        // read/write.
        //
        // The kernel can be extended via loadable kernel modules or BPF programs, which have
        // read-only sections that need to be resident in memory. When loading these sections,
        // the kernel allocates virtually contiguous but not physically contiguous memory, and
        // the virtual address range is mapped as read-only. However, the linear mapping to those
        // physical pages still remains as writable, which is not ideal.
        //
        // The rodata feature--when set to "full"--allows the linear mapping to be updated to
        // read-only to match the virtual mapping to eliminate the possibility of the data
        // being overwritten. However, this comes at the cost of having to map RAM down to the base
        // page size, instead of using block mappings, which results in additional memory usage for
        // pagetables. Additionally, the number of pagetable entries can cause additional TLB
        // pressure, and degrade performance.
        //
        // Using rodata=on makes it so that the kernel image's read-only sections cannot be written
        // to, and does not require mapping RAM down to the base page size, so lets use that to
        // save some memory.
        //
        // TODO: Remove this after the default conditions for enabling
        // CONFIG_RODATA_FULL_DEFAULT_ENABLED have been modified in the kernel so that it is only
        // set when it may be needed (i.e. if the kernel supports loadable kernel modules or BPF
        // programs.).
        if virtualmachine::check_use_relaxed_microdroid_rollback_protection().is_ok() {
            self.args(["--params", "rodata=on"]);
        }
    }

    fn add_balloon_arg(&mut self, context: &RunContext) {
        let supported = system_properties::read_bool("hypervisor.memory_reclaim.supported", false)
            .unwrap_or(false);
        let requested = context.config.balloon;
        let enabled = requested && supported;

        if enabled {
            self.balloon_enabled = true;
            self.arg("--balloon-page-reporting");
        } else {
            warn!(
                "Memory balloon not enabled:
                config.balloon={requested},hypervisor.memory_reclaim.supported={supported}"
            );
            self.arg("--no-balloon");
        }
    }

    fn add_console_arg(&mut self, context: &RunContext) -> Result<()> {
        // If user has provided an FD for console_out, let them read from it. Otherwise, we read
        // the console output from the VM and emit it over to logcat.
        let (out_fd, read_file) = match context.console_out {
            Some(pfd) => (Some(pfd.as_ref().try_clone()?), None),
            None => {
                let (read_fd, write_fd) = create_pipe()?;
                (Some(write_fd.into()), Some(read_fd))
            }
        };

        let in_fd = context.console_in.map(|pfd| pfd.as_ref().try_clone()).transpose()?;

        let in_device = context.config.consoleInputDevice.as_deref().unwrap_or(CONSOLE_HVC0);
        match in_device {
            CONSOLE_HVC0 | CONSOLE_TTYS0 => {}
            _ => bail!("Unsupported serial device {in_device}"),
        };

        if context.debug_config.debug_level == aidl::DebugLevel::NONE
            && context.debug_config.should_prepare_console_output()
        {
            // bootconfig.normal will be used, but we need log.
            self.args(["--params", "printk.devkmsg=on"]);
            self.args(["--params", "console=hvc0"]);
        }

        let out_args = out_fd.map_or("type=sink".to_string(), |fd| {
            format!("type=file,path={}", self.add_preserved_fd(fd))
        });

        let in_args =
            in_fd.map_or("".to_string(), |fd| format!(",input={}", self.add_preserved_fd(fd)));

        // dev/ttyS0
        self.arg(format!(
            "--serial={out_args}{},hardware=serial,num=1",
            if in_device == CONSOLE_TTYS0 { &in_args } else { "" }
        ));
        // dev/hvc0
        self.arg(format!(
            "--serial={out_args}{},hardware=virtio-console,num=1,\
                    max-queue-sizes=[{CONSOLE_RX_QUEUE_SIZE},{CONSOLE_TX_QUEUE_SIZE}]",
            if in_device == CONSOLE_HVC0 { &in_args } else { "" }
        ));

        let thread = read_file.map(|f| Self::logger_thread(f, format!("Console({})", context.cid)));
        let cleaner = move |_: &CleanerContext| {
            thread.map(JoinHandle::join);
            Ok(())
        };
        self.add_cleaner("console", Box::new(cleaner))?;
        Ok(())
    }

    fn add_log_arg(&mut self, context: &RunContext) -> Result<()> {
        let (out_fd, read_file) = match context.log_out {
            Some(pfd) => (Some(pfd.as_ref().try_clone()?), None),
            None => {
                let (read_fd, write_fd) = create_pipe()?;
                (Some(write_fd.into()), Some(read_fd))
            }
        };

        let out_args = out_fd.map_or("type=sink".to_string(), |fd| {
            format!("type=file,path={}", self.add_preserved_fd(fd))
        });

        // dev/hvc2
        self.arg(format!(
            "--serial={out_args},hardware=virtio-console,num=3,\
                    max-queue-sizes=[{CONSOLE_RX_QUEUE_SIZE},{CONSOLE_TX_QUEUE_SIZE}]"
        ));

        let thread = read_file.map(|f| Self::logger_thread(f, format!("Log({})", context.cid)));
        let cleaner = move |_: &CleanerContext| {
            thread.map(JoinHandle::join);
            Ok(())
        };
        self.add_cleaner("log", Box::new(cleaner))?;
        Ok(())
    }

    fn logger_thread(read_from: File, tag: String) -> JoinHandle<()> {
        std::thread::Builder::new()
            .name("logger".to_string())
            .spawn(move || {
                use std::io::BufRead;
                let mut reader = std::io::BufReader::new(read_from);
                let mut buf = vec![];
                loop {
                    buf.clear();
                    buf.shrink_to(1024);
                    match reader.read_until(b'\n', &mut buf) {
                        Ok(0) => {
                            info!("{}: EOF", &tag);
                            return;
                        }
                        Ok(_size) => {
                            if buf.last() == Some(&b'\n') {
                                buf.pop();
                                // Logs sent via TTY usually end lines with "\r\n".
                                if buf.last() == Some(&b'\r') {
                                    buf.pop();
                                }
                            }
                            info!("{}: {}", &tag, &String::from_utf8_lossy(&buf));
                        }
                        Err(e) => {
                            error!("Could not read console pipe: {e:?}");
                            return;
                        }
                    };
                }
            })
            .expect("Failed to create logger thread")
    }

    fn add_failure_pipe(&mut self) -> Result<()> {
        let (reader, writer) = create_pipe()?;
        let writer = self.add_preserved_fd(writer);
        // This becomes /dev/ttyS1
        self.arg(format!("--serial=type=file,path={writer},hardware=serial,num=2"));

        let read_thread = std::thread::Builder::new()
            .name("failure_reader".to_string())
            .spawn(move || {
                // Read the pipe to see if any failure reason is written
                let mut failure_reason = String::new();
                // Arbitrary max size in case of misbehaving guest.
                const MAX_SIZE: u64 = 50_000;
                match reader.take(MAX_SIZE).read_to_string(&mut failure_reason) {
                    Err(e) => error!("Error reading VM failure reason from pipe: {e}"),
                    Ok(len) if len > 0 => {
                        error!("VM returned failure reason '{}'", failure_reason.trim())
                    }
                    _ => (),
                };
                failure_reason.trim().to_owned()
            })
            .expect("Failed to create failure_reader thread");

        let cleaner = move |context: &CleanerContext| {
            let failure_reason = read_thread.join().expect("Failed to wait for fail reason");

            *context.failure_reason.lock().unwrap() = failure_reason;
            Ok(())
        };
        self.add_cleaner("failure_pipe", Box::new(cleaner))?;
        Ok(())
    }

    fn add_ramdump_arg(&mut self, context: &RunContext) -> Result<()> {
        let reserve = context.ramdump_mib;
        if reserve > 0 {
            // `ramdump_write` is sent to crosvm and will be the backing store for the /dev/hvc1
            // where VM will emit ramdump to. `ramdump_read` will be sent back to the client (i.e.
            // the VM owner) for readout.
            let file = File::create(context.temp_dir.join("ramdump"))?;
            let path = self.add_preserved_fd(file);

            // This becoms /dev/hvc1 (see num=2 below)
            self.arg(format!(
                "--serial=type=file,path={path},hardware=virtio-console,num=2,\
                    max-queue-sizes=[{CONSOLE_RX_QUEUE_SIZE},{CONSOLE_TX_QUEUE_SIZE}]"
            ));

            self.args(["--params", &format!("crashkernel={reserve}M")]);
        } else {
            self.arg(format!(
                "--serial=type=sink,hardware=virtio-console,num=2,\
                    max-queue-sizes=[{CONSOLE_RX_QUEUE_SIZE},{CONSOLE_TX_QUEUE_SIZE}]"
            ));
        }
        Ok(())
    }

    fn add_disk_arg(&mut self, context: &RunContext) -> Result<()> {
        /// The size of zero.img.
        /// Gaps in composite disk images are filled with a shared zero.img.
        const ZERO_FILLER_SIZE: u64 = 4096;
        let temp_dir = context.temp_dir;

        let zero_filler = temp_dir.join("zero.img");
        OpenOptions::new()
            .create_new(true)
            .read(true)
            .write(true)
            .open(&zero_filler)
            .context(format!("Failed to create {zero_filler:?}"))?
            .set_len(ZERO_FILLER_SIZE)?;

        for (index, disk) in context.config.disks.iter().enumerate() {
            let image = if !disk.partitions.is_empty() {
                if disk.image.is_some() {
                    bail!("DiskImage {:?} contains both image and partitions.", disk);
                }

                let composite = temp_dir.join(format!("composite-{index}.img"));
                let header = temp_dir.join(format!("composite-{index}-header.img"));
                let footer = temp_dir.join(format!("composite-{index}-footer.img"));

                let (image, partition_files) = composite::make_composite_image(
                    &disk.partitions,
                    &zero_filler,
                    &composite,
                    &header,
                    &footer,
                )
                .with_context(|| {
                    format!("Failed to make composite disk image with config {disk:?}")
                })
                .with_log()?;

                // These partition files are not directly shown in the command line, but
                // indirectly via the composite disk file. So we need to preserve their FDs.
                partition_files.into_iter().for_each(|f| {
                    self.add_preserved_fd(f);
                });

                image
            } else if let Some(image) = &disk.image {
                image.as_ref().try_clone()?.into()
            } else {
                bail!("DiskImage {:?} didn't contain image or partitions.", disk);
            };

            let path = self.add_preserved_fd(image);
            let mut block_arg = format!("path={},ro={},lock=false", path, !disk.writable);
            if let Some(id) = &disk.id {
                block_arg.push_str(&format!(",id={}", id));
            }
            self.args(["--block", &block_arg]);
        }
        Ok(())
    }

    fn add_gpu_arg(&mut self, context: &RunContext) -> Result<()> {
        let config = context.config;
        let mut gpu_args = Vec::new();
        if let Some(config) = &config.gpuConfig {
            if !cfg!(paravirtualized_devices) {
                warn!("GPU configuration not supported. Ignoring");
                return Ok(());
            }
            if let Some(b) = &config.backend {
                gpu_args.push(format!("backend={b}"));
            }
            if let Some(t) = &config.contextTypes {
                // flatten is to convert Vec<Option<String>> into Vec<String>
                let t: Vec<_> = t.clone().into_iter().flatten().collect();
                gpu_args.push(format!("context-types={}", t.join(":")));
            }
            if let Some(a) = &config.pciAddress {
                gpu_args.push(format!("pci-address={a}"));
            }
            if let Some(f) = &config.rendererFeatures {
                gpu_args.push(format!("renderer-features={f}"));
            }
            if config.rendererUseEgl {
                gpu_args.push("egl=true".to_string());
            }
            if config.rendererUseGles {
                gpu_args.push("gles=true".to_string());
            }
            if config.rendererUseGlx {
                gpu_args.push("glx=true".to_string());
            }
            if config.rendererUseSurfaceless {
                gpu_args.push("surfaceless=true".to_string());
            }
            if config.rendererUseVulkan {
                gpu_args.push("vulkan=true".to_string());
            }
        }
        if let Some(config) = &config.displayConfig {
            if !cfg!(paravirtualized_devices) {
                warn!("Display configuration not supported. Ignoring");
                return Ok(());
            }
            gpu_args.push(format!(
                "displays=[[mode=windowed[{},{}],dpi=[{},{}],refresh-rate={}]]",
                try_into_non_zero_u32(config.width)?,
                try_into_non_zero_u32(config.height)?,
                try_into_non_zero_u32(config.horizontalDpi)?,
                try_into_non_zero_u32(config.verticalDpi)?,
                try_into_non_zero_u32(config.refreshRate)?,
            ));
            self.arg(format!("--android-display-service=cid:{}", context.cid));
        }
        if !gpu_args.is_empty() {
            self.arg(format!("--gpu={}", gpu_args.join(",")));
        }
        Ok(())
    }

    fn add_input_devices_arg(&mut self, context: &RunContext) -> Result<()> {
        let config = context.config;
        if !cfg!(paravirtualized_devices) && !config.inputDevices.is_empty() {
            warn!("Input device configuration not supported. Ignoring");
            return Ok(());
        }
        for dev in &config.inputDevices {
            self.arg("--input");
            match dev {
                aidl::InputDevice::SingleTouch(dev) => {
                    let mut params = Vec::new();
                    let pfd = dev.pfd.as_ref().ok_or(anyhow!("pfd should have value"))?;
                    let file = self.add_preserved_fd(pfd.as_ref().try_clone()?);
                    params.push(format!("path={file}"));
                    params.push(format!("width={}", u32::try_from(dev.width)?));
                    params.push(format!("height={}", u32::try_from(dev.height)?));
                    if !dev.name.is_empty() {
                        params.push(format!("name={}", dev.name));
                    }
                    self.arg(format!("single-touch[{}]", params.join(",")));
                }
                aidl::InputDevice::MultiTouch(dev) => {
                    let mut params = Vec::new();
                    let pfd = dev.pfd.as_ref().ok_or(anyhow!("pfd should have value"))?;
                    let file = self.add_preserved_fd(pfd.as_ref().try_clone()?);
                    params.push(format!("path={file}"));
                    params.push(format!("width={}", u32::try_from(dev.width)?));
                    params.push(format!("height={}", u32::try_from(dev.height)?));
                    if !dev.name.is_empty() {
                        params.push(format!("name={}", dev.name));
                    }
                    self.arg(format!("multi-touch[{}]", params.join(",")));
                }
                aidl::InputDevice::Trackpad(dev) => {
                    let mut params = Vec::new();
                    let pfd = dev.pfd.as_ref().ok_or(anyhow!("pfd should have value"))?;
                    let file = self.add_preserved_fd(pfd.as_ref().try_clone()?);
                    params.push(format!("path={file}"));
                    params.push(format!("width={}", u32::try_from(dev.width)?));
                    params.push(format!("height={}", u32::try_from(dev.height)?));
                    if !dev.name.is_empty() {
                        params.push(format!("name={}", dev.name));
                    }
                    self.arg(format!("multi-touch-trackpad[{}]", params.join(",")));
                }
                aidl::InputDevice::EvDev(dev) => {
                    let pfd = dev.pfd.as_ref().ok_or(anyhow!("pfd should have value"))?;
                    let file = self.add_preserved_fd(pfd.as_ref().try_clone()?);
                    self.arg(format!("evdev[path={file}]"));
                }
                aidl::InputDevice::Keyboard(dev) => {
                    let pfd = dev.pfd.as_ref().ok_or(anyhow!("pfd should have value"))?;
                    let file = self.add_preserved_fd(pfd.as_ref().try_clone()?);
                    self.arg(format!("keyboard[path={file}]"));
                }
                aidl::InputDevice::Mouse(dev) => {
                    let pfd = dev.pfd.as_ref().ok_or(anyhow!("pfd should have value"))?;
                    let file = self.add_preserved_fd(pfd.as_ref().try_clone()?);
                    self.arg(format!("mouse[path={file}]"));
                }
                aidl::InputDevice::Switches(dev) => {
                    let pfd = dev.pfd.as_ref().ok_or(anyhow!("pfd should have value"))?;
                    let file = self.add_preserved_fd(pfd.as_ref().try_clone()?);
                    self.arg(format!("switches[path={file}]"));
                }
            }
        }
        Ok(())
    }

    fn add_usb_arg(&mut self, _context: &RunContext) {
        let config = _context.config;
        let use_usb = if let Some(config) = &config.usbConfig { config.controller } else { false };
        if !use_usb {
            self.arg("--no-usb");
        }
    }

    fn add_network_arg(&mut self, context: &RunContext) -> Result<()> {
        let config = context.config;
        if config.networkSupported {
            if !cfg!(network) {
                warn!("Networking not supported. Ignoring");
                return Ok(());
            }

            if config.protectedVm {
                bail!("Network feature is not supported for pVM yet");
            }

            if cfg!(early) {
                bail!("Network feature is not supported for early VMs yet");
            }

            let tap_fd = {
                let iface_suffix = std::process::id().to_string();
                let pfd = virtualmachine::global_service()
                    .unwrap()
                    .createTapInterface(&iface_suffix)
                    .context(format!(
                        "Failed to create a TAP interface with suffix {iface_suffix}"
                    ))?;
                pfd.as_ref().try_clone()?
            };
            let tap_fd_cloned = tap_fd.try_clone()?;

            let path = self.add_preserved_fd(tap_fd);
            let fd_num = path.split('/').next_back().unwrap();
            self.args(["--net", &format!("tap-fd={fd_num}")]);

            let cleaner = move |_: &CleanerContext| {
                let pfd = binder::ParcelFileDescriptor::new(tap_fd_cloned);
                virtualmachine::global_service()
                    .unwrap()
                    .deleteTapInterface(&pfd)
                    .context("Error deleting TAP interface")?;
                Ok(())
            };
            self.add_cleaner("network", Box::new(cleaner))?;
        }
        Ok(())
    }

    fn add_file_backed_mapping_arg(&mut self, context: &RunContext) -> Result<()> {
        for bf in &context.config.customMemoryBackingFiles {
            let pfd = bf.file.as_ref().ok_or(anyhow!("missing CustomMemoryBackingFile FD"))?;
            let mem_fd = pfd.as_ref().try_clone()?;
            let path = self.add_preserved_fd(mem_fd);
            let addr = bf.rangeStart as u64;
            let size = bf.size as u64;
            self.args([
                "--file-backed-mapping",
                &format!("{path},addr={addr:#0x},size={size:#0x},rw,ram"),
            ]);
        }
        Ok(())
    }

    fn add_assigned_devices_arg(&mut self, context: &RunContext) -> Result<()> {
        match &context.config.devices {
            // Non-VFIO case.
            aidl::AssignedDevices::Dtbo(Some(dtbo)) => {
                let fd = dtbo.as_ref().try_clone()?;
                let path = self.add_preserved_fd(fd);
                self.args(["--device-tree-overlay", &path.to_string()]);
            }
            // VFIO case.
            aidl::AssignedDevices::Devices(devices) if !devices.is_empty() => {
                if cfg!(early) {
                    bail!("VFIO devices not supported for early VMs yet");
                }

                // A simple sanity check
                let mut set = HashSet::new();
                for device in devices.iter() {
                    let path =
                        canonicalize(device).context(format!("can't canonicalize {device}"))?;
                    if !set.insert(path) {
                        return Err(anyhow!("duplicated device {device}"));
                    }
                }

                // Then bind
                let vfio_devices =
                    virtualmachine::global_service().unwrap().bindDevicesToVfioDriver(devices)?;

                const SYSFS_PLATFORM_DEVICES_PATH: &str = "/sys/devices/platform/";
                const VFIO_PLATFORM_DRIVER_PATH: &str = "/sys/bus/platform/drivers/vfio-platform";

                for device in vfio_devices.iter() {
                    // Check platform device exists
                    let path = Path::new(&device.getSysfsPath()?).canonicalize()?;
                    if !path.starts_with(SYSFS_PLATFORM_DEVICES_PATH) {
                        bail!("{path:?} is not a platform device");
                    }
                    // Check platform device is bound to VFIO driver
                    let dev_driver_path = path.join("driver").canonicalize()?;
                    if dev_driver_path != Path::new(VFIO_PLATFORM_DRIVER_PATH) {
                        bail!("{path:?} is not bound to VFIO-platform driver");
                    }

                    if let Some(p) = path.to_str() {
                        self.arg(format!(
                            "--vfio={p},iommu=pkvm-iommu,dt-symbol={0}",
                            device.getDtboLabel()?
                        ));
                    } else {
                        bail!("invalid path {path:?}");
                    }
                }

                if !vfio_devices.is_empty() {
                    self.arg("--vfio-platform-pm");
                    if context.config.protectedVm {
                        self.arg("--dev-pm=pkvm-hvc");
                    }
                }

                let dtbo_fd = virtualmachine::global_service()
                    .unwrap()
                    .getDtboFile()?
                    .as_ref()
                    .try_clone()?;
                let path = self.add_preserved_fd(dtbo_fd);
                self.arg(format!("--device-tree-overlay={path},filter"));

                let cleaner = move |_: &CleanerContext| {
                    drop(vfio_devices); // Cleanup devices.
                    Ok(())
                };
                self.add_cleaner("vfio", Box::new(cleaner))?;
            }
            _ => (),
        };
        Ok(())
    }

    fn add_dump_dtb_arg(&mut self, context: &RunContext) -> Result<()> {
        let dump_dt_fd = if let Some(pfd) = context.devicetree_dump_out {
            pfd.as_ref().try_clone()?
        } else if context.debug_config.dump_device_tree {
            let path = context.temp_dir.join("device_tree.dtb");
            let file =
                File::create(path).context("Failed to prepare device tree dump file").with_log()?;
            file.into()
        } else {
            return Ok(());
        };

        let path = self.add_preserved_fd(dump_dt_fd);
        self.args(["--dump-device-tree-blob", &path]);
        Ok(())
    }

    fn add_gdb_arg(&mut self, context: &RunContext) -> Result<()> {
        if let Some(gdb_port) = std::num::NonZeroU16::new(context.config.gdbPort as u16) {
            if context.config.protectedVm {
                bail!("Can't use gdb with protected VMs");
            }
            if context.debug_config.debug_level == aidl::DebugLevel::NONE {
                bail!("Can't use gdb with non-deguggable VMs");
            }

            self.args(["--gdb", &gdb_port.to_string()]);
            self.args(["-p", "nokaslr"]);
        }
        Ok(())
    }

    fn add_smbios_arg(&mut self, _context: &RunContext) -> Result<()> {
        // SMBIOS is currently only supported by crosvm on x86_64.
        #[cfg(target_arch = "x86_64")]
        if let Some(smbios) = &_context.config.smbiosOptions {
            let mut params = Vec::new();
            if let Some(bios_vendor) = &smbios.biosVendor {
                params.push(format!("bios-vendor={bios_vendor}"));
            }
            if let Some(bios_version) = &smbios.biosVersion {
                params.push(format!("bios-version={bios_version}"));
            }
            if let Some(manufacturer) = &smbios.manufacturer {
                params.push(format!("manufacturer={manufacturer}"));
            }
            if let Some(product_name) = &smbios.productName {
                params.push(format!("product-name={product_name}"));
            }
            if let Some(serial_number) = &smbios.serialNumber {
                params.push(format!("serial-number={serial_number}"));
            }
            if let Some(uuid) = &smbios.uuid {
                params.push(format!("uuid={uuid}"));
            }
            if !smbios.oemStrings.is_empty() {
                params.push(format!("oem-strings=[{}]", smbios.oemStrings.join(",")));
            }
            if !params.is_empty() {
                self.args(["--smbios", &params.join(",")]);
            }
        }
        Ok(())
    }

    fn add_teeservices_arg(&mut self, context: &RunContext) -> Result<()> {
        const GUEST_FFA_TEE_SERVICE: &str = "guest_ffa_tee_service";
        const KNOWN_TEE_SERVICES: [&str; 1] = [GUEST_FFA_TEE_SERVICE];

        for svc in &context.config.teeServices {
            let svc = svc.as_str();
            if svc.starts_with("vendor.") {
                continue;
            }
            if !KNOWN_TEE_SERVICES.contains(&svc) {
                bail!("Unknown tee_service {svc}");
            }

            if svc == GUEST_FFA_TEE_SERVICE {
                self.arg("--ffa=auto");
            }
        }
        Ok(())
    }
}

// Get Cpus_allowed mask
fn check_if_all_cpus_allowed() -> Result<bool> {
    let file = std::fs::read_to_string("/proc/self/status")?;
    let lines: Vec<_> = file.split('\n').collect();

    for line in lines {
        if line.contains("Cpus_allowed_list") {
            let prop: Vec<_> = line.split_whitespace().collect();
            if prop.len() != 2 {
                return Ok(false);
            }
            let cpu_list: Vec<_> = prop[1].split('-').collect();
            //Only contiguous Cpu list allowed
            if cpu_list.len() != 2 {
                return Ok(false);
            }
            if let Some(cpus) = get_num_cpus() {
                let max_cpu = cpu_list[1].parse::<usize>()?;
                if max_cpu == cpus - 1 {
                    return Ok(true);
                } else {
                    return Ok(false);
                }
            }
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::debug_config::DebugConfig;
    use crate::virtualmachine::Cid;
    use crate::vm_profiles::{CpuTopology, VmProfile};

    fn create_context_for_test<'a>(
        config: &'a aidl::VirtualMachineRawConfig,
        vm_profile: Option<&'a VmProfile>,
        debug_config: &'a DebugConfig,
    ) -> RunContext<'a> {
        RunContext {
            config,
            debug_config,
            cid: 37 as Cid,
            temp_dir: Path::new("/does/not/matter"),
            console_out: None,
            console_in: None,
            log_out: None,
            devicetree_dump_out: None,
            audio: None,
            device_tree_overlays: Vec::new(),
            ramdump_mib: 0,
            swiotlb_mib: 0,
            start_suspended: false,
            shared_paths: Vec::new(),
            vm_profile,
        }
    }

    fn crosvm_command_for_test() -> CrosvmCommand {
        CrosvmCommand {
            arg0: OsString::new(),
            args: Vec::new(),
            preserved_fds: Vec::new(),
            cleaners: Some(HashMap::new()),
            balloon_enabled: false,
        }
    }

    #[test]
    fn test_add_cpu_arg_cpu_topology_match_host_all_cpus_allowed() {
        let config = aidl::VirtualMachineRawConfig {
            cpuOptions: aidl::CpuOptions { cpuTopology: aidl::CpuTopology::MatchHost(true) },
            ..Default::default()
        };
        let debug_config = Default::default();
        let context = create_context_for_test(&config, None, &debug_config);

        let mut command = crosvm_command_for_test();
        command.add_cpu_arg(&context, || Ok(true), || Some(5)).unwrap();

        let mut expected_args = Vec::new();
        expected_args.push(OsString::from("--host-cpu-topology".to_string()));
        if cfg!(target_arch = "aarch64") {
            if cfg!(virt_cpufreq_upstream) {
                expected_args.push(OsString::from("--virt-cpufreq-upstream".to_string()));
            } else {
                expected_args.push(OsString::from("--virt-cpufreq".to_string()));
            }
            expected_args.push(OsString::from("--cpus".to_string()));
            expected_args.push(OsString::from("sve=[auto=true]".to_string()));
        }
        assert_eq!(command.args, expected_args);
    }

    #[test]
    fn test_add_cpu_arg_cpu_topology_match_host_not_all_cpus_allowed() {
        let config = aidl::VirtualMachineRawConfig {
            cpuOptions: aidl::CpuOptions { cpuTopology: aidl::CpuTopology::MatchHost(true) },
            ..Default::default()
        };
        let debug_config = Default::default();
        let context = create_context_for_test(&config, None, &debug_config);

        let mut command = crosvm_command_for_test();
        command.add_cpu_arg(&context, || Ok(false), || Some(5)).unwrap();

        let mut expected_args = Vec::new();
        expected_args.push(OsString::from("--cpus".to_string()));
        if cfg!(target_arch = "aarch64") {
            expected_args.push(OsString::from("num-cores=5,sve=[auto=true]".to_string()));
        } else {
            expected_args.push(OsString::from("num-cores=5".to_string()));
        }
        assert_eq!(command.args, expected_args);
    }

    #[test]
    fn test_add_cpu_arg_cpu_topology_cpu_count() {
        let config = aidl::VirtualMachineRawConfig {
            cpuOptions: aidl::CpuOptions { cpuTopology: aidl::CpuTopology::CpuCount(3) },
            ..Default::default()
        };
        let debug_config = Default::default();
        let context = create_context_for_test(&config, None, &debug_config);

        let mut command = crosvm_command_for_test();
        command.add_cpu_arg(&context, || Ok(true), || Some(5)).unwrap();

        let mut expected_args = Vec::new();
        expected_args.push(OsString::from("--cpus".to_string()));
        if cfg!(target_arch = "aarch64") {
            expected_args.push(OsString::from("num-cores=3,sve=[auto=true]".to_string()));
        } else {
            expected_args.push(OsString::from("num-cores=3".to_string()));
        }
        assert_eq!(command.args, expected_args);
    }

    #[test]
    fn test_add_cpu_arg_with_vm_profiles_match_host_use_virtfreq_all_cpus_allowed() {
        let config = aidl::VirtualMachineRawConfig {
            cpuOptions: aidl::CpuOptions { cpuTopology: aidl::CpuTopology::MatchHost(true) },
            ..Default::default()
        };
        let profile = VmProfile {
            name: "test_profile".to_string(),
            sched: VmSchedProfile { cpu_topology: CpuTopology::MatchHost, use_virtfreq: true },
        };
        let debug_config = Default::default();
        let context = create_context_for_test(&config, Some(&profile), &debug_config);

        let mut command = crosvm_command_for_test();
        command.add_cpu_arg(&context, || Ok(true), || Some(5)).unwrap();

        let mut expected_args = Vec::new();
        expected_args.push(OsString::from("--host-cpu-topology".to_string()));
        if cfg!(target_arch = "aarch64") {
            if cfg!(virt_cpufreq_upstream) {
                expected_args.push(OsString::from("--virt-cpufreq-upstream".to_string()));
            } else {
                expected_args.push(OsString::from("--virt-cpufreq".to_string()));
            }
            expected_args.push(OsString::from("--cpus".to_string()));
            expected_args.push(OsString::from("sve=[auto=true]".to_string()));
        }
        assert_eq!(command.args, expected_args);
    }

    #[test]
    fn test_add_cpu_arg_with_vm_profiles_match_host_all_cpus_allowed() {
        let config = aidl::VirtualMachineRawConfig {
            cpuOptions: aidl::CpuOptions { cpuTopology: aidl::CpuTopology::MatchHost(true) },
            ..Default::default()
        };
        let profile = VmProfile {
            name: "test_profile".to_string(),
            sched: VmSchedProfile { cpu_topology: CpuTopology::MatchHost, use_virtfreq: false },
        };
        let debug_config = Default::default();
        let context = create_context_for_test(&config, Some(&profile), &debug_config);

        let mut command = crosvm_command_for_test();
        command.add_cpu_arg(&context, || Ok(true), || Some(5)).unwrap();

        let mut expected_args = Vec::new();
        expected_args.push(OsString::from("--host-cpu-topology".to_string()));
        if cfg!(target_arch = "aarch64") {
            expected_args.push(OsString::from("--cpus".to_string()));
            expected_args.push(OsString::from("sve=[auto=true]".to_string()));
        }
        assert_eq!(command.args, expected_args);
    }

    #[test]
    fn test_add_cpu_arg_with_vm_profiles_match_host_use_virtfreq_not_all_cpus_allowed() {
        let config = aidl::VirtualMachineRawConfig {
            cpuOptions: aidl::CpuOptions { cpuTopology: aidl::CpuTopology::MatchHost(true) },
            ..Default::default()
        };
        let profile = VmProfile {
            name: "test_profile".to_string(),
            sched: VmSchedProfile { cpu_topology: CpuTopology::MatchHost, use_virtfreq: true },
        };
        let debug_config = Default::default();
        let context = create_context_for_test(&config, Some(&profile), &debug_config);

        let mut command = crosvm_command_for_test();
        command.add_cpu_arg(&context, || Ok(false), || Some(7)).unwrap();

        let mut expected_args = Vec::new();
        expected_args.push(OsString::from("--cpus".to_string()));
        if cfg!(target_arch = "aarch64") {
            expected_args.push(OsString::from("num-cores=7,sve=[auto=true]".to_string()));
        } else {
            expected_args.push(OsString::from("num-cores=7".to_string()));
        }
        assert_eq!(command.args, expected_args);
    }

    #[test]
    fn test_add_cpu_arg_with_vm_profiles_num_cpus() {
        let config = aidl::VirtualMachineRawConfig {
            cpuOptions: aidl::CpuOptions { cpuTopology: aidl::CpuTopology::MatchHost(true) },
            ..Default::default()
        };
        let profile = VmProfile {
            name: "test_profile".to_string(),
            sched: VmSchedProfile { cpu_topology: CpuTopology::NumCpus(2), use_virtfreq: false },
        };
        let debug_config = Default::default();
        let context = create_context_for_test(&config, Some(&profile), &debug_config);

        let mut command = crosvm_command_for_test();
        command.add_cpu_arg(&context, || Ok(true), || Some(7)).unwrap();

        let mut expected_args = Vec::new();
        expected_args.push(OsString::from("--cpus".to_string()));
        if cfg!(target_arch = "aarch64") {
            expected_args.push(OsString::from("num-cores=2,sve=[auto=true]".to_string()));
        } else {
            expected_args.push(OsString::from("num-cores=2".to_string()));
        }
        assert_eq!(command.args, expected_args);
    }
}
