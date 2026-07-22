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

use smoltcp::wire::EthernetAddress;
use std::os::unix::io::AsRawFd;
use std::sync::{Arc, RwLock};

use anyhow::{Context, Result};
use log::{debug, error, info};
use tokio::sync::mpsc;
use vhost::vhost_user::message::VhostUserProtocolFeatures;
use vhost_user_backend::{VhostUserBackendMut, VringMutex, VringT};
use virtio_queue::QueueT;
use vm_memory::{Bytes, GuestAddress, GuestAddressSpace, GuestMemoryAtomic, GuestMemoryMmap};
use vmm_sys_util::epoll::EventSet;
use vmm_sys_util::event::{EventConsumer, EventNotifier};
use vmm_sys_util::eventfd::EventFd;

use crate::proxy_manager::ManageTask;

pub enum VhostWorkerTask {
    TxFinished { head_index: u16 },
    RxFinished { head_index: u16, written_len: u32 },
}

/// A descriptor of a packet buffer in guest memory.
#[derive(Clone, Debug)]
pub struct DescriptorInfo {
    /// The offset of the packet buffer from the start of the guest memory.
    pub offset: u64,
    /// The length of the packet buffer in guest memory.
    pub len: u64,
}

#[allow(dead_code)]
pub enum VhostTask {
    UpdateMemory(GuestMemoryAtomic<GuestMemoryMmap<()>>),
    TxFrameAvailable { head_index: u16, descriptors: Vec<DescriptorInfo> },
    RxBufferAvailable { head_index: u16, descriptors: Vec<DescriptorInfo> },
}

const VIRTIO_NET_F_MAC: u64 = 1 << 5;
const VIRTIO_F_VERSION_1: u64 = 1 << 32;
const VHOST_USER_F_PROTOCOL_FEATURES: u64 = 1 << 30;
pub const VHOST_USER_QUEUE_CAPACITY: usize = 64;
const RX_QUEUE_INDEX: u16 = 0;
const TX_QUEUE_INDEX: u16 = 1;
const CUSTOM_EVENT_WORKER_TASK: u16 = 3;

pub const VIRTIO_NET_HDR_LEN: usize = 12;
pub const MAX_FRAME_SIZE: usize = 1514;

/// A frame structure containing an Ethernet frame plus a Virtio-net header.
#[derive(Clone)]
pub struct VirtioNetFrame {
    buf: [u8; VIRTIO_NET_HDR_LEN + MAX_FRAME_SIZE],
    len: usize,
}

impl VirtioNetFrame {
    /// Creates a new VirtioNetFrame. The length includes the VIRTIO_NET_HDR_LEN.
    pub fn new(len_with_hdr: usize) -> Result<Self> {
        if len_with_hdr <= VIRTIO_NET_HDR_LEN {
            anyhow::bail!("Frame too short ({} <= {})", len_with_hdr, VIRTIO_NET_HDR_LEN);
        }
        let ethernet_len = len_with_hdr - VIRTIO_NET_HDR_LEN;
        if ethernet_len > MAX_FRAME_SIZE {
            anyhow::bail!(
                "Ethernet frame exceeds MAX_FRAME_SIZE ({} > {})",
                ethernet_len,
                MAX_FRAME_SIZE
            );
        }
        Ok(Self { buf: [0u8; VIRTIO_NET_HDR_LEN + MAX_FRAME_SIZE], len: len_with_hdr })
    }

    /// Reads guest descriptors and constructs a VirtioNetFrame.
    pub fn from_guest(mem: &GuestMemoryMmap<()>, descriptors: &[DescriptorInfo]) -> Result<Self> {
        let total_len: u64 = descriptors
            .iter()
            .map(|d| d.len)
            .try_fold(0u64, |acc, x| acc.checked_add(x))
            .context("Total length exceeds u64 max")?;
        let mut frame = Self::new(total_len as usize)?;

        let mut guest_offset = 0;
        let mut frame_offset = 0;

        for desc in descriptors {
            let desc_len = desc.len as usize;
            let desc_start = guest_offset;
            let desc_end = guest_offset + desc_len;

            if desc_end <= VIRTIO_NET_HDR_LEN {
                // entirely header, write zeros
                // Since buf is zero-initialized, we don't need to write anything
            } else if desc_start < VIRTIO_NET_HDR_LEN {
                let skip = VIRTIO_NET_HDR_LEN - desc_start;
                let copy_len = desc_len - skip;
                mem.read_slice(
                    &mut frame.buf[VIRTIO_NET_HDR_LEN + frame_offset
                        ..VIRTIO_NET_HDR_LEN + frame_offset + copy_len],
                    GuestAddress(desc.offset + skip as u64),
                )?;
                frame_offset += copy_len;
            } else {
                mem.read_slice(
                    &mut frame.buf[VIRTIO_NET_HDR_LEN + frame_offset
                        ..VIRTIO_NET_HDR_LEN + frame_offset + desc_len],
                    GuestAddress(desc.offset),
                )?;
                frame_offset += desc_len;
            }
            guest_offset += desc_len;
        }

        Ok(frame)
    }

    /// Access the full buffer including the virtio-net header.
    pub fn full_slice(&self) -> &[u8] {
        &self.buf[..self.len]
    }

    /// The ethernet frame length
    #[allow(unused)]
    pub fn ethernet_frame_len(&self) -> usize {
        self.len - VIRTIO_NET_HDR_LEN
    }

    /// Read the length of the packet including the virtio-net header.
    #[allow(unused)]
    pub fn len(&self) -> usize {
        self.len
    }

    /// Write 1 to num_buffers in the virtio-net header (see Section 2.4)
    pub fn write_virtio_net_hdr(&mut self, num_buffers: u16) {
        let buf = &mut self.buf[..VIRTIO_NET_HDR_LEN];
        buf[..10].fill(0);
        buf[10..12].copy_from_slice(&num_buffers.to_le_bytes());
    }
}

/// AsRef<[u8]> yields the ethernet frame, this is required for EthernetFrame<VirtioNetFrame>.
impl AsRef<[u8]> for VirtioNetFrame {
    fn as_ref(&self) -> &[u8] {
        &self.buf[VIRTIO_NET_HDR_LEN..self.len]
    }
}

impl AsMut<[u8]> for VirtioNetFrame {
    fn as_mut(&mut self) -> &mut [u8] {
        &mut self.buf[VIRTIO_NET_HDR_LEN..self.len]
    }
}

/// VhostWorker handles the events from vhost-user protocol, and notify the ProxyManager.
///
/// VhostWorker does NOT access the guest memory directly. It informs ProxyManager about the memory
/// regions that needs attention through ManageTask, and ProxyManager is responsible for managing
/// the guest memory. After the required I/O is done, it will notify the ProxyManager to release
/// the descriptors.
pub struct VhostWorker {
    pub(crate) mac_address: EthernetAddress,
    pub(crate) proxy_tx: mpsc::UnboundedSender<ManageTask>,
    pub(crate) vhost_user_worker_rx: std::sync::Mutex<mpsc::UnboundedReceiver<VhostWorkerTask>>,
    pub(crate) mem: Option<GuestMemoryAtomic<GuestMemoryMmap<()>>>,
    pub(crate) worker_task_event_fd: Option<Arc<EventFd>>,
}

impl VhostWorker {
    /// Creates a new `VhostWorker`.
    pub fn new(
        mac_address: EthernetAddress,
        proxy_tx: mpsc::UnboundedSender<ManageTask>,
        vhost_user_worker_rx: mpsc::UnboundedReceiver<VhostWorkerTask>,
    ) -> Self {
        Self {
            mac_address,
            proxy_tx,
            vhost_user_worker_rx: std::sync::Mutex::new(vhost_user_worker_rx),
            mem: None,
            worker_task_event_fd: None,
        }
    }

    /// Starts the vhost worker thread.
    pub fn start(
        mut self,
        socket_path: String,
        worker_task_event_fd: Arc<EventFd>,
    ) -> Result<tokio::task::JoinHandle<()>> {
        self.worker_task_event_fd = Some(worker_task_event_fd.clone());
        let mut listener = vhost::vhost_user::Listener::new(&socket_path, true)
            .context("Failed to create listener")?;

        let join_handle = tokio::task::spawn_blocking(move || {
            let backend = Arc::new(RwLock::new(self));
            let mut daemon = vhost_user_backend::VhostUserDaemon::new(
                "smol-usernet".to_owned(),
                backend,
                vm_memory::GuestMemoryAtomic::new(vm_memory::GuestMemoryMmap::new()),
            )
            .expect("Failed to create daemon");

            let epoll_handlers = daemon.get_epoll_handlers();
            if let Some(handler) = epoll_handlers.first() {
                handler
                    .register_listener(
                        worker_task_event_fd.as_raw_fd(),
                        EventSet::IN,
                        CUSTOM_EVENT_WORKER_TASK as u64,
                    )
                    .expect("Failed to register custom event fd");
            }

            daemon.start(&mut listener).expect("Failed to start daemon");
            info!("Vhost user Daemon started");

            daemon.wait().expect("Failed to wait for daemon");
            info!("Vhost user Daemon stopped");
        });

        Ok(join_handle)
    }

    fn handle_custom_worker_event(&mut self, vrings: &[VringMutex]) -> std::io::Result<()> {
        if let Some(fd) = &self.worker_task_event_fd {
            let _ = fd.read();
        }
        let rx = self.vhost_user_worker_rx.get_mut().expect("Mutex is poisoned");
        while let Ok(task) = rx.try_recv() {
            match task {
                VhostWorkerTask::TxFinished { head_index } => {
                    let mut vring = vrings
                        .get(TX_QUEUE_INDEX as usize)
                        .expect("Failed to get tx vring")
                        .get_mut();
                    if let Err(e) = vring.add_used(head_index, 0) {
                        error!("Failed to add used descriptor for TX: {}", e);
                    }
                    let _ = vring.signal_used_queue();
                }
                VhostWorkerTask::RxFinished { head_index, written_len } => {
                    let mut vring = vrings
                        .get(RX_QUEUE_INDEX as usize)
                        .expect("Failed to get rx vring")
                        .get_mut();
                    if let Err(e) = vring.add_used(head_index, written_len) {
                        error!("Failed to add used descriptor for RX: {}", e);
                    }
                    let _ = vring.signal_used_queue();
                }
            }
        }
        Ok(())
    }

    fn handle_tx_queue_event(&mut self, vring_mutex: &VringMutex) -> std::io::Result<()> {
        debug!("handle_tx_queue_event called");
        let mem = match &self.mem {
            Some(m) => m.memory(),
            None => {
                debug!("handle_tx_queue_event: no mem");
                return Ok(());
            }
        };
        let mut vring = vring_mutex.get_mut();
        while let Some(chain) = vring.get_queue_mut().pop_descriptor_chain(&*mem) {
            debug!("popped chain!");
            let head_index = chain.head_index();
            let mut descriptors = Vec::new();
            for desc in chain.clone() {
                descriptors.push(DescriptorInfo { offset: desc.addr().0, len: desc.len() as u64 });
            }
            let _ =
                self.proxy_tx.send(VhostTask::TxFrameAvailable { head_index, descriptors }.into());
        }
        Ok(())
    }

    fn handle_rx_queue_event(&mut self, vring: &VringMutex) -> std::io::Result<()> {
        debug!("handle_rx_queue_event called");
        let mem = match self.mem.as_ref() {
            Some(m) => m.memory(),
            None => return Ok(()),
        };
        let mut vring = vring.get_mut();
        while let Some(chain) = vring.get_queue_mut().pop_descriptor_chain(&*mem) {
            let head_index = chain.head_index();
            let mut descriptors = Vec::new();
            for desc in chain.clone() {
                descriptors.push(DescriptorInfo { offset: desc.addr().0, len: desc.len() as u64 });
            }
            let _ =
                self.proxy_tx.send(VhostTask::RxBufferAvailable { head_index, descriptors }.into());
        }
        Ok(())
    }
}

impl VhostUserBackendMut for VhostWorker {
    type Vring = VringMutex;
    type Bitmap = ();

    fn num_queues(&self) -> usize {
        2 // RX, TX
    }

    fn max_queue_size(&self) -> usize {
        VHOST_USER_QUEUE_CAPACITY
    }

    fn features(&self) -> u64 {
        VIRTIO_NET_F_MAC | VIRTIO_F_VERSION_1 | VHOST_USER_F_PROTOCOL_FEATURES
    }

    fn protocol_features(&self) -> VhostUserProtocolFeatures {
        VhostUserProtocolFeatures::CONFIG
    }

    fn set_event_idx(&mut self, enabled: bool) {
        debug!("set_event_idx: enabled={}", enabled);
    }

    fn update_memory(
        &mut self,
        mem: GuestMemoryAtomic<GuestMemoryMmap<()>>,
    ) -> std::io::Result<()> {
        debug!("update_memory called");
        self.mem = Some(mem.clone());
        let _ = self.proxy_tx.send(VhostTask::UpdateMemory(mem).into());
        Ok(())
    }

    fn handle_event(
        &mut self,
        device_event: u16,
        _evset: EventSet,
        vrings: &[VringMutex],
        _thread_id: usize,
    ) -> std::io::Result<()> {
        debug!("handle_event: device_event={}, vrings.len()={}", device_event, vrings.len());
        match device_event {
            CUSTOM_EVENT_WORKER_TASK => self.handle_custom_worker_event(vrings),
            RX_QUEUE_INDEX => {
                if let Some(vring_mutex) = vrings.get(RX_QUEUE_INDEX as usize) {
                    self.handle_rx_queue_event(vring_mutex)?;
                }
                Ok(())
            }
            TX_QUEUE_INDEX => {
                if let Some(vring_mutex) = vrings.get(TX_QUEUE_INDEX as usize) {
                    self.handle_tx_queue_event(vring_mutex)?;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn acked_features(&mut self, features: u64) {
        debug!("acked_features: 0x{:x}", features);
    }

    fn set_config(&mut self, offset: u32, buf: &[u8]) -> std::io::Result<()> {
        debug!("set_config: offset={}, buf={:?}", offset, buf);
        Ok(())
    }

    fn get_config(&self, offset: u32, size: u32) -> Vec<u8> {
        debug!("get_config: offset={}, size={}", offset, size);
        let offset = offset as usize;
        let size = size as usize;
        let config = self.mac_address.as_bytes();
        if offset >= config.len() {
            return Vec::new();
        }
        let end = std::cmp::min(offset + size, config.len());
        config[offset..end].to_vec()
    }

    fn exit_event(&self, _thread_index: usize) -> Option<(EventConsumer, EventNotifier)> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use virtio_queue::{
        desc::{RawDescriptor, split::Descriptor as SplitDescriptor},
        mock::MockSplitQueue,
    };
    use vm_memory::GuestAddress;

    #[test]
    fn test_handle_tx_queue_event() {
        let mem = GuestMemoryMmap::<()>::from_ranges(&[(GuestAddress(0), 0x10000)]).unwrap();
        let q = MockSplitQueue::new(&mem, 16);

        // Add a descriptor
        let desc_addr = 0x3000;
        let desc_len = 0x100;
        let desc = RawDescriptor::from(SplitDescriptor::new(desc_addr, desc_len, 0, 0));

        let chain = q.build_multiple_desc_chains(&[desc]).unwrap();
        let desc_index = chain.head_index();

        let atomic_mem = GuestMemoryAtomic::new(mem.clone());

        let (proxy_tx, mut proxy_rx) = mpsc::unbounded_channel();
        let (_worker_tx, worker_rx) = mpsc::unbounded_channel();

        let mut worker = VhostWorker::new(
            smoltcp::wire::EthernetAddress([0, 0, 0, 0, 0, 0]),
            proxy_tx,
            worker_rx,
        );
        worker.mem = Some(atomic_mem.clone());

        let vring_mutex = VringMutex::new(atomic_mem, 16).unwrap();
        vring_mutex
            .set_queue_info(q.desc_table_addr().0, q.avail_addr().0, q.used_addr().0)
            .unwrap();
        vring_mutex.set_queue_ready(true);

        worker.handle_tx_queue_event(&vring_mutex).unwrap();

        let msg = proxy_rx.try_recv().unwrap();
        match msg {
            ManageTask::Vhost(VhostTask::TxFrameAvailable { head_index, descriptors }) => {
                assert_eq!(head_index, desc_index);
                assert_eq!(descriptors.len(), 1);
                assert_eq!(descriptors[0].offset, desc_addr);
                assert_eq!(descriptors[0].len, desc_len as u64);
            }
            _ => panic!("Unexpected ManageTask"),
        }
    }

    #[test]
    fn test_handle_rx_queue_event() {
        let mem = GuestMemoryMmap::<()>::from_ranges(&[(GuestAddress(0), 0x10000)]).unwrap();
        let q = MockSplitQueue::new(&mem, 16);

        // Add a descriptor with write-only flag for rx
        let desc_addr = 0x4000;
        let desc_len = 0x200;
        // VRING_DESC_F_WRITE is 2
        let desc = RawDescriptor::from(SplitDescriptor::new(desc_addr, desc_len, 2, 0));

        let chain = q.build_multiple_desc_chains(&[desc]).unwrap();
        let desc_index = chain.head_index();

        let atomic_mem = GuestMemoryAtomic::new(mem.clone());

        let (proxy_tx, mut proxy_rx) = mpsc::unbounded_channel();
        let (_worker_tx, worker_rx) = mpsc::unbounded_channel();

        let mut worker = VhostWorker::new(
            smoltcp::wire::EthernetAddress([0, 0, 0, 0, 0, 0]),
            proxy_tx,
            worker_rx,
        );
        worker.mem = Some(atomic_mem.clone());

        let vring_mutex = VringMutex::new(atomic_mem, 16).unwrap();
        vring_mutex
            .set_queue_info(q.desc_table_addr().0, q.avail_addr().0, q.used_addr().0)
            .unwrap();
        vring_mutex.set_queue_ready(true);

        worker.handle_rx_queue_event(&vring_mutex).unwrap();

        let msg = proxy_rx.try_recv().unwrap();
        match msg {
            ManageTask::Vhost(VhostTask::RxBufferAvailable { head_index, descriptors }) => {
                assert_eq!(head_index, desc_index);
                assert_eq!(descriptors.len(), 1);
                assert_eq!(descriptors[0].offset, desc_addr);
                assert_eq!(descriptors[0].len, desc_len as u64);
            }
            _ => panic!("Unexpected ManageTask"),
        }
    }
}
