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

use anyhow::{anyhow, Context};
use android_system_virtualizationservice_internal::aidl::android::system::virtualizationservice_internal::IBoundDevice::{IBoundDevice, BnBoundDevice};
use android_system_virtualizationservice_internal::aidl::android::system::virtualizationservice_internal::IVfioHandler::IVfioHandler;
use android_system_virtualizationservice::aidl::android::system::virtualizationservice::AssignableDevice::AssignableDevice;
use android_system_virtualizationservice_internal::binder::ParcelFileDescriptor;
use binder::{self, BinderFeatures, ExceptionCode, Interface, IntoBinderResult, Strong};
use log::error;
use std::collections::HashSet;
use std::fs::File;
use std::path::Path;
use crate::vm_dtbo::write_vm_dtbo;
use crate::vfio::{get_vfio_device_name, bind_device_to_vfio_driver, unbind_device_from_vfio_driver, IS_VFIO_SUPPORTED, get_vfio_device_path};

// Device bound to VFIO driver.
struct BoundDevice {
    device_name: String,
    dtbo_label: String,
}

impl Interface for BoundDevice {}

impl IBoundDevice for BoundDevice {
    fn getSysfsPath(&self) -> binder::Result<String> {
        let path = get_vfio_device_path(&self.device_name);
        Ok(path.to_str().unwrap().to_string())
    }

    fn getDtboLabel(&self) -> binder::Result<String> {
        Ok(self.dtbo_label.clone())
    }
}

impl Drop for BoundDevice {
    fn drop(&mut self) {
        unbind_device_from_vfio_driver(&self.device_name).unwrap_or_else(|e| {
            error!("did not restore {} driver: {}", self.device_name, e);
        });
    }
}

impl BoundDevice {
    fn new_binder(device_name: String, dtbo_label: String) -> Strong<dyn IBoundDevice> {
        BnBoundDevice::new_binder(
            BoundDevice { device_name, dtbo_label },
            BinderFeatures::default(),
        )
    }
}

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
    ) -> binder::Result<Vec<Strong<dyn IBoundDevice>>> {
        // permission check is already done by IVirtualizationServiceInternal.
        if !*IS_VFIO_SUPPORTED {
            return Err(anyhow!("VFIO-platform not supported"))
                .or_binder_exception(ExceptionCode::UNSUPPORTED_OPERATION);
        }
        let mut set = HashSet::new();
        let mut bound_devices = Vec::new();
        for AssignableDevice { node, dtbo_label } in devices {
            let device_name = get_vfio_device_name(Path::new(&node))
                .or_binder_exception(ExceptionCode::ILLEGAL_ARGUMENT)?;
            if !set.insert(device_name.clone()) {
                return Err(anyhow!("duplicated device {node:?}"))
                    .or_binder_exception(ExceptionCode::ILLEGAL_ARGUMENT);
            }
            bind_device_to_vfio_driver(&device_name).or_service_specific_exception(-1)?;
            bound_devices.push(BoundDevice::new_binder(device_name, dtbo_label.clone()));
        }
        Ok(bound_devices)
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
