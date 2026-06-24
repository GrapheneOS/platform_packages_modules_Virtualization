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
use vulkano::buffer::Subbuffer;
use vulkano::descriptor_set::{DescriptorImageViewInfo, DescriptorSet, WriteDescriptorSet};
use vulkano::image::sampler::Sampler;
use vulkano::image::{Image, view::ImageView, view::ImageViewCreateInfo};

use crate::renderer::error::RendererError;
use crate::renderer::vulkan::pipeline_manager::pipeline_manager::HostRendererPipelineManager;
use crate::renderer::vulkan::pipeline_manager::pipeline_manager::{
    DESCRIPTOR_SET_INDEX_RENDERER_UNIFORM, DESCRIPTOR_SET_INDEX_RENDERER_WINDOW_IMAGE,
    DESCRIPTOR_SET_INDEX_RENDERER_WINDOW_IMAGE_SAMPLER,
};
use crate::renderer::vulkan::pipeline_manager::uniform::RendererVkUniform;

#[derive(Debug)]
pub struct RendererDescriptorUpdate {
    pub window_image: Option<Arc<ImageView>>,
    pub uniform: Option<Subbuffer<RendererVkUniform>>,
    pub sampler: Option<Arc<Sampler>>,
}

impl RendererDescriptorUpdate {
    pub fn new(
        image_update: Option<Arc<ImageView>>,
        uniform_update: Option<Subbuffer<RendererVkUniform>>,
    ) -> Self {
        Self { window_image: image_update, uniform: uniform_update, sampler: None }
    }

    pub fn update_descriptor_set(
        set: Arc<DescriptorSet>,
        update: RendererDescriptorUpdate,
    ) -> Result<(), RendererError> {
        let mut writes: Vec<WriteDescriptorSet> = Vec::new();

        if let Some(image) = update.window_image {
            let image_write = WriteDescriptorSet::image_view_with_layout(
                DESCRIPTOR_SET_INDEX_RENDERER_WINDOW_IMAGE,
                DescriptorImageViewInfo {
                    image_view: image.clone(),
                    image_layout: vulkano::image::ImageLayout::General,
                },
            );
            writes.push(image_write);
        }

        if let Some(uniform) = update.uniform {
            let uniform_write =
                WriteDescriptorSet::buffer(DESCRIPTOR_SET_INDEX_RENDERER_UNIFORM, uniform);
            writes.push(uniform_write);
        }

        if let Some(sampler) = update.sampler {
            let sampler_write = WriteDescriptorSet::sampler(
                DESCRIPTOR_SET_INDEX_RENDERER_WINDOW_IMAGE_SAMPLER,
                sampler,
            );
            writes.push(sampler_write);
        }

        unsafe {
            set.update_by_ref(writes, vec![])
                .map_err(|err| RendererError::VulkanValidationError(err))
        }
    }
}

impl HostRendererPipelineManager {
    pub fn create_descriptor_set_for_surface(
        &mut self,
    ) -> Result<Arc<DescriptorSet>, RendererError> {
        // Create a descriptor set with no information in it
        // Preload it with the appropriate sampler
        let sampler_write = WriteDescriptorSet::sampler(
            DESCRIPTOR_SET_INDEX_RENDERER_WINDOW_IMAGE_SAMPLER,
            self.main_sampler.clone(),
        );
        DescriptorSet::new(
            self.descriptor_set_allocator.clone(),
            self.main_descriptor_set_layout.clone(),
            vec![sampler_write],
            vec![],
        )
        .map_err(|err| RendererError::VulkanValidatedError(err))
    }
}
