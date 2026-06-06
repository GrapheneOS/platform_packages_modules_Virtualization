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

//! Logic for parsing assigned_devices.xml.

#[cfg(any(not(test), target_os = "android"))]
use crate::aidl as I;

use anyhow::{Context, ensure};
use log::warn;
use serde::Deserialize;
use std::collections::HashSet;
use std::fs::File;
use std::io::Read;
use std::path::Path;

#[derive(Debug, Deserialize, PartialEq)]
pub(crate) struct AssignableDeviceXml {
    pub(crate) dtbo_label: String,
    pub(crate) sysfs_path: Option<String>,
}

#[cfg(any(not(test), target_os = "android"))]
impl From<AssignableDeviceXml> for I::AssignableDevice {
    fn from(xml: AssignableDeviceXml) -> Self {
        Self { sysfsPath: xml.sysfs_path, dtboLabel: xml.dtbo_label }
    }
}

#[derive(Debug, Default, Deserialize, PartialEq)]
struct AssignableDevicesXml {
    #[serde(default)]
    device: Vec<AssignableDeviceXml>,
}

#[cfg_attr(test, allow(dead_code))]
pub(crate) fn get_assignable_devices() -> anyhow::Result<Vec<AssignableDeviceXml>> {
    let xml_path = Path::new("/vendor/etc/avf/assignable_devices.xml");
    if !xml_path.exists() {
        return Ok(Vec::new());
    }

    let file = File::open(xml_path).context("Failed to open assignable_devices.xml")?;

    let mut devices = parse_assignable_devices(file)?;

    devices.retain(|device| {
        if let Some(ref sysfs_path) = device.sysfs_path {
            if !Path::new(sysfs_path).exists() {
                warn!("assignable device {device:?} doesn't exist; ignoring...");
                return false;
            }
        }
        true
    });

    Ok(devices)
}

fn parse_assignable_devices<R: Read>(reader: R) -> anyhow::Result<Vec<AssignableDeviceXml>> {
    let xml: AssignableDevicesXml =
        serde_xml_rs::from_reader(reader).context("can't parse assignable_devices.xml")?;

    for device in &xml.device {
        if let Some(ref sysfs_path) = device.sysfs_path {
            ensure!(
                Path::new(sysfs_path).is_absolute(),
                "sysfs_path must be absolute: {sysfs_path}",
            );
        }
    }

    let mut device_set = HashSet::new();
    let mut devices = xml.device;
    devices.retain(move |device| {
        if let Some(ref sysfs_path) = device.sysfs_path {
            if device_set.contains(sysfs_path) {
                warn!("duplicated assignable device {device:?}; ignoring...");
                return false;
            }

            device_set.insert(sysfs_path.clone());
        }
        true
    });
    Ok(devices)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_xml_empty() {
        let xml = r#""#;
        let result = parse_assignable_devices(xml.as_bytes());
        assert!(result.is_err());
    }

    #[test]
    fn parse_xml_without_devices() {
        let xml = r#"<devices></devices>"#;
        let devices = parse_assignable_devices(xml.as_bytes()).unwrap();
        assert_eq!(devices, &[]);
    }

    #[test]
    fn parse_xml_with_single_device() {
        let xml = r#"
            <devices>
                <device>
                    <dtbo_label>pinctrl</dtbo_label>
                    <sysfs_path>/sys/bus/platform/devices/1c00000.pinctrl</sysfs_path>
                </device>
            </devices>
        "#;
        let devices = parse_assignable_devices(xml.as_bytes()).unwrap();
        assert_eq!(
            devices,
            &[AssignableDeviceXml {
                dtbo_label: "pinctrl".to_string(),
                sysfs_path: Some("/sys/bus/platform/devices/1c00000.pinctrl".to_string()),
            }]
        );
    }

    #[test]
    fn parse_xml_with_multiple_devices() {
        let xml = r#"
            <devices>
                <device>
                    <dtbo_label>pinctrl</dtbo_label>
                    <sysfs_path>/sys/bus/platform/devices/1c00000.pinctrl</sysfs_path>
                </device>
                <device>
                    <dtbo_label>ethernet</dtbo_label>
                    <sysfs_path>/sys/bus/platform/devices/1c20000.ethernet</sysfs_path>
                </device>
            </devices>
        "#;
        let devices = parse_assignable_devices(xml.as_bytes()).unwrap();
        assert_eq!(
            devices,
            &[
                AssignableDeviceXml {
                    dtbo_label: "pinctrl".to_string(),
                    sysfs_path: Some("/sys/bus/platform/devices/1c00000.pinctrl".to_string()),
                },
                AssignableDeviceXml {
                    dtbo_label: "ethernet".to_string(),
                    sysfs_path: Some("/sys/bus/platform/devices/1c20000.ethernet".to_string()),
                }
            ]
        );
    }

    #[test]
    fn parse_device_with_empty_dtbo_label() {
        let xml = r#"
            <devices>
                <device>
                    <dtbo_label></dtbo_label>
                    <sysfs_path>/sys/bus/platform/devices/1c00000.pinctrl</sysfs_path>
                </device>
            </devices>
        "#;
        let devices = parse_assignable_devices(xml.as_bytes()).unwrap();
        assert_eq!(
            devices,
            &[AssignableDeviceXml {
                dtbo_label: "".to_string(),
                sysfs_path: Some("/sys/bus/platform/devices/1c00000.pinctrl".to_string()),
            }]
        );
    }

    #[test]
    fn parse_device_with_empty_sysfs_path() {
        let xml = r#"
            <devices>
                <device>
                    <dtbo_label>pinctrl</dtbo_label>
                    <sysfs_path></sysfs_path>
                </device>
            </devices>
        "#;
        let result = parse_assignable_devices(xml.as_bytes());
        assert!(result.is_err());
    }

    #[test]
    fn parse_device_without_dtbo_label() {
        let xml = r#"
            <devices>
                <device>
                    <sysfs_path>/dev/null</sysfs_path>
                </device>
            </devices>
        "#;
        let result = parse_assignable_devices(xml.as_bytes());
        assert!(result.is_err());
    }

    #[test]
    fn parse_device_without_sysfs_path() {
        let xml = r#"
            <devices>
                <device>
                    <dtbo_label>label1</dtbo_label>
                </device>
            </devices>
        "#;
        let devices = parse_assignable_devices(xml.as_bytes()).unwrap();
        assert_eq!(
            devices,
            &[AssignableDeviceXml { dtbo_label: "label1".to_string(), sysfs_path: None }]
        );
    }

    #[test]
    fn parse_device_with_relative_sysfs_path() {
        let xml = r#"
            <devices>
                <device>
                    <dtbo_label>pinctrl</dtbo_label>
                    <sysfs_path>relative/path/1c00000.pinctrl</sysfs_path>
                </device>
            </devices>
        "#;
        let result = parse_assignable_devices(xml.as_bytes());
        assert!(result.is_err());
    }

    #[test]
    fn parse_device_with_reverse_field_order() {
        let xml = r#"
            <devices>
                <device>
                    <sysfs_path>/sys/bus/platform/devices/1c00000.pinctrl</sysfs_path>
                    <dtbo_label>pinctrl</dtbo_label>
                </device>
            </devices>
        "#;
        let devices = parse_assignable_devices(xml.as_bytes()).unwrap();
        assert_eq!(
            devices,
            &[AssignableDeviceXml {
                dtbo_label: "pinctrl".to_string(),
                sysfs_path: Some("/sys/bus/platform/devices/1c00000.pinctrl".to_string()),
            }]
        );
    }

    #[test]
    fn parse_device_with_duplicate_dtbo_label() {
        let xml = r#"
            <devices>
                <device>
                    <dtbo_label>label1</dtbo_label>
                    <dtbo_label>label2</dtbo_label>
                    <sysfs_path>/sys/bus/platform/devices/1c00000.pinctrl</sysfs_path>
                </device>
            </devices>
        "#;
        let result = parse_assignable_devices(xml.as_bytes());
        assert!(result.is_err());
    }

    #[test]
    fn parse_device_with_duplicate_sysfs_path() {
        let xml = r#"
            <devices>
                <device>
                    <dtbo_label>pinctrl</dtbo_label>
                    <sysfs_path>/sys/bus/platform/devices/1c00000.pinctrl</sysfs_path>
                    <sysfs_path>/sys/bus/platform/devices/1c00000.pinctrl</sysfs_path>
                </device>
            </devices>
        "#;
        let result = parse_assignable_devices(xml.as_bytes());
        assert!(result.is_err());
    }

    #[test]
    fn parse_devices_with_same_sysfs_path() {
        let xml = r#"
            <devices>
                <device>
                    <dtbo_label>pinctrl</dtbo_label>
                    <sysfs_path>/sys/bus/platform/devices/1c00000.pinctrl</sysfs_path>
                </device>
                <device>
                    <dtbo_label>pinctrl_dup</dtbo_label>
                    <sysfs_path>/sys/bus/platform/devices/1c00000.pinctrl</sysfs_path>
                </device>
            </devices>
        "#;
        let devices = parse_assignable_devices(xml.as_bytes()).unwrap();
        assert_eq!(
            devices,
            &[AssignableDeviceXml {
                dtbo_label: "pinctrl".to_string(),
                sysfs_path: Some("/sys/bus/platform/devices/1c00000.pinctrl".to_string()),
            }]
        );
    }

    #[test]
    fn parse_devices_with_same_dtbo_label() {
        let xml = r#"
            <devices>
                <device>
                    <dtbo_label>devices</dtbo_label>
                    <sysfs_path>/sys/bus/platform/devices/1c00000.pinctrl</sysfs_path>
                </device>
                <device>
                    <dtbo_label>devices</dtbo_label>
                    <sysfs_path>/sys/bus/platform/devices/1c20000.ethernet</sysfs_path>
                </device>
            </devices>
        "#;
        let devices = parse_assignable_devices(xml.as_bytes()).unwrap();
        assert_eq!(
            devices,
            &[
                AssignableDeviceXml {
                    dtbo_label: "devices".to_string(),
                    sysfs_path: Some("/sys/bus/platform/devices/1c00000.pinctrl".to_string()),
                },
                AssignableDeviceXml {
                    dtbo_label: "devices".to_string(),
                    sysfs_path: Some("/sys/bus/platform/devices/1c20000.ethernet".to_string()),
                }
            ]
        );
    }
}
