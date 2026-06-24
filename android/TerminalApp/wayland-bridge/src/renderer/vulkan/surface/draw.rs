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
use super::super::renderer::HostRenderer;
use crate::renderer::error::RendererError;
use crate::renderer::vulkan::surface::resources::HostRendererSurfaceResources;
use crate::renderer::vulkan::toplevel_context::DelegateRendererToplevelContext;
use vulkano::descriptor_set::DescriptorSetWithOffsets;

impl HostRenderer {
    pub fn surface_draw(
        &mut self,
        context: &mut DelegateRendererToplevelContext,
        surface_resources: &mut HostRendererSurfaceResources,
        surface_alpha: bool,
        acquire_surface_dependencies: bool,
    ) -> Result<(), RendererError> {
        let instance = surface_resources.instance_buffer();
        let descriptor_set = surface_resources.descriptor_set();
        let builder =
            context.vk_cmd_buffer_builder.as_mut().expect("Missing command buffer builder");
        let render_pass = &context.vk_render_pass;

        // Bind the necessary vertex buffers
        builder.bind_vertex_buffers(
            0,
            vec![self.vb_unit_square_as_bytes.clone(), instance.as_bytes().clone()],
        );

        // Bind the descriptor set and the graphics pipeline
        builder.bind_descriptor_sets(
            vulkano::pipeline::PipelineBindPoint::Graphics,
            render_pass.gfx_pipeline_layout.clone(),
            0,
            DescriptorSetWithOffsets::new(descriptor_set, None),
        );

        // We may also need to fix the swapchain surfaces to have an alpha channel
        // as well.
        if !surface_alpha {
            builder.bind_pipeline_graphics(render_pass.gfx_pipeline.clone());
        } else {
            builder.bind_pipeline_graphics(render_pass.alpha_gfx_pipeline.clone());
        }

        // Record the draw, a single instance
        unsafe {
            builder
                .draw(self.vb_unit_square.len().try_into()?, 1, 0, 0)
                .map_err(|err| RendererError::VulkanValidationError(err.to_string()))?;
        }

        // Acquire the surface dependencies IF requested
        // Usually this will be the case, except when the toplevel surface is being drawn
        if acquire_surface_dependencies {
            context.acquire_surface_dependencies(surface_resources);
        }

        Ok(())
    }
}
