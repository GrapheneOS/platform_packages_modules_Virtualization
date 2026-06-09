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

//! USB passthrough utilities, sysfs scanning, and single-threaded Netlink hot-plug loop.

use crate::aidl::{Cid, GlobalState};
use anyhow::{Result, anyhow};
use binder::ParcelFileDescriptor;
use log::{error, info, warn};
use std::collections::{HashMap, HashSet};
use std::fs::{OpenOptions, read_dir, read_to_string};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub struct UsbState {
    /// Per-VM USB hot-plug want lists. CID -> list of (vid, pid) pairs that the VM wants
    /// auto-attached when matching devices appear via uevent. virtmgr only calls
    /// registerUsbWatcher after the guest XHCI driver is ready, so we never attach early.
    pub usb_watchers: HashMap<Cid, Vec<(u16, u16)>>,

    /// Debounce buffer for uevent-driven attaches. A single physical plug typically produces
    /// 2-3 ADD uevents in ~500ms as the host kernel re-enumerates (and adb-usb-bridge probes
    /// the device). Attaching on every ADD wastes crosvm hub ports and races the kernel's
    /// own disconnects. The uevent listener writes the latest (path, fire_at) here; the
    /// attach scheduler thread fires exactly once per (cid, vid, pid) after fire_at passes
    /// with no further ADDs to push it forward.
    pub pending_attaches: HashMap<(Cid, u16, u16), (PathBuf, Instant)>,

    /// Tracks which devices are currently successfully attached to the VM.
    /// Used to prevent redundant detach-and-reattach cycles on guest agent re-registration.
    pub attached_devices: HashMap<Cid, HashSet<(u16, u16)>>,
}

impl UsbState {
    pub fn new() -> Self {
        Self {
            usb_watchers: HashMap::new(),
            pending_attaches: HashMap::new(),
            attached_devices: HashMap::new(),
        }
    }
}

static USB_LOOP_STARTED: OnceLock<()> = OnceLock::new();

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
fn scan_sysfs_usb_devices<F>(mut matcher: F) -> Result<Option<(u16, u16, PathBuf)>>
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
fn try_attach_usb_dev_to_vm(
    state: &Arc<Mutex<GlobalState>>,
    usb_state: &Arc<Mutex<UsbState>>,
    cid: Cid,
    vid: u16,
    pid: u16,
    dev_path: &Path,
) -> Result<()> {
    // Check if device is already attached
    {
        let usb_state_guard = usb_state.lock().unwrap();
        if let Some(attached) = usb_state_guard.attached_devices.get(&cid) {
            if attached.contains(&(vid, pid)) {
                info!("Device {vid:04x}:{pid:04x} is already attached to cid={cid}, skipping.");
                return Ok(());
            }
        }
    }

    let vm = state
        .lock()
        .unwrap()
        .virtual_machines
        .get(&cid)
        .map(|(vm, _)| vm.clone())
        .ok_or_else(|| anyhow!("No IVirtualMachine registered for cid={cid}"))?;

    let _ = vm.detachUsbDevicesByVidPid(vid as i32, pid as i32);

    let file = OpenOptions::new().read(true).write(true).open(dev_path)?;
    let pfd = ParcelFileDescriptor::new(file);
    vm.attachUsbDevice(&pfd)?;
    info!("Attached USB {} to cid={cid}", dev_path.display());

    // Record attached status
    {
        let mut usb_state_guard = usb_state.lock().unwrap();
        usb_state_guard.attached_devices.entry(cid).or_default().insert((vid, pid));
    }

    Ok(())
}

pub fn spawn_usb_initial_sweep(
    state: Arc<Mutex<GlobalState>>,
    usb_state: Arc<Mutex<UsbState>>,
    cid: Cid,
    specs: Vec<(u16, u16)>,
) {
    let _ = std::thread::Builder::new().name(format!("usb_sweep_{cid}")).spawn(move || {
        for (vid, pid) in &specs {
            match find_usb_dev_path(*vid, *pid) {
                Ok(Some(dev_path)) => {
                    if let Err(e) = try_attach_usb_dev_to_vm(&state, &usb_state, cid, *vid, *pid, &dev_path) {
                        warn!("Initial USB attach for cid={cid} {vid:04x}:{pid:04x} at {} failed: {e:#}", dev_path.display());
                    }
                }
                Ok(None) => info!("No currently-plugged {vid:04x}:{pid:04x} for cid={cid}"),
                Err(e) => warn!("sysfs scan for {vid:04x}:{pid:04x} failed: {e}"),
            }
        }
    });
}

/// Ensure the single-threaded Netlink hot-plug loop is started exactly once.
pub fn ensure_usb_hotplug_loop(state: Arc<Mutex<GlobalState>>, usb_state: Arc<Mutex<UsbState>>) {
    USB_LOOP_STARTED.get_or_init(move || {
        info!("usb_hotplug_loop: starting single-threaded flat background event loop");
        let _ = std::thread::Builder::new().name("usb_hotplug".to_string()).spawn(move || {
            run_usb_hotplug_loop(state, usb_state);
        });
    });
}

fn run_usb_hotplug_loop(state: Arc<Mutex<GlobalState>>, usb_state: Arc<Mutex<UsbState>>) {
    let mut backoff = Duration::from_millis(500);
    let max_backoff = Duration::from_secs(60);

    loop {
        let socket = match setup_netlink_socket() {
            Ok(s) => {
                backoff = Duration::from_millis(500);
                s
            }
            Err(e) => {
                error!(
                    "usb_hotplug_loop: netlink socket setup failed: {e}. Retrying in {backoff:?}..."
                );
                std::thread::sleep(backoff);
                backoff = std::cmp::min(backoff * 2, max_backoff);
                continue;
            }
        };
        info!("usb_hotplug_loop: started single-threaded listener and debouncer");

        let mut buf = vec![0u8; 16 * 1024];
        loop {
            // Step 1: Try receiving one netlink packet (waits up to 100ms)
            match socket.recv(&mut &mut buf[..], 0) {
                Ok(n) => {
                    handle_netlink_packet(&usb_state, &buf[..n]);
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    // Timeout is expected when there are no uevents.
                }
                Err(e) => {
                    warn!("usb_hotplug_loop: socket recv error: {e}. Reconnecting...");
                    break;
                }
            }

            // Step 2: Service due attaches from debounce buffer
            flush_due_attaches(&state, &usb_state);
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn setup_netlink_socket() -> Result<netlink_sys::Socket> {
    use netlink_sys::{Socket, SocketAddr, protocols::NETLINK_KOBJECT_UEVENT};
    let mut socket = Socket::new(NETLINK_KOBJECT_UEVENT)?;
    let timeout = libc::timeval { tv_sec: 0, tv_usec: 100_000 };
    // SAFETY: setsockopt is called with a valid raw socket fd, SO_RCVTIMEO level/name,
    // and a pointer to a fully initialized timeval struct with exact size.
    unsafe {
        libc::setsockopt(
            socket.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_RCVTIMEO,
            &timeout as *const _ as *const libc::c_void,
            std::mem::size_of::<libc::timeval>() as libc::socklen_t,
        );
    }
    socket.bind(&SocketAddr::new(0, 1))?;
    Ok(socket)
}

fn handle_netlink_packet(usb_state: &Arc<Mutex<UsbState>>, pkt: &[u8]) {
    use kobject_uevent::{ActionType, UEvent};
    let Ok(uevent) = UEvent::from_netlink_packet(pkt) else { return };
    if uevent.action != ActionType::Add || uevent.subsystem != "usb" {
        return;
    }
    if uevent.env.get("DEVTYPE").map(String::as_str) != Some("usb_device") {
        return;
    }

    let sysdir =
        PathBuf::from("/sys").join(uevent.devpath.strip_prefix("/").unwrap_or(&uevent.devpath));

    let Ok(rv) = read_to_string(sysdir.join("idVendor")) else { return };
    let Ok(rp) = read_to_string(sysdir.join("idProduct")) else { return };
    let Ok(vid) = u16::from_str_radix(rv.trim(), 16) else { return };
    let Ok(pid) = u16::from_str_radix(rp.trim(), 16) else { return };

    let cids: Vec<Cid> = {
        let usb_state_guard = usb_state.lock().unwrap();
        usb_state_guard
            .usb_watchers
            .iter()
            .filter_map(|(cid, specs)| if specs.contains(&(vid, pid)) { Some(*cid) } else { None })
            .collect()
    };

    if cids.is_empty() {
        return;
    }

    let dev_path = match find_usb_dev_path(vid, pid) {
        Ok(Some(p)) => p,
        Ok(None) => {
            info!("handle_netlink_packet: {vid:04x}:{pid:04x} not found in sysfs scan");
            return;
        }
        Err(e) => {
            warn!("handle_netlink_packet: find_usb_dev_path({vid:04x}:{pid:04x}) failed: {e}");
            return;
        }
    };

    let fire_at = Instant::now() + Duration::from_millis(500);
    let mut usb_state_guard = usb_state.lock().unwrap();
    for cid in cids {
        usb_state_guard.pending_attaches.insert((cid, vid, pid), (dev_path.clone(), fire_at));
    }
}

fn flush_due_attaches(state: &Arc<Mutex<GlobalState>>, usb_state: &Arc<Mutex<UsbState>>) {
    let now = Instant::now();
    let due = {
        let mut usb_state_guard = usb_state.lock().unwrap();
        let keys: Vec<(Cid, u16, u16)> = usb_state_guard
            .pending_attaches
            .iter()
            .filter_map(|(k, (_, fire_at))| if *fire_at <= now { Some(*k) } else { None })
            .collect();
        keys.into_iter()
            .filter_map(|k| usb_state_guard.pending_attaches.remove(&k).map(|(p, _)| (k, p)))
            .collect::<Vec<((Cid, u16, u16), PathBuf)>>()
    };

    for ((cid, vid, pid), dev_path) in due {
        if let Err(e) = try_attach_usb_dev_to_vm(state, usb_state, cid, vid, pid, &dev_path) {
            warn!("Debounced attach for cid={cid} {vid:04x}:{pid:04x} failed: {e:#}");
        }
    }
}
