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
use tokio::sync::mpsc;
use vm_memory::{GuestAddressSpace, GuestMemoryAtomic, GuestMemoryMmap};
use vmm_sys_util::eventfd::EventFd;

use crate::worker::vhost::{VhostTask, VhostWorker, VhostWorkerTask};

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

pub struct ProxyManager {
    manage_task_rx: mpsc::UnboundedReceiver<ManageTask>,
    vhost_worker: Option<VhostWorker>,
    vhost_user_worker_tx: mpsc::UnboundedSender<VhostWorkerTask>,
    worker_task_event_fd: Arc<EventFd>,
    guest_memory: Option<GuestMemoryAtomic<GuestMemoryMmap<()>>>,
}

impl ProxyManager {
    pub fn new(mac_address: smoltcp::wire::EthernetAddress) -> Result<Self> {
        let (manage_task_tx, manage_task_rx) = mpsc::unbounded_channel();
        let (vhost_user_worker_tx, vhost_user_worker_rx) = mpsc::unbounded_channel();

        let worker_task_event_fd = Arc::new(EventFd::new(0)?);

        let vhost_worker = VhostWorker::new(mac_address, manage_task_tx, vhost_user_worker_rx);

        let manager = Self {
            manage_task_rx,
            vhost_worker: Some(vhost_worker),
            vhost_user_worker_tx,
            worker_task_event_fd,
            guest_memory: None,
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
        tokio::select! {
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
                self.guest_memory = Some(mem);
            }
            VhostTask::TxFrameAvailable { head_index, descriptors: _ } => {
                let Some(mem_atomic) = self.guest_memory.as_mut() else {
                    anyhow::bail!("Received TxFrameAvailable but guest_memory is not set");
                };
                let _mem = mem_atomic.memory();
                // TODO: memory read operations.

                // Immediately signal the descriptor is done (but length 0 since TX doesn't write
                // back)
                let _ = self.vhost_user_worker_tx.send(VhostWorkerTask::TxFinished { head_index });
                let _ = self.worker_task_event_fd.write(1);
            }
            VhostTask::RxBufferAvailable { head_index, descriptors: _ } => {
                debug!("ProxyManager: RxBufferAvailable head_index={}", head_index);
                // TODO(b/511902487): `descriptors` can represent fragmented buffers in guest
                // memory, and defragmentation shall be implemented.
                let _ = self
                    .vhost_user_worker_tx
                    .send(VhostWorkerTask::RxFinished { head_index, written_len: 0 });
                let _ = self.worker_task_event_fd.write(1);
            }
        }

        Ok(())
    }
}
