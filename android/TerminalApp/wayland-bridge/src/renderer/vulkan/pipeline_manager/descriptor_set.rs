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
use vulkano::descriptor_set::{DescriptorSet, PersistentDescriptorSet, WriteDescriptorSet};
use vulkano::image::{ImageAccess, view::ImageView};

use crate::renderer::error::RendererError;
use crate::renderer::vulkan::pipeline_manager::pipeline_manager::HostRendererPipelineManager;
use crate::renderer::vulkan::pipeline_manager::pipeline_manager::{
    DESCRIPTOR_SET_INDEX_RENDERER_UNIFORM, DESCRIPTOR_SET_INDEX_RENDERER_WINDOW_IMAGE,
    DESCRIPTOR_SET_INDEX_RENDERER_WINDOW_IMAGE_SAMPLER,
};
use crate::renderer::vulkan::pipeline_manager::uniform::RendererVkUniform;

impl HostRendererPipelineManager {
    pub fn create_descriptor_set(
        &self,
        image_view: Option<Arc<ImageView<dyn ImageAccess>>>,
        uniform_buffer: Option<Subbuffer<RendererVkUniform>>,
    ) -> Result<Arc<dyn DescriptorSet>, RendererError> {
        let mut writes = vec![WriteDescriptorSet::sampler(
            DESCRIPTOR_SET_INDEX_RENDERER_WINDOW_IMAGE_SAMPLER,
            self.main_sampler.clone(),
        )];

        if let Some(image) = image_view {
            writes.push(WriteDescriptorSet::image_view(
                DESCRIPTOR_SET_INDEX_RENDERER_WINDOW_IMAGE,
                image,
            ));
        }

        if let Some(uniform) = uniform_buffer {
            writes.push(WriteDescriptorSet::buffer(DESCRIPTOR_SET_INDEX_RENDERER_UNIFORM, uniform));
        }

        PersistentDescriptorSet::new(
            &*self.descriptor_set_allocator,
            self.main_descriptor_set_layout.clone(),
            writes,
        )
        .map(|set| set as Arc<dyn DescriptorSet>)
        .map_err(|err| RendererError::VulkanValidationError(err.to_string()))
    }
}
