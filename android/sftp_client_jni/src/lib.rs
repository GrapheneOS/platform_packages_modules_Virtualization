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
use jni::sys::{jbyteArray, jlong};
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

fn get_runtime() -> Result<&'static Runtime, std::io::Error> {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    if let Some(r) = RUNTIME.get() {
        return Ok(r);
    }
    let r = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
    let _ = RUNTIME.set(r);
    Ok(RUNTIME.get().unwrap())
}

fn throw_io_exception(env: &mut JNIEnv, msg: String) {
    if let Err(e) = env.throw_new("java/io/IOException", msg) {
        log::error!("Failed to throw IOException: {:?}", e);
    }
}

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
    // SAFETY: The pointer was generated using Arc::into_raw in nativeInit.
    let state = unsafe { &*raw };

    let path_str: String = match env.get_string(path) {
        Ok(s) => s.into(),
        Err(e) => {
            throw_io_exception(env, format!("Invalid path string: {:?}", e));
            return None;
        }
    };

    let runtime = match get_runtime() {
        Ok(r) => r,
        Err(e) => {
            log::error!("Failed to get Tokio runtime: {:?}", e);
            throw_io_exception(env, format!("Failed to get Tokio runtime: {:?}", e));
            return None;
        }
    };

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

    let runtime = match get_runtime() {
        Ok(r) => r,
        Err(e) => {
            log::error!("Failed to create Tokio runtime: {:?}", e);
            throw_io_exception(&mut env, format!("Failed to create Tokio runtime: {:?}", e));
            return 0; // std_stream is dropped and closed here
        }
    };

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
#[no_mangle]
pub extern "system" fn Java_com_android_virtualization_terminal_SftpClient_nativeClose(
    _env: JNIEnv,
    _class: JClass,
    ptr: jlong,
) {
    if ptr != 0 {
        log::info!("Closing SFTP client (ptr={})", ptr);
        // SAFETY: The pointer was generated using Arc::into_raw in nativeInit.
        // Reconstruct the Arc and let it drop.
        unsafe {
            let _state = Arc::from_raw(ptr as *const SftpState);
            // _state is dropped here, which decrements the Arc reference count.
            // If this was the last reference, SftpState will be dropped, closing the connection.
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
