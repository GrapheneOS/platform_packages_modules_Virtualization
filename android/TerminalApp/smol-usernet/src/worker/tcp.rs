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

use std::net::{Ipv4Addr, SocketAddr};
use std::os::unix::io::{AsFd, AsRawFd};
use std::time::Duration;

use anyhow::{Context, Result, bail};
use bytes::{Bytes, BytesMut};
use log::{debug, error, info};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio::time::{Instant, sleep};

use crate::proxy_manager::ManageTask;
use crate::worker::net::{NetWorker, NetWorkerTask};

const TCP_WORKER_CHANNEL_CAPACITY: usize = 1024;
pub const TCP_WINDOW_SIZE: usize = 65536;
const TCP_HALF_WINDOW_SIZE: usize = TCP_WINDOW_SIZE / 2;
const TCP_CONGESTION_WINDOW_THRESHOLD: usize = TCP_HALF_WINDOW_SIZE;
const TCP_EIGHTH_WINDOW_SIZE: usize = TCP_WINDOW_SIZE / 8;

/// Lower bound for dynamic RTT timer polling interval (5 ms / 200 Hz).
const RTT_LB: Duration = Duration::from_millis(5);

/// Upper bound for dynamic RTT timer polling interval (200 ms / 5 Hz).
const RTT_UB: Duration = Duration::from_millis(200);

/// Default idle ACK polling duration when no initial RTT is available (5 ms).
const DEFAULT_ACK_SLEEP: Duration = Duration::from_millis(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct TcpKey {
    pub src_port: u16,
    pub dst_ip: Ipv4Addr,
    pub dst_port: u16,
}

/// Mode governing how outbound guest payload acknowledgments are relayed back to the smoltcp stack.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TcpAckMode {
    TransparentAck,
    PreemptiveAck,
}

pub enum OutboundTask {
    Data(Bytes),
    GuestClosed,
}

pub enum InboundStatus {
    Active,
    Eof,
}

/// Layout of Linux/Android kernel `struct tcp_info` from `<uapi/linux/tcp.h>`.
/// Defined explicitly here because the `libc` crate does not expose `tcp_info` for the Android
/// (`bionic`) target.
#[repr(C)]
#[derive(Debug, Copy, Clone, Default)]
struct TcpInfo {
    tcpi_state: u8,
    tcpi_ca_state: u8,
    tcpi_retransmits: u8,
    tcpi_probes: u8,
    tcpi_backoff: u8,
    tcpi_options: u8,
    tcpi_snd_rcv_wscale: u8,
    tcpi_rto: u32,
    tcpi_ato: u32,
    tcpi_snd_mss: u32,
    tcpi_rcv_mss: u32,
    tcpi_unacked: u32,
    tcpi_sacked: u32,
    tcpi_lost: u32,
    tcpi_retrans: u32,
    tcpi_fackets: u32,
    tcpi_last_data_sent: u32,
    tcpi_last_ack_sent: u32,
    tcpi_last_data_recv: u32,
    tcpi_last_ack_recv: u32,
    tcpi_pmtu: u32,
    tcpi_rcv_ssthresh: u32,
    tcpi_rtt: u32,
    tcpi_rttvar: u32,
    tcpi_snd_ssthresh: u32,
    tcpi_snd_cwnd: u32,
    tcpi_advmss: u32,
    tcpi_reordering: u32,
    tcpi_rcv_rtt: u32,
    tcpi_rcv_space: u32,
    tcpi_total_retrans: u32,
}

/// Gets `TcpInfo` from a Tokio TCP stream.
///
/// # Architectural Exception for IPC-T6-02 (Event-Driven Readiness vs. Polling)
/// While engineering guideline IPC-T6-02 generally prohibits inspecting kernel structures within
/// timer loops, virtualized user-mode networking requires an adaptive ACK switching strategy to
/// achieve performant TCP throughput without triggering host socket buffer bloat or severe RTT
/// throttling.
fn get_tcp_info<T: AsFd>(stream: &T) -> Result<TcpInfo> {
    let fd = stream.as_fd();
    let mut info = TcpInfo::default();
    let mut len = std::mem::size_of::<TcpInfo>() as libc::socklen_t;
    // SAFETY: The socket fd is valid and &mut info points to sufficient writable memory.
    let ret = unsafe {
        libc::getsockopt(
            fd.as_raw_fd(),
            libc::SOL_TCP,
            libc::TCP_INFO,
            &mut info as *mut _ as *mut libc::c_void,
            &mut len,
        )
    };
    if ret < 0 {
        Err(anyhow::anyhow!("getsockopt failed: {}", std::io::Error::last_os_error()))
    } else {
        Ok(info)
    }
}

pub struct TcpWorker {
    key: TcpKey,
    addr: SocketAddr,
}

impl TcpWorker {
    pub fn new(key: TcpKey, addr: SocketAddr) -> Self {
        Self { key, addr }
    }
}

impl NetWorker for TcpWorker {
    type Key = TcpKey;
    fn key(&self) -> Self::Key {
        self.key
    }

    fn start(
        self,
        manage_task_tx: mpsc::UnboundedSender<ManageTask>,
    ) -> anyhow::Result<mpsc::Sender<NetWorkerTask>> {
        let (tx, mut rx) = mpsc::channel::<NetWorkerTask>(TCP_WORKER_CHANNEL_CAPACITY);
        let (outbound_data_tx, outbound_data_rx) =
            mpsc::channel::<OutboundTask>(TCP_WORKER_CHANNEL_CAPACITY);
        let (inbound_acked_datalen_tx, inbound_acked_datalen_rx) =
            mpsc::channel(TCP_WORKER_CHANNEL_CAPACITY);

        tokio::spawn(async move {
            while let Some(task) = rx.recv().await {
                match task {
                    NetWorkerTask::TcpSendOutbound { data } => {
                        let _ = outbound_data_tx.send(OutboundTask::Data(data)).await;
                    }
                    NetWorkerTask::TcpGuestClosed => {
                        let _ = outbound_data_tx.send(OutboundTask::GuestClosed).await;
                    }
                    NetWorkerTask::TcpInboundAcked { len } => {
                        let _ = inbound_acked_datalen_tx.send(len).await;
                    }
                    _ => {}
                }
            }
        });

        let key = self.key;
        let addr = self.addr;

        tokio::spawn(async move {
            match TcpStream::connect(addr).await {
                Ok(stream) => {
                    let _ = stream.set_nodelay(true);
                    run_tcp_worker(
                        stream,
                        key,
                        manage_task_tx,
                        outbound_data_rx,
                        inbound_acked_datalen_rx,
                    )
                    .await;
                }
                Err(e) => {
                    error!("Failed to connect to {:?}: {}", addr, e);
                    let _ =
                        manage_task_tx.send(ManageTask::Net(crate::worker::net::NetTask::Exit {
                            key: key.into(),
                        }));
                }
            }
        });

        Ok(tx)
    }
}

async fn run_tcp_worker(
    stream: TcpStream,
    key: TcpKey,
    manage_task_tx: mpsc::UnboundedSender<ManageTask>,
    outbound_data_rx: mpsc::Receiver<OutboundTask>,
    inbound_acked_datalen_rx: mpsc::Receiver<usize>,
) {
    let (read_half, write_half) = stream.into_split();

    let inbound_worker =
        InboundTcpWorker::new(read_half, key, manage_task_tx.clone(), inbound_acked_datalen_rx);
    let outbound_worker = OutboundTcpWorker::new(write_half, key, manage_task_tx, outbound_data_rx);

    let inbound_task = tokio::spawn(inbound_worker.run());
    let outbound_task = tokio::spawn(outbound_worker.run());

    // Wait for both tasks to complete or exit independently (supports half-closed TCP sessions)
    let _ = tokio::join!(inbound_task, outbound_task);
}

struct InboundTcpWorker {
    read_half: tokio::net::tcp::OwnedReadHalf,
    key: TcpKey,
    manage_task_tx: mpsc::UnboundedSender<ManageTask>,
    inbound_acked_datalen_rx: mpsc::Receiver<usize>,
    unacked_bytes: usize,
    read_buf: BytesMut,
}

impl InboundTcpWorker {
    fn new(
        read_half: tokio::net::tcp::OwnedReadHalf,
        key: TcpKey,
        manage_task_tx: mpsc::UnboundedSender<ManageTask>,
        inbound_acked_datalen_rx: mpsc::Receiver<usize>,
    ) -> Self {
        Self {
            read_half,
            key,
            manage_task_tx,
            inbound_acked_datalen_rx,
            unacked_bytes: 0,
            read_buf: BytesMut::with_capacity(TCP_WINDOW_SIZE),
        }
    }

    async fn run_once(&mut self) -> Result<InboundStatus> {
        tokio::select! {
            read_result = self.read_half.read_buf(&mut self.read_buf), if self.unacked_bytes < TCP_WINDOW_SIZE => {
                let n = read_result.context("Socket read error")?;
                if n == 0 {
                    return Ok(InboundStatus::Eof);
                }

                let data = self.read_buf.split().freeze();
                if self.read_buf.capacity() < TCP_EIGHTH_WINDOW_SIZE {
                    self.read_buf.reserve(TCP_EIGHTH_WINDOW_SIZE);
                }

                self.manage_task_tx.send(ManageTask::Net(crate::worker::net::NetTask::TcpInbound { key: self.key, data }))
                    .context("Manager channel closed")?;

                self.unacked_bytes += n;
            }
            Some(c) = self.inbound_acked_datalen_rx.recv() => {
                self.unacked_bytes = self.unacked_bytes.saturating_sub(c);
            }
            else => {
                bail!("Inbound select finished unexpectedly");
            }
        }
        Ok(InboundStatus::Active)
    }

    async fn run(mut self) {
        loop {
            match self.run_once().await {
                Ok(InboundStatus::Active) => continue,
                Ok(InboundStatus::Eof) => {
                    debug!("Inbound loop cleanly half-closed EOF tracking for {:?}", self.key);
                    let _ = self.manage_task_tx.send(ManageTask::Net(
                        crate::worker::net::NetTask::TcpHostClosed { key: self.key },
                    ));
                    break;
                }
                Err(e) => {
                    info!("Inbound loop exited for {:?}: {}", self.key, e);
                    let _ = self.manage_task_tx.send(ManageTask::Net(
                        crate::worker::net::NetTask::Exit { key: self.key.into() },
                    ));
                    break;
                }
            }
        }
    }
}

enum AckAction {
    None,
    SendAck(usize),
    ArmTimer(Duration),
}

fn get_bounded_rtt(rtt_micros: u32) -> Duration {
    Duration::from_micros(rtt_micros.into()).clamp(RTT_LB, RTT_UB)
}

struct TcpAckController {
    key: TcpKey,
    ack_mode: TcpAckMode,
    pending_ack: usize,
}

impl TcpAckController {
    fn new(key: TcpKey) -> Self {
        Self { key, ack_mode: TcpAckMode::TransparentAck, pending_ack: 0 }
    }

    /// Updates the ACK mode based on a Bandwidth-Delay Product (BDP) heuristic.
    ///
    /// A TCP connection starts in TransparentAck mode to preserve packet-for-packet backpressure.
    /// It switches to PreemptiveAck mode when the path BDP capacity exceeds
    /// `TCP_CONGESTION_WINDOW_THRESHOLD` and pending buffer utilization exceeds
    /// `TCP_HALF_WINDOW_SIZE`. In other words, the connection is healthy and TransparentAck mode
    /// may limit bandwidth.
    ///
    /// It reverts to TransparentAck mode when inflight bytes drop below
    /// `TCP_EIGHTH_WINDOW_SIZE` or when congestion/packet loss is detected.
    fn update_ack_mode(&mut self, info: &TcpInfo, _last_segment_len: usize) {
        // tcpi_snd_cwnd and tcpi_unacked are in units of MSS segments (not bytes).
        let bdp_bytes = (info.tcpi_snd_cwnd as usize).saturating_mul(info.tcpi_snd_mss as usize);
        let inflight_bytes =
            (info.tcpi_unacked as usize).saturating_mul(info.tcpi_snd_mss as usize);

        match self.ack_mode {
            TcpAckMode::PreemptiveAck => {
                let is_congested =
                    info.tcpi_ca_state != 0 || info.tcpi_retransmits > 0 || info.tcpi_lost > 0;
                if is_congested || inflight_bytes < TCP_EIGHTH_WINDOW_SIZE {
                    debug!(
                        "Switching session {:?} to TransparentAck (inflight: {}, bdp: {}, ca_state: {})",
                        self.key, inflight_bytes, bdp_bytes, info.tcpi_ca_state
                    );
                    self.ack_mode = TcpAckMode::TransparentAck;
                }
            }
            TcpAckMode::TransparentAck => {
                let is_clean_state =
                    info.tcpi_ca_state == 0 && info.tcpi_retransmits == 0 && info.tcpi_lost == 0;
                if bdp_bytes >= TCP_CONGESTION_WINDOW_THRESHOLD
                    && self.pending_ack >= TCP_HALF_WINDOW_SIZE
                    && is_clean_state
                {
                    debug!(
                        "Switching session {:?} to PreemptiveAck (bdp: {}, pending_ack: {})",
                        self.key, bdp_bytes, self.pending_ack
                    );
                    self.ack_mode = TcpAckMode::PreemptiveAck;
                }
            }
        }
    }

    fn on_data_sent(&mut self, info: Option<&TcpInfo>, size: usize) -> AckAction {
        if let Some(i) = info {
            self.update_ack_mode(i, size);
        }

        match self.ack_mode {
            TcpAckMode::PreemptiveAck => {
                let total_ack = self.pending_ack + size;
                self.pending_ack = 0;
                AckAction::SendAck(total_ack)
            }
            TcpAckMode::TransparentAck if self.pending_ack > 0 => {
                self.pending_ack += size;
                AckAction::None
            }
            TcpAckMode::TransparentAck => {
                self.pending_ack = size;
                let duration = info
                    .filter(|inf| inf.tcpi_rtt > 0)
                    .map(|inf| get_bounded_rtt(inf.tcpi_rtt))
                    .unwrap_or(DEFAULT_ACK_SLEEP);
                AckAction::ArmTimer(duration)
            }
        }
    }

    fn on_ack_timeout(&mut self, info: Option<&TcpInfo>) -> AckAction {
        match info {
            Some(i) if i.tcpi_unacked > 0 => AckAction::ArmTimer(get_bounded_rtt(i.tcpi_rtt)),
            _ => {
                // Either None, or unacked == 0
                let ack = self.pending_ack;
                self.pending_ack = 0;
                AckAction::SendAck(ack)
            }
        }
    }
}

struct OutboundTcpWorker {
    write_half: tokio::net::tcp::OwnedWriteHalf,
    key: TcpKey,
    manage_task_tx: mpsc::UnboundedSender<ManageTask>,
    outbound_data_rx: mpsc::Receiver<OutboundTask>,
    controller: TcpAckController,
    ack_sleep: std::pin::Pin<Box<tokio::time::Sleep>>,
}

impl OutboundTcpWorker {
    fn new(
        write_half: tokio::net::tcp::OwnedWriteHalf,
        key: TcpKey,
        manage_task_tx: mpsc::UnboundedSender<ManageTask>,
        outbound_data_rx: mpsc::Receiver<OutboundTask>,
    ) -> Self {
        Self {
            write_half,
            key,
            manage_task_tx,
            outbound_data_rx,
            controller: TcpAckController::new(key),
            ack_sleep: Box::pin(sleep(DEFAULT_ACK_SLEEP)),
        }
    }

    fn dispatch_ack(&self, acked_bytes: usize) {
        let _ = self.manage_task_tx.send(ManageTask::Net(
            crate::worker::net::NetTask::TcpOutboundAcked { key: self.key, datalen: acked_bytes },
        ));
    }

    async fn run_once(&mut self) -> Result<()> {
        tokio::select! {
            recv_res = self.outbound_data_rx.recv() => {
                match recv_res {
                    Some(OutboundTask::Data(data)) => {
                        if data.is_empty() {
                            bail!("Outbound empty packet channel warning");
                        }
                        self.write_half.write_all(&data).await.context("Socket write error")?;
                        let info_result = get_tcp_info(self.write_half.as_ref());
                        match self.controller.on_data_sent(info_result.as_ref().ok(), data.len()) {
                            AckAction::SendAck(bytes) => self.dispatch_ack(bytes),
                            AckAction::ArmTimer(duration) => self.ack_sleep.as_mut().reset(Instant::now() + duration),
                            AckAction::None => {}
                        }
                    }
                    Some(OutboundTask::GuestClosed) => {
                        self.write_half.shutdown().await.context("Socket shutdown error")?;
                    }
                    None => bail!("Outbound data channel dropped")
                }
            }
            _ = self.ack_sleep.as_mut(), if self.controller.pending_ack > 0 => {
                let info = get_tcp_info(self.write_half.as_ref())
                    .inspect_err(|e| debug!("get_tcp_info failed for {:?}: {e}", self.key))
                    .ok();

                match self.controller.on_ack_timeout(info.as_ref()) {
                    AckAction::SendAck(bytes) => self.dispatch_ack(bytes),
                    AckAction::ArmTimer(duration) => self.ack_sleep.as_mut().reset(Instant::now() + duration),
                    AckAction::None => {}
                }
            }
            else => {
                bail!("Outbound select finished unexpectedly");
            }
        }
        Ok(())
    }

    async fn run(mut self) {
        loop {
            if let Err(e) = self.run_once().await {
                info!("Outbound loop exited for {:?}: {}", self.key, e);
                let _ =
                    self.manage_task_tx.send(ManageTask::Net(crate::worker::net::NetTask::Exit {
                        key: self.key.into(),
                    }));
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[test]
    fn test_tcp_ack_controller() {
        let key = TcpKey { src_port: 5000, dst_ip: Ipv4Addr::new(10, 0, 0, 1), dst_port: 80 };
        let mut controller = TcpAckController::new(key);
        assert_eq!(controller.ack_mode, TcpAckMode::TransparentAck);

        let info_high_bdp = TcpInfo {
            tcpi_snd_cwnd: 30, // 30 * 1380 > TCP_CONGESTION_WINDOW_THRESHOLD
            tcpi_snd_mss: 1380,
            tcpi_ca_state: 0,
            tcpi_retransmits: 0,
            tcpi_lost: 0,
            ..Default::default()
        };
        controller.pending_ack = TCP_HALF_WINDOW_SIZE + 1;
        controller.update_ack_mode(&info_high_bdp, 1440);
        assert_eq!(controller.ack_mode, TcpAckMode::PreemptiveAck);

        let info_low_inflight = TcpInfo {
            tcpi_snd_cwnd: 30,
            tcpi_snd_mss: 1380,
            tcpi_unacked: 5, // 5 * 1380 < TCP_EIGHTH_WINDOW_SIZE
            tcpi_ca_state: 0,
            tcpi_retransmits: 0,
            tcpi_lost: 0,
            ..Default::default()
        };
        controller.update_ack_mode(&info_low_inflight, 1440);
        assert_eq!(controller.ack_mode, TcpAckMode::TransparentAck);
    }

    #[tokio::test]
    async fn test_get_tcp_info() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let client_task = tokio::spawn(async move { TcpStream::connect(addr).await.unwrap() });

        let (server_stream, _) = listener.accept().await.unwrap();
        let client_stream = client_task.await.unwrap();

        assert!(get_tcp_info(&server_stream).is_ok());
        assert!(get_tcp_info(&client_stream).is_ok());
    }
}
