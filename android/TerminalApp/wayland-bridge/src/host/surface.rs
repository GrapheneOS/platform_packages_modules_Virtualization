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
use crate::messages::{HostBufferId, HostSurfaceId, WlHostCommitInfo, WlSurfaceRole};
use crate::renderer::error::RendererError;
use crate::renderer::vulkan::renderer::HostRenderer;
use crate::renderer::vulkan::surface::backing_store::DelegateRendererBackingStore;
use crate::renderer::vulkan::surface::resources::HostRendererSurfaceResources;
use crate::renderer::vulkan::surface::swapchain::{
    DelegateRendererPollInfo, DelegateRendererSwapchainPoll, HostRendererSwapchain,
};

use crate::renderer::vulkan::pipeline_manager::instance::RendererVkInstance;
use crate::renderer::vulkan::pipeline_manager::uniform::RendererVkUniform;
use vulkano::buffer::Subbuffer;

#[derive(Debug)]
pub struct WlHostSurface {
    // A surface may not be allocated to a top level window depending
    // on what role it takes.
    pub(in crate::host) initialized: bool,
    pub(in crate::host) mapped: bool,
    pub(in crate::host) urgent_update_pending: bool,
    pub(in crate::host) urgent_pending_copies: Vec<(HostSurfaceId, HostBufferId)>,
    // The actual size of the window
    pub(in crate::host) inner_size: [i32; 2],

    // The size of the buffer that was last passed to us
    pub(in crate::host) buffer_size: [i32; 2],
    pub(in crate::host) offsets: [i32; 2],

    // The absolute position of the surface within the toplevels
    // coordinate space
    pub(in crate::host) surface_offset: [i32; 2],
    pub(in crate::host) backing_store: Option<DelegateRendererBackingStore>,
    pub(in crate::host) swapchain: Option<HostRendererSwapchain>,

    // Surface resources
    pub(in crate::host) surface_resources: HostRendererSurfaceResources,
    pub(in crate::host) backing_store_changed: bool,

    /// Used to hold commit information structures for deferred commits
    pub(in crate::host) commit_latch: Option<WlHostCommitInfo>,
    pub(in crate::host) current_commit: WlHostCommitInfo,

    // Hierarchy information (used for appropriate rendering of the surface stack on a toplevel)
    pub(in crate::host) toplevel_parent: Option<HostSurfaceId>,
    pub(in crate::host) immediate_parent: Option<HostSurfaceId>,

    /// A complete list of assigned surfaces for this toplevel, will be empty for a non-toplevel
    /// surface
    pub(in crate::host) assigned_surfaces: Vec<HostSurfaceId>,

    /// A list of surfaces that have been added to this toplevel surface that
    /// are need of reparenting at the renderer level.
    pub(in crate::host) reparented_surfaces: Vec<HostSurfaceId>,

    /// A list of surfaces that are immediate descendants of this particular surface
    /// This will be used mainly for subsurface rendering
    pub(in crate::host) immediate_descendants: Vec<HostSurfaceId>,
    pub(in crate::host) pending_descendants: Vec<(HostSurfaceId, i32)>,

    /// The relative Z order to the immediate parent of this surface, follows the
    /// convention outlined in [WlDelegateCommitInfo]
    pub(in crate::host) relative_z: Option<i32>,

    /// A list of surfaces to issue callbacks to when the swapchain image is
    /// released back to us.In its most basic form it will include the
    /// id for this surface.
    pub(in crate::host) composition_participants: Vec<HostSurfaceId>,
}

impl WlHostSurface {
    pub fn new(renderer: &mut HostRenderer) -> Result<Self, RendererError> {
        let resource_for_surface = renderer.new_surface_resources()?;

        // The local descriptor set will point to this uniform initially, however,
        // when the surface is moved to a subsurface role, its uniform will point
        // to the uniform buffer owned by the top level window as we will be
        // rendering into the top level windows "canvas".

        Ok(WlHostSurface {
            initialized: false,
            mapped: false,
            urgent_update_pending: false,
            urgent_pending_copies: Vec::new(),
            inner_size: [0, 0],
            buffer_size: [0, 0],
            offsets: [0, 0],
            surface_offset: [0, 0],
            backing_store: None,
            swapchain: None,
            surface_resources: resource_for_surface,
            backing_store_changed: true,
            current_commit: WlHostCommitInfo::default(),
            commit_latch: None,
            assigned_surfaces: Vec::new(),
            reparented_surfaces: Vec::new(),
            immediate_descendants: Vec::new(),
            pending_descendants: Vec::new(),
            composition_participants: Vec::new(),
            toplevel_parent: None,
            immediate_parent: None,
            relative_z: None,
        })
    }

    pub fn instance_buffer(&self) -> Subbuffer<RendererVkInstance> {
        self.surface_resources.instance_buffer()
    }

    pub fn uniform_buffer(&self) -> Subbuffer<RendererVkUniform> {
        self.surface_resources.uniform_buffer()
    }

    pub fn uniform_update_requested(&mut self) -> Option<RendererVkUniform> {
        let data = self.surface_resources.get_uniform();

        if data.0 { Some(data.1) } else { None }
    }

    pub fn instance_update_requested(&mut self) -> Option<RendererVkInstance> {
        let data = self.surface_resources.get_instance();

        if data.0 { Some(data.1) } else { None }
    }

    pub fn current_commit(&self) -> WlHostCommitInfo {
        self.current_commit.clone()
    }

    pub fn set_deferred_commit(&mut self, commit_info: WlHostCommitInfo) {
        self.commit_latch = Some(commit_info);
    }

    pub fn latch_deferred_commit(&mut self) -> Option<WlHostCommitInfo> {
        let returned_value = self.commit_latch.clone();
        if let Some(latched) = &self.commit_latch {
            self.current_commit = latched.clone();
            self.commit_latch = None;
        }

        returned_value
    }

    pub fn set_current_draw_list(&mut self, draw_list: &[HostSurfaceId]) {
        if !self.composition_participants.is_empty() {
            log::warn!(
                "composition_participants was not empty when setting new draw list! Overwriting."
            );
            self.composition_participants.clear();
        }

        self.composition_participants = draw_list.to_owned();
    }

    pub fn get_draw_id_list(&mut self) -> Vec<HostSurfaceId> {
        let list = self.composition_participants.clone();
        self.composition_participants.clear();

        list
    }

    pub fn latch_from_parent_commit(&mut self) {
        // Invoked on all children of a particular surface when it's commit is invoked
        // For some Wayland structures (subsurfaces) portions of their state only changes
        // when the parent surface has a commit invoked on it. These state variables
        // will be managed by this function

        // Update surface offset if we are a subsurface
        if self.current_commit.role_for_surface == WlSurfaceRole::Subsurface {
            let commit = self.current_commit();

            // Change our surface offset
            // if commit.role_for_surface == WlDelegateSurfaceRole::Popup {
            let our_offset = commit.surface_offset.unwrap_or((0, 0));
            self.surface_offset = [our_offset.0, our_offset.1];
            // }
        }
    }

    pub fn urgent_update_pending(&self) -> bool {
        self.urgent_update_pending
    }

    pub fn urgent_update_copy_list(&mut self) -> Vec<(HostSurfaceId, HostBufferId)> {
        let cached_copies = self.urgent_pending_copies.clone();
        self.urgent_pending_copies.clear();

        cached_copies
    }

    pub fn reset_urgent_update_flag(&mut self) {
        self.urgent_update_pending = false;
    }

    pub fn set_urgent_update_flag(
        &mut self,
        urgent_copies: &mut Vec<(HostSurfaceId, HostBufferId)>,
    ) {
        self.urgent_update_pending = true;

        // List should be empty at this point
        assert!(self.urgent_pending_copies.is_empty());
        self.urgent_pending_copies.append(urgent_copies);
    }

    pub fn on_swapchain_image_released(&mut self, image_index: u32) -> DelegateRendererPollInfo {
        if let Some(swapchain) = self.swapchain.as_mut() {
            swapchain.image_finished(image_index)
        } else {
            DelegateRendererPollInfo::default()
        }
    }

    pub fn get_swapchain_poll_info(&mut self) -> Option<DelegateRendererSwapchainPoll> {
        self.swapchain.as_mut().map(|s| s.image_poll())
    }

    pub fn on_surface_fence_completion(&mut self, token: u32) -> DelegateRendererPollInfo {
        self.surface_resources.on_completion_token(token);

        if let Some(swapchain) = self.swapchain.as_mut() {
            swapchain.on_surface_fence_completion(token)
        } else {
            DelegateRendererPollInfo::default()
        }
    }

    pub fn host_renderer_swapchain_size(&self) -> [i32; 2] {
        match &self.swapchain {
            Some(x) => {
                let extents = x.swapchain().image_extent();

                [extents[0].try_into().unwrap(), extents[1].try_into().unwrap()]
            }
            _ => [0, 0],
        }
    }

    pub fn can_do_update(&self) -> bool {
        // For now, we can only have a single image
        // in flight.
        if let Some(swapchain) = &self.swapchain {
            let gpu_busy = self.surface_resources.is_busy();
            let images_available = swapchain.images_available();

            // We can do an update if the GPU (from surface_resources perspective) is
            // not busy and there are images available in the swapchain
            log::trace!("gpu_busy = {} images_available = {}", gpu_busy, images_available);
            !gpu_busy && images_available
        } else {
            // We can never do an update if the swapchain is not
            // presently attached to this surface
            false
        }
    }
}
