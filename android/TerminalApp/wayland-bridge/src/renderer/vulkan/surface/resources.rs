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
use parking_lot::Mutex;
use vulkano::buffer::{Buffer, BufferCreateFlags, BufferCreateInfo, BufferUsage, Subbuffer};
use vulkano::command_buffer::PrimaryAutoCommandBuffer;
use vulkano::descriptor_set::allocator::StandardDescriptorSetAllocator;
use vulkano::descriptor_set::layout::DescriptorSetLayout;
use vulkano::descriptor_set::{DescriptorSet, WriteDescriptorSet};
use vulkano::image::{
    ImageAccess,
    view::{ImageView, ImageViewAbstract},
};
use vulkano::memory::allocator::AllocationCreateInfo;
use vulkano::sampler::Sampler;
use vulkano::sync::{fence::Fence, semaphore::Semaphore};

use std::fmt::Debug;
use std::sync::Arc;

use crate::renderer::error::RendererError;
use crate::renderer::vulkan::pipeline_manager::pipeline_manager::{
    DESCRIPTOR_SET_INDEX_RENDERER_UNIFORM, DESCRIPTOR_SET_INDEX_RENDERER_WINDOW_IMAGE,
    DESCRIPTOR_SET_INDEX_RENDERER_WINDOW_IMAGE_SAMPLER,
};
use crate::renderer::vulkan::renderer::HostRenderer;
use crate::renderer::vulkan::surface::backing_store::DelegateRendererBackingStore;
use crate::renderer::vulkan::toplevel_context::DelegateRendererToplevelContext;
use crate::renderer::vulkan::updatable_buffer::RendererUpdatableBuffer;

use super::super::pipeline_manager::instance::RendererVkInstance;
use super::super::pipeline_manager::uniform::RendererVkUniform;

pub struct HostRendererSurfaceResources {
    pub(in crate::renderer) vk_descriptor: Arc<dyn DescriptorSet>,
    pub(in crate::renderer) vk_instance_buffer: Subbuffer<RendererVkInstance>,
    pub(in crate::renderer) vk_uniform_buffer: Subbuffer<RendererVkUniform>,

    // Active resources currently bound in vk_descriptor
    pub(in crate::renderer) current_uniform_buffer: Mutex<Subbuffer<RendererVkUniform>>,
    pub(in crate::renderer) current_window_image: Mutex<Option<Arc<dyn ImageViewAbstract>>>,

    // Allocator references to recreate descriptor sets
    pub(in crate::renderer) descriptor_set_allocator: Arc<StandardDescriptorSetAllocator>,
    pub(in crate::renderer) main_descriptor_set_layout: Arc<DescriptorSetLayout>,
    pub(in crate::renderer) main_sampler: Arc<Sampler>,

    // A helper class for managing uniform/instance buffer updates
    // during the operation of the Wayland bridge
    pub(in crate::renderer) vk_instance_host_updatable: RendererUpdatableBuffer<RendererVkInstance>,
    pub(in crate::renderer) vk_uniform_host_updatable: RendererUpdatableBuffer<RendererVkUniform>,

    // A list of current in flight dependencies
    // This list is used to add dependencies for subsequent rendering commands.
    // Intended for both dmabuf imports and parameter buffer updates.

    // This list is cleared:
    // For a layer surface: When it is to be drawn on a toplevel
    // For a toplevel: When the final composition command buffer is generated
    // This list is populated as necessary for any operations that need to be
    // completed before correct composition can occur.
    pub(in crate::renderer) vk_current_dependencies:
        Vec<(Arc<Semaphore>, Arc<PrimaryAutoCommandBuffer>)>,

    // This list is used to hold a reference to inflight dependencies so they
    // are not dropped automatically.
    // This list is cleared when the composition fence is signaled
    // This list is populated when the final composition command buffer is generated
    // and before it is submitted to the GPU.
    pub(in crate::renderer) vk_inflight_dependencies:
        Vec<(Arc<Semaphore>, Arc<PrimaryAutoCommandBuffer>)>,

    // Last submitted buffer
    pub(in crate::renderer) vk_last_composite_buffer: Option<Arc<PrimaryAutoCommandBuffer>>,
    pub(in crate::renderer) vk_last_composite_fence: Option<Arc<Fence>>,
    pub(in crate::renderer) vk_last_composite_semaphore: Option<Arc<Semaphore>>,
}

impl Debug for HostRendererSurfaceResources {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // TODO: This should be implemented as some members of resources
        // cannot make use of the Debug macro
        Ok(())
    }
}

impl HostRendererSurfaceResources {
    pub fn descriptor_set(&self) -> Arc<dyn DescriptorSet> {
        self.vk_descriptor.clone()
    }

    pub fn instance_buffer(&self) -> Subbuffer<RendererVkInstance> {
        self.vk_instance_buffer.clone()
    }

    pub fn uniform_buffer(&self) -> Subbuffer<RendererVkUniform> {
        self.vk_uniform_buffer.clone()
    }

    pub fn update_instance(&mut self, instance_data: RendererVkInstance) {
        self.vk_instance_host_updatable.update(instance_data);
    }

    pub fn update_uniform(&mut self, uniform_data: RendererVkUniform) {
        self.vk_uniform_host_updatable.update(uniform_data);
    }

    pub fn get_instance(&mut self) -> (bool, RendererVkInstance) {
        self.vk_instance_host_updatable.get()
    }

    pub fn get_uniform(&mut self) -> (bool, RendererVkUniform) {
        self.vk_uniform_host_updatable.get()
    }

    fn update_descriptor_set(
        &mut self,
        image_update: Option<Arc<dyn ImageViewAbstract>>,
        uniform_update: Option<Subbuffer<RendererVkUniform>>,
    ) {
        let mut current_image = self.current_window_image.lock();
        let mut current_uniform = self.current_uniform_buffer.lock();

        if let Some(image) = image_update {
            *current_image = Some(image);
        }
        if let Some(uniform) = uniform_update {
            *current_uniform = uniform;
        }

        let mut writes = vec![
            WriteDescriptorSet::sampler(
                DESCRIPTOR_SET_INDEX_RENDERER_WINDOW_IMAGE_SAMPLER,
                self.main_sampler.clone(),
            ),
            WriteDescriptorSet::buffer(
                DESCRIPTOR_SET_INDEX_RENDERER_UNIFORM,
                current_uniform.clone(),
            ),
        ];

        if let Some(image) = &*current_image {
            writes.push(WriteDescriptorSet::image_view(
                DESCRIPTOR_SET_INDEX_RENDERER_WINDOW_IMAGE,
                image.clone(),
            ));
        }

        let new_set = vulkano::descriptor_set::PersistentDescriptorSet::new(
            &*self.descriptor_set_allocator,
            self.main_descriptor_set_layout.clone(),
            writes,
        )
        .expect("Failed to recreate descriptor set");

        self.vk_descriptor = new_set;
    }

    pub fn set_as_toplevel_surface(&mut self, toplevel_uniform: Subbuffer<RendererVkUniform>) {
        self.update_descriptor_set(None, Some(toplevel_uniform));
    }

    pub fn set_backing_store_image(&mut self, backing_store: &DelegateRendererBackingStore) {
        let image = backing_store.image().0.clone();
        let image_dyn: Arc<dyn ImageViewAbstract> = image;
        self.update_descriptor_set(Some(image_dyn), None);
    }

    pub fn add_dependency(
        &mut self,
        sem: Arc<Semaphore>,
        cmd_buffer: Arc<PrimaryAutoCommandBuffer>,
    ) {
        self.vk_current_dependencies.push((sem, cmd_buffer));
    }

    pub fn accumulate_toplevel_context(&mut self, other: &mut DelegateRendererToplevelContext) {
        // Should be empty
        assert!(self.vk_inflight_dependencies.is_empty());

        // Merge the dependencies
        self.vk_inflight_dependencies.append(&mut self.vk_current_dependencies);
        self.vk_inflight_dependencies.append(&mut other.vk_dependencies);

        // Transfer the generated buffers
        self.vk_last_composite_buffer = other.vk_toplevel_composite_buffer.clone();
        self.vk_last_composite_fence = other.vk_toplevel_composite_fence.clone();
        self.vk_last_composite_semaphore = other.vk_toplevel_composite_semaphore.clone();
    }

    pub fn on_completion_token(&mut self, token: u32) {
        self.vk_inflight_dependencies.clear();

        self.vk_last_composite_buffer = None;
        self.vk_last_composite_fence = None;
        self.vk_last_composite_semaphore = None;
    }

    // This particular function MUST be non destructive
    pub fn get_merged_dependency_list(
        &self,
        other: &mut DelegateRendererToplevelContext,
    ) -> Vec<(Arc<Semaphore>, Arc<PrimaryAutoCommandBuffer>)> {
        let mut merged = vec![];

        merged = self.vk_current_dependencies.clone();
        merged.extend(other.vk_dependencies.iter().cloned());

        merged
    }

    pub fn is_busy(&self) -> bool {
        self.vk_last_composite_fence.is_some()
    }
}

impl HostRenderer {
    pub fn new_surface_resources(&mut self) -> Result<HostRendererSurfaceResources, RendererError> {
        // Allocate a buffer for the instance and the uniform
        let instance_buffer_create_info = BufferCreateInfo {
            flags: BufferCreateFlags::empty(),
            usage: BufferUsage::VERTEX_BUFFER | BufferUsage::TRANSFER_DST,
            sharing: vulkano::sync::Sharing::Exclusive,
            ..Default::default()
        };
        let instance_allocation_info = AllocationCreateInfo { ..Default::default() };

        let instance_buffer = Buffer::new_sized::<RendererVkInstance>(
            &*self.vk_allocator,
            instance_buffer_create_info,
            instance_allocation_info,
        )
        .map_err(|err| RendererError::VulkanValidationError(err.to_string()))?;

        let uniform_buffer_create_info = BufferCreateInfo {
            flags: BufferCreateFlags::empty(),
            usage: BufferUsage::UNIFORM_BUFFER | BufferUsage::TRANSFER_DST,
            sharing: vulkano::sync::Sharing::Exclusive,
            ..Default::default()
        };

        let uniform_allocation_info = AllocationCreateInfo { ..Default::default() };

        let uniform_buffer = Buffer::new_sized::<RendererVkUniform>(
            &*self.vk_allocator,
            uniform_buffer_create_info,
            uniform_allocation_info,
        )
        .map_err(|err| RendererError::VulkanValidationError(err.to_string()))?;

        let descriptor_set =
            self.pipeline_manager.create_descriptor_set(None, Some(uniform_buffer.clone()))?;

        Ok(HostRendererSurfaceResources {
            vk_descriptor: descriptor_set,
            vk_instance_buffer: instance_buffer,
            vk_uniform_buffer: uniform_buffer.clone(),
            current_uniform_buffer: Mutex::new(uniform_buffer),
            current_window_image: Mutex::new(None),
            descriptor_set_allocator: self.pipeline_manager.descriptor_set_allocator.clone(),
            main_descriptor_set_layout: self.pipeline_manager.main_descriptor_set_layout.clone(),
            main_sampler: self.pipeline_manager.main_sampler.clone(),
            vk_current_dependencies: vec![],
            vk_inflight_dependencies: vec![],
            vk_last_composite_buffer: None,
            vk_last_composite_fence: None,
            vk_last_composite_semaphore: None,
            vk_instance_host_updatable: RendererUpdatableBuffer::new(RendererVkInstance::default()),
            vk_uniform_host_updatable: RendererUpdatableBuffer::new(RendererVkUniform::default()),
        })
    }
}
