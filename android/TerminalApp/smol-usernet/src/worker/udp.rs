// Copyright 2026 The Android Open Source Project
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

use std::net::{Ipv4Addr, SocketAddrV4};
use std::time::Duration;

use anyhow::{Context, Result};
use bytes::{Bytes, BytesMut};
use log::{debug, error, warn};
use smoltcp::wire::{Icmpv4Packet, Ipv4Packet, Ipv4Repr, UdpPacket};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tokio::time::sleep;

use crate::proxy_manager::ManageTask;
use crate::worker::icmp::ICMP_HEADER_LEN;
use crate::worker::net::{
    DGRAM_CHANNEL_CAPACITY, DGRAM_MAX_PACKET_SIZE, DGRAM_TIMEOUT_SECS, DGRAM_WORKER_MAX_ITERATIONS,
    NetTask, NetWorker, NetWorkerTask, PacketPayload, WorkerExitGuard,
    create_nonblocking_dgram_socket, try_receive_any_dgram, try_receive_dgram_error_raw,
    try_receive_dgram_packet_raw,
};

pub const UDP_HEADER_LEN: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct UdpKey {
    pub src_port: u16,
    pub dst_ip: Ipv4Addr,
    pub dst_port: u16,
}

#[derive(Debug)]
pub struct UdpWorker {
    pub key: UdpKey,
    pub guest_ip: Ipv4Addr,
}

impl TryFrom<&[u8]> for UdpWorker {
    type Error = anyhow::Error;

    fn try_from(packet: &[u8]) -> Result<Self, Self::Error> {
        let ipv4_packet = Ipv4Packet::new_checked(packet)?;
        if ipv4_packet.more_frags() || ipv4_packet.frag_offset() > 0 {
            anyhow::bail!("Received UDP packet larger than MAX_PACKET_SIZE or fragmented");
        }
        if ipv4_packet.next_header() != smoltcp::wire::IpProtocol::Udp {
            anyhow::bail!("Not a UDP packet");
        }
        let udp_packet = UdpPacket::new_checked(ipv4_packet.payload())?;

        Ok(UdpWorker {
            key: UdpKey {
                src_port: udp_packet.src_port(),
                dst_ip: ipv4_packet.dst_addr().into(),
                dst_port: udp_packet.dst_port(),
            },
            guest_ip: ipv4_packet.src_addr().into(),
        })
    }
}

impl NetWorker for UdpWorker {
    type Key = UdpKey;

    fn key(&self) -> Self::Key {
        self.key
    }

    fn start(
        self,
        manage_task_tx: mpsc::UnboundedSender<ManageTask>,
    ) -> Result<mpsc::Sender<NetWorkerTask>> {
        let tokio_socket = create_nonblocking_dgram_socket(socket2::Protocol::UDP)?;

        let (tx, mut rx) = mpsc::channel(DGRAM_CHANNEL_CAPACITY);

        tokio::spawn(async move {
            let mut this = self;
            let manage_task_tx_clone = manage_task_tx.clone();
            let key_copy = this.key;
            let _guard = WorkerExitGuard::new(move || {
                let _ = manage_task_tx_clone
                    .send(ManageTask::Net(NetTask::Exit { key: key_copy.into() }));
            });
            let mut buf = [0u8; DGRAM_MAX_PACKET_SIZE];
            let dst_sockaddr = SocketAddrV4::new(this.key.dst_ip, this.key.dst_port);
            if let Err(e) = tokio_socket.connect(dst_sockaddr).await {
                error!("connect failed for {:?}: {}", this.key, e);
                return;
            }

            let mut sleep_timer = Box::pin(sleep(Duration::from_secs(DGRAM_TIMEOUT_SECS)));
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
                    error!("{:?} exiting: {:#}", this.key, e);
                    break;
                }
            }
        });
        Ok(tx)
    }
}

impl UdpWorker {
    async fn run_once(
        &mut self,
        rx: &mut mpsc::Receiver<NetWorkerTask>,
        socket: &UdpSocket,
        manage_task_tx: &mpsc::UnboundedSender<ManageTask>,
        buf: &mut [u8; DGRAM_MAX_PACKET_SIZE],
        mut sleep_timer: std::pin::Pin<&mut tokio::time::Sleep>,
    ) -> Result<()> {
        tokio::select! {
            res = rx.recv() => {
                match res {
                    Some(NetWorkerTask::SendOutbound { payload: p }) => {
                        sleep_timer.as_mut().reset(tokio::time::Instant::now() + Duration::from_secs(DGRAM_TIMEOUT_SECS));
                        let _ = socket.set_ttl(p.hop_limit as u32);
                        if let Err(e) = socket.send(&p.data).await {
                            warn!("socket.send failed for UDP worker {:?}: {}", self.key, e);
                        }
                    }
                    None => anyhow::bail!("Worker channel closed"),
                    _ => {} // Ignore TCP variants
                }
            }
            res = socket.ready(tokio::io::Interest::READABLE | tokio::io::Interest::ERROR) => {
                res.context("UdpWorker socket ready failed")?;
                let mut iterations = 0;
                loop {
                    iterations += 1;
                    if iterations > DGRAM_WORKER_MAX_ITERATIONS {
                        break;
                    }
                    match try_receive_any_udp(socket, self.key, self.guest_ip, buf) {
                        Ok(Some(UdpReceiveResult::Packet(payload))) => {
                            sleep_timer.as_mut().reset(
                                tokio::time::Instant::now()
                                    + Duration::from_secs(DGRAM_TIMEOUT_SECS),
                            );
                            if manage_task_tx
                                .send(ManageTask::Net(NetTask::UdpInbound {
                                    src_ip: self.key.dst_ip,
                                    src_port: self.key.dst_port,
                                    guest_ip: self.guest_ip,
                                    guest_port: self.key.src_port,
                                    payload,
                                }))
                                .is_err()
                            {
                                error!("Failed to send inbound UDP task to proxy manager");
                                return Err(anyhow::anyhow!("channel closed"));
                            }
                        }
                        Ok(Some(UdpReceiveResult::ErrorPacket(offender_ip, icmp_payload))) => {
                            if manage_task_tx
                                .send(ManageTask::Net(NetTask::IcmpInbound {
                                    src_ip: offender_ip,
                                    guest_ip: self.guest_ip,
                                    payload: icmp_payload,
                                }))
                                .is_err()
                            {
                                error!("Failed to send inbound UDP->ICMP error task to proxy manager");
                                return Err(anyhow::anyhow!("channel closed"));
                            }
                        }
                        Ok(None) => {}
                        Err(e)
                            if e.kind() == std::io::ErrorKind::WouldBlock
                                || e.kind() == std::io::ErrorKind::Interrupted =>
                        {
                            break;
                        }
                        Err(e) => {
                            return Err(e).context("UdpWorker fatal recv error");
                        }
                    }
                }
            }
            _ = &mut sleep_timer => {
                anyhow::bail!("UdpWorker timeout");
            }
        }
        Ok(())
    }
}

enum UdpReceiveResult {
    Packet(PacketPayload),
    ErrorPacket(Ipv4Addr, PacketPayload),
}

fn try_receive_any_udp(
    socket: &UdpSocket,
    key: UdpKey,
    guest_ip: Ipv4Addr,
    buf: &mut [u8; DGRAM_MAX_PACKET_SIZE],
) -> std::io::Result<Option<UdpReceiveResult>> {
    try_receive_any_dgram(
        socket,
        buf,
        |sock, b| match try_receive_udp_packet_raw(sock, b)? {
            Some(payload) => Ok(Some(UdpReceiveResult::Packet(payload))),
            None => Ok(None),
        },
        |sock, b| match try_receive_udp_error_packet_raw(sock, key, guest_ip, b)? {
            Some((ip, p)) => Ok(Some(UdpReceiveResult::ErrorPacket(ip, p))),
            None => Ok(None),
        },
    )
}

fn try_receive_udp_packet_raw(
    socket: &UdpSocket,
    buf: &mut [u8],
) -> std::io::Result<Option<PacketPayload>> {
    let Some((read_len, hop_limit)) = try_receive_dgram_packet_raw(socket, buf)? else {
        return Ok(None);
    };

    Ok(Some(PacketPayload { data: Bytes::copy_from_slice(&buf[..read_len]), hop_limit }))
}

fn try_receive_udp_error_packet_raw(
    socket: &UdpSocket,
    key: UdpKey,
    guest_ip: Ipv4Addr,
    buf: &mut [u8],
) -> std::io::Result<Option<(Ipv4Addr, PacketPayload)>> {
    let Some(err_info) = try_receive_dgram_error_raw(socket, buf)? else {
        return Ok(None);
    };

    debug!(
        "read_len={}, offender_ip={:?}, ee_type={}, ee_code={}",
        err_info.read_len, err_info.offender_ip, err_info.ee_type, err_info.ee_code
    );

    let src_ip = err_info.offender_ip;

    // Determine if the kernel error queue payload in `buf` includes the original IPv4 header or
    // only the UDP header/data.
    let orig_udp_data = match Ipv4Packet::new_checked(&buf[..err_info.read_len]) {
        Ok(ip) if ip.next_header() == smoltcp::wire::IpProtocol::Udp => ip.payload(),
        _ => &buf[..err_info.read_len],
    };

    let max_orig_payload_len =
        DGRAM_MAX_PACKET_SIZE.saturating_sub(ICMP_HEADER_LEN).saturating_sub(20);
    // Ensure we have at least UDP_HEADER_LEN (8 bytes) so traceroute can match src_port/dst_port.
    let orig_payload_len = orig_udp_data.len().max(UDP_HEADER_LEN).min(max_orig_payload_len);

    let orig_ipv4_repr = Ipv4Repr {
        src_addr: guest_ip,
        dst_addr: key.dst_ip,
        next_header: smoltcp::wire::IpProtocol::Udp,
        payload_len: orig_payload_len,
        hop_limit: 1,
    };

    let orig_ip_header_len = orig_ipv4_repr.buffer_len();
    let total_len = ICMP_HEADER_LEN + orig_ip_header_len + orig_payload_len;

    let mut out_buf = BytesMut::zeroed(total_len);

    out_buf[0] = err_info.ee_type;
    out_buf[1] = err_info.ee_code;

    {
        let mut orig_ip_packet = Ipv4Packet::new_unchecked(
            &mut out_buf[ICMP_HEADER_LEN..ICMP_HEADER_LEN + orig_ip_header_len],
        );
        orig_ipv4_repr.emit(&mut orig_ip_packet, &smoltcp::phy::ChecksumCapabilities::default());
    }

    if !orig_udp_data.is_empty() {
        let copy_len = orig_udp_data.len().min(orig_payload_len);
        out_buf
            [ICMP_HEADER_LEN + orig_ip_header_len..ICMP_HEADER_LEN + orig_ip_header_len + copy_len]
            .copy_from_slice(&orig_udp_data[..copy_len]);
    }

    {
        let mut orig_udp =
            UdpPacket::new_unchecked(&mut out_buf[ICMP_HEADER_LEN + orig_ip_header_len..total_len]);
        orig_udp.set_src_port(key.src_port);
        orig_udp.set_dst_port(key.dst_port);
        orig_udp.set_len(orig_payload_len as u16);
        orig_udp.fill_checksum(&guest_ip.into(), &key.dst_ip.into());
    }

    {
        let mut icmp_packet = Icmpv4Packet::new_unchecked(&mut out_buf[..total_len]);
        icmp_packet.fill_checksum();
    }

    debug!(
        "Received UDP->ICMP error from {:?}: type={}, code={}, orig_len={}",
        src_ip, err_info.ee_type, err_info.ee_code, err_info.read_len
    );

    Ok(Some((src_ip, PacketPayload { data: out_buf.freeze(), hop_limit: err_info.hop_limit })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use smoltcp::wire::{IpProtocol, Ipv4Repr};
    use std::time::Duration;
    use tokio::time::timeout;

    #[tokio::test]
    async fn test_udp_worker_loopback() {
        let (manage_task_tx, mut manage_task_rx) = mpsc::unbounded_channel();
        let loopback_ip = Ipv4Addr::from_octets([127, 0, 0, 1]);
        let guest_ip = Ipv4Addr::from_octets([10, 0, 0, 2]);

        // Start a local echo server listening on loopback UDP
        let echo_server = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let server_port = echo_server.local_addr().unwrap().port();

        tokio::spawn(async move {
            let mut buf = [0u8; 1024];
            if let Ok((len, addr)) = echo_server.recv_from(&mut buf).await {
                let _ = echo_server.send_to(&buf[..len], addr).await;
            }
        });

        let key = UdpKey { src_port: 12345, dst_ip: loopback_ip, dst_port: server_port };
        let worker = UdpWorker { key, guest_ip };

        let tx = worker.start(manage_task_tx).unwrap();

        let payload = PacketPayload {
            data: Bytes::from(&b"hello udp"[..]),
            hop_limit: crate::proxy_manager::IPV4_DEFAULT_HOP_LIMIT,
        };
        tx.send(NetWorkerTask::SendOutbound { payload }).await.unwrap();

        let msg = timeout(Duration::from_secs(2), manage_task_rx.recv()).await;

        match msg {
            Ok(Some(ManageTask::Net(NetTask::UdpInbound {
                src_ip,
                src_port,
                guest_ip: g_ip,
                guest_port,
                payload: reply_payload,
            }))) => {
                assert_eq!(src_ip, loopback_ip);
                assert_eq!(src_port, server_port);
                assert_eq!(g_ip, guest_ip);
                assert_eq!(guest_port, 12345);
                assert_eq!(&reply_payload.data[..], b"hello udp");
            }
            Ok(Some(_other)) => panic!("Received unexpected ManageTask"),
            Ok(None) => panic!("Channel closed without message"),
            Err(e) => panic!("Timeout: {:?}", e),
        }
    }

    #[test]
    fn test_udp_worker_try_from_errors() {
        // 1. Non-UDP protocol packet (ICMP)
        let mut icmp_pkt = vec![0u8; 28];
        let repr = Ipv4Repr {
            src_addr: smoltcp::wire::Ipv4Address::new(10, 0, 0, 2),
            dst_addr: smoltcp::wire::Ipv4Address::new(1, 1, 1, 1),
            next_header: IpProtocol::Icmp,
            payload_len: 8,
            hop_limit: 64,
        };
        let mut ip_packet = Ipv4Packet::new_unchecked(&mut icmp_pkt);
        repr.emit(&mut ip_packet, &smoltcp::phy::ChecksumCapabilities::default());
        assert!(UdpWorker::try_from(icmp_pkt.as_slice()).is_err());

        // 2. Fragmented packet (more_frags = true)
        let mut frag_pkt = vec![0u8; 28];
        let repr = Ipv4Repr {
            src_addr: smoltcp::wire::Ipv4Address::new(10, 0, 0, 2),
            dst_addr: smoltcp::wire::Ipv4Address::new(1, 1, 1, 1),
            next_header: IpProtocol::Udp,
            payload_len: 8,
            hop_limit: 64,
        };
        let mut ip_packet = Ipv4Packet::new_unchecked(&mut frag_pkt);
        repr.emit(&mut ip_packet, &smoltcp::phy::ChecksumCapabilities::default());
        ip_packet.set_more_frags(true);
        let err = UdpWorker::try_from(frag_pkt.as_slice()).unwrap_err();
        assert!(
            err.to_string()
                .contains("Received UDP packet larger than MAX_PACKET_SIZE or fragmented")
        );
    }

    // Note: This test does not provide any CQ coverage since Android gerrit does not have internet
    // connection. It is still useful for local development.
    #[tokio::test]
    async fn test_udp_worker_traceroute_ttl_exceeded() {
        let dst_ip = Ipv4Addr::from_octets([8, 8, 8, 8]);

        if std::net::UdpSocket::bind("0.0.0.0:0").unwrap().connect((dst_ip, 33434)).is_err() {
            println!(
                "Skipping test_udp_worker_traceroute_ttl_exceeded: {} is not reachable.",
                dst_ip
            );
            return;
        }

        let (manage_task_tx, mut manage_task_rx) = mpsc::unbounded_channel();
        let guest_ip = Ipv4Addr::from_octets([10, 0, 0, 2]);

        let key = UdpKey { src_port: 33434, dst_ip, dst_port: 33435 };
        let worker = UdpWorker { key, guest_ip };

        let tx = worker.start(manage_task_tx).unwrap();

        let payload = PacketPayload { data: Bytes::from_static(b"probe"), hop_limit: 1 };
        tx.send(NetWorkerTask::SendOutbound { payload }).await.unwrap();

        let msg = timeout(Duration::from_secs(2), manage_task_rx.recv()).await;

        match msg {
            Ok(Some(ManageTask::Net(NetTask::IcmpInbound {
                src_ip,
                payload: reply_payload,
                ..
            }))) => {
                assert_ne!(src_ip, dst_ip);
                let icmp = Icmpv4Packet::new_checked(&reply_payload.data).unwrap();
                assert_eq!(icmp.msg_type(), smoltcp::wire::Icmpv4Message::TimeExceeded);
                let min_expected_len = ICMP_HEADER_LEN + 20 + UDP_HEADER_LEN;
                assert!(
                    reply_payload.data.len() >= min_expected_len,
                    "Received ICMP error packet is shorter than expected minimum length: {} < {}",
                    reply_payload.data.len(),
                    min_expected_len
                );
                let orig_payload = &reply_payload.data[ICMP_HEADER_LEN + 20..];
                let orig_udp = UdpPacket::new_checked(orig_payload).unwrap();
                assert_eq!(orig_udp.src_port(), key.src_port);
                assert_eq!(orig_udp.dst_port(), key.dst_port);
            }
            Ok(Some(_other)) => panic!("Received unexpected ManageTask"),
            Ok(None) => panic!("Channel closed without message"),
            Err(_) => {
                println!(
                    "Timeout waiting for UDP->ICMP Time Exceeded (no gateway or offline?), skipping test assertion"
                );
            }
        }
    }
}
