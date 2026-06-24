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
use crate::messages::{
    WlCompositorToHostMessage, WlHostCommitInfo, WlHostSurfaceType, WlSurfaceRole,
    host_surface_type_for_role,
};
use crate::wlcompositor::handlers::ClientId;
use crate::wlcompositor::state::Compositor;
use crate::wlcompositor::state::DelegateClientState;
use smithay::reexports::wayland_server::{Client, Resource, protocol::wl_surface::WlSurface};
use smithay::wayland::compositor::{
    CompositorClientState, CompositorHandler, CompositorState, is_sync_subsurface,
};

impl CompositorHandler for Compositor {
    fn compositor_state(&mut self) -> &mut CompositorState {
        &mut self.state
    }

    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        &client.get_data::<DelegateClientState>().unwrap().compositor_client_state
    }

    fn commit(&mut self, surface: &WlSurface) {
        let surface_role = Compositor::get_delegate_role_for_surface(surface);
        let host_role = host_surface_type_for_role(surface_role);

        // Break out early if we are to ignore this host surface type
        if host_role == WlHostSurfaceType::HostIgnore {
            return;
        }

        // Invoke any external state handlers/trackers that we may need to employ
        self.popup_manager.commit(surface);
        self.xdg_send_initial_configure(surface);

        let commit_info = match host_role {
            // It is expected these two will map to host window (and will have available render
            // targets)
            WlHostSurfaceType::HostWindow | WlHostSurfaceType::HostPopup => {
                // A Z-order and a parent surface are not necessary
                // Any pending commits on this surface will be updated, with the associated
                // buffer release and frame callbacks being issued after completion
                let commit_info = self.get_commit_info_for_host_surface(surface);

                // Deferred commits are always false for these types
                (false, commit_info)
            }
            WlHostSurfaceType::HostLayer => {
                // We need a Z-order and a parent surface
                // Anything other than a WlSubsurface should NOT be sync
                let commit_info = self.get_commit_info_for_host_layer(surface);
                let is_sync =
                    is_sync_subsurface(surface) && surface_role == WlSurfaceRole::Subsurface;

                (is_sync, commit_info)
            }
            _ => {
                // Should not get here in practice
                (false, WlHostCommitInfo::default())
            }
        };

        // Look up the host surface id and transfer the commit information over
        // It should have already been defined at this point
        let host_surface_id = self.host_object_mapper.get_surface_id_from_surface(surface);

        // Push the commit to the host
        let commit_msg = match commit_info.0 {
            true => WlCompositorToHostMessage::DeferredSurfaceCommit(
                host_surface_id.unwrap(),
                commit_info.1,
            ),
            _ => WlCompositorToHostMessage::SurfaceCommit(host_surface_id.unwrap(), commit_info.1),
        };

        self.message_to_host(commit_msg);
    }

    fn new_surface(&mut self, surface: &WlSurface) {
        let surface_id = self.host_object_mapper.get_surface_id_from_surface(surface);
        if let Some(host_surface_id) = surface_id {
            log::trace!("surface defined: {} {:?}", host_surface_id, surface.client());
            self.message_to_host(WlCompositorToHostMessage::SurfaceCreated(host_surface_id));
        }
    }

    fn destroyed(&mut self, surface: &WlSurface) {
        let client: Option<ClientId> = match surface.client() {
            Some(client) => Some(client.id()),
            None => None,
        };

        match client {
            Some(id) => {
                let id = self.host_object_mapper.remove_surface_id(id, surface.id());

                if let Some(surface_id) = id {
                    // send_message(self.delegate_sender.as_ref(),
                    // &WlDelegateMessage::SurfaceDestroyed(surface_id));
                    self.message_to_host(WlCompositorToHostMessage::SurfaceDestroyed(surface_id));
                }
            }
            _ => {}
        }
    }

    fn new_subsurface(&mut self, surface: &WlSurface, parent: &WlSurface) {
        // Both surfaces should already exist, however, the "surface" one becomes
        // a subsurface of "parent". This can be its own message to the host renderer.
        let surface_id = self.host_object_mapper.get_surface_id_from_surface(surface).unwrap();
        let parent_id = self.host_object_mapper.get_surface_id_from_surface(parent).unwrap();

        // We need to send the relative Z (to the parent) over. The initial placement will be
        // at the topmost part of the stack.
        let relative_z = Self::get_subsurface_z_order(parent, surface);

        // Notify the host side of the pending association, this association needs to be made clear
        // when the immediate parent has a commit run on it.
        // Since we will use the parents top level parent, we do not need to send it over
        let msg = WlCompositorToHostMessage::DeferredSurfaceAssociation(
            surface_id, parent_id, relative_z,
        );
        self.message_to_host(msg);
    }
}
