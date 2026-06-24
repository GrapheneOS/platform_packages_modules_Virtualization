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
use foldhash::{HashMap, HashMapExt, HashSet, HashSetExt};
use vulkano::descriptor_set::allocator::{
    StandardDescriptorSetAllocator, StandardDescriptorSetAllocatorCreateInfo,
};
use vulkano::image::sampler::{Sampler, SamplerCreateInfo};

use smallvec::smallvec;
use std::collections::BTreeMap;
use std::sync::Arc;
use vulkano::descriptor_set::layout::{
    DescriptorBindingFlags, DescriptorSetLayout, DescriptorSetLayoutBinding,
    DescriptorSetLayoutCreateFlags, DescriptorSetLayoutCreateInfo,
};
use vulkano::device::Device;
use vulkano::device::physical::PhysicalDevice;
use vulkano::format::Format;
use vulkano::pipeline::graphics::GraphicsPipelineCreateInfo;
use vulkano::pipeline::graphics::color_blend::{
    AttachmentBlend, ColorBlendAttachmentState, ColorBlendState, ColorBlendStateFlags,
};
use vulkano::pipeline::graphics::input_assembly::InputAssemblyState;
use vulkano::pipeline::graphics::multisample::MultisampleState;
use vulkano::pipeline::graphics::rasterization::RasterizationState;
use vulkano::pipeline::graphics::vertex_input::{
    VertexInputAttributeDescription, VertexInputBindingDescription, VertexInputState,
};
use vulkano::pipeline::graphics::viewport::ViewportState;
use vulkano::pipeline::layout::{PipelineLayoutCreateFlags, PipelineLayoutCreateInfo};
use vulkano::pipeline::{
    DynamicState, GraphicsPipeline, PipelineCreateFlags, PipelineLayout,
    PipelineShaderStageCreateInfo,
};
use vulkano::render_pass::{RenderPass, Subpass};
use vulkano::shader::ShaderStages;

use crate::renderer::error::RendererError;
use crate::renderer::vulkan::pipeline_manager::render_pass::RenderPassForFormat;
use crate::renderer::vulkan::pipeline_manager::shaders::{FRAGMENT_SHADER_SPV, VERTEX_SHADER_SPV};

// Descriptor binding indices
// The renderer will use a single descriptor set containing
// all the shader resource references necessary to render to the
// window.
pub const DESCRIPTOR_SET_INDEX_RENDERER_UNIFORM: u32 = 0;
pub const DESCRIPTOR_SET_INDEX_RENDERER_WINDOW_IMAGE: u32 = 1;
pub const DESCRIPTOR_SET_INDEX_RENDERER_WINDOW_IMAGE_SAMPLER: u32 = 2;

// Vertex/instance binding constants
pub const VERTEX_BUFFER_INDEX: u32 = 0;
pub const INSTANCE_BUFFER_INDEX: u32 = 1;

// Vertex attribute binding numbers
pub const VERTEX_POSITION_ATTRIBUTE: u32 = 0;
pub const UV_INDEX_ATTRIBUTE: u32 = 1;
pub const SURFACE_XYWH_ATTRIBUTE: u32 = 2;
pub const SURFACE_U0V0_U1V1_ATTRIBUTE: u32 = 3;

// Entry point names for each particular shader
// in the rendering pipeline
pub const VERTEX_ENTRY_POINT_NAME: &str = "main";
pub const FRAGMENT_ENTRY_POINT_NAME: &str = "main";

#[derive(Debug)]
pub struct HostRendererPipelineManager {
    pub(super) format_to_pipe: HashMap<Format, RenderPassForFormat>,
    pub(super) device: Arc<Device>,

    pub(super) main_pipeline_layout: Arc<PipelineLayout>,
    pub(super) main_descriptor_set_layout: Arc<DescriptorSetLayout>,
    pub(super) main_sampler: Arc<Sampler>,
    pub(super) descriptor_set_allocator: Arc<StandardDescriptorSetAllocator>,
}

impl HostRendererPipelineManager {
    pub fn new(device: Arc<Device>) -> Result<Self, RendererError> {
        let mut descriptor_bindings: BTreeMap<u32, DescriptorSetLayoutBinding> = BTreeMap::new();

        // Create our descriptor set layout and subsequently, our pipeline layout
        let mut binding = DescriptorSetLayoutBinding::descriptor_type(
            vulkano::descriptor_set::layout::DescriptorType::UniformBuffer,
        );
        binding.binding_flags = DescriptorBindingFlags::empty();
        binding.descriptor_count = 1;
        binding.stages = ShaderStages::VERTEX;

        // Descriptor set 0, binding 0 is the uniform buffer
        descriptor_bindings.insert(DESCRIPTOR_SET_INDEX_RENDERER_UNIFORM, binding);

        // Our window contents texture image
        let mut binding_texture = DescriptorSetLayoutBinding::descriptor_type(
            vulkano::descriptor_set::layout::DescriptorType::SampledImage,
        );

        binding_texture.binding_flags = DescriptorBindingFlags::empty();
        binding_texture.descriptor_count = 1;
        binding_texture.stages = ShaderStages::FRAGMENT;

        // Descriptor set 0, binding 1 is the texture that defines the window contents
        descriptor_bindings.insert(DESCRIPTOR_SET_INDEX_RENDERER_WINDOW_IMAGE, binding_texture);

        let mut binding_sampler = DescriptorSetLayoutBinding::descriptor_type(
            vulkano::descriptor_set::layout::DescriptorType::Sampler,
        );
        binding_sampler.descriptor_count = 1;
        binding_sampler.stages = ShaderStages::FRAGMENT;
        binding_sampler.binding_flags = DescriptorBindingFlags::empty();

        // Descriptor set 0, binding 2 is the sampler that is to be used to sample window contents
        descriptor_bindings
            .insert(DESCRIPTOR_SET_INDEX_RENDERER_WINDOW_IMAGE_SAMPLER, binding_sampler);

        // Create pipeline layout and associated layout information
        let descriptor_layout_info = DescriptorSetLayoutCreateInfo {
            flags: DescriptorSetLayoutCreateFlags::empty(),
            bindings: descriptor_bindings,
            ..Default::default()
        };

        let descriptor_set_layout: Arc<DescriptorSetLayout> =
            DescriptorSetLayout::new(device.clone(), descriptor_layout_info)?;

        let pipeline_layout_info = PipelineLayoutCreateInfo {
            flags: PipelineLayoutCreateFlags::empty(),
            set_layouts: vec![descriptor_set_layout.clone()],
            push_constant_ranges: vec![],
            ..Default::default()
        };

        let pipeline_layout = PipelineLayout::new(device.clone(), pipeline_layout_info)?;

        // Create our descriptor set allocator
        let generic_descriptor_allocator: Arc<StandardDescriptorSetAllocator> =
            StandardDescriptorSetAllocator::new(
                device.clone(),
                StandardDescriptorSetAllocatorCreateInfo::default(),
            )
            .into();

        // Check if the physical device supports linear filtering on linear-tiled B8G8R8A8_SRGB
        // images. The backing store is created as a linear-tiled image of this format (from
        // HostRenderer::vk_format_for_shm).
        use vulkano::format::FormatFeatures;
        let format_properties =
            device.physical_device().format_properties(Format::B8G8R8A8_SRGB).unwrap();
        let supports_linear = format_properties
            .linear_tiling_features
            .contains(FormatFeatures::SAMPLED_IMAGE_FILTER_LINEAR);

        let sampler_create_info = if supports_linear {
            log::info!(
                "Vulkan physical device supports linear filtering on linear-tiled textures. Using Linear filter."
            );
            SamplerCreateInfo::simple_repeat_linear_no_mipmap()
        } else {
            log::warn!(
                "Vulkan physical device does NOT support linear filtering on linear-tiled textures. Falling back to Nearest filter."
            );
            // TODO: Convert to optimal tiling (and use bilinear filtering) in case when
            // bilinear-on-linear-tiling is not supported by the chipset.
            SamplerCreateInfo::default()
        };
        let sampler = Sampler::new(device.clone(), sampler_create_info)?;

        Ok(HostRendererPipelineManager {
            format_to_pipe: HashMap::default(),
            device: device.clone(),
            main_pipeline_layout: pipeline_layout.clone(),
            descriptor_set_allocator: generic_descriptor_allocator,
            main_descriptor_set_layout: descriptor_set_layout,
            main_sampler: sampler.clone(),
        })
    }

    fn vertex_bindings_for_main_pipeline(
        &self,
    ) -> (HashMap<u32, VertexInputBindingDescription>, HashMap<u32, VertexInputAttributeDescription>)
    {
        let mut binding_hash = HashMap::<u32, VertexInputBindingDescription>::with_capacity(4);
        let mut attribute_hash = HashMap::<u32, VertexInputAttributeDescription>::with_capacity(4);

        // Will have 2 buffers
        // The regular vertex buffer at vertex rate and the secondary vertex buffer
        // at the instance step rate

        // Vertex buffer attributes (all from vertex buffer 0)
        // XY position in NDC co-ordinates as floats
        attribute_hash.insert(
            VERTEX_POSITION_ATTRIBUTE,
            VertexInputAttributeDescription {
                binding: VERTEX_BUFFER_INDEX,
                format: vulkano::format::Format::R32G32_SFLOAT,
                offset: 0,
                ..Default::default()
            },
        );

        // Texture co-ordinate array indices as uint32's
        attribute_hash.insert(
            UV_INDEX_ATTRIBUTE,
            VertexInputAttributeDescription {
                binding: VERTEX_BUFFER_INDEX,
                format: vulkano::format::Format::R32G32_UINT,
                offset: 8,
                ..Default::default()
            },
        );

        // Instance buffer attributes (all from vertex buffer 1)
        // XYWH (xyzx)
        attribute_hash.insert(
            SURFACE_XYWH_ATTRIBUTE,
            VertexInputAttributeDescription {
                binding: INSTANCE_BUFFER_INDEX,
                format: vulkano::format::Format::R32G32B32A32_SINT,
                offset: 0,
                ..Default::default()
            },
        );

        // u0v0 -> u1v1
        attribute_hash.insert(
            SURFACE_U0V0_U1V1_ATTRIBUTE,
            VertexInputAttributeDescription {
                binding: INSTANCE_BUFFER_INDEX,
                format: vulkano::format::Format::R32G32B32A32_SFLOAT,
                offset: 16,
                ..Default::default()
            },
        );

        // Vertex buffer 0 (position/ texture coordinate indices)
        binding_hash.insert(
            VERTEX_BUFFER_INDEX,
            VertexInputBindingDescription {
                stride: 16,
                input_rate: vulkano::pipeline::graphics::vertex_input::VertexInputRate::Vertex,
                ..Default::default()
            },
        );

        // Vertex buffer 1 (position, size and input texture coordinates)
        binding_hash.insert(
            INSTANCE_BUFFER_INDEX,
            VertexInputBindingDescription {
                stride: 32,
                input_rate: vulkano::pipeline::graphics::vertex_input::VertexInputRate::Instance {
                    divisor: 1,
                },
                ..Default::default()
            },
        );

        (binding_hash, attribute_hash)
    }

    fn base_surface_render_pipeline_create_info(
        &self,
        _format: Format,
        render_pass: Arc<RenderPass>,
    ) -> Result<GraphicsPipelineCreateInfo, RendererError> {
        let mut gfx_pipeline_state =
            GraphicsPipelineCreateInfo::layout(self.main_pipeline_layout.clone());
        let vertex_bindings = self.vertex_bindings_for_main_pipeline();
        let mut dynamic_state = HashSet::with_capacity(1);

        // Viewports are modified on a per-window basis
        dynamic_state.insert(DynamicState::Viewport);

        gfx_pipeline_state.flags = PipelineCreateFlags::empty();
        gfx_pipeline_state.color_blend_state = Some(ColorBlendState {
            flags: ColorBlendStateFlags::empty(),
            logic_op: None,
            attachments: vec![ColorBlendAttachmentState::default()],
            blend_constants: [0.0; 4],
            ..Default::default()
        });
        gfx_pipeline_state.depth_stencil_state = None;
        gfx_pipeline_state.input_assembly_state = Some(InputAssemblyState {
            topology: vulkano::pipeline::graphics::input_assembly::PrimitiveTopology::TriangleFan,
            primitive_restart_enable: false,
            ..Default::default()
        });
        gfx_pipeline_state.dynamic_state = dynamic_state;
        gfx_pipeline_state.viewport_state = Some(ViewportState { ..Default::default() });
        gfx_pipeline_state.vertex_input_state = Some(VertexInputState {
            bindings: vertex_bindings.0,
            attributes: vertex_bindings.1,
            ..Default::default()
        });

        gfx_pipeline_state.rasterization_state = Some(RasterizationState {
            depth_clamp_enable: false,
            rasterizer_discard_enable: false,
            polygon_mode: vulkano::pipeline::graphics::rasterization::PolygonMode::Fill,
            cull_mode: vulkano::pipeline::graphics::rasterization::CullMode::None,
            front_face: vulkano::pipeline::graphics::rasterization::FrontFace::Clockwise,
            depth_bias: None,
            line_width: 1.0,
            line_rasterization_mode:
                vulkano::pipeline::graphics::rasterization::LineRasterizationMode::Default,
            line_stipple: None,
            conservative: None,
            ..Default::default()
        });
        gfx_pipeline_state.multisample_state = Some(MultisampleState {
            rasterization_samples: vulkano::image::SampleCount::Sample1,
            ..Default::default()
        });

        let subpass = Subpass::from(render_pass.clone(), 0)
            .ok_or(RendererError::GenericFailure("Failed subpass definition".into()))?;
        let begin_render_pass =
            vulkano::pipeline::graphics::subpass::PipelineSubpassType::BeginRenderPass(subpass);

        gfx_pipeline_state.subpass = Some(begin_render_pass);

        // Create our shaders
        // TODO: These can be precached, but makes no practical difference in this implementation
        let vertex_module = self.create_shader_module(VERTEX_SHADER_SPV)?;
        let fragment_module = self.create_shader_module(FRAGMENT_SHADER_SPV)?;

        let vertex_entry = vertex_module.entry_point(VERTEX_ENTRY_POINT_NAME).ok_or(
            RendererError::GenericFailure("Failed vertex shader entry point lookup".into()),
        )?;
        let fragment_entry = fragment_module.entry_point(FRAGMENT_ENTRY_POINT_NAME).ok_or(
            RendererError::GenericFailure("Failed fragment shader entry point lookup".into()),
        )?;

        let vertex_shader_stage_info = PipelineShaderStageCreateInfo::new(vertex_entry);
        let fragment_shader_stage_info = PipelineShaderStageCreateInfo::new(fragment_entry);

        gfx_pipeline_state.stages = smallvec![vertex_shader_stage_info, fragment_shader_stage_info];

        Ok(gfx_pipeline_state)
    }

    fn build_main_pipeline_for_format(
        &self,
        format: Format,
        render_pass: Arc<RenderPass>,
    ) -> Result<Arc<GraphicsPipeline>, RendererError> {
        let create_info = self.base_surface_render_pipeline_create_info(format, render_pass)?;

        // Try and create the pipeline
        GraphicsPipeline::new(self.device.clone(), None, create_info)
            .map_err(|err| RendererError::VulkanValidatedError(err))
    }

    fn build_alpha_pipeline_for_format(
        &self,
        format: Format,
        render_pass: Arc<RenderPass>,
    ) -> Result<Arc<GraphicsPipeline>, RendererError> {
        let mut create_info = self.base_surface_render_pipeline_create_info(format, render_pass)?;

        // Adjust the create_info, we want SRC_OVER for alpha based rendering
        // Aout = Asrc + (1 - Asrc)Adst
        // Cout = Csrc + (1 - Asrc)Cdst
        // This assumes that the source pixels have been premultiplied, for Wayland this is
        // expected, so we are OK for input formats with an alpha channel

        create_info.color_blend_state = Some(ColorBlendState {
            flags: ColorBlendStateFlags::empty(),
            logic_op: None,
            attachments: vec![ColorBlendAttachmentState {
                blend: Some(AttachmentBlend {
                    src_alpha_blend_factor:
                        vulkano::pipeline::graphics::color_blend::BlendFactor::One,
                    dst_alpha_blend_factor:
                        vulkano::pipeline::graphics::color_blend::BlendFactor::OneMinusSrcAlpha,
                    src_color_blend_factor:
                        vulkano::pipeline::graphics::color_blend::BlendFactor::One,
                    dst_color_blend_factor:
                        vulkano::pipeline::graphics::color_blend::BlendFactor::OneMinusSrcAlpha,
                    color_blend_op: vulkano::pipeline::graphics::color_blend::BlendOp::Add,
                    alpha_blend_op: vulkano::pipeline::graphics::color_blend::BlendOp::Add,
                }),
                ..Default::default()
            }],
            blend_constants: [0.0; 4],
            ..Default::default()
        });

        // Create the graphics pipeline
        GraphicsPipeline::new(self.device.clone(), None, create_info)
            .map_err(|err| RendererError::VulkanValidatedError(err))
    }

    pub fn create_all_for_format(&mut self, format: Format) -> Result<(), RendererError> {
        let render_pass = self.build_render_pass_for_format(format)?;

        let graphics_pipeline = self.build_main_pipeline_for_format(format, render_pass.clone())?;
        let alpha_pipeline = self.build_alpha_pipeline_for_format(format, render_pass.clone())?;

        self.format_to_pipe.insert(
            format,
            RenderPassForFormat {
                render_pass: render_pass.clone(),
                gfx_pipeline: graphics_pipeline.clone(),
                alpha_gfx_pipeline: alpha_pipeline.clone(),
                gfx_pipeline_layout: self.main_pipeline_layout.clone(),
            },
        );
        Ok(())
    }
}
