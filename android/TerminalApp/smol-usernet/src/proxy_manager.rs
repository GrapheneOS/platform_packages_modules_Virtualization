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

use std::collections::hash_map::Entry as HashEntry;
use std::collections::{HashMap, VecDeque};
use std::net::Ipv4Addr;
use std::sync::Arc;

use anyhow::{Context, Result, bail};
use bytes::Bytes;
use log::{debug, error, info, warn};
use smoltcp::iface::{Config, Interface, SocketHandle, SocketSet};
use smoltcp::socket::tcp::Socket as SmoltcpTcpSocket;
use smoltcp::time::Instant;
use smoltcp::wire::{
    EthernetAddress, EthernetFrame, EthernetProtocol, HardwareAddress, IpCidr, IpProtocol,
    IpVersion, Ipv4Packet, Ipv4Repr, TcpPacket, UdpPacket, UdpRepr,
};
use tokio::sync::mpsc;
use vm_memory::GuestAddressSpace;
use vmm_sys_util::eventfd::{EFD_CLOEXEC, EFD_SEMAPHORE, EventFd};

use crate::smoltcp_device::SmoltcpPhyDevice;
use crate::worker::icmp::IcmpWorker;
use crate::worker::net::{
    DGRAM_MAX_PACKET_SIZE, NetKey, NetTask, NetWorker, NetWorkerTask, PacketPayload,
};
use crate::worker::tcp::{TCP_WINDOW_SIZE, TcpKey, TcpWorker};
use crate::worker::udp::UdpWorker;
use crate::worker::vhost::{VhostTask, VhostWorker, VhostWorkerTask, VirtioNetFrame};

pub const IPV4_DEFAULT_HOP_LIMIT: u8 = 64;
pub const RAW_SOCKET_BUFFER_CAPACITY: usize = 64;
pub const MAX_CONCURRENT_WORKERS: usize = 256;
pub const MAX_CONCURRENT_TCP_LISTENERS: usize = 64;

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
    /// A task from a network worker.
    Net(NetTask),
}

impl From<VhostTask> for ManageTask {
    fn from(task: VhostTask) -> Self {
        Self::Vhost(task)
    }
}

impl From<NetTask> for ManageTask {
    fn from(task: NetTask) -> Self {
        Self::Net(task)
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

pub struct TcpSession {
    handle: SocketHandle,
    forwarded_bytes: usize,
    pending_host_data: VecDeque<Bytes>,
    host_closed: bool,
    guest_closed: bool,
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
    net_workers: HashMap<NetKey, mpsc::Sender<NetWorkerTask>>,
    tcp_upload_buf: bytes::BytesMut,
    raw_icmp_socket_handle: SocketHandle,
    raw_udp_socket_handle: SocketHandle,
    tcp_listeners: Vec<SocketHandle>,
    tcp_sessions: HashMap<TcpKey, TcpSession>,
    closing_tcp_sockets: Vec<SocketHandle>,
}

impl ProxyManager {
    pub fn new(client_mac: EthernetAddress, router_config: RouterConfig) -> Result<Self> {
        let (manage_task_tx, manage_task_rx) = mpsc::unbounded_channel();
        let (vhost_user_worker_tx, vhost_user_worker_rx) = mpsc::unbounded_channel();

        let worker_task_event_fd = Arc::new(EventFd::new(EFD_SEMAPHORE | EFD_CLOEXEC)?);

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
            net_workers: HashMap::new(),
            raw_icmp_socket_handle,
            raw_udp_socket_handle,
            tcp_listeners: Vec::new(),
            tcp_sessions: HashMap::new(),
            closing_tcp_sockets: Vec::new(),
            tcp_upload_buf: bytes::BytesMut::with_capacity(TCP_WINDOW_SIZE),
        };

        Ok(manager)
    }

    fn get_tcp_socket_mut(
        &mut self,
        handle: SocketHandle,
    ) -> Option<&mut smoltcp::socket::tcp::Socket<'static>> {
        for (h, socket) in self.sockets.iter_mut() {
            if h == handle {
                if let smoltcp::socket::Socket::Tcp(s) = socket {
                    return Some(s);
                }
            }
        }
        None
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
        self.process_outbound_tcp_syn();
        let timestamp = Instant::now();
        let _ = self.iface.poll(timestamp, &mut self.device, &mut self.sockets);
        self.process_raw_icmp_socket()?;
        self.process_raw_udp_socket()?;
        self.process_tcp_sockets()?;
        Ok(true)
    }

    async fn handle_manage_task(&mut self, task: ManageTask) -> Result<()> {
        match task {
            ManageTask::Vhost(t) => self.handle_vhost_task(t).await,
            ManageTask::Net(NetTask::IcmpInbound { src_ip, guest_ip, payload }) => {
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
            ManageTask::Net(NetTask::Exit { key }) => {
                debug!("NetWorker {:?} exited", key);
                self.net_workers.remove(&key);
                if let NetKey::Tcp(tcp_key) = key {
                    if let Some(session) = self.tcp_sessions.remove(&tcp_key) {
                        let socket =
                            self.sockets.get_mut::<smoltcp::socket::tcp::Socket>(session.handle);
                        socket.abort();
                        self.closing_tcp_sockets.push(session.handle);
                    }
                }
                Ok(())
            }
            ManageTask::Net(NetTask::UdpInbound {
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

            ManageTask::Net(NetTask::TcpInbound { key, data }) => {
                if self.net_workers.contains_key(&NetKey::Tcp(key)) {
                    if let Some(session) = self.tcp_sessions.get_mut(&key) {
                        session.pending_host_data.push_back(data);
                    }
                }
                Ok(())
            }
            ManageTask::Net(NetTask::TcpHostClosed { key }) => {
                if let Some(session) = self.tcp_sessions.get_mut(&key) {
                    session.host_closed = true;
                }
                let _ = self.pump_tcp_session(key);
                Ok(())
            }
            ManageTask::Net(NetTask::TcpOutboundAcked { key, datalen }) => {
                let handle = {
                    let Some(session) = self.tcp_sessions.get(&key) else {
                        return Ok(());
                    };
                    session.handle
                };
                let actual_acked = {
                    let Some(socket) = self.get_tcp_socket_mut(handle) else {
                        return Ok(());
                    };
                    let mut remaining = datalen;
                    while remaining > 0 && socket.can_recv() {
                        let mut acked = 0;
                        let _ = socket.recv(|buf| {
                            acked = std::cmp::min(remaining, buf.len());
                            (acked, ())
                        });
                        if acked == 0 {
                            break;
                        }
                        remaining -= acked;
                    }
                    datalen - remaining
                };
                if let Some(session) = self.tcp_sessions.get_mut(&key) {
                    session.forwarded_bytes = session.forwarded_bytes.saturating_sub(actual_acked);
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

    fn get_or_create_net_worker<W>(
        &mut self,
        worker_info: W,
    ) -> Result<&mut mpsc::Sender<NetWorkerTask>>
    where
        W: NetWorker,
    {
        let key: NetKey = worker_info.key().into();
        if let HashEntry::Occupied(e) = self.net_workers.entry(key) {
            let tx = e.get();
            if tx.is_closed() {
                debug!("Evicting closed net worker sender for key {:?}", key);
                e.remove_entry();
            }
        }
        if !self.net_workers.contains_key(&key) && self.net_workers.len() >= MAX_CONCURRENT_WORKERS
        {
            bail!("maximum concurrent workers ({}) reached", MAX_CONCURRENT_WORKERS);
        }

        let current_len = self.net_workers.len();
        match self.net_workers.entry(key) {
            HashEntry::Occupied(e) => Ok(e.into_mut()),
            HashEntry::Vacant(e) => {
                if current_len >= MAX_CONCURRENT_WORKERS {
                    bail!("maximum concurrent workers ({}) reached", MAX_CONCURRENT_WORKERS);
                }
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
                .get_or_create_net_worker(worker_info)
                .inspect_err(|err| warn!("Dropped packet: {}", err))
            else {
                continue;
            };

            let header_len = Ipv4Packet::new_unchecked(&raw_payload.data[..]).header_len();
            let payload = PacketPayload {
                data: raw_payload.data.slice(header_len as usize..),
                hop_limit: raw_payload.hop_limit,
            };
            if let Err(e) = tx.try_send(NetWorkerTask::SendOutbound { payload }) {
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
            let tx = match self.get_or_create_net_worker(worker_info) {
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
            if let Err(e) = tx.try_send(NetWorkerTask::SendOutbound { payload }) {
                warn!("Failed to send outbound UDP task to worker {:?}: {}", key, e);
            }
        }
        Ok(())
    }

    fn add_tcp_listener(&mut self, port: u16) -> Result<SocketHandle> {
        let rx_buffer = smoltcp::socket::tcp::SocketBuffer::new(vec![0; TCP_WINDOW_SIZE]);
        let tx_buffer = smoltcp::socket::tcp::SocketBuffer::new(vec![0; TCP_WINDOW_SIZE]);
        let mut socket = smoltcp::socket::tcp::Socket::new(rx_buffer, tx_buffer);
        socket.listen(port).context("TCP listen failed")?;
        Ok(self.sockets.add(socket))
    }

    fn extract_tcp_packet(frame: &[u8]) -> Option<TcpPacket<&[u8]>> {
        let eth = EthernetFrame::new_checked(frame).ok()?;
        if eth.ethertype() != EthernetProtocol::Ipv4 {
            return None;
        }
        let ip = Ipv4Packet::new_checked(eth.payload()).ok()?;
        if ip.next_header() != IpProtocol::Tcp {
            return None;
        }
        TcpPacket::new_checked(ip.payload()).ok()
    }

    fn process_outbound_tcp_syn(&mut self) {
        let mut syn_dst_ports = HashMap::new();
        for frame in &self.device.outbound_frames {
            let Some(tcp) = Self::extract_tcp_packet(frame.as_ref()) else {
                continue;
            };

            if tcp.syn() && !tcp.ack() {
                *syn_dst_ports.entry(tcp.dst_port()).or_insert(0) += 1;
            }
        }

        let mut new_listeners = Vec::new();
        for (dst_port, _count) in syn_dst_ports {
            let mut has_listener = false;
            for &handle in &self.tcp_listeners {
                let socket = self.sockets.get::<SmoltcpTcpSocket>(handle);
                if socket.state() == smoltcp::socket::tcp::State::Listen {
                    if socket.listen_endpoint().port == dst_port {
                        has_listener = true;
                        break;
                    }
                }
            }
            if !has_listener {
                if self.tcp_listeners.len() + new_listeners.len() >= MAX_CONCURRENT_TCP_LISTENERS {
                    warn!(
                        "Maximum concurrent TCP listeners ({}) reached; ignoring SYN for port {}",
                        MAX_CONCURRENT_TCP_LISTENERS, dst_port
                    );
                } else {
                    debug!("Dynamically adding TCP listener for port {}", dst_port);
                    match self.add_tcp_listener(dst_port) {
                        Ok(handle) => new_listeners.push(handle),
                        Err(e) => {
                            error!("Failed to allocate TCP listener for port {}: {}", dst_port, e)
                        }
                    }
                }
            }
        }
        self.tcp_listeners.extend(new_listeners);
    }

    fn accept_tcp_connection(&mut self, handle: SocketHandle) -> Option<u16> {
        let socket = self.sockets.get_mut::<SmoltcpTcpSocket>(handle);
        if !socket.is_active() {
            return None;
        }

        let local_endpoint = socket.local_endpoint()?;
        let smoltcp::wire::IpAddress::Ipv4(dst_ip) = local_endpoint.addr;
        let dst_port = local_endpoint.port;
        let remote_endpoint = socket.remote_endpoint()?;
        let src_port = remote_endpoint.port;

        debug!(
            "TCP connection accepted! local_endpoint={:?} remote_endpoint={:?}",
            local_endpoint, remote_endpoint
        );

        if dst_ip.is_loopback() || dst_ip.is_unspecified() {
            debug!("Dropping TCP connection targeting loopback");
            socket.close();
            return Some(dst_port);
        }

        let key = TcpKey { src_port, dst_ip: dst_ip.into(), dst_port };
        let net_key = NetKey::Tcp(key);

        if self.net_workers.len() >= MAX_CONCURRENT_WORKERS {
            warn!(
                "Maximum concurrent workers ({}) reached; rejecting connection for {:?}",
                MAX_CONCURRENT_WORKERS, key
            );
            socket.close();
            return Some(dst_port);
        }

        let manage_task_tx = self.manage_task_tx.clone();
        let addr = std::net::SocketAddr::new(std::net::IpAddr::V4(dst_ip.into()), dst_port);

        let worker = TcpWorker::new(key, addr);
        match worker.start(manage_task_tx) {
            Ok(tx) => {
                self.net_workers.insert(net_key, tx);
                self.tcp_sessions.insert(
                    key,
                    TcpSession {
                        handle,
                        forwarded_bytes: 0,
                        pending_host_data: VecDeque::new(),
                        host_closed: false,
                        guest_closed: false,
                    },
                );
            }
            Err(e) => {
                error!("Failed to start TcpWorker for {:?}: {}", key, e);
                socket.close();
            }
        }
        Some(dst_port)
    }

    fn pump_tcp_session(&mut self, key: TcpKey) -> Result<()> {
        let session =
            self.tcp_sessions.get_mut(&key).ok_or_else(|| anyhow::anyhow!("Session not found"))?;
        let handle = session.handle;
        let socket = self.sockets.get_mut::<SmoltcpTcpSocket>(handle);

        let net_key = NetKey::Tcp(key);
        let tx = self
            .net_workers
            .get_mut(&net_key)
            .ok_or_else(|| anyhow::anyhow!("Worker TX not found"))?;

        let mut total_sent = 0;
        while socket.can_send() {
            let Some(chunk) = session.pending_host_data.pop_front() else {
                break;
            };
            match socket.send_slice(&chunk) {
                Ok(0) | Err(_) => {
                    session.pending_host_data.push_front(chunk);
                    break;
                }
                Ok(n) => {
                    total_sent += n;
                    if n < chunk.len() {
                        session.pending_host_data.push_front(chunk.slice(n..));
                        break;
                    }
                }
            }
        }

        if total_sent > 0 {
            tx.try_send(NetWorkerTask::TcpInboundAcked { len: total_sent })
                .context("Failed to send TcpInboundAcked")?;
        }

        if socket.can_recv() && tx.capacity() > 0 {
            let forwarded = session.forwarded_bytes;
            let mut data_to_send = None;
            let _ = socket.recv(|buf| {
                if forwarded < buf.len() {
                    let new_data = &buf[forwarded..];
                    self.tcp_upload_buf.reserve(new_data.len());
                    self.tcp_upload_buf.extend_from_slice(new_data);
                    data_to_send = Some(self.tcp_upload_buf.split().freeze());
                }
                (0, ())
            });

            if let Some(data) = data_to_send {
                let data_len = data.len();
                tx.try_send(NetWorkerTask::TcpSendOutbound { data: data.clone() })
                    .context("Failed to send TcpSendOutbound")?;
                session.forwarded_bytes = forwarded + data_len;
            }
        }

        if session.host_closed && session.pending_host_data.is_empty() && socket.may_send() {
            socket.close();
        }

        Ok(())
    }

    fn process_tcp_sockets(&mut self) -> Result<()> {
        let mut new_listeners = Vec::new();
        for i in 0..self.tcp_listeners.len() {
            if let Some(port) = self.accept_tcp_connection(self.tcp_listeners[i]) {
                new_listeners.push(port);
            }
        }

        for port in new_listeners {
            match self.add_tcp_listener(port) {
                Ok(new_handle) => self.tcp_listeners.push(new_handle),
                Err(e) => error!("Failed to allocate TCP listener for port {}: {}", port, e),
            }
        }

        self.tcp_listeners.retain(|&handle| {
            let socket = self.sockets.get::<SmoltcpTcpSocket>(handle);
            socket.state() == smoltcp::socket::tcp::State::Listen
        });

        let mut closed_keys = Vec::new();
        for (key, session) in self.tcp_sessions.iter_mut() {
            let socket = self.sockets.get::<SmoltcpTcpSocket>(session.handle);
            let state = socket.state();
            if !socket.is_active() && !socket.may_recv() && !socket.may_send() {
                closed_keys.push(*key);
            }

            let is_connecting = state == smoltcp::socket::tcp::State::SynSent
                || state == smoltcp::socket::tcp::State::SynReceived;

            if !socket.may_recv() && !session.guest_closed && !is_connecting {
                if let Some(tx) = self.net_workers.get(&NetKey::Tcp(*key)) {
                    match tx.try_send(NetWorkerTask::TcpGuestClosed) {
                        Ok(_) => session.guest_closed = true,
                        Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => {
                            session.guest_closed = true
                        }
                        Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => {
                            log::trace!(
                                "Net worker channel full, retrying GuestClosed delivery later."
                            );
                        }
                    }
                } else {
                    session.guest_closed = true;
                }
            }
        }
        for key in closed_keys {
            if let Some(session) = self.tcp_sessions.remove(&key) {
                let handle = session.handle;
                let socket = self.sockets.get_mut::<SmoltcpTcpSocket>(handle);
                socket.abort();
                self.net_workers.remove(&NetKey::Tcp(key));
                self.closing_tcp_sockets.push(handle);
            }
        }

        let active_keys: Vec<TcpKey> = self.tcp_sessions.keys().copied().collect();
        for key in active_keys {
            if let Err(e) = self.pump_tcp_session(key) {
                error!("Error pumping TCP session for {:?}: {}", key, e);
            }
        }

        let mut closed_sockets = Vec::new();
        self.closing_tcp_sockets.retain(|&handle| {
            let Some((_, socket)) = self.sockets.iter().find(|(h, _)| *h == handle) else {
                return false;
            };
            let smoltcp::socket::Socket::Tcp(s) = socket else {
                return false;
            };
            if s.state() == smoltcp::socket::tcp::State::Closed {
                closed_sockets.push(handle);
                false
            } else {
                true
            }
        });
        for handle in closed_sockets {
            self.sockets.remove(handle);
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::worker::icmp::IcmpKey;
    use crate::worker::net::DGRAM_CHANNEL_CAPACITY;
    use crate::worker::udp::UdpKey;
    use smoltcp::wire::EthernetAddress;

    #[tokio::test]
    async fn test_proxy_manager_dgram_max_workers_and_eviction() {
        let (manage_task_tx, _manage_task_rx) = mpsc::unbounded_channel();
        let (vhost_tx, _vhost_rx) = mpsc::unbounded_channel();
        let event_fd = Arc::new(EventFd::new(EFD_SEMAPHORE | EFD_CLOEXEC).unwrap());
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
            worker_task_event_fd: Arc::new(EventFd::new(EFD_SEMAPHORE | EFD_CLOEXEC).unwrap()),
            device,
            iface,
            sockets,
            net_workers: HashMap::new(),
            raw_icmp_socket_handle,
            raw_udp_socket_handle,
            tcp_listeners: Vec::new(),
            tcp_sessions: HashMap::new(),
            closing_tcp_sockets: Vec::new(),
            tcp_upload_buf: bytes::BytesMut::with_capacity(TCP_WINDOW_SIZE),
        };

        // 1. Fill `net_workers` up to `MAX_CONCURRENT_WORKERS`.
        for i in 0..MAX_CONCURRENT_WORKERS {
            let (tx, _rx) = mpsc::channel(DGRAM_CHANNEL_CAPACITY);
            if i % 2 == 0 {
                let key = IcmpKey { ident: i as u16, dst_ip: Ipv4Addr::new(1, 1, 1, 1) };
                manager.net_workers.insert(key.into(), tx);
            } else {
                let key =
                    UdpKey { src_port: i as u16, dst_ip: Ipv4Addr::new(1, 1, 1, 1), dst_port: 80 };
                manager.net_workers.insert(key.into(), tx);
            }
        }
        assert_eq!(manager.net_workers.len(), MAX_CONCURRENT_WORKERS);

        // 2.Adding new worker should bail at max capacity.
        let new_icmp_worker = IcmpWorker {
            key: IcmpKey { ident: 9998, dst_ip: Ipv4Addr::new(2, 2, 2, 2) },
            guest_ip: Ipv4Addr::new(10, 0, 0, 2),
        };
        assert!(manager.get_or_create_net_worker(new_icmp_worker).is_err());

        let new_udp_worker = UdpWorker {
            key: UdpKey { src_port: 9999, dst_ip: Ipv4Addr::new(2, 2, 2, 2), dst_port: 80 },
            guest_ip: Ipv4Addr::new(10, 0, 0, 2),
        };
        assert!(manager.get_or_create_net_worker(new_udp_worker).is_err());

        // 3. Drop receivers for ICMP entry 0 and UDP entry 1 so their tx senders become closed
        let closed_icmp_key = IcmpKey { ident: 0, dst_ip: Ipv4Addr::new(1, 1, 1, 1) };
        let tx = manager.net_workers.get(&closed_icmp_key.into()).unwrap();
        assert!(tx.is_closed());

        let closed_udp_key =
            UdpKey { src_port: 1, dst_ip: Ipv4Addr::new(1, 1, 1, 1), dst_port: 80 };
        let tx = manager.net_workers.get(&closed_udp_key.into()).unwrap();
        assert!(tx.is_closed());

        // 4. Calling `get_or_create_net_worker` with the closed keys should evict the closed
        //    entries and insert new active workers for both protocols
        let closed_icmp_worker =
            IcmpWorker { key: closed_icmp_key, guest_ip: Ipv4Addr::new(10, 0, 0, 2) };
        assert!(manager.get_or_create_net_worker(closed_icmp_worker).is_ok());
        assert_eq!(manager.net_workers.len(), MAX_CONCURRENT_WORKERS);
        let tx = manager.net_workers.get(&closed_icmp_key.into()).unwrap();
        assert!(!tx.is_closed());

        let closed_udp_worker =
            UdpWorker { key: closed_udp_key, guest_ip: Ipv4Addr::new(10, 0, 0, 2) };
        assert!(manager.get_or_create_net_worker(closed_udp_worker).is_ok());
        assert_eq!(manager.net_workers.len(), MAX_CONCURRENT_WORKERS);
        let tx = manager.net_workers.get(&closed_udp_key.into()).unwrap();
        assert!(!tx.is_closed());
    }

    #[tokio::test]
    async fn test_proxy_manager_tcp_syn_interception() {
        let (manage_task_tx, _manage_task_rx) = mpsc::unbounded_channel();
        let (vhost_tx, _vhost_rx) = mpsc::unbounded_channel();
        let event_fd = Arc::new(EventFd::new(EFD_SEMAPHORE | EFD_CLOEXEC).unwrap());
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
            worker_task_event_fd: Arc::new(EventFd::new(EFD_SEMAPHORE | EFD_CLOEXEC).unwrap()),
            device,
            iface,
            sockets,
            net_workers: HashMap::new(),
            raw_icmp_socket_handle,
            raw_udp_socket_handle,
            tcp_listeners: Vec::new(),
            tcp_sessions: HashMap::new(),
            closing_tcp_sockets: Vec::new(),
            tcp_upload_buf: bytes::BytesMut::with_capacity(TCP_WINDOW_SIZE),
        };

        assert_eq!(manager.tcp_listeners.len(), 0);

        // Construct a raw 54-byte Ethernet + IPv4 + TCP SYN packet to port 5201
        let mut packet = vec![0u8; 54];
        // Ethernet header: EtherType IPv4 (0x0800 at [12..14])
        packet[12] = 0x08;
        packet[13] = 0x00;
        // IPv4 header: Version 4, IHL 5 (0x45 at [14])
        packet[14] = 0x45;
        // Protocol: TCP (6 at [23])
        packet[23] = 0x06;
        // TCP header starts at 14 + 20 = 34.
        // Destination port 5201 = 0x1451 at [34 + 2..34 + 4] = [36, 37]
        packet[36] = 0x14;
        packet[37] = 0x51;
        // Flags at [34 + 13 = 47]: SYN bit set (0x02), ACK bit cleared (0x00)
        packet[47] = 0x02;
        // IPv4 Total Length: 40 bytes (20 IP + 20 TCP) at [16..18]
        packet[17] = 40;
        // TCP Data Offset: 5 words (20 bytes) at [34 + 12 = 46]
        packet[46] = 0x50;

        let mut frame = VirtioNetFrame::new(54 + crate::worker::vhost::VIRTIO_NET_HDR_LEN).unwrap();
        frame.as_mut()[..54].copy_from_slice(&packet);
        manager.device.receive_guest_frame(frame);

        manager.process_outbound_tcp_syn();

        assert_eq!(manager.tcp_listeners.len(), 1);
        let handle = manager.tcp_listeners[0];
        let socket = manager.sockets.get::<SmoltcpTcpSocket>(handle);
        assert_eq!(socket.state(), smoltcp::socket::tcp::State::Listen);
        assert_eq!(socket.listen_endpoint().port, 5201);
    }
}
