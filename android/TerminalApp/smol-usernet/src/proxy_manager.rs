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
use std::collections::hash_map::Entry as HashEntry;
use std::net::Ipv4Addr;
use std::sync::Arc;

use anyhow::{Result, bail};
use log::{debug, error, info, warn};
use smoltcp::iface::{Config, Interface, SocketSet};
use smoltcp::time::Instant;
use smoltcp::wire::{
    EthernetAddress, HardwareAddress, IpCidr, IpProtocol, IpVersion, Ipv4Packet, Ipv4Repr,
    UdpPacket, UdpRepr,
};
use tokio::sync::mpsc;
use vm_memory::GuestAddressSpace;
use vmm_sys_util::eventfd::EventFd;

use crate::smoltcp_device::SmoltcpPhyDevice;
use crate::worker::dgram::{
    DGRAM_MAX_PACKET_SIZE, DgramKey, DgramTask, DgramWorker, DgramWorkerTask, PacketPayload,
};
use crate::worker::icmp::IcmpWorker;
use crate::worker::udp::UdpWorker;
use crate::worker::vhost::{VhostTask, VhostWorker, VhostWorkerTask, VirtioNetFrame};

pub const IPV4_DEFAULT_HOP_LIMIT: u8 = 64;
pub const RAW_SOCKET_BUFFER_CAPACITY: usize = 64;
pub const MAX_CONCURRENT_WORKERS: usize = 256;

#[derive(Debug, Clone, Copy)]
pub struct RouterConfig {
    pub router_ip: Ipv4Addr,
    pub prefix_len: u8,
    pub router_mac: EthernetAddress,
}

/// The management task the ProxyManager receives from its workers.
pub enum ManageTask {
    /// A task from the vhost worker.
    Vhost(VhostTask),
    /// A task from a datagram worker.
    Dgram(DgramTask),
}

impl From<VhostTask> for ManageTask {
    fn from(task: VhostTask) -> Self {
        Self::Vhost(task)
    }
}

impl From<DgramTask> for ManageTask {
    fn from(task: DgramTask) -> Self {
        Self::Dgram(task)
    }
}

fn create_raw_socket(
    version: IpVersion,
    protocol: IpProtocol,
) -> smoltcp::socket::raw::Socket<'static> {
    let rx_buffer = smoltcp::socket::raw::PacketBuffer::new(
        vec![smoltcp::socket::raw::PacketMetadata::EMPTY; RAW_SOCKET_BUFFER_CAPACITY],
        vec![0; DGRAM_MAX_PACKET_SIZE * RAW_SOCKET_BUFFER_CAPACITY],
    );
    let tx_buffer = smoltcp::socket::raw::PacketBuffer::new(
        vec![smoltcp::socket::raw::PacketMetadata::EMPTY; RAW_SOCKET_BUFFER_CAPACITY],
        vec![0; DGRAM_MAX_PACKET_SIZE * RAW_SOCKET_BUFFER_CAPACITY],
    );
    smoltcp::socket::raw::Socket::new(Some(version), Some(protocol), rx_buffer, tx_buffer)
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
    dgram_workers: HashMap<DgramKey, mpsc::Sender<DgramWorkerTask>>,
    raw_icmp_socket_handle: smoltcp::iface::SocketHandle,
    raw_udp_socket_handle: smoltcp::iface::SocketHandle,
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

        let raw_icmp_socket_handle =
            sockets.add(create_raw_socket(IpVersion::Ipv4, IpProtocol::Icmp));
        let raw_udp_socket_handle =
            sockets.add(create_raw_socket(IpVersion::Ipv4, IpProtocol::Udp));

        let manager = Self {
            manage_task_rx,
            manage_task_tx,
            vhost_worker: Some(vhost_worker),
            vhost_user_worker_tx,
            worker_task_event_fd: worker_task_event_fd.clone(),
            device,
            iface,
            sockets,
            dgram_workers: HashMap::new(),
            raw_icmp_socket_handle,
            raw_udp_socket_handle,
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
        self.process_raw_udp_socket()?;
        Ok(true)
    }

    async fn handle_manage_task(&mut self, task: ManageTask) -> Result<()> {
        match task {
            ManageTask::Vhost(t) => self.handle_vhost_task(t).await,
            ManageTask::Dgram(DgramTask::IcmpInbound { src_ip, guest_ip, payload }) => {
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
            ManageTask::Dgram(DgramTask::Exit { key }) => {
                debug!("DgramWorker for key {:?} exited", key);
                self.dgram_workers.remove(&key);
                Ok(())
            }
            ManageTask::Dgram(DgramTask::UdpInbound {
                src_ip,
                src_port,
                guest_ip,
                guest_port,
                payload,
            }) => {
                let socket = self
                    .sockets
                    .get_mut::<smoltcp::socket::raw::Socket>(self.raw_udp_socket_handle);
                if !socket.can_send() {
                    warn!("Dropping UDP from {}:{} buffer full", src_ip, src_port);
                    return Ok(());
                }
                let udp_repr = UdpRepr { src_port, dst_port: guest_port };
                let ipv4_repr = Ipv4Repr {
                    src_addr: src_ip,
                    dst_addr: guest_ip,
                    next_header: IpProtocol::Udp,
                    payload_len: udp_repr.header_len() + payload.data.len(),
                    hop_limit: payload.hop_limit,
                };

                if let Ok(send_buffer) =
                    socket.send(ipv4_repr.buffer_len() + udp_repr.header_len() + payload.data.len())
                {
                    let mut ip_packet = Ipv4Packet::new_unchecked(send_buffer);
                    ipv4_repr.emit(
                        &mut ip_packet,
                        &smoltcp::phy::Device::capabilities(&self.device).checksum,
                    );

                    let mut udp_packet = UdpPacket::new_unchecked(ip_packet.payload_mut());
                    udp_repr.emit(
                        &mut udp_packet,
                        &smoltcp::wire::IpAddress::Ipv4(src_ip),
                        &smoltcp::wire::IpAddress::Ipv4(guest_ip),
                        payload.data.len(),
                        |buf| buf.copy_from_slice(&payload.data),
                        &smoltcp::phy::Device::capabilities(&self.device).checksum,
                    );
                } else {
                    warn!("Dropping UDP from {}:{} send failed", src_ip, src_port);
                }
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
                    bail!("Received TxFrameAvailable but guest_memory is not set");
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
                // TODO(b/511902487): `descriptors` can represent fragmented buffers in guest
                // memory, and defragmentation shall be implemented.
                self.device.add_inbound_destination(head_index, descriptors);
            }
        }

        Ok(())
    }

    fn get_or_create_dgram_worker<W>(
        &mut self,
        worker_info: W,
    ) -> Result<&mut mpsc::Sender<DgramWorkerTask>>
    where
        W: DgramWorker,
    {
        let key: DgramKey = worker_info.key().into();
        if let HashEntry::Occupied(e) = self.dgram_workers.entry(key) {
            if e.get().is_closed() {
                debug!("Evicting closed dgram worker sender for key {:?}", key);
                e.remove();
            }
        }
        if !self.dgram_workers.contains_key(&key)
            && self.dgram_workers.len() >= MAX_CONCURRENT_WORKERS
        {
            bail!("maximum concurrent workers ({}) reached", MAX_CONCURRENT_WORKERS);
        }
        match self.dgram_workers.entry(key) {
            HashEntry::Occupied(e) => Ok(e.into_mut()),
            HashEntry::Vacant(e) => {
                let tx = worker_info.start(self.manage_task_tx.clone())?;
                Ok(e.insert(tx))
            }
        }
    }

    fn try_recv_raw_packet(
        &mut self,
        handle: smoltcp::iface::SocketHandle,
    ) -> Option<PacketPayload> {
        let socket = self.sockets.get_mut::<smoltcp::socket::raw::Socket>(handle);
        if !socket.can_recv() {
            return None;
        }
        match socket.recv() {
            Ok(packet) => {
                let ipv4_packet = Ipv4Packet::new_unchecked(packet);
                Some(PacketPayload {
                    data: bytes::Bytes::copy_from_slice(packet),
                    hop_limit: ipv4_packet.hop_limit(),
                })
            }
            Err(e) => {
                error!("Failed to recv from raw socket: {}", e);
                None
            }
        }
    }

    fn process_raw_icmp_socket(&mut self) -> Result<()> {
        while let Some(raw_payload) = self.try_recv_raw_packet(self.raw_icmp_socket_handle) {
            let Ok(worker_info) = IcmpWorker::try_from(&raw_payload.data[..])
                .inspect_err(|e| warn!("Dropped packet: {}", e))
            else {
                continue;
            };
            let key = worker_info.key;
            let Ok(tx) = self
                .get_or_create_dgram_worker(worker_info)
                .inspect_err(|err| warn!("Dropped packet: {}", err))
            else {
                continue;
            };

            let header_len = Ipv4Packet::new_unchecked(&raw_payload.data[..]).header_len();
            let payload = PacketPayload {
                data: raw_payload.data.slice(header_len as usize..),
                hop_limit: raw_payload.hop_limit,
            };
            if let Err(e) = tx.try_send(DgramWorkerTask::SendOutbound { payload }) {
                warn!("Failed to send outbound ICMP task to worker {:?}: {}", key, e);
            }
        }
        Ok(())
    }

    fn process_raw_udp_socket(&mut self) -> Result<()> {
        while let Some(raw_payload) = self.try_recv_raw_packet(self.raw_udp_socket_handle) {
            let worker_info = match UdpWorker::try_from(&raw_payload.data[..]) {
                Ok(w) => w,
                Err(e) => {
                    warn!("Dropped packet: {}", e);
                    continue;
                }
            };
            let key = worker_info.key;
            let tx = match self.get_or_create_dgram_worker(worker_info) {
                Ok(tx) => tx,
                Err(err) => {
                    warn!("Dropped UDP packet: {}", err);
                    continue;
                }
            };

            let ipv4_packet = Ipv4Packet::new_unchecked(&raw_payload.data[..]);
            let offset = ipv4_packet.header_len() as usize + crate::worker::udp::UDP_HEADER_LEN;
            let payload = PacketPayload {
                data: raw_payload.data.slice(offset..),
                hop_limit: raw_payload.hop_limit,
            };
            debug!("outbound packet key={:?}, hop_limit={}", key, raw_payload.hop_limit);
            if let Err(e) = tx.try_send(DgramWorkerTask::SendOutbound { payload }) {
                warn!("Failed to send outbound UDP task to worker {:?}: {}", key, e);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::worker::dgram::DGRAM_CHANNEL_CAPACITY;
    use crate::worker::icmp::IcmpKey;
    use crate::worker::udp::UdpKey;
    use smoltcp::wire::EthernetAddress;

    #[tokio::test]
    async fn test_proxy_manager_dgram_max_workers_and_eviction() {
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
        let raw_icmp_socket_handle =
            sockets.add(create_raw_socket(IpVersion::Ipv4, IpProtocol::Icmp));
        let raw_udp_socket_handle =
            sockets.add(create_raw_socket(IpVersion::Ipv4, IpProtocol::Udp));

        let mut manager = ProxyManager {
            manage_task_rx: _manage_task_rx,
            manage_task_tx,
            vhost_worker: None,
            vhost_user_worker_tx: mpsc::unbounded_channel().0,
            worker_task_event_fd: Arc::new(EventFd::new(0).unwrap()),
            device,
            iface,
            sockets,
            dgram_workers: HashMap::new(),
            raw_icmp_socket_handle,
            raw_udp_socket_handle,
        };

        // 1. Fill `dgram_workers` up to `MAX_CONCURRENT_WORKERS`.
        for i in 0..MAX_CONCURRENT_WORKERS {
            let (tx, _rx) = mpsc::channel(DGRAM_CHANNEL_CAPACITY);
            if i % 2 == 0 {
                let key = IcmpKey { ident: i as u16, dst_ip: Ipv4Addr::new(1, 1, 1, 1) };
                manager.dgram_workers.insert(key.into(), tx);
            } else {
                let key =
                    UdpKey { src_port: i as u16, dst_ip: Ipv4Addr::new(1, 1, 1, 1), dst_port: 80 };
                manager.dgram_workers.insert(key.into(), tx);
            }
        }
        assert_eq!(manager.dgram_workers.len(), MAX_CONCURRENT_WORKERS);

        // 2.Adding new worker should bail at max capacity.
        let new_icmp_worker = IcmpWorker {
            key: IcmpKey { ident: 9998, dst_ip: Ipv4Addr::new(2, 2, 2, 2) },
            guest_ip: Ipv4Addr::new(10, 0, 0, 2),
        };
        assert!(manager.get_or_create_dgram_worker(new_icmp_worker).is_err());

        let new_udp_worker = UdpWorker {
            key: UdpKey { src_port: 9999, dst_ip: Ipv4Addr::new(2, 2, 2, 2), dst_port: 80 },
            guest_ip: Ipv4Addr::new(10, 0, 0, 2),
        };
        assert!(manager.get_or_create_dgram_worker(new_udp_worker).is_err());

        // 3. Drop receivers for ICMP entry 0 and UDP entry 1 so their tx senders become closed
        let closed_icmp_key = IcmpKey { ident: 0, dst_ip: Ipv4Addr::new(1, 1, 1, 1) };
        assert!(manager.dgram_workers.get(&closed_icmp_key.into()).unwrap().is_closed());

        let closed_udp_key =
            UdpKey { src_port: 1, dst_ip: Ipv4Addr::new(1, 1, 1, 1), dst_port: 80 };
        assert!(manager.dgram_workers.get(&closed_udp_key.into()).unwrap().is_closed());

        // 4. Calling `get_or_create_dgram_worker` with the closed keys should evict the closed
        //    entries and insert new active workers for both protocols
        let closed_icmp_worker =
            IcmpWorker { key: closed_icmp_key, guest_ip: Ipv4Addr::new(10, 0, 0, 2) };
        assert!(manager.get_or_create_dgram_worker(closed_icmp_worker).is_ok());
        assert_eq!(manager.dgram_workers.len(), MAX_CONCURRENT_WORKERS);
        assert!(!manager.dgram_workers.get(&closed_icmp_key.into()).unwrap().is_closed());

        let closed_udp_worker =
            UdpWorker { key: closed_udp_key, guest_ip: Ipv4Addr::new(10, 0, 0, 2) };
        assert!(manager.get_or_create_dgram_worker(closed_udp_worker).is_ok());
        assert_eq!(manager.dgram_workers.len(), MAX_CONCURRENT_WORKERS);
        assert!(!manager.dgram_workers.get(&closed_udp_key.into()).unwrap().is_closed());
    }
}
