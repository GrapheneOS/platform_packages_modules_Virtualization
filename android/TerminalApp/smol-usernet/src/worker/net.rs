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

use std::fmt::Debug;
use std::hash::Hash;
use std::net::{Ipv4Addr, SocketAddrV4};
use std::os::unix::io::AsRawFd;
use std::sync::Arc;

use anyhow::Result;
use bytes::Bytes;
use log::warn;
use nix::sys::socket::{setsockopt, sockopt};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;

use crate::proxy_manager::ManageTask;
use crate::worker::icmp::IcmpKey;
use crate::worker::tcp::TcpKey;
use crate::worker::udp::UdpKey;

pub const DGRAM_MAX_PACKET_SIZE: usize = 1500;
pub const DGRAM_TIMEOUT_SECS: u64 = 60;
pub const DGRAM_CHANNEL_CAPACITY: usize = 64;
pub const DGRAM_WORKER_MAX_ITERATIONS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NetKey {
    Icmp(IcmpKey),
    Udp(UdpKey),
    Tcp(TcpKey),
}

impl From<IcmpKey> for NetKey {
    fn from(key: IcmpKey) -> Self {
        Self::Icmp(key)
    }
}

impl From<UdpKey> for NetKey {
    fn from(key: UdpKey) -> Self {
        Self::Udp(key)
    }
}

impl From<TcpKey> for NetKey {
    fn from(key: TcpKey) -> Self {
        Self::Tcp(key)
    }
}

#[derive(Debug)]
pub enum NetTask {
    IcmpInbound {
        src_ip: Ipv4Addr,
        guest_ip: Ipv4Addr,
        payload: PacketPayload,
    },
    UdpInbound {
        src_ip: Ipv4Addr,
        src_port: u16,
        guest_ip: Ipv4Addr,
        guest_port: u16,
        payload: PacketPayload,
    },
    TcpInbound {
        key: crate::worker::tcp::TcpKey,
        data: bytes::Bytes,
    },
    TcpOutboundAcked {
        key: crate::worker::tcp::TcpKey,
        datalen: usize,
    },
    TcpHostClosed {
        key: crate::worker::tcp::TcpKey,
    },
    Exit {
        key: NetKey,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PacketPayload {
    pub data: Bytes,
    pub hop_limit: u8,
}

#[derive(Debug)]
pub enum NetWorkerTask {
    SendOutbound { payload: PacketPayload },
    TcpSendOutbound { data: Bytes },
    TcpInboundAcked { len: usize },
    TcpGuestClosed,
}

/// A network worker manages a session securely across the sandbox boundary.
pub trait NetWorker: Sized {
    /// The hash key to identify the worker.
    type Key: Copy + Eq + Hash + Debug + Into<NetKey>;

    /// Returns the hash key.
    fn key(&self) -> Self::Key;

    /// Start the worker thread(s). Must be called on a tokio runtime.
    ///
    /// Returns channels to send tasks to the worker thread(s).
    fn start(
        self,
        manage_task_tx: mpsc::UnboundedSender<ManageTask>,
    ) -> Result<mpsc::Sender<NetWorkerTask>>;
}

pub struct WorkerExitGuard<F: FnOnce()> {
    cleanup: Option<F>,
}

impl<F: FnOnce()> WorkerExitGuard<F> {
    pub fn new(cleanup: F) -> Self {
        Self { cleanup: Some(cleanup) }
    }
}

impl<F: FnOnce()> Drop for WorkerExitGuard<F> {
    fn drop(&mut self) {
        if let Some(f) = self.cleanup.take() {
            f();
        }
    }
}

pub fn create_nonblocking_dgram_socket(protocol: socket2::Protocol) -> Result<Arc<UdpSocket>> {
    let addr = SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0);
    let socket = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::DGRAM, Some(protocol))?;

    socket.bind(&addr.into())?;
    socket.set_nonblocking(true)?;
    setsockopt(&socket, sockopt::Ipv4RecvTtl, &true)?;
    setsockopt(&socket, sockopt::Ipv4RecvErr, &true)?;
    Ok(Arc::new(UdpSocket::from_std(socket.into())?))
}

pub fn try_receive_dgram_packet_raw(
    socket: &UdpSocket,
    buf: &mut [u8],
) -> std::io::Result<Option<(usize, u8)>> {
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

    Ok(Some((read_len, hop_limit)))
}

#[derive(Debug)]
pub struct RawIcmpError {
    pub offender_ip: Ipv4Addr,
    pub ee_type: u8,
    pub ee_code: u8,
    pub hop_limit: u8,
    pub read_len: usize,
}

pub fn try_receive_dgram_error_raw(
    socket: &UdpSocket,
    buf: &mut [u8],
) -> std::io::Result<Option<RawIcmpError>> {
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
        if read_len > 0 {
            warn!("MSG_ERRQUEUE received read_len={} but offender_ip is None", read_len);
        }
        return Ok(None);
    };

    Ok(Some(RawIcmpError { offender_ip: src_ip, ee_type, ee_code, hop_limit, read_len }))
}

pub fn try_receive_any_dgram<R>(
    socket: &UdpSocket,
    buf: &mut [u8],
    mut recv_packet: impl FnMut(&UdpSocket, &mut [u8]) -> std::io::Result<Option<R>>,
    mut recv_error: impl FnMut(&UdpSocket, &mut [u8]) -> std::io::Result<Option<R>>,
) -> std::io::Result<Option<R>> {
    let mut got_wouldblock = false;
    let mut non_block_err = None;

    match socket.try_io(tokio::io::Interest::READABLE, || recv_packet(socket, buf)) {
        Ok(Some(p)) => return Ok(Some(p)),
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

    match socket.try_io(tokio::io::Interest::ERROR, || recv_error(socket, buf)) {
        Ok(Some(p)) => return Ok(Some(p)),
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
