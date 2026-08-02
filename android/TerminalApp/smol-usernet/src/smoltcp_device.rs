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

use std::collections::VecDeque;
use std::sync::Arc;

use log::{debug, error};
use smoltcp::phy::{ChecksumCapabilities, Device as PhyDevice, DeviceCapabilities, Medium};
use smoltcp::time::Instant;
use tokio::sync::mpsc;
use vm_memory::{Bytes, GuestAddress, GuestAddressSpace, GuestMemoryAtomic, GuestMemoryMmap};
use vmm_sys_util::eventfd::EventFd;

use crate::worker::vhost::{
    DescriptorInfo, MAX_FRAME_SIZE, VIRTIO_NET_HDR_LEN, VhostWorkerTask, VirtioNetFrame,
};

const IP_MTU: usize = 1500;

pub struct SmoltcpPhyDevice {
    guest_memory: Option<GuestMemoryAtomic<GuestMemoryMmap<()>>>,
    pub(crate) outbound_frames: VecDeque<VirtioNetFrame>,
    inbound_destinations: VecDeque<(u16, Vec<DescriptorInfo>)>,
    vhost_user_worker_tx: mpsc::UnboundedSender<VhostWorkerTask>,
    worker_task_event_fd: Arc<EventFd>,
}

impl SmoltcpPhyDevice {
    pub fn new(
        vhost_user_worker_tx: mpsc::UnboundedSender<VhostWorkerTask>,
        worker_task_event_fd: Arc<EventFd>,
    ) -> Self {
        Self {
            guest_memory: None,
            outbound_frames: VecDeque::new(),
            inbound_destinations: VecDeque::new(),
            vhost_user_worker_tx,
            worker_task_event_fd,
        }
    }

    /// Receive a frame from the guest and add it to the rx queue.
    pub fn receive_guest_frame(&mut self, frame: VirtioNetFrame) {
        self.outbound_frames.push_back(frame);
    }

    /// Add an available rx buffer from the guest VM to be used as a destination for inbound frames.
    pub fn add_inbound_destination(&mut self, head_index: u16, descriptors: Vec<DescriptorInfo>) {
        debug!(
            "add_inbound_destination: head_index={}, num_descriptors={}",
            head_index,
            descriptors.len()
        );
        self.inbound_destinations.push_back((head_index, descriptors));
    }

    pub fn set_guest_memory(&mut self, guest_memory: GuestMemoryAtomic<GuestMemoryMmap<()>>) {
        self.guest_memory = Some(guest_memory);
    }

    pub fn get_guest_memory(&self) -> Option<&GuestMemoryAtomic<GuestMemoryMmap<()>>> {
        self.guest_memory.as_ref()
    }

    pub(crate) fn inbound_destinations_empty(&self) -> bool {
        self.inbound_destinations.is_empty()
    }
}

pub struct SmoltcpRxToken {
    frame: VirtioNetFrame,
}

impl smoltcp::phy::RxToken for SmoltcpRxToken {
    fn consume<R, F>(self, f: F) -> R
    where
        F: FnOnce(&[u8]) -> R,
    {
        debug!("SmoltcpRxToken::consume called with frame_len={}", self.frame.as_ref().len());
        debug!("  frame={:02x?}", self.frame.as_ref());
        f(self.frame.as_ref())
    }
}

pub struct SmoltcpTxToken<'a> {
    device: &'a mut SmoltcpPhyDevice,
}

impl<'a> smoltcp::phy::TxToken for SmoltcpTxToken<'a> {
    fn consume<R, F>(self, frame_len: usize, f: F) -> R
    where
        F: FnOnce(&mut [u8]) -> R,
    {
        debug!("SmoltcpTxToken::consume called with frame_len={}", frame_len);
        let mut raw_frame = match VirtioNetFrame::new(frame_len + VIRTIO_NET_HDR_LEN) {
            Ok(rf) => rf,
            Err(e) => {
                error!(
                    "Failed to create tx frame buffer: frame_len {} exceeds MAX_FRAME_SIZE {}: {:?}",
                    frame_len, MAX_FRAME_SIZE, e
                );
                let mut fallback_buf = vec![0u8; frame_len];
                return f(&mut fallback_buf);
            }
        };

        let rval: R = f(raw_frame.as_mut());

        // Only pop the guest RX buffer when we actually have a packet to transmit
        if let Some((head_index, descriptors)) = self.device.inbound_destinations.pop_front() {
            // Write 1 to num_buffers in the virtio-net header (see Section 2.4)
            raw_frame.write_virtio_net_hdr(1);

            write_to_guest(
                self.device.guest_memory.as_ref().unwrap(),
                raw_frame.full_slice(),
                head_index,
                &descriptors,
                &self.device.vhost_user_worker_tx,
                &self.device.worker_task_event_fd,
            );
        } else {
            error!("No guest RX buffer available for delayed transmission!");
        }

        rval
    }
}

fn write_to_guest(
    guest_memory: &GuestMemoryAtomic<GuestMemoryMmap<()>>,
    data: &[u8],
    head_index: u16,
    descriptors: &[DescriptorInfo],
    vhost_user_worker_tx: &mpsc::UnboundedSender<VhostWorkerTask>,
    worker_task_event_fd: &Arc<EventFd>,
) {
    let mem = guest_memory.memory();
    let mut offset = 0;
    let mut written = 0;

    for desc in descriptors {
        if offset >= data.len() {
            break;
        }

        let write_len = std::cmp::min(desc.len as usize, data.len() - offset);
        if let Err(e) =
            mem.write_slice(&data[offset..offset + write_len], GuestAddress(desc.offset))
        {
            error!("Failed to write to guest memory: {:?}", e);
            break;
        }
        offset += write_len;
        written += write_len;
    }

    let _ = vhost_user_worker_tx
        .send(VhostWorkerTask::RxFinished { head_index, written_len: written as u32 });
    if let Err(e) = worker_task_event_fd.write(1) {
        error!("Failed to write to worker_task_event_fd: {:?}", e);
    }
}

impl PhyDevice for SmoltcpPhyDevice {
    type RxToken<'a>
        = SmoltcpRxToken
    where
        Self: 'a;
    type TxToken<'a>
        = SmoltcpTxToken<'a>
    where
        Self: 'a;

    fn receive(&mut self, _timestamp: Instant) -> Option<(Self::RxToken<'_>, Self::TxToken<'_>)> {
        if self.outbound_frames.is_empty() {
            return None;
        }

        let rx_frame = self.outbound_frames.pop_front()?;

        debug!(
            "PhyDevice::receive returning Some(tokens) for rx_frame len={}",
            rx_frame.len() - VIRTIO_NET_HDR_LEN
        );

        let rx_token = SmoltcpRxToken { frame: rx_frame };
        let tx_token = SmoltcpTxToken { device: self };

        Some((rx_token, tx_token))
    }

    fn transmit(&mut self, _timestamp: Instant) -> Option<Self::TxToken<'_>> {
        if self.inbound_destinations.is_empty() {
            debug!("transmit: NO inbound destinations (guest RX queue empty)!");
            return None;
        }

        Some(SmoltcpTxToken { device: self })
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.max_transmission_unit = IP_MTU;
        caps.medium = Medium::Ethernet;
        caps.checksum = ChecksumCapabilities::default();
        caps
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use smoltcp::phy::{Device, RxToken, TxToken};
    use vmm_sys_util::eventfd::{EFD_CLOEXEC, EFD_SEMAPHORE, EventFd};

    #[test]
    fn test_device_receive() {
        let (tx, _rx) = mpsc::unbounded_channel();
        let event_fd = Arc::new(EventFd::new(EFD_SEMAPHORE | EFD_CLOEXEC).unwrap());
        let mut device = SmoltcpPhyDevice::new(tx, event_fd);

        let mem = GuestMemoryMmap::<()>::from_ranges(&[(GuestAddress(0), 0x1000)]).unwrap();
        device.guest_memory = Some(GuestMemoryAtomic::new(mem));

        device.add_inbound_destination(0, vec![DescriptorInfo { offset: 0, len: 100 }]);

        let frame_bytes = b"hello world";
        let mut raw_frame = VirtioNetFrame::new(frame_bytes.len() + VIRTIO_NET_HDR_LEN).unwrap();
        raw_frame.as_mut().copy_from_slice(frame_bytes);
        device.receive_guest_frame(raw_frame);

        let (rx_token, _) = device.receive(Instant::now()).unwrap();

        rx_token.consume(|buf| {
            assert_eq!(buf, frame_bytes);
        });
    }

    #[test]
    fn test_device_transmit() {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let event_fd = Arc::new(EventFd::new(EFD_SEMAPHORE | EFD_CLOEXEC).unwrap());
        let mut device = SmoltcpPhyDevice::new(tx, event_fd.clone());

        let mem = GuestMemoryMmap::<()>::from_ranges(&[(GuestAddress(0), 0x1000)]).unwrap();
        let atomic_mem = GuestMemoryAtomic::new(mem.clone());
        device.guest_memory = Some(atomic_mem);

        let desc_offset = 0x100;
        let desc_len = 100;
        device.add_inbound_destination(
            1,
            vec![DescriptorInfo { offset: desc_offset, len: desc_len }],
        );

        let tx_token = device.transmit(Instant::now()).unwrap();

        let payload = b"test payload";
        tx_token.consume(payload.len(), |buf| {
            buf.copy_from_slice(payload);
        });

        // Verify the payload was written to guest memory
        let mut guest_buf = vec![0u8; payload.len() + VIRTIO_NET_HDR_LEN];
        mem.read_slice(&mut guest_buf, GuestAddress(desc_offset)).unwrap();

        let mut expected_hdr = [0u8; VIRTIO_NET_HDR_LEN];
        expected_hdr[10] = 1;
        assert_eq!(&guest_buf[..VIRTIO_NET_HDR_LEN], &expected_hdr);
        assert_eq!(&guest_buf[VIRTIO_NET_HDR_LEN..], payload);

        // Verify the completion event was sent
        let msg = rx.try_recv().unwrap();
        match msg {
            VhostWorkerTask::RxFinished { head_index, written_len } => {
                assert_eq!(head_index, 1);
                assert_eq!(written_len, (payload.len() + VIRTIO_NET_HDR_LEN) as u32);
            }
            _ => panic!("Expected RxFinished"),
        }
    }
}
