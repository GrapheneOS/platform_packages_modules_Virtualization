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
use crate::host::android::android_window::AndroidPerWindow;
use crate::host::bit_to_symbol_map::BitToSymbolMap;
use crate::messages::{
    HostBufferId, HostBufferReference, HostSurfaceId, HostToplevelOperation, WlBufferMapData,
    WlHostApplicationWindowCreate, WlHostCommitInfo, WlHostMouseButton, WlHostPollRequest,
    WlHostSurfaceType, WlHostToCompositorMessage,
};
use crate::wlcompositor::state::{CompositorMessage, CompositorThreadMessage};
use foldhash::HashMap;
use smithay::reexports::wayland_server::protocol::wl_shm::Format;

use crate::renderer::vulkan::buffer_import::shm::import_buffer;
use crate::renderer::vulkan::pipeline_manager::instance::RendererVkInstance;
use crate::renderer::vulkan::pipeline_manager::uniform::RendererVkUniform;
use crate::renderer::vulkan::renderer::HostRenderer;
use crate::renderer::vulkan::surface::backing_store::DelegateRendererBackingStore;

use smithay::reexports::calloop::channel::Sender as CallloopSender;

use crate::host::surface::WlHostSurface;

#[derive(Debug)]
pub enum HostToplevelItem {
    Android(AndroidPerWindow),
    None(()),
}

impl Default for HostToplevelItem {
    fn default() -> Self {
        HostToplevelItem::None(())
    }
}

#[derive(Debug, Default)]
pub struct WlHostApplication {
    pub(super) monolithic_sender: Option<CallloopSender<CompositorThreadMessage>>,
    pub(super) buffer_id_map: HashMap<HostBufferId, WlBufferMapData>,
    pub(super) renderer: Option<HostRenderer>,
    pub(super) surface_id_map: HashMap<HostSurfaceId, WlHostSurface>,
    pub(super) destroyed_surface_id_map: HashMap<HostSurfaceId, WlHostSurface>,
    pub(super) fence_poll_sender: Option<calloop::channel::Sender<WlHostPollRequest>>,
    pub(super) pending_store_copies: Vec<(HostSurfaceId, HostBufferId)>,
    pub(super) pending_window_operations: Vec<HostToplevelOperation>,
    pub(super) host_per_toplevel: HashMap<HostSurfaceId, HostToplevelItem>,
    pub(super) host_android_window_activity_map: HashMap<u64, HostSurfaceId>,
    pub(super) host_mouse_button_map: BitToSymbolMap<WlHostMouseButton>,
}

impl WlHostApplication {
    pub fn host_add_per_toplevel(&mut self, surface_id: HostSurfaceId, item: HostToplevelItem) {
        self.host_per_toplevel.insert(surface_id, item);
    }

    pub fn host_get_per_toplevel(
        &mut self,
        surface_id: HostSurfaceId,
    ) -> Option<&HostToplevelItem> {
        self.host_per_toplevel.get(&surface_id)
    }

    pub fn host_get_per_toplevel_mut(
        &mut self,
        surface_id: HostSurfaceId,
    ) -> Option<&mut HostToplevelItem> {
        self.host_per_toplevel.get_mut(&surface_id)
    }

    pub fn host_remove_per_toplevel(&mut self, surface_id: HostSurfaceId) {
        self.host_per_toplevel.remove(&surface_id);
    }

    pub fn message_to_compositor(&self, message: WlHostToCompositorMessage) {
        if let Some(callloop_sender) = &self.monolithic_sender {
            let callloop_msg = CompositorThreadMessage::CompositorMessage(CompositorMessage {
                monolithic_sender: None,
                compositor_message: message,
            });
            let _ = callloop_sender.send(callloop_msg);
        }
    }

    pub fn shm_format_from_commit(&self, commit: &WlHostCommitInfo) -> Format {
        match &commit.buffer {
            Some(reference) => match reference {
                HostBufferReference::NullBuffer => {
                    panic!("No buffer attached!");
                }
                HostBufferReference::Buffer(buffer) => {
                    let format = self.buffer_id_map.get(buffer).unwrap();
                    let fmt = Format::try_from(format.info.format).unwrap();
                    fmt
                }
            },
            None => Format::Bgra8888,
        }
    }

    // Returns the actual physical size of the buffer
    pub fn buffer_size_from_commit(&self, commit: &WlHostCommitInfo) -> Option<[i32; 2]> {
        match &commit.buffer {
            Some(reference) => match reference {
                HostBufferReference::NullBuffer => None,
                HostBufferReference::Buffer(buffer) => {
                    let buffer_info = self.buffer_id_map.get(buffer);

                    match buffer_info {
                        Some(info) => Some([info.info.width, info.info.height]),
                        None => None,
                    }
                }
            },
            None => None,
        }
    }

    fn get_sorted_z_list(&self, surface_id: HostSurfaceId) -> Vec<(i32, HostSurfaceId)> {
        let children = self.surface_id_map.get(&surface_id).unwrap().immediate_descendants.clone();
        let mapped = self.surface_id_map.get(&surface_id).unwrap().mapped;

        let mut children_and_z: Vec<(i32, HostSurfaceId)> = vec![];
        let mut combined: Vec<(i32, HostSurfaceId)> = vec![];

        log::trace!("sorted surface {}: {:?}", surface_id, children);

        // If we are not mapped, then it is not possible for any of the children
        // surfaces to be mapped (and subsequently drawn)
        if !mapped {
            log::trace!("{} not mapped", surface_id);
            return vec![];
        }

        for child_id in children {
            let relative_z =
                self.surface_id_map.get(&child_id).unwrap().relative_z.unwrap_or_default();
            log::trace!("{}-c{}:, relative_z = {}", surface_id, child_id, relative_z);
            children_and_z.push((relative_z, child_id));
        }

        // Add the parent with Z = 0 then sort the list
        children_and_z.push((0, surface_id));
        children_and_z.sort_by(|a, b| {
            // We only want to compare the Z order and not the surface id as well
            a.0.cmp(&b.0)
        });

        for child in children_and_z {
            if child.1 != surface_id {
                let mut sorted_sub_list = self.get_sorted_z_list(child.1);
                // Grab the sorted child list and add it to the "output list"
                combined.append(&mut sorted_sub_list);
            } else {
                // Add it as is
                combined.push(child);
            }
        }

        // This is our combined list (with surface_id and z-order)
        // Use this to draw (0 = backmost, 1 = next backmost, etc...)
        log::trace!("combined: {:?}", combined);
        combined
    }

    pub fn get_surface_draw_order(&mut self, toplevel_id: HostSurfaceId) -> Vec<HostSurfaceId> {
        let draw_order_list = self.get_sorted_z_list(toplevel_id);

        draw_order_list.iter().map(|z_surface| z_surface.1).collect()
    }

    pub fn drain_pending_backing_store_copies(&mut self, immediate_release: bool) {
        let internal_copies = self.pending_store_copies.clone();
        self.pending_store_copies.clear();
        self.drain_backing_store_copies(&internal_copies, immediate_release);
    }

    pub fn drain_backing_store_copies(
        &mut self,
        copies: &Vec<(HostSurfaceId, HostBufferId)>,
        immediate_release: bool,
    ) {
        let pending_copies = copies.clone();

        for copy in pending_copies {
            let surface_id = copy.0;
            let buffer_id = copy.1;

            if immediate_release {
                let release = WlHostToCompositorMessage::BufferRelease(buffer_id);
                self.message_to_compositor(release);
            } else if let Some(host_surface) = self.surface_id_map.get_mut(&surface_id) {
                // We can issue the copy here
                if let Some(buffer_map) = self.buffer_id_map.get(&buffer_id) {
                    // Import the buffer
                    let import_result = import_buffer(
                        &mut host_surface.surface_resources,
                        &mut host_surface.backing_store.as_ref().unwrap(),
                        buffer_map,
                    );

                    self.message_to_compositor(WlHostToCompositorMessage::BufferRelease(buffer_id));
                    if import_result.is_err() {
                        // TODO: Probably a better idea to fill the backing store with red instead
                        log::error!("SHM import failure: {}", import_result.unwrap_err());
                    }
                }
            }
        }
    }

    fn create_backing_store_for_surface_map(
        renderer: &mut HostRenderer,
        host_surface: &mut WlHostSurface,
        width: i32,
        height: i32,
        format: Format,
    ) {
        match host_surface.backing_store {
            None => {
                host_surface.backing_store = DelegateRendererBackingStore::new(
                    renderer.logical_device().physical_device().clone(),
                    renderer.logical_device(),
                    renderer.allocator(),
                    width,
                    height,
                    format,
                )
                .ok();
            }
            _ => {
                // If we already have a backing store, we do not need to create one
            }
        }
    }

    fn handle_host_window_creation(&mut self, window_info: WlHostApplicationWindowCreate) {
        let id = window_info.surface_id;

        let window_create_data = self.host_create_window(window_info.clone());
        if window_create_data.0 {
            // Attach said swapchain immediately
            self.host_os_req_attach_swapchain(window_create_data.1, window_info);
        }

        // Issue a surface enter output event here
        let msg = WlHostToCompositorMessage::SurfaceEnterOutput(id);
        self.message_to_compositor(msg);
    }

    pub fn add_pending_backing_store_copy(
        &mut self,
        surface_id: HostSurfaceId,
        buffer_id: HostBufferId,
    ) {
        self.pending_store_copies.push((surface_id, buffer_id));
    }

    pub fn add_pending_window_creation(&mut self, window_info: WlHostApplicationWindowCreate) {
        self.pending_window_operations.push(HostToplevelOperation::ToplevelCreate(window_info));
    }

    pub fn add_pending_window_map(&mut self, surface_id: HostSurfaceId, map: bool) {
        let operation_to_add = match map {
            true => HostToplevelOperation::ToplevelMap(surface_id),
            false => HostToplevelOperation::ToplevelUnmap(surface_id),
        };

        self.pending_window_operations.push(operation_to_add);
    }

    pub fn drain_window_operations(&mut self) {
        let pending_creates = self.pending_window_operations.clone();
        self.pending_window_operations.clear();

        for toplevel_operation in pending_creates {
            match toplevel_operation {
                HostToplevelOperation::ToplevelCreate(window_info) => {
                    self.handle_host_window_creation(window_info);
                }
                HostToplevelOperation::ToplevelUnmap(surface_id) => {
                    self.host_hide_window(surface_id);
                }
                HostToplevelOperation::ToplevelMap(surface_id) => {
                    self.host_show_window(surface_id);
                }
                HostToplevelOperation::ToplevelDestroy(surface_id) => {
                    self.host_destroy_window(surface_id);
                }
                _ => {}
            }
        }
    }

    pub fn handle_surface_unmap(&mut self, id: HostSurfaceId) {
        let host_surface = self.surface_id_map.get_mut(&id).unwrap();
        let surface_type = host_surface.current_commit.host_surface_type.clone();

        // We push this to the top level to avoid passing the necessary host OS specific
        // context down the entire call stack
        host_surface.mapped = false;
        if surface_type != WlHostSurfaceType::HostLayer
            && surface_type != WlHostSurfaceType::HostIgnore
        {
            // Only add this as an unmap operation if we are mapping it
            // to a host equivalent
            self.add_pending_window_map(id, false);
        }
    }

    pub fn handle_surface_map(&mut self, id: HostSurfaceId, commit_info: &WlHostCommitInfo) {
        // Get the full surface size (but first we need the buffer size attached in the commit info)
        // We MUST have an actual buffer attached to get here
        let buffer_size = self.buffer_size_from_commit(commit_info).unwrap();
        let buffer_format = self.shm_format_from_commit(commit_info);
        let target_surface_size =
            commit_info.surface_output_size_offseted(buffer_size[0], buffer_size[1]).unwrap();
        let non_offseted_surface_size =
            commit_info.surface_output_size(buffer_size[0], buffer_size[1]);
        let raw_offset = Self::raw_surface_offset(
            commit_info.surface_offset,
            commit_info.buffer_offset_x,
            commit_info.buffer_offset_y,
        );

        {
            let host_surface =
                self.surface_id_map.get_mut(&id).expect("Undefined surface id used for commit");

            // According to the spec, we need to take into account the offset from the commit when
            // computing the size However, it seems like setting this offset to anything
            // other than 0,0 is discouraged

            // Update the buffer size
            if host_surface.buffer_size != buffer_size || host_surface.offsets != raw_offset {
                // Resize the backing store, only if the buffer size is mismatched

                if host_surface.buffer_size != buffer_size {
                    // Recreate the backing store
                    if let Some(backing_store) = host_surface.backing_store.as_mut() {
                        backing_store.resize(buffer_size[0], buffer_size[1]);
                        host_surface.backing_store_changed = true;
                        log::trace!("new backing store!");
                    }
                }

                host_surface.buffer_size = buffer_size;
                host_surface.offsets = raw_offset;

                // Update this instance buffer as appropriate
                host_surface.surface_resources.update_instance(RendererVkInstance {
                    position_x: host_surface.offsets[0],
                    position_y: host_surface.offsets[1],
                    width: non_offseted_surface_size[0],
                    height: non_offseted_surface_size[1],
                    u0: 0.0,
                    v0: 0.0,
                    u1: 1.0,
                    v1: 1.0,
                });

                log::trace!(
                    "instance - id {}: {}x{} off {} {}",
                    id,
                    non_offseted_surface_size[0],
                    non_offseted_surface_size[1],
                    raw_offset[0],
                    raw_offset[1]
                );
            }

            // The remainder of this should only run if our host_surface_type is NOT a Layer
            if commit_info.host_surface_type != WlHostSurfaceType::HostLayer
                && commit_info.host_surface_type != WlHostSurfaceType::HostIgnore
            {
                if host_surface.mapped {
                    // Surface has already been mapped, we'll take a different approach here
                    let swapchain_size = host_surface.host_renderer_swapchain_size();

                    // Update the uniform (target swapchain size)
                    if host_surface.inner_size != swapchain_size {
                        let width_f32: f32 = swapchain_size[0] as f32;
                        let height_f32: f32 = swapchain_size[1] as f32;
                        // Update the uniform data
                        host_surface.surface_resources.update_uniform(RendererVkUniform {
                            one_over_viewport_x: 1.0 / width_f32,
                            one_over_viewport_y: 1.0 / height_f32,
                            two_over_viewport_x: 2.0 / width_f32,
                            two_over_viewport_y: 2.0 / height_f32,
                            viewport_x: width_f32,
                            viewport_y: height_f32,
                            pad_0: 0.0,
                            pad_1: 0.0,
                        });
                    }
                    host_surface.inner_size = swapchain_size;
                    return;
                } else {
                    let width_f32: f32 = target_surface_size[0] as f32;
                    let height_f32: f32 = target_surface_size[1] as f32;
                    host_surface.surface_resources.update_uniform(RendererVkUniform {
                        one_over_viewport_x: 1.0 / width_f32,
                        one_over_viewport_y: 1.0 / height_f32,
                        two_over_viewport_x: 2.0 / width_f32,
                        two_over_viewport_y: 2.0 / height_f32,
                        viewport_x: width_f32,
                        viewport_y: height_f32,
                        pad_0: 0.0,
                        pad_1: 0.0,
                    });
                    host_surface.inner_size = target_surface_size;
                }
            }
        }

        // If we are not initialized, do it here
        if !self.surface_id_map.get(&id).expect("Undefined surface id for commit").initialized {
            // Create the backing store regardless as we need it for any surface type
            match commit_info.host_surface_type {
                WlHostSurfaceType::HostLayer
                | WlHostSurfaceType::HostPopup
                | WlHostSurfaceType::HostWindow => {
                    let window_create = WlHostApplicationWindowCreate {
                        src_buffer_size: buffer_size,
                        target_window_size: target_surface_size,
                        host_window_type: commit_info.host_surface_type.clone(),
                        surface_id: id,
                        surface_format: buffer_format,
                    };
                    let host_surface = self
                        .surface_id_map
                        .get_mut(&id)
                        .expect("Undefined surface id used for commit");

                    Self::create_backing_store_for_surface_map(
                        self.renderer.as_mut().unwrap(),
                        host_surface,
                        buffer_size[0],
                        buffer_size[1],
                        buffer_format,
                    );

                    // We don't expect HostIgnore types to get here, so we do not need
                    // to consider that case here
                    if commit_info.host_surface_type != WlHostSurfaceType::HostLayer {
                        // Add a pending window creation for our surface here
                        self.add_pending_window_creation(window_create);
                    }
                }
                _ => {
                    // Ignore any other surface type
                }
            }
        }

        let host_surface =
            self.surface_id_map.get_mut(&id).expect("Undefined surface id used for commit");
        // We have finished mapping the surface, save the data
        host_surface.mapped = true;
        host_surface.initialized = true;
    }

    fn raw_surface_offset(
        surface_offset: Option<(i32, i32)>,
        buffer_offset_x: i32,
        buffer_offset_y: i32,
    ) -> [i32; 2] {
        let mut base_x: i32 = buffer_offset_x;
        let mut base_y: i32 = buffer_offset_y;

        if let Some(offset) = surface_offset {
            base_x += offset.0;
            base_y += offset.1;
        }

        [base_x, base_y]
    }

    pub fn dump_tree_leg(&self, id: HostSurfaceId, parent_id: Option<HostSurfaceId>, level: u32) {
        // Dump the leg here
        let descendants = self.surface_id_map.get(&id).unwrap().immediate_descendants.clone();
        let parent = self.surface_id_map.get(&id).unwrap().immediate_parent;

        // Quick check to see if our parents match
        if parent != parent_id {
            log::trace!("parent mistmatch!! id: {:?} in structure {:?}", parent_id, parent);
        }

        log::trace!(
            "l{}-surface {}: parent = {:?} descendants = {:?}",
            level,
            id,
            parent,
            descendants
        );
        for descendant in descendants {
            self.dump_tree_leg(descendant, Some(id), level + 1);
        }
    }

    pub fn dump_surface_tree(&self, id: HostSurfaceId) {
        {
            let assigned = self.surface_id_map.get(&id).unwrap().assigned_surfaces.clone();
            log::trace!("Assigned surfaces to {}: {:?}", id, assigned);

            log::trace!("Surface Tree: ");
        }

        let surface = self.surface_id_map.get(&id).unwrap();
        self.dump_tree_leg(id, surface.immediate_parent, 0);
    }
}
