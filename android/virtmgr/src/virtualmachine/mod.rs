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

//! Implementation of the AIDL interface of the VirtualizationService.

pub mod aidl;
pub mod config;

use crate::aidl as I;
use crate::crosvm::{
    AudioConfig, CrosvmCommand, CrosvmConfig, RunContext, VmInstance, VmState, get_ramdump_mib,
    get_swiotlb_mib, is_valid_vm_name,
};
use crate::debug_config::DebugConfig;
use crate::dt_overlay::{
    DeviceTreeOverlayProps, VM_DT_OVERLAY_MAX_SIZE, VM_DT_OVERLAY_PATH, create_device_tree_overlay,
};
pub(crate) use crate::secretkeeper::{self, IDENTIFIER as SECRETKEEPER_IDENTIFIER};
use crate::selinux::{
    SeContext, check_host_service_permission, check_tee_service_permission, getfilecon, getprevcon,
};
use crate::virtualization_service::{
    CallingPartition, VirtualizationService, check_use_custom_virtual_machine, find_partition,
};
use crate::{get_calling_pid, get_calling_uid};
use vm_profiles::{CpuTopology, VCpuTopologyConfig, VmSchedProfile};

pub use aidl::VirtualMachineCallbacks;
use aidl::{VirtualMachine, to_local_object};
use anyhow::{Context, Result, anyhow, bail};
use apkverify::{HashAlgorithm, V4Signature};
use avflog::LogResult;
use binder::{
    self, DeathRecipient, ExceptionCode, IBinder, IntoBinderResult, ParcelFileDescriptor, Strong,
    wait_for_interface,
};
use config::get_supported_os_names;
use config::{
    COMBINED_VM_PROFILES, assemble_shared_paths, check_partitions_for_files,
    extract_vendor_hashtree_digest, find_early_vm_for_partition, is_custom_config, load_app_config,
};
use log::{debug, error, info, warn};
use microdroid_payload_config::VmPayloadConfig;
use rustutils::android::system_properties;
use std::collections::HashSet;
use std::convert::TryInto;
use std::ffi::CString;
use std::fs;
use std::fs::{File, create_dir_all, read_dir, remove_dir_all, remove_file};
use std::io::{Seek, SeekFrom, Write};
use std::num::NonZeroU16;
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};

/// The unique ID of a VM used (together with a port number) for vsock communication.
pub type Cid = u32;

const BINDER_SERVICE_IDENTIFIER: &str = "android.system.virtualizationservice";

/// Magic string for the instance image
const ANDROID_VM_INSTANCE_MAGIC: &str = "Android-VM-instance";

/// Version of the instance image format
const ANDROID_VM_INSTANCE_VERSION: u16 = 1;

const MICRODROID_OS_NAME: &str = "microdroid";

pub(crate) const VM_CAPABILITIES_HAL_IDENTIFIER: &str =
    "android.hardware.virtualization.capabilities.IVmCapabilitiesService/default";

const UNFORMATTED_STORAGE_MAGIC: &str = "UNFORMATTED-STORAGE";

const VM_REFERENCE_DT_ON_HOST_PATH: &str = "/proc/device-tree/avf/reference";

const VM_DEBUG_POLICY_OVERLAY_FILE_NAME: &str = "debug_policy.dtbo";

const ROOT_OF_TRUST_PROP_PREFIX: &str = "ro.boot.";
const ROOT_OF_TRUST_PROP_HOST_PREFIX: &str = "host.";

const SECURITY_VM_INSTANCE_ID: &[u8; 64] =
    include_bytes!(concat!(env!("OUT_DIR"), "/security_vm_instance_id"));

const DESKTOP_SECURITY_VM_INSTANCE_ID: &[u8; 64] =
    include_bytes!(concat!(env!("OUT_DIR"), "/desktop_security_vm_instance_id"));

/// Socket that will be created to communicate between a vhost-user audio backend process and the
/// main crosvm process. Does not need to be a full path.
const AUDIO_CTRL_SOCKET: &str = "vhost_user_snd";

static GLOBAL_SERVICE: Mutex<Option<Strong<dyn I::IVirtualizationServiceInternal>>> =
    Mutex::new(None);

pub fn global_service() -> Option<Strong<dyn I::IVirtualizationServiceInternal>> {
    use binder::IBinder; // for ping_binder

    if cfg!(early) {
        return None;
    }

    let mut service = GLOBAL_SERVICE.lock().unwrap();
    if service.is_none() || service.as_ref().unwrap().as_binder().ping_binder().is_err() {
        *service = Some(
            wait_for_interface(BINDER_SERVICE_IDENTIFIER)
                .expect("Could not connect to {BINDER_SERVICE_IDENTIFIER}"),
        );
    }
    Some(service.as_ref().unwrap().clone())
}

pub(crate) static SUPPORTED_OS_NAMES: LazyLock<HashSet<String>> =
    LazyLock::new(|| get_supported_os_names().expect("Failed to get list of supported os names"));

static CALLING_EXE_PATH: LazyLock<Option<PathBuf>> = LazyLock::new(|| {
    let calling_exe_link = format!("/proc/{}/exe", get_calling_pid());
    match fs::read_link(&calling_exe_link) {
        Ok(calling_exe_path) => Some(calling_exe_path),
        Err(e) => {
            // virtmgr forked from apps fails to read /proc probably due to hidepid=2. As we
            // discourage vendor apps, regarding such cases as system is safer.
            // TODO(b/383969737): determine if this is okay. Or find a way how to track origins of
            // apps.
            warn!("can't read_link '{calling_exe_link}': {e:?}; regarding as system");
            None
        }
    }
});

pub(crate) fn create_or_update_idsig_file(
    input_fd: &ParcelFileDescriptor,
    idsig_fd: &ParcelFileDescriptor,
) -> Result<()> {
    let mut input = clone_file(input_fd)?;
    let metadata = input.metadata().context("failed to get input metadata")?;
    if !metadata.is_file() {
        bail!("input is not a regular file");
    }
    let mut sig =
        V4Signature::create(&mut input, get_current_sdk()?, 4096, &[], HashAlgorithm::SHA256)
            .context("failed to create idsig")?;

    let mut output = clone_file(idsig_fd)?;

    // Optimization. We don't have to update idsig file whenever a VM is started. Don't update it,
    // if the Merkle tree already describes the contents of the APK.
    if output.metadata()?.len() > 0 {
        if let Ok(out_sig) = V4Signature::from_idsig(&mut output) {
            if out_sig.hashing_info == sig.hashing_info {
                debug!("idsig {output:?} is up-to-date with apk {input:?}.");
                return Ok(());
            }
        }
        // if we fail to read v4signature from output, that's fine. User can pass a random file.
        // We will anyway overwrite the file to the v4signature generated from input_fd.
    }

    output
        .seek(SeekFrom::Start(0))
        .context("failed to move cursor to start on the idsig output")?;
    output.set_len(0).context("failed to set_len on the idsig output")?;
    sig.write_into(&mut output).context("failed to write idsig")?;
    Ok(())
}

fn get_current_sdk() -> Result<u32> {
    let current_sdk = system_properties::read("ro.build.version.sdk")?;
    let current_sdk = current_sdk.ok_or_else(|| anyhow!("SDK version missing"))?;
    current_sdk.parse().context("Malformed SDK version")
}

pub fn remove_temporary_files(path: &PathBuf) -> Result<()> {
    for dir_entry in read_dir(path)? {
        remove_file(dir_entry?.path())?;
    }
    Ok(())
}

pub(crate) fn to_death_reason(
    result: &std::io::Result<std::process::ExitStatus>,
    mut failure_reason: &str,
) -> I::DeathReason {
    use crate::crosvm::{
        CROSVM_CRASH_STATUS, CROSVM_GUEST_PANIC_STATUS, CROSVM_REBOOT_STATUS,
        CROSVM_START_ERROR_STATUS, CROSVM_WATCHDOG_REBOOT_STATUS,
    };
    use I::DeathReason;

    if let Some((reason, info)) = failure_reason.split_once('|') {
        // Separator indicates extra context information is present after the failure name.
        error!("Failure info: {info}");
        failure_reason = reason;
    }
    if let Ok(status) = result {
        match failure_reason {
            "PVM_FIRMWARE_PUBLIC_KEY_MISMATCH" => {
                return DeathReason::PVM_FIRMWARE_PUBLIC_KEY_MISMATCH;
            }
            "PVM_FIRMWARE_INSTANCE_IMAGE_CHANGED" => {
                return DeathReason::PVM_FIRMWARE_INSTANCE_IMAGE_CHANGED;
            }
            "MICRODROID_FAILED_TO_CONNECT_TO_VIRTUALIZATION_SERVICE" => {
                return DeathReason::MICRODROID_FAILED_TO_CONNECT_TO_VIRTUALIZATION_SERVICE;
            }
            "MICRODROID_PAYLOAD_HAS_CHANGED" => return DeathReason::MICRODROID_PAYLOAD_HAS_CHANGED,
            "MICRODROID_PAYLOAD_VERIFICATION_FAILED" => {
                return DeathReason::MICRODROID_PAYLOAD_VERIFICATION_FAILED;
            }
            "MICRODROID_INVALID_PAYLOAD_CONFIG" => {
                return DeathReason::MICRODROID_INVALID_PAYLOAD_CONFIG;
            }
            "MICRODROID_UNKNOWN_RUNTIME_ERROR" => {
                return DeathReason::MICRODROID_UNKNOWN_RUNTIME_ERROR;
            }
            "HANGUP" => return DeathReason::HANGUP,
            _ => {}
        }
        match status.code() {
            None => DeathReason::KILLED,
            Some(0) => DeathReason::SHUTDOWN,
            Some(CROSVM_START_ERROR_STATUS) => DeathReason::START_FAILED,
            Some(CROSVM_REBOOT_STATUS) => DeathReason::REBOOT,
            Some(CROSVM_CRASH_STATUS | CROSVM_GUEST_PANIC_STATUS) => DeathReason::CRASH,
            Some(CROSVM_WATCHDOG_REBOOT_STATUS) => DeathReason::WATCHDOG_REBOOT,
            Some(_) => DeathReason::UNKNOWN,
        }
    } else {
        DeathReason::INFRASTRUCTURE_ERROR
    }
}

fn create_early_vm_context(
    config: &I::VirtualMachineConfig,
    calling_exe_path: Option<&Path>,
    calling_partition: CallingPartition,
) -> binder::Result<(Cid, PathBuf)> {
    let name = match config {
        I::VirtualMachineConfig::RawConfig(config) => &config.name,
        I::VirtualMachineConfig::AppConfig(config) => &config.name,
    };
    let early_vm =
        find_early_vm_for_partition(calling_partition, name).or_service_specific_exception(-1)?;
    let calling_exe_path = match calling_exe_path {
        Some(path) => path,
        None => {
            return Err(anyhow!("Can't verify the path of PID {}", get_calling_pid()))
                .or_service_specific_exception(-1);
        }
    };
    early_vm.check_exe_paths_match(calling_exe_path)?;

    let cid = early_vm.cid as Cid;
    let temp_dir = PathBuf::from(format!("/mnt/vm/early/{cid}"));
    let _ = remove_dir_all(&temp_dir);
    create_dir_all(&temp_dir)
        .context(format!("can't create '{}'", temp_dir.display()))
        .or_service_specific_exception(-1)?;

    Ok((cid, temp_dir))
}

fn create_vm_context() -> binder::Result<(Cid, PathBuf)> {
    let vm_context = global_service().unwrap().allocateVmContext()?;
    let cid = vm_context.cid as Cid;
    let temp_dir: PathBuf = vm_context.tempDir.clone().into();
    Ok((cid, temp_dir))
}

pub(crate) fn create_vm_internal(
    service: &VirtualizationService,
    config: &I::VirtualMachineConfig,
    console_out_fd: Option<&ParcelFileDescriptor>,
    console_in_fd: Option<&ParcelFileDescriptor>,
    log_fd: Option<&ParcelFileDescriptor>,
    is_protected: &mut bool,
    dump_dt_fd: Option<&ParcelFileDescriptor>,
) -> binder::Result<Strong<dyn I::IVirtualMachine>> {
    let requester_uid = get_calling_uid();
    let requester_debug_pid = get_calling_pid();

    let name = match config {
        I::VirtualMachineConfig::RawConfig(c) => &c.name,
        I::VirtualMachineConfig::AppConfig(c) => &c.name,
    };

    if !name.is_empty() && !is_valid_vm_name(name) {
        return Err(anyhow!("Invalid VM name \"{name}\""))
            .or_binder_exception(ExceptionCode::ILLEGAL_ARGUMENT);
    }

    let calling_partition = find_partition(CALLING_EXE_PATH.as_deref())?;

    let instance_id = extract_instance_id(config);

    let encrypted_store_kek = extract_encrypted_store_kek(config);
    // Determine whether a VM config requires VirtualMachineService running on the host. Only
    // Microdroid VM (i.e. AppConfig) requires it. However, a few Microdroid tests use
    // RawConfig for Microdroid VM. And also Debian VM supports GuestAgent as well.
    // To handle the exceptional case, we use name as a second criteria;
    // if the name is "microdroid" or "debian", we run VirtualMachineService
    let requires_vm_service = match config {
        I::VirtualMachineConfig::AppConfig(_) => true,
        I::VirtualMachineConfig::RawConfig(config) => {
            config.name == "microdroid" || config.name == "debian"
        }
    };
    // Require vendor instance IDs to start with a specific prefix so that they don't conflict
    // with system instance IDs.
    //
    // We should also make sure that non-vendor VMs do not use the vendor prefix, but there are
    // already system VMs in the wild that may have randomly generated IDs with the prefix, so,
    // for now, we only check in one direction.
    const INSTANCE_ID_VENDOR_PREFIX: &[u8] = &[0xFF, 0xFF, 0xFF, 0xFF];
    if matches!(calling_partition, CallingPartition::Vendor | CallingPartition::Odm)
        && !instance_id.starts_with(INSTANCE_ID_VENDOR_PREFIX)
    {
        return Err(anyhow!(
            "vendor initiated VMs must have instance IDs starting with 0xFFFFFFFF, got {}",
            hex::encode(instance_id)
        ))
        .or_service_specific_exception(-1);
    }

    check_config_features(config)?;

    if cfg!(early) {
        check_config_allowed_for_early_vms(config)?;
    }

    let caller_secontext = getprevcon().or_service_specific_exception(-1)?;
    info!("callers secontext: {caller_secontext}");

    // Allocating VM context checks the MANAGE_VIRTUAL_MACHINE permission.
    let (cid, temporary_directory) = if cfg!(early) {
        create_early_vm_context(config, CALLING_EXE_PATH.as_deref(), calling_partition)?
    } else {
        create_vm_context()?
    };

    if is_custom_config(config) {
        check_use_custom_virtual_machine()?;
    }

    let secretkeeper_status = secretkeeper::status(config);

    let mut device_tree_overlays = vec![];
    if let Some(dt_overlay) = maybe_create_reference_dt_overlay(
        config,
        &instance_id,
        &temporary_directory,
        secretkeeper_status,
    )? {
        device_tree_overlays.push(dt_overlay);
    }

    let debug_config = DebugConfig::new(config);
    if let Some(dt_overlay) =
        maybe_create_debug_policy_overlay(&debug_config, &temporary_directory)?
    {
        device_tree_overlays.push(dt_overlay);
    }

    if let I::VirtualMachineConfig::RawConfig(c) = config {
        if let Some(dtbo) = &c.deviceTreeOverlay {
            if !c.enableHypervisorSpecificAuthMethod {
                return Err(anyhow!(
                    "Device tree overlay requires hypervisor specific auth method to be enabled"
                ))
                .or_binder_exception(ExceptionCode::ILLEGAL_ARGUMENT);
            }
            let file = clone_file(dtbo)?;
            device_tree_overlays.push(file);
        }
    }

    let (is_app_config, config) = match config {
        I::VirtualMachineConfig::RawConfig(config) => (false, BorrowedOrOwned::Borrowed(config)),
        I::VirtualMachineConfig::AppConfig(config) => {
            let config = load_app_config(config, &debug_config, &temporary_directory)
                .or_service_specific_exception_with(-1, |e| {
                    *is_protected = config.protectedVm;
                    let message = format!("Failed to load app config: {e:?}");
                    error!("{message}");
                    message
                })?;
            (true, BorrowedOrOwned::Owned(config))
        }
    };
    let config = config.as_ref();
    *is_protected = config.protectedVm;

    if !config.teeServices.is_empty() {
        if !config.protectedVm {
            return Err(anyhow!("only protected VMs can request tee services"))
                .or_binder_exception(ExceptionCode::UNSUPPORTED_OPERATION);
        }
        check_tee_service_permission(&caller_secontext, &config.teeServices)
            .with_log()
            .or_binder_exception(ExceptionCode::SECURITY)?;
    }

    let mut vendor_tee_services = Vec::new();
    for tee_service in config.teeServices.clone() {
        if tee_service.starts_with("vendor.") {
            vendor_tee_services.push(tee_service);
        }
    }

    if !vendor_tee_services.is_empty() && !is_vm_capabilities_hal_supported() {
        return Err(anyhow!(
            "requesting access to tee services requires {VM_CAPABILITIES_HAL_IDENTIFIER}"
        ))
        .or_binder_exception(ExceptionCode::UNSUPPORTED_OPERATION);
    }

    // Verify the VM owner has permissions to get all of these host services
    // now to get early feedback. Each individual service is checked again
    // when the client in the VM is requesting the specific services.
    if !config.hostServices.is_empty() {
        check_host_service_permission(
            &caller_secontext,
            &config.hostServices,
            requester_debug_pid,
            requester_uid,
        )
        .with_log()
        .or_binder_exception(ExceptionCode::SECURITY)?;
    }

    let vm_profile = if let Some(name) = &config.profileName {
        if cfg!(vm_profiles) {
            info!("VM is using vm_profile {name}");
            let vm_profile = COMBINED_VM_PROFILES.get(name);
            if vm_profile.is_none() {
                return Err(anyhow!("Unknown VM profile {name}")).or_service_specific_exception(-1);
            }
            vm_profile
        } else {
            info!("vm_profiles feature is disabled, ignoring VM profile {name} set in the config");
            None
        }
    } else {
        #[cfg(vm_profiles)]
        warn!("VM profile is missing. It is recommended to specify one");
        None
    };

    let kernel = maybe_clone_file(config.kernel.as_ref())?;
    let initrd = maybe_clone_file(config.initrd.as_ref())?;

    if config.protectedVm {
        // Fail fast with a meaningful error message in case device doesn't support pVMs.
        check_protected_vm_is_supported()?;

        // In a protected VM, we require custom kernels to come from a trusted source
        // (b/237054515).
        check_label_for_kernel_files(kernel.as_ref(), initrd.as_ref(), calling_partition)
            .or_service_specific_exception(-1)?;

        // Check if partition images are labeled incorrectly. This is to prevent random images
        // which are not protected by the Android Verified Boot (e.g. bits downloaded by apps)
        // from being loaded in a pVM. This applies to everything but the instance image in the
        // raw config, and everything but the non-executable, generated partitions in the app
        // config.
        config
            .disks
            .iter()
            .flat_map(|disk| disk.image.as_ref())
            .try_for_each(|image| check_label_for_file(image, "disk image", calling_partition))
            .or_service_specific_exception(-1)?;
        config
            .disks
            .iter()
            .flat_map(|disk| disk.partitions.iter())
            .filter(|partition| {
                if is_app_config {
                    !is_safe_app_partition(&partition.label)
                } else {
                    !is_safe_raw_partition(&partition.label)
                }
            })
            .try_for_each(|partition| check_label_for_partition(partition, calling_partition))
            .or_service_specific_exception(-1)?;
    }

    // Check if files for payloads and bases are on the same side of the Treble boundary as the
    // calling process, as they may have unstable interfaces.
    check_partitions_for_files(config, calling_partition).or_service_specific_exception(-1)?;

    let shared_paths = assemble_shared_paths(&config.sharedPaths, &temporary_directory)?;
    let audio = config.audioConfig.as_ref().map(|audio_config| AudioConfig {
        use_microphone: audio_config.useMicrophone,
        use_speaker: audio_config.useSpeaker,
        socket_path: temporary_directory.join(AUDIO_CTRL_SOCKET).to_string_lossy().to_string(),
    });

    let gdb_port = NonZeroU16::new(config.gdbPort as u16);
    let detect_hangup = is_app_config && gdb_port.is_none();

    // TODO(ioffe): query the sysprop here to enable VM boot tracing.
    // TODO(ioffe): also provide a way to configure what trace events should be enabled during
    //  kernel init.
    let start_suspended = !vendor_tee_services.is_empty();

    let sched_profile = match vm_profile {
        Some(vm_profile) => BorrowedOrOwned::Borrowed(&vm_profile.sched),
        None => BorrowedOrOwned::Owned(from_aidl_cpu_options(&config.cpuOptions)),
    };
    let sched_profile = sched_profile
        .as_ref()
        .compute_actual_sched_profile()
        .context("failed to compute sched profile")
        .or_service_specific_exception(-1)?;

    let swiotlb_mib = get_swiotlb_mib(config, &sched_profile);
    let ramdump_mib = get_ramdump_mib(config, &debug_config);

    let context = RunContext {
        config,
        debug_config: &debug_config,
        cid,
        temp_dir: &temporary_directory,
        console_out: console_out_fd,
        console_in: console_in_fd,
        log_out: log_fd,
        devicetree_dump_out: dump_dt_fd,
        device_tree_overlays,
        shared_paths: shared_paths.clone(),
        audio: audio.clone(),
        swiotlb_mib,
        ramdump_mib,
        start_suspended,
        sched_profile: &sched_profile,
    };
    let command = CrosvmCommand::build_from(context).or_service_specific_exception(-1)?;

    // Actually start the VM.
    let crosvm_config = CrosvmConfig {
        cid,
        name: config.name.clone(),
        shared_paths,
        audio,
        protected: *is_protected,
        detect_hangup,
        command,
    };

    let instance = Arc::new(
        VmInstance::new(
            crosvm_config,
            temporary_directory.to_path_buf(),
            requester_uid,
            requester_debug_pid,
            requires_vm_service,
            instance_id,
            vendor_tee_services,
            config.hostServices.clone(),
            encrypted_store_kek,
        )
        .with_context(|| format!("Failed to create VM with config {config:?}"))
        .with_log()
        .or_service_specific_exception(-1)?,
    );
    {
        let mut vms = service.vms.lock().unwrap();
        // Garbage collect any entries from the stored list which no longer exist.
        vms.retain(|vm: &std::sync::Weak<crate::crosvm::VmInstance>| vm.strong_count() > 0);
        // Actually add the new VM.
        vms.push(Arc::downgrade(&instance));
    }

    let vm = VirtualMachine::create(instance, secretkeeper_status);

    register_to_global_service(&vm)
        .context(format!("Failed to register VM ({cid}) to the global service"))
        .or_service_specific_exception(-1)?;

    Ok(vm)
}

/// Register the VM to the global service so that the list of all VMs in the system can be
/// retrieved via the global service. Also set up a death recipient so that the VMs are "re"
/// registered to the global service if the service goes down and then is brought up again.
fn register_to_global_service(vm: &Strong<dyn I::IVirtualMachine>) -> binder::Result<()> {
    if cfg!(early) {
        return Ok(());
    }

    let instance = &to_local_object(vm).expect("not a local object").instance;
    let cid = instance.cid;
    let gs = global_service().unwrap();

    {
        // If we are re-registering (from DeathRecipient below), make sure the VM is still alive,
        // otherwise we could race with a unregisterVirtualMachine call (in monitor_vm_exit) and
        // end up with a zombie reference in virtualizationservice.
        let vm_state = instance.vm_state.lock().unwrap();
        if matches!(&*vm_state, VmState::Dead | VmState::Failed) {
            return Ok(());
        }

        gs.registerVirtualMachine(cid.try_into().unwrap(), vm)?;

        // Hold the lock until after `registerVirtualMachine` to ensure that an "alive -> dead"
        // transition (and `unregisterVirtualMachine` call) can't occur until afterwards.
    }

    let gs_clone = gs.clone();
    let weak_vm = Strong::downgrade(vm);
    let mut dr = DeathRecipient::new(move || {
        // Hold a strong ref to the global service in the callback, otherwise the first
        // `DeathRecipient` that gets to run will cause the only strong ref (in `GLOBAL_SERVICE`)
        // to be dropped and so other `DeathRecipient`s will be skipped when `link_to_death`'s weak
        // ref fails to promote.
        let _ = &gs_clone;
        // No need to re-register the VM if it's already dead
        if let Ok(vm) = weak_vm.upgrade() {
            if let Err(e) = register_to_global_service(&vm) {
                error!("Failed to re-register VM (cid) to the global service: {e:?}");
            }
        }
    });
    gs.as_binder().link_to_death(&mut dr)?;

    // Hold DeathRecipient in VmInstance. We need this because if DeathRecipient is dropped, it is
    // automatically unlinked.
    *instance.global_service_death_recipient.lock().unwrap() = Some(dr);
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SecurityVmKind {
    Common,
    Desktop,
}

impl SecurityVmKind {
    fn root_of_trust_props(&self) -> &'static [&'static str] {
        match self {
            SecurityVmKind::Desktop => &[
                "ro.boot.vbmeta.device_state",
                "ro.boot.vbmeta.digest",
                "ro.boot.verifiedbootstate",
            ],
            SecurityVmKind::Common => &[
                "ro.boot.vbmeta.device_state",
                "ro.boot.vbmeta.digest",
                "ro.boot.vbmeta.public_key_digest",
                "ro.boot.verifiedbootstate",
            ],
        }
    }
}

fn get_security_vm_kind(config: &I::VirtualMachineConfig) -> Option<SecurityVmKind> {
    let instance_id = extract_instance_id(config);

    let name = match config {
        I::VirtualMachineConfig::RawConfig(cfg) => &cfg.name,
        I::VirtualMachineConfig::AppConfig(cfg) => &cfg.name,
    };

    // Desktop security VM uses the default instance ID, so check the name as
    // well to prevent sending to other VMs using that.
    if instance_id == *DESKTOP_SECURITY_VM_INSTANCE_ID && name == "security_vm" {
        Some(SecurityVmKind::Desktop)
    } else if instance_id == *SECURITY_VM_INSTANCE_ID {
        Some(SecurityVmKind::Common)
    } else {
        None
    }
}

fn maybe_create_reference_dt_overlay(
    config: &I::VirtualMachineConfig,
    instance_id: &[u8; 64],
    temporary_directory: &Path,
    secretkeeper_status: secretkeeper::SecretkeeperStatus,
) -> binder::Result<Option<File>> {
    // Currently, VirtMgr adds the host copy of reference DT & untrusted properties
    // (e.g. instance-id)
    let host_ref_dt = Path::new(VM_REFERENCE_DT_ON_HOST_PATH);
    let host_ref_dt = if host_ref_dt.exists()
        && read_dir(host_ref_dt).or_service_specific_exception(-1)?.next().is_some()
    {
        Some(host_ref_dt)
    } else {
        warn!("VM reference DT doesn't exist in host DT");
        None
    };

    let vendor_hashtree_digest = extract_vendor_hashtree_digest(config)
        .context("Failed to extract vendor hashtree digest")
        .or_service_specific_exception(-1)?;

    let defer_rollback_protection = secretkeeper::is_declared() && secretkeeper_status.is_enabled();
    let secretkeeper_public_key = if defer_rollback_protection {
        let sk: Strong<dyn I::ISecretkeeper> = binder::wait_for_interface(SECRETKEEPER_IDENTIFIER)?;
        if sk.getInterfaceVersion()? >= 2 {
            let I::PublicKey { keyMaterial } = sk.getSecretkeeperIdentity()?;
            Some(keyMaterial)
        } else {
            None
        }
    } else {
        None
    };

    let mut android_firmware_props_owned = Vec::new();

    // Populate the root of trust properties for Keymint.
    let vm_kind = cfg!(forward_rot).then(|| get_security_vm_kind(config)).flatten();
    if let Some(kind) = vm_kind {
        for prop_name in kind.root_of_trust_props() {
            if let Some(prop_value) = system_properties::read(prop_name)
                .map_err(|e| anyhow!("Failed to read system property, {e:?}"))
                .or_service_specific_exception(-1)?
            {
                let prop_name = prop_name.strip_prefix(ROOT_OF_TRUST_PROP_PREFIX).unwrap();
                let prop_name = format!("{ROOT_OF_TRUST_PROP_HOST_PREFIX}{prop_name}");
                android_firmware_props_owned
                    .push((CString::new(prop_name).unwrap(), CString::new(prop_value).unwrap()));
            }
        }
    }

    let android_firmware_props = android_firmware_props_owned
        .iter()
        .map(|(n, v)| (n.as_c_str(), v.as_bytes_with_nul()))
        .collect::<Vec<_>>();
    let props = DeviceTreeOverlayProps {
        dt_path: host_ref_dt,
        instance_id: &instance_id[..],
        defer_rollback_protection,
        vendor_hashtree_descriptor_root_digest: vendor_hashtree_digest.as_deref(),
        secretkeeper_public_key: secretkeeper_public_key.as_deref(),
        android_firmware_props: &android_firmware_props,
    };

    let device_tree_overlay = if !props.is_empty() {
        let dt_output = temporary_directory.join(VM_DT_OVERLAY_PATH);
        let mut data = [0_u8; VM_DT_OVERLAY_MAX_SIZE];
        let fdt = create_device_tree_overlay(&mut data, props)
            .map_err(|e| anyhow!("Failed to create DT overlay, {e:?}"))
            .or_service_specific_exception(-1)?;
        fs::write(&dt_output, fdt.as_slice()).or_service_specific_exception(-1)?;
        Some(File::open(dt_output).or_service_specific_exception(-1)?)
    } else {
        None
    };
    Ok(device_tree_overlay)
}

fn maybe_create_debug_policy_overlay(
    config: &DebugConfig,
    temporary_directory: &Path,
) -> binder::Result<Option<File>> {
    if let Some(fdt_overlay) = config.get_debug_policy_overlay() {
        let dt_output = temporary_directory.join(VM_DEBUG_POLICY_OVERLAY_FILE_NAME);
        fs::write(&dt_output, fdt_overlay.as_slice())
            .map_err(|e| anyhow!("Failed to create DT overlay, {dt_output:?}, e={e:?}"))
            .or_service_specific_exception(-1)?;
        Ok(Some(
            File::open(&dt_output)
                .map_err(|e| anyhow!("Failed to open DT overlay, {dt_output:?}, e={e:?}"))
                .or_service_specific_exception(-1)?,
        ))
    } else {
        Ok(None)
    }
}

pub(crate) fn format_as_android_vm_instance(part: &mut dyn Write) -> std::io::Result<()> {
    part.write_all(ANDROID_VM_INSTANCE_MAGIC.as_bytes())?;
    part.write_all(&ANDROID_VM_INSTANCE_VERSION.to_le_bytes())?;
    part.flush()
}

pub(crate) fn format_as_encryptedstore(part: &mut dyn Write) -> std::io::Result<()> {
    part.write_all(UNFORMATTED_STORAGE_MAGIC.as_bytes())?;
    part.flush()
}

pub(crate) fn round_up(input: u64, granularity: u64) -> u64 {
    if granularity == 0 {
        return input;
    }
    // If the input is absurdly large we round down instead of up; it's going to fail anyway.
    let result = input.checked_add(granularity - 1).unwrap_or(input);
    (result / granularity) * granularity
}

/// Return whether a partition is exempt from selinux label checks, because we know that it does
/// not contain code and is likely to be generated in an app-writable directory.
fn is_safe_app_partition(label: &str) -> bool {
    // See add_microdroid_system_images & add_microdroid_payload_images in payload.rs.
    label == "vm-instance"
        || label == "encryptedstore"
        || label == "microdroid-apk-idsig"
        || label == "payload-metadata"
        || label.starts_with("extra-idsig-")
        || label.starts_with("tenant-idsig-")
}

/// Returns whether a partition with the given label is safe for a raw config VM.
fn is_safe_raw_partition(label: &str) -> bool {
    label == "vm-instance"
}

/// Check that a file SELinux label is acceptable.
///
/// We only want to allow code in a VM to be sourced from places that apps, and the
/// system or vendor, do not have write access to.
///
/// Note that sepolicy must also grant read access for these types to both virtualization
/// service and crosvm.
///
/// App private data files are deliberately excluded, to avoid arbitrary payloads being run on
/// user devices (W^X).
fn check_label_is_allowed(context: &SeContext, calling_partition: CallingPartition) -> Result<()> {
    match context.selinux_type()? {
        | "apk_data_file" // APKs of an installed app
        | "shell_data_file" // test files created via adb shell
        | "staging_data_file" // updated/staged APEX images
        | "apex_dm_device" // updated APEX images when mount_before_data is enabled
        | "system_file" // immutable dm-verity protected partition
        | "virtualizationservice_data_file" // files created by VS / VirtMgr
        | "vendor_microdroid_file" // immutable dm-verity protected partition (/vendor/etc/avf/microdroid/.*)
         => Ok(()),
        // It is difficult to require specific label types for vendor initiated VM's files.
        _ if calling_partition == CallingPartition::Vendor => Ok(()),
        _ => bail!("Label {} is not allowed", context),
    }
}

fn check_label_for_partition(
    partition: &I::Partition,
    calling_partition: CallingPartition,
) -> Result<()> {
    let file = partition.image.as_ref().unwrap().as_ref();
    check_label_is_allowed(&getfilecon(file)?, calling_partition)
        .with_context(|| format!("Partition {} invalid", &partition.label))
}

pub(crate) fn check_label_for_kernel_files(
    kernel: Option<&File>,
    initrd: Option<&File>,
    calling_partition: CallingPartition,
) -> Result<()> {
    if let Some(f) = kernel {
        check_label_for_file(f, "kernel", calling_partition)?;
    }
    if let Some(f) = initrd {
        check_label_for_file(f, "initrd", calling_partition)?;
    }
    Ok(())
}
pub(crate) fn check_label_for_file(
    file: &impl AsRawFd,
    name: &str,
    calling_partition: CallingPartition,
) -> Result<()> {
    check_label_is_allowed(&getfilecon(file)?, calling_partition)
        .with_context(|| format!("{name} file invalid"))
}

/// Converts a `&ParcelFileDescriptor` to a `File` by cloning the file.
pub(crate) fn clone_file(file: &ParcelFileDescriptor) -> binder::Result<File> {
    file.as_ref()
        .try_clone()
        .context("Failed to clone File from ParcelFileDescriptor")
        .or_binder_exception(ExceptionCode::BAD_PARCELABLE)
        .map(File::from)
}

/// Converts an `Option<&ParcelFileDescriptor>` to an `Option<File>` by cloning the file.
fn maybe_clone_file(file: Option<&ParcelFileDescriptor>) -> binder::Result<Option<File>> {
    file.map(clone_file).transpose()
}

// TODO(jiyong): remove this function
pub(crate) fn extract_instance_id(config: &I::VirtualMachineConfig) -> [u8; 64] {
    match config {
        I::VirtualMachineConfig::RawConfig(config) => config.instanceId,
        I::VirtualMachineConfig::AppConfig(config) => config.instanceId,
    }
}

pub(crate) fn extract_encrypted_store_kek(
    config: &I::VirtualMachineConfig,
) -> Option<Strong<dyn I::IEncryptedStoreKEK>> {
    match config {
        I::VirtualMachineConfig::RawConfig(_) => None,
        I::VirtualMachineConfig::AppConfig(config) => config.encryptedStoreKEK.clone(),
    }
}

fn check_no_vendor_modules(config: &I::VirtualMachineConfig) -> binder::Result<()> {
    let I::VirtualMachineConfig::AppConfig(config) = config else { return Ok(()) };
    if let Some(custom_config) = &config.customConfig {
        if custom_config.vendorImage.is_some() || custom_config.customKernelImage.is_some() {
            return Err(anyhow!("vendor modules feature is disabled"))
                .or_binder_exception(ExceptionCode::UNSUPPORTED_OPERATION);
        }
    }
    Ok(())
}

fn check_no_devices(config: &I::VirtualMachineConfig) -> binder::Result<()> {
    let I::VirtualMachineConfig::AppConfig(config) = config else { return Ok(()) };
    if let Some(custom_config) = &config.customConfig {
        if !custom_config.devices.is_empty() {
            return Err(anyhow!("device assignment feature is disabled"))
                .or_binder_exception(ExceptionCode::UNSUPPORTED_OPERATION);
        }
    }
    Ok(())
}

fn check_no_extra_kernel_cmdline_params(config: &I::VirtualMachineConfig) -> binder::Result<()> {
    let I::VirtualMachineConfig::AppConfig(config) = config else { return Ok(()) };
    if let Some(custom_config) = &config.customConfig {
        if !custom_config.extraKernelCmdlineParams.is_empty() {
            return Err(anyhow!("debuggable_vms_improvements feature is disabled"))
                .or_binder_exception(ExceptionCode::UNSUPPORTED_OPERATION);
        }
    }
    Ok(())
}

fn check_no_delay_enc_store(config: &I::VirtualMachineConfig) -> binder::Result<()> {
    let I::VirtualMachineConfig::AppConfig(config) = config else { return Ok(()) };
    if config.shouldDelayEncryptedStoreSetup {
        return Err(anyhow!("long_running_vms feature is disabled"))
            .or_binder_exception(ExceptionCode::UNSUPPORTED_OPERATION);
    }
    Ok(())
}

fn check_no_additional_tenants(config: &VmPayloadConfig) -> Result<()> {
    if config.tenants.is_empty() {
        return Ok(());
    }
    Err(anyhow!("Multitenancy is not supported"))
}

fn check_no_additional_tenants_idsig(config: &I::VirtualMachineConfig) -> binder::Result<()> {
    let I::VirtualMachineConfig::AppConfig(config) = config else { return Ok(()) };
    if config.tenantIdsigs.is_empty() {
        return Ok(());
    }
    Err(anyhow!("Multitenancy is not supported"))
        .or_binder_exception(ExceptionCode::UNSUPPORTED_OPERATION)
}

pub(crate) fn check_config_features(config: &I::VirtualMachineConfig) -> binder::Result<()> {
    if !cfg!(vendor_modules) {
        check_no_vendor_modules(config)?;
    }
    if !cfg!(device_assignment) {
        check_no_devices(config)?;
    }
    if !cfg!(debuggable_vms_improvements) {
        check_no_extra_kernel_cmdline_params(config)?;
    }
    if !cfg!(long_running_vms) {
        check_no_delay_enc_store(config)?;
    }
    if !cfg!(advance_multitenancy) {
        check_no_additional_tenants_idsig(config)?;
    }
    Ok(())
}

pub(crate) fn check_config_allowed_for_early_vms(
    config: &I::VirtualMachineConfig,
) -> binder::Result<()> {
    check_no_vendor_modules(config)?;
    check_no_devices(config)?;
    Ok(())
}

enum BorrowedOrOwned<'a, T> {
    Borrowed(&'a T),
    Owned(T),
}

impl<T> AsRef<T> for BorrowedOrOwned<'_, T> {
    fn as_ref(&self) -> &T {
        match self {
            Self::Borrowed(b) => b,
            Self::Owned(o) => o,
        }
    }
}

pub(crate) fn is_vm_capabilities_hal_supported() -> bool {
    binder::is_declared(VM_CAPABILITIES_HAL_IDENTIFIER)
        .expect("failed to check if {VM_CAPABILITIES_HAL_IDENTIFIER} is present")
}

pub(crate) fn check_protected_vm_is_supported() -> binder::Result<()> {
    let is_pvm_supported =
        hypervisor_props::is_protected_vm_supported().or_service_specific_exception(-1)?;
    if is_pvm_supported {
        Ok(())
    } else {
        Err(anyhow!("pVM is not supported"))
            .or_binder_exception(ExceptionCode::UNSUPPORTED_OPERATION)
    }
}

pub(crate) fn check_memory_share_supported() -> binder::Result<()> {
    if !hypervisor_props::is_dynamic_zero_copy_memshare_supported().unwrap_or(false) {
        Err(anyhow!("hypervisor doesn't support dynamic memory sharing with guest"))
            .or_binder_exception(ExceptionCode::UNSUPPORTED_OPERATION)
    } else {
        Ok(())
    }
}

// The ..Default::default() is added to simplify future updates to the vm_profiles schema.
#[allow(clippy::needless_update)]
fn from_aidl_cpu_options(cpu_options: &I::CpuOptions) -> VmSchedProfile {
    match cpu_options.cpuTopology {
        I::CpuTopology::MatchHost(_) => VmSchedProfile {
            cpu_topology: CpuTopology::MatchHost,
            // Currently CpuTopology::MatchHost implies virtcpufreq feature.
            // TODO(ioffe): this should be specified in the aidl as well.
            use_virtfreq: true,
            boost_uclamp: cpu_options.boostUclamp,
            ..Default::default()
        },
        I::CpuTopology::CpuCount(count) => VmSchedProfile {
            cpu_topology: CpuTopology::VCpuTopology(VCpuTopologyConfig {
                num_cpus: count.try_into().unwrap(),
                vcpu_affinity: None,
                ..Default::default()
            }),
            use_virtfreq: false,
            boost_uclamp: cpu_options.boostUclamp,
            ..Default::default()
        },
    }
}

#[cfg(test)]
mod tests {
    use super::config::*;
    use super::*;
    use crate::virtualization_service::find_partition;
    use std::path::Path;

    #[test]
    fn test_is_allowed_label_for_partition() -> Result<()> {
        let expected_results = vec![
            (CallingPartition::System, "u:object_r:system_file:s0", true),
            (CallingPartition::System, "u:object_r:apk_data_file:s0", true),
            (CallingPartition::System, "u:object_r:app_data_file:s0", false),
            (CallingPartition::System, "u:object_r:app_data_file:s0:c512,c768", false),
            (CallingPartition::System, "u:object_r:privapp_data_file:s0:c512,c768", false),
            (CallingPartition::System, "invalid", false),
            (CallingPartition::System, "user:role:apk_data_file:severity:categories", true),
            (
                CallingPartition::System,
                "user:role:apk_data_file:severity:categories:extraneous",
                false,
            ),
            (CallingPartition::System, "u:object_r:vendor_unknowable:s0", false),
            (CallingPartition::Vendor, "u:object_r:vendor_unknowable:s0", true),
        ];

        for (calling_partition, label, expected_valid) in expected_results {
            let context = SeContext::new(label)?;
            let result = check_label_is_allowed(&context, calling_partition);
            if expected_valid != result.is_ok() {
                bail!(
                    "Expected label {label} to be {} for {calling_partition} partition",
                    if expected_valid { "allowed" } else { "disallowed" }
                );
            }
        }
        Ok(())
    }

    #[test]
    fn test_create_or_update_idsig_file_empty_apk() -> Result<()> {
        let apk = tempfile::tempfile().unwrap();
        let idsig = tempfile::tempfile().unwrap();

        let ret = create_or_update_idsig_file(
            &ParcelFileDescriptor::new(apk),
            &ParcelFileDescriptor::new(idsig),
        );
        assert!(ret.is_err(), "should fail");
        Ok(())
    }

    #[test]
    fn test_create_or_update_idsig_dir_instead_of_file_for_apk() -> Result<()> {
        let tmp_dir = tempfile::TempDir::new().unwrap();
        let apk = File::open(tmp_dir.path()).unwrap();
        let idsig = tempfile::tempfile().unwrap();

        let ret = create_or_update_idsig_file(
            &ParcelFileDescriptor::new(apk),
            &ParcelFileDescriptor::new(idsig),
        );
        assert!(ret.is_err(), "should fail");
        Ok(())
    }

    /// Verifies that create_or_update_idsig_file won't oom if a fd that corresponds to a directory
    /// on ext4 filesystem is passed.
    /// On ext4 lseek on a directory fd will return (off_t)-1 (see:
    /// https://bugzilla.kernel.org/show_bug.cgi?id=200043), which will result in
    /// create_or_update_idsig_file ooming while attempting to allocate petabytes of memory.
    #[test]
    fn test_create_or_update_idsig_does_not_crash_dir_on_ext4() -> Result<()> {
        // APEXes are backed by the ext4.
        let apk = File::open("/apex/com.android.virt/").unwrap();
        let idsig = tempfile::tempfile().unwrap();

        let ret = create_or_update_idsig_file(
            &ParcelFileDescriptor::new(apk),
            &ParcelFileDescriptor::new(idsig),
        );
        assert!(ret.is_err(), "should fail");
        Ok(())
    }

    #[test]
    fn test_create_or_update_idsig_does_not_update_if_already_valid() -> Result<()> {
        use std::io::Seek;

        // Pick any APK
        let mut apk = File::open("/system/priv-app/Shell/Shell.apk").unwrap();
        let mut idsig = tempfile::tempfile().unwrap();

        create_or_update_idsig_file(
            &ParcelFileDescriptor::new(apk.try_clone()?),
            &ParcelFileDescriptor::new(idsig.try_clone()?),
        )?;
        let modified_orig = idsig.metadata()?.modified()?;
        apk.rewind()?;
        idsig.rewind()?;

        // Call the function again
        create_or_update_idsig_file(
            &ParcelFileDescriptor::new(apk.try_clone()?),
            &ParcelFileDescriptor::new(idsig.try_clone()?),
        )?;
        let modified_new = idsig.metadata()?.modified()?;
        assert!(modified_orig == modified_new, "idsig file was updated unnecessarily");
        Ok(())
    }

    #[test]
    fn test_create_or_update_idsig_on_non_empty_file() -> Result<()> {
        use std::io::Read;

        // Pick any APK
        let mut apk = File::open("/system/priv-app/Shell/Shell.apk").unwrap();
        let idsig_empty = tempfile::tempfile().unwrap();
        let mut idsig_invalid = tempfile::tempfile().unwrap();
        idsig_invalid.write_all(b"Oops")?;

        // Create new idsig
        create_or_update_idsig_file(
            &ParcelFileDescriptor::new(apk.try_clone()?),
            &ParcelFileDescriptor::new(idsig_empty.try_clone()?),
        )?;
        apk.rewind()?;

        // Update idsig_invalid
        create_or_update_idsig_file(
            &ParcelFileDescriptor::new(apk.try_clone()?),
            &ParcelFileDescriptor::new(idsig_invalid.try_clone()?),
        )?;

        // Ensure the 2 idsig files have same size!
        assert!(
            idsig_empty.metadata()?.len() == idsig_invalid.metadata()?.len(),
            "idsig files differ in size"
        );
        // Ensure the 2 idsig files have same content!
        #[allow(clippy::unbuffered_bytes)]
        for (b1, b2) in idsig_empty.bytes().zip(idsig_invalid.bytes()) {
            assert!(b1.unwrap() == b2.unwrap(), "idsig files differ")
        }
        Ok(())
    }
    #[test]
    fn test_append_kernel_param_first_param() {
        let mut vm_config = I::VirtualMachineRawConfig { ..Default::default() };
        append_kernel_param("foo=1", &mut vm_config);
        assert_eq!(vm_config.params, Some("foo=1".to_owned()))
    }

    #[test]
    fn test_append_kernel_param() {
        let mut vm_config =
            I::VirtualMachineRawConfig { params: Some("foo=5".to_owned()), ..Default::default() };
        append_kernel_param("bar=42", &mut vm_config);
        assert_eq!(vm_config.params, Some("foo=5 bar=42".to_owned()))
    }

    fn test_extract_os_name_from_config_path(
        path: &Path,
        expected_result: Option<&str>,
    ) -> Result<()> {
        let result = extract_os_name_from_config_path(path);
        if result.as_deref() != expected_result {
            bail!("Expected {:?} but was {:?}", expected_result, &result)
        }
        Ok(())
    }

    #[test]
    fn test_extract_os_name_from_microdroid_config() -> Result<()> {
        test_extract_os_name_from_config_path(
            Path::new("/apex/com.android.virt/etc/microdroid.json"),
            Some("microdroid"),
        )
    }

    #[test]
    fn test_extract_os_name_from_microdroid_16k_config() -> Result<()> {
        test_extract_os_name_from_config_path(
            Path::new("/apex/com.android.virt/etc/microdroid_16k.json"),
            Some("microdroid_16k"),
        )
    }

    #[test]
    fn test_extract_os_name_from_microdroid_gki_config() -> Result<()> {
        test_extract_os_name_from_config_path(
            Path::new("/apex/com.android.virt/etc/microdroid_gki-android14-6.1.json"),
            Some("microdroid_gki-android14-6.1"),
        )
    }

    #[test]
    fn test_extract_os_name_from_invalid_path() -> Result<()> {
        test_extract_os_name_from_config_path(
            Path::new("/apex/com.android.virt/etc/microdroid.img"),
            None,
        )
    }

    #[test]
    fn test_extract_os_name_from_configs() -> Result<()> {
        let tmp_dir = tempfile::TempDir::new()?;
        let tmp_dir_path = tmp_dir.path().to_owned();

        let mut os_names: HashSet<String> = HashSet::new();
        os_names.insert("microdroid".to_owned());
        os_names.insert("microdroid_gki-android14-6.1".to_owned());
        os_names.insert("microdroid_gki-android15-6.1".to_owned());

        // config files
        for os_name in &os_names {
            std::fs::write(tmp_dir_path.join(os_name.to_owned() + ".json"), b"")?;
        }

        // fake files not related to configs
        std::fs::write(tmp_dir_path.join("microdroid.img"), b"")?;
        std::fs::write(tmp_dir_path.join("microdroid_foobar.apk"), b"")?;

        let glob_pattern = match tmp_dir_path.join("microdroid*.json").to_str() {
            Some(s) => s.to_owned(),
            None => bail!("tmp_dir_path {:?} is not UTF-8", tmp_dir_path),
        };

        let result = extract_os_names_from_configs(&glob_pattern)?;
        if result != os_names {
            bail!("Expected {:?} but was {:?}", os_names, result);
        }
        Ok(())
    }

    #[test]
    fn test_find_early_vms_from_xml() -> Result<()> {
        let tmp_dir = tempfile::TempDir::new()?;
        let tmp_dir_path = tmp_dir.path().to_owned();
        let xml_path = tmp_dir_path.join("early_vms.xml");

        std::fs::write(
            &xml_path,
            br#"<?xml version="1.0" encoding="utf-8"?>
        <early_vms>
            <early_vm>
                <name>vm_demo_native_early</name>
                <cid>123</cid>
                <path>/system/bin/vm_demo_native_early</path>
            </early_vm>
            <early_vm>
                <name>vm_demo_native_early_2</name>
                <cid>456</cid>
                <path>/system/bin/vm_demo_native_early_2</path>
            </early_vm>
        </early_vms>
        "#,
        )?;

        let cid_range = 100..1000;

        let early_vms = get_early_vms_in_path(&xml_path)?;
        validate_cid_range(&early_vms, &cid_range)?;

        let test_cases = [
            (
                "vm_demo_native_early",
                EarlyVm {
                    name: "vm_demo_native_early".to_owned(),
                    cid: 123,
                    path: "/system/bin/vm_demo_native_early".to_owned(),
                },
            ),
            (
                "vm_demo_native_early_2",
                EarlyVm {
                    name: "vm_demo_native_early_2".to_owned(),
                    cid: 456,
                    path: "/system/bin/vm_demo_native_early_2".to_owned(),
                },
            ),
        ];

        for (name, expected) in test_cases {
            let result = find_early_vm(&early_vms, name)?;
            assert_eq!(result, &expected);
        }

        Ok(())
    }

    #[test]
    fn test_invalid_cid_validation() -> Result<()> {
        let tmp_dir = tempfile::TempDir::new()?;
        let xml_path = tmp_dir.path().join("early_vms.xml");

        let cid_range = 100..1000;

        for cid in [-1, 999999] {
            std::fs::write(
                &xml_path,
                format!(
                    r#"<?xml version="1.0" encoding="utf-8"?>
        <early_vms>
            <early_vm>
                <name>vm_demo_invalid_cid</name>
                <cid>{cid}</cid>
                <path>/system/bin/vm_demo_invalid_cid</path>
            </early_vm>
        </early_vms>
        "#
                ),
            )?;

            let early_vms = get_early_vms_in_path(&xml_path)?;
            assert!(validate_cid_range(&early_vms, &cid_range).is_err(), "should fail");
        }

        Ok(())
    }

    #[test]
    fn test_symlink_to_system_ext_supported() -> Result<()> {
        let link_path = Path::new("/system/system_ext/file");
        let partition = find_partition(Some(link_path)).unwrap();
        assert_eq!(CallingPartition::SystemExt, partition);
        Ok(())
    }

    #[test]
    fn test_symlink_to_product_supported() -> Result<()> {
        let link_path = Path::new("/system/product/file");
        let partition = find_partition(Some(link_path)).unwrap();
        assert_eq!(CallingPartition::Product, partition);
        Ok(())
    }

    #[test]
    fn test_vendor_in_data() {
        assert_eq!(
            CallingPartition::Vendor,
            find_partition(Some(Path::new("/data/nativetest64/vendor/file"))).unwrap()
        );
    }

    #[test]
    fn early_vm_exe_paths_match_succeeds_with_same_paths() {
        let early_vm = EarlyVm {
            name: "vm_demo_native_early".to_owned(),
            cid: 123,
            path: "/system_ext/bin/vm_demo_native_early".to_owned(),
        };
        let calling_exe_path = "/system_ext/bin/vm_demo_native_early";
        assert!(early_vm.check_exe_paths_match(calling_exe_path).is_ok())
    }

    #[test]
    fn early_vm_exe_paths_match_succeeds_with_calling_exe_path_from_system() {
        let early_vm = EarlyVm {
            name: "vm_demo_native_early".to_owned(),
            cid: 123,
            path: "/system_ext/bin/vm_demo_native_early".to_owned(),
        };
        let calling_exe_path = "/system/system_ext/bin/vm_demo_native_early";
        assert!(early_vm.check_exe_paths_match(calling_exe_path).is_ok())
    }

    #[test]
    fn early_vm_exe_paths_match_fails_with_unmatched_paths() {
        let early_vm = EarlyVm {
            name: "vm_demo_native_early".to_owned(),
            cid: 123,
            path: "/system_ext/bin/vm_demo_native_early".to_owned(),
        };
        let calling_exe_path = "/system/etc/system_ext/bin/vm_demo_native_early";
        assert!(early_vm.check_exe_paths_match(calling_exe_path).is_err())
    }

    #[test]
    fn test_duplicated_early_vms() -> Result<()> {
        let tmp_dir = tempfile::TempDir::new()?;
        let tmp_dir_path = tmp_dir.path().to_owned();
        let xml_path = tmp_dir_path.join("early_vms.xml");

        std::fs::write(
            &xml_path,
            br#"<?xml version="1.0" encoding="utf-8"?>
        <early_vms>
            <early_vm>
                <name>vm_demo_duplicated_name</name>
                <cid>456</cid>
                <path>/system/bin/vm_demo_duplicated_name_1</path>
            </early_vm>
            <early_vm>
                <name>vm_demo_duplicated_name</name>
                <cid>789</cid>
                <path>/system/bin/vm_demo_duplicated_name_2</path>
            </early_vm>
        </early_vms>
        "#,
        )?;

        let cid_range = 100..1000;

        let early_vms = get_early_vms_in_path(&xml_path)?;
        validate_cid_range(&early_vms, &cid_range)?;

        assert!(find_early_vm(&early_vms, "vm_demo_duplicated_name").is_err(), "should fail");

        Ok(())
    }

    #[test]
    fn test_vm_sched_profile_from_aidl_cpu_options() {
        let cpu_options =
            I::CpuOptions { cpuTopology: I::CpuTopology::MatchHost(true), boostUclamp: false };
        assert_eq!(
            from_aidl_cpu_options(&cpu_options),
            VmSchedProfile {
                cpu_topology: CpuTopology::MatchHost,
                use_virtfreq: true,
                boost_uclamp: false,
            }
        );

        let cpu_options =
            I::CpuOptions { cpuTopology: I::CpuTopology::MatchHost(true), boostUclamp: true };
        assert_eq!(
            from_aidl_cpu_options(&cpu_options),
            VmSchedProfile {
                cpu_topology: CpuTopology::MatchHost,
                use_virtfreq: true,
                boost_uclamp: true,
            }
        );

        let cpu_options =
            I::CpuOptions { cpuTopology: I::CpuTopology::CpuCount(7), boostUclamp: false };
        assert_eq!(
            from_aidl_cpu_options(&cpu_options),
            VmSchedProfile {
                cpu_topology: CpuTopology::VCpuTopology(VCpuTopologyConfig {
                    num_cpus: 7,
                    vcpu_affinity: None
                }),
                use_virtfreq: false,
                boost_uclamp: false,
            }
        );

        let cpu_options =
            I::CpuOptions { cpuTopology: I::CpuTopology::CpuCount(7), boostUclamp: true };
        assert_eq!(
            from_aidl_cpu_options(&cpu_options),
            VmSchedProfile {
                cpu_topology: CpuTopology::VCpuTopology(VCpuTopologyConfig {
                    num_cpus: 7,
                    vcpu_affinity: None
                }),
                use_virtfreq: false,
                boost_uclamp: true,
            }
        );
    }

    #[test]
    fn test_security_vm_kind_root_of_trust_props() {
        assert_eq!(
            SecurityVmKind::Desktop.root_of_trust_props(),
            &["ro.boot.vbmeta.device_state", "ro.boot.vbmeta.digest", "ro.boot.verifiedbootstate",]
        );
        assert_eq!(
            SecurityVmKind::Common.root_of_trust_props(),
            &[
                "ro.boot.vbmeta.device_state",
                "ro.boot.vbmeta.digest",
                "ro.boot.vbmeta.public_key_digest",
                "ro.boot.verifiedbootstate",
            ]
        );
    }

    #[test]
    fn test_root_of_trust_prop_names_have_prefix() {
        for kind in [SecurityVmKind::Desktop, SecurityVmKind::Common] {
            for prop in kind.root_of_trust_props() {
                assert!(
                    prop.starts_with(ROOT_OF_TRUST_PROP_PREFIX),
                    "Property {prop} must start with {ROOT_OF_TRUST_PROP_PREFIX}"
                );
                let stripped = prop.strip_prefix(ROOT_OF_TRUST_PROP_PREFIX).unwrap();
                let host_prop = format!("{ROOT_OF_TRUST_PROP_HOST_PREFIX}{stripped}");
                assert!(host_prop.starts_with("host."));
            }
        }
    }

    #[test]
    fn test_get_security_vm_kind_desktop() {
        let raw_config = I::VirtualMachineConfig::RawConfig(I::VirtualMachineRawConfig {
            name: "security_vm".to_string(),
            instanceId: *DESKTOP_SECURITY_VM_INSTANCE_ID,
            ..Default::default()
        });
        assert_eq!(get_security_vm_kind(&raw_config), Some(SecurityVmKind::Desktop));

        let app_config = I::VirtualMachineConfig::AppConfig(I::VirtualMachineAppConfig {
            name: "security_vm".to_string(),
            instanceId: *DESKTOP_SECURITY_VM_INSTANCE_ID,
            ..Default::default()
        });
        assert_eq!(get_security_vm_kind(&app_config), Some(SecurityVmKind::Desktop));
    }

    #[test]
    fn test_get_security_vm_kind_desktop_wrong_name() {
        let raw_config = I::VirtualMachineConfig::RawConfig(I::VirtualMachineRawConfig {
            name: "other_vm".to_string(),
            instanceId: *DESKTOP_SECURITY_VM_INSTANCE_ID,
            ..Default::default()
        });
        assert_eq!(get_security_vm_kind(&raw_config), None);

        let app_config = I::VirtualMachineConfig::AppConfig(I::VirtualMachineAppConfig {
            name: "other_vm".to_string(),
            instanceId: *DESKTOP_SECURITY_VM_INSTANCE_ID,
            ..Default::default()
        });
        assert_eq!(get_security_vm_kind(&app_config), None);
    }

    #[test]
    fn test_get_security_vm_kind_common() {
        let raw_config = I::VirtualMachineConfig::RawConfig(I::VirtualMachineRawConfig {
            name: "security_vm".to_string(),
            instanceId: *SECURITY_VM_INSTANCE_ID,
            ..Default::default()
        });
        assert_eq!(get_security_vm_kind(&raw_config), Some(SecurityVmKind::Common));

        let app_config = I::VirtualMachineConfig::AppConfig(I::VirtualMachineAppConfig {
            name: "custom_name".to_string(),
            instanceId: *SECURITY_VM_INSTANCE_ID,
            ..Default::default()
        });
        assert_eq!(get_security_vm_kind(&app_config), Some(SecurityVmKind::Common));
    }

    #[test]
    fn test_get_security_vm_kind_unknown_instance_id() {
        let raw_config = I::VirtualMachineConfig::RawConfig(I::VirtualMachineRawConfig {
            name: "security_vm".to_string(),
            instanceId: [0x42; 64],
            ..Default::default()
        });
        assert_eq!(get_security_vm_kind(&raw_config), None);

        let app_config = I::VirtualMachineConfig::AppConfig(I::VirtualMachineAppConfig {
            name: "security_vm".to_string(),
            instanceId: [0x42; 64],
            ..Default::default()
        });
        assert_eq!(get_security_vm_kind(&app_config), None);
    }
}
