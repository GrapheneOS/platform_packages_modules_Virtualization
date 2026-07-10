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

//! Smoltcp-based transparent proxy for Android Virtualization Framework.

use std::net::Ipv4Addr;

use anyhow::Result;
use clap::Parser;
use smoltcp::wire::EthernetAddress;

mod proxy_manager;
mod smoltcp_device;
mod worker;

#[derive(Parser, Debug)]
struct Args {
    /// Socket path for vhost-user connection
    #[arg(short, long, default_value = "/data/local/tmp/smol-usernet.sock")]
    socket_path: String,

    /// Client MAC address in hex format (e.g., 01:23:45:67:89:ab)
    #[arg(short, long, default_value = "02:00:00:00:00:01")]
    client_mac: String,

    /// Router IP address
    #[arg(long)]
    router_ip: String,

    /// Router MAC address in hex format (e.g., 01:23:45:67:89:ab)
    #[arg(long, default_value = "02:00:00:00:00:02")]
    router_mac: String,

    /// Prefix length
    #[arg(long, default_value = "32")]
    prefix_len: u8,
}

struct RouterConfig {
    router_ip: Ipv4Addr,
    prefix_len: u8,
    router_mac: EthernetAddress,
}

fn main() -> Result<()> {
    env_logger::init();

    let args = Args::parse();
    let client_mac: EthernetAddress =
        args.client_mac.parse().map_err(|_| anyhow::anyhow!("Invalid client mac address"))?;

    // Start proxy manager
    let router_config = RouterConfig {
        router_ip: args.router_ip.parse()?,
        prefix_len: args.prefix_len,
        router_mac: args
            .router_mac
            .parse()
            .map_err(|_| anyhow::anyhow!("Invalid router mac address"))?,
    };
    let proxy_manager = proxy_manager::ProxyManager::new(client_mac, router_config)?;

    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(async move {
        tokio::spawn(async move {
            proxy_manager.run(args.socket_path).await.expect("ProxyManager::run failed: {:#}");
        })
        .await
        .expect("ProxyManager::run task cancelled: {:#}");
    });

    Ok(())
}
