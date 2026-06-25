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

use anyhow::Result;
use bytes::{Bytes, BytesMut};
use log::{error, warn};
use nix::sys::socket::{setsockopt, sockopt};
use smoltcp::wire::{Icmpv4Packet, Ipv4Packet};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tokio::time::sleep;

use crate::proxy_manager::ManageTask;

pub const ICMP_MAX_PACKET_SIZE: usize = 1500;
pub const ICMP_TIMEOUT_SECS: u64 = 60;
pub const ICMP_WORKER_CHANNEL_CAPACITY: usize = 64;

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
                    error!("IcmpWorker for ident {} exiting: {}", this.key.ident, e);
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
            res = socket.readable() => {
                if res.is_ok() {
                    loop {
                        match try_receive_icmp_packet(socket, self.key.ident, buf) {
                            Ok(Some(payload)) => {
                                sleep_timer
                                    .as_mut()
                                    .reset(tokio::time::Instant::now() + Duration::from_secs(ICMP_TIMEOUT_SECS));
                                manage_task_tx
                                    .send(ManageTask::Icmp(IcmpTask::Inbound {
                                        src_ip: self.key.dst_ip,
                                        guest_ip: self.guest_ip,
                                        payload,
                                    }))
                                    .map_err(|_| anyhow::anyhow!("Failed to send inbound ICMP task to proxy manager: channel closed"))?;
                            }
                            Ok(None) => {
                                // Received an empty or invalid packet, continue draining
                            }
                            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::Interrupted => {
                                // Socket is drained or interrupted, wait for next readable event
                                break;
                            }
                            Err(e) => {
                                anyhow::bail!("IcmpWorker recvmsg failed: {}", e);
                            }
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

fn try_receive_icmp_packet(
    socket: &UdpSocket,
    ident: u16,
    buf: &mut [u8; ICMP_MAX_PACKET_SIZE],
) -> std::io::Result<Option<IcmpPayload>> {
    let mut hop_limit = crate::proxy_manager::IPV4_DEFAULT_HOP_LIMIT;

    let read_len = socket.try_io(tokio::io::Interest::READABLE, || {
        let mut iov = [std::io::IoSliceMut::new(buf)];
        let mut cmsg_space = nix::cmsg_space!(libc::c_int);

        match nix::sys::socket::recvmsg::<()>(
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
                Ok(msg.bytes)
            }
            Err(nix::errno::Errno::EAGAIN) => {
                Err(std::io::Error::from(std::io::ErrorKind::WouldBlock))
            }
            Err(e) => Err(std::io::Error::from_raw_os_error(e as i32)),
        }
    })?;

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
}
