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

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::Result;
use log::{debug, error, info, warn};
use smoltcp::iface::{Config, Interface, SocketSet};
use smoltcp::time::Instant;
use smoltcp::wire::{
    EthernetAddress, HardwareAddress, IpCidr, IpProtocol, IpVersion, Ipv4Packet, Ipv4Repr,
};
use tokio::sync::mpsc;
use vm_memory::GuestAddressSpace;
use vmm_sys_util::eventfd::EventFd;

use crate::RouterConfig;
use crate::smoltcp_device::SmoltcpPhyDevice;
use crate::worker::icmp::{
    ICMP_MAX_PACKET_SIZE, IcmpKey, IcmpPayload, IcmpTask, IcmpWorker, IcmpWorkerTask,
};
use crate::worker::vhost::{VhostTask, VhostWorker, VhostWorkerTask, VirtioNetFrame};

pub const IPV4_DEFAULT_HOP_LIMIT: u8 = 64;
pub const RAW_SOCKET_BUFFER_CAPACITY: usize = 64;
pub const MAX_CONCURRENT_WORKERS: usize = 256;

/// The management task the ProxyManager receives from its workers.
pub enum ManageTask {
    /// A task from the vhost worker.
    Vhost(VhostTask),
    /// A task from an ICMP worker.
    Icmp(IcmpTask),
}

impl From<VhostTask> for ManageTask {
    fn from(task: VhostTask) -> Self {
        Self::Vhost(task)
    }
}

impl From<IcmpTask> for ManageTask {
    fn from(task: IcmpTask) -> Self {
        Self::Icmp(task)
    }
}

pub struct ProxyManager {
    manage_task_rx: mpsc::UnboundedReceiver<ManageTask>,
    manage_task_tx: mpsc::UnboundedSender<ManageTask>,
    vhost_worker: Option<VhostWorker>,
    vhost_user_worker_tx: mpsc::UnboundedSender<VhostWorkerTask>,
    worker_task_event_fd: Arc<EventFd>,
    device: SmoltcpPhyDevice,
    /// iface address and routing shall follow host's default network.
    iface: Interface,
    sockets: SocketSet<'static>,
    icmp_workers: HashMap<IcmpKey, mpsc::Sender<IcmpWorkerTask>>,
    raw_icmp_socket_handle: smoltcp::iface::SocketHandle,
}

impl ProxyManager {
    pub fn new(client_mac: EthernetAddress, router_config: RouterConfig) -> Result<Self> {
        let (manage_task_tx, manage_task_rx) = mpsc::unbounded_channel();
        let (vhost_user_worker_tx, vhost_user_worker_rx) = mpsc::unbounded_channel();

        let worker_task_event_fd = Arc::new(EventFd::new(0)?);

        let vhost_worker =
            VhostWorker::new(client_mac, manage_task_tx.clone(), vhost_user_worker_rx);

        let config = Config::new(HardwareAddress::Ethernet(router_config.router_mac));

        let mut device =
            SmoltcpPhyDevice::new(vhost_user_worker_tx.clone(), worker_task_event_fd.clone());
        let mut iface = Interface::new(config, &mut device, Instant::now());
        let mut sockets = SocketSet::new(vec![]);

        let mut push_result = Ok(());
        iface.update_ip_addrs(|ip_addrs| {
            if let Err(cidr) =
                ip_addrs.push(IpCidr::new(router_config.router_ip.into(), router_config.prefix_len))
            {
                push_result = Err(anyhow::anyhow!(
                    "Failed to add IP address {:?} to interface: list is full",
                    cidr
                ));
            }
        });
        push_result?;
        iface.routes_mut().add_default_ipv4_route(router_config.router_ip)?;
        iface.set_any_ip(true);

        let rx_buffer = smoltcp::socket::raw::PacketBuffer::new(
            vec![smoltcp::socket::raw::PacketMetadata::EMPTY; RAW_SOCKET_BUFFER_CAPACITY],
            vec![0; ICMP_MAX_PACKET_SIZE * RAW_SOCKET_BUFFER_CAPACITY],
        );
        let tx_buffer = smoltcp::socket::raw::PacketBuffer::new(
            vec![smoltcp::socket::raw::PacketMetadata::EMPTY; RAW_SOCKET_BUFFER_CAPACITY],
            vec![0; ICMP_MAX_PACKET_SIZE * RAW_SOCKET_BUFFER_CAPACITY],
        );
        let raw_icmp_socket = smoltcp::socket::raw::Socket::new(
            Some(IpVersion::Ipv4),
            Some(IpProtocol::Icmp),
            rx_buffer,
            tx_buffer,
        );
        let raw_icmp_socket_handle = sockets.add(raw_icmp_socket);

        let manager = Self {
            manage_task_rx,
            manage_task_tx,
            vhost_worker: Some(vhost_worker),
            vhost_user_worker_tx,
            worker_task_event_fd: worker_task_event_fd.clone(),
            device,
            iface,
            sockets,
            icmp_workers: HashMap::new(),
            raw_icmp_socket_handle,
        };

        Ok(manager)
    }

    /// Start the ProxyManager event loop.
    pub async fn run(mut self, socket_path: String) -> Result<()> {
        if let Some(vhost_worker) = self.vhost_worker.take() {
            vhost_worker.start(socket_path, self.worker_task_event_fd.clone())?;
        } else {
            error!("ProxyManager::run called more than once!");
            return Ok(());
        }
        info!("ProxyManager loop starting");
        loop {
            if !self.run_once().await? {
                break;
            }
        }
        Ok(())
    }

    /// Run one iteration of the ProxyManager event loop.
    async fn run_once(&mut self) -> Result<bool> {
        let mut delay = self.iface.poll_delay(Instant::now(), &self.sockets);

        // If we have no guest RX buffers but want to transmit, do not spin
        if self.device.inbound_destinations_empty() {
            delay = None;
        } else if delay.is_none() {
            delay = Some(smoltcp::time::Duration::from_millis(10));
        }

        let mut sleep_fut = std::pin::pin!(async {
            if let Some(d) = delay {
                tokio::time::sleep(tokio::time::Duration::from_millis(d.total_millis())).await;
            } else {
                std::future::pending::<()>().await;
            }
        });

        tokio::select! {
            _ = &mut sleep_fut => {}
            task_opt = self.manage_task_rx.recv() => {
                match task_opt {
                    Some(task) => {
                        self.handle_manage_task(task).await?;
                        while let Ok(msg) = self.manage_task_rx.try_recv() {
                            self.handle_manage_task(msg).await?;
                        }
                    }
                    None => {
                        info!("ManageTask channel closed");
                        return Ok(false);
                    }
                }
            }
        }

        // After handling events, poll the smoltcp interface
        let timestamp = Instant::now();
        let _ = self.iface.poll(timestamp, &mut self.device, &mut self.sockets);
        self.process_raw_icmp_socket()?;
        Ok(true)
    }

    async fn handle_manage_task(&mut self, task: ManageTask) -> Result<()> {
        match task {
            ManageTask::Vhost(t) => self.handle_vhost_task(t).await,
            ManageTask::Icmp(IcmpTask::Inbound { src_ip, guest_ip, payload }) => {
                debug!(
                    "Received IcmpTask::Inbound from {} to {} len {}",
                    src_ip,
                    guest_ip,
                    payload.data.len()
                );
                let socket = self
                    .sockets
                    .get_mut::<smoltcp::socket::raw::Socket>(self.raw_icmp_socket_handle);
                if !socket.can_send() {
                    warn!("Dropping ICMP echo request from {}: buffer full", src_ip);
                    return Ok(());
                }
                let ipv4_repr = Ipv4Repr {
                    src_addr: src_ip,
                    dst_addr: guest_ip,
                    next_header: IpProtocol::Icmp,
                    payload_len: payload.data.len(),
                    hop_limit: payload.hop_limit,
                };

                if let Ok(send_buffer) = socket.send(ipv4_repr.buffer_len() + payload.data.len()) {
                    let mut ip_packet = Ipv4Packet::new_unchecked(send_buffer);
                    ipv4_repr.emit(
                        &mut ip_packet,
                        &smoltcp::phy::Device::capabilities(&self.device).checksum,
                    );

                    // Copy the ICMP payload
                    ip_packet.payload_mut()[..payload.data.len()].copy_from_slice(&payload.data);
                } else {
                    warn!("Dropping ICMP echo request from {}: send failed", src_ip);
                }
                Ok(())
            }
            ManageTask::Icmp(IcmpTask::Exit { key }) => {
                debug!("IcmpWorker for ident {} exited", key.ident);
                self.icmp_workers.remove(&key);
                Ok(())
            }
        }
    }

    async fn handle_vhost_task(&mut self, task: VhostTask) -> Result<()> {
        match task {
            VhostTask::UpdateMemory(mem) => {
                debug!("Guest memory map updated.");
                self.device.set_guest_memory(mem);
            }
            VhostTask::TxFrameAvailable { head_index, descriptors } => {
                let Some(mem_atomic) = self.device.get_guest_memory() else {
                    anyhow::bail!("Received TxFrameAvailable but guest_memory is not set");
                };
                let mem = mem_atomic.memory();
                match VirtioNetFrame::from_guest(&mem, &descriptors) {
                    Ok(frame) => self.device.receive_guest_frame(frame),
                    Err(e) => {
                        error!("Dropping invalid TX frame: {}", e);
                    }
                };

                // Immediately signal the descriptor is done (but length 0 since TX doesn't write
                // back)
                self.vhost_user_worker_tx
                    .send(crate::worker::vhost::VhostWorkerTask::TxFinished { head_index })?;
                self.worker_task_event_fd.write(1)?;
            }
            VhostTask::RxBufferAvailable { head_index, descriptors } => {
                debug!("ProxyManager: RxBufferAvailable head_index={}", head_index);
                // TODO(b/511902487): `descriptors` can represent fragmented buffers in guest
                // memory, and defragmentation shall be implemented.
                self.device.add_inbound_destination(head_index, descriptors);
            }
        }

        Ok(())
    }

    fn get_or_create_icmp_worker(
        &mut self,
        worker_info: IcmpWorker,
    ) -> Result<&mut mpsc::Sender<IcmpWorkerTask>> {
        let key = worker_info.key;
        if let std::collections::hash_map::Entry::Occupied(e) = self.icmp_workers.entry(key) {
            if e.get().is_closed() {
                debug!("Evicting closed ICMP worker sender for key {:?}", key);
                e.remove();
            }
        }
        if !self.icmp_workers.contains_key(&key)
            && self.icmp_workers.len() >= MAX_CONCURRENT_WORKERS
        {
            anyhow::bail!("maximum concurrent workers ({}) reached", MAX_CONCURRENT_WORKERS);
        }
        match self.icmp_workers.entry(key) {
            std::collections::hash_map::Entry::Occupied(e) => Ok(e.into_mut()),
            std::collections::hash_map::Entry::Vacant(e) => {
                let tx = worker_info.start(self.manage_task_tx.clone())?;
                Ok(e.insert(tx))
            }
        }
    }

    fn process_raw_icmp_socket(&mut self) -> Result<()> {
        loop {
            let (packet_data, hop_limit) = {
                let socket = self
                    .sockets
                    .get_mut::<smoltcp::socket::raw::Socket>(self.raw_icmp_socket_handle);
                if !socket.can_recv() {
                    break;
                }
                let Ok(packet) = socket
                    .recv()
                    .inspect_err(|e| error!("Failed to recv from raw ICMP socket: {}", e))
                else {
                    break;
                };
                let ipv4_packet = Ipv4Packet::new_unchecked(packet);
                (bytes::Bytes::copy_from_slice(packet), ipv4_packet.hop_limit())
            };

            let Ok(worker_info) = IcmpWorker::try_from(&packet_data[..])
                .inspect_err(|e| warn!("Dropped packet: {}", e))
            else {
                continue;
            };
            let key = worker_info.key;

            let Ok(tx) = self
                .get_or_create_icmp_worker(worker_info)
                .inspect_err(|err| warn!("Dropped packet: {}", err))
            else {
                continue;
            };

            let icmp_payload = Ipv4Packet::new_unchecked(&packet_data[..]).payload();
            let payload =
                IcmpPayload { data: bytes::Bytes::copy_from_slice(icmp_payload), hop_limit };
            if let Err(e) = tx.try_send(IcmpWorkerTask::SendOutbound { payload }) {
                warn!("Failed to send outbound ICMP task to worker {:?}: {}", key, e);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    #[tokio::test]
    async fn test_proxy_manager_max_workers_and_eviction() {
        let (manage_task_tx, _manage_task_rx) = mpsc::unbounded_channel();
        let (vhost_tx, _vhost_rx) = mpsc::unbounded_channel();
        let event_fd = Arc::new(EventFd::new(0).unwrap());
        let mut device = SmoltcpPhyDevice::new(vhost_tx, event_fd);
        let iface = Interface::new(
            Config::new(HardwareAddress::Ethernet(EthernetAddress([0, 1, 2, 3, 4, 5]))),
            &mut device,
            Instant::now(),
        );
        let mut sockets = SocketSet::new(vec![]);
        let raw_icmp_socket = smoltcp::socket::raw::Socket::new(
            Some(IpVersion::Ipv4),
            Some(IpProtocol::Icmp),
            smoltcp::socket::raw::PacketBuffer::new(vec![], vec![]),
            smoltcp::socket::raw::PacketBuffer::new(vec![], vec![]),
        );
        let raw_icmp_socket_handle = sockets.add(raw_icmp_socket);

        let mut manager = ProxyManager {
            manage_task_rx: _manage_task_rx,
            manage_task_tx,
            vhost_worker: None,
            vhost_user_worker_tx: mpsc::unbounded_channel().0,
            worker_task_event_fd: Arc::new(EventFd::new(0).unwrap()),
            device,
            iface,
            sockets,
            icmp_workers: HashMap::new(),
            raw_icmp_socket_handle,
        };

        // 1. Fill `icmp_workers` up to `MAX_CONCURRENT_WORKERS` (256)
        for i in 0..MAX_CONCURRENT_WORKERS {
            let key = IcmpKey { ident: i as u16, dst_ip: Ipv4Addr::new(1, 1, 1, 1) };
            let (tx, _rx) = mpsc::channel(1);
            manager.icmp_workers.insert(key, tx);
        }
        assert_eq!(manager.icmp_workers.len(), MAX_CONCURRENT_WORKERS);

        // 2. Attempting to get/create a new worker when at max capacity should bail
        let new_worker = IcmpWorker {
            key: IcmpKey { ident: 9999, dst_ip: Ipv4Addr::new(2, 2, 2, 2) },
            guest_ip: Ipv4Addr::new(10, 0, 0, 2),
        };
        let err = manager.get_or_create_icmp_worker(new_worker).unwrap_err();
        assert!(err.to_string().contains("maximum concurrent workers"));

        // 3. Drop receiver for entry 0 so its tx becomes closed
        let closed_key = IcmpKey { ident: 0, dst_ip: Ipv4Addr::new(1, 1, 1, 1) };
        assert!(manager.icmp_workers.get(&closed_key).unwrap().is_closed());

        // 4. Calling `get_or_create_icmp_worker` with the closed key should evict the closed entry
        //    and insert a new active worker
        let closed_worker = IcmpWorker { key: closed_key, guest_ip: Ipv4Addr::new(10, 0, 0, 2) };
        assert!(manager.get_or_create_icmp_worker(closed_worker).is_ok());
        assert_eq!(manager.icmp_workers.len(), MAX_CONCURRENT_WORKERS);
        assert!(!manager.icmp_workers.get(&closed_key).unwrap().is_closed());
    }
}
