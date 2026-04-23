// Copyright 2022, The Android Open Source Project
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

//! This module handles the interaction with virtual machine payload service.

use android_system_virtualization_payload::aidl::android::system::virtualization::payload::{
    IVmPayloadService::AttestationResult::AttestationResult, IVmPayloadService::IVmPayloadService,
    IVmPayloadService::VM_PAYLOAD_SERVICE_SOCKET_NAME,
    IVmUserStorageStateCallback::BnVmUserStorageStateCallback,
    IVmUserStorageStateCallback::IVmUserStorageStateCallback, UserStorageState::UserStorageState,
};
use anyhow::{bail, ensure, Context, Result};
use binder::{
    unstable_api::{new_spibinder, AIBinder},
    ExceptionCode, Strong,
};
use bssl_crypto::{ec::P256, ecdsa};
use log::{debug, error, info, LevelFilter};
use nix::unistd;
use rpcbinder::{FileDescriptorTransportMode, RpcServer, RpcSession};
use std::cmp::min;
use std::convert::Infallible;
use std::ffi::{CStr, CString};
use std::fmt::Debug;
use std::os::raw::{c_char, c_void};
use std::ptr::{self, NonNull};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, LazyLock, Mutex,
};
use vm_payload_status_bindgen::AVmAccessRollbackProtectedSecretStatus::{
    AVMACCESSROLLBACKPROTECTEDSECRETSTATUS_ACCESS_FAILED,
    AVMACCESSROLLBACKPROTECTEDSECRETSTATUS_BAD_SIZE,
    AVMACCESSROLLBACKPROTECTEDSECRETSTATUS_ENTRY_NOT_FOUND,
};
use vm_payload_status_bindgen::AVmAttestationStatus;
use vm_payload_status_bindgen::AVmMountEncryptedAssetsStatus::{
    self, AVMMOUNTENCRYPTEDASSETSSTATUS_ILLEGAL_ARGUMENT,
    AVMMOUNTENCRYPTEDASSETSSTATUS_INTERNAL_ERROR, AVMMOUNTENCRYPTEDASSETSSTATUS_OK,
};
use vm_payload_status_bindgen::AVmPayload_UserStorageStateCallback;
use vm_payload_status_bindgen::AVmUserStorageState::{
    AVMUSERSTORAGESTATE_LOCKING, AVMUSERSTORAGESTATE_UNLOCKED,
};

/// Maximum size of an ECDSA signature for EC P-256 key is 72 bytes.
const MAX_ECDSA_P256_SIGNATURE_SIZE: usize = 72;
const RP_DATA_SIZE: usize = 32;

static PAYLOAD_CONNECTION: Mutex<Option<Strong<dyn IVmPayloadService>>> = Mutex::new(None);

static ALREADY_NOTIFIED: AtomicBool = AtomicBool::new(false);

/// Return a connection to the payload service in Microdroid Manager. Uses the existing connection
/// if there is one, otherwise attempts to create a new one.
fn get_vm_payload_service() -> Result<Strong<dyn IVmPayloadService>> {
    let mut connection = PAYLOAD_CONNECTION.lock().unwrap();
    if let Some(strong) = &*connection {
        Ok(strong.clone())
    } else {
        let session = RpcSession::new();
        session.set_file_descriptor_transport_mode(FileDescriptorTransportMode::Unix);
        // Support callbacks from microdroid manager
        session.set_max_incoming_threads(1);
        let new_connection: Strong<dyn IVmPayloadService> = session
            .setup_unix_domain_client(VM_PAYLOAD_SERVICE_SOCKET_NAME)
            .context(format!("Failed to connect to service: {VM_PAYLOAD_SERVICE_SOCKET_NAME}"))?;
        *connection = Some(new_connection.clone());
        Ok(new_connection)
    }
}

/// Make sure our logging goes to logcat. It is harmless to call this more than once.
fn initialize_logging() {
    android_logger::init_once(
        android_logger::Config::default().with_tag("vm_payload").with_max_level(LevelFilter::Info),
    );
}

/// In many cases clients can't do anything useful if API calls fail, and the failure
/// generally indicates that the VM is exiting or otherwise doomed. So rather than
/// returning a non-actionable error indication we just log the problem and abort
/// the process.
fn unwrap_or_abort<T, E: Debug>(result: Result<T, E>) -> T {
    result.unwrap_or_else(|e| {
        let msg = format!("{e:?}");
        error!("{msg}");
        panic!("{msg}")
    })
}

/// Notifies the host that the payload is ready.
/// Panics on failure.
#[unsafe(no_mangle)]
pub extern "C" fn AVmPayload_notifyPayloadReady() {
    initialize_logging();

    if !ALREADY_NOTIFIED.swap(true, Ordering::Relaxed) {
        unwrap_or_abort(try_notify_payload_ready());

        info!("Registered payload ready notification");
    }
}

/// Notifies the host that the payload is ready.
/// Returns a `Result` containing error information if failed.
fn try_notify_payload_ready() -> Result<()> {
    get_vm_payload_service()?.notifyPayloadReady().context("Cannot notify payload ready")
}

/// Runs a binder RPC server, serving the supplied binder service implementation on the unix
/// domain socket.
///
/// The current thread joins the binder thread pool to handle incoming messages.
/// This function never returns.
///
/// Panics on error (including unexpected server exit).
///
/// # Safety
///
/// * `name` must be a valid, null-terminated C string.
/// * `service` must be a non-null pointer to an `AIBinder` representing the service to be hosted.
/// * If present, the `on_ready` callback must be a valid function pointer, which will be called at
///   most once, while this function is executing, with the `param` parameter.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AVmPayload_runUnixDomainRpcServer(
    name: *const c_char,
    service: *mut AIBinder,
    on_ready: Option<unsafe extern "C" fn(param: *mut c_void)>,
    param: *mut c_void,
) -> ! {
    initialize_logging();

    // SAFETY: try_run_unix_domain_server has the same requirements as this function
    unsafe { try_run_unix_domain_server(name, service, on_ready, param) }
}

/// # Safety: Same as `AVmPayload_runUnixDomainRpcServer`.
unsafe fn try_run_unix_domain_server(
    name: *const c_char,
    service: *mut AIBinder,
    on_ready: Option<unsafe extern "C" fn(param: *mut c_void)>,
    param: *mut c_void,
) -> ! {
    // SAFETY: AIBinder returned has correct reference count, and the ownership can
    // safely be taken by new_spibinder.
    let service = unsafe { new_spibinder(service) };
    if let Some(service) = service {
        // SAFETY: The caller guarantees that `name` is a valid C string.
        let socket_name = unsafe { CStr::from_ptr(name) };
        let socket_name =
            unwrap_or_abort(socket_name.to_str().context("Socket name is not valid UTF-8"));
        let vm_payload_service = unwrap_or_abort(get_vm_payload_service());
        let socket_fd = unwrap_or_abort(
            vm_payload_service
                .createUnixDomainSocket(socket_name)
                .context(format!("Failed to create unix domain socket for {socket_name}")),
        );
        match RpcServer::new_bound_socket(service, socket_fd.into()) {
            Ok(server) => {
                if let Some(on_ready) = on_ready {
                    // SAFETY: We're calling the callback with the parameter specified within the
                    // allowed lifetime.
                    unsafe { on_ready(param) };
                }
                server.join();
                panic!("RpcServer unexpectedly terminated");
            }
            Err(err) => {
                panic!("Failed to start RpcServer: {:?}", err);
            }
        }
    } else {
        panic!("Failed to convert the given service from AIBinder to SpIBinder.");
    }
}

/// Runs a binder RPC server, serving the supplied binder service implementation on the given vsock
/// port.
///
/// If and when the server is ready for connections (it is listening on the port), `on_ready` is
/// called to allow appropriate action to be taken - e.g. to notify clients that they may now
/// attempt to connect.
///
/// The current thread joins the binder thread pool to handle incoming messages.
/// This function never returns.
///
/// Panics on error (including unexpected server exit).
///
/// # Safety
///
/// If present, the `on_ready` callback must be a valid function pointer, which will be called at
/// most once, while this function is executing, with the `param` parameter.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AVmPayload_runVsockRpcServer(
    service: *mut AIBinder,
    port: u32,
    on_ready: Option<unsafe extern "C" fn(param: *mut c_void)>,
    param: *mut c_void,
) -> Infallible {
    initialize_logging();

    // SAFETY: try_run_vsock_server has the same requirements as this function
    unwrap_or_abort(unsafe { try_run_vsock_server(service, port, on_ready, param) })
}

/// # Safety: Same as `AVmPayload_runVsockRpcServer`.
unsafe fn try_run_vsock_server(
    service: *mut AIBinder,
    port: u32,
    on_ready: Option<unsafe extern "C" fn(param: *mut c_void)>,
    param: *mut c_void,
) -> Result<Infallible> {
    // SAFETY: AIBinder returned has correct reference count, and the ownership can
    // safely be taken by new_spibinder.
    let service = unsafe { new_spibinder(service) };
    if let Some(service) = service {
        match RpcServer::new_vsock(service, libc::VMADDR_CID_HOST, port) {
            Ok((server, _)) => {
                if let Some(on_ready) = on_ready {
                    // SAFETY: We're calling the callback with the parameter specified within the
                    // allowed lifetime.
                    unsafe { on_ready(param) };
                }
                server.join();
                bail!("RpcServer unexpectedly terminated");
            }
            Err(err) => {
                bail!("Failed to start RpcServer: {:?}", err);
            }
        }
    } else {
        bail!("Failed to convert the given service from AIBinder to SpIBinder.");
    }
}

/// Get a secret that is uniquely bound to this VM instance.
/// Panics on failure.
///
/// # Safety
///
/// Behavior is undefined if any of the following conditions are violated:
///
/// * `identifier` must be [valid] for reads of `identifier_size` bytes.
/// * `secret` must be [valid] for writes of `size` bytes.
///
/// [valid]: ptr#safety
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AVmPayload_getVmInstanceSecret(
    identifier: *const u8,
    identifier_size: usize,
    secret: *mut u8,
    size: usize,
) {
    initialize_logging();

    // SAFETY: See the requirements on `identifier` above.
    let identifier = unsafe { std::slice::from_raw_parts(identifier, identifier_size) };
    let vm_secret = unwrap_or_abort(try_get_vm_instance_secret(identifier, size));

    // SAFETY: See the requirements on `secret` above; `vm_secret` is known to have length `size`,
    // and cannot overlap `secret` because we just allocated it.
    unsafe {
        ptr::copy_nonoverlapping(vm_secret.as_ptr(), secret, size);
    }
}

fn try_get_vm_instance_secret(identifier: &[u8], size: usize) -> Result<Vec<u8>> {
    let vm_secret = get_vm_payload_service()?
        .getVmInstanceSecret(identifier, i32::try_from(size)?)
        .context("Cannot get VM instance secret")?;
    ensure!(
        vm_secret.len() == size,
        "Returned secret has {} bytes, expected {}",
        vm_secret.len(),
        size
    );
    Ok(vm_secret)
}

/// Get the VM's attestation chain.
/// Panics on failure.
///
/// # Safety
///
/// Behavior is undefined if any of the following conditions are violated:
///
/// * `data` must be [valid] for writes of `size` bytes, if size > 0.
///
/// [valid]: ptr#safety
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AVmPayload_getDiceAttestationChain(data: *mut u8, size: usize) -> usize {
    initialize_logging();

    let chain = unwrap_or_abort(try_get_dice_attestation_chain());
    if size != 0 {
        // SAFETY: See the requirements on `data` above. The number of bytes copied doesn't exceed
        // the length of either buffer, and `chain` cannot overlap `data` because we just allocated
        // it. We allow data to be null, which is never valid, but only if size == 0 which is
        // checked above.
        unsafe { ptr::copy_nonoverlapping(chain.as_ptr(), data, std::cmp::min(chain.len(), size)) };
    }
    chain.len()
}

fn try_get_dice_attestation_chain() -> Result<Vec<u8>> {
    get_vm_payload_service()?.getDiceAttestationChain().context("Cannot get attestation chain")
}

/// Get the VM's attestation CDI.
/// Panics on failure.
///
/// # Safety
///
/// Behavior is undefined if any of the following conditions are violated:
///
/// * `data` must be [valid] for writes of `size` bytes, if size > 0.
///
/// [valid]: ptr#safety
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AVmPayload_getDiceAttestationCdi(data: *mut u8, size: usize) -> usize {
    initialize_logging();

    let cdi = unwrap_or_abort(try_get_dice_attestation_cdi());
    if size != 0 {
        // SAFETY: See the requirements on `data` above. The number of bytes copied doesn't exceed
        // the length of either buffer, and `cdi` cannot overlap `data` because we just allocated
        // it. We allow data to be null, which is never valid, but only if size == 0 which is
        // checked above.
        unsafe { ptr::copy_nonoverlapping(cdi.as_ptr(), data, std::cmp::min(cdi.len(), size)) };
    }
    cdi.len()
}

fn try_get_dice_attestation_cdi() -> Result<Vec<u8>> {
    get_vm_payload_service()?.getDiceAttestationCdi().context("Cannot get attestation CDI")
}

/// Requests the remote attestation of the client VM.
///
/// The challenge will be included in the certificate chain in the attestation result,
/// serving as proof of the freshness of the result.
///
/// # Safety
///
/// Behavior is undefined if any of the following conditions are violated:
///
/// * `challenge` must be [valid] for reads of `challenge_size` bytes.
///
/// [valid]: ptr#safety
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AVmPayload_requestAttestation(
    challenge: *const u8,
    challenge_size: usize,
    res: &mut *mut AttestationResult,
) -> AVmAttestationStatus {
    // SAFETY: The caller guarantees that `challenge` is valid for reads and `res` is valid
    // for writes.
    unsafe {
        request_attestation(
            challenge,
            challenge_size,
            false, // test_mode
            res,
        )
    }
}

/// Requests the remote attestation of the client VM for testing.
///
/// # Safety
///
/// Behavior is undefined if any of the following conditions are violated:
///
/// * `challenge` must be [valid] for reads of `challenge_size` bytes.
///
/// [valid]: ptr#safety
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AVmPayload_requestAttestationForTesting(
    challenge: *const u8,
    challenge_size: usize,
    res: &mut *mut AttestationResult,
) -> AVmAttestationStatus {
    // SAFETY: The caller guarantees that `challenge` is valid for reads and `res` is valid
    // for writes.
    unsafe {
        request_attestation(
            challenge,
            challenge_size,
            true, // test_mode
            res,
        )
    }
}

/// Requests the remote attestation of the client VM.
///
/// # Safety
///
/// Behavior is undefined if any of the following conditions are violated:
///
/// * `challenge` must be [valid] for reads of `challenge_size` bytes.
///
/// [valid]: ptr#safety
unsafe fn request_attestation(
    challenge: *const u8,
    challenge_size: usize,
    test_mode: bool,
    res: &mut *mut AttestationResult,
) -> AVmAttestationStatus {
    initialize_logging();
    const MAX_CHALLENGE_SIZE: usize = 64;
    if challenge_size > MAX_CHALLENGE_SIZE {
        return AVmAttestationStatus::ATTESTATION_ERROR_INVALID_CHALLENGE;
    }
    let challenge = if challenge_size == 0 {
        &[]
    } else {
        // SAFETY: The caller guarantees that `challenge` is valid for reads of
        // `challenge_size` bytes and `challenge_size` is not zero.
        unsafe { std::slice::from_raw_parts(challenge, challenge_size) }
    };
    let service = unwrap_or_abort(get_vm_payload_service());
    match service.requestAttestation(challenge, test_mode) {
        Ok(attestation_res) => {
            *res = Box::into_raw(Box::new(attestation_res));
            AVmAttestationStatus::ATTESTATION_OK
        }
        Err(e) => {
            error!("Remote attestation failed: {e:?}");
            binder_status_to_attestation_status(e)
        }
    }
}

fn binder_status_to_attestation_status(status: binder::Status) -> AVmAttestationStatus {
    match status.exception_code() {
        ExceptionCode::UNSUPPORTED_OPERATION => AVmAttestationStatus::ATTESTATION_ERROR_UNSUPPORTED,
        _ => AVmAttestationStatus::ATTESTATION_ERROR_ATTESTATION_FAILED,
    }
}

/// Converts the return value from `AVmPayload_requestAttestation` to a text string
/// representing the error code.
#[unsafe(no_mangle)]
pub extern "C" fn AVmAttestationStatus_toString(status: AVmAttestationStatus) -> *const c_char {
    let message = match status {
        AVmAttestationStatus::ATTESTATION_OK => c"The remote attestation completes successfully.",
        AVmAttestationStatus::ATTESTATION_ERROR_INVALID_CHALLENGE => {
            c"The challenge size is not between 0 and 64."
        }
        AVmAttestationStatus::ATTESTATION_ERROR_ATTESTATION_FAILED => {
            c"Failed to attest the VM. Please retry at a later time."
        }
        AVmAttestationStatus::ATTESTATION_ERROR_UNSUPPORTED => {
            c"Remote attestation is not supported in the current environment."
        }
    };
    message.as_ptr()
}

/// Reads the DER-encoded ECPrivateKey structure specified in [RFC 5915 s3] for the
/// EC P-256 private key from the provided attestation result.
///
/// # Safety
///
/// Behavior is undefined if any of the following conditions are violated:
///
/// * `data` must be [valid] for writes of `size` bytes, if size > 0.
/// * The region of memory beginning at `data` with `size` bytes must not overlap with the region of
///   memory `res` points to.
///
/// [valid]: ptr#safety
/// [RFC 5915 s3]: https://datatracker.ietf.org/doc/html/rfc5915#section-3
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AVmAttestationResult_getPrivateKey(
    res: &AttestationResult,
    data: *mut u8,
    size: usize,
) -> usize {
    let private_key = &res.privateKey;
    if size != 0 {
        let data = NonNull::new(data).expect("data must not be null when size > 0");
        // SAFETY: See the requirements on `data` above. The number of bytes copied doesn't exceed
        // the length of either buffer, and the caller ensures that `private_key` cannot overlap
        // `data`. We allow data to be null, which is never valid, but only if size == 0
        // which is checked above.
        unsafe {
            ptr::copy_nonoverlapping(
                private_key.as_ptr(),
                data.as_ptr(),
                std::cmp::min(private_key.len(), size),
            )
        };
    }
    private_key.len()
}

/// Signs the given message using ECDSA P-256, the message is first hashed with SHA-256 and
/// then it is signed with the attested EC P-256 private key in the attestation result.
///
/// # Safety
///
/// Behavior is undefined if any of the following conditions are violated:
///
/// * `message` must be [valid] for reads of `message_size` bytes.
/// * `data` must be [valid] for writes of `size` bytes, if size > 0.
/// * The region of memory beginning at `data` with `size` bytes must not overlap with the region of
///   memory `res` or `message` point to.
///
///
/// [valid]: ptr#safety
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AVmAttestationResult_sign(
    res: &AttestationResult,
    message: *const u8,
    message_size: usize,
    data: *mut u8,
    size: usize,
) -> usize {
    // A DER-encoded ECDSA signature can have varying sizes even with the same EC Key and message,
    // due to the encoding of the random values r and s that are part of the signature.
    if size == 0 {
        return MAX_ECDSA_P256_SIGNATURE_SIZE;
    }
    if message_size == 0 {
        panic!("Message to be signed must not be empty.")
    }
    // SAFETY: See the requirements on `message` above.
    let message = unsafe { std::slice::from_raw_parts(message, message_size) };
    let key = unwrap_or_abort(
        ecdsa::PrivateKey::<P256>::from_der_ec_private_key(&res.privateKey)
            .context("invalid private key"),
    );
    let signature = key.sign(message);
    let data = NonNull::new(data).expect("data must not be null when size > 0");
    // SAFETY: See the requirements on `data` above. The number of bytes copied doesn't exceed
    // the length of either buffer, and the caller ensures that `signature` cannot overlap
    // `data`. We allow data to be null, which is never valid, but only if size == 0
    // which is checked above.
    unsafe {
        ptr::copy_nonoverlapping(
            signature.as_ptr(),
            data.as_ptr(),
            usize::min(signature.len(), size),
        )
    };
    if size < signature.len() {
        // If the buffer is too small, return the maximum size of the signature to allow the caller
        // to allocate a buffer large enough to call this function again.
        MAX_ECDSA_P256_SIGNATURE_SIZE
    } else {
        signature.len()
    }
}

/// Gets the number of certificates in the certificate chain.
#[unsafe(no_mangle)]
pub extern "C" fn AVmAttestationResult_getCertificateCount(res: &AttestationResult) -> usize {
    res.certificateChain.len()
}

/// Retrieves the certificate at the given `index` from the certificate chain in the provided
/// attestation result.
///
/// # Safety
///
/// Behavior is undefined if any of the following conditions are violated:
///
/// * `data` must be [valid] for writes of `size` bytes, if size > 0.
/// * `index` must be within the range of [0, number of certificates). The number of certificates
///   can be obtained with `AVmAttestationResult_getCertificateCount`.
/// * The region of memory beginning at `data` with `size` bytes must not overlap with the region of
///   memory `res` points to.
///
/// [valid]: ptr#safety
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AVmAttestationResult_getCertificateAt(
    res: &AttestationResult,
    index: usize,
    data: *mut u8,
    size: usize,
) -> usize {
    let certificate =
        &res.certificateChain.get(index).expect("The index is out of bounds.").encodedCertificate;
    if size != 0 {
        let data = NonNull::new(data).expect("data must not be null when size > 0");
        // SAFETY: See the requirements on `data` above. The number of bytes copied doesn't exceed
        // the length of either buffer, and the caller ensures that `certificate` cannot overlap
        // `data`. We allow data to be null, which is never valid, but only if size == 0
        // which is checked above.
        unsafe {
            ptr::copy_nonoverlapping(
                certificate.as_ptr(),
                data.as_ptr(),
                std::cmp::min(certificate.len(), size),
            )
        };
    }
    certificate.len()
}

/// Frees all the data owned by given attestation result and result itself.
///
/// # Safety
///
/// Behavior is undefined if any of the following conditions are violated:
///
/// * `res` must point to a valid `AttestationResult` and has not been freed before.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AVmAttestationResult_free(res: *mut AttestationResult) {
    if !res.is_null() {
        // SAFETY: The result is only freed once is ensured by the caller.
        let res = unsafe { Box::from_raw(res) };
        drop(res)
    }
}

/// Gets the path to the APK contents.
#[unsafe(no_mangle)]
pub extern "C" fn AVmPayload_getApkContentsPath() -> *const c_char {
    initialize_logging();

    let uid = unistd::getuid().as_raw() as i64;
    let path =
        unwrap_or_abort(try_get_apk_contents_path(uid).context("Failed to get APK contents path"));
    let cstr =
        unwrap_or_abort(CString::new(path).context("Failed to create CString, path has null byte"));
    cstr.into_raw()
}

fn try_get_apk_contents_path(uid: i64) -> Result<String> {
    get_vm_payload_service()?.getApkContentsPath(uid).context("Failed to get APK contents path")
}

/// Gets the path to the payload's encrypted storage.
#[unsafe(no_mangle)]
pub extern "C" fn AVmPayload_getEncryptedStoragePath() -> *const c_char {
    initialize_logging();

    let uid = unistd::getuid().as_raw() as i64;
    let path = match try_get_encrypted_storage_path(uid) {
        Ok(path) => {
            if path.is_empty() {
                error!("Encrypted storage path is not initialized");
                return ptr::null();
            }
            path
        }
        Err(e) => {
            error!("Failed to get encrypted storage path: {e:?}");
            return ptr::null();
        }
    };

    let cstr =
        unwrap_or_abort(CString::new(path).context("Failed to create CString, path has nul byte"));
    cstr.into_raw()
}

fn try_get_encrypted_storage_path(uid: i64) -> Result<String> {
    get_vm_payload_service()?
        .getEncryptedStoragePath(uid)
        .context("Failed to get encrypted storage path")
}

/// Gets the path to the payload's per-user encrypted storage.
#[unsafe(no_mangle)]
pub extern "C" fn AVmPayload_getPerUserEncryptedStoragePath(user_id: i64) -> *const c_char {
    initialize_logging();

    let uid = unistd::getuid().as_raw() as i64;
    let path = match try_get_per_user_encrypted_storage_path(uid, user_id) {
        Ok(path) => {
            if path.is_empty() {
                error!("Per-user encrypted storage path is not initialized");
                return ptr::null();
            }
            path
        }
        Err(e) => {
            error!("Failed to get per-user encrypted storage path: {e:?}");
            return ptr::null();
        }
    };

    let cstr =
        unwrap_or_abort(CString::new(path).context("Failed to create CString, path has nul byte"));
    cstr.into_raw()
}

fn try_get_per_user_encrypted_storage_path(uid: i64, user_id: i64) -> Result<String> {
    get_vm_payload_service()?
        .getPerUserEncryptedStoragePath(uid, user_id)
        .context("Failed to get per-user encrypted storage path")
}

struct WrappedUserStorageStateCallback {
    callback: AVmPayload_UserStorageStateCallback,
    context: *mut c_void,
}

// SAFETY: Allow a void pointer to be sent across threads should be safe.
// The void pointer is provided by the caller of `setUserStorageStateCallback`
// and it is the caller's responsibility to make it thread safe.
unsafe impl Send for WrappedUserStorageStateCallback {}

// SAFETY: Allow a void pointer to be sent across threads should be safe.
// The void pointer is provided by the caller of `setUserStorageStateCallback`
// and it is the caller's responsibility to make it thread safe.
unsafe impl Sync for WrappedUserStorageStateCallback {}

struct UserStorageStateCallbackWrapper {
    wrapped_callback: Arc<Mutex<Option<WrappedUserStorageStateCallback>>>,
}

impl binder::Interface for UserStorageStateCallbackWrapper {}

impl IVmUserStorageStateCallback for UserStorageStateCallbackWrapper {
    fn onUserStorageStateChanged(
        &self,
        user_id: i64,
        state: UserStorageState,
    ) -> binder::Result<()> {
        let wrapped_callback_guard = self.wrapped_callback.lock().unwrap();
        if let Some(wrapped_callback) = &*wrapped_callback_guard {
            if let Some(callback) = wrapped_callback.callback {
                let c_state = match state {
                    UserStorageState::UNLOCKED => AVMUSERSTORAGESTATE_UNLOCKED,
                    UserStorageState::LOCKING => AVMUSERSTORAGESTATE_LOCKING,
                    _ => {
                        error!("Unknown UserStorageState: {:?}", state);
                        return Ok(());
                    }
                };
                // SAFETY: The caller of `setUserStorageStateCallback` guarantees that `context` and
                // `callback` are valid as long as the callback is active.
                // Callback is invoked under the same mutex that is used in
                // `setUserStorageStateCallback` to replace callback, which guarantees that
                // callback is not freed until it is finished.
                unsafe {
                    callback(user_id, c_state, wrapped_callback.context);
                }
            }
        }
        Ok(())
    }
}

static CURRENT_CALLBACK: LazyLock<Arc<Mutex<Option<WrappedUserStorageStateCallback>>>> =
    LazyLock::new(|| Arc::new(Mutex::new(None)));
static CALLBACK_BINDER: LazyLock<Strong<dyn IVmUserStorageStateCallback>> = LazyLock::new(|| {
    BnVmUserStorageStateCallback::new_binder(
        UserStorageStateCallbackWrapper { wrapped_callback: CURRENT_CALLBACK.clone() },
        binder::BinderFeatures::default(),
    )
});

/// Sets a callback to be notified of per-user encrypted storage state changes.
/// Setting a new callback replaces the old one. Passing NULL unregisters the callback.
///
/// Caller should ensure that context is not freed until callback is unregistered or replaced.
/// Callback and context are locked from being changed during callback execution, so calling
/// this function from the callback itself may result in deadlock.
///
/// # Safety
///
/// * `callback` must be a valid function pointer or NULL.
/// * `context` must be valid as long as the callback is active (until overwritten or unregistered).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AVmPayload_setUserStorageStateCallback(
    callback: AVmPayload_UserStorageStateCallback,
    context: *mut c_void,
) {
    initialize_logging();
    unwrap_or_abort(try_set_user_storage_state_callback(callback, context));
}

fn try_set_user_storage_state_callback(
    callback: AVmPayload_UserStorageStateCallback,
    context: *mut c_void,
) -> Result<()> {
    if callback.is_some() {
        get_vm_payload_service()?
            .setUserStorageStateCallback(None)
            .context("Failed to unregister previous user storage state callback")?;

        let mut current_callback = CURRENT_CALLBACK.lock().unwrap();
        *current_callback = Some(WrappedUserStorageStateCallback { callback, context });
        drop(current_callback);

        return get_vm_payload_service()?
            .setUserStorageStateCallback(Some(&CALLBACK_BINDER))
            .context("Failed to set user storage state callback");
    } else {
        let mut current_callback = CURRENT_CALLBACK.lock().unwrap();
        *current_callback = None;
        drop(current_callback);

        return get_vm_payload_service()?
            .setUserStorageStateCallback(None)
            .context("Failed to unregister user storage state callback");
    }
}

/// Writes up to n bytes from buffer starting at `buf`, on behalf of the payload, to rollback
/// detectable storage and return the number of bytes written or appropriate (negative) status.
/// For this implementation, the backing storage is Secretkeeper HAL, which allows storing & reading
/// of 32 bytes secret!
///
/// # Safety
///
/// Behavior is undefined if any of the following conditions are violated:
///
/// * `buf` must be [valid] for reads of n bytes.
///
/// [valid]: ptr#safety
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AVmPayload_writeRollbackProtectedSecret(buf: *const u8, n: usize) -> i32 {
    initialize_logging();
    if n < RP_DATA_SIZE {
        error!(
            "Requested writing {n} bytes, while Secretkeeper supports only {RP_DATA_SIZE} bytes"
        );
        return AVMACCESSROLLBACKPROTECTEDSECRETSTATUS_BAD_SIZE as i32;
    }
    // Safety: See the requirements on `buf` above and we just checked that n >= RP_DATA_SIZE.
    let buf = unsafe { std::slice::from_raw_parts(buf, RP_DATA_SIZE) };
    match try_writing_payload_rollback_protected_data(buf.try_into().unwrap()) {
        Ok(()) => RP_DATA_SIZE as i32,
        Err(e) => {
            error!("Failed to write rollback protected data: {e:?}");
            AVMACCESSROLLBACKPROTECTEDSECRETSTATUS_ACCESS_FAILED as i32
        }
    }
}

/// Read up to n bytes of payload's data in rollback detectable storage into `buf`.
/// For this implementation, the backing storage is Secretkeeper HAL, which allows storing & reading
/// of 32 bytes secret!
///
/// # Safety
///
/// Behavior is undefined if any of the following conditions are violated:
///
/// * `buf` must be [valid] for writes of n bytes.
///
/// [valid]: ptr#safety
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AVmPayload_readRollbackProtectedSecret(buf: *mut u8, n: usize) -> i32 {
    initialize_logging();
    match try_read_rollback_protected_data() {
        Err(e) => {
            error!("Failed to read rollback protected data: {e:?}");
            AVMACCESSROLLBACKPROTECTEDSECRETSTATUS_ACCESS_FAILED as i32
        }
        Ok(stored_data) => {
            if let Some(stored_data) = stored_data {
                // SAFETY: See the requirements on `buf` above; `stored_data` is known to have
                // length `RP_DATA_SIZE`, and cannot overlap `data` because we just allocated
                // it.
                unsafe {
                    ptr::copy_nonoverlapping(stored_data.as_ptr(), buf, min(n, RP_DATA_SIZE));
                }
                RP_DATA_SIZE as i32
            } else {
                debug!("No relevant entry found in Secretkeeper");
                AVMACCESSROLLBACKPROTECTEDSECRETSTATUS_ENTRY_NOT_FOUND as i32
            }
        }
    }
}

fn try_writing_payload_rollback_protected_data(data: &[u8; RP_DATA_SIZE]) -> Result<()> {
    get_vm_payload_service()?
        .writePayloadRpData(data)
        .context("Failed to write payload rollback protected data")?;
    Ok(())
}

fn try_read_rollback_protected_data() -> Result<Option<[u8; RP_DATA_SIZE]>> {
    let rp = get_vm_payload_service()?
        .readPayloadRpData()
        .context("Failed to read rollback protected data")?;
    Ok(rp)
}

/// Checks whether the VM instance is new - i.e., if this is the first run of an instance.
///
/// Panics on error (including unexpected server exit).
#[unsafe(no_mangle)]
pub extern "C" fn AVmPayload_isNewInstance() -> bool {
    unwrap_or_abort(try_is_new_instance())
}

fn try_is_new_instance() -> Result<bool> {
    get_vm_payload_service()?.isNewInstance().context("Cannot determine if the instance is new")
}

/// Mounts an encrypted partition from the given image path with the specified parameters.
///
/// On success, the absolute path of the mount point is written to `mount_point_out`.
/// Returns the status of the mount operation.
///
/// # Safety
///
/// Behavior is undefined if any of the following conditions are violated:
///
/// * `image_path`, `fs_type`, and `cipher` must be valid, null-terminated C strings.
/// * `key` must be valid for reads of `key_size` bytes.
/// * `mount_point_out` must be valid for writes of `mount_point_out_size` bytes.
/// * The memory regions for `key` and `mount_point_out` must not overlap with each other or with
///   the strings pointed to by `image_path`, `fs_type`, and `cipher`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn AVmPayload_mountEncryptedAssets(
    image_path: *const c_char,
    fs_type: *const c_char,
    cipher: *const c_char,
    key: *const u8,
    key_size: usize,
    sector_size: i32,
    mount_point_out: *mut c_char,
    mount_point_out_size: usize,
) -> AVmMountEncryptedAssetsStatus {
    initialize_logging();

    // SAFETY: The caller guarantees that `image_path` is a valid C string.
    let image_path = unwrap_or_abort(unsafe { CStr::from_ptr(image_path).to_str() });

    // SAFETY: The caller guarantees that `fs_type` is a valid C string.
    let fs_type = unwrap_or_abort(unsafe { CStr::from_ptr(fs_type).to_str() });

    // SAFETY: The caller guarantees that `cipher` is a valid C string.
    let cipher = unwrap_or_abort(unsafe { CStr::from_ptr(cipher).to_str() });

    // SAFETY: The caller guarantees that `key` is valid for reads of `key_size` bytes.
    let key = unsafe { std::slice::from_raw_parts(key, key_size) };

    info!(
        "Mounting encrypted assets: \
            image_path={:?}, fs_type={:?}, cipher={:?}, key_size={:?}, sector_size={:?}",
        image_path, fs_type, cipher, key_size, sector_size
    );

    let service = match get_vm_payload_service() {
        Ok(s) => s,
        Err(e) => {
            error!("Failed to connect VM payload service: {:?}", e);
            return AVMMOUNTENCRYPTEDASSETSSTATUS_INTERNAL_ERROR;
        }
    };

    match service.mountEncryptedAssets(image_path, fs_type, cipher, key, sector_size) {
        Ok(mount_point) => {
            info!("Mounted encrypted partition at: {:?}", mount_point);

            let mount_point_c = match CString::new(mount_point) {
                Ok(cstr) => cstr,
                Err(e) => {
                    error!("Failed to convert mount point to C string: {:?}", e);
                    return AVMMOUNTENCRYPTEDASSETSSTATUS_INTERNAL_ERROR;
                }
            };

            let mount_point_bytes = mount_point_c.as_bytes_with_nul();
            if mount_point_bytes.len() > mount_point_out_size {
                error!(
                    "Mount point output buffer is too short: need {} bytes, got {} bytes",
                    mount_point_bytes.len(),
                    mount_point_out_size
                );
                return AVMMOUNTENCRYPTEDASSETSSTATUS_ILLEGAL_ARGUMENT;
            }

            // SAFETY: The caller guarantees that `mount_point_out` is valid for writes of
            // `mount_point_bytes.len()` bytes, and we just checked it is large enough above.
            unsafe {
                ptr::copy_nonoverlapping(
                    mount_point_bytes.as_ptr().cast::<c_char>(),
                    mount_point_out,
                    mount_point_bytes.len(),
                );
            }
        }
        Err(e) => {
            error!("Failed to mount encrypted partition: {:?}", e);
            return match e.exception_code() {
                ExceptionCode::ILLEGAL_ARGUMENT => AVMMOUNTENCRYPTEDASSETSSTATUS_ILLEGAL_ARGUMENT,
                ExceptionCode::SERVICE_SPECIFIC => AVMMOUNTENCRYPTEDASSETSSTATUS_INTERNAL_ERROR,
                _ => {
                    error!("Unexpected exception code: {:?}", e.exception_code());
                    AVMMOUNTENCRYPTEDASSETSSTATUS_INTERNAL_ERROR
                }
            };
        }
    }

    AVMMOUNTENCRYPTEDASSETSSTATUS_OK
}
