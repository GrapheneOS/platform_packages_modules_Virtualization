// Copyright 2023, The Android Open Source Project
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

//! Implementation of the AIDL interface of VfioHandler.

use anyhow::{Context, anyhow};
pub use android_system_virtualizationservice_internal::aidl::android::system::virtualizationservice_internal::IVfioBindingGuard::{IVfioBindingGuard, BnVfioBindingGuard};
pub use android_system_virtualizationservice_internal::aidl::android::system::virtualizationservice_internal::IVfioHandler::IVfioHandler;
pub use android_system_virtualizationservice::aidl::android::system::virtualizationservice::AssignableDevice::AssignableDevice;
use android_system_virtualizationservice_internal::binder::ParcelFileDescriptor;
use binder::{self, ExceptionCode, Interface, IntoBinderResult, Strong};
use std::collections::HashSet;
use std::fs::File;
use std::path::Path;
use crate::vm_dtbo::write_vm_dtbo;
use crate::vfio::{get_vfio_device_name, IS_VFIO_SUPPORTED, VfioBindingGuard};

#[derive(Debug, Default)]
pub struct VfioHandler {}

impl VfioHandler {
    pub fn init() -> VfioHandler {
        VfioHandler::default()
    }
}

impl Interface for VfioHandler {}

impl IVfioHandler for VfioHandler {
    fn bindDevicesToVfioDriver(
        &self,
        devices: &[AssignableDevice],
    ) -> binder::Result<Vec<Strong<dyn IVfioBindingGuard>>> {
        // permission check is already done by IVirtualizationServiceInternal.
        if !*IS_VFIO_SUPPORTED {
            return Err(anyhow!("VFIO-platform not supported"))
                .or_binder_exception(ExceptionCode::UNSUPPORTED_OPERATION);
        }
        let mut set = HashSet::new();
        let mut vfio_guards = Vec::new();
        for AssignableDevice { sysfsPath: sysfs_path, .. } in devices {
            let path_str = sysfs_path
                .as_ref()
                .context("missing sysfsPath")
                .or_binder_exception(ExceptionCode::ILLEGAL_ARGUMENT)?;
            let device_name = get_vfio_device_name(Path::new(path_str))
                .or_binder_exception(ExceptionCode::ILLEGAL_ARGUMENT)?;
            if !set.insert(device_name.clone()) {
                return Err(anyhow!("duplicated device {sysfs_path:?}"))
                    .or_binder_exception(ExceptionCode::ILLEGAL_ARGUMENT);
            }
            let guard =
                VfioBindingGuard::new_binder(device_name).or_service_specific_exception(-1)?;
            vfio_guards.push(guard);
        }
        Ok(vfio_guards)
    }

    fn writeVmDtbo(&self, dtbo_fd: &ParcelFileDescriptor) -> binder::Result<()> {
        let mut dtbo_out = File::from(
            dtbo_fd
                .as_ref()
                .try_clone()
                .context("Failed to create File from ParcelFileDescriptor")
                .or_binder_exception(ExceptionCode::BAD_PARCELABLE)?,
        );
        write_vm_dtbo(&mut dtbo_out).or_service_specific_exception(-1)
    }
}
