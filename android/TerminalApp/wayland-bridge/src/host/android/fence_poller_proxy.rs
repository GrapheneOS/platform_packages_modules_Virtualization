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
use super::android_messages::AndroidFenceNotification;
use crate::FencePollProxy;
use crate::messages::{WlHostFenceCompletion, WlHostPollRequest};
use calloop::channel;

// Our implementation of the Android fence poller, which is slightly different
pub struct AndroidFencePollerProxy {
    poller_rx: channel::Channel<WlHostPollRequest>,
    poller_tx: channel::Sender<AndroidFenceNotification>,
    poller_req: channel::Sender<WlHostPollRequest>,
}

impl AndroidFencePollerProxy {
    pub fn new(
        rx: channel::Channel<WlHostPollRequest>,
        tx: channel::Sender<AndroidFenceNotification>,
        req: channel::Sender<WlHostPollRequest>,
    ) -> Self {
        AndroidFencePollerProxy { poller_rx: rx, poller_tx: tx, poller_req: req }
    }
}

impl FencePollProxy for AndroidFencePollerProxy {
    fn try_recv(&mut self) -> Option<WlHostPollRequest> {
        let recv = self.poller_rx.try_recv();
        match recv {
            Ok(req) => Some(req),
            Err(_error) => None,
        }
    }

    fn recv(&mut self) -> Option<WlHostPollRequest> {
        self.poller_rx.recv().ok()
    }

    fn completion(&mut self, completion: WlHostFenceCompletion) {
        let _ = self.poller_tx.send(AndroidFenceNotification::Completion(completion));
    }

    fn notify_connection(&mut self) {
        // Send over the request channel
        let _ = self.poller_tx.send(AndroidFenceNotification::Connection(self.poller_req.clone()));
    }
}
