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
use crate::wlcompositor::state::Compositor;

use smithay::input::{SeatHandler, SeatState};
use smithay::output::Output;
use smithay::reexports::wayland_server::{
    Resource,
    backend::{ClientData, ClientId, DisconnectReason},
    protocol::wl_buffer::WlBuffer,
    protocol::wl_output::WlOutput,
    protocol::wl_surface::WlSurface,
};
use smithay::wayland::buffer::BufferHandler;
use smithay::wayland::selection::SelectionHandler;
use smithay::wayland::selection::data_device::{
    ClientDndGrabHandler, DataDeviceHandler, DataDeviceState, ServerDndGrabHandler,
};
use smithay::wayland::shm::{ShmHandler, ShmState};
use smithay::{delegate_data_device, delegate_output, delegate_seat, delegate_shm};

use crate::messages::WlCompositorToHostMessage;
use crate::wlcompositor::state::CompositorThreadMessage;
use crate::wlcompositor::state::DelegateClientState;

impl smithay::wayland::output::OutputHandler for Compositor {
    fn output_bound(&mut self, _output: Output, _wl_output: WlOutput) {}
}

impl SeatHandler for Compositor {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Self> {
        &mut self.seat_state
    }
}

impl ShmHandler for Compositor {
    fn shm_state(&self) -> &ShmState {
        &self.shm_state
    }
}

impl BufferHandler for Compositor {
    fn buffer_destroyed(&mut self, buffer: &WlBuffer) {
        match buffer.client() {
            Some(client) => {
                if let Some(id) = self.host_object_mapper.remove_buffer_id(client.id(), buffer.id())
                {
                    // Notify the host of buffer destruction
                    let msg = WlCompositorToHostMessage::BufferDestroy(id);
                    self.message_to_host(msg);
                } else {
                    // A warning should go here as well
                }
            }
            _ => {
                // A warning should be printed here as we need the client id
                // to remove the association
            }
        }
    }
}

//
// Wl Data Device
//

impl SelectionHandler for Compositor {
    type SelectionUserData = ();
}

impl DataDeviceHandler for Compositor {
    fn data_device_state(&self) -> &DataDeviceState {
        &self.data_device_state
    }
}

impl ClientDndGrabHandler for Compositor {}
impl ServerDndGrabHandler for Compositor {}

// We need a way to pass a notification
// on to the main compositor to instruct
// the host side to clean up any resources
// associated with the client (both buffers and surfaces)
impl ClientData for DelegateClientState {
    fn initialized(&self, _client_id: ClientId) {
        log::info!("connected: {:?}", _client_id);
        let _ = self.connection_sender.send(CompositorThreadMessage::ClientConnect(_client_id));
    }

    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {
        log::info!("disconnected: {:?} {:?}", _client_id, _reason);
        let _ = self.connection_sender.send(CompositorThreadMessage::ClientDisconnect(_client_id));
    }
}

delegate_output!(Compositor);
delegate_data_device!(Compositor);
delegate_shm!(Compositor);
delegate_seat!(Compositor);
