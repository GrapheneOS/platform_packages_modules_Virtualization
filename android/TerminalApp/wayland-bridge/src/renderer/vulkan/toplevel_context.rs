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
use vulkano::command_buffer::{AutoCommandBufferBuilder, PrimaryAutoCommandBuffer};
use vulkano::swapchain::Swapchain;
use vulkano::sync::{fence::Fence, semaphore::Semaphore};

use super::renderer::HostRenderer;
use crate::messages::{HostSurfaceId, WlHostPollRequest};
use crate::renderer::error::RendererError;
use crate::renderer::vulkan::pipeline_manager::render_pass::RenderPassForFormat;

use crate::renderer::vulkan::surface::{
    resources::HostRendererSurfaceResources, swapchain::HostRendererSwapchain,
};

/// Put whatever toplevel resources that need to be "captured" at the beginning
/// of a toplevel rendering pass. These resources will be used for rendering
/// top level + other surfaces.
pub struct DelegateRendererToplevelContext {
    pub(in crate::renderer) vk_cmd_buffer_builder:
        Option<AutoCommandBufferBuilder<PrimaryAutoCommandBuffer>>,
    pub(in crate::renderer) vk_target_swapchain_image: u32,
    pub(in crate::renderer) vk_image_fence_to_use: Arc<Fence>,
    pub(in crate::renderer) vk_render_pass: RenderPassForFormat,
    pub(in crate::renderer) vk_swapchain: Arc<Swapchain>,
    pub(in crate::renderer) vk_dependencies: Vec<(Arc<Semaphore>, Arc<PrimaryAutoCommandBuffer>)>,

    // Built command buffer and fence
    pub(in crate::renderer) vk_toplevel_composite_buffer: Option<Arc<PrimaryAutoCommandBuffer>>,
    pub(in crate::renderer) vk_toplevel_composite_fence: Option<Arc<Fence>>,
    pub(in crate::renderer) vk_toplevel_composite_semaphore: Option<Arc<Semaphore>>,
}

impl DelegateRendererToplevelContext {
    pub fn acquire_surface_dependencies(
        &mut self,
        surface_resources: &mut HostRendererSurfaceResources,
    ) {
        self.vk_dependencies.append(&mut surface_resources.vk_current_dependencies);
    }

    // Used to fetch the appropriate poll request to use for the last submitted command buffer
    pub fn swapchain_poll_request(&self, surface_id: HostSurfaceId) -> Option<WlHostPollRequest> {
        Some(WlHostPollRequest::SwapchainPoll(
            self.vk_image_fence_to_use.clone(),
            self.vk_swapchain.clone(),
            surface_id,
        ))
    }

    // Used to fetch the appropriate poll request to use for the last submitted command buffer
    pub fn fence_poll_request(&self, surface_id: HostSurfaceId) -> Option<WlHostPollRequest> {
        if let Some(fence) = &self.vk_toplevel_composite_fence {
            Some(WlHostPollRequest::Fence(fence.clone(), 0, surface_id))
        } else {
            None
        }
    }
}

impl HostRenderer {
    pub fn begin_toplevel(
        &mut self,
        swapchain: &mut HostRendererSwapchain,
        toplevel_resources: &mut HostRendererSurfaceResources,
    ) -> Result<DelegateRendererToplevelContext, RendererError> {
        // Allocate a command buffer, this command buffer is a one time submit only
        let mut builder = AutoCommandBufferBuilder::primary(
            &*self.vk_cmd_buffer_allocator,
            self.present_queue_family(),
            vulkano::command_buffer::CommandBufferUsage::OneTimeSubmit,
        )?;

        // Allocate an image from the swapchain
        let image_index = swapchain
            .get_next_image()
            .ok_or(RendererError::GenericFailure("Failed to allocate swapchain image".into()))?;

        // Add the preambles to the command buffer
        let render_pass =
            self.pipeline_manager.cmd_preamble_for_format(&mut builder, swapchain, image_index)?;
        swapchain.swapchain_preamble(&mut builder);

        // Surfaces other than the toplevel will have their dependency information
        // added here as they are drawn.

        // At the end of the draw pass, all the dependencies are accumulated and used
        // to submit the resulting command buffer to the GPU.
        Ok(DelegateRendererToplevelContext {
            vk_cmd_buffer_builder: Some(builder),
            vk_target_swapchain_image: image_index,
            vk_render_pass: render_pass,
            vk_swapchain: swapchain.swapchain(),
            vk_dependencies: vec![],
            vk_image_fence_to_use: swapchain.get_swapchain_image_at_index(image_index).2.clone(),

            vk_toplevel_composite_buffer: None,
            vk_toplevel_composite_fence: None,
            vk_toplevel_composite_semaphore: None,
        })
    }

    pub fn end_toplevel(
        &mut self,
        context: &mut DelegateRendererToplevelContext,
        resources: &mut HostRendererSurfaceResources,
    ) -> Result<(), RendererError> {
        self.pipeline_manager.cmd_postamble(context.vk_cmd_buffer_builder.as_mut().unwrap())?;
        let cmd = Arc::new(
            context
                .vk_cmd_buffer_builder
                .take()
                .unwrap()
                .build()
                .map_err(|err| RendererError::VulkanValidationError(err.to_string()))?,
        );

        let merged_dependency = resources.get_merged_dependency_list(context);

        // Collect dependency semaphores
        let dependency_sem =
            merged_dependency.iter().map(|element| element.0.clone()).collect::<Vec<_>>();

        // We want both a fence and a semaphore, so we can gate the present and signal the render
        // completion
        let submission = self.cmd_submit_with_sem_waits(cmd.clone(), dependency_sem, true, true)?;

        // We need both a fence and semaphore for this operation
        // so both should be present
        if submission.0.is_some() && submission.1.is_some() {
            context.vk_toplevel_composite_buffer = Some(cmd.clone());
            context.vk_toplevel_composite_fence = Some(submission.1.unwrap().clone());
            context.vk_toplevel_composite_semaphore = Some(submission.0.clone().unwrap());

            resources.accumulate_toplevel_context(context);

            // Submit the present
            self.cmd_submit_present(
                context.vk_swapchain.clone(),
                submission.0.clone().unwrap(),
                context.vk_target_swapchain_image,
            )
        } else {
            // Error case
            context.vk_toplevel_composite_buffer = None;
            context.vk_toplevel_composite_fence = None;
            context.vk_toplevel_composite_semaphore = None;
            Err(RendererError::GenericFailure(
                "Toplevel composition command buffer submission failure".into(),
            ))
        }
    }
}
