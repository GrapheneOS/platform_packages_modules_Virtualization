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

//! JNI bridge for SFTP client integration in Terminal app.
//!
//! Utilizes a single, globally shared `OnceLock`-managed Tokio multithreaded `Runtime` to run all
//! async operations. Methods are safe to run concurrently across different threads.
//!
//! Once [nativeInit] is called with a raw socket file descriptor, this library assumes full
//! ownership of the file descriptor. It is guaranteed to close the socket under all conditions
//! (successful startup, failure during handshake, or timeout).
//!
//! Successful connection creates a heap-allocated `SftpState` struct. The raw pointer is returned
//! to Java. When receiving the pointer back from Java on close, the heap-allocated `SftpState`
//! struct should also be deallocated.

use futures::stream::StreamExt;
use jni::JNIEnv;
use jni::objects::{JClass, JObject, JString};
use jni::sys::{jbyteArray, jint, jlong};
use openssh_sftp_client::{Sftp, SftpOptions};
use std::os::fd::{FromRawFd, OwnedFd};
use std::sync::{Arc, OnceLock};
use tokio::io::AsyncWriteExt;
use tokio::net::UnixStream;
use tokio::runtime::Runtime;

// The following lints are allowed for the FlatBuffer compiler (flatc) auto-generated code,
// which is included at build time. We cannot modify the generated code, so style, clippy,
// and toolchain-compatibility warnings/errors are silenced here.
#[allow(warnings)]
#[allow(clippy::all)]
#[allow(unsafe_op_in_unsafe_fn)]
#[allow(mismatched_lifetime_syntaxes)]
mod file_info_generated {
    include!(concat!(env!("OUT_DIR"), "/file_info_generated.rs"));
}
use file_info_generated::com::android::virtualization::terminal as fb;
#[allow(dead_code)]
struct SftpState {
    sftp: Sftp,
}

#[derive(Debug)]
enum SftpClientError {
    Sftp(openssh_sftp_client::Error),
    Security(String),
}

impl std::fmt::Display for SftpClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SftpClientError::Sftp(e) => write!(f, "SFTP error: {}", e),
            SftpClientError::Security(msg) => write!(f, "SecurityException: {}", msg),
        }
    }
}

impl std::error::Error for SftpClientError {}

impl From<openssh_sftp_client::Error> for SftpClientError {
    fn from(e: openssh_sftp_client::Error) -> Self {
        SftpClientError::Sftp(e)
    }
}

fn get_runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .thread_name("sftp-worker")
            .enable_all()
            .build()
            .expect("Failed to build Tokio multi-threaded runtime")
    })
}

fn throw_io_exception(env: &mut JNIEnv, msg: String) {
    if let Err(e) = env.throw_new("java/io/IOException", msg) {
        log::error!("Failed to throw IOException: {:?}", e);
    }
}

/// Helper to extract the native state, path string, and Tokio runtime.
///
/// # Safety
/// * `ptr` must be a valid, non-null pointer pointing to an initialized `SftpState` that is valid
///   for reads.
/// * The caller must ensure that the memory pointed to by `ptr` remains allocated and is not
///   concurrently freed (e.g., by a concurrent call to `nativeClose`) during this execution.
fn setup_jni_context(
    env: &mut JNIEnv<'_>,
    ptr: jlong,
    path: &JString<'_>,
) -> Option<(&'static SftpState, String, &'static Runtime)> {
    if ptr == 0 {
        throw_io_exception(env, "Null native pointer".to_string());
        return None;
    }
    let raw = ptr as *const SftpState;
    // SAFETY: The caller guarantees `ptr` points to an initialized `SftpState` valid for reads
    // (complying with the function's safety preconditions).
    let state = unsafe { &*raw };

    let path_str: String = match env.get_string(path) {
        Ok(s) => s.into(),
        Err(e) => {
            throw_io_exception(env, format!("Invalid path string: {:?}", e));
            return None;
        }
    };

    let runtime = get_runtime();

    Some((state, path_str, runtime))
}

fn handle_jni_result(
    env: &mut JNIEnv<'_>,
    result: Result<Vec<u8>, SftpClientError>,
    op_name: &str,
) -> jbyteArray {
    match result {
        Ok(bytes) => match env.byte_array_from_slice(&bytes) {
            Ok(arr) => arr.into_raw(),
            Err(e) => {
                throw_io_exception(
                    env,
                    format!("Failed to create JNI byte array for {}: {:?}", op_name, e),
                );
                std::ptr::null_mut()
            }
        },
        Err(e) => {
            log::error!("Failed to {}: {:?}", op_name, e);
            match e {
                SftpClientError::Security(msg) => {
                    let _ = env.throw_new("java/lang/SecurityException", msg);
                }
                _ => {
                    throw_io_exception(env, format!("Failed to {}: {}", op_name, e));
                }
            }
            std::ptr::null_mut()
        }
    }
}

fn init_logger() {
    android_logger::init_once(
        android_logger::Config::default()
            .with_tag("avf_sftp_client_jni")
            .with_max_level(log::LevelFilter::Info),
    );
}

/// Initializes the SFTP client by detaching the file descriptor from the provided
/// ParcelFileDescriptor and performing the token-based handshake.
#[no_mangle]
pub extern "system" fn Java_com_android_virtualization_terminal_SftpClient_nativeInit(
    mut env: JNIEnv,
    _class: JClass,
    pfd: JObject,
    token: JString,
) -> jlong {
    init_logger();
    log::info!("Initializing SFTP client");

    let token_str: String = match env.get_string(&token) {
        Ok(s) => s.into(),
        Err(e) => {
            log::error!("Failed to get token string from JNI: {:?}", e);
            throw_io_exception(&mut env, format!("Failed to get token string: {:?}", e));
            return 0;
        }
    };

    // Detach FD from Java ParcelFileDescriptor
    let fd = match env.call_method(&pfd, "detachFd", "()I", &[]) {
        Ok(val) => match val.i() {
            Ok(fd) => fd,
            Err(e) => {
                log::error!("Failed to convert JValue to Int: {:?}", e);
                throw_io_exception(&mut env, format!("Failed to convert JValue to Int: {:?}", e));
                return 0;
            }
        },
        Err(e) => {
            log::error!("Failed to call detachFd: {:?}", e);
            throw_io_exception(&mut env, format!("Failed to call detachFd: {:?}", e));
            return 0;
        }
    };

    if fd < 0 {
        log::error!("Invalid file descriptor returned from detachFd: {}", fd);
        throw_io_exception(&mut env, format!("Invalid file descriptor: {}", fd));
        return 0;
    }

    // SAFETY: We have verified that `fd` is a valid, open file descriptor newly detached
    // from the Java ParcelFileDescriptor, transferring exclusive ownership to us.
    let owned_fd = unsafe { OwnedFd::from_raw_fd(fd) };

    // Convert to std::os::unix::net::UnixStream
    //
    // NOTE on Address Family Mapping:
    // Although `owned_fd` is an AF_VSOCK socket (not AF_UNIX), we wrap it in Rust's standard
    // `UnixStream`. On Linux, both Unix domain sockets and vsock sockets are stream-oriented
    // and compatible with standard socket read/write operations.
    //
    // Since Rust and Tokio do not provide a native `VsockStream` in their standard library,
    // wrapping the raw vsock FD in `UnixStream` is a pragmatic, zero-boilerplate way to
    // register the socket with Tokio's epoll-based reactor, enabling high-performance async I/O.
    let std_stream = std::os::unix::net::UnixStream::from(owned_fd);

    if let Err(e) = std_stream.set_nonblocking(true) {
        log::error!("Failed to set non-blocking: {:?}", e);
        throw_io_exception(&mut env, format!("Failed to set non-blocking: {:?}", e));
        return 0; // std_stream is dropped and closed here
    }

    let runtime = get_runtime();

    enum InitError {
        Io(std::io::Error),
        Sftp(openssh_sftp_client::Error),
        Timeout(tokio::time::error::Elapsed),
    }

    let sftp = runtime.block_on(async {
        let stream = match UnixStream::from_std(std_stream) {
            Ok(s) => s,
            Err(e) => return Err(InitError::Io(e)),
        };

        let (reader, mut writer) = stream.into_split();

        let handshake_future = async {
            let token_bytes = format!("{}\n", token_str);
            writer.write_all(token_bytes.as_bytes()).await?;
            writer.flush().await?;
            Sftp::new(writer, reader, SftpOptions::default()).await
        };

        match tokio::time::timeout(std::time::Duration::from_secs(5), handshake_future).await {
            Ok(Ok(s)) => Ok(s),
            Ok(Err(e)) => Err(InitError::Sftp(e)),
            Err(e) => Err(InitError::Timeout(e)),
        }
    });

    match sftp {
        Ok(s) => {
            log::info!("SFTP client connected successfully");
            let state = Arc::new(SftpState { sftp: s });
            Arc::into_raw(state) as jlong
        }
        Err(InitError::Io(e)) => {
            log::error!("Failed to create Tokio UnixStream: {:?}", e);
            throw_io_exception(&mut env, format!("Failed to create Tokio UnixStream: {:?}", e));
            0
        }
        Err(InitError::Sftp(e)) => {
            log::error!("Failed to create SFTP client during handshake: {:?}", e);
            throw_io_exception(
                &mut env,
                format!("Failed to create SFTP client during handshake: {:?}", e),
            );
            0
        }
        Err(InitError::Timeout(_)) => {
            log::error!("SFTP client handshake timed out after 5 seconds");
            throw_io_exception(&mut env, "SFTP client handshake timed out".to_string());
            0
        }
    }
}

/// Closes the SFTP client and releases all associated native resources.
///
/// # Safety
/// * `ptr` must be a valid pointer pointing to an initialized `SftpState` that is valid for reads.
/// * `ptr` must have been originally allocated by `nativeInit` (as a raw `Arc<SftpState>` pointer)
///   because this function reconstructs the `Arc` to drop and deallocate it.
/// * This function must only be called **once** per pointer to prevent a double-free of the `Arc`.
/// * The caller must ensure no other threads are concurrently invoking JNI methods with this
///   pointer when it is closed.
#[no_mangle]
pub extern "system" fn Java_com_android_virtualization_terminal_SftpClient_nativeClose(
    _env: JNIEnv,
    _class: JClass,
    ptr: jlong,
) {
    if ptr != 0 {
        log::info!("Closing SFTP client (ptr={})", ptr);
        // SAFETY: Reconstructs the Arc from the raw pointer to decrement the reference count
        // and deallocate it if it was the last reference. Safe because the caller guarantees
        // `ptr` was originally allocated as an Arc by `nativeInit` and this is called only once.
        unsafe {
            let _state = Arc::from_raw(ptr as *const SftpState);
        }
    }
}

async fn canonicalize_and_validate_path(
    fs: &mut openssh_sftp_client::fs::Fs,
    path: &str,
) -> Result<std::path::PathBuf, SftpClientError> {
    let canonical = fs.canonicalize(path).await?;
    let home_dir = std::path::Path::new("/home/droid");
    if !canonical.starts_with(home_dir) {
        return Err(SftpClientError::Security(format!(
            "Path traversal attempt detected via symlink: {}",
            canonical.display()
        )));
    }
    Ok(canonical)
}
/// Lists the contents of the directory at the given path, returning a serialized FileInfoList
/// FlatBuffer byte array.
///
/// # Safety
/// * `ptr` must be a valid, non-null pointer pointing to an initialized `SftpState` that is valid
///   for reads.
#[no_mangle]
pub extern "system" fn Java_com_android_virtualization_terminal_SftpClient_nativeListDir(
    mut env: JNIEnv,
    _class: JClass,
    ptr: jlong,
    path: JString,
) -> jbyteArray {
    let (state, path_str, runtime) = match setup_jni_context(&mut env, ptr, &path) {
        Some(ctx) => ctx,
        None => return std::ptr::null_mut(),
    };

    let result = runtime.block_on(async {
        let sftp = &state.sftp;
        let mut fs = sftp.fs();

        // Resolve and validate the path using our helper
        let canonical = canonicalize_and_validate_path(&mut fs, &path_str).await?;

        let entries = fs.open_dir(canonical).await?.read_dir();
        tokio::pin!(entries);

        let mut builder = flatbuffers::FlatBufferBuilder::with_capacity(1024);
        let mut file_info_offsets = Vec::new();

        while let Some(entry) = entries.next().await {
            let entry = entry.map_err(openssh_sftp_client::Error::from)?;
            let filename = entry.filename().to_string_lossy().into_owned();

            // Skip "." and ".." to keep the listing clean for DocumentsProvider
            if filename == "." || filename == ".." {
                continue;
            }

            let metadata = entry.metadata();
            let size = metadata.len().unwrap_or(0);
            let is_dir = metadata.file_type().map(|t| t.is_dir()).unwrap_or(false);
            // Modified time might be None in some SFTP servers, default to 0
            let last_modified = metadata.modified().map(|t| t.into_raw() as u64).unwrap_or(0);

            let name_offset = builder.create_string(&filename);
            let file_info = fb::FileInfo::create(
                &mut builder,
                &fb::FileInfoArgs { name: Some(name_offset), size, is_dir, last_modified },
            );
            file_info_offsets.push(file_info);
        }

        let entries_offset = builder.create_vector(&file_info_offsets);
        let list_offset = fb::FileInfoList::create(
            &mut builder,
            &fb::FileInfoListArgs { entries: Some(entries_offset) },
        );

        builder.finish(list_offset, None);
        Ok::<Vec<u8>, SftpClientError>(builder.finished_data().to_vec())
    });

    handle_jni_result(&mut env, result, "list directory")
}

/// Stats the file at the given path, returning a serialized FileInfo FlatBuffer byte array.
///
/// # Safety
/// * `ptr` must be a valid, non-null pointer pointing to an initialized `SftpState` that is valid
///   for reads.
#[no_mangle]
pub extern "system" fn Java_com_android_virtualization_terminal_SftpClient_nativeStat(
    mut env: JNIEnv,
    _class: JClass,
    ptr: jlong,
    path: JString,
) -> jbyteArray {
    let (state, path_str, runtime) = match setup_jni_context(&mut env, ptr, &path) {
        Some(ctx) => ctx,
        None => return std::ptr::null_mut(),
    };

    let result = runtime.block_on(async {
        let sftp = &state.sftp;
        let mut fs = sftp.fs();

        // Resolve and validate the path using our helper
        let canonical = canonicalize_and_validate_path(&mut fs, &path_str).await?;

        let metadata = fs.metadata(canonical).await?;
        let size = metadata.len().unwrap_or(0);
        let is_dir = metadata.file_type().map(|t| t.is_dir()).unwrap_or(false);
        let last_modified = metadata.modified().map(|t| t.into_raw() as u64).unwrap_or(0);

        // Extract the filename from the path
        let filename = std::path::Path::new(&path_str)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();

        let mut builder = flatbuffers::FlatBufferBuilder::with_capacity(1024);
        let name_offset = builder.create_string(&filename);
        let file_info = fb::FileInfo::create(
            &mut builder,
            &fb::FileInfoArgs { name: Some(name_offset), size, is_dir, last_modified },
        );
        builder.finish(file_info, None);
        Ok::<Vec<u8>, SftpClientError>(builder.finished_data().to_vec())
    });

    // Guard: Intercept and handle the special 'NoSuchFile' case locally
    if let Err(SftpClientError::Sftp(openssh_sftp_client::error::Error::SftpError(
        openssh_sftp_client::error::SftpErrorKind::NoSuchFile,
        _,
    ))) = &result
    {
        return std::ptr::null_mut(); // Return null quietly, bypassing the helper
    }

    handle_jni_result(&mut env, result, "stat file")
}

/// Temporarily reconstructs the Arc<SftpState> from the raw JNI pointer, performs a safe
/// clone for async usage, and converts the original Arc back into a raw pointer to preserve
/// Java's ownership.
///
/// # Safety
/// * `ptr` must be a valid, non-null pointer pointing to an initialized `SftpState` that is valid
///   for reads.
/// * `ptr` must have been originally allocated by `nativeInit` (as a raw `Arc<SftpState>` pointer)
///   because this function temporarily reconstructs the `Arc` to perform a safe clone.
unsafe fn clone_sftp_state(ptr: jlong) -> Arc<SftpState> {
    let raw = ptr as *const SftpState;
    // SAFETY: Reconstructs the `Arc` to perform a safe clone and immediately leaks the original
    // back to preserve Java's ownership. Safe because the caller guarantees `ptr` was originally
    // allocated as an Arc by `nativeInit` (complying with the safety preconditions).
    unsafe {
        let original = Arc::from_raw(raw);
        let cloned = original.clone();
        let _ = Arc::into_raw(original); // Leak back to Java to preserve ownership
        cloned
    }
}

/// Validates the raw file descriptor and wraps it in an OwnedFd.
/// Throws a Java IOException and returns None if the file descriptor is invalid.
fn validate_and_wrap_fd(env: &mut JNIEnv, fd: jint) -> Option<OwnedFd> {
    if fd < 0 {
        throw_io_exception(env, format!("Invalid file descriptor: {}", fd));
        None
    } else {
        // SAFETY: The caller (Kotlin) must guarantee that `fd` is a valid, open file descriptor
        // and that exclusive ownership has been transferred to us (e.g. by calling detachFd()).
        unsafe { Some(OwnedFd::from_raw_fd(fd)) }
    }
}

/// Synchronously validates the path and opens the remote file, throwing appropriate Java exceptions
/// on failure. On success, spawns a background Tokio task to read the file into the pipe PFD.
///
/// # Safety
/// * `ptr` must be a valid, non-null pointer pointing to an initialized `SftpState` that is valid
///   for reads.
/// * `ptr` must have been originally allocated by `nativeInit` (as a raw `Arc<SftpState>` pointer)
///   because this function internally clones the `Arc` for asynchronous background streaming.
/// * `fd` must be a valid, open file descriptor.
/// * The caller must transfer exclusive ownership of `fd` to this function (e.g., by calling
///   `detachFd()` in Java/Kotlin). The caller must not close or use `fd` after this call.
#[no_mangle]
pub extern "system" fn Java_com_android_virtualization_terminal_SftpClient_nativeReadFile(
    mut env: JNIEnv,
    _this: JObject,
    ptr: jlong,
    path: JString,
    fd: jint,
) {
    let owned_fd = match validate_and_wrap_fd(&mut env, fd) {
        Some(fd) => fd,
        None => return,
    };

    let (_state, path_str, runtime) = match setup_jni_context(&mut env, ptr, &path) {
        Some(ctx) => ctx,
        None => return,
    };

    // SAFETY: The caller guarantees `ptr` was originally allocated as an Arc by `nativeInit`
    // (complying with the function's safety preconditions), which is required to safely clone the
    // state.
    let state_arc = unsafe { clone_sftp_state(ptr) };

    // Synchronously validate and open the file on the JNI thread with a 5s timeout
    let sftp_file = match runtime.block_on(async {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            let mut fs = state_arc.sftp.fs();
            let canonical = canonicalize_and_validate_path(&mut fs, &path_str).await?;
            state_arc.sftp.open(canonical).await.map_err(SftpClientError::from)
        })
        .await
    }) {
        Ok(Ok(file)) => file,
        Ok(Err(e)) => {
            log::error!("Failed to validate/open file: {:?}", e);
            // Map SFTP/Security errors to appropriate Java Exceptions
            match e {
                SftpClientError::Security(msg) => {
                    let _ = env.throw_new("java/lang/SecurityException", msg);
                }
                SftpClientError::Sftp(openssh_sftp_client::error::Error::SftpError(
                    openssh_sftp_client::error::SftpErrorKind::NoSuchFile,
                    _,
                )) => {
                    let _ = env.throw_new(
                        "java/io/FileNotFoundException",
                        format!("File not found: {}", path_str),
                    );
                }
                _ => {
                    throw_io_exception(&mut env, format!("Failed to open file: {}", e));
                }
            }
            return; // owned_fd drops and closes automatically!
        }
        Err(_) => {
            log::error!("Timeout opening remote file");
            throw_io_exception(&mut env, "Timeout opening remote file".to_string());
            return;
        }
    };

    // Spawn the async copy task on the Tokio multi-threaded runtime
    runtime.spawn(async move {
        // Keep state_arc alive by moving it into the task
        let _keep_alive = state_arc;

        // Wrap the SFTP file in TokioCompatFile (AsyncRead) and pin it inside the task
        let compat_file = openssh_sftp_client::file::TokioCompatFile::new(sftp_file);
        tokio::pin!(compat_file);

        let mut dest = tokio::fs::File::from_std(std::fs::File::from(owned_fd));

        // Stream using tokio::io::copy
        match tokio::io::copy(&mut compat_file, &mut dest).await {
            Ok(bytes) => {
                log::info!("Successfully read {} bytes", bytes);
            }
            Err(e) => {
                if e.kind() == std::io::ErrorKind::BrokenPipe {
                    log::info!("Reading pipe closed by reader: {:?}", e);
                } else {
                    log::error!("Error reading file: {:?}", e);
                }
            }
        }
    });
}
