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

//! USB passthrough utilities and sysfs scanning support for VirtualizationService.

use anyhow::Result;
use std::fs::{read_dir, read_to_string};
use std::path::{Path, PathBuf};

/// Parse a hex string like "18d1:4ee8" into (vid, pid).
pub fn parse_vid_pid(spec: &str) -> Result<(u16, u16), String> {
    let parts: Vec<&str> = spec.splitn(2, ':').collect();
    if parts.len() != 2 {
        return Err("Expected vendor:product hex string (e.g. 18d1:4ee8)".to_string());
    }
    let vid = u16::from_str_radix(parts[0].trim(), 16).map_err(|_| "Invalid vendor ID")?;
    let pid = u16::from_str_radix(parts[1].trim(), 16).map_err(|_| "Invalid product ID")?;
    Ok((vid, pid))
}

/// Common helper to scan /sys/bus/usb/devices and return the matched device node path.
pub fn scan_sysfs_usb_devices<F>(mut matcher: F) -> Result<Option<(u16, u16, PathBuf)>>
where
    F: FnMut(&Path, u16, u16) -> bool,
{
    let sysfs = Path::new("/sys/bus/usb/devices");
    let entries = match read_dir(sysfs) {
        Ok(e) => e,
        Err(_) => return Ok(None),
    };

    for entry in entries.flatten() {
        let ep = entry.path();
        let fname = entry.file_name();
        let ns = fname.to_string_lossy();
        if ns.contains(':') || ns.starts_with("usb") {
            continue;
        }

        let Ok(rv) = read_to_string(ep.join("idVendor")) else { continue };
        let Ok(rp) = read_to_string(ep.join("idProduct")) else { continue };
        let Ok(vid) = u16::from_str_radix(rv.trim(), 16) else { continue };
        let Ok(pid) = u16::from_str_radix(rp.trim(), 16) else { continue };

        if matcher(&ep, vid, pid) {
            let Ok(bus_s) = read_to_string(ep.join("busnum")) else { continue };
            let Ok(dev_s) = read_to_string(ep.join("devnum")) else { continue };
            let Ok(bus) = bus_s.trim().parse::<u32>() else { continue };
            let Ok(dev) = dev_s.trim().parse::<u32>() else { continue };
            let dev_path = PathBuf::from(format!("/dev/bus/usb/{bus:03}/{dev:03}"));
            return Ok(Some((vid, pid, dev_path)));
        }
    }
    Ok(None)
}

/// Find USB device path by exact VID:PID.
pub fn find_usb_dev_path(vid: u16, pid: u16) -> Result<Option<PathBuf>> {
    let res = scan_sysfs_usb_devices(|_, v, p| v == vid && p == pid)?;
    Ok(res.map(|(_, _, path)| path))
}
