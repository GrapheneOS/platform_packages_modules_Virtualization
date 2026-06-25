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

use std::sync::Arc;

use anyhow::Result;
use log::{debug, error, info};
use smoltcp::iface::{Config, Interface, SocketSet};
use smoltcp::time::Instant;
use smoltcp::wire::{EthernetAddress, HardwareAddress, IpCidr};
use tokio::sync::mpsc;
use vm_memory::GuestAddressSpace;
use vmm_sys_util::eventfd::EventFd;

use crate::RouterConfig;
use crate::smoltcp_device::SmoltcpPhyDevice;
use crate::worker::vhost::{VhostTask, VhostWorker, VhostWorkerTask, VirtioNetFrame};

/// The management task the ProxyManager receives from its workers.
pub enum ManageTask {
    /// A task from the vhost worker.
    Vhost(VhostTask),
}

impl From<VhostTask> for ManageTask {
    fn from(task: VhostTask) -> Self {
        Self::Vhost(task)
    }
}

#[allow(dead_code)]
pub struct ProxyManager {
    manage_task_rx: mpsc::UnboundedReceiver<ManageTask>,
    manage_task_tx: mpsc::UnboundedSender<ManageTask>,
    vhost_worker: Option<VhostWorker>,
    vhost_user_worker_tx: mpsc::UnboundedSender<VhostWorkerTask>,
    worker_task_event_fd: Arc<EventFd>,
    device: SmoltcpPhyDevice,
    iface: Interface,
    sockets: SocketSet<'static>,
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
        let sockets = SocketSet::new(vec![]);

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

        let manager = Self {
            manage_task_rx,
            manage_task_tx,
            vhost_worker: Some(vhost_worker),
            vhost_user_worker_tx,
            worker_task_event_fd: worker_task_event_fd.clone(),
            device,
            iface,
            sockets,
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
                        debug!("ProxyManager received a task!");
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
        Ok(true)
    }

    async fn handle_manage_task(&mut self, task: ManageTask) -> Result<()> {
        match task {
            ManageTask::Vhost(t) => self.handle_vhost_task(t).await,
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
}
