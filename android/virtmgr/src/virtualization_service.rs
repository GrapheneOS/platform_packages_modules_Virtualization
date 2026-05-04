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

//! Implementation of the IVirtualizationService AIDL interface.

use crate::aidl;
use crate::atom::write_vm_creation_stats;
use crate::crosvm::VmInstance;
use crate::debug_config::DebugPolicy;
use crate::payload::ApexInfoList;
use crate::secretkeeper;
use crate::virtualmachine::{
    clone_file, create_or_update_idsig_file, create_vm_internal, format_as_android_vm_instance,
    format_as_encryptedstore, global_service, round_up, SUPPORTED_OS_NAMES,
};
use crate::{get_calling_pid, get_calling_uid};
use anyhow::{anyhow, Context, Result};
use binder::{
    self, ExceptionCode, Interface, IntoBinderResult, ParcelFileDescriptor, Status, StatusCode,
    Strong,
};
use log::{error, info, warn};
use rpcbinder::RpcServer;
use rustutils::android::system_properties;
use std::ffi::CStr;
use std::io::{Error, ErrorKind, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::{Arc, Mutex, Weak};

/// crosvm requires all partitions to be a multiple of 4KiB.
pub(crate) const PARTITION_GRANULARITY_BYTES: u64 = 4096;

/// Implementation of `IVirtualizationService`, the entry point of the AIDL service.
#[derive(Debug, Default)]
pub struct VirtualizationService {
    /// The VMs which have been created. When VMs are created a weak reference is added to this
    /// list while a strong reference is returned to the caller over Binder. Once all copies of
    /// the Binder client are dropped the weak reference here will become invalid, and will be
    /// removed from the list opportunistically the next time `add_vm` is called.
    pub vms: Mutex<Vec<Weak<VmInstance>>>,
    server: Mutex<Option<Weak<RpcServer>>>,
}

impl Interface for VirtualizationService {
    fn dump(&self, writer: &mut dyn Write, _args: &[&CStr]) -> Result<(), StatusCode> {
        check_permission("android.permission.DUMP").or(Err(StatusCode::PERMISSION_DENIED))?;
        let vms = self.get_vms();
        writeln!(writer, "Running {0} VMs:", vms.len()).or(Err(StatusCode::UNKNOWN_ERROR))?;
        for vm in vms {
            writeln!(writer, "VM CID: {}", vm.cid).or(Err(StatusCode::UNKNOWN_ERROR))?;
            writeln!(writer, "\tState: {:?}", vm.vm_state.lock().unwrap())
                .or(Err(StatusCode::UNKNOWN_ERROR))?;
            writeln!(writer, "\tPayload state {:?}", vm.payload_state())
                .or(Err(StatusCode::UNKNOWN_ERROR))?;
            writeln!(writer, "\tProtected: {}", vm.protected).or(Err(StatusCode::UNKNOWN_ERROR))?;
            writeln!(writer, "\ttemporary_directory: {}", vm.temporary_directory.to_string_lossy())
                .or(Err(StatusCode::UNKNOWN_ERROR))?;
            writeln!(writer, "\trequester_uid: {}", vm.requester_uid)
                .or(Err(StatusCode::UNKNOWN_ERROR))?;
            writeln!(writer, "\trequester_debug_pid: {}", vm.requester_debug_pid)
                .or(Err(StatusCode::UNKNOWN_ERROR))?;
        }
        Ok(())
    }
}

pub(crate) fn is_shutting_down() -> binder::Result<bool> {
    let shutdown_sysprop =
        system_properties::read("sys.shutdown.requested").or_service_specific_exception(-1)?;
    if shutdown_sysprop.is_none() {
        return Ok(false);
    }
    Ok(!shutdown_sysprop.unwrap().is_empty())
}

impl aidl::IVirtualizationService for VirtualizationService {
    /// Creates (but does not start) a new VM with the given configuration, assigning it the next
    /// available CID.
    ///
    /// Returns a binder `IVirtualMachine` object referring to it, as a handle for the client.
    fn createVm(
        &self,
        config: &aidl::VirtualMachineConfig,
        console_out_fd: Option<&ParcelFileDescriptor>,
        console_in_fd: Option<&ParcelFileDescriptor>,
        log_fd: Option<&ParcelFileDescriptor>,
        dump_dt_fd: Option<&ParcelFileDescriptor>,
    ) -> binder::Result<Strong<dyn aidl::IVirtualMachine>> {
        let mut is_protected = false;
        let ret = self.create_vm_internal(
            config,
            console_out_fd,
            console_in_fd,
            log_fd,
            &mut is_protected,
            dump_dt_fd,
        );
        write_vm_creation_stats(config, is_protected, &ret);
        ret
    }

    /// Allocate a new instance_id to the VM
    fn allocateInstanceId(&self) -> binder::Result<[u8; 64]> {
        check_manage_access()?;
        if let Some(service) = global_service() {
            service.allocateInstanceId()
        } else {
            Err(anyhow!("early_virtmgr doesn't support allocateInstanceId"))
                .or_binder_exception(ExceptionCode::UNSUPPORTED_OPERATION)
        }
    }

    /// Initialise an empty partition image of the given size to be used as a writable partition.
    fn initializeWritablePartition(
        &self,
        image_fd: &ParcelFileDescriptor,
        size_bytes: i64,
        partition_type: aidl::PartitionType,
    ) -> binder::Result<()> {
        check_manage_access()?;
        let size_bytes = size_bytes
            .try_into()
            .with_context(|| format!("Invalid size: {size_bytes}"))
            .or_binder_exception(ExceptionCode::ILLEGAL_ARGUMENT)?;
        let size_bytes = round_up(size_bytes, PARTITION_GRANULARITY_BYTES);
        let mut image = clone_file(image_fd)?;
        // initialize the file. Any data in the file will be erased.
        image
            .seek(SeekFrom::Start(0))
            .context("failed to move cursor to start")
            .or_service_specific_exception(-1)?;
        image.set_len(0).context("Failed to reset a file").or_service_specific_exception(-1)?;
        // Set the file length. In most filesystems, this will not allocate any physical disk
        // space, it will only change the logical size.
        image
            .set_len(size_bytes)
            .context("Failed to extend file")
            .or_service_specific_exception(-1)?;

        use aidl::PartitionType;
        match partition_type {
            PartitionType::RAW => Ok(()),
            PartitionType::ANDROID_VM_INSTANCE => format_as_android_vm_instance(&mut image),
            PartitionType::ENCRYPTEDSTORE => format_as_encryptedstore(&mut image),
            _ => Err(Error::new(
                ErrorKind::Unsupported,
                format!("Unsupported partition type {partition_type:?}"),
            )),
        }
        .with_context(|| format!("Failed to initialize partition as {partition_type:?}"))
        .or_service_specific_exception(-1)?;

        Ok(())
    }

    fn setEncryptedStorageSize(
        &self,
        image_fd: &ParcelFileDescriptor,
        size: i64,
    ) -> binder::Result<()> {
        check_manage_access()?;

        let size = size
            .try_into()
            .with_context(|| format!("Invalid size: {size}"))
            .or_binder_exception(ExceptionCode::ILLEGAL_ARGUMENT)?;
        let size = round_up(size, PARTITION_GRANULARITY_BYTES);

        let image = clone_file(image_fd)?;
        let image_size = image.metadata().unwrap().len();

        if image_size > size {
            return Err(Status::new_exception_str(
                ExceptionCode::ILLEGAL_ARGUMENT,
                Some("Can't shrink encrypted storage"),
            ));
        }
        // Reset the file length. In most filesystems, this will not allocate any physical disk
        // space, it will only change the logical size.
        image.set_len(size).context("Failed to extend file").or_service_specific_exception(-1)?;
        Ok(())
    }

    /// Creates or update the idsig file by digesting the input APK file.
    fn createOrUpdateIdsigFile(
        &self,
        input_fd: &ParcelFileDescriptor,
        idsig_fd: &ParcelFileDescriptor,
    ) -> binder::Result<()> {
        check_manage_access()?;

        create_or_update_idsig_file(input_fd, idsig_fd).or_service_specific_exception(-1)?;
        Ok(())
    }

    /// Get a list of all currently running VMs. This method is only intended for debug purposes,
    /// and as such is only permitted from the shell user.
    fn debugListVms(&self) -> binder::Result<Vec<aidl::VirtualMachineDebugInfo>> {
        // Delegate to the global service, including checking the debug permission.
        if let Some(service) = global_service() {
            service.debugListVms()
        } else {
            Err(anyhow!("early_virtmgr doesn't support debugListVms"))
                .or_binder_exception(ExceptionCode::UNSUPPORTED_OPERATION)
        }
    }

    /// Get a list of assignable device types.
    fn getAssignableDevices(&self) -> binder::Result<Vec<aidl::AssignableDevice>> {
        // Delegate to the global service, including checking the permission.
        if let Some(service) = global_service() {
            service.getAssignableDevices()
        } else {
            Err(anyhow!("early_virtmgr doesn't support getAssignableDevices"))
                .or_binder_exception(ExceptionCode::UNSUPPORTED_OPERATION)
        }
    }

    /// Get a list of supported OSes.
    fn getSupportedOSList(&self) -> binder::Result<Vec<String>> {
        Ok(Vec::from_iter(SUPPORTED_OS_NAMES.iter().cloned()))
    }

    /// Get printable debug policy for testing and debugging
    fn getDebugPolicy(&self) -> binder::Result<String> {
        let debug_policy = DebugPolicy::from_host();
        Ok(format!("{debug_policy:?}"))
    }

    /// Returns whether given feature is enabled
    fn isFeatureEnabled(&self, feature: &str) -> binder::Result<bool> {
        check_manage_access()?;
        Ok(avf_features::is_feature_enabled(feature))
    }

    fn enableTestAttestation(&self) -> binder::Result<()> {
        if let Some(service) = global_service() {
            service.enableTestAttestation()
        } else {
            Err(anyhow!("early_virtmgr doesn't support enableTestAttestation"))
                .or_binder_exception(ExceptionCode::UNSUPPORTED_OPERATION)
        }
    }

    fn isRemoteAttestationSupported(&self) -> binder::Result<bool> {
        check_manage_access()?;
        if let Some(service) = global_service() {
            service.isRemoteAttestationSupported()
        } else {
            Err(anyhow!("early_virtmgr doesn't support isRemoteAttestationSupported"))
                .or_binder_exception(ExceptionCode::UNSUPPORTED_OPERATION)
        }
    }

    fn isUpdatableVmSupported(&self) -> binder::Result<bool> {
        // The response is specific to Microdroid. Updatable VMs are only possible if device
        // supports Secretkeeper. Guest OS needs to use Secretkeeper based secrets. Microdroid does
        // this, however other guest OSes may do things differently.
        check_manage_access()?;
        Ok(secretkeeper::is_declared())
    }

    fn removeVmInstance(&self, instance_id: &[u8; 64]) -> binder::Result<()> {
        check_manage_access()?;
        if let Some(service) = global_service() {
            service.removeVmInstance(instance_id)
        } else {
            Err(anyhow!("early_virtmgr doesn't support removeVmInstance"))
                .or_binder_exception(ExceptionCode::UNSUPPORTED_OPERATION)
        }
    }

    fn claimVmInstance(&self, instance_id: &[u8; 64]) -> binder::Result<()> {
        check_manage_access()?;
        if let Some(service) = global_service() {
            service.claimVmInstance(instance_id)
        } else {
            Err(anyhow!("early_virtmgr doesn't support claimVmInstance"))
                .or_binder_exception(ExceptionCode::UNSUPPORTED_OPERATION)
        }
    }

    fn startOrStopAdbd(&self, cid: i32, start: bool) -> binder::Result<()> {
        // Delegate to the global service, including checking the debug permission.
        if let Some(service) = global_service() {
            service.startOrStopAdbd(cid, start)
        } else {
            Err(anyhow!("early_virtmgr doesn't support startOrStopAdbd"))
                .or_binder_exception(ExceptionCode::UNSUPPORTED_OPERATION)
        }
    }

    fn requestShutdown(&self) -> binder::Result<()> {
        info!("Shutdown requested");
        if let Some(server) = self.server.lock().unwrap().as_ref().and_then(|s| s.upgrade()) {
            server.shutdown().map_err(|e| {
                error!("Failed to shutdown RpcServer: {e:?}");
                StatusCode::UNKNOWN_ERROR
            })?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CallingPartition {
    Odm,
    Product,
    System,
    SystemExt,
    Vendor,
    Unknown,
}

impl CallingPartition {
    pub fn as_str(&self) -> &'static str {
        match self {
            CallingPartition::Odm => "odm",
            CallingPartition::Product => "product",
            CallingPartition::System => "system",
            CallingPartition::SystemExt => "system_ext",
            CallingPartition::Vendor => "vendor",
            CallingPartition::Unknown => "[unknown]",
        }
    }
}

impl std::fmt::Display for CallingPartition {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.as_str())
    }
}

pub fn find_partition(path: Option<&Path>) -> binder::Result<CallingPartition> {
    let Some(path) = path else {
        return Ok(CallingPartition::System);
    };
    if path.starts_with("/system/system_ext/") {
        return Ok(CallingPartition::SystemExt);
    }
    if path.starts_with("/system/product/") || path.starts_with("/mnt/product/") {
        return Ok(CallingPartition::Product);
    }
    if path.starts_with("/data/nativetest/vendor/")
        || path.starts_with("/data/nativetest64/vendor/")
        || path.starts_with("/mnt/vendor/")
    {
        return Ok(CallingPartition::Vendor);
    }

    let partition = {
        let mut components = path.components();
        let Some(std::path::Component::Normal(partition)) = components.nth(1) else {
            return Err(anyhow!("Can't find partition in '{}'", path.display()))
                .or_service_specific_exception(-1);
        };

        // If path is under /apex, find a partition of the preinstalled .apex path
        if partition == "apex" {
            let Some(std::path::Component::Normal(apex_name)) = components.next() else {
                return Err(anyhow!("Can't find apex name for '{}'", path.display()))
                    .or_service_specific_exception(-1);
            };
            let apex_info_list = ApexInfoList::load()
                .context("Failed to get apex info list")
                .or_service_specific_exception(-1)?;
            apex_info_list
                .list
                .iter()
                .find(|apex_info| apex_info.name.as_str() == apex_name)
                .map(|apex_info| apex_info.partition.to_lowercase())
                .ok_or(anyhow!("Can't find apex info for {apex_name:?}"))
                .or_service_specific_exception(-1)?
        } else {
            partition.to_string_lossy().into_owned()
        }
    };
    Ok(match partition.as_str() {
        "odm" => CallingPartition::Odm,
        "product" => CallingPartition::Product,
        "system" => CallingPartition::System,
        "system_ext" => CallingPartition::SystemExt,
        "vendor" => CallingPartition::Vendor,
        _ => {
            warn!("unknown partition for '{}'", path.display());
            CallingPartition::Unknown
        }
    })
}

impl VirtualizationService {
    pub fn init() -> VirtualizationService {
        VirtualizationService::default()
    }

    pub fn set_server(&self, server: Weak<RpcServer>) {
        *self.server.lock().unwrap() = Some(server);
    }

    pub fn get_vms(&self) -> Vec<Arc<VmInstance>> {
        let mut vms = self.vms.lock().unwrap();
        vms.retain(|vm| vm.strong_count() > 0);
        vms.iter().map(|vm| vm.upgrade().unwrap()).collect()
    }

    fn create_vm_internal(
        &self,
        config: &aidl::VirtualMachineConfig,
        console_out_fd: Option<&ParcelFileDescriptor>,
        console_in_fd: Option<&ParcelFileDescriptor>,
        log_fd: Option<&ParcelFileDescriptor>,
        is_protected: &mut bool,
        dump_dt_fd: Option<&ParcelFileDescriptor>,
    ) -> binder::Result<Strong<dyn aidl::IVirtualMachine>> {
        create_vm_internal(
            self,
            config,
            console_out_fd,
            console_in_fd,
            log_fd,
            is_protected,
            dump_dt_fd,
        )
    }
}

/// Checks whether the caller has a specific permission
pub fn check_permission(perm: &str) -> binder::Result<()> {
    if cfg!(early) {
        // Skip permission check for early VMs, in favor of SELinux
        return Ok(());
    }
    let calling_pid = get_calling_pid();
    let calling_uid = get_calling_uid();
    // Root can do anything
    if calling_uid == 0 {
        return Ok(());
    }
    let perm_svc: Strong<dyn aidl::IPermissionController> =
        binder::wait_for_interface("permission")?;
    if perm_svc.checkPermission(perm, calling_pid, calling_uid as i32)? {
        Ok(())
    } else {
        Err(anyhow!("does not have the {} permission", perm))
            .or_binder_exception(ExceptionCode::SECURITY)
    }
}

/// Check whether the caller of the current Binder method is allowed to manage VMs
pub fn check_manage_access() -> binder::Result<()> {
    check_permission("android.permission.MANAGE_VIRTUAL_MACHINE")
}

/// Check whether the caller of the current Binder method is allowed to create custom VMs
pub fn check_use_custom_virtual_machine() -> binder::Result<()> {
    check_permission("android.permission.USE_CUSTOM_VIRTUAL_MACHINE")
}

/// Check whether the caller of the current binder method is allowed to use relaxed microdroid
/// rollback protection schema.
pub fn check_use_relaxed_microdroid_rollback_protection() -> binder::Result<()> {
    check_permission("android.permission.USE_RELAXED_MICRODROID_ROLLBACK_PROTECTION")
}
