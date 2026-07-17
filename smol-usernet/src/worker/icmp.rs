// Copyright 2026 The Android Open Source Project
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-;
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use std::net::{Ipv4Addr, SocketAddrV4};
use std::os::unix::io::AsRawFd;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use bytes::{Bytes, BytesMut};
use log::{debug, error, warn};
use nix::sys::socket::{setsockopt, sockopt};
use smoltcp::wire::{Icmpv4Packet, Ipv4Packet, Ipv4Repr};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tokio::time::sleep;

use crate::proxy_manager::ManageTask;

pub const ICMP_HEADER_LEN: usize = 8;
pub const ICMP_MAX_PACKET_SIZE: usize = 1500;
pub const ICMP_TIMEOUT_SECS: u64 = 60;
pub const ICMP_WORKER_CHANNEL_CAPACITY: usize = 64;
/// Maximum consecutive receive operations before yielding to other tasks.
pub const WORKER_MAX_ITERATIONS: usize = 100;

#[derive(Clone)]
pub struct IcmpPayload {
    pub data: Bytes,
    pub hop_limit: u8,
}

/// Tasks from asynchronous ICMP workers to the proxy manager.
pub enum IcmpTask {
    /// An inbound ICMP packet received from an external network to be forwarded to the guest.
    Inbound { src_ip: Ipv4Addr, guest_ip: Ipv4Addr, payload: IcmpPayload },
    /// Notification that an ICMP worker has cleanly exited.
    Exit { key: IcmpKey },
}

pub enum IcmpWorkerTask {
    SendOutbound { payload: IcmpPayload },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct IcmpKey {
    pub ident: u16,
    pub dst_ip: Ipv4Addr,
}

#[derive(Debug)]
pub struct IcmpWorker {
    pub key: IcmpKey,
    pub guest_ip: Ipv4Addr,
}

impl TryFrom<&[u8]> for IcmpWorker {
    type Error = anyhow::Error;

    fn try_from(packet: &[u8]) -> Result<Self, Self::Error> {
        let ipv4_packet = Ipv4Packet::new_checked(packet)?;
        if ipv4_packet.more_frags() || ipv4_packet.frag_offset() > 0 {
            anyhow::bail!("Received ICMP packet larger than MAX_PACKET_SIZE");
        }
        if ipv4_packet.next_header() != smoltcp::wire::IpProtocol::Icmp {
            anyhow::bail!("Not an ICMP packet");
        }
        let icmp_packet = Icmpv4Packet::new_checked(ipv4_packet.payload())?;
        if icmp_packet.msg_type() != smoltcp::wire::Icmpv4Message::EchoRequest {
            anyhow::bail!("Not an ICMP Echo Request");
        }

        Ok(IcmpWorker {
            key: IcmpKey { ident: icmp_packet.echo_ident(), dst_ip: ipv4_packet.dst_addr() },
            guest_ip: ipv4_packet.src_addr(),
        })
    }
}

struct WorkerExitGuard {
    key: IcmpKey,
    manage_task_tx: mpsc::UnboundedSender<ManageTask>,
}

impl Drop for WorkerExitGuard {
    fn drop(&mut self) {
        let _ = self.manage_task_tx.send(ManageTask::Icmp(IcmpTask::Exit { key: self.key }));
    }
}

impl IcmpWorker {
    pub fn start(
        self,
        manage_task_tx: mpsc::UnboundedSender<ManageTask>,
    ) -> Result<mpsc::Sender<IcmpWorkerTask>> {
        let addr = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0);
        let socket = socket2::Socket::new(
            socket2::Domain::IPV4,
            socket2::Type::DGRAM,
            Some(socket2::Protocol::ICMPV4),
        )?;

        socket.bind(&addr.into())?;
        socket.set_nonblocking(true)?;
        setsockopt(&socket, sockopt::Ipv4RecvTtl, &true)?;
        setsockopt(&socket, sockopt::Ipv4RecvErr, &true)?;
        let tokio_socket = Arc::new(UdpSocket::from_std(socket.into())?);

        let (tx, mut rx) = mpsc::channel(ICMP_WORKER_CHANNEL_CAPACITY);

        tokio::spawn(async move {
            let mut this = self;
            let _guard = WorkerExitGuard { key: this.key, manage_task_tx: manage_task_tx.clone() };
            let mut buf = [0u8; ICMP_MAX_PACKET_SIZE];
            let dst_sockaddr = SocketAddrV4::new(this.key.dst_ip, 0);
            if let Err(e) = tokio_socket.connect(dst_sockaddr).await {
                error!("IcmpWorker connect failed: {}", e);
                return;
            }

            let mut sleep_timer = Box::pin(sleep(Duration::from_secs(ICMP_TIMEOUT_SECS)));
            loop {
                if let Err(e) = this
                    .run_once(
                        &mut rx,
                        &tokio_socket,
                        &manage_task_tx,
                        &mut buf,
                        sleep_timer.as_mut(),
                    )
                    .await
                {
                    error!("IcmpWorker for ident {} exiting: {:#}", this.key.ident, e);
                    break;
                }
            }
        });
        Ok(tx)
    }

    async fn run_once(
        &mut self,
        rx: &mut mpsc::Receiver<IcmpWorkerTask>,
        socket: &UdpSocket,
        manage_task_tx: &mpsc::UnboundedSender<ManageTask>,
        buf: &mut [u8; ICMP_MAX_PACKET_SIZE],
        mut sleep_timer: std::pin::Pin<&mut tokio::time::Sleep>,
    ) -> Result<()> {
        tokio::select! {
            res = rx.recv() => {
                match res {
                    Some(IcmpWorkerTask::SendOutbound { payload: p }) => {
                        sleep_timer.as_mut().reset(tokio::time::Instant::now() + Duration::from_secs(ICMP_TIMEOUT_SECS));
                        let _ = socket.set_ttl(p.hop_limit as u32);
                        if let Err(e) = socket.send(&p.data).await {
                            warn!("socket.send failed: {}", e);
                        }
                    }
                    None => anyhow::bail!("Worker channel closed"),
                }
            }
            res = socket.ready(tokio::io::Interest::READABLE | tokio::io::Interest::ERROR) => {
                res.context("IcmpWorker socket ready failed")?;
                let mut iterations = 0;
                loop {
                    iterations += 1;
                    if iterations > WORKER_MAX_ITERATIONS {
                        break;
                    }
                    match try_receive_any_icmp(
                        socket,
                        self.key.ident,
                        self.guest_ip,
                        self.key.dst_ip,
                        buf,
                    ) {
                        Ok(Some(IcmpReceiveResult::Packet(payload))) => {
                            sleep_timer.as_mut().reset(
                                tokio::time::Instant::now()
                                    + Duration::from_secs(ICMP_TIMEOUT_SECS),
                            );
                            manage_task_tx
                                .send(ManageTask::Icmp(IcmpTask::Inbound {
                                    src_ip: self.key.dst_ip,
                                    guest_ip: self.guest_ip,
                                    payload,
                                }))
                                .map_err(|_| anyhow::anyhow!("Failed to send inbound ICMP task to proxy manager: channel closed"))?;
                        }
                        Ok(Some(IcmpReceiveResult::ErrorPacket(src_ip, payload))) => {
                            manage_task_tx
                                .send(ManageTask::Icmp(IcmpTask::Inbound {
                                    src_ip,
                                    guest_ip: self.guest_ip,
                                    payload,
                                }))
                                .map_err(|_| anyhow::anyhow!("Failed to send inbound ICMP error task to proxy manager: channel closed"))?;
                        }
                        Ok(None) => {}
                        Err(e)
                            if e.kind() == std::io::ErrorKind::WouldBlock
                                || e.kind() == std::io::ErrorKind::Interrupted =>
                        {
                            break;
                        }
                        Err(e) => {
                            return Err(e).context("IcmpWorker fatal recv error");
                        }
                    }
                }
            }
            _ = &mut sleep_timer => {
                anyhow::bail!("IcmpWorker timeout");
            }
        }
        Ok(())
    }
}

enum IcmpReceiveResult {
    Packet(IcmpPayload),
    ErrorPacket(Ipv4Addr, IcmpPayload),
}

fn try_receive_any_icmp(
    socket: &UdpSocket,
    ident: u16,
    guest_ip: Ipv4Addr,
    dst_ip: Ipv4Addr,
    buf: &mut [u8; ICMP_MAX_PACKET_SIZE],
) -> std::io::Result<Option<IcmpReceiveResult>> {
    let mut got_wouldblock = false;
    let mut non_block_err = None;

    let pkt_res = socket
        .try_io(tokio::io::Interest::READABLE, || try_receive_icmp_packet_raw(socket, ident, buf));
    match pkt_res {
        Ok(Some(p)) => return Ok(Some(IcmpReceiveResult::Packet(p))),
        Ok(None) => {}
        Err(e) => {
            if e.kind() == std::io::ErrorKind::WouldBlock
                || e.kind() == std::io::ErrorKind::Interrupted
            {
                got_wouldblock = true;
            } else {
                non_block_err = Some(e);
            }
        }
    }

    let err_res = socket.try_io(tokio::io::Interest::ERROR, || {
        try_receive_icmp_error_packet_raw(socket, ident, guest_ip, dst_ip, buf)
    });
    match err_res {
        Ok(Some((ip, p))) => return Ok(Some(IcmpReceiveResult::ErrorPacket(ip, p))),
        Ok(None) => {}
        Err(e) => {
            if e.kind() == std::io::ErrorKind::WouldBlock
                || e.kind() == std::io::ErrorKind::Interrupted
            {
                got_wouldblock = true;
            } else if non_block_err.is_none() {
                non_block_err = Some(e);
            }
        }
    }

    if let Some(e) = non_block_err {
        Err(e)
    } else if got_wouldblock {
        Err(std::io::Error::from(std::io::ErrorKind::WouldBlock))
    } else {
        Ok(None)
    }
}

fn try_receive_icmp_packet_raw(
    socket: &UdpSocket,
    ident: u16,
    buf: &mut [u8; ICMP_MAX_PACKET_SIZE],
) -> std::io::Result<Option<IcmpPayload>> {
    let mut hop_limit = crate::proxy_manager::IPV4_DEFAULT_HOP_LIMIT;
    let mut iov: [std::io::IoSliceMut<'_>; 1] = [std::io::IoSliceMut::new(buf)];
    let mut cmsg_space = nix::cmsg_space!(libc::c_int);

    let read_len = match nix::sys::socket::recvmsg::<()>(
        socket.as_raw_fd(),
        &mut iov,
        Some(&mut cmsg_space),
        nix::sys::socket::MsgFlags::empty(),
    ) {
        Ok(msg) => {
            if let Ok(cmsgs) = msg.cmsgs() {
                for cmsg in cmsgs {
                    if let nix::sys::socket::ControlMessageOwned::Ipv4Ttl(ttl) = cmsg {
                        hop_limit = ttl as u8;
                        break;
                    }
                }
            }
            msg.bytes
        }
        Err(nix::errno::Errno::EAGAIN) => {
            return Err(std::io::Error::from(std::io::ErrorKind::WouldBlock));
        }
        Err(e) => return Err(std::io::Error::from_raw_os_error(e as i32)),
    };

    if read_len == 0 {
        return Err(std::io::Error::from(std::io::ErrorKind::UnexpectedEof));
    }

    let mut out_buf = BytesMut::with_capacity(read_len);
    out_buf.extend_from_slice(&buf[..read_len]);
    match Icmpv4Packet::new_checked(&mut out_buf[..read_len]) {
        Ok(mut icmp_packet) => {
            icmp_packet.set_echo_ident(ident);
            icmp_packet.fill_checksum();
        }
        Err(e) => {
            warn!("Received invalid ICMP packet: {}", e);
            return Ok(None);
        }
    }

    Ok(Some(IcmpPayload { data: out_buf.freeze(), hop_limit }))
}

fn try_receive_icmp_error_packet_raw(
    socket: &UdpSocket,
    ident: u16,
    guest_ip: Ipv4Addr,
    dst_ip: Ipv4Addr,
    buf: &mut [u8; ICMP_MAX_PACKET_SIZE],
) -> std::io::Result<Option<(Ipv4Addr, IcmpPayload)>> {
    let mut hop_limit = crate::proxy_manager::IPV4_DEFAULT_HOP_LIMIT;
    let mut offender_ip = None;
    let mut ee_type = 0u8;
    let mut ee_code = 0u8;

    let mut iov = [std::io::IoSliceMut::new(buf)];
    let mut cmsg_space = nix::cmsg_space!(libc::sock_extended_err, libc::sockaddr_in, libc::c_int);

    let read_len = match nix::sys::socket::recvmsg::<()>(
        socket.as_raw_fd(),
        &mut iov,
        Some(&mut cmsg_space),
        nix::sys::socket::MsgFlags::MSG_ERRQUEUE,
    ) {
        Ok(msg) => {
            if let Ok(cmsgs) = msg.cmsgs() {
                for cmsg in cmsgs {
                    match cmsg {
                        nix::sys::socket::ControlMessageOwned::Ipv4Ttl(ttl) => {
                            hop_limit = ttl as u8;
                        }
                        nix::sys::socket::ControlMessageOwned::Ipv4RecvErr(ext_err, err_addr)
                            if ext_err.ee_origin == libc::SO_EE_ORIGIN_ICMP =>
                        {
                            ee_type = ext_err.ee_type;
                            ee_code = ext_err.ee_code;
                            if let Some(addr) = err_addr {
                                offender_ip =
                                    Some(Ipv4Addr::from(addr.sin_addr.s_addr.to_ne_bytes()));
                            }
                        }
                        _ => {}
                    }
                }
            }
            msg.bytes
        }
        Err(nix::errno::Errno::EAGAIN) => {
            return Err(std::io::Error::from(std::io::ErrorKind::WouldBlock));
        }
        Err(e) => return Err(std::io::Error::from_raw_os_error(e as i32)),
    };

    let Some(src_ip) = offender_ip else {
        return Ok(None);
    };

    let max_orig_payload_len =
        ICMP_MAX_PACKET_SIZE.saturating_sub(ICMP_HEADER_LEN).saturating_sub(20);
    // Ensure we have at least ICMP_HEADER_LEN (8 bytes) so traceroute -I can match ident.
    let orig_payload_len = read_len.max(ICMP_HEADER_LEN).min(max_orig_payload_len);

    let orig_ipv4_repr = Ipv4Repr {
        src_addr: guest_ip,
        dst_addr: dst_ip,
        next_header: smoltcp::wire::IpProtocol::Icmp,
        payload_len: orig_payload_len,
        hop_limit: 1,
    };

    let orig_ip_header_len = orig_ipv4_repr.buffer_len();
    let total_len = ICMP_HEADER_LEN + orig_ip_header_len + orig_payload_len;

    let mut out_buf = BytesMut::zeroed(total_len);

    out_buf[0] = ee_type;
    out_buf[1] = ee_code;

    {
        let mut orig_ip_packet = Ipv4Packet::new_unchecked(
            &mut out_buf[ICMP_HEADER_LEN..ICMP_HEADER_LEN + orig_ip_header_len],
        );
        orig_ipv4_repr.emit(&mut orig_ip_packet, &smoltcp::phy::ChecksumCapabilities::default());
    }

    if read_len > 0 {
        let copy_len = read_len.min(orig_payload_len);
        out_buf
            [ICMP_HEADER_LEN + orig_ip_header_len..ICMP_HEADER_LEN + orig_ip_header_len + copy_len]
            .copy_from_slice(&buf[..copy_len]);
    }

    {
        let mut orig_icmp = Icmpv4Packet::new_unchecked(
            &mut out_buf[ICMP_HEADER_LEN + orig_ip_header_len..total_len],
        );
        if read_len < ICMP_HEADER_LEN {
            orig_icmp.set_msg_type(smoltcp::wire::Icmpv4Message::EchoRequest);
            orig_icmp.set_msg_code(0);
        }
        orig_icmp.set_echo_ident(ident);
        orig_icmp.fill_checksum();
    }

    {
        let mut icmp_packet = Icmpv4Packet::new_unchecked(&mut out_buf[..total_len]);
        icmp_packet.fill_checksum();
    }

    debug!(
        "Received ICMP error from {:?}: type={}, code={}, orig_len={}",
        offender_ip, ee_type, ee_code, read_len
    );

    Ok(Some((src_ip, IcmpPayload { data: out_buf.freeze(), hop_limit })))
}
#[cfg(test)]
mod tests {
    use super::*;
    use smoltcp::wire::Icmpv4Message;
    use std::time::Duration;
    use tokio::time::timeout;

    #[tokio::test]
    async fn test_icmp_worker_ping_loopback() {
        let (manage_task_tx, mut manage_task_rx) = mpsc::unbounded_channel();
        let loopback_ip = Ipv4Addr::from_octets([127, 0, 0, 1]);
        let guest_ip = Ipv4Addr::from_octets([10, 0, 0, 2]);

        let ident = 1234;
        let worker = IcmpWorker { key: IcmpKey { ident, dst_ip: loopback_ip }, guest_ip };

        let tx = worker.start(manage_task_tx).unwrap();

        let mut icmp_bytes = vec![0u8; 8 + 4];
        let mut icmp = Icmpv4Packet::new_unchecked(&mut icmp_bytes);
        icmp.set_msg_type(Icmpv4Message::EchoRequest);
        icmp.set_msg_code(0);
        icmp.set_echo_ident(ident);
        icmp.set_echo_seq_no(1);
        icmp.data_mut().copy_from_slice(b"ping");
        icmp.fill_checksum();

        let payload = IcmpPayload {
            data: bytes::Bytes::from(icmp_bytes),
            hop_limit: crate::proxy_manager::IPV4_DEFAULT_HOP_LIMIT,
        };
        tx.send(IcmpWorkerTask::SendOutbound { payload }).await.unwrap();

        let msg = timeout(Duration::from_secs(2), manage_task_rx.recv()).await;

        match msg {
            Ok(Some(ManageTask::Icmp(IcmpTask::Inbound {
                src_ip,
                payload: reply_payload,
                ..
            }))) => {
                assert_eq!(src_ip, loopback_ip);
                let icmp = Icmpv4Packet::new_checked(&reply_payload.data).unwrap();
                assert_eq!(icmp.echo_ident(), ident);
                assert_eq!(icmp.msg_type(), Icmpv4Message::EchoReply);
                assert_eq!(&icmp.into_inner()[8..12], b"ping");
            }
            Ok(Some(_other)) => panic!("Received unexpected ManageTask"),
            Ok(None) => panic!("Channel closed without message"),
            Err(e) => panic!("Timeout: {:?}", e),
        }
    }

    #[test]
    fn test_icmp_worker_try_from_errors() {
        use smoltcp::wire::{IpProtocol, Ipv4Repr};

        // 1. Non-ICMP protocol packet (UDP)
        let mut udp_pkt = vec![0u8; 28];
        let repr = Ipv4Repr {
            src_addr: smoltcp::wire::Ipv4Address::new(10, 0, 0, 2),
            dst_addr: smoltcp::wire::Ipv4Address::new(1, 1, 1, 1),
            next_header: IpProtocol::Udp,
            payload_len: 8,
            hop_limit: 64,
        };
        let mut ip_packet = Ipv4Packet::new_unchecked(&mut udp_pkt);
        repr.emit(&mut ip_packet, &smoltcp::phy::ChecksumCapabilities::default());
        assert!(IcmpWorker::try_from(udp_pkt.as_slice()).is_err());

        // 2. Fragmented packet (more_frags = true)
        let mut frag_pkt = vec![0u8; 28];
        let repr = Ipv4Repr {
            src_addr: smoltcp::wire::Ipv4Address::new(10, 0, 0, 2),
            dst_addr: smoltcp::wire::Ipv4Address::new(1, 1, 1, 1),
            next_header: IpProtocol::Icmp,
            payload_len: 8,
            hop_limit: 64,
        };
        let mut ip_packet = Ipv4Packet::new_unchecked(&mut frag_pkt);
        repr.emit(&mut ip_packet, &smoltcp::phy::ChecksumCapabilities::default());
        ip_packet.set_more_frags(true);
        let err = IcmpWorker::try_from(frag_pkt.as_slice()).unwrap_err();
        assert!(err.to_string().contains("Received ICMP packet larger than MAX_PACKET_SIZE"));

        // 3. Non-EchoRequest ICMP packet (EchoReply)
        let mut reply_pkt = vec![0u8; 28];
        let mut ip_packet = Ipv4Packet::new_unchecked(&mut reply_pkt);
        repr.emit(&mut ip_packet, &smoltcp::phy::ChecksumCapabilities::default());
        let mut icmp = Icmpv4Packet::new_unchecked(ip_packet.payload_mut());
        icmp.set_msg_type(Icmpv4Message::EchoReply);
        icmp.set_msg_code(0);
        icmp.fill_checksum();
        let err = IcmpWorker::try_from(reply_pkt.as_slice()).unwrap_err();
        assert!(err.to_string().contains("Not an ICMP Echo Request"));
    }

    // Note: This test does not provide any CQ coverage since Android gerrit does not have internet
    // connection. It is still useful for local development.
    #[tokio::test]
    async fn test_icmp_worker_traceroute_ttl_exceeded() {
        let dst_ip = Ipv4Addr::from_octets([8, 8, 8, 8]);

        if std::net::UdpSocket::bind("0.0.0.0:0").unwrap().connect((dst_ip, 53)).is_err() {
            println!(
                "Skipping test_icmp_worker_traceroute_ttl_exceeded: {} is not reachable.",
                dst_ip
            );
            return;
        }

        let (manage_task_tx, mut manage_task_rx) = mpsc::unbounded_channel();
        let guest_ip = Ipv4Addr::from_octets([10, 0, 0, 2]);

        let ident = 5678;
        let worker = IcmpWorker { key: IcmpKey { ident, dst_ip }, guest_ip };

        let tx = worker.start(manage_task_tx).unwrap();

        let mut icmp_bytes = vec![0u8; 8 + 4];
        icmp_bytes[0] = 8; // Type: Echo Request
        icmp_bytes[1] = 0; // Code: 0
        icmp_bytes[4] = (ident >> 8) as u8;
        icmp_bytes[5] = (ident & 0xff) as u8;
        icmp_bytes[6] = 0;
        icmp_bytes[7] = 1;
        icmp_bytes[8..12].copy_from_slice(b"ping");

        let mut sum = 0u32;
        let mut i = 0;
        while i < icmp_bytes.len() {
            let b1 = icmp_bytes[i] as u32;
            let b2 = if i + 1 < icmp_bytes.len() { icmp_bytes[i + 1] as u32 } else { 0 };
            sum += (b1 << 8) | b2;
            i += 2;
        }
        while (sum >> 16) != 0 {
            sum = (sum & 0xffff) + (sum >> 16);
        }
        let checksum = !sum as u16;
        icmp_bytes[2] = (checksum >> 8) as u8;
        icmp_bytes[3] = (checksum & 0xff) as u8;

        let payload = IcmpPayload { data: bytes::Bytes::from(icmp_bytes), hop_limit: 1 };
        tx.send(IcmpWorkerTask::SendOutbound { payload }).await.unwrap();

        let msg = timeout(Duration::from_secs(2), manage_task_rx.recv()).await;

        match msg {
            Ok(Some(ManageTask::Icmp(IcmpTask::Inbound {
                src_ip,
                payload: reply_payload,
                ..
            }))) => {
                assert_ne!(src_ip, dst_ip);
                let icmp = Icmpv4Packet::new_checked(&reply_payload.data).unwrap();
                assert_eq!(icmp.msg_type(), Icmpv4Message::TimeExceeded);
                let min_expected_len = ICMP_HEADER_LEN + 20 + ICMP_HEADER_LEN;
                assert!(
                    reply_payload.data.len() >= min_expected_len,
                    "Received ICMP error packet is shorter than expected minimum length: {} < {}",
                    reply_payload.data.len(),
                    min_expected_len
                );
                let orig_payload = &reply_payload.data[ICMP_HEADER_LEN + 20..];
                let orig_icmp = Icmpv4Packet::new_checked(orig_payload).unwrap();
                assert_eq!(orig_icmp.echo_ident(), ident);
            }
            Ok(Some(_other)) => panic!("Received unexpected ManageTask"),
            Ok(None) => panic!("Channel closed without message"),
            Err(_) => {
                println!(
                    "Timeout waiting for ICMP Time Exceeded (no gateway or offline?), skipping test assertion"
                );
            }
        }
    }
}
