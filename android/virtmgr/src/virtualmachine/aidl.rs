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

//! Implementation of the IVirtualMachine and IVirtualMachineService AIDL interfaces.

use avflog::LogResult;
use android_hardware_virtualization_capabilities_capabilities_service::aidl::android::hardware::virtualization::capabilities::IVmCapabilitiesService::IVmCapabilitiesService;
use crate::aidl as I;
use crate::atom::write_vm_booted_stats;
use crate::crosvm::{PayloadState, VmInstance, VmState};
use crate::secretkeeper;
use crate::virtualization_service::check_manage_access;
use crate::virtualmachine::{
    clone_file, check_memory_share_supported, global_service,
    SECRETKEEPER_IDENTIFIER, VM_CAPABILITIES_HAL_IDENTIFIER,
};
use anyhow::{anyhow, Context, Result};
use binder::{
    self, Accessor, BinderFeatures, ConnectionInfo, ExceptionCode, Interface, IntoBinderResult,
    ParcelFileDescriptor, SpIBinder, Status, StatusCode, Strong,
};
use libc;
use std::fs::File;
use std::os::fd::FromRawFd;
use log::{debug, error, info, warn};
use rpcbinder::RpcServer;
use rpc_servicemanager_aidl::aidl::android::os::IRpcProvider::{BnRpcProvider, IRpcProvider, ServiceConnectionInfo::ServiceConnectionInfo, Vsock::Vsock};
use std::collections::HashMap;
use std::ffi::CStr;
use std::io::Write;
use std::ops::Deref;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use vsock::VsockStream;

/// Implementation of the AIDL `IVirtualMachine` interface. Used as a handle to a VM.
pub struct VirtualMachine {
    pub(crate) instance: Arc<VmInstance>,
    pub(crate) secretkeeper_status: secretkeeper::SecretkeeperStatus,
}

impl VirtualMachine {
    pub fn create(
        instance: Arc<VmInstance>,
        secretkeeper_status: secretkeeper::SecretkeeperStatus,
    ) -> Strong<dyn I::IVirtualMachine> {
        I::BnVirtualMachine::new_binder(
            VirtualMachine { instance, secretkeeper_status },
            BinderFeatures::default(),
        )
    }

    fn handle_vendor_tee_services(&self) -> binder::Result<()> {
        self.handle_vendor_tee_services_internal().with_log().or_service_specific_exception(-1)
    }

    fn handle_vendor_tee_services_internal(&self) -> Result<()> {
        let vm_fd = self
            .instance
            .get_vm_fd()
            .with_context(|| format!("Error getting fd of VM with CID {}", self.instance.cid))?;

        let vm_caps_hal: Strong<dyn IVmCapabilitiesService> =
            binder::wait_for_interface(VM_CAPABILITIES_HAL_IDENTIFIER)?;

        let vm_pfd = ParcelFileDescriptor::new(vm_fd);
        vm_caps_hal
            .grantAccessToVendorTeeServices(&vm_pfd, &self.instance.vendor_tee_services)
            .context("grantAccessToVendorTeeServices failed")?;

        self.instance
            .resume_full()
            .with_context(|| format!("Error resuming VM with CID {}", self.instance.cid))
    }
}

/// Converts a strong binder reference to a local object if the reference is local. This function
/// actually doesn't return the local object, but a holder object (VirtualMachineBinder) which is
/// automatically dereferenced to the local object
pub fn to_local_object(
    binder: &Strong<dyn I::IVirtualMachine>,
) -> Result<impl Deref<Target = VirtualMachine>> {
    let binder = binder.as_binder().try_into().context("Not a local reference")?;
    Ok(VirtualMachineBinder(binder))
}

/// Validates that a vsock port is either unprivileged (>= 1024) or within the allowed exception
/// range for Trusty VMs.
fn validate_vsock_port(port: u32) -> binder::Result<()> {
    /// Vsock privileged ports are below this number.
    const VSOCK_PRIV_PORT_MAX: u32 = 1024;
    /// Min vsock port number used by Trusty VMs. See b/427392420 for more context.
    const TRUSTY_VSOCK_PORT_MIN: u32 = 2;
    /// Max vsock port number used by Trusty VMs.
    const TRUSTY_VSOCK_PORT_MAX: u32 = 30;

    let is_unprivileged = port >= VSOCK_PRIV_PORT_MAX;
    let is_allowed_trusty_port = (TRUSTY_VSOCK_PORT_MIN..=TRUSTY_VSOCK_PORT_MAX).contains(&port);

    if is_unprivileged || is_allowed_trusty_port {
        Ok(())
    } else {
        Err(Status::new_service_specific_error_str(
            I::ERROR_UNEXPECTED,
            Some(format!("Can't connect to privileged port {port}")),
        ))
    }
}

struct VirtualMachineBinder(binder::binder_impl::Binder<I::BnVirtualMachine>);

impl Deref for VirtualMachineBinder {
    type Target = VirtualMachine;
    fn deref(&self) -> &Self::Target {
        self.0.downcast_binder().expect("IVirtualMachine is not implemented by VirtualMachine")
    }
}

impl Interface for VirtualMachine {
    fn dump(&self, writer: &mut dyn Write, args: &[&CStr]) -> Result<(), binder::StatusCode> {
        if !self.instance.is_vm_running() {
            writeln!(writer, "skipping dump: VM is not running")
                .or(Err(StatusCode::UNKNOWN_ERROR))?;
            return Ok(());
        }

        let args = args.iter().map(|x| x.to_string_lossy().to_string()).collect::<Vec<_>>();

        let port = {
            let Some(agent) = &*self.instance.microdroid_guest_agent.lock().unwrap() else {
                writeln!(writer, "skipping dump: microdroid guest agent not registered")
                    .or(Err(StatusCode::UNKNOWN_ERROR))?;
                return Ok(());
            };

            match agent.startDumpVsockServer(&args) {
                Ok(port) => port,
                Err(e) => {
                    writeln!(writer, "skipping dump: failed to start dump vsock server: {e:?}")
                        .or(Err(StatusCode::UNKNOWN_ERROR))?;
                    return Ok(());
                }
            }
        };

        let mut stream = match VsockStream::connect_with_cid_port(self.instance.cid, port as u32) {
            Ok(stream) => stream,
            Err(e) => {
                writeln!(writer, "skipping dump: failed to connect to dump vsock server: {e:?}")
                    .or(Err(StatusCode::UNKNOWN_ERROR))?;
                return Ok(());
            }
        };

        // 5 seconds must be much longer than required.
        stream.set_read_timeout(Some(Duration::from_secs(5))).or(Err(StatusCode::UNKNOWN_ERROR))?;

        if let Err(e) = std::io::copy(&mut stream, writer) {
            writeln!(writer, "skipping dump: failed to copy dump stream: {e:?}")
                .or(Err(StatusCode::UNKNOWN_ERROR))?;
        }

        Ok(())
    }
}

impl I::IVirtualMachine for VirtualMachine {
    fn getCid(&self) -> binder::Result<i32> {
        Ok(self.instance.cid as i32)
    }

    fn getState(&self) -> binder::Result<I::VirtualMachineState> {
        Ok(get_state(&self.instance))
    }

    fn registerCallback(
        &self,
        callback: &Strong<dyn I::IVirtualMachineCallback>,
    ) -> binder::Result<()> {
        // Don't check permission. The owner of the VM might have passed this binder object to
        // others.

        // Only register callback if it may be notified.
        // This also ensures no cyclic reference between callback and VmInstance after VM is died.
        let vm_state = self.instance.vm_state.lock().unwrap();
        if matches!(*vm_state, VmState::Dead) {
            warn!("Ignoring registerCallback() after VM is died");
        } else {
            self.instance.callbacks.add(callback.clone());
        }
        drop(vm_state);
        Ok(())
    }

    fn unregisterCallback(
        &self,
        callback: &Strong<dyn I::IVirtualMachineCallback>,
    ) -> binder::Result<()> {
        // Don't check permission. The owner of the VM might have passed this binder object to
        // others.
        self.instance.callbacks.remove(callback);
        Ok(())
    }

    fn start(&self) -> binder::Result<()> {
        if crate::virtualization_service::is_shutting_down()? {
            self.instance
                .callbacks
                .callback_on_died(self.instance.cid, I::DeathReason::HOST_SHUTDOWN);
            return Err(Status::new_service_specific_error_str(
                I::ERROR_UNEXPECTED,
                Some("Device is shutting down"),
            ));
        }
        if self.instance.requires_vm_service {
            // Start VM service listening for connections from the new CID on port=CID.
            let cid = self.instance.cid;
            let service =
                VirtualMachineService::new_binder(self.instance.clone(), self.secretkeeper_status)
                    .as_binder();
            let port = cid;
            let (vm_server, _) = RpcServer::new_vsock(service, cid, port)
                .context(format!("Could not start RpcServer on port {port}"))
                .or_service_specific_exception(-1)?;
            vm_server.start();
            *self.instance.vm_service.lock().unwrap() = Some(vm_server);
        }
        self.instance
            .start()
            .with_context(|| format!("Error starting VM with CID {}", self.instance.cid))
            .with_log()
            .or_service_specific_exception(-1)?;
        if !self.instance.vendor_tee_services.is_empty() {
            self.handle_vendor_tee_services()
        } else {
            Ok(())
        }
    }

    fn stop(&self) -> binder::Result<()> {
        self.instance
            .kill()
            .with_context(|| format!("Error stopping VM with CID {}", self.instance.cid))
            .with_log()
            .or_service_specific_exception(-1)
    }

    fn isMemoryBalloonEnabled(&self) -> binder::Result<bool> {
        Ok(self.instance.balloon_enabled)
    }

    fn getActualMemoryBalloonBytes(&self) -> binder::Result<i64> {
        let balloon = self
            .instance
            .get_actual_memory_balloon_bytes()
            .with_context(|| format!("Error getting balloon for VM with CID {}", self.instance.cid))
            .with_log()
            .or_service_specific_exception(-1)?;
        Ok(balloon.try_into().unwrap())
    }

    fn setMemoryBalloon(&self, num_bytes: i64) -> binder::Result<()> {
        self.instance
            .set_memory_balloon(num_bytes.try_into().unwrap())
            .with_context(|| format!("Error setting balloon for VM with CID {}", self.instance.cid))
            .with_log()
            .or_service_specific_exception(-1)
    }

    fn connectVsock(&self, port: i32) -> binder::Result<ParcelFileDescriptor> {
        if !matches!(&*self.instance.vm_state.lock().unwrap(), VmState::Running { .. }) {
            return Err(Status::new_service_specific_error_str(
                I::ERROR_UNEXPECTED,
                Some("Virtual Machine is not running"),
            ));
        }
        let port = port as u32;
        validate_vsock_port(port)?;
        let stream = VsockStream::connect_with_cid_port(self.instance.cid, port)
            .context("Failed to connect")
            .or_service_specific_exception(I::ERROR_UNEXPECTED)?;
        Ok(vsock_stream_to_pfd(stream))
    }

    fn createAccessorBinder(&self, name: &str, port: i32) -> binder::Result<SpIBinder> {
        if !matches!(&*self.instance.vm_state.lock().unwrap(), VmState::Running { .. }) {
            return Err(Status::new_service_specific_error_str(
                I::ERROR_UNEXPECTED,
                Some("Virtual Machine is not running"),
            ));
        }
        let port = port as u32;
        validate_vsock_port(port)?;
        let cid = self.instance.cid;
        let addr = libc::sockaddr_vm {
            svm_family: libc::AF_VSOCK as libc::sa_family_t,
            svm_reserved1: 0,
            svm_port: port,
            svm_cid: cid,
            svm_zero: [0u8; 4],
        };
        let get_connection_info = move |_instance: &str| Some(ConnectionInfo::Vsock(addr));
        let accessor = Accessor::new(name, get_connection_info);
        accessor
            .as_binder()
            .context("The newly created Accessor should always have a binder")
            .or_service_specific_exception(I::ERROR_UNEXPECTED)
    }

    fn setHostConsoleName(&self, ptsname: &str) -> binder::Result<()> {
        if !self.instance.is_vm_running() {
            return Err(Status::new_service_specific_error_str(
                I::ERROR_UNEXPECTED,
                Some("Virtual Machine is not running"),
            ));
        }
        *self.instance.host_console_name.lock().unwrap() = Some(ptsname.to_string());
        Ok(())
    }

    fn suspend(&self) -> binder::Result<()> {
        self.instance
            .suspend()
            .with_context(|| format!("Error suspending VM with CID {}", self.instance.cid))
            .with_log()
            .or_service_specific_exception(-1)
    }

    fn resume(&self) -> binder::Result<()> {
        self.instance
            .resume()
            .with_context(|| format!("Error resuming VM with CID {}", self.instance.cid))
            .with_log()
            .or_service_specific_exception(-1)
    }

    fn getDebugInfo(&self) -> binder::Result<I::VirtualMachineDebugInfo> {
        Ok(I::VirtualMachineDebugInfo {
            name: self.instance.name.clone(),
            cid: self.instance.cid.try_into().unwrap(),
            temporaryDirectory: self.instance.temporary_directory.to_string_lossy().to_string(),
            requesterUid: self.instance.requester_uid.try_into().unwrap(),
            requesterPid: self.instance.requester_debug_pid,
            hostConsoleName: self.instance.host_console_name.lock().unwrap().clone(),
            instanceId: self.instance.instance_id,
        })
    }

    fn addMemoryToGuest(
        &self,
        fd: &ParcelFileDescriptor,
        offset: i64,
        range_start: i64,
        range_end: i64,
        cacheable: bool,
    ) -> binder::Result<i32> {
        check_memory_share_supported()?;
        let fd = clone_file(fd)?;
        let id = self
            .instance
            .add_memory(fd.into(), offset as u64, range_start as u64, range_end as u64, cacheable)
            .with_context(|| format!("add memory failed. CID {}", self.instance.cid))
            .with_log()
            .or_service_specific_exception(-1)?;
        Ok(id.0)
    }

    fn removeMemoryFromGuest(&self, memory_id: i32) -> binder::Result<()> {
        check_memory_share_supported()?;
        let memory_id = crate::crosvm::SharedMemoryId(memory_id);
        self.instance
            .remove_memory(&memory_id)
            .with_context(|| format!("remove memory failed. CID {}", self.instance.cid))
            .with_log()
            .or_service_specific_exception(-1)
    }

    fn getGuestAgentPort(&self) -> binder::Result<i32> {
        let port = *self.instance.guest_agent_port.lock().unwrap();
        port.ok_or_else(|| binder::Status::new_service_specific_error(-1, None))
    }

    fn addDisplay(&self, config: &I::DisplayConfig) -> binder::Result<()> {
        check_manage_access()?;
        self.instance.add_display(config).or_service_specific_exception(-1)
    }

    fn removeDisplay(&self, display_id: i32) -> binder::Result<()> {
        check_manage_access()?;
        self.instance.remove_display(display_id).or_service_specific_exception(-1)
    }

    fn getDisplays(&self) -> binder::Result<Vec<I::VirtualMachineDisplay>> {
        self.instance.list_displays().or_service_specific_exception(-1)
    }

    fn shareDirectory(&self, path: &str) -> binder::Result<bool> {
        self.instance.share_directory(path).or_service_specific_exception(-1)
    }

    fn unshareDirectory(&self, path: &str) -> binder::Result<bool> {
        self.instance.unshare_directory(path).or_service_specific_exception(-1)
    }

    fn attachUsbDevice(&self, device_fd: &ParcelFileDescriptor) -> binder::Result<()> {
        // No caller-uid check: IVirtualMachine is served over RpcBinder/UDS where the caller
        // shares this process's uid (see virtmgr::get_calling_uid). The actual gate is upstream
        // at virtualizationservice::openUsbDevice (MANAGE_VIRTUAL_MACHINE_USB) -- the only path
        // to opening a /dev/bus/usb/* fd that crosvm can use.
        self.instance.attach_usb_device_fd(device_fd).or_service_specific_exception(-1)
    }

    fn detachUsbDevicesByVidPid(&self, vendor_id: i32, product_id: i32) -> binder::Result<()> {
        self.instance
            .detach_usb_devices_by_vid_pid(vendor_id as u16, product_id as u16)
            .or_service_specific_exception(-1)
    }
    }
}

impl Drop for VirtualMachine {
    fn drop(&mut self) {
        info!("Dropping {}", self.instance);
        if let Err(e) = self.instance.kill() {
            debug!("Error stopping dropped VM with CID {}: {:?}", self.instance.cid, e);
        }
    }
}

#[derive(Debug, Default)]
pub struct VirtualMachineCallbacks(Mutex<Vec<Strong<dyn I::IVirtualMachineCallback>>>);

impl VirtualMachineCallbacks {
    pub fn notify_payload_started(&self, cid: u32) {
        let callbacks = &*self.0.lock().unwrap();
        for callback in callbacks {
            if let Err(e) = callback.onPayloadStarted(cid as i32) {
                error!("Error notifying payload start event from VM CID {cid}: {e:?}");
            }
        }
    }

    pub fn notify_payload_ready(&self, cid: u32) {
        let callbacks = &*self.0.lock().unwrap();
        for callback in callbacks {
            if let Err(e) = callback.onPayloadReady(cid as i32) {
                error!("Error notifying payload ready event from VM CID {cid}: {e:?}");
            }
        }
    }

    pub fn notify_payload_finished(&self, cid: u32, exit_code: i32) {
        let callbacks = &*self.0.lock().unwrap();
        for callback in callbacks {
            if let Err(e) = callback.onPayloadFinished(cid as i32, exit_code) {
                error!("Error notifying payload finish event from VM CID {cid}: {e:?}");
            }
        }
    }

    pub fn notify_error(&self, cid: u32, error_code: I::ErrorCode, message: &str) {
        let callbacks = &*self.0.lock().unwrap();
        for callback in callbacks {
            if let Err(e) = callback.onError(cid as i32, error_code, message) {
                error!("Error notifying error event from VM CID {cid}: {e:?}");
            }
        }
    }

    pub fn notify_guest_agent_registered(&self, cid: u32, port: i32) {
        let callbacks = &*self.0.lock().unwrap();
        for callback in callbacks {
            if let Err(e) = callback.onGuestAgentRegistered(cid as i32, port) {
                error!("Error notifying guest agent registered event from VM CID {cid}: {e:?}");
            }
        }
    }

    pub fn callback_on_died(&self, cid: u32, reason: I::DeathReason) {
        let mut callbacks = self.0.lock().unwrap();
        for callback in &*callbacks {
            if let Err(e) = callback.onDied(cid as i32, reason) {
                error!("Error notifying exit of VM CID {cid}: {e:?}");
            }
        }
        (*callbacks).clear();
    }

    pub fn add(&self, callback: Strong<dyn I::IVirtualMachineCallback>) {
        self.0.lock().unwrap().push(callback);
    }

    pub fn remove(&self, callback: &Strong<dyn I::IVirtualMachineCallback>) {
        let mut callbacks = self.0.lock().unwrap();
        callbacks.retain(|c| c.as_binder() != callback.as_binder());
    }
}

pub fn get_state(instance: &VmInstance) -> I::VirtualMachineState {
    use I::VirtualMachineState;
    match &*instance.vm_state.lock().unwrap() {
        VmState::NotStarted { .. } => VirtualMachineState::NOT_STARTED,
        VmState::Running { .. } => match instance.payload_state() {
            PayloadState::Starting => VirtualMachineState::STARTING,
            PayloadState::Started => VirtualMachineState::STARTED,
            PayloadState::Ready => VirtualMachineState::READY,
            PayloadState::Finished => VirtualMachineState::FINISHED,
            PayloadState::Hangup => VirtualMachineState::DEAD,
        },
        VmState::ShuttingDown { .. } => VirtualMachineState::FINISHED,
        VmState::Dead => VirtualMachineState::DEAD,
        VmState::Failed => VirtualMachineState::DEAD,
    }
}

fn vsock_stream_to_pfd(stream: VsockStream) -> ParcelFileDescriptor {
    use std::os::unix::io::IntoRawFd;
    // SAFETY: ownership is transferred from stream to f
    let f = unsafe { File::from_raw_fd(stream.into_raw_fd()) };
    ParcelFileDescriptor::new(f)
}

struct HostRpcProvider {
    vm_instance: Arc<VmInstance>,
    proxied_services: Mutex<HashMap<String, Vsock>>,
}

impl Interface for HostRpcProvider {}
impl IRpcProvider for HostRpcProvider {
    fn getServiceConnectionInfo(&self, name: &str) -> binder::Result<ServiceConnectionInfo> {
        let vm = &self.vm_instance;
        let cid = vm.cid;
        if !vm.host_services.iter().any(|i| i == name) {
            return Err(anyhow!(
                "This VM is not configured to access the host service \
                    {name}. The service must be added to the VM configuration in \
                    the hostServices field."
            ))
            .or_service_specific_exception(-1);
        }
        let caller_secontext = crate::selinux::getprevcon().or_service_specific_exception(-1)?;
        crate::selinux::check_host_service_permission(
            &caller_secontext,
            &[name.to_string()],
            vm.requester_debug_pid,
            vm.requester_uid,
        )
        .with_log()
        .or_binder_exception(ExceptionCode::SECURITY)?;

        if let Some(p) = self.proxied_services.lock().unwrap().get(name) {
            return Ok(ServiceConnectionInfo::Vsock(p.clone()));
        }

        let info = crate::host_services::get_service_connection_info(name, cid)?;
        self.proxied_services.lock().unwrap().insert(name.to_string(), info.clone());
        Ok(ServiceConnectionInfo::Vsock(info.clone()))
    }
}

pub struct VirtualMachineService {
    pub(crate) vm_instance: Arc<VmInstance>,
    pub(crate) secretkeeper_status: secretkeeper::SecretkeeperStatus,
}

impl Interface for VirtualMachineService {}

impl I::IVirtualMachineService for VirtualMachineService {
    fn notifyPayloadStarted(&self) -> binder::Result<()> {
        let vm = &self.vm_instance;
        let cid = vm.cid;
        info!("VM with CID {cid} started payload");
        vm.update_payload_state(PayloadState::Started)
            .or_binder_exception(ExceptionCode::ILLEGAL_STATE)?;
        vm.callbacks.notify_payload_started(cid);

        let vm_start_timestamp = vm.vm_metric.lock().unwrap().start_timestamp;
        write_vm_booted_stats(vm.requester_uid as i32, &vm.name, vm_start_timestamp);
        Ok(())
    }

    fn notifyPayloadReady(&self) -> binder::Result<()> {
        let vm = &self.vm_instance;
        let cid = vm.cid;
        info!("VM with CID {cid} reported payload is ready");
        vm.update_payload_state(PayloadState::Ready)
            .or_binder_exception(ExceptionCode::ILLEGAL_STATE)?;
        vm.callbacks.notify_payload_ready(cid);
        Ok(())
    }

    fn notifyPayloadFinished(&self, exit_code: i32) -> binder::Result<()> {
        let vm = &self.vm_instance;
        let cid = vm.cid;
        info!("VM with CID {cid} finished payload");
        vm.update_payload_state(PayloadState::Finished)
            .or_binder_exception(ExceptionCode::ILLEGAL_STATE)?;
        vm.callbacks.notify_payload_finished(cid, exit_code);
        Ok(())
    }

    fn notifyError(&self, error_code: I::ErrorCode, message: &str) -> binder::Result<()> {
        let vm = &self.vm_instance;
        let cid = vm.cid;
        info!("VM with CID {cid} encountered an error: {error_code:?} message: {message}");
        vm.update_payload_state(PayloadState::Finished)
            .or_binder_exception(ExceptionCode::ILLEGAL_STATE)?;
        vm.callbacks.notify_error(cid, error_code, message);
        Ok(())
    }

    fn getSecretkeeper(&self) -> binder::Result<Strong<dyn I::ISecretkeeper>> {
        if !(self.secretkeeper_status.is_enabled() && secretkeeper::is_declared()) {
            return Err(StatusCode::NAME_NOT_FOUND)?;
        }
        let sk = binder::wait_for_interface(SECRETKEEPER_IDENTIFIER)?;
        Ok(I::BnSecretkeeper::new_binder(
            secretkeeper::SecretkeeperProxy(sk),
            BinderFeatures::default(),
        ))
    }

    fn requestAttestation(
        &self,
        csr: &[u8],
        test_mode: bool,
    ) -> binder::Result<Vec<I::Certificate>> {
        if let Some(service) = global_service() {
            let service: Strong<dyn I::IVirtualizationServiceInternal> = service;
            service.requestAttestation(csr, crate::get_calling_uid() as i32, test_mode)
        } else {
            Err(anyhow!("early VMs doesn't support requestAttestation"))
                .or_binder_exception(ExceptionCode::UNSUPPORTED_OPERATION)
        }
    }

    fn claimSecretkeeperEntry(&self, id: &[u8; 64]) -> binder::Result<()> {
        if let Some(service) = global_service() {
            let service: Strong<dyn I::IVirtualizationServiceInternal> = service;
            service.claimSecretkeeperEntry(id)
        } else {
            Err(anyhow!("early VMs doesn't support claimSecretkeeperEntry"))
                .or_binder_exception(ExceptionCode::UNSUPPORTED_OPERATION)
        }
    }

    fn getHostRpcProvider(&self) -> binder::Result<Strong<dyn IRpcProvider>> {
        Ok(BnRpcProvider::new_binder(
            HostRpcProvider {
                vm_instance: self.vm_instance.clone(),
                proxied_services: Default::default(),
            },
            BinderFeatures::default(),
        ))
    }

    fn registerGuestAgent(&self, port: i32) -> binder::Result<()> {
        let vm = &self.vm_instance;
        let cid = vm.cid;
        info!("VM with CID {cid} has registered guest agent on port {port}");
        vm.set_guest_agent(port);
        vm.callbacks.notify_guest_agent_registered(cid, port);
        // Tell virtualizationservice about USB devices this VM wants now -- crosvm's XHCI
        // emulation can't deliver port events until the guest XHCI driver has initialised
        // its event ring. Guest-agent registration is a reliable proxy for that.
        if !vm.usb_watch_specs.is_empty() {
            if let Some(service) = global_service() {
                let cid_i32 = cid.try_into().unwrap_or(-1);
                match service.registerUsbWatcher(cid_i32, Some(&vm.usb_watch_specs)) {
                    Ok(()) => {
                        info!("Registered USB watcher for cid={cid} specs={:?}", vm.usb_watch_specs)
                    }
                    Err(e) => warn!(
                        "registerUsbWatcher cid={cid} specs={:?} failed: {e}",
                        vm.usb_watch_specs
                    ),
                }
            }
        }
        Ok(())
    }

    fn getEncryptedStoreKEK(&self) -> binder::Result<Option<Strong<dyn I::IEncryptedStoreKEK>>> {
        let vm = &self.vm_instance;
        if let Some(encrypted_store_kek) = &vm.encrypted_store_kek {
            let kek_wrapper = I::BnEncryptedStoreKEK::new_binder(
                EncryptedStoreKEKWrapper::new(encrypted_store_kek),
                BinderFeatures::default(),
            );
            Ok(Some(kek_wrapper))
        } else {
            Ok(None)
        }
    }

    fn forwardAtom(&self, atom: &I::Atom) -> binder::Result<()> {
        let vm = &self.vm_instance;
        let Some(service) = global_service() else {
            return Err(anyhow!("early VMs don't support forwardAtom"))
                .or_binder_exception(ExceptionCode::UNSUPPORTED_OPERATION);
        };
        let service: Strong<dyn I::IVirtualizationServiceInternal> = service;
        service.forwardAtom(atom, vm.requester_uid.try_into().unwrap(), &vm.name)
    }
}

// Unfortunately it looks like we can't pass the IEncryptedStoreKEK object all the way to
// microdroid_manager, as calling functions on it fails with the "Cannot send binder from unrelated
// binder RPC session" error. Hence we create another IEncryptedStoreKEK that wraps the original
// one, and pass the wrapper to the microdroid_manager.
struct EncryptedStoreKEKWrapper {
    wrapped_kek: Strong<dyn I::IEncryptedStoreKEK>,
}

impl EncryptedStoreKEKWrapper {
    fn new(kek: &Strong<dyn I::IEncryptedStoreKEK>) -> Self {
        Self { wrapped_kek: kek.clone() }
    }
}

impl Interface for EncryptedStoreKEKWrapper {}

impl I::IEncryptedStoreKEK for EncryptedStoreKEKWrapper {
    fn getKEK(&self) -> binder::Result<Option<Vec<u8>>> {
        self.wrapped_kek.getKEK()
    }

    fn onKEKCreated(&self, kek: &[u8]) -> binder::Result<()> {
        self.wrapped_kek.onKEKCreated(kek)
    }
}

impl VirtualMachineService {
    pub fn new_binder(
        vm_instance: Arc<VmInstance>,
        secretkeeper_status: secretkeeper::SecretkeeperStatus,
    ) -> Strong<dyn I::IVirtualMachineService> {
        I::BnVirtualMachineService::new_binder(
            VirtualMachineService { vm_instance, secretkeeper_status },
            BinderFeatures::default(),
        )
    }
}
