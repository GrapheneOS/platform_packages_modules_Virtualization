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
use vulkano::command_buffer::{
    AutoCommandBufferBuilder, PrimaryAutoCommandBuffer, RenderPassBeginInfo, SubpassBeginInfo,
    SubpassEndInfo,
};
use vulkano::format::Format;
use vulkano::image::ImageAspects;
use vulkano::pipeline::{GraphicsPipeline, PipelineLayout};
use vulkano::render_pass::{
    AttachmentDescription, AttachmentDescriptionFlags, AttachmentReference, RenderPass,
    RenderPassCreateFlags, RenderPassCreateInfo, SubpassDescription, SubpassDescriptionFlags,
};

use crate::renderer::error::RendererError;
use crate::renderer::vulkan::pipeline_manager::pipeline_manager::HostRendererPipelineManager;
use crate::renderer::vulkan::surface::swapchain::HostRendererSwapchain;

#[derive(Debug, Clone)]
pub struct RenderPassForFormat {
    pub render_pass: Arc<RenderPass>,
    pub gfx_pipeline: Arc<GraphicsPipeline>,
    pub alpha_gfx_pipeline: Arc<GraphicsPipeline>,
    pub gfx_pipeline_layout: Arc<PipelineLayout>,
}

impl HostRendererPipelineManager {
    pub fn build_render_pass_for_format(
        &self,
        format: Format,
    ) -> Result<Arc<RenderPass>, RendererError> {
        // Create the basic render pass
        let renderpass_create_info = RenderPassCreateInfo {
            flags: RenderPassCreateFlags::empty(),
            attachments: vec![AttachmentDescription {
                flags: AttachmentDescriptionFlags::empty(),
                // For the appropriate format
                format: format,
                // No multisampling
                samples: vulkano::image::SampleCount::Sample1,
                // We intend on filling the entire swapchain image
                load_op: vulkano::render_pass::AttachmentLoadOp::DontCare,
                store_op: vulkano::render_pass::AttachmentStoreOp::Store,
                // Don't care about preserving the previous contents of the swapchain
                initial_layout: vulkano::image::ImageLayout::Undefined,
                // We want to be present ready at the end of the render pass
                final_layout: vulkano::image::ImageLayout::PresentSrc,

                // We don't care about stencil or depth buffering
                stencil_load_op: None,
                stencil_store_op: None,
                stencil_initial_layout: None,
                stencil_final_layout: None,
                ..Default::default()
            }],
            subpasses: vec![SubpassDescription {
                flags: SubpassDescriptionFlags::empty(),
                view_mask: 0,
                input_attachments: vec![],
                color_attachments: vec![Some(AttachmentReference {
                    attachment: 0,
                    layout: vulkano::image::ImageLayout::ColorAttachmentOptimal,
                    stencil_layout: None,
                    aspects: ImageAspects::empty(),
                    ..Default::default()
                })],
                color_resolve_attachments: vec![],
                depth_stencil_attachment: None,
                depth_resolve_mode: None,
                depth_stencil_resolve_attachment: None,
                stencil_resolve_mode: None,
                preserve_attachments: vec![],
                ..Default::default()
            }],
            dependencies: vec![],
            correlated_view_masks: vec![],
            ..Default::default()
        };

        RenderPass::new(self.device.clone(), renderpass_create_info)
            .map_err(|err| RendererError::VulkanValidatedError(err))
    }

    pub fn render_pass_for_format(
        &mut self,
        format: Format,
    ) -> Result<&RenderPassForFormat, RendererError> {
        let found = self.format_to_pipe.contains_key(&format);

        if !found {
            // Try and build the associated pipeline and render pass
            // for this format
            if self.create_all_for_format(format).is_ok() {
                // println!("rp_created");
                let format = self.format_to_pipe.get(&format);
                format.ok_or(RendererError::GenericFailure(
                    "Failed per-format resource creation".into(),
                ))
            } else {
                Err(RendererError::GenericFailure("Failed per-format resource creation".into()))
            }
        } else {
            // println!("rp_not_created");
            let format = self.format_to_pipe.get(&format);
            format
                .ok_or(RendererError::GenericFailure("Failed per-format resource creation".into()))
        }
    }

    pub fn cmd_preamble_for_format(
        &mut self,
        cmd_buffer: &mut AutoCommandBufferBuilder<PrimaryAutoCommandBuffer>,
        swapchain: &mut HostRendererSwapchain,
        image_index: u32,
    ) -> Result<RenderPassForFormat, RendererError> {
        let format = swapchain.get_color_format();
        let render_pass_for_format = self.render_pass_for_format(format)?;

        // Create the necessary framebuffers on the swapchain and insert the commands to build the
        // render pass
        swapchain
            .create_frame_buffers_for_renderpass(render_pass_for_format.render_pass.clone())?;
        let image = swapchain.get_swapchain_image_at_index(image_index);
        let mut rp_begin = RenderPassBeginInfo::framebuffer(image.1);
        let subpass_begin = SubpassBeginInfo::default();
        rp_begin.clear_values = vec![None];

        cmd_buffer.begin_render_pass(rp_begin, subpass_begin)?;

        // We will return the render pass for format which will contain the appropriate
        // pipelines to use for rendering operations
        Ok(render_pass_for_format.clone())
    }

    pub fn cmd_postamble(
        &self,
        cmd_buffer: &mut AutoCommandBufferBuilder<PrimaryAutoCommandBuffer>,
    ) -> Result<(), RendererError> {
        match cmd_buffer.end_render_pass(SubpassEndInfo::default()) {
            Ok(_) => Ok(()),
            Err(err) => Err(RendererError::VulkanValidationError(err)),
        }
    }
}
