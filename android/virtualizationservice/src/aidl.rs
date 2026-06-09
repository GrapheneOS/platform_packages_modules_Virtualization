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

use crate::atom::write_atom;
use crate::device_assignment::get_assignable_devices;
use crate::maintenance;
use crate::remote_provisioning;
use crate::rkpvm::{generate_ecdsa_p256_key_pair, request_attestation};
use crate::{get_calling_pid, get_calling_uid, REMOTELY_PROVISIONED_COMPONENT_SERVICE_NAME};
use android_os_permissions_aidl::aidl::android::os::IPermissionController;
use android_system_virtualizationcommon::aidl::android::system::virtualizationcommon;
use android_system_virtualizationmaintenance::aidl::android::system::virtualizationmaintenance;
use android_system_virtualizationservice::aidl::android::system::virtualizationservice;
use android_system_virtualizationservice_internal as android_vs_internal;
use android_system_virtualmachineservice::aidl::android::system::virtualmachineservice;
use android_system_vmtethering::aidl::android::system::vmtethering;
use android_vs_internal::aidl::android::system::virtualizationservice_internal;
use android_system_virtualizationservice_internal::aidl::android::system::virtualizationservice_internal::IAssignableDeviceGuard::{IAssignableDeviceGuard, BnAssignableDeviceGuard};
use android_system_virtualizationservice::aidl::android::system::virtualizationservice::AssignableDeviceSelector::AssignableDeviceSelector;
use android_system_virtualizationservice_internal::aidl::android::system::virtualizationservice_internal::IVfioBindingGuard::IVfioBindingGuard;
use crate::usb::UsbState;
use anyhow::{anyhow, ensure, Context, Result};
use avflog::LogResult;
use binder::binder_impl::IBinderInternal;
use binder::{
    self, wait_for_interface, DeathRecipient, ExceptionCode, IBinder, Interface,
    IntoBinderResult, ParcelFileDescriptor, Status, StatusCode, Strong,
};
use der::Reader;
use libc::{VMADDR_CID_HOST, VMADDR_CID_HYPERVISOR, VMADDR_CID_LOCAL};
use log::{error, info, warn};
use nix::fcntl::OFlag;
use nix::sys::signal::{sigaction, SaFlags, SigAction, SigHandler, SigSet, Signal};
use nix::unistd::{chown, pipe2, Uid};
use rand::Fill;
use rkpd_client::get_rkpd_attestation_key;
use rustutils::android::{
    system_properties,
    users::{multiuser_get_app_id, multiuser_get_uid, multiuser_get_user_id, AID_ROOT, AID_SYSTEM},
};
use service_vm_comm::Response;
use android_system_virtualizationcommon::aidl::android::system::virtualizationcommon::IGuestAgent::IGuestAgent;
use android_system_virtualizationcommon::aidl::android::system::virtualizationcommon::IMicrodroidGuestAgent::{IMicrodroidGuestAgent, BpMicrodroidGuestAgent};
use rpcbinder::RpcSession;
use std::collections::{HashMap, HashSet};
use std::ffi::CStr;
use std::fs::{create_dir, remove_dir_all, set_permissions, File, Permissions};
use std::io::{Read, Write};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::raw::uid_t;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::thread::JoinHandle;
use tombstoned_client::{DebuggerdDumpType, TombstonedConnection};
use virtualizationcommon::{Atom::Atom, Certificate::Certificate};
use virtualizationmaintenance::{
    IVirtualizationMaintenance::IVirtualizationMaintenance,
    IVirtualizationReconciliationCallback::IVirtualizationReconciliationCallback,
};
pub use virtualizationservice::AssignableDevice::AssignableDevice;
use virtualizationservice::{
    IVirtualMachine::IVirtualMachine,
    VirtualMachineDebugInfo::VirtualMachineDebugInfo,
};
use virtualizationservice_internal::{
    IVfioHandler::{BpVfioHandler, IVfioHandler},
    IVirtualizationServiceInternal::IVirtualizationServiceInternal,
    IVirtualizationServiceInternal::VmContext::VmContext,
    IVmnic::{BpVmnic, IVmnic},
};
use virtualmachineservice::IVirtualMachineService::VM_TOMBSTONES_SERVICE_PORT;
use vmtethering::IVmTethering::{BpVmTethering, IVmTethering};
use vsock::{VsockListener, VsockStream};

/// The unique ID of a VM used (together with a port number) for vsock communication.
pub type Cid = u32;

/// Wrapper struct to cleanly format instance IDs for logging
struct InstanceId<'a>(&'a [u8; 64]);

impl std::fmt::Debug for InstanceId<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Display::fmt(self, f)
    }
}

impl std::fmt::Display for InstanceId<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // See b/331349693: Do not log the full instance id as it is a private to the app that
        // owns the VM.
        write!(f, "{}", hex::encode(&self.0[..8]))
    }
}

/// Directory in which to write disk image files used while running VMs.
pub const TEMPORARY_DIRECTORY: &str = "/data/misc/virtualizationservice";

/// The first CID to assign to a guest VM managed by the VirtualizationService. CIDs lower than this
/// are reserved for the host or other usage.
const GUEST_CID_MIN: Cid = 2048;
const GUEST_CID_MAX: Cid = 65535;

const SYSPROP_LAST_CID: &str = "virtualizationservice.state.last_cid";

const CHUNK_RECV_MAX_LEN: usize = 1024;

/// The fake certificate is used for testing only when a client VM requests attestation in test
/// mode, it is a single certificate extracted on an unregistered device for testing.
/// Here is the snapshot of the certificate:
///
/// ```
/// Certificate:
/// Data:
/// Version: 3 (0x2)
/// Serial Number:
///     59:ae:50:98:95:e1:34:25:f1:21:93:c0:4c:e5:24:66
/// Signature Algorithm: ecdsa-with-SHA256
/// Issuer: CN = Droid Unregistered Device CA, O = Google Test LLC
/// Validity
///     Not Before: Feb  5 14:39:39 2024 GMT
///     Not After : Feb 14 14:39:39 2024 GMT
/// Subject: CN = 59ae509895e13425f12193c04ce52466, O = TEE
/// Subject Public Key Info:
///     Public Key Algorithm: id-ecPublicKey
///         Public-Key: (256 bit)
///         pub:
///             04:30:32:cd:95:12:b0:71:8b:b7:14:44:26:58:d5:
///             82:8c:25:55:2c:6d:ef:98:e3:4f:88:d0:74:82:09:
///             3e:8d:6c:f0:f2:18:d5:83:0e:0d:f2:ce:c5:15:38:
///             e5:6a:e6:4d:4d:95:15:b7:24:e7:cb:4b:63:42:21:
///             bc:36:c6:0a:d8
///         ASN1 OID: prime256v1
///         NIST CURVE: P-256
/// X509v3 extensions:
///  ...
/// ```
const FAKE_CERTIFICATE_FOR_TESTING: &[u8] = &[
    0x30, 0x82, 0x01, 0xee, 0x30, 0x82, 0x01, 0x94, 0xa0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x10, 0x59,
    0xae, 0x50, 0x98, 0x95, 0xe1, 0x34, 0x25, 0xf1, 0x21, 0x93, 0xc0, 0x4c, 0xe5, 0x24, 0x66, 0x30,
    0x0a, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02, 0x30, 0x41, 0x31, 0x25, 0x30,
    0x23, 0x06, 0x03, 0x55, 0x04, 0x03, 0x13, 0x1c, 0x44, 0x72, 0x6f, 0x69, 0x64, 0x20, 0x55, 0x6e,
    0x72, 0x65, 0x67, 0x69, 0x73, 0x74, 0x65, 0x72, 0x65, 0x64, 0x20, 0x44, 0x65, 0x76, 0x69, 0x63,
    0x65, 0x20, 0x43, 0x41, 0x31, 0x18, 0x30, 0x16, 0x06, 0x03, 0x55, 0x04, 0x0a, 0x13, 0x0f, 0x47,
    0x6f, 0x6f, 0x67, 0x6c, 0x65, 0x20, 0x54, 0x65, 0x73, 0x74, 0x20, 0x4c, 0x4c, 0x43, 0x30, 0x1e,
    0x17, 0x0d, 0x32, 0x34, 0x30, 0x32, 0x30, 0x35, 0x31, 0x34, 0x33, 0x39, 0x33, 0x39, 0x5a, 0x17,
    0x0d, 0x32, 0x34, 0x30, 0x32, 0x31, 0x34, 0x31, 0x34, 0x33, 0x39, 0x33, 0x39, 0x5a, 0x30, 0x39,
    0x31, 0x29, 0x30, 0x27, 0x06, 0x03, 0x55, 0x04, 0x03, 0x13, 0x20, 0x35, 0x39, 0x61, 0x65, 0x35,
    0x30, 0x39, 0x38, 0x39, 0x35, 0x65, 0x31, 0x33, 0x34, 0x32, 0x35, 0x66, 0x31, 0x32, 0x31, 0x39,
    0x33, 0x63, 0x30, 0x34, 0x63, 0x65, 0x35, 0x32, 0x34, 0x36, 0x36, 0x31, 0x0c, 0x30, 0x0a, 0x06,
    0x03, 0x55, 0x04, 0x0a, 0x13, 0x03, 0x54, 0x45, 0x45, 0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a,
    0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07,
    0x03, 0x42, 0x00, 0x04, 0x30, 0x32, 0xcd, 0x95, 0x12, 0xb0, 0x71, 0x8b, 0xb7, 0x14, 0x44, 0x26,
    0x58, 0xd5, 0x82, 0x8c, 0x25, 0x55, 0x2c, 0x6d, 0xef, 0x98, 0xe3, 0x4f, 0x88, 0xd0, 0x74, 0x82,
    0x09, 0x3e, 0x8d, 0x6c, 0xf0, 0xf2, 0x18, 0xd5, 0x83, 0x0e, 0x0d, 0xf2, 0xce, 0xc5, 0x15, 0x38,
    0xe5, 0x6a, 0xe6, 0x4d, 0x4d, 0x95, 0x15, 0xb7, 0x24, 0xe7, 0xcb, 0x4b, 0x63, 0x42, 0x21, 0xbc,
    0x36, 0xc6, 0x0a, 0xd8, 0xa3, 0x76, 0x30, 0x74, 0x30, 0x1d, 0x06, 0x03, 0x55, 0x1d, 0x0e, 0x04,
    0x16, 0x04, 0x14, 0x39, 0x81, 0x41, 0x0a, 0xb9, 0xf3, 0xf4, 0x5b, 0x75, 0x97, 0x4a, 0x46, 0xd6,
    0x30, 0x9e, 0x1d, 0x7a, 0x3b, 0xec, 0xa8, 0x30, 0x1f, 0x06, 0x03, 0x55, 0x1d, 0x23, 0x04, 0x18,
    0x30, 0x16, 0x80, 0x14, 0x82, 0xbd, 0x00, 0xde, 0xcb, 0xc5, 0xe7, 0x72, 0x87, 0x3d, 0x1c, 0x0a,
    0x1e, 0x78, 0x4f, 0xf5, 0xd3, 0xc1, 0x3e, 0xb8, 0x30, 0x0f, 0x06, 0x03, 0x55, 0x1d, 0x13, 0x01,
    0x01, 0xff, 0x04, 0x05, 0x30, 0x03, 0x01, 0x01, 0xff, 0x30, 0x0e, 0x06, 0x03, 0x55, 0x1d, 0x0f,
    0x01, 0x01, 0xff, 0x04, 0x04, 0x03, 0x02, 0x02, 0x04, 0x30, 0x11, 0x06, 0x0a, 0x2b, 0x06, 0x01,
    0x04, 0x01, 0xd6, 0x79, 0x02, 0x01, 0x1e, 0x04, 0x03, 0xa1, 0x01, 0x08, 0x30, 0x0a, 0x06, 0x08,
    0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02, 0x03, 0x48, 0x00, 0x30, 0x45, 0x02, 0x21, 0x00,
    0xae, 0xd8, 0x40, 0x9e, 0x37, 0x3e, 0x5c, 0x9c, 0xe2, 0x93, 0x3d, 0x8c, 0xf7, 0x05, 0x10, 0xe7,
    0xd1, 0x2b, 0x87, 0x8a, 0xee, 0xd6, 0x1e, 0x6c, 0x3b, 0xd2, 0x91, 0x3e, 0xa5, 0xdf, 0x91, 0x20,
    0x02, 0x20, 0x7f, 0x0f, 0x29, 0x54, 0x60, 0x80, 0x07, 0x50, 0x5f, 0x56, 0x6b, 0x9f, 0xe0, 0x94,
    0xb4, 0x3f, 0x3b, 0x0f, 0x61, 0xa0, 0x33, 0x40, 0xe6, 0x1a, 0x42, 0xda, 0x4b, 0xa4, 0xfd, 0x92,
    0xb9, 0x0f,
];

static FAKE_PROVISIONED_KEY_BLOB_FOR_TESTING: Mutex<Option<Vec<u8>>> = Mutex::new(None);
fn get_vfio_service() -> binder::Result<Strong<dyn IVfioHandler>> {
    Ok(wait_for_interface(<BpVfioHandler as IVfioHandler>::get_descriptor())?)
}

fn get_network_service() -> binder::Result<Strong<dyn IVmnic>> {
    Ok(wait_for_interface(<BpVmnic as IVmnic>::get_descriptor())?)
}

fn get_tethering_service() -> binder::Result<Strong<dyn IVmTethering>> {
    Ok(wait_for_interface(<BpVmTethering as IVmTethering>::get_descriptor())?)
}

fn is_valid_guest_cid(cid: Cid) -> bool {
    (GUEST_CID_MIN..=GUEST_CID_MAX).contains(&cid)
}

/// Singleton service for allocating globally-unique VM resources, such as the CID, and running
/// singleton servers, like tombstone receiver.
#[derive(Clone)]
pub struct VirtualizationServiceInternal {
    state: Arc<Mutex<GlobalState>>,
    display_service_set: Arc<Condvar>,
    shutdown_monitor: Arc<Mutex<ShutdownMonitor>>,
    usb_state: Arc<Mutex<UsbState>>,
}

impl VirtualizationServiceInternal {
    pub fn init() -> VirtualizationServiceInternal {
        let service = VirtualizationServiceInternal {
            state: Arc::new(Mutex::new(GlobalState::new())),
            display_service_set: Arc::new(Condvar::new()),
            shutdown_monitor: Arc::new(Mutex::new(ShutdownMonitor::new())),
            usb_state: Arc::new(Mutex::new(UsbState::new())),
        };

        let service_clone = service.clone();
        let on_shutdown = move || {
            // Request all the VMs to stop in parallel.
            let mut threads = Vec::new();
            service_clone.state.lock().unwrap().virtual_machines.iter().for_each(|(key, value)| {
                let cid = *key;
                let vm = value.0.clone();
                threads.push(
                    std::thread::Builder::new()
                        .name(format!("shutdown_monitor_{cid}"))
                        .spawn(move || {
                            let _ = vm.stop().inspect_err(|e| {
                                error!("Failed to stop virtual machine ({cid}): {e:?}");
                            });
                        })
                        .expect("Failed to create shutdown_monitor thread"),
                );
            });
            for thread in threads {
                thread.join().unwrap();
            }
            info!("All VMs stopped.");
        };
        // SAFETY: ShutdownMonitor::start is called only once as
        // VirtualizationServiceInternal::init is called only once. This place is the only where
        // ShutdownMonitor is created.
        unsafe { service.shutdown_monitor.lock().unwrap().start(on_shutdown) };

        std::thread::Builder::new()
            .name("tombstone_handler".to_string())
            .spawn(|| {
                if let Err(e) = handle_stream_connection_tombstoned() {
                    warn!("Error receiving tombstone from guest or writing them. Error: {e:?}");
                }
            })
            .expect("Failed to create tombstone_handler thread");

        service
    }

    // Attempt to update the sk_state maintenance database. Errors are ignored - calling app
    // can not really do much to fix the errors & letting AVF VMs run irrespective of such internal
    // error is acceptable.
    fn try_updating_sk_state(&self, id: &[u8; 64]) {
        let state = &mut *self.state.lock().unwrap();
        if let Some(sk_state) = &mut state.sk_state {
            let uid = get_calling_uid();
            let user_id = multiuser_get_user_id(uid);
            let app_id = multiuser_get_app_id(uid);
            info!(
                "Recording possible new owner of Secretkeeper entry={}:
                 (user_id={user_id}, app_id={app_id},)",
                InstanceId(id)
            );
            if let Err(e) = sk_state.add_id(id, user_id, app_id) {
                error!("Failed to update the Secretkeeper entry owner: {e:?}");
            }
        } else {
            info!("ignoring update of Secretkeeper entry as no ISecretkeeper");
        }
    }

    fn debug_list_vms_cached(&self) -> Vec<(Strong<dyn IVirtualMachine>, VirtualMachineDebugInfo)> {
        // Make a local copy of the list of VMs to avoid holding a lock while they are queried.
        let vms = self
            .state
            .lock()
            .unwrap()
            .virtual_machines
            .iter()
            .map(|(cid, (vm, _))| (*cid, vm.clone()))
            .collect::<Vec<_>>();
        vms.iter()
            .filter_map(|(cid, vm)| {
                vm.getDebugInfo()
                    .inspect_err(|e| {
                        error!("Failed to get debug info for VM with CID {cid}: {e:?}")
                    })
                    .ok()
                    .map(|debug_info| (vm.clone(), debug_info))
            })
            .collect()
    }
}

impl Interface for VirtualizationServiceInternal {
    fn dump(&self, writer: &mut dyn Write, args: &[&CStr]) -> Result<(), StatusCode> {
        check_permission("android.permission.DUMP").or(Err(StatusCode::PERMISSION_DENIED))?;

        let mut dump_internal = || -> Result<()> {
            let vm_count = self.state.lock().unwrap().virtual_machines.len();
            writeln!(writer, "Running {} VMs:", vm_count)?;
            writer.flush()?;

            let vms = self.debug_list_vms_cached();
            let args = args.iter().map(|x| x.to_string_lossy().to_string()).collect::<Vec<_>>();

            const MAX_VMS_TO_DUMP: usize = 100;
            for vm in vms.iter().take(MAX_VMS_TO_DUMP) {
                writeln!(writer, "VM CID: {}", vm.1.cid)?;
                writeln!(writer, "\tname: {}", &vm.1.name)?;
                writeln!(writer, "\ttemporary_directory: {}", &vm.1.temporaryDirectory)?;
                writeln!(writer, "\trequester_uid: {}", vm.1.requesterUid)?;
                writeln!(writer, "\trequester_debug_pid: {}", vm.1.requesterPid)?;

                writeln!(writer, "\tVM dump begin")?;

                // For whatever reason, calling vm.dump() directly doesn't work.
                // Workaround it by calling vm.as_binder().dump() instead.
                // TODO(b/429048207): Use vm.dump().
                let (read_fd, write_fd) =
                    pipe2(OFlag::O_CLOEXEC).map_err(|e| anyhow!("pipe2 failed: {e:?}"))?;
                let args = args.clone();
                let mut vm_binder = vm.0.as_binder();
                // Spawn a thread for vm_binder.dump() call, so std::io::copy(...) can be done
                // simultaneously. If read_fd isn't consumed by std::io::copy, writing to write_fd
                // may be blocked.
                let handle = std::thread::Builder::new()
                    .name(format!("dumper_{}", vm.1.cid))
                    .spawn(move || {
                        let args = args.iter().map(|x| x.as_str()).collect::<Vec<_>>();
                        vm_binder.dump(&ParcelFileDescriptor::new(write_fd), &args)
                    })
                    .map_err(|e| anyhow!("Failed to create dumper thread: {e:?}"))?;
                if let Err(e) = std::io::copy(&mut File::from(read_fd), writer) {
                    writeln!(writer, "\tskipping dump: io copy failed: {e:?}")?;
                }
                if let Err(e) = handle.join() {
                    writeln!(writer, "\tskipping dump: dump request failed: {e:?}")?;
                }
                writeln!(writer, "\n\tVM dump end")?;
                writer.flush()?;
            }
            if vms.len() > MAX_VMS_TO_DUMP {
                writeln!(writer, "... (truncated {} VMs)", vms.len() - MAX_VMS_TO_DUMP)?;
            }
            writeln!(writer, "\nDumping sk_state:")?;

            if let Some(sk_state) = &mut self.state.lock().unwrap().sk_state {
                match sk_state.get_all_vms() {
                    Ok(vms) => {
                        writeln!(writer, "\tvm.db state: initialized, {} entries", vms.len())?;
                        for (vm_id, user_id, app_id) in vms {
                            writeln!(
                                writer,
                                "\t\tvm_id: {}, user_id: {}, app_id: {}",
                                InstanceId(&vm_id),
                                user_id,
                                app_id
                            )?;
                        }
                    }
                    Err(e) => {
                        writeln!(writer, "\tskipping dump: sk_state.get_all_vms failed: {e:?}")?;
                    }
                }
            } else {
                writeln!(writer, "\tsk_state is not maintained, Secretkeeper is not available")?;
            }

            Ok(())
        };

        dump_internal().map_err(|e| {
            error!("Dump failed: {e:?}");
            StatusCode::UNKNOWN_ERROR
        })
    }
}
impl IVirtualizationServiceInternal for VirtualizationServiceInternal {
    fn setDisplayService(
        &self,
        cid: i32,
        ibinder: &binder::SpIBinder,
    ) -> std::result::Result<(), binder::Status> {
        check_manage_access()?;
        check_use_custom_virtual_machine()?;

        let cid = cid as Cid;
        let service = self.clone();
        let mut dr = DeathRecipient::new(move || {
            warn!("Display service for CID {cid} died. Clearing it.");
            let mut state = service.state.lock().unwrap();
            state.display_services.remove(&cid);
            service.display_service_set.notify_all();
        });

        let mut binder = ibinder.clone();
        binder.link_to_death(&mut dr)?;

        let mut state = self.state.lock().unwrap();
        if let Some((mut old_binder, mut old_dr)) =
            state.display_services.insert(cid, (ibinder.clone(), dr))
        {
            if old_binder.is_binder_alive() {
                let _ = old_binder.unlink_to_death(&mut old_dr);
            }
        }
        self.display_service_set.notify_all();
        Ok(())
    }

    fn waitDisplayService(
        &self,
        cid: i32,
    ) -> std::result::Result<binder::SpIBinder, binder::Status> {
        check_manage_access()?;
        check_use_custom_virtual_machine()?;
        let cid = cid as Cid;
        let state = self
            .display_service_set
            .wait_while(self.state.lock().unwrap(), |state| {
                !state.display_services.contains_key(&cid)
            })
            .unwrap();
        Ok(state
            .display_services
            .get(&cid)
            .map(|(binder, _dr)| binder.clone())
            .expect("Display service cannot be None in this context"))
    }
    fn removeMemlockRlimit(&self) -> binder::Result<()> {
        let pid = get_calling_pid();
        let lim = libc::rlimit { rlim_cur: libc::RLIM_INFINITY, rlim_max: libc::RLIM_INFINITY };

        // SAFETY: borrowing the new limit struct only
        let ret = unsafe { libc::prlimit(pid, libc::RLIMIT_MEMLOCK, &lim, std::ptr::null_mut()) };

        match ret {
            0 => Ok(()),
            -1 => Err(std::io::Error::last_os_error().into()),
            n => Err(anyhow!("Unexpected return value from prlimit(): {n}")),
        }
        .or_binder_exception(ExceptionCode::ILLEGAL_STATE)
    }

    fn allocateVmContext(&self) -> binder::Result<VmContext> {
        check_manage_access()?;

        self.state
            .lock()
            .unwrap()
            .allocate_vm_context()
            .or_binder_exception(ExceptionCode::ILLEGAL_STATE)
    }

    fn registerVirtualMachine(
        &self,
        cid: i32,
        vm: &Strong<dyn IVirtualMachine>,
    ) -> binder::Result<()> {
        check_manage_access()?;
        let state_weak = Arc::downgrade(&self.state);
        let usb_state_weak = Arc::downgrade(&self.usb_state);
        let condvar = self.display_service_set.clone();
        self.state
            .lock()
            .unwrap()
            .register_virtual_machine(cid as Cid, vm, state_weak, usb_state_weak, condvar)
            .or_binder_exception(ExceptionCode::ILLEGAL_STATE)
    }

    fn unregisterVirtualMachine(&self, cid: i32) -> binder::Result<()> {
        check_manage_access()?;
        let res = self
            .state
            .lock()
            .unwrap()
            .unregister_virtual_machine(cid as Cid, &self.usb_state)
            .or_binder_exception(ExceptionCode::ILLEGAL_STATE);
        self.display_service_set.notify_all();
        res
    }

    fn forwardAtom(
        &self,
        atom: &Atom,
        vm_requester_uid: i32,
        vm_identifier: &str,
    ) -> Result<(), Status> {
        write_atom(atom, vm_requester_uid, vm_identifier);
        Ok(())
    }

    fn debugListVms(&self) -> binder::Result<Vec<VirtualMachineDebugInfo>> {
        check_debug_access()?;
        info!("debugListVMs");

        let mut vms: Vec<VirtualMachineDebugInfo> =
            self.debug_list_vms_cached().into_iter().map(|(_, info)| info).collect();

        let cached_instance_ids: HashSet<[u8; 64]> =
            vms.iter().map(|info| info.instanceId).collect();

        // Almost all VMs are tracked by sk_state, so we etxract that list and remove the
        // cached VMs to avoid duplicates.
        if let Some(sk_state) = &mut self.state.lock().unwrap().sk_state {
            if let Ok(sk_vms) = sk_state.get_all_vms() {
                for (vm_id, user_id, app_id) in sk_vms {
                    if cached_instance_ids.contains(&vm_id) {
                        continue;
                    }
                    let uid = multiuser_get_uid(user_id as u32, app_id as u32);
                    // These are uncached VMs & therefore CID does not exist.
                    vms.push(VirtualMachineDebugInfo {
                        name: InstanceId(&vm_id).to_string(),
                        cid: -1,
                        temporaryDirectory: String::new(),
                        requesterUid: uid as i32,
                        requesterPid: -1,
                        hostConsoleName: None,
                        instanceId: vm_id,
                    });
                }
            }
        }

        Ok(vms)
    }

    fn enableTestAttestation(&self) -> binder::Result<()> {
        check_manage_access()?;
        check_use_custom_virtual_machine()?;
        let res = generate_ecdsa_p256_key_pair()
            .context("Failed to generate ECDSA P-256 key pair for testing")
            .with_log()
            .or_service_specific_exception(-1)?;
        // Wait until the service VM shuts down, so that the Service VM will be restarted when
        // the key generated in the current session will be used for attestation.
        // This ensures that different Service VM sessions have the same KEK for the key blob.
        service_vm_manager::wait_until_service_vm_shuts_down()
            .context("Failed to wait until the service VM shuts down")
            .with_log()
            .or_service_specific_exception(-1)?;
        match res {
            Response::GenerateEcdsaP256KeyPair(key_pair) => {
                FAKE_PROVISIONED_KEY_BLOB_FOR_TESTING
                    .lock()
                    .unwrap()
                    .replace(key_pair.key_blob.to_vec());
                Ok(())
            }
            _ => Err(remote_provisioning::to_service_specific_error(res)),
        }
        .with_log()
    }

    fn requestAttestation(
        &self,
        csr: &[u8],
        requester_uid: i32,
        test_mode: bool,
    ) -> binder::Result<Vec<Certificate>> {
        check_manage_access()?;
        if !is_remote_provisioning_hal_declared()? {
            return Err(Status::new_exception_str(
                ExceptionCode::UNSUPPORTED_OPERATION,
                Some("AVF remotely provisioned component service is not declared"),
            ))
            .with_log();
        }
        remote_provisioning::check_remote_attestation_is_supported()?;
        info!("Received csr. Requestting attestation...");
        let (key_blob, certificate_chain) = if test_mode {
            check_use_custom_virtual_machine()?;
            info!("Using the fake key blob for testing...");
            (
                FAKE_PROVISIONED_KEY_BLOB_FOR_TESTING
                    .lock()
                    .unwrap()
                    .clone()
                    .ok_or_else(|| anyhow!("No key blob for testing"))
                    .with_log()
                    .or_service_specific_exception(-1)?,
                FAKE_CERTIFICATE_FOR_TESTING.to_vec(),
            )
        } else {
            info!("Retrieving the remotely provisioned keys from RKPD...");
            let attestation_key = get_rkpd_attestation_key(
                REMOTELY_PROVISIONED_COMPONENT_SERVICE_NAME,
                requester_uid as u32,
            )
            .context("Failed to retrieve the remotely provisioned keys")
            .with_log()
            .or_service_specific_exception(-1)?;
            (attestation_key.keyBlob, attestation_key.encodedCertChain)
        };
        let mut certificate_chain = split_x509_certificate_chain(&certificate_chain)
            .context("Failed to split the remotely provisioned certificate chain")
            .with_log()
            .or_service_specific_exception(-1)?;
        if certificate_chain.is_empty() {
            return Err(Status::new_service_specific_error_str(
                -1,
                Some("The certificate chain should contain at least 1 certificate"),
            ))
            .with_log();
        }
        let certificate = request_attestation(
            csr.to_vec(),
            key_blob,
            certificate_chain[0].encodedCertificate.clone(),
        )
        .context("Failed to request attestation")
        .with_log()
        .or_service_specific_exception(-1)?;
        certificate_chain.insert(0, Certificate { encodedCertificate: certificate });

        Ok(certificate_chain)
    }

    fn isRemoteAttestationSupported(&self) -> binder::Result<bool> {
        if is_remote_provisioning_hal_declared()? {
            Ok(remote_provisioning::is_remote_attestation_supported())
        } else {
            warn!("AVF IRemotelyProvisionedComponent HAL is not declared");
            Ok(false)
        }
    }

    fn getAssignableDevices(&self) -> binder::Result<Vec<AssignableDevice>> {
        check_use_custom_virtual_machine()?;

        let devices = get_assignable_devices().with_log().or_service_specific_exception(-1)?;
        Ok(devices.into_iter().map(Into::into).collect())
    }

    fn prepareAssignableDevices(
        &self,
        selectors: &[AssignableDeviceSelector],
    ) -> binder::Result<Vec<Strong<dyn IAssignableDeviceGuard>>> {
        check_use_custom_virtual_machine()?;

        let assignable_devices = get_assignable_devices()
            .with_log()
            .or_service_specific_exception(-1)?
            .into_iter()
            .map(AssignableDevice::from)
            .collect::<Vec<_>>();

        let mut selected_devices = Vec::new();
        let mut devices_to_bind = Vec::new();
        for s in selectors {
            let device = match s {
                AssignableDeviceSelector::ByPath(p) => assignable_devices
                    .iter()
                    .find(|x| x.sysfsPath.as_ref() == Some(p))
                    .context(format!("device '{p}' is not assignable")),
                AssignableDeviceSelector::ByLabel(l) => assignable_devices
                    .iter()
                    .find(|x| &x.dtboLabel == l)
                    .context(format!("device with label '{l}' is not assignable")),
            }
            .or_binder_exception(ExceptionCode::ILLEGAL_ARGUMENT)?;
            selected_devices.push(device.clone());
            if device.sysfsPath.is_some() {
                devices_to_bind.push(device.clone());
            }
        }

        let vfio_guards = if devices_to_bind.is_empty() {
            Vec::new()
        } else {
            get_vfio_service()?.bindDevicesToVfioDriver(devices_to_bind.as_slice())?
        };

        let mut vfio_guards_iter = vfio_guards.into_iter();
        let devices = selected_devices
            .into_iter()
            .map(|device| {
                let guard = device.sysfsPath.is_some().then(|| vfio_guards_iter.next().unwrap());
                AssignableDeviceGuard::new_binder(device, guard)
            })
            .collect();

        Ok(devices)
    }

    fn getDtboFile(&self) -> binder::Result<ParcelFileDescriptor> {
        check_use_custom_virtual_machine()?;

        let state = &mut *self.state.lock().unwrap();
        let file = state.get_dtbo_file().or_service_specific_exception(-1)?;
        Ok(ParcelFileDescriptor::new(file))
    }

    fn allocateInstanceId(&self) -> binder::Result<[u8; 64]> {
        let mut id = [0u8; 64];
        id.fill(&mut rand::thread_rng());
        // Randomly allocated IDs always start with all 7s to avoid colliding with statically
        // assigned IDs.
        id[..4].fill(0x77);
        let uid = get_calling_uid();
        info!("Allocated a VM's instance_id: {:?}..., for uid: {:?}", InstanceId(&id), uid);
        self.try_updating_sk_state(&id);
        Ok(id)
    }

    fn removeVmInstance(&self, instance_id: &[u8; 64]) -> binder::Result<()> {
        let state = &mut *self.state.lock().unwrap();
        if let Some(sk_state) = &mut state.sk_state {
            let uid = get_calling_uid();
            info!("Removing a VM's instance_id: {:?}, for uid: {:?}", InstanceId(instance_id), uid);

            let user_id = multiuser_get_user_id(uid);
            let app_id = multiuser_get_app_id(uid);
            sk_state.delete_id(instance_id, user_id, app_id);
        } else {
            info!("ignoring removeVmInstance() as no ISecretkeeper");
        }
        Ok(())
    }

    fn claimVmInstance(&self, instance_id: &[u8; 64]) -> binder::Result<()> {
        info!("Claiming a VM's instance_id: {:?}", InstanceId(instance_id));
        self.try_updating_sk_state(instance_id);
        Ok(())
    }

    fn createTapInterface(&self, iface_name_suffix: &str) -> binder::Result<ParcelFileDescriptor> {
        check_internet_permission()?;
        check_use_custom_virtual_machine()?;
        if !cfg!(network) {
            return Err(Status::new_exception_str(
                ExceptionCode::UNSUPPORTED_OPERATION,
                Some("createTapInterface is not supported with the network feature disabled"),
            ))
            .with_log();
        }
        let tap_fd = get_network_service()?.createTapInterface(iface_name_suffix)?;

        // TODO(340377643): Due to lack of implementation of creating bridge interface, tethering is
        // enabled for TAP interface instead of bridge interface. After introducing creation of
        // bridge interface in AVF, we should modify it.
        get_tethering_service()?.enableVmTethering(iface_name_suffix)?;

        Ok(tap_fd)
    }

    fn openUsbDevice(&self, vendor_product: &str) -> binder::Result<ParcelFileDescriptor> {
        check_manage_virtual_machine_usb()?;
        let (vid, pid) = crate::usb::parse_vid_pid(vendor_product).map_err(|e| {
            Status::new_exception_str(ExceptionCode::ILLEGAL_ARGUMENT, Some(&e.to_string()))
        })?;

        match crate::usb::find_usb_dev_path(vid, pid) {
            Ok(Some(dev_path)) => {
                let file = std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(&dev_path)
                    .map_err(|e| {
                        Status::new_exception_str(
                            ExceptionCode::SERVICE_SPECIFIC,
                            Some(&format!("Failed to open USB device {}: {e}", dev_path.display())),
                        )
                    })?;
                info!("Opened USB device {} at {}", vendor_product, dev_path.display());
                Ok(ParcelFileDescriptor::new(file))
            }
            Ok(None) => Err(Status::new_exception_str(
                ExceptionCode::SERVICE_SPECIFIC,
                Some(&format!("USB device {} not found", vendor_product)),
            ))
            .with_log(),
            Err(e) => Err(Status::new_exception_str(
                ExceptionCode::SERVICE_SPECIFIC,
                Some(&format!("Failed to scan sysfs: {e}")),
            ))
            .with_log(),
        }
    }

    fn registerUsbWatcher(
        &self,
        cid: i32,
        vendor_product_specs: Option<&[Option<String>]>,
    ) -> binder::Result<()> {
        check_manage_virtual_machine_usb()?;
        let cid = cid as Cid;
        let parsed: Vec<(u16, u16)> = vendor_product_specs
            .unwrap_or(&[])
            .iter()
            .filter_map(|s| s.as_deref())
            .map(|s| crate::usb::parse_vid_pid(s).map_err(|e| anyhow::anyhow!(e)))
            .collect::<Result<Vec<_>>>()
            .map_err(|e| {
                Status::new_exception_str(ExceptionCode::ILLEGAL_ARGUMENT, Some(&e.to_string()))
            })?;

        info!("registerUsbWatcher cid={cid} specs={parsed:04x?}");

        {
            let mut usb_state = self.usb_state.lock().unwrap();
            if parsed.is_empty() {
                usb_state.usb_watchers.remove(&cid);
                usb_state.pending_attaches.retain(|(c, _, _), _| *c != cid);
                usb_state.attached_devices.remove(&cid);
            } else {
                usb_state.usb_watchers.insert(cid, parsed.clone());
            }
        }

        if parsed.is_empty() {
            return Ok(());
        }

        // virtmgr only calls us after onGuestAgentRegistered fires, so the guest XHCI driver
        // has already initialised its event ring. Sweep any already-plugged devices now;
        // later plug events are handled by ensure_usb_hotplug_loop.
        crate::usb::ensure_usb_hotplug_loop(self.state.clone(), self.usb_state.clone());
        crate::usb::spawn_usb_initial_sweep(
            self.state.clone(),
            self.usb_state.clone(),
            cid,
            parsed,
        );
        Ok(())
    }

    fn deleteTapInterface(&self, tap_fd: &ParcelFileDescriptor) -> binder::Result<()> {
        check_internet_permission()?;
        check_use_custom_virtual_machine()?;
        if !cfg!(network) {
            return Err(Status::new_exception_str(
                ExceptionCode::UNSUPPORTED_OPERATION,
                Some("deleteTapInterface is not supported with the network feature disabled"),
            ))
            .with_log();
        }

        // TODO(340377643): Disabling tethering should be for bridge interface, not TAP interface.
        get_tethering_service()?.disableVmTethering()?;

        get_network_service()?.deleteTapInterface(tap_fd)
    }

    fn claimSecretkeeperEntry(&self, id: &[u8; 64]) -> binder::Result<()> {
        info!("Claiming Secretkeeper entry: {:?}", InstanceId(id));
        self.try_updating_sk_state(id);
        Ok(())
    }

    fn startOrStopAdbd(&self, cid: i32, start: bool) -> binder::Result<()> {
        check_debug_access()?;
        let cid = cid as Cid;
        let vm = self.state.lock().unwrap().virtual_machines.get(&cid).map(|(vm, _)| vm.clone());
        if let Some(vm) = vm {
            let agent = get_microdroid_guest_agent(cid, &vm)?;
            agent.startOrStopAdbd(start)
        } else {
            Err(anyhow!("Unknown CID {cid}")).or_binder_exception(ExceptionCode::ILLEGAL_STATE)
        }
    }
}

fn get_microdroid_guest_agent(
    cid: Cid,
    vm: &Strong<dyn IVirtualMachine>,
) -> binder::Result<Strong<dyn IMicrodroidGuestAgent>> {
    let port = vm.getGuestAgentPort()? as u32;
    let session = RpcSession::new();
    let guest_agent: Strong<dyn IGuestAgent> = session
        .setup_vsock_client(cid, port)
        .map_err(|e| anyhow!("Failed to setup vsock client: {:?}", e))
        .or_binder_exception(ExceptionCode::ILLEGAL_STATE)?;

    let ext_binder = guest_agent
        .getAgentExtension(<BpMicrodroidGuestAgent as IMicrodroidGuestAgent>::get_descriptor())?
        .ok_or_else(|| anyhow!("VM with CID {cid} doesn't have IMicrodroidGuestAgent extension"))
        .or_binder_exception(ExceptionCode::ILLEGAL_STATE)?;

    ext_binder
        .into_interface::<dyn IMicrodroidGuestAgent>()
        .map_err(|_| anyhow!("Failed to cast extension to IMicrodroidGuestAgent"))
        .or_binder_exception(ExceptionCode::ILLEGAL_STATE)
}

impl IVirtualizationMaintenance for VirtualizationServiceInternal {
    fn appRemoved(&self, user_id: i32, app_id: i32) -> binder::Result<()> {
        check_is_core_android_service()?;
        let state = &mut *self.state.lock().unwrap();
        if let Some(sk_state) = &mut state.sk_state {
            info!("packageRemoved(user_id={user_id}, app_id={app_id})");
            sk_state.delete_ids_for_app(user_id, app_id).or_service_specific_exception(-1)?;
        } else {
            info!("ignoring packageRemoved(user_id={user_id}, app_id={app_id})");
        }
        Ok(())
    }

    fn userRemoved(&self, user_id: i32) -> binder::Result<()> {
        check_is_core_android_service()?;
        let state = &mut *self.state.lock().unwrap();
        if let Some(sk_state) = &mut state.sk_state {
            info!("userRemoved({user_id})");
            sk_state.delete_ids_for_user(user_id).or_service_specific_exception(-1)?;
        } else {
            info!("ignoring userRemoved(user_id={user_id})");
        }
        Ok(())
    }

    fn performReconciliation(
        &self,
        callback: &Strong<dyn IVirtualizationReconciliationCallback>,
    ) -> binder::Result<()> {
        check_is_core_android_service()?;
        let state = &mut *self.state.lock().unwrap();
        if let Some(sk_state) = &mut state.sk_state {
            info!("performReconciliation()");
            sk_state.reconcile(callback).or_service_specific_exception(-1)?;
        } else {
            info!("ignoring performReconciliation()");
        }
        Ok(())
    }
}

fn split_x509_certificate_chain(cert_chain: &[u8]) -> Result<Vec<Certificate>> {
    let mut out = Vec::new();
    let mut reader = der::SliceReader::new(cert_chain)?;
    while !reader.is_finished() {
        let certificate = reader.tlv_bytes()?;
        out.push(Certificate { encodedCertificate: certificate.to_vec() });
    }
    Ok(out)
}

struct AssignableDeviceGuard {
    device: AssignableDevice,
    _guard: Option<Strong<dyn IVfioBindingGuard>>,
}

impl AssignableDeviceGuard {
    fn new_binder(
        device: AssignableDevice,
        guard: Option<Strong<dyn IVfioBindingGuard>>,
    ) -> Strong<dyn IAssignableDeviceGuard> {
        BnAssignableDeviceGuard::new_binder(
            Self { device, _guard: guard },
            binder::BinderFeatures::default(),
        )
    }
}

impl Interface for AssignableDeviceGuard {}

impl IAssignableDeviceGuard for AssignableDeviceGuard {
    fn getDeviceInfo(&self) -> binder::Result<AssignableDevice> {
        Ok(self.device.clone())
    }
}

/// The mutable state of the VirtualizationServiceInternal. There should only be one instance
/// of this struct.
#[derive(Default)]
pub(crate) struct GlobalState {
    /// List of VMs currently running.
    pub(crate) virtual_machines: HashMap<Cid, (Strong<dyn IVirtualMachine>, DeathRecipient)>,

    /// State relating to secrets held by (optional) Secretkeeper instance on behalf of VMs.
    sk_state: Option<maintenance::State>,

    display_services: HashMap<Cid, (binder::SpIBinder, DeathRecipient)>,
}

impl GlobalState {
    fn new() -> Self {
        Self { sk_state: maintenance::State::new(), ..Default::default() }
    }

    /// Get the next available CID, or an error if we have run out. The last CID used is stored in
    /// a system property so that restart of virtualizationservice doesn't reuse CID while the host
    /// Android is up.
    fn get_next_available_cid(&mut self) -> Result<Cid> {
        // Start trying to find a CID from the last used CID + 1. This ensures
        // that we do not eagerly recycle CIDs. It makes debugging easier but
        // also means that retrying to allocate a CID, eg. because it is
        // erroneously occupied by a process, will not recycle the same CID.
        let last_cid_prop =
            system_properties::read(SYSPROP_LAST_CID)?.and_then(|val| match val.parse::<Cid>() {
                Ok(num) => {
                    if is_valid_guest_cid(num) {
                        Some(num)
                    } else {
                        error!("Invalid value '{num}' of property '{SYSPROP_LAST_CID}'");
                        None
                    }
                }
                Err(_) => {
                    error!("Invalid value '{val}' of property '{SYSPROP_LAST_CID}'");
                    None
                }
            });

        let first_cid = if let Some(last_cid) = last_cid_prop {
            if last_cid == GUEST_CID_MAX { GUEST_CID_MIN } else { last_cid + 1 }
        } else {
            GUEST_CID_MIN
        };

        let cid = self
            .find_available_cid(first_cid..=GUEST_CID_MAX)
            .or_else(|| self.find_available_cid(GUEST_CID_MIN..first_cid))
            .ok_or_else(|| anyhow!("Could not find an available CID."))?;

        system_properties::write(SYSPROP_LAST_CID, &format!("{cid}"))?;
        Ok(cid)
    }

    fn find_available_cid<I>(&self, mut range: I) -> Option<Cid>
    where
        I: Iterator<Item = Cid>,
    {
        range.find(|cid| !self.virtual_machines.contains_key(cid))
    }

    fn allocate_vm_context(&mut self) -> Result<VmContext> {
        let cid = self.get_next_available_cid()?;
        let temp_dir = format!("{TEMPORARY_DIRECTORY}/{cid}").into();
        let requester_uid = get_calling_uid();

        create_temporary_directory(&temp_dir, Some(requester_uid))?;
        Ok(VmContext {
            cid: cid.try_into().unwrap(),
            tempDir: temp_dir.to_string_lossy().to_string(),
        })
    }

    fn register_virtual_machine(
        &mut self,
        cid: Cid,
        vm: &Strong<dyn IVirtualMachine>,
        state_weak: Weak<Mutex<GlobalState>>,
        usb_state_weak: Weak<Mutex<UsbState>>,
        condvar: Arc<Condvar>,
    ) -> Result<()> {
        let vm_clone = vm.clone();
        let mut dr = DeathRecipient::new(move || {
            let Some(state) = state_weak.upgrade() else { return };
            let mut state = state.lock().unwrap();
            // Check if the VM stored in the map is still the one that just died.
            // It's possible that the CID was already reused for a new VM registration
            // before this death recipient was executed.
            let is_same = state
                .virtual_machines
                .get(&cid)
                .map(|(v, _)| v.as_binder() == vm_clone.as_binder())
                .unwrap_or(false);
            if !is_same {
                return;
            }

            state.virtual_machines.remove(&cid);
            state.display_services.remove(&cid);
            if let Some(usb_state) = usb_state_weak.upgrade() {
                let mut usb_state = usb_state.lock().unwrap();
                usb_state.usb_watchers.remove(&cid);
                usb_state.pending_attaches.retain(|(c, _, _), _| *c != cid);
                usb_state.attached_devices.remove(&cid);
            }
            condvar.notify_all();
            info!("Virtual machine with CID {cid} unregistered due to death");

            let temp_dir = format!("{TEMPORARY_DIRECTORY}/{cid}").into();
            remove_temporary_dir(&temp_dir).unwrap_or_else(|e| {
                warn!("Could not delete temporary directory {temp_dir:?}: {e}");
            });
        });
        vm.as_binder().link_to_death(&mut dr)?;
        let old_vm = self.virtual_machines.insert(cid, (vm.clone(), dr));
        if let Some(_old_vm) = old_vm {
            warn!("CID ({cid}) reuse detected!");
            // TODO(b/418877672): print more information about old_vm
        }
        info!("Virtual machine with CID {cid} registered");
        Ok(())
    }

    fn unregister_virtual_machine(
        &mut self,
        cid: Cid,
        usb_state: &Arc<Mutex<UsbState>>,
    ) -> Result<()> {
        {
            let mut usb_state = usb_state.lock().unwrap();
            usb_state.usb_watchers.remove(&cid);
            usb_state.pending_attaches.retain(|(c, _, _), _| *c != cid);
            usb_state.attached_devices.remove(&cid);
        }
        if self.virtual_machines.remove(&cid).is_some() {
            info!("Virtual machine with CID {cid} unregistered");
            let temp_dir = format!("{TEMPORARY_DIRECTORY}/{cid}").into();
            remove_temporary_dir(&temp_dir).unwrap_or_else(|e| {
                warn!("Could not delete temporary directory {temp_dir:?}: {e}");
            });
            Ok(())
        } else {
            Err(anyhow!("Unknown CID {cid}"))
        }
    }

    fn get_dtbo_file(&mut self) -> Result<File> {
        let path = get_or_create_common_dir()?.join("vm.dtbo");
        if !path.exists() {
            // Open a write-only file descriptor for vfio_handler.
            let write_fd = File::create(&path).context("Failed to create VM DTBO file")?;
            get_vfio_service()?.writeVmDtbo(&ParcelFileDescriptor::new(write_fd))?;
        }

        // Open read-only. This FD will be cached and returned to clients.
        let read_fd = File::open(&path).context("Failed to open VM DTBO file")?;
        let read_fd_clone =
            read_fd.try_clone().context("Failed to clone VM DTBO file descriptor")?;
        Ok(read_fd_clone)
    }
}

fn create_temporary_directory(path: &PathBuf, requester_uid: Option<uid_t>) -> Result<()> {
    // Directory may exist if previous attempt to create it had failed.
    // Delete it before trying again.
    if path.as_path().exists() {
        remove_temporary_dir(path).unwrap_or_else(|e| {
            warn!("Could not delete temporary directory {path:?}: {e}");
        });
    }
    // Create directory.
    create_dir(path).with_context(|| format!("Could not create temporary directory {path:?}"))?;
    // If provided, change ownership to client's UID but system's GID, and permissions 0700.
    // If the chown() fails, this will leave behind an empty directory that will get removed
    // at the next attempt, or if virtualizationservice is restarted.
    if let Some(uid) = requester_uid {
        chown(path, Some(Uid::from_raw(uid)), None)
            .with_context(|| format!("Could not set ownership of temporary directory {path:?}"))?;
    }
    Ok(())
}

/// Removes a directory owned by a different user by first changing its owner back
/// to VirtualizationService.
pub fn remove_temporary_dir(path: &PathBuf) -> Result<()> {
    ensure!(path.as_path().is_dir(), "Path {:?} is not a directory", path);
    chown(path, Some(Uid::current()), None)?;
    set_permissions(path, Permissions::from_mode(0o700))?;
    remove_dir_all(path)?;
    Ok(())
}

fn get_or_create_common_dir() -> Result<PathBuf> {
    let path = Path::new(TEMPORARY_DIRECTORY).join("common");
    if !path.exists() {
        create_temporary_directory(&path, None)?;
    }
    Ok(path)
}

fn handle_stream_connection_tombstoned() -> Result<()> {
    // Should not listen for tombstones on a guest VM's port.
    assert!(!is_valid_guest_cid(VM_TOMBSTONES_SERVICE_PORT as Cid));
    let listener =
        VsockListener::bind_with_cid_port(VMADDR_CID_HOST, VM_TOMBSTONES_SERVICE_PORT as u32)?;
    for incoming_stream in listener.incoming() {
        let mut incoming_stream = match incoming_stream {
            Err(e) => {
                warn!("invalid incoming connection: {e:?}");
                continue;
            }
            Ok(s) => s,
        };
        if let Ok(addr) = incoming_stream.peer_addr() {
            let cid = addr.cid();
            match cid {
                VMADDR_CID_LOCAL | VMADDR_CID_HOST | VMADDR_CID_HYPERVISOR => {
                    warn!("Rejecting non-guest tombstone vsock connection from cid={cid}");
                    continue;
                }
                _ => info!("Vsock Stream connected to cid={cid} for tombstones"),
            };
        }
        std::thread::Builder::new()
            .name("tombstone_handler".to_string())
            .spawn(move || {
                if let Err(e) = handle_tombstone(&mut incoming_stream) {
                    error!("Failed to write tombstone- {e:?}");
                }
            })
            .expect("Failed to create tombstone_handler thread");
    }
    Ok(())
}

fn handle_tombstone(stream: &mut VsockStream) -> Result<()> {
    let tb_connection =
        TombstonedConnection::connect(std::process::id() as i32, DebuggerdDumpType::Tombstone)
            .context("Failed to connect to tombstoned")?;
    let mut text_output = tb_connection
        .text_output
        .as_ref()
        .ok_or_else(|| anyhow!("Could not get file to write the tombstones on"))?;
    let mut num_bytes_read = 0;
    loop {
        let mut chunk_recv = [0; CHUNK_RECV_MAX_LEN];
        let n = stream
            .read(&mut chunk_recv)
            .context("Failed to read tombstone data from Vsock stream")?;
        if n == 0 {
            break;
        }
        num_bytes_read += n;
        text_output.write_all(&chunk_recv[0..n]).context("Failed to write guests tombstones")?;
    }
    info!("Received {num_bytes_read} bytes from guest & wrote to tombstone file");
    tb_connection.notify_completion()?;
    Ok(())
}

/// Returns true if the AVF remotely provisioned component service is declared in the
/// VINTF manifest.
pub(crate) fn is_remote_provisioning_hal_declared() -> binder::Result<bool> {
    Ok(binder::is_declared(REMOTELY_PROVISIONED_COMPONENT_SERVICE_NAME)?)
}

/// Checks whether the caller has a specific permission
fn check_permission(perm: &str) -> binder::Result<()> {
    let calling_pid = get_calling_pid();
    let calling_uid = get_calling_uid();
    // Root can do anything
    if calling_uid == 0 {
        return Ok(());
    }
    let perm_svc: Strong<dyn IPermissionController::IPermissionController> =
        binder::wait_for_interface("permission")
            .context("failed to find 'permission' service")
            .with_log()
            .or_service_specific_exception(-1)?;
    if perm_svc.checkPermission(perm, calling_pid, calling_uid as i32)? {
        Ok(())
    } else {
        Err(anyhow!("does not have the {} permission", perm))
            .or_binder_exception(ExceptionCode::SECURITY)
    }
}

/// Checks that the caller is a core Android service (system server or root).
fn check_is_core_android_service() -> binder::Result<()> {
    let calling_uid = get_calling_uid();
    if calling_uid == AID_SYSTEM || calling_uid == AID_ROOT {
        Ok(())
    } else {
        Err(anyhow!("Only core Android services are allowed to call this"))
            .or_binder_exception(ExceptionCode::SECURITY)
    }
}

/// Check whether the caller of the current Binder method is allowed to call debug methods.
fn check_debug_access() -> binder::Result<()> {
    check_permission("android.permission.DEBUG_VIRTUAL_MACHINE")
}

/// Check whether the caller of the current Binder method is allowed to manage VMs
fn check_manage_access() -> binder::Result<()> {
    check_permission("android.permission.MANAGE_VIRTUAL_MACHINE")
}

/// Check whether the caller of the current Binder method is allowed to use custom VMs
fn check_use_custom_virtual_machine() -> binder::Result<()> {
    check_permission("android.permission.USE_CUSTOM_VIRTUAL_MACHINE")
}

/// Check whether the caller of the current Binder method is allowed to pass a host
/// USB device into a VM.
fn check_manage_virtual_machine_usb() -> binder::Result<()> {
    check_permission("android.permission.MANAGE_VIRTUAL_MACHINE_USB")
}

/// Check whether the caller of the current Binder method is allowed to create socket and
/// establish connection between the VM and the Internet.
fn check_internet_permission() -> binder::Result<()> {
    check_permission("android.permission.INTERNET")
}

// Encapsulates the routine for detecting the system-wide shutdown and executing a handler.
// VirtualizationServiceInternal uses this to shut the all virtual machines down before init tries
// to unmount the data partition. If we don't do this, a VM (i.e: the crosvm process) will survive
// until the very end of the shutdown process because it runs in its own process group which is not
// under control of init. As a result, init will fail to unmount /data, which eventually force init
// to close the filesystem down forcibly, which could lead I/O errors.
#[derive(Default)]
struct ShutdownMonitor {
    threads: [Option<JoinHandle<()>>; 2],
}

impl ShutdownMonitor {
    fn new() -> Self {
        Default::default()
    }

    /// # SAFETY: this function must be called only once in the program.
    unsafe fn start<F>(&mut self, handler: F)
    where
        F: FnOnce() + std::marker::Send + std::clone::Clone + 'static,
    {
        // When the system enters a reboot or shutdown, either attended or unattened, the sysprop
        // `sys.shutdown.requested` is set first by the ShutdownThread in the system server to give
        // an early notice to everybody in the system.
        let handler_clone = handler.clone();
        self.threads[0] = Some(
            std::thread::Builder::new()
                .name("shutdown_monitor0".to_string())
                .spawn(move || {
                    let mut watcher =
                        system_properties::PropertyWatcher::new("sys.shutdown.requested").unwrap();
                    while watcher.wait(None).is_err() {}
                    info!("sys.shutdown.requested triggered. Stopping VMs...");
                    handler_clone();
                })
                .expect("Failed to create shutdown_monitor thread"),
        );

        self.threads[1] = {
            let (reader, writer) = pipe2(OFlag::O_CLOEXEC).expect("pipe failed");

            SIGNAL_PIPE_WRITE_FD
                .set(writer)
                .expect("ShutdownMonitor::start should only be called once");

            let sa_handler = SigHandler::Handler(handle_sigterm);
            let sa_flags = SaFlags::SA_RESTART | SaFlags::SA_RESETHAND;
            let sa_mask = SigSet::empty();
            let sa = SigAction::new(sa_handler, sa_flags, sa_mask);

            // SAFETY: we do `write` in the handler, which is signal safe.
            unsafe { sigaction(Signal::SIGTERM, &sa) }
                .expect("failed to set sigaction for SIGTERM");

            Some(
                std::thread::Builder::new()
                    .name("shutdown_monitor1".to_string())
                    .spawn(move || {
                        let mut reader: File = reader.into();
                        let mut buffer = [0u8; 1];
                        loop {
                            match reader.read_exact(&mut buffer) {
                                Ok(()) => {
                                    info!("SIGTERM received. Stopping VMs...");
                                    handler();
                                    break;
                                }
                                Err(e) => {
                                    error!("Error while waiting for the sigterm handler. {e:?}")
                                }
                            }
                        }
                        // In response to SIGTERM, we kill ourselves without waiting for init to
                        // come to use with SIGKILL (which would take up to 3s after SIGTERM is
                        // sent).
                        std::process::exit(0);
                    })
                    .expect("Failed to create shutdown_monitor thread"),
            )
        };
    }

    fn shutdown_thread(thread: JoinHandle<()>) {
        // TODO(b/427089988): Once we can interrupt __system_property_wait, send SIGTERM to the
        // thread and then join on it.
        drop(thread);
    }
}

impl Drop for ShutdownMonitor {
    fn drop(&mut self) {
        self.threads.iter_mut().for_each(|t| {
            if let Some(t) = t.take() {
                ShutdownMonitor::shutdown_thread(t);
            }
        })
    }
}

static SIGNAL_PIPE_WRITE_FD: OnceLock<OwnedFd> = OnceLock::new();

extern "C" fn handle_sigterm(_signal: libc::c_int) {
    let fd = SIGNAL_PIPE_WRITE_FD.get().unwrap().as_fd();
    let one_byte: [u8; 1] = [1];
    let _ = nix::unistd::write(fd, &one_byte);
}

#[cfg(test)]
mod tests {
    use super::*;
    use der::{Decode, Encode};
    use std::fs;
    use x509_cert::Certificate;

    const TEST_RKP_CERT_CHAIN_PATH: &str = "testdata/rkp_cert_chain.der";

    #[test]
    fn splitting_x509_certificate_chain_succeeds() -> Result<()> {
        let bytes = fs::read(TEST_RKP_CERT_CHAIN_PATH)?;
        let cert_chain = split_x509_certificate_chain(&bytes)?;

        assert_eq!(4, cert_chain.len());
        for cert in cert_chain {
            let x509_cert = Certificate::from_der(&cert.encodedCertificate)?;
            assert_eq!(x509_cert.to_der()?.len(), cert.encodedCertificate.len());
        }
        Ok(())
    }
}
