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
use crate::host::host_application::WlHostApplication;
use crate::messages::HostSurfaceId;
use crate::renderer::error::RendererError;

impl WlHostApplication {
    // Force a top level composition pass
    fn toplevel_composite(
        &mut self,
        id: HostSurfaceId,
        draw_order: Vec<HostSurfaceId>,
    ) -> Result<(), RendererError> {
        // The backing store should have been populated at this point, start the uniform/instance
        // buffer updates. It is expected that our top level will be in this list.
        // It is assumed to be an error if it is not (as any descendant surfaces shouldn't be
        // mapped)

        let mut instance_updates = vec![];
        let mut uniform_updates = vec![];

        let mut instance_buffers = vec![];
        let mut uniform_buffers = vec![];
        let renderer = self.renderer.as_mut().expect("Renderer should be present");

        // The only uniform that should be updated is the toplevel, ignore the others
        // as their descriptor sets will be pointing to the parents uniform buffer
        {
            let Some(toplevel_surface) = self.surface_id_map.get_mut(&id) else {
                return Ok(());
            };

            let uniform_update = toplevel_surface.uniform_update_requested();

            uniform_updates.push(uniform_update);
            uniform_buffers.push(toplevel_surface.uniform_buffer());
        }

        for drawn_surface in &draw_order {
            if let Some(surface) = self.surface_id_map.get_mut(drawn_surface) {
                let instance_update = surface.instance_update_requested();

                instance_updates.push(instance_update);
                instance_buffers.push(surface.instance_buffer());
            }
        }

        // Capture a toplevel context here
        let mut toplevel_context = {
            // Using this list, generate any uniform/instance buffer updates
            let Some(toplevel_surface) = self.surface_id_map.get_mut(&id) else {
                return Ok(());
            };

            // Issue the updates to the rendererer
            renderer.cmd_submit_instance_uniforms_updates(
                &mut toplevel_surface.surface_resources,
                uniform_updates,
                uniform_buffers,
                instance_updates,
                instance_buffers,
            )?;

            // Begin the rendering process for this toplevel
            let Some(swapchain) = toplevel_surface.swapchain.as_mut() else {
                return Ok(());
            };
            renderer.begin_toplevel(swapchain, &mut toplevel_surface.surface_resources)
        }?;

        // Draw the surfaces in the order they appear in the list
        for surface in &draw_order {
            let Some(draw_surface) = self.surface_id_map.get_mut(surface) else {
                continue;
            };
            let Some(backing_store) = draw_surface.backing_store.as_ref() else {
                continue;
            };
            let backing_store_has_alpha = backing_store.has_alpha();

            log::trace!("surface {} drawn to {:?}", surface, draw_surface.surface_offset);

            if draw_surface.backing_store_changed {
                draw_surface.surface_resources.set_backing_store_image(backing_store);
                draw_surface.backing_store_changed = false;
            }

            renderer.surface_draw(
                &mut toplevel_context,
                &mut draw_surface.surface_resources,
                backing_store_has_alpha,
                *surface != id,
            )?;
        }

        let Some(toplevel_surface) = self.surface_id_map.get_mut(&id) else {
            return Ok(());
        };

        // Capture any surfaces that were drawn in this composition pass
        // As we will issue frame callbacks after the swapchain image has been released back
        // The compositor will deliver them to the client if the client had registered for it
        // for a particular surface.
        toplevel_surface.set_current_draw_list(&draw_order);
        renderer.end_toplevel(&mut toplevel_context, &mut toplevel_surface.surface_resources)?;

        // Send out our poll requests to the polling thread
        // let context_swap_poll = toplevel_context.swapchain_poll_request(id);
        let context_fence_poll = toplevel_context.fence_poll_request(id);

        let fence_poll_sender = self.fence_poll_sender.as_ref().unwrap();

        if let Some(fence_poll) = context_fence_poll {
            let _ = fence_poll_sender.send(fence_poll);
        }

        Ok(())
    }

    fn drain_renderer_reparents(&mut self, id: HostSurfaceId) {
        // Perform any reparenting at the renderer level that is necessary
        let renderer_child_surfaces = {
            let Some(parent) = self.surface_id_map.get_mut(&id) else {
                return;
            };

            let renderer_childs = parent.reparented_surfaces.clone();
            parent.reparented_surfaces.clear();
            renderer_childs
        };

        let children = renderer_child_surfaces;
        let parent_uniform_buffer = {
            let Some(parent) = self.surface_id_map.get(&id) else {
                return;
            };

            parent.surface_resources.uniform_buffer()
        };

        for child in children {
            log::trace!("renderer_reparent of {} onto {}", child, id);
            if let Some(child_surface) = self.surface_id_map.get_mut(&child) {
                child_surface
                    .surface_resources
                    .set_as_toplevel_surface(parent_uniform_buffer.clone());
            } else {
                // This can happen in the case of popups, so we need to gracefully handle this case
            }
        }
    }

    pub fn toplevel_update(&mut self, id: HostSurfaceId) {
        self.drain_renderer_reparents(id);

        // Issue the draw commands for the surface draw order
        // This list should be saved so we can issue a surface frame command
        // when the GPU has finished the composition
        let sorted_surface = self.get_surface_draw_order(id);
        log::trace!("toplevel = {}, sorted = {:?}", id, sorted_surface);

        // Issue a toplevel composite
        let _ = self.toplevel_composite(id, sorted_surface);

        // Reset the urgent update flag
        if let Some(surface) = self.surface_id_map.get_mut(&id) {
            surface.reset_urgent_update_flag();
        }
    }
}
