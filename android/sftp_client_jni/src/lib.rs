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

use jni::JNIEnv;
use jni::objects::{JClass, JObject, JString};
use jni::sys::jlong;
use openssh_sftp_client::{Sftp, SftpOptions};
use std::os::fd::{FromRawFd, OwnedFd};
use std::sync::{Arc, OnceLock};
use tokio::io::AsyncWriteExt;
use tokio::net::UnixStream;
use tokio::runtime::Runtime;

#[allow(dead_code)]
struct SftpState {
    sftp: Sftp,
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
