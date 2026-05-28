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

//! Helper functions for VFIO operations.

use crate::aidl as I;
use anyhow::{Context, bail};
use binder::{BinderFeatures, Interface, Strong};
use log::error;
use std::fs::{read_link, write};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

const DEV_VFIO_PATH: &str = "/dev/vfio/vfio";
const SYSFS_PLATFORM_DEVICES_PATH: &str = "/sys/devices/platform/";
const VFIO_PLATFORM_DRIVER_PATH: &str = "/sys/bus/platform/drivers/vfio-platform";
const SYSFS_PLATFORM_DRIVERS_PROBE_PATH: &str = "/sys/bus/platform/drivers_probe";
const VFIO_PLATFORM_DRIVER_NAME: &str = "vfio-platform";
// To remove the override and match the device driver by "compatible" string again,
// driver_override file must be cleared. Writing an empty string (same as
// `echo -n "" > driver_override`) won't' clear the file, so append a newline char.
const DEFAULT_DRIVER: &str = "\n";

pub(crate) static IS_VFIO_SUPPORTED: LazyLock<bool> = LazyLock::new(|| {
    Path::new(DEV_VFIO_PATH).exists() && Path::new(VFIO_PLATFORM_DRIVER_PATH).exists()
});

pub(crate) struct BoundDevice {
    device_name: String,
    dtbo_label: String,
}

impl BoundDevice {
    pub(crate) fn new_binder(
        device_name: String,
        dtbo_label: String,
    ) -> anyhow::Result<Strong<dyn I::IBoundDevice>> {
        bind_device_to_vfio_driver(&device_name)?;
        Ok(I::BnBoundDevice::new_binder(
            Self { device_name, dtbo_label },
            BinderFeatures::default(),
        ))
    }
}

impl Drop for BoundDevice {
    fn drop(&mut self) {
        unbind_device_from_vfio_driver(&self.device_name).unwrap_or_else(|e| {
            error!("did not restore {} driver: {}", self.device_name, e);
        });
    }
}

impl Interface for BoundDevice {}

impl I::IBoundDevice for BoundDevice {
    fn getSysfsPath(&self) -> binder::Result<String> {
        let path = get_vfio_device_path(&self.device_name);
        Ok(path.to_str().unwrap().to_string())
    }

    fn getDtboLabel(&self) -> binder::Result<String> {
        Ok(self.dtbo_label.clone())
    }
}

pub(crate) fn get_vfio_device_name(path: &Path) -> anyhow::Result<String> {
    let path = path.canonicalize().with_context(|| format!("can't canonicalize {path:?}"))?;

    if !path.starts_with(SYSFS_PLATFORM_DEVICES_PATH) {
        bail!("{path:?} is not a platform device");
    }

    let device_name = path
        .file_name()
        .with_context(|| format!("can't get device name from {path:?}"))?
        .to_str()
        .context("invalid filename")?
        .to_string();

    Ok(device_name)
}

fn get_vfio_device_path(device_name: &str) -> PathBuf {
    Path::new(SYSFS_PLATFORM_DEVICES_PATH).join(device_name)
}

fn get_device_iommu_group(path: &Path) -> Option<u64> {
    let group_path = read_link(path.join("iommu_group")).ok()?;
    let group = group_path.file_name()?;
    group.to_str()?.parse().ok()
}

fn current_driver(path: &Path) -> Option<String> {
    let driver_path = read_link(path.join("driver")).ok()?;
    let bound_driver = driver_path.file_name()?;
    bound_driver.to_str().map(str::to_string)
}

fn try_bind_driver(device_name: &str, driver: &str) -> anyhow::Result<PathBuf> {
    let path = get_vfio_device_path(device_name);
    if Some(driver) == current_driver(&path).as_deref() {
        // already bound
        return Ok(path);
    }

    // unbind
    let unbind_path = path.join("driver/unbind");
    if unbind_path.exists() {
        write(&unbind_path, device_name.as_bytes())
            .with_context(|| format!("could not unbind {device_name}"))?;
    }
    if path.join("driver").exists() {
        bail!("could not unbind {device_name}");
    }

    // bind to new driver
    write(path.join("driver_override"), driver.as_bytes())
        .with_context(|| format!("could not bind {device_name} to '{driver}' driver"))?;

    write(SYSFS_PLATFORM_DRIVERS_PROBE_PATH, device_name.as_bytes())
        .with_context(|| format!("could not write {device_name} to drivers-probe"))?;

    // final check
    let new_driver = current_driver(&path);
    if new_driver.is_none() || Some(driver) != new_driver.as_deref() && driver != DEFAULT_DRIVER {
        bail!("{path:?} still not bound to '{driver}' driver");
    }

    Ok(path)
}

fn bind_device_to_vfio_driver(device_name: &str) -> anyhow::Result<()> {
    let path = try_bind_driver(device_name, VFIO_PLATFORM_DRIVER_NAME)?;

    if get_device_iommu_group(&path).is_none() {
        bail!("can't get iommu group for {device_name}");
    }

    Ok(())
}

fn unbind_device_from_vfio_driver(device_name: &str) -> anyhow::Result<()> {
    let path = try_bind_driver(device_name, DEFAULT_DRIVER)?;

    if Some(VFIO_PLATFORM_DRIVER_NAME) == current_driver(&path).as_deref() {
        bail!("{device_name} still bound to vfio driver");
    }

    Ok(())
}
