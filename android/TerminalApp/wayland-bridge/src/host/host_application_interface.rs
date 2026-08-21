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
use crate::ffi::events::MetaState;
use crate::messages::{
    HostSurfaceId, WlBufferMapData, WlCompositorToHostMessage, WlHostApplicationWindowCreate,
    WlHostElementState, WlHostFenceCompletion, WlHostMouseButton, WlHostPhysicalSize,
    WlHostPollRequest, WlHostToCompositorMessage,
};
use rustix::fd::BorrowedFd;

use crate::host::android::android_input::mouse_symbol_map;
use crate::host::host_application::WlHostApplication;
use crate::host::surface::WlHostSurface;
use crate::renderer::vulkan::renderer::HostRenderer;
use crate::renderer::vulkan::surface::swapchain::{
    HostRendererSwapchain, RendererWindowSurfaceData,
};
use crate::wlcompositor::state::CompositorThreadMessage;

impl WlHostApplication {
    pub fn new() -> Result<WlHostApplication, ()> {
        let mut app = WlHostApplication::default();
        let renderer = HostRenderer::new();

        // Apply the mouse button map
        app.host_mouse_button_map.set_translation(mouse_symbol_map());

        match renderer {
            Ok(host_renderer) => {
                app.renderer = Some(host_renderer);
                Ok(app)
            }
            Err(_) => Err(()),
        }
    }

    pub fn host_map_mouse_button_pressed(&mut self, active_mask: u32) -> Vec<WlHostMouseButton> {
        self.host_mouse_button_map.difference_set(active_mask)
    }

    pub fn host_map_mouse_button_release(&mut self, active_mask: u32) -> Vec<WlHostMouseButton> {
        self.host_mouse_button_map.difference_clear(active_mask)
    }

    pub fn host_on_surface_created(&mut self, msg: &WlCompositorToHostMessage) {
        let id = msg.surface_id();
        let new_host_surface = WlHostSurface::new(self.renderer.as_mut().unwrap());

        match new_host_surface {
            Ok(host_surface) => {
                self.surface_id_map.insert(id, host_surface);
            }
            Err(renderer_error) => {
                log::error!(
                    "Error creating new WlHostSurface for surface {}: {}",
                    id,
                    renderer_error
                );
            }
        }
    }

    pub fn host_on_buffer_definition(&mut self, msg: &WlCompositorToHostMessage, direct: bool) {
        let id = msg.buffer_id();
        let info = msg.buffer_info();

        // We should not receive a buffer definition that already exists, check for this
        assert!(!self.buffer_id_map.contains_key(&id));

        if direct {
            // SAFETY: info.buffer_fd is a valid file descriptor.
            let borrowed = unsafe { BorrowedFd::borrow_raw(info.buffer_fd) };
            let fd = borrowed.try_clone_to_owned();
            match fd {
                Ok(owned) => {
                    self.buffer_id_map
                        .insert(id, WlBufferMapData { info: info.clone(), fd: owned });
                }
                Err(_error) => {
                    panic!(
                        "Error importing fd on buffer definition message: {}",
                        std::io::Error::last_os_error().raw_os_error().unwrap()
                    );
                }
            }
        } else {
            panic!("Non-direct buffers are not supported");
        }
    }

    pub fn host_on_buffer_destroyed(&mut self, msg: &WlCompositorToHostMessage) {
        let id = msg.buffer_id();

        self.buffer_id_map.remove(&id);
    }

    pub fn host_on_surface_destroyed(&mut self, msg: &WlCompositorToHostMessage) {
        let surface_id = msg.surface_id();

        // Remove any references to this surface from its parents
        // and descendants
        self.reparent_surface_before_destruction(surface_id);

        // The surface has been destroyed, free any resources associated with it
        let host_surface = self.surface_id_map.get_mut(&surface_id);

        if let Some(_surface) = host_surface {
            // Remove the association and destroy the host window (only for surfaces which
            // aren't a layer)
            self.host_destroy_window(surface_id);

            // Remove the surface from the map (this will unmap and destroy it)
            let _ = self.surface_id_map.remove(&surface_id);
        }
    }

    pub fn host_on_compositor_create_info(&mut self, _msg: &WlCompositorToHostMessage) {}

    pub fn host_on_deferred_surface_association(&mut self, msg: &WlCompositorToHostMessage) {
        let (surface_id, parent_id, relative_z) = msg.deferred_surface_association();

        log::trace!("deferred_association: surface {} parent {}", surface_id, parent_id);
        if let Some(parent_surface) = self.surface_id_map.get_mut(&parent_id) {
            // Add it to our pending descendants list
            parent_surface.pending_descendants.push((surface_id, relative_z));
        }
    }

    pub fn host_on_deferred_surface_commit(&mut self, msg: &WlCompositorToHostMessage) {
        let surface_id = msg.surface_id();
        let surface_commit_info = msg.commit_info();
        let Some(host_surface) = self.surface_id_map.get_mut(&surface_id) else {
            return;
        };

        log::trace!("deferred: {} {:?}", surface_id, surface_commit_info);
        // Save the deferred commit for this surface
        // We may need to part out the position and the relative z positions as
        // those are to be applied when the immediate parent state is committed.
        host_surface.set_deferred_commit(surface_commit_info.clone());

        // We should still assume pending child surfaces on this commit
        let pending_children = host_surface.pending_descendants.clone();
        host_surface.pending_descendants.clear();

        for child in pending_children {
            self.assume_child_surface(surface_id, child.0, child.1);
        }

        // Assume pending child surfaces
        self.dump_surface_tree(surface_id);
    }

    pub fn host_on_surface_commit(&mut self, msg: &WlCompositorToHostMessage) {
        let surface_id = msg.surface_id();
        let surface_commit_info = msg.commit_info();

        log::trace!("{:?} {:?}", surface_id, surface_commit_info);

        let urgent_update = self.commit_state_update(surface_id, surface_commit_info);
        self.dump_surface_tree(surface_id);

        // We may need to create windows, do so here
        self.drain_window_operations();

        // We can retrieve both the updatable and mapped flags
        // from the surface at this point, so we can check it
        // later.
        let mapped = self.surface_id_map.get(&surface_id).map(|s| s.mapped).unwrap_or(false);

        // If this surface is not mapped, we do not need any render updates
        // we can bail early
        if !mapped {
            return;
        }

        // Handle any pending copies (from supplied buffers to backing stores)
        // If we can not render to this toplevel yet, then we should skip this
        // part as the backing store could be currently in use by the GPU.
        //
        // Set immediate_release to true to immediately release buffers
        // and drop any pending copies
        let toplevel_surface = self.surface_id_map.get(&surface_id).and_then(|s| s.toplevel_parent);
        let toplevel_id = toplevel_surface.unwrap_or(surface_id);

        // We need to check if our toplevel is both updatable and mapped
        let (toplevel_updatable, toplevel_mapped, swapchain_attached) = {
            let Some(toplevel_surface_struct) = self.surface_id_map.get_mut(&toplevel_id) else {
                return;
            };
            let toplevel_updatable = toplevel_surface_struct.can_do_update();
            let toplevel_mapped = toplevel_surface_struct.mapped;

            (toplevel_updatable, toplevel_mapped, toplevel_surface_struct.swapchain.is_some())
        };

        if toplevel_mapped {
            // Pending backing store copies should be deferred if we have an urgent update
            if toplevel_updatable {
                self.drain_pending_backing_store_copies(false);
                self.toplevel_update(toplevel_id);
            } else {
                // Drop this update as we can't proceed forward
                log::trace!(
                    "Update dropped! [updatable: {}, urgent: {}]",
                    toplevel_updatable,
                    urgent_update
                );

                // If we have an urgent update, mark this toplevel surface as urgent
                // Transfer over the pending copies as these wil be handled
                // during the urgent update handler
                if !swapchain_attached {
                    // If no swapchain is attached, buffer the frame by copying it to backing store.
                    // We will trigger the update when the swapchain is attached.
                    self.drain_pending_backing_store_copies(false);
                } else if urgent_update {
                    let mut copies = self.pending_store_copies.clone();
                    self.pending_store_copies.clear();
                    if let Some(surface) = self.surface_id_map.get_mut(&toplevel_id) {
                        surface.set_urgent_update_flag(&mut copies);
                    }
                } else {
                    // We can immediately release the pending copies as we do not have an urgent
                    // update
                    self.drain_pending_backing_store_copies(true);
                    self.host_issue_frame_callback_for_surface(surface_id);
                }
            }
        } else {
            // Also drain pending backing stores with immediate releases here
            self.drain_pending_backing_store_copies(true);
            self.host_issue_frame_callback_for_surface(surface_id);
        }
    }

    /// This function can be used to perform the default action for each message
    /// that comes in from the compositor to the host.
    ///
    /// Alternatively, the individual functions can be invoked on the host implementation
    /// side. This gives an opportunity to any host implementation to perform any additional
    /// actions if needed.
    pub fn host_on_event_default(&mut self, msg: WlCompositorToHostMessage) {
        match &msg {
            WlCompositorToHostMessage::BufferDefinition(_, _) => {
                self.host_on_buffer_definition(&msg, false);
            }
            WlCompositorToHostMessage::BufferDefinitionDirect(_, _) => {
                self.host_on_buffer_definition(&msg, true);
            }
            WlCompositorToHostMessage::BufferDestroy(_) => {
                self.host_on_buffer_destroyed(&msg);
            }
            WlCompositorToHostMessage::CompositorConnectionInfo(_) => {
                self.host_on_compositor_create_info(&msg);
            }
            WlCompositorToHostMessage::DeferredSurfaceAssociation(_, _, _) => {
                self.host_on_deferred_surface_association(&msg);
            }
            WlCompositorToHostMessage::DeferredSurfaceCommit(_, _) => {
                self.host_on_deferred_surface_commit(&msg);
            }
            WlCompositorToHostMessage::SurfaceCommit(_, _) => {
                self.host_on_surface_commit(&msg);
            }
            WlCompositorToHostMessage::SurfaceCreated(_) => {
                self.host_on_surface_created(&msg);
            }
            WlCompositorToHostMessage::SurfaceDestroyed(_) => {
                self.host_on_surface_destroyed(&msg);
            }
            _ => {}
        }
    }

    fn host_issue_frame_callback_for_surface(&self, surface_id: HostSurfaceId) {
        let msg = WlHostToCompositorMessage::FrameCallback(surface_id);
        self.message_to_compositor(msg);
    }

    fn swapchain_poll_request(
        surface: &mut WlHostSurface,
        surface_id: HostSurfaceId,
    ) -> Option<WlHostPollRequest> {
        let swap_poll_info = surface.get_swapchain_poll_info()?;
        Some(WlHostPollRequest::SwapchainPoll(
            swap_poll_info.fence,
            swap_poll_info.swapchain,
            surface_id,
        ))
    }

    pub fn host_req_fence_completion(&mut self, completion: WlHostFenceCompletion) {
        match completion {
            WlHostFenceCompletion::SwapchainImageReleased(index, surface_id) => {
                // Our fence has been completed
                let mut run_urgent_update = false;
                let mut urgent_copies = Vec::new();
                if let Some(host_surface) = self.surface_id_map.get_mut(&surface_id) {
                    let poll_info = host_surface.on_swapchain_image_released(index);

                    if poll_info.issue_swapchain_poll {
                        if let Some(poll) =
                            WlHostApplication::swapchain_poll_request(host_surface, surface_id)
                        {
                            if let Some(sender) = &self.fence_poll_sender {
                                let _ = sender.send(poll);
                            }
                        }
                    }

                    let issue_frame_cb = poll_info.issue_frame_cb;
                    let draw_list =
                        if issue_frame_cb { host_surface.get_draw_id_list() } else { Vec::new() };

                    if host_surface.urgent_update_pending() && host_surface.can_do_update() {
                        run_urgent_update = true;
                        urgent_copies = host_surface.urgent_update_copy_list();
                    }

                    log::trace!("fence callback send");

                    if issue_frame_cb {
                        // Issue our frame callbacks
                        for surface in draw_list {
                            self.host_issue_frame_callback_for_surface(surface);
                        }
                    }
                } else if let Some(host_surface) =
                    self.destroyed_surface_id_map.get_mut(&surface_id)
                {
                    host_surface.on_swapchain_image_released(index);
                }

                if run_urgent_update {
                    self.drain_backing_store_copies(&urgent_copies, false);
                    self.toplevel_update(surface_id);
                }
            }
            WlHostFenceCompletion::SurfaceFenceCompleted(token, surface_id) => {
                // Fence completion (using the token value)
                log::trace!("remove token {}", token);

                let mut run_urgent_update = false;
                let mut urgent_copies = Vec::new();
                if let Some(host_surface) = self.surface_id_map.get_mut(&surface_id) {
                    let poll_info = host_surface.on_surface_fence_completion(token);

                    if poll_info.issue_swapchain_poll {
                        if let Some(poll) =
                            WlHostApplication::swapchain_poll_request(host_surface, surface_id)
                        {
                            if let Some(sender) = &self.fence_poll_sender {
                                let _ = sender.send(poll);
                            }
                        }
                    }

                    let issue_frame_cb = poll_info.issue_frame_cb;
                    let draw_list =
                        if issue_frame_cb { host_surface.get_draw_id_list() } else { Vec::new() };

                    if host_surface.urgent_update_pending() && host_surface.can_do_update() {
                        run_urgent_update = true;
                        urgent_copies = host_surface.urgent_update_copy_list();
                    }

                    if issue_frame_cb {
                        // Issue our frame callbacks
                        for surface in draw_list {
                            self.host_issue_frame_callback_for_surface(surface);
                        }
                    }
                } else if let Some(host_surface) =
                    self.destroyed_surface_id_map.get_mut(&surface_id)
                {
                    host_surface.on_surface_fence_completion(token);
                }

                if run_urgent_update {
                    self.drain_backing_store_copies(&urgent_copies, false);
                    self.toplevel_update(surface_id);
                }
            }
        }
    }

    pub fn host_req_resize(&self, surface: HostSurfaceId, size: WlHostPhysicalSize) {
        let msg = WlHostToCompositorMessage::Resized(surface, size);
        self.message_to_compositor(msg);
    }

    pub fn host_req_close(&self, surface: HostSurfaceId) {
        let msg = WlHostToCompositorMessage::CloseRequested(surface);
        self.message_to_compositor(msg);
    }

    pub fn host_req_cursor_moved(
        &self,
        surface: HostSurfaceId,
        x: f64,
        y: f64,
        time: u32,
        meta_state_raw: u32,
    ) {
        let msg = WlHostToCompositorMessage::CursorMoved(surface, x, y, time, meta_state_raw);
        self.message_to_compositor(msg);
    }

    #[allow(dead_code)]
    pub fn host_req_keyboard_enter(&self, surface: HostSurfaceId) {
        let msg = WlHostToCompositorMessage::KeyboardEnter(surface);
        self.message_to_compositor(msg);
    }

    pub fn host_req_keyboard_input(
        &self,
        raw_key: u32,
        event_time: Option<u32>,
        state: WlHostElementState,
        meta_state: MetaState,
    ) {
        let msg = WlHostToCompositorMessage::Keyboard(raw_key, event_time, state, meta_state);
        self.message_to_compositor(msg);
    }

    pub fn host_req_mouse_input(
        &self,
        state: WlHostElementState,
        button: WlHostMouseButton,
        time: u32,
        meta_state_raw: u32,
    ) {
        let msg = WlHostToCompositorMessage::MouseInput(0, state, button, time, meta_state_raw);
        self.message_to_compositor(msg);
    }

    pub fn host_req_mouse_frame(&self) {
        let msg = WlHostToCompositorMessage::MouseFrame;
        self.message_to_compositor(msg);
    }

    pub fn host_req_cursor_leave(&self, surface: HostSurfaceId) {
        let msg = WlHostToCompositorMessage::CursorLeft(surface);
        self.message_to_compositor(msg);
    }

    pub fn host_req_cursor_enter(&self, surface: HostSurfaceId) {
        let msg = WlHostToCompositorMessage::CursorEntered(surface);
        self.message_to_compositor(msg);
    }

    pub fn host_req_mouse_wheel(
        &self,
        surface: HostSurfaceId,
        h_scroll: f64,
        v_scroll: f64,
        time: u32,
        meta_state_raw: u32,
    ) {
        let msg = WlHostToCompositorMessage::MouseWheel(
            surface,
            h_scroll,
            v_scroll,
            time,
            meta_state_raw,
        );
        self.message_to_compositor(msg);
    }

    pub fn host_os_req_attach_compositor_sender(
        &mut self,
        compositor_sender: calloop::channel::Sender<CompositorThreadMessage>,
    ) {
        self.monolithic_sender = Some(compositor_sender);
    }
    pub fn host_os_req_attach_poller_sender(
        &mut self,
        sender: calloop::channel::Sender<WlHostPollRequest>,
    ) {
        self.fence_poll_sender = Some(sender);
    }

    // Used if the swapchain needs to be attached after a toplevel surface
    // has been created.
    pub fn host_os_req_attach_swapchain(
        &mut self,
        data: RendererWindowSurfaceData,
        info: WlHostApplicationWindowCreate,
    ) {
        let width = info.target_window_size[0];
        let height = info.target_window_size[1];
        let logical_device = self.renderer.as_ref().unwrap().logical_device();
        let present_queue_family = self.renderer.as_ref().unwrap().present_queue_family();
        let surface_id = info.surface_id;

        let window_swapchain = HostRendererSwapchain::new(
            logical_device.physical_device().clone(),
            logical_device,
            present_queue_family,
            0,
            1,
            data,
        );

        match window_swapchain {
            Ok(mut swapchain) => {
                let Some(host_surface) = self.surface_id_map.get_mut(&surface_id) else {
                    return;
                };

                // Size the swapchain for the current window
                if let Err(renderer_error) = swapchain.resize(width, height) {
                    log::error!(
                        "Failed to perform initial swapchain resize for surface {}: {}",
                        surface_id,
                        renderer_error
                    );
                }
                host_surface.swapchain = Some(swapchain);
                if host_surface.backing_store.is_some() && host_surface.can_do_update() {
                    log::info!(
                        "Swapchain attached and backing store present, triggering update for surface {}",
                        surface_id
                    );
                    self.toplevel_update(surface_id);
                }
            }
            Err(renderer_error) => {
                if let Some(host_surface) = self.surface_id_map.get_mut(&surface_id) {
                    host_surface.swapchain = None;
                }
                log::error!(
                    "Failed to create swapchain for surface {}: {}",
                    surface_id,
                    renderer_error
                );
            }
        }
    }

    // For the OS specific functions that will be called by the base WlHostApplication
    // implementation The bool indicates when true, that the swapchain can be created
    // immediately after this call false indicates that the swapchain will be attached later
    // with host_os_req_attach_swapchain
    //
    // Updates will not be processed until a swapchain has been attached to the
    // toplevel window.
    pub fn host_create_window(
        &mut self,
        info: WlHostApplicationWindowCreate,
    ) -> (bool, RendererWindowSurfaceData) {
        (false, self.host_android_create_window(info))
    }

    pub fn host_resize_window_swapchain(
        &mut self,
        surface_id: HostSurfaceId,
        width: i32,
        height: i32,
    ) {
        if let Some(host_surface) = self.surface_id_map.get_mut(&surface_id) {
            if let Some(swapchain) = &mut host_surface.swapchain {
                let _ = swapchain.resize(width, height);
            }
        }
    }

    pub fn host_destroy_window(&mut self, id: HostSurfaceId) {
        self.host_android_destroy_window(id);

        // We can just remove it from the hash, the invocations above allow
        // any OS specific structures to be updated.
        self.host_remove_per_toplevel(id);
    }

    pub fn host_show_window(&mut self, id: HostSurfaceId) {
        self.host_android_show_window(id, true);
    }

    pub fn host_hide_window(&mut self, id: HostSurfaceId) {
        self.host_android_show_window(id, false);
    }

    pub fn host_force_close_window(&mut self, surface_id: HostSurfaceId) {
        if self.surface_id_map.contains_key(&surface_id) {
            log::warn!("Forcefully closing surface {} after 1s grace period", surface_id);
            self.reparent_surface_before_destruction(surface_id);
            self.host_destroy_window(surface_id);
            let _ = self.surface_id_map.remove(&surface_id);
        }
    }
}
