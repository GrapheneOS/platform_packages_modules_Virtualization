// Copyright 2021, The Android Open Source Project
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

//! Functions for running instances of `crosvm`.

mod args;
mod runner;
mod utils;

use utils::*;

pub use args::CrosvmCommand;
pub use runner::{
    CROSVM_CRASH_STATUS, CROSVM_GUEST_PANIC_STATUS, CROSVM_REBOOT_STATUS,
    CROSVM_START_ERROR_STATUS, CROSVM_WATCHDOG_REBOOT_STATUS, VmMetric,
};

use crate::aidl as I;
use crate::atom::write_vm_exited_stats_sync;
use crate::debug_config::DebugConfig;
use crate::virtualization_service::check_use_relaxed_microdroid_rollback_protection;
use crate::virtualmachine::{self, Cid, VirtualMachineCallbacks};
use anyhow::{Context, Error, Result, anyhow, bail, ensure};
use binder::{DeathRecipient, ParcelFileDescriptor, Strong};
use log::{debug, error, info, warn};
use nix::{
    errno::Errno,
    sys::epoll::{Epoll, EpollCreateFlags, EpollEvent, EpollFlags, EpollTimeout},
    sys::eventfd::EventFd,
    sys::wait::{Id, WaitPidFlag, WaitStatus, waitid},
    unistd::{Pid, Uid, User, dup},
};
use psi_rs::{PsiResource, PsiStallType, init_psi_monitor, parse_psi_line, register_psi_monitor};
use rpcbinder::{RpcServer, RpcSession};
use shared_child::SharedChild;
use std::borrow::Cow;
use std::cmp::min;
use std::collections::HashMap;
use std::fmt;
use std::fs::File;
use std::io::{Read, Seek};
use std::mem;
use std::os::unix::io::{AsFd, AsRawFd, FromRawFd, IntoRawFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, LazyLock, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tombstoned_client::{DebuggerdDumpType, TombstonedConnection};
use vm_profiles::VmSchedProfile;

/// virtio-console input usage is uncommon in AVF and it consumes a lot of memory (one page per
/// entry), so make the RX as small as possible.
/// The `virtio_drivers` crate requires a size of at least 2.
pub const CONSOLE_RX_QUEUE_SIZE: u32 = 2;
pub const CONSOLE_TX_QUEUE_SIZE: u32 = 32;

/// If the VM doesn't move to the Started state within this amount time, a hang-up error is
/// triggered.
static BOOT_HANGUP_TIMEOUT: LazyLock<Duration> = LazyLock::new(|| {
    let multiplier = hw_timeout_multiplier::vm_timeout_multiplier();
    // Cap multiplier at 50 to avoid having exceedingly large timeouts reaching infinity.
    Duration::from_secs(60 * multiplier)
});

/// The lifecycle state which the payload in the VM has reported itself to be in.
///
/// Note that the order of enum variants is significant; only forward transitions are allowed by
/// [`VmInstance::update_payload_state`].
#[derive(Copy, Clone, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum PayloadState {
    Starting,
    Started,
    Ready,
    Finished,
    Hangup, // Hasn't reached to Ready before timeout expires
}

/// Represents the state of a host directory shared with the guest.
#[derive(Debug, Clone)]
pub struct SharedDirectoryState {
    /// The host directory that is shared as the base (e.g., /storage/emulated/0).
    pub base_dir: PathBuf,
    /// The control socket path to manage the allowlist for this shared directory.
    pub socket_path: PathBuf,
    /// The list of host paths currently allowlisted under this shared directory.
    pub active_paths: Vec<PathBuf>,
}

const CROSVM_CONTROL_TIMEOUT_MS: u64 = 1000;

/// The current state of the VM itself.
pub enum VmState {
    /// The VM has not yet tried to start.
    NotStarted {
        ///The configuration needed to start the VM, if it has not yet been started.
        config: Box<CrosvmConfig>,
    },
    /// The VM has been started.
    Running {
        /// The crosvm child process.
        child: Arc<SharedChild>,
        /// The thread waiting for crosvm to finish.
        monitor_vm_exit_thread: JoinHandle<()>,
    },
    /// The VM is being shut down.
    ShuttingDown {
        // The receiver half of this channel will be closed when shutdown is finished.
        shutdown_finished_tx: mpsc::SyncSender<()>,
    },
    /// The VM died or was killed.
    Dead,
    /// The VM failed to start.
    Failed,
}

impl std::fmt::Debug for VmState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotStarted { .. } => f.write_str("not started"),
            Self::Running { .. } => f.write_str("running"),
            Self::ShuttingDown { .. } => f.write_str("shutting down"),
            Self::Dead => f.write_str("dead"),
            Self::Failed => f.write_str("failed"),
        }
    }
}

impl VmState {
    /// Tries to start the VM, if it is in the `NotStarted` state.
    ///
    /// Returns an error if the VM is in the wrong state, or fails to start.
    fn start(&mut self, instance: Arc<VmInstance>) -> Result<(), Error> {
        let state = mem::replace(self, VmState::Failed);
        if let VmState::NotStarted { config } = state {
            let mut config = *config;
            let cleaners = config.command.cleaners.take().unwrap();
            let detect_hangup = config.detect_hangup;

            let mut vhost_user_devices: Vec<SharedChild> = Vec::new();
            let (devices, control_sockets) = runner::run_virtiofs(
                &config,
                instance.requester_uid,
                &instance.temporary_directory,
            )?;
            vhost_user_devices.extend(devices);
            let shared_dirs = control_sockets
                .into_iter()
                .map(|(socket_path, base_dir)| SharedDirectoryState {
                    base_dir,
                    socket_path,
                    active_paths: Vec::new(),
                })
                .collect();
            *instance.shared_directories.lock().unwrap() = shared_dirs;
            vhost_user_devices.extend(runner::maybe_run_virtiosnd(&config)?);

            for shared_path in &config.shared_paths {
                if let Err(e) = wait_for_file(&shared_path.socket_path, 5) {
                    bail!("Error waiting for file: {}", e);
                }
            }
            if let Some(audio) = &config.audio {
                if let Err(e) = wait_for_file(&audio.socket_path, 5) {
                    bail!("Error waiting for file: {}", e);
                }
            }

            // Prepare the final command line arguments.
            let control_sock = create_crosvm_control_listener(&instance.crosvm_control_socket_path)
                .context("failed to create control listener")?;
            config.command.add_control_socket_arg(control_sock);

            // If this fails and returns an error, `self` will be left in the `Failed` state.
            let child = Arc::new(runner::run_vm(config.command)?);
            // The USB watcher list is registered with virtualizationservice from
            // registerGuestAgent (in virtualmachine/aidl.rs) once the guest agent reports in,
            // because crosvm's XHCI emulation can't deliver port events until the guest
            // kernel XHCI driver has initialised its event ring. Attaching earlier would
            // burn through hub ports.

            // It is too late to add a system API to control the ballooning behavior, so we
            // automically enable it only when the payload is granted
            // USE_RELAXED_MICRODROID_ROLLBACK_PROTECTION permission as a temporarily
            // solution. TODO(b/407079334): Replace with SystemApi.
            let trim_under_pressure = instance.balloon_enabled
                && check_use_relaxed_microdroid_rollback_protection().is_ok();

            let psi_thread_and_evt_fd = if trim_under_pressure {
                let psi_monitor_kill_event = Arc::new(EventFd::new()?);
                let psi_monitor_kill_event_clone = psi_monitor_kill_event.clone();
                let instance = instance.clone();
                Some((
                    thread::Builder::new().name("virt_psi_monitor".to_string()).spawn(
                        move || {
                            let mut expo_bo: u64 = 1;
                            // TODO: add metrics to see how often we restart the thread
                            while let Err(e) = psi_monitor(&instance, &psi_monitor_kill_event_clone)
                            {
                                error!("psi monitor failed: {e:#}");
                                virtualmachine::global_service()
                                    .unwrap()
                                    .forwardAtom(
                                        &I::Atom::PsiMonitorFailedReported(
                                            I::PsiMonitorFailedReported {
                                                exponentialBackoffSeconds: expo_bo
                                                    .try_into()
                                                    .unwrap(),
                                            },
                                        ),
                                        instance.requester_uid.try_into().unwrap(),
                                        &instance.name,
                                    )
                                    .unwrap_or_else(|e| {
                                        warn!("Failed to write PsiMonitorFailedReported atom: {e}");
                                    });
                                thread::sleep(Duration::from_secs(expo_bo));
                                // Exponential backoff, capped at 60 seconds. This number is
                                // arbitrary
                                expo_bo = min(expo_bo * 2, 60);
                            }
                        },
                    )?,
                    psi_monitor_kill_event,
                ))
            } else {
                None
            };

            let child_clone = child.clone();
            let instance_clone = instance.clone();
            let monitor_vm_exit_thread = thread::Builder::new()
                .name("vm_exit_monitor".to_string())
                .spawn(move || {
                    instance_clone.monitor_vm_exit(
                        child_clone,
                        vhost_user_devices,
                        psi_thread_and_evt_fd,
                        cleaners,
                    );
                })
                .expect("Failed to create vm_exit_monitor thread");

            if detect_hangup {
                let child_clone = child.clone();
                thread::Builder::new()
                    .name("hangup_monitor".to_string())
                    .spawn(move || {
                        instance.monitor_payload_hangup(child_clone);
                    })
                    .expect("Failed to create hangup_monitor thread");
            }

            // If it started correctly, update the state.
            *self = VmState::Running { child, monitor_vm_exit_thread };
            Ok(())
        } else {
            *self = state;
            bail!("VM already started or failed")
        }
    }
}

fn trigger_trim(instance: &Arc<VmInstance>) {
    // When the host is under memory pressure, send a trim request
    // Full contention detected, send a trim request
    if let Some(agent) = &*instance.microdroid_guest_agent.lock().unwrap() {
        if let Err(e) = agent.trimAsync() {
            error!("IMicrodroidGuestAgent::trimAsync failed: {e:#}");
        }
    }
}

fn psi_monitor(instance: &Arc<VmInstance>, psi_monitor_kill_event: &Arc<EventFd>) -> Result<()> {
    // monitor memory, inflate balloon if some contention exists
    // This will initialize a PSI monitor that monitors memory contention in
    // windows of 500_000us. If "Some" processes are stalled for a preiod of
    // 50_000us within the window period, an event gets fired.
    let mut memory_pressure_file =
        init_psi_monitor(PsiStallType::Some, 50000, 1000000, PsiResource::Memory)?;
    let epoll = Epoll::new(EpollCreateFlags::EPOLL_CLOEXEC)?;
    register_psi_monitor(&epoll, memory_pressure_file.as_fd(), 0)?;
    epoll
        .add(psi_monitor_kill_event.as_fd(), EpollEvent::new(EpollFlags::EPOLLIN, 1))
        .context("failed to register psi eventfd")?;

    // Wait on event
    let mut events = [EpollEvent::empty()];
    let mut rate_limiter: Option<Instant> = None;
    let mut last_was_full = false;
    loop {
        // Set timeout to -1, blocking indefinitely
        // https://man7.org/linux/man-pages/man2/epoll_wait.2.html
        let epoll_res = epoll.wait(&mut events, EpollTimeout::NONE);
        if let Err(e) = epoll_res {
            if e == Errno::EINTR {
                // Ignore interrupts and wait again
                continue;
            } else {
                return Err(e.into());
            }
        }
        match events[0].data() {
            0 => {
                let mut psi_info = String::new();
                memory_pressure_file.rewind().context("failed to rewind file")?;
                memory_pressure_file
                    .read_to_string(&mut psi_info)
                    .context("Failed to read PSI monitor to buffer")?;
                // Monitor both Some and Full contention monitors.
                // If the system was not under memory contention, and then becomes under memory
                // contention, send a trim request directly.
                // If the system was under "Some" contention and went to "Full" contention, send a
                // trim request directly.
                // If the system was under memory contention and detected new contention, check if
                // timeout was hit.
                let full_stats = psi_info
                    .lines()
                    .filter_map(|l| parse_psi_line(l, PsiStallType::Full).ok())
                    .next();
                let some_stats = psi_info
                    .lines()
                    .filter_map(|l| parse_psi_line(l, PsiStallType::Some).ok())
                    .next();
                let full_triggered = full_stats.is_some() && full_stats.unwrap().avg10 > 0.0;
                let some_triggered = some_stats.is_some() && some_stats.unwrap().avg10 > 0.0;
                let is_rate_limited = rate_limiter.is_some()
                    && rate_limiter.unwrap().elapsed() < Duration::from_secs(22);

                let should_trim = if is_rate_limited {
                    !last_was_full && full_triggered
                } else {
                    full_triggered || some_triggered
                };

                last_was_full = full_triggered;

                if should_trim {
                    rate_limiter = Some(Instant::now());
                    trigger_trim(instance);
                }
            }
            1 => {
                info!("psi_monitor: Epoll kill event triggered");
                // EventFD triggered, return
                return Ok(());
            }
            _ => {
                return Err(anyhow!("Unknown event received: {:?}", events[0]));
            }
        }
    }
}

/// A per-VM unique id representing the memory shared with guest.
/// This id is managed by virtmngr and has 1:1 mapping to GuestRegionId.
#[derive(PartialEq, Clone, Copy, Debug)]
pub struct SharedMemoryId(pub i32);

/// A unique id representing the memory shared with guest.
/// This id is managed by crosvm.
#[derive(Debug, PartialEq, Copy, Clone)]
pub struct GuestRegionId(pub u64);

// Information about memory (e.g. dmabuf) shared with guest.
struct SharedMemoryInfo {
    // A per-VM unique id representing the shared memory on the virtmngr side.
    // This id is returned from the `VmInstance::add_memory` API and returned back to the VM owner.
    // The VM owner can use this id later to remove the memory from guest.
    // See `add_memory` and `remove_memory` APIs of the `VmInstance`.
    id: SharedMemoryId,
    // Unique id representing the shared memory from the crosvm POV.
    // This id can be passed to the `crosvm_control::crosvm_unregister_memory` API to remove the
    // memory from guest.
    guest_region_id: GuestRegionId,
}

// Manages all the memory shared with guest.
struct SharedMemoryHandler {
    last_id: i32,
    mem_infos: Vec<SharedMemoryInfo>,
}

impl SharedMemoryHandler {
    fn new() -> Self {
        SharedMemoryHandler { last_id: 0, mem_infos: Vec::new() }
    }

    // TODO(b/457714108): consider having an opaque type instead of plain i32 here.
    fn add(&mut self, guest_region_id: GuestRegionId) -> SharedMemoryId {
        let id = SharedMemoryId(self.last_id);
        self.last_id = self.last_id.checked_add(1).expect("unexpected overflow");
        self.mem_infos.push(SharedMemoryInfo { id, guest_region_id });
        id
    }

    fn find(&self, id: &SharedMemoryId) -> Option<GuestRegionId> {
        self.mem_infos.iter().find(|m| m.id == *id).map(|m| m.guest_region_id)
    }

    fn remove(&mut self, id: &SharedMemoryId) -> bool {
        match self.mem_infos.iter().position(|m| m.id == *id) {
            Some(idx) => {
                self.mem_infos.swap_remove(idx);
                true
            }
            None => {
                error!("failed to find shared_memory_info with id {id:#?}");
                false
            }
        }
    }
}

/// Information about a particular instance of a VM which may be running.
pub struct VmInstance {
    /// The current state of the VM.
    pub vm_state: Mutex<VmState>,
    /// Condvar that is notified when `vm_state` changes.
    vm_state_changed_condvar: Condvar,
    /// Whether this VmInstance requires VirtualMachineService
    pub requires_vm_service: bool,
    /// Hold the reference to RpcServer running VirtualMachineService
    pub vm_service: Mutex<Option<RpcServer>>,
    /// The CID assigned to the VM for vsock communication.
    pub cid: Cid,
    /// Path to crosvm control socket
    crosvm_control_socket_path: PathBuf,
    /// The name of the VM.
    pub name: String,
    /// The instance ID of the VM.
    pub instance_id: [u8; 64],
    /// Whether the VM is a protected VM.
    pub protected: bool,
    /// Directory of temporary files used by the VM while it is running.
    pub temporary_directory: PathBuf,
    /// The UID of the process which requested the VM.
    pub requester_uid: u32,
    /// The PID of the process which requested the VM. Note that this process may no longer exist
    /// and the PID may have been reused for a different process, so this should not be trusted.
    pub requester_debug_pid: i32,
    /// Callbacks to clients of the VM.
    pub callbacks: VirtualMachineCallbacks,
    /// Guest agent running on the VM
    pub guest_agent: Mutex<Option<Strong<dyn I::IGuestAgent>>>,
    /// Persistent proxy to Microdroid-specific guest agent extension.
    pub microdroid_guest_agent: Mutex<Option<Strong<dyn I::IMicrodroidGuestAgent>>>,
    /// Port number where the guest agent is listening
    pub guest_agent_port: Mutex<Option<i32>>,
    /// Recorded metrics of VM such as timestamp or cpu / memory usage.
    pub vm_metric: Mutex<VmMetric>,
    // Whether virtio-balloon is enabled
    pub balloon_enabled: bool,
    /// List of vendor tee services this VM might access.
    pub vendor_tee_services: Vec<String>,
    /// List of host services this VM might access.
    pub host_services: Vec<String>,
    /// Represents a Key Encryption Key (KEK) stored on app's private data directory. This KEK is
    /// used to set up the encrypted store of guest.
    pub encrypted_store_kek: Option<Strong<dyn I::IEncryptedStoreKEK>>,
    /// The latest lifecycle state which the payload reported itself to be in.
    payload_state: Mutex<PayloadState>,
    /// Represents the condition that payload_state was updated
    payload_state_updated: Condvar,
    /// The human readable name of requester_uid
    requester_uid_name: String,
    /// Death recipient for the global service. (this doesn't implement Debug trait)
    pub global_service_death_recipient: Mutex<Option<DeathRecipient>>,
    /// Host console name
    pub host_console_name: Mutex<Option<String>>,
    /// Manages memory that was shared with guest.
    shared_memory_handler: Mutex<SharedMemoryHandler>,
    /// States of host directories shared with the guest.
    pub shared_directories: Mutex<Vec<SharedDirectoryState>>,
}

impl fmt::Display for VmInstance {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let adj = if self.protected { "Protected" } else { "Non-protected" };
        write!(
            f,
            "{} virtual machine \"{}\" (owner: {}, cid: {})",
            adj, self.name, self.requester_uid_name, self.cid
        )
    }
}

impl VmInstance {
    /// Validates the given config and creates a new `VmInstance` but doesn't start running it.
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        config: CrosvmConfig,
        temporary_directory: PathBuf,
        requester_uid: u32,
        requester_debug_pid: i32,
        requires_vm_service: bool,
        instance_id: [u8; 64],
        vendor_tee_services: Vec<String>,
        host_services: Vec<String>,
        encrypted_store_kek: Option<Strong<dyn I::IEncryptedStoreKEK>>,
    ) -> Result<VmInstance, Error> {
        let cid = config.cid;
        let name = config.name.clone();
        let protected = config.protected;
        let balloon_enabled = config.command.balloon_enabled;
        let requester_uid_name = User::from_uid(Uid::from_raw(requester_uid))
            .ok()
            .flatten()
            .map_or_else(|| format!("{requester_uid}"), |u| u.name);

        let instance = VmInstance {
            vm_state: Mutex::new(VmState::NotStarted { config: Box::new(config) }),
            vm_state_changed_condvar: Condvar::new(),
            requires_vm_service,
            vm_service: Mutex::new(None),
            cid,
            crosvm_control_socket_path: temporary_directory.join("crosvm.sock"),
            name,
            instance_id,
            protected,
            temporary_directory,
            requester_uid,
            requester_debug_pid,
            callbacks: Default::default(),
            guest_agent: Mutex::new(None),
            microdroid_guest_agent: Mutex::new(None),
            guest_agent_port: Mutex::new(None),
            vm_metric: Mutex::new(Default::default()),
            payload_state: Mutex::new(PayloadState::Starting),
            payload_state_updated: Condvar::new(),
            requester_uid_name,
            balloon_enabled,
            vendor_tee_services,
            host_services,
            encrypted_store_kek,
            global_service_death_recipient: Mutex::new(None),
            host_console_name: Mutex::new(None),
            shared_memory_handler: Mutex::new(SharedMemoryHandler::new()),
            shared_directories: Mutex::new(Vec::new()),
        };
        info!("{} created", &instance);
        Ok(instance)
    }

    /// Starts an instance of `crosvm` to manage the VM. The `crosvm` instance will be killed when
    /// the `VmInstance` is dropped.
    pub fn start(self: &Arc<Self>) -> Result<(), Error> {
        let mut vm_metric = self.vm_metric.lock().unwrap();
        vm_metric.start_timestamp = Some(Instant::now());
        let ret = self.vm_state.lock().unwrap().start(self.clone());
        if ret.is_ok() {
            info!("{} started", &self);
        }
        ret.with_context(|| format!("{} failed to start", &self))
    }

    /// Monitors the exit of the VM (i.e. termination of the `child` process). When that happens,
    /// handles the event by updating the state, noityfing the event to clients by calling
    /// callbacks, and removing temporary files for the VM.
    fn monitor_vm_exit(
        &self,
        child: Arc<SharedChild>,
        vhost_user_devices: Vec<SharedChild>,
        psi_thread_and_evt_fd: Option<(JoinHandle<()>, Arc<EventFd>)>,
        cleaners: HashMap<String, Box<Cleaner>>,
    ) {
        // VirtualizationServiceInternal has a strong reference to IVirtualMachine. Don't forget to
        // delete it. Otherwise there'll be a memory leak. When cfg early is set, this is skipped
        // because early_virtmgr does not interact with the global virtualizationservice.
        #[cfg(not(early))]
        scopeguard::defer! {
            let cid = self.cid.try_into().unwrap();
            if let Err(e) = virtualmachine::global_service().unwrap().unregisterVirtualMachine(cid) {
                error!("Failed to unregister virtual machine ({cid}): {e:?}");
            }
        }

        // Wait for the EXIT of the crosvm process, but thanks to WNOWAIT it remains in the
        // waitable state so that we can inspect /proc/<pid>/stat or status. Note however that we
        // can only measure guest runtime, but not maximum RSS because VmHWM is not available for
        // zombie process.
        let pid = Pid::from_raw(child.id() as i32);
        let result = waitid(Id::Pid(pid), WaitPidFlag::WEXITED | WaitPidFlag::WNOWAIT);
        match &result {
            Err(e) => error!("Error waiting for crosvm({}) instance to die: {}", child.id(), e),
            Ok(WaitStatus::Exited(..)) | Ok(WaitStatus::Signaled(..)) => {
                self.measure_vm_status(child.id());
            }
            Ok(wait_status) => {
                error!("Unexpected wait status from crosvm({}): {:?}", child.id(), wait_status);
            }
        }

        // Then we really reap the process.
        let result = child.wait();
        match &result {
            Err(e) => error!("Error waiting for crosvm({}) instance to die: {}", child.id(), e),
            Ok(status) => {
                info!("crosvm({}) exited with status {}", child.id(), status);
                if let Some(exit_status_code) = status.code() {
                    if exit_status_code == runner::CROSVM_WATCHDOG_REBOOT_STATUS {
                        info!("detected vcpu stall on crosvm");
                    }
                }
            }
        }

        let cleaner_context = CleanerContext { failure_reason: Mutex::new(String::new()) };
        cleaners.into_iter().for_each(|(name, cleaner)| {
            // Failure in a cleaner shouldn't stop running other cleaners.
            cleaner(&cleaner_context)
                .unwrap_or_else(|e| error!("Failed to run cleaner {name}: {e:?}"));
        });

        // In crosvm, when vhost_user frontend is dead, vhost_user backend device will detect and
        // exit. We can safely wait() for vhost user device after waiting crosvm main
        // process.
        for device in vhost_user_devices {
            match device.wait() {
                Ok(status) => {
                    info!("Vhost user device({}) exited with status {}", device.id(), status);
                    if !status.success() {
                        if let Some(code) = status.code() {
                            // vhost_user backend device exit with error code
                            error!(
                                "vhost user device({}) exited with error code: {}",
                                device.id(),
                                code
                            );
                        } else {
                            // The spawned child process of vhost_user backend device is
                            // killed by signal
                            error!("vhost user device({}) killed by signal", device.id());
                        }
                    }
                }
                Err(e) => {
                    error!("Error waiting for vhost user device({}) to die: {}", device.id(), e);
                }
            }
        }

        let failure_reason = cleaner_context.failure_reason.lock().unwrap();

        *self.vm_state.lock().unwrap() = VmState::Dead;
        self.vm_state_changed_condvar.notify_all();

        info!("{} exited", &self);

        // In case of hangup, the pipe doesn't give us any information because the hangup can't be
        // detected on the VM side (otherwise, it isn't a hangup), but in the
        // monitor_payload_hangup function below which updates the payload state to Hangup.
        let failure_reason =
            if failure_reason.is_empty() && self.payload_state() == PayloadState::Hangup {
                Cow::from("HANGUP")
            } else {
                Cow::from(failure_reason.clone())
            };

        self.handle_ramdump().unwrap_or_else(|e| error!("Error handling ramdump: {e}"));

        let death_reason = virtualmachine::to_death_reason(&result, &failure_reason);
        let exit_signal = runner::exit_signal(&result);

        let vm_metric = self.vm_metric.lock().unwrap();
        write_vm_exited_stats_sync(
            self.requester_uid as i32,
            &self.name,
            death_reason,
            exit_signal,
            &vm_metric,
        );

        self.callbacks.callback_on_died(self.cid, death_reason);

        if let Some((psi_thread, evt_fd)) = psi_thread_and_evt_fd {
            evt_fd.write(1).expect("failed to stop PSI thread");
            psi_thread.join().unwrap();
        }

        // Delete temporary files. The folder itself is removed by VirtualizationServiceInternal.
        virtualmachine::remove_temporary_files(&self.temporary_directory).unwrap_or_else(|e| {
            error!("Error removing temporary files from {:?}: {}", self.temporary_directory, e);
        });

        // Now that the VM is gone, shut down the VirtualMachineService server to eagerly free up
        // the server threads.
        let vm_service = self.vm_service.lock().unwrap();
        if let Some(service) = &*vm_service {
            if let Err(e) = service.shutdown() {
                error!("Failed to shutdown VirtualMachineService RPC Binder server: {e:#}");
            }
        }
    }

    /// Waits until payload is started, or timeout expires. When timeout occurs, kill
    /// the VM to prevent indefinite hangup and update the payload_state accordingly.
    fn monitor_payload_hangup(&self, child: Arc<SharedChild>) {
        debug!("Starting to monitor hangup for Microdroid({})", child.id());
        let (state, result) = self
            .payload_state_updated
            .wait_timeout_while(self.payload_state.lock().unwrap(), *BOOT_HANGUP_TIMEOUT, |s| {
                *s < PayloadState::Started
            })
            .unwrap();
        drop(state); // we are not interested in state
        let child_still_running = child.try_wait().ok() == Some(None);
        if result.timed_out() && child_still_running {
            error!(
                "Microdroid({}) failed to start payload within {} secs timeout. Shutting down.",
                child.id(),
                BOOT_HANGUP_TIMEOUT.as_secs()
            );
            self.update_payload_state(PayloadState::Hangup).unwrap();
            if let Err(e) = self.kill() {
                error!("Error stopping timed-out VM with CID {}: {:?}", child.id(), e);
            }
        }
    }

    fn measure_vm_status(&self, pid: u32) {
        runner::measure_vm_status(pid, &mut self.vm_metric.lock().unwrap());
    }

    /// Tells if VM is running or not
    pub fn is_vm_running(&self) -> bool {
        matches!(&*self.vm_state.lock().unwrap(), VmState::Running { .. })
    }

    /// Returns the last reported state of the VM payload.
    pub fn payload_state(&self) -> PayloadState {
        *self.payload_state.lock().unwrap()
    }

    /// Updates the payload state to the given value, if it is a valid state transition.
    pub fn update_payload_state(&self, new_state: PayloadState) -> Result<(), Error> {
        if new_state == PayloadState::Finished {
            if let VmState::Running { child, .. } = &*self.vm_state.lock().unwrap() {
                self.measure_vm_status(child.id());
            }
        }

        let mut state_locked = self.payload_state.lock().unwrap();
        // Only allow forward transitions, e.g. from starting to started or finished, not back in
        // the other direction.
        if new_state > *state_locked {
            *state_locked = new_state;
            self.payload_state_updated.notify_all();
            Ok(())
        } else {
            bail!("Invalid payload state transition from {:?} to {:?}", *state_locked, new_state)
        }
    }

    fn get_relative_path(host_path: &Path, shared_dir: &Path) -> Result<String> {
        let rel = host_path
            .strip_prefix(shared_dir)
            .map_err(|_| anyhow!("Requested path is not under the shared directory"))?;
        let rel_str = rel.to_str().ok_or_else(|| anyhow!("Path contains invalid UTF-8"))?;
        if rel_str.is_empty() { Ok("/".to_string()) } else { Ok(format!("/{}", rel_str)) }
    }

    fn validate_and_canonicalize_path(&self, host_path_str: &str) -> Result<PathBuf> {
        if !avf_aconfig::selective_host_file_sharing() {
            bail!("selective_host_file_sharing flag is disabled");
        }

        let host_path = Path::new(host_path_str);
        let host_path = host_path
            .canonicalize()
            .map_err(|_| anyhow!("Failed to canonicalize the requested path"))?;
        if !host_path.is_absolute() {
            bail!("Path must be absolute");
        }

        if host_path.components().any(|c| c == std::path::Component::ParentDir) {
            bail!("Permission denied: paths with '..' are forbidden.");
        }

        let user_id = uid_to_user_id(self.requester_uid);
        let shared_dir = shared_dir_for_user(user_id);
        if host_path.starts_with(shared_dir.join("Android")) {
            bail!("Permission denied: sharing /Android paths is forbidden.");
        }

        Ok(host_path)
    }

    fn crosvm_client_fs_allowlist_add(socket_path: &Path, relative_path: &str) -> Result<bool> {
        let path_cstring = std::ffi::CString::new(relative_path.as_bytes())
            .map_err(|_| anyhow!("Invalid path: contains null byte"))?;
        let path_ptrs = [path_cstring.as_ptr()];

        use std::os::unix::ffi::OsStrExt;
        let socket_path_cstring = std::ffi::CString::new(socket_path.as_os_str().as_bytes())
            .map_err(|_| anyhow!("Invalid socket path: contains null byte"))?;

        // Safety:
        // 1. `socket_path_cstring` and all pointers in `path_ptrs` are valid, null-terminated C
        //    strings.
        // 2. These C strings only need to live for the duration of this FFI call, as the underlying
        //    `crosvm_control` implementation copies them into owned Rust structures immediately.
        let success = unsafe {
            crosvm_control::crosvm_device_client_fs_allowlist_add(
                socket_path_cstring.as_ptr(),
                path_ptrs.as_ptr(),
                path_ptrs.len(),
                CROSVM_CONTROL_TIMEOUT_MS,
            )
        };
        Ok(success)
    }

    fn crosvm_client_fs_allowlist_remove(socket_path: &Path, relative_path: &str) -> Result<bool> {
        let path_cstring = std::ffi::CString::new(relative_path.as_bytes())
            .map_err(|_| anyhow!("Invalid path: contains null byte"))?;
        let path_ptrs = [path_cstring.as_ptr()];

        use std::os::unix::ffi::OsStrExt;
        let socket_path_cstring = std::ffi::CString::new(socket_path.as_os_str().as_bytes())
            .map_err(|_| anyhow!("Invalid socket path: contains null byte"))?;

        // Safety:
        // 1. `socket_path_cstring` and all pointers in `path_ptrs` are valid, null-terminated C
        //    strings.
        // 2. These C strings only need to live for the duration of this FFI call, as the underlying
        //    `crosvm_control` implementation copies them into owned Rust structures immediately.
        let success = unsafe {
            crosvm_control::crosvm_device_client_fs_allowlist_remove(
                socket_path_cstring.as_ptr(),
                path_ptrs.as_ptr(),
                path_ptrs.len(),
                CROSVM_CONTROL_TIMEOUT_MS,
            )
        };
        Ok(success)
    }

    /// Dynamically shares a host directory with the guest VM at runtime.
    pub fn share_directory(&self, host_path_str: &str) -> Result<bool> {
        let host_path = self.validate_and_canonicalize_path(host_path_str)?;

        let mut shared_dirs = self
            .shared_directories
            .lock()
            .map_err(|_| anyhow!("Failed to lock shared_directories: poisoned"))?;

        let sd = shared_dirs
            .iter_mut()
            .find(|sd| host_path.starts_with(&sd.base_dir))
            .ok_or_else(|| anyhow!("No matching shared directory found"))?;

        if sd.active_paths.contains(&host_path) {
            return Ok(false);
        }

        let relative_path = Self::get_relative_path(&host_path, &sd.base_dir)?;
        let success = Self::crosvm_client_fs_allowlist_add(&sd.socket_path, &relative_path)?;

        if success {
            sd.active_paths.push(host_path);
            Ok(true)
        } else {
            debug!("Failed to add path to allowlist via crosvm_control: {:?}", relative_path);
            bail!("Failed to add path to allowlist via crosvm_control");
        }
    }

    /// Dynamically unshares a host directory with the guest VM at runtime.
    pub fn unshare_directory(&self, host_path_str: &str) -> Result<bool> {
        let host_path = self.validate_and_canonicalize_path(host_path_str)?;

        let mut shared_dirs = self
            .shared_directories
            .lock()
            .map_err(|_| anyhow!("Failed to lock shared_directories: poisoned"))?;

        let sd = match shared_dirs.iter_mut().find(|sd| sd.active_paths.contains(&host_path)) {
            Some(sd) => sd,
            None => return Ok(false),
        };

        let relative_path = Self::get_relative_path(&host_path, &sd.base_dir)?;
        let success = Self::crosvm_client_fs_allowlist_remove(&sd.socket_path, &relative_path)?;

        if success {
            if let Some(pos) = sd.active_paths.iter().position(|x| *x == host_path) {
                sd.active_paths.swap_remove(pos);
            }
            Ok(true)
        } else {
            debug!("Failed to remove path from allowlist via crosvm_control: {:?}", relative_path);
            bail!("Failed to remove path from allowlist via crosvm_control");
        }
    }

    fn try_shutdown(&self) -> bool {
        if let Some(guest_agent) = &*self.guest_agent.lock().unwrap() {
            info!("Asking VM (name: {}, cid: {}) to shut down", self.name, self.cid);
            // If a guest agent was registered, the VM is assumed to support graceful shutdown.
            // Return true to give it more time to shutdown.
            let _ =
                guest_agent.shutdownAsync().map_err(|e| error!("Failed to ask shut down: {e:?}"));
            return true;
        }
        false
    }

    /// Kills the crosvm instance, if it is running. We try to shut it down gracefully, if guest
    /// agent is installed there. If not, or the shutdown didn't finish on time, the VM is forcibly
    /// shut down. In-flight data in the VM may be affected!
    pub fn kill(&self) -> Result<(), Error> {
        let mut vm_state_mg = self.vm_state.lock().unwrap();
        match &*vm_state_mg {
            VmState::Running { .. } => {
                // We use an `mpsc` in a backwards way as a poor man's broadcast channel. The
                // buffer is set to 0 to make this into a "rendezvous channel". Code that wants to
                // wait for shutdown to finish will `send` on the channel, which will block until
                // we `recv` (we never do) or `drop`.
                let (shutdown_finished_tx, shutdown_finished_rx) = mpsc::sync_channel(0);

                let vm_state = std::mem::replace(
                    &mut *vm_state_mg,
                    VmState::ShuttingDown { shutdown_finished_tx },
                );
                drop(vm_state_mg); // make sure self.vm_state is not held

                let VmState::Running { child, monitor_vm_exit_thread } = vm_state else {
                    unreachable!();
                };

                self.measure_vm_status(child.id());

                if !self.try_shutdown() {
                    let id = child.id();
                    warn!(
                        "Killing VM (name: {}, cid: {}) forcibly. Data might be corrupted!!!",
                        self.name, self.cid
                    );
                    child.kill().with_context(|| format!("Error killing crosvm({id}) instance"))?;
                }

                // Wait until the VM moves out of the ShuttingDown state. When the VM is shut down
                // or killed, the state is set to Dead. See monitor_vm_exit_thread.
                // In nested virtualization environments, operations may be slower, scale the
                // timeout accordingly
                let hw_timeout_multiplier = hw_timeout_multiplier::vm_timeout_multiplier();
                let shutdown_timeout = Duration::from_secs(5 * hw_timeout_multiplier);
                let result = self
                    .vm_state_changed_condvar
                    .wait_timeout_while(self.vm_state.lock().unwrap(), shutdown_timeout, |state| {
                        matches!(state, VmState::ShuttingDown { .. })
                    })
                    .unwrap();
                if result.1.timed_out() {
                    warn!(
                        "Failed to shut down the VM in {shutdown_timeout:?}. Killing. Data might be corrupted!."
                    );
                    child.kill().unwrap();
                }
                drop(result); // unlock self.vm_state to avoid deadlock with the vm_exit thread.

                // Wait once again. If the graceful shutdown was successful, this will return
                // immediately.
                monitor_vm_exit_thread.join().unwrap();

                // Drop the channel to signal shutdown is finished.
                // Done explicitly just for code visibility.
                drop(shutdown_finished_rx);
            }
            VmState::ShuttingDown { shutdown_finished_tx } => {
                let shutdown_finished_tx = shutdown_finished_tx.clone();
                drop(vm_state_mg); // make sure self.vm_state is not held

                // Wait for the shutdown to finish.
                //
                // We might consider adding a timeout here just in case, but note that, if this has
                // a case where it blocks indefinitely, then the `Running` branch above must have
                // such a case a well (because it never dropped the other half).
                #[allow(clippy::single_match)]
                match shutdown_finished_tx.send(()) {
                    Ok(()) => unreachable!(),
                    Err(mpsc::SendError(())) => {} // success!
                }
            }
            VmState::NotStarted { .. } | VmState::Dead | VmState::Failed => {
                drop(vm_state_mg); // make sure self.vm_state is not held

                // TODO: if it were ever running, we may still need to join
                // logging handles, in monitor_vm_exit.
                bail!("VM is not running")
            }
        }

        Ok(())
    }

    /// Returns current virtio-balloon size.
    pub fn get_actual_memory_balloon_bytes(&self) -> Result<u64, Error> {
        Ok(self.get_balloon_stats()?.0)
    }

    fn get_balloon_stats(&self) -> Result<(u64, crosvm_control::BalloonStatsFfi), Error> {
        if !self.is_vm_running() {
            bail!("get_actual_memory_balloon_bytes when VM is not running");
        }
        if !self.balloon_enabled {
            bail!("virtio-balloon is not enabled");
        }
        let socket_path_cstring = path_to_cstring(&self.crosvm_control_socket_path);
        let mut stats = crosvm_control::BalloonStatsFfi {
            swap_in: 0,
            swap_out: 0,
            major_faults: 0,
            minor_faults: 0,
            free_memory: 0,
            total_memory: 0,
            available_memory: 0,
            disk_caches: 0,
            hugetlb_allocations: 0,
            hugetlb_failures: 0,
            shared_memory: 0,
            unevictable_memory: 0,
        };
        let mut balloon_actual = 0u64;
        // SAFETY: Pointers are valid for the lifetime of the call.
        let success = unsafe {
            crosvm_control::crosvm_client_balloon_stats(
                socket_path_cstring.as_ptr(),
                &mut stats,
                &mut balloon_actual,
            )
        };
        if !success {
            bail!("Error requesting balloon stats");
        }
        Ok((balloon_actual, stats))
    }

    /// Inflates the virtio-balloon to `num_bytes` to reclaim guest memory. Called in response to
    /// memory-trimming notifications.
    pub fn set_memory_balloon(&self, num_bytes: u64) -> Result<(), Error> {
        if !self.is_vm_running() {
            bail!("set_memory_balloon when VM is not running");
        }
        if !self.balloon_enabled {
            bail!("virtio-balloon is not enabled");
        }
        let socket_path_cstring = path_to_cstring(&self.crosvm_control_socket_path);
        // SAFETY: Pointer is valid for the lifetime of the call.
        let success = unsafe {
            crosvm_control::crosvm_client_balloon_vms(socket_path_cstring.as_ptr(), num_bytes)
        };
        if !success {
            bail!("Error sending balloon adjustment");
        }
        Ok(())
    }

    /// Checks if ramdump has been created. If so, send it to tombstoned.
    fn handle_ramdump(&self) -> Result<(), Error> {
        let ramdump_path = self.temporary_directory.join("ramdump");
        if !ramdump_path.as_path().try_exists()? {
            return Ok(());
        }
        if std::fs::metadata(&ramdump_path)?.len() > 0 {
            Self::send_ramdump_to_tombstoned(&ramdump_path)?;
        }
        Ok(())
    }

    fn send_ramdump_to_tombstoned(ramdump_path: &Path) -> Result<(), Error> {
        let mut input = File::open(ramdump_path)
            .context(format!("Failed to open ramdump {ramdump_path:?} for reading"))?;

        let pid = std::process::id() as i32;
        let conn = TombstonedConnection::connect(pid, DebuggerdDumpType::Tombstone)
            .context("Failed to connect to tombstoned")?;
        let mut output = conn
            .text_output
            .as_ref()
            .ok_or_else(|| anyhow!("Could not get file to write the tombstones on"))?;

        std::io::copy(&mut input, &mut output).context("Failed to send ramdump to tombstoned")?;
        info!("Ramdump {ramdump_path:?} sent to tombstoned");

        conn.notify_completion()?;
        Ok(())
    }

    /// Suspends the VM's vCPUs.
    pub fn suspend(&self) -> Result<(), Error> {
        let socket_path_cstring = path_to_cstring(&self.crosvm_control_socket_path);
        // SAFETY: Pointer is valid for the lifetime of the call.
        let success =
            unsafe { crosvm_control::crosvm_client_suspend_vm(socket_path_cstring.as_ptr()) };
        if !success {
            bail!("Failed to suspend VM");
        }
        Ok(())
    }

    /// Resumes the VM's vCPUs.
    pub fn resume(&self) -> Result<(), Error> {
        let socket_path_cstring = path_to_cstring(&self.crosvm_control_socket_path);
        // SAFETY: Pointer is valid for the lifetime of the call.
        let success =
            unsafe { crosvm_control::crosvm_client_resume_vm(socket_path_cstring.as_ptr()) };
        if !success {
            bail!("Failed to resume VM");
        }
        Ok(())
    }

    /// Performs full resume of VM.
    pub fn resume_full(&self) -> Result<(), Error> {
        let socket_path_cstring = path_to_cstring(&self.crosvm_control_socket_path);
        // SAFETY: Pointer is valid for the lifetime of the call.
        let success =
            unsafe { crosvm_control::crosvm_client_resume_vm_full(socket_path_cstring.as_ptr()) };
        if !success {
            bail!("Failed to resume VM");
        }
        Ok(())
    }

    /// Sets the guest agent for this VM.
    pub fn set_guest_agent(&self, port: i32) {
        let session = RpcSession::new();

        let Ok(guest_agent) = session
            .setup_vsock_client::<dyn I::IGuestAgent>(self.cid, port as u32)
            .map_err(|e| error!("Failed to connect to guest agent port {e:#}"))
        else {
            return;
        };

        let microdroid_agent = match guest_agent.getAgentExtension(
            <I::BnMicrodroidGuestAgent as binder::binder_impl::Remotable>::get_descriptor(),
        ) {
            Ok(Some(binder)) => binder.into_interface::<dyn I::IMicrodroidGuestAgent>().ok(),
            _ => None,
        };

        *self.guest_agent.lock().unwrap() = Some(guest_agent.clone());
        *self.microdroid_guest_agent.lock().unwrap() = microdroid_agent;
        *self.guest_agent_port.lock().unwrap() = Some(port);
        self.vm_state_changed_condvar.notify_all();
        info!("VM with CID {} has registered a guest agent on port {}", self.cid, port);
    }

    /// Adds memory to the guest VM.
    pub fn add_memory(
        &self,
        fd: OwnedFd,
        offset: u64,
        range_start: u64,
        range_end: u64,
        cacheable: bool,
    ) -> Result<SharedMemoryId> {
        let mut shared_memory_handler_guard = self.shared_memory_handler.lock().unwrap();
        let socket_path_cstring = path_to_cstring(&self.crosvm_control_socket_path);
        let memory_args = crosvm_control::AddMemoryArgs {
            fd: crosvm_control::FdWrapper { linux_fd: fd.into_raw_fd() },
            offset,
            range_start,
            range_end,
            cache_coherent: cacheable,
            _reserved: 0,
        };
        let mut guest_region_id: u64 = 0;
        // SAFETY: Pointer is valid for the lifetime of the call. `crosvm_register_memory` takes
        // ownership of the raw fd.
        let success = unsafe {
            crosvm_control::crosvm_register_memory(
                socket_path_cstring.as_ptr(),
                &memory_args,
                &mut guest_region_id,
            )
        };
        ensure!(success, "crosvm_register_memory failed");
        Ok(shared_memory_handler_guard.add(GuestRegionId(guest_region_id)))
    }

    /// Removes memory from the guest VM.
    pub fn remove_memory(&self, memory_id: &SharedMemoryId) -> Result<()> {
        let mut shared_memory_handler_guard = self.shared_memory_handler.lock().unwrap();
        let guest_region_id = shared_memory_handler_guard
            .find(memory_id)
            .ok_or_else(|| anyhow!("can't find shared memory with id {memory_id:#?}"))?;
        let socket_path_cstring = path_to_cstring(&self.crosvm_control_socket_path);
        // SAFETY: Pointer is valid for the lifetime of the call.
        let success = unsafe {
            crosvm_control::crosvm_unregister_memory(
                socket_path_cstring.as_ptr(),
                guest_region_id.0,
            )
        };
        ensure!(success, "crosvm_unregister_memory failed");
        shared_memory_handler_guard.remove(memory_id);
        Ok(())
    }

    /// Returns the vm fd of this VM.
    pub fn get_vm_fd(&self) -> Result<OwnedFd> {
        let socket_path_cstring = path_to_cstring(&self.crosvm_control_socket_path);
        // TODO(ioffe): crosvm_control should have HYPERVISOR_UNSPECIFIED?
        let mut vm_desc = crosvm_control::VmDescriptorFfi {
            hypervisor: crosvm_control::HYPERVISOR_KVM,
            descriptor: crosvm_control::HypervisorSpecificVmDescriptorFfi { vm_fd: -1 },
        };
        // SAFETY: Pointers are valid for the lifetime of the call.
        let success = unsafe {
            crosvm_control::crosvm_get_vm_descriptor(socket_path_cstring.as_ptr(), &mut vm_desc)
        };
        ensure!(success, "crosvm_get_vm_descriptor failed");
        // SAFETY: `vm_desc.descriptor.vm_fd` is a valid vm fd.
        unsafe { Ok(OwnedFd::from_raw_fd(vm_desc.descriptor.vm_fd)) }
    }

    pub fn add_display(&self, config: &I::DisplayConfig) -> Result<()> {
        let socket_path_cstring = path_to_cstring(&self.crosvm_control_socket_path);

        // SAFETY: The provided pointer points to a valid C string containing the socket path.
        let success = unsafe {
            crosvm_control::crosvm_client_gpu_display_add(
                socket_path_cstring.as_ptr(),
                config.width.try_into()?,
                config.height.try_into()?,
                config.refreshRate.try_into()?,
                config.horizontalDpi.try_into()?,
                config.verticalDpi.try_into()?,
            )
        };
        ensure!(success, "Failed to add display");

        // TODO(b/427895310): Return the display ID from add_display
        Ok(())
    }

    pub fn remove_display(&self, display_id: i32) -> Result<()> {
        let socket_path_cstring = path_to_cstring(&self.crosvm_control_socket_path);

        // SAFETY: The provided pointer points to a valid C string containing the socket path.
        let success = unsafe {
            crosvm_control::crosvm_client_gpu_display_remove(
                socket_path_cstring.as_ptr(),
                display_id as u32,
            )
        };
        ensure!(success, "Failed to remove display: {}", display_id);
        Ok(())
    }

    pub fn list_displays(&self) -> Result<Vec<I::VirtualMachineDisplay>> {
        let socket_path_cstring = path_to_cstring(&self.crosvm_control_socket_path);
        let max_displays = crosvm_control::crosvm_client_max_gpu_displays();
        let mut entries = vec![zerocopy::FromZeros::new_zeroed(); max_displays];

        // SAFETY: The socket_path pointer points to a valid C string. The entries pointer
        // points to a valid contiguous array of size max_displays.
        let num_displays = unsafe {
            crosvm_control::crosvm_client_gpu_display_list(
                socket_path_cstring.as_ptr(),
                entries.as_mut_ptr(),
                max_displays as isize,
            )
        };

        if num_displays < 0 {
            bail!("Failed to list displays");
        }

        Ok(entries[0..num_displays as usize]
            .iter()
            .map(|d| I::VirtualMachineDisplay {
                id: d.id as i32,
                config: I::DisplayConfig {
                    width: d.width as i32,
                    height: d.height as i32,
                    horizontalDpi: d.horizontal_dpi as i32,
                    verticalDpi: d.vertical_dpi as i32,
                    refreshRate: d.refresh_rate as i32,
                },
            })
            .collect())
    }

    pub fn attach_usb_device_fd(&self, device_fd: &ParcelFileDescriptor) -> Result<()> {
        let raw_fd = device_fd.as_raw_fd();
        // crosvm's validate_raw_fd rejects FDs with FD_CLOEXEC set (binder ParcelFileDescriptor
        // sets it). We must call libc::dup(2) which clears the CLOEXEC flag on the duplicated
        // FD, allowing the validation inside crosvm to pass.
        let owned_dup = dup(device_fd).map_err(|e| anyhow!("dup({raw_fd}) failed: {e}"))?;
        let dev_path = PathBuf::from(format!("/proc/self/fd/{}", owned_dup.as_raw_fd()));
        info!(
            "attach_usb_device_fd: socket={} dev_path={} (orig fd={raw_fd})",
            self.crosvm_control_socket_path.display(),
            dev_path.display()
        );
        let result = vm_control::client::do_usb_attach(&self.crosvm_control_socket_path, &dev_path)
            .map_err(|e| anyhow!("do_usb_attach error: {e:?}"))?;
        // Explicitly drop owned_dup here to extend the duplicated FD lifetime until
        // do_usb_attach (which is synchronous) finishes executing. If not explicitly dropped,
        // Rust's NLL optimization might close the FD before do_usb_attach opens the procfs path,
        // resulting in EBADF.
        drop(owned_dup);
        match result {
            vm_control::UsbControlResult::Ok { port } => {
                info!("USB attached at port {port}");
                Ok(())
            }
            other => bail!("do_usb_attach returned non-Ok variant: {other:?}"),
        }
    }

    pub fn detach_usb_devices_by_vid_pid(&self, vendor_id: u16, product_id: u16) -> Result<()> {
        let socket_path = &self.crosvm_control_socket_path;
        let listing = vm_control::client::do_usb_list(socket_path)
            .map_err(|e| anyhow!("do_usb_list error: {e:?}"))?;
        let devices = match listing {
            vm_control::UsbControlResult::Devices(devs) => devs,
            other => bail!("do_usb_list returned non-Devices variant: {other:?}"),
        };
        for d in devices.iter().filter(|d| d.valid()) {
            if d.vendor_id == vendor_id && d.product_id == product_id {
                info!(
                    "detach_usb_devices_by_vid_pid: detaching port={} {:04x}:{:04x}",
                    d.port, d.vendor_id, d.product_id
                );
                if let Err(e) = vm_control::client::do_usb_detach(socket_path, d.port) {
                    warn!("do_usb_detach(port={}) failed: {e:?}", d.port);
                }
            }
        }
        Ok(())
    }
}

/// All information needed for running crosvm
pub struct CrosvmConfig {
    pub cid: Cid,
    pub name: String,
    pub shared_paths: Vec<SharedPathConfig>,
    pub audio: Option<AudioConfig>,
    pub protected: bool,
    pub detect_hangup: bool,
    pub command: CrosvmCommand,
}

/// Shared path between host and guest VM.
#[derive(Debug, Clone)]
pub struct SharedPathConfig {
    pub path: String,
    pub host_uid: i32,
    pub host_gid: i32,
    pub guest_uid: i32,
    pub guest_gid: i32,
    pub mask: i32,
    pub tag: String,
    pub socket_path: String,
}

/// Configuration for setting up a vhost-user snd device
#[derive(Debug, Clone)]
pub struct AudioConfig {
    pub use_microphone: bool,
    pub use_speaker: bool,
    pub socket_path: String,
}

/// All information needed for running crosvm
pub struct RunContext<'a> {
    pub config: &'a I::VirtualMachineRawConfig,
    pub debug_config: &'a DebugConfig,
    pub cid: Cid,
    pub temp_dir: &'a Path,
    pub console_out: Option<&'a ParcelFileDescriptor>,
    pub console_in: Option<&'a ParcelFileDescriptor>,
    pub log_out: Option<&'a ParcelFileDescriptor>,
    pub devicetree_dump_out: Option<&'a ParcelFileDescriptor>,
    pub device_tree_overlays: Vec<File>,
    pub shared_paths: Vec<SharedPathConfig>,
    pub audio: Option<AudioConfig>,
    pub swiotlb_mib: u32,
    pub ramdump_mib: u32,
    pub start_suspended: bool,
    pub sched_profile: &'a VmSchedProfile,
}

pub type Cleaner = dyn FnOnce(&CleanerContext) -> Result<()> + Send;

pub struct CleanerContext {
    pub failure_reason: Mutex<String>,
}

// This is a duplicate of the check done by pvmfw.
// We do it in virtmgr just to fail fast without even trying to boot a VM with invalid name.
pub fn is_valid_vm_name(name: &str) -> bool {
    name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

pub struct SwiotlbEstimateInputs {
    pub guest_page_size: u32,
    pub block_count: u32,
    pub console_count: u32,
    pub balloon: bool,
    pub vcpu_count: u32,
}

/// Estimate needed size of SWIOTLB based on crosvm and Linux kernel implementation details and
/// workload guesses.
///
/// Since it is based on implementations details of other projects, it is bound to go stale.
///
/// Optimized for microdroid. Custom VMs may want to set an explicit swiotlb size in their
/// configs.
pub fn estimate_swiotlb_usage_mib(inputs: SwiotlbEstimateInputs) -> u32 {
    fn align(x: u32, alignment: u32) -> u32 {
        (x + alignment) & alignment
    }
    // virtio split queue data structure size, based on virtio spec.
    let virtq_size = |entries: u32| -> u32 {
        // Assume any extra space in the last page is wasted.
        align(
            align(16 * entries, 16) + align(6 + 2 * entries, 2) + align(6 + 8 * entries, 4),
            inputs.guest_page_size,
        )
    };

    let mut total = 0;

    // virtio vsock.
    total += [
        // event queue.
        virtq_size(256),
        // tx queue.
        virtq_size(256),
        // rx queue.
        virtq_size(256),
        // Linux eagerly fills the rx queue with requests, one page each.
        256 * inputs.guest_page_size,
    ]
    .iter()
    .sum::<u32>();

    // virtio console.
    total += inputs.console_count
        * [
            // tx queue.
            virtq_size(CONSOLE_TX_QUEUE_SIZE),
            // rx queue.
            virtq_size(CONSOLE_RX_QUEUE_SIZE),
            // Linux eagerly fills the rx queue with requests, one page each.
            CONSOLE_RX_QUEUE_SIZE * inputs.guest_page_size,
        ]
        .iter()
        .sum::<u32>();

    // virtio block.
    total += inputs.block_count
        * [
            // crosvm gives 16 queues.
            16 * virtq_size(256),
        ]
        .iter()
        .sum::<u32>();

    // virtio balloon.
    if inputs.balloon {
        // Expected queues: inflate, deflate, stats, reporting
        total += 4 * virtq_size(128);
    }

    // Guess at workload dependant peak memory needs.
    //
    // This was chosen by making it just large enough to boot Microdroid, then adding 2 MiB.
    // Scale with vCPU count above 10 to avoid swiotlb buffer exhaustion on high core count hosts
    // without regressing memory usage for standard <= 10 vCPU devices.
    // TODO: Take guest_page_size into account as it might impact 16k VMs.
    let extra_vcpus = inputs.vcpu_count.saturating_sub(10);
    total += 4 * 1024 * 1024 + extra_vcpus * 2 * 1024 * 1024;

    total.div_ceil(1024 * 1024)
}

pub fn get_swiotlb_mib(config: &I::VirtualMachineRawConfig, sched_profile: &VmSchedProfile) -> u32 {
    if !config.protectedVm {
        0
    } else if config.swiotlbMib > 0 {
        config.swiotlbMib.try_into().unwrap()
    } else {
        let vcpu_count = sched_profile.get_num_vcpus().unwrap() as u32;
        estimate_swiotlb_usage_mib(SwiotlbEstimateInputs {
            guest_page_size: 4096, // TODO: Use real page size.
            block_count: config.disks.len().try_into().unwrap(),
            console_count: 3,
            balloon: config.balloon,
            vcpu_count,
        })
    }
}

pub fn get_ramdump_mib(config: &I::VirtualMachineRawConfig, debug_config: &DebugConfig) -> u32 {
    let using_gki =
        if !cfg!(vendor_module) { false } else { config.osName.starts_with("microdroid_gki-") };
    if debug_config.is_ramdump_needed() && !using_gki {
        // x86_64 requires a larger crashkernel reservation than arm64. The crash kernel
        // uses SPARSEMEM_VMEMMAP which requires 2MB of physically-contiguous memory per
        // 128MB memory section at crash-kernel boot time. For a 256MB VM there are two
        // sections (4MB vmemmap) plus the uncompressed kernel image (~10MB) and early
        // allocations, so 17M is insufficient. 32M provides enough headroom for VMs up
        // to ~1GB without significantly impacting guest-visible memory.
        let base = if cfg!(target_arch = "x86_64") {
            if cfg!(microdroid_kernel_618) { 34 } else { 32 }
        } else {
            if cfg!(microdroid_kernel_618) { 19 } else { 17 }
        };
        base + get_swiotlb_mib(config, &VmSchedProfile::default())
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_estimate_swiotlb_basic_1vcpu() {
        assert_eq!(
            estimate_swiotlb_usage_mib(SwiotlbEstimateInputs {
                guest_page_size: 4096,
                block_count: 3,
                console_count: 3,
                balloon: true,
                vcpu_count: 1,
            }),
            6
        );
    }

    #[test]
    fn test_estimate_swiotlb_4vcpus() {
        assert_eq!(
            estimate_swiotlb_usage_mib(SwiotlbEstimateInputs {
                guest_page_size: 4096,
                block_count: 3,
                console_count: 3,
                balloon: true,
                vcpu_count: 4,
            }),
            6
        );
    }

    #[test]
    fn test_estimate_swiotlb_10vcpus() {
        assert_eq!(
            estimate_swiotlb_usage_mib(SwiotlbEstimateInputs {
                guest_page_size: 4096,
                block_count: 3,
                console_count: 3,
                balloon: true,
                vcpu_count: 10,
            }),
            6
        );
    }

    #[test]
    fn test_estimate_swiotlb_12vcpus() {
        assert_eq!(
            estimate_swiotlb_usage_mib(SwiotlbEstimateInputs {
                guest_page_size: 4096,
                block_count: 3,
                console_count: 3,
                balloon: true,
                vcpu_count: 12,
            }),
            10
        );
    }

    #[test]
    fn test_estimate_swiotlb_16k_page_size() {
        assert_eq!(
            estimate_swiotlb_usage_mib(SwiotlbEstimateInputs {
                guest_page_size: 16 * 1024,
                block_count: 3,
                console_count: 3,
                balloon: true,
                vcpu_count: 1,
            }),
            10
        );
    }

    #[test]
    #[ignore = "attempts to multiply with overflow (b/544901587)"]
    fn test_estimate_swiotlb_large_vcpu_overflow_safety() {
        assert_eq!(
            estimate_swiotlb_usage_mib(SwiotlbEstimateInputs {
                guest_page_size: 4096,
                block_count: 3,
                console_count: 3,
                balloon: true,
                vcpu_count: 5000,
            }),
            4096
        );
    }

    #[test]
    fn test_is_valid_vm_name() {
        assert!(is_valid_vm_name("val_id-na42me"));
        assert!(!is_valid_vm_name("\\invalid_%name%"));
        assert!(!is_valid_vm_name("a_🐸_in_vm_name"));
    }

    #[test]
    fn test_shared_memory_handler() {
        let mut handler = SharedMemoryHandler::new();

        assert_eq!(handler.find(&SharedMemoryId(1)), None);

        let id1 = handler.add(GuestRegionId(37));
        let id2 = handler.add(GuestRegionId(73));
        assert!(id1.0 < id2.0);

        assert_eq!(handler.find(&id1), Some(GuestRegionId(37)));
        assert_eq!(handler.find(&id2), Some(GuestRegionId(73)));
        assert_eq!(handler.find(&SharedMemoryId(id2.0 + 1)), None);

        assert!(handler.remove(&id1));
        assert_eq!(handler.find(&id1), None);
        assert_eq!(handler.find(&id2), Some(GuestRegionId(73)));

        // Trying to remove id1 again should fail.
        assert!(!handler.remove(&id1));

        let id3 = handler.add(GuestRegionId(53));
        assert!(id2.0 < id3.0);

        assert_eq!(handler.find(&id1), None);
        assert_eq!(handler.find(&id2), Some(GuestRegionId(73)));
        assert_eq!(handler.find(&id3), Some(GuestRegionId(53)));

        assert!(handler.remove(&id3));

        assert_eq!(handler.find(&id1), None);
        assert_eq!(handler.find(&id2), Some(GuestRegionId(73)));
        assert_eq!(handler.find(&id3), None);

        assert!(handler.remove(&id2));

        assert_eq!(handler.find(&id1), None);
        assert_eq!(handler.find(&id2), None);
        assert_eq!(handler.find(&id3), None);
    }
}
