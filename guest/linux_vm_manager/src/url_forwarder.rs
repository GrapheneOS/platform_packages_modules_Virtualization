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

//! URL forwarder server implementation for linux_vm_manager.

use anyhow::{Context, Result};
use debian_aidl_interface::{
    aidl::com::android::virtualization::debian::aidl::IVmUrlCallback::IVmUrlCallback,
    binder::Strong,
};
use log::{error, info};
use std::fs::{self, Permissions};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::net::{UnixListener, UnixStream};
use tokio::time::timeout;

/// Path to the Unix Domain Socket for URL forwarding.
pub const SOCKET_PATH: &str = "/run/url_forwarder/url_forwarder.sock";

/// 8000 octets is recommended per RFC 9110, https://www.rfc-editor.org/rfc/rfc9110.html
pub const MAX_URL_LENGTH: usize = 8000;

/// Runs as a server, setting up a UDS for clients (like socat) to write URLs to.
pub async fn run_server(service: Strong<dyn IVmUrlCallback>) -> Result<()> {
    info!("Starting integrated url_forwarder server...");

    let socket_path = Path::new(SOCKET_PATH);
    if let Some(parent) = socket_path.parent() {
        if !parent.exists() {
            fs::create_dir_all(parent).context("Failed to create socket directory")?;
            fs::set_permissions(parent, Permissions::from_mode(0o755))
                .context("Failed to set directory permissions")?;
        }
    }

    if socket_path.exists() {
        fs::remove_file(socket_path).context("Failed to remove stale socket file")?;
    }

    let listener = UnixListener::bind(socket_path).context("Failed to bind UDS")?;

    // Set permissions to allow any guest user to write to the socket.
    fs::set_permissions(socket_path, Permissions::from_mode(0o666))
        .context("Failed to set socket permissions")?;

    info!("Listening for URLs on {}", SOCKET_PATH);

    loop {
        match listener.accept().await {
            Ok((mut stream, _addr)) => {
                let service_clone = service.clone();
                tokio::spawn(async move {
                    if let Err(e) = handle_client_url(&mut stream, service_clone).await {
                        error!("Error handling URL forwarding request: {:?}", e);
                    }
                });
            }
            Err(e) => {
                error!("Failed to accept connection on url_forwarder socket: {:?}", e);
            }
        }
    }
}

async fn handle_client_url(
    stream: &mut UnixStream,
    service: Strong<dyn IVmUrlCallback>,
) -> Result<()> {
    let mut url = String::new();
    timeout(Duration::from_secs(1), async {
        stream.take((MAX_URL_LENGTH + 1) as u64).read_to_string(&mut url).await
    })
    .await
    .context("Timeout reading URL from socket")?
    .context("Failed to read URL from socket")?;

    if url.len() > MAX_URL_LENGTH {
        error!("Received URL exceeding limit of {} bytes, ignoring.", MAX_URL_LENGTH);
        return Ok(());
    }

    let url = url.trim();
    if url.is_empty() {
        info!("Ignoring empty URL forwarding request");
        return Ok(());
    }

    info!("Forwarding URL to host: {}", url);
    service.openUrl(url).context("Failed to call openUrl on host")?;

    Ok(())
}
