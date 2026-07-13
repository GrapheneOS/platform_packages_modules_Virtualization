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
use super::renderer::HostRenderer;
use crate::renderer::error::RendererError;
use crate::renderer::vulkan::pipeline_manager::instance::RendererVkInstance;
use crate::renderer::vulkan::pipeline_manager::uniform::RendererVkUniform;
use crate::renderer::vulkan::surface::resources::HostRendererSurfaceResources;
// use smithay::backend::renderer::;
use vulkano::buffer::Subbuffer;
use vulkano::command_buffer::{
    AutoCommandBufferBuilder, PrimaryAutoCommandBuffer, SemaphoreSubmitInfo, SubmitInfo,
};
use vulkano::swapchain::{PresentInfo, Swapchain, SwapchainPresentInfo};
use vulkano::sync::{fence::Fence, semaphore::Semaphore};

use std::sync::Arc;

impl HostRenderer {
    pub fn cmd_submit_instance_uniforms_updates(
        &mut self,
        toplevel_resources: &mut HostRendererSurfaceResources,
        uniform_updates: Vec<Option<RendererVkUniform>>,
        uniform_buffers: Vec<Subbuffer<RendererVkUniform>>,
        instance_updates: Vec<Option<RendererVkInstance>>,
        instance_buffers: Vec<Subbuffer<RendererVkInstance>>,
    ) -> Result<(), RendererError> {
        let updates_needed = self.are_instance_uniform_updates_needed(
            &uniform_updates,
            &uniform_buffers,
            &instance_updates,
            &instance_buffers,
        );

        if updates_needed {
            let cmd_buffer = self.update_instance_uniform_buffers(
                uniform_updates,
                uniform_buffers,
                instance_updates,
                instance_buffers,
            )?;

            // We only want a semaphore to "gate" subsequent work on this
            let completion = self.cmd_submit(cmd_buffer.clone(), false, true)?;

            // Add the dependency to our toplevel
            toplevel_resources.add_dependency(completion.0.unwrap(), cmd_buffer);
            Ok(())
        } else {
            // No updates needed
            Ok(())
        }
    }

    pub(super) fn cmd_submit_with_sem_waits(
        &self,
        cmd_buffer: Arc<PrimaryAutoCommandBuffer>,
        sem_waits: Vec<Arc<Semaphore>>,
        completion_fence: bool,
        completion_sem: bool,
    ) -> Result<(Option<Arc<Semaphore>>, Option<Arc<Fence>>), RendererError> {
        let mut fence: Option<Arc<Fence>> = None;
        let mut sem: Option<Arc<Semaphore>> = None;

        if completion_fence {
            let created = Fence::from_pool(self.vk_logical_device.clone())?;
            fence = Some(created.into());
        }

        if completion_sem {
            let created = Semaphore::from_pool(self.vk_logical_device.clone())?;
            sem = Some(created.into());
        }

        let submit_info = SubmitInfo {
            wait_semaphores: sem_waits
                .iter()
                .map(|current_sem| SemaphoreSubmitInfo::semaphore(current_sem.clone()))
                .collect(),
            command_buffers: vec![cmd_buffer.clone()],
            signal_semaphores: match completion_sem {
                true => {
                    vec![SemaphoreSubmitInfo::semaphore(sem.clone().unwrap())]
                }
                false => {
                    vec![]
                }
            },
            ..Default::default()
        };

        let submits = [submit_info];

        // Submit the command buffer
        let submission_result = self.vk_queue.with(|mut guard| {
            // SAFETY:
            // - The submits and fence arguments are valid.
            // - Resource synchronization is managed by the caller/renderer.
            unsafe {
                guard.submit_unchecked(
                    submits,
                    match completion_fence {
                        true => fence.clone(),
                        false => None,
                    },
                )
            }
        });

        match submission_result {
            Ok(()) => Ok((sem.clone(), fence.clone())),
            Err(err) => Err(RendererError::VulkanError(err)),
        }
    }

    pub(super) fn cmd_submit(
        &self,
        cmd_buffer: Arc<PrimaryAutoCommandBuffer>,
        completion_fence: bool,
        completion_sem: bool,
    ) -> Result<(Option<Arc<Semaphore>>, Option<Arc<Fence>>), RendererError> {
        // Simply continue with an empty wait semaphore list
        self.cmd_submit_with_sem_waits(cmd_buffer, vec![], completion_fence, completion_sem)
    }

    pub(super) fn cmd_submit_present(
        &self,
        swapchain: Arc<Swapchain>,
        wait_semaphore: Arc<Semaphore>,
        image_index: u32,
    ) -> Result<(), RendererError> {
        self.vk_queue.with(|mut guard| {
            let swapchain_present =
                SwapchainPresentInfo::swapchain_image_index(swapchain.clone(), image_index);

            let present_info = PresentInfo {
                wait_semaphores: vec![wait_semaphore.clone()],
                swapchain_infos: vec![swapchain_present],
                ..Default::default()
            };

            // SAFETY:
            // - The `present_info` specifies a valid swapchain, image index, and wait semaphore.
            // - The swapchain image is in the correct layout for presentation.
            let present_result = unsafe { guard.present_unchecked(present_info) }?;

            let first = present_result.last();
            if let Some(actual_present_result) = first {
                match actual_present_result {
                    Ok(_present_flag) => {
                        // assert!(present_flag);
                        log::trace!("Presented image {} to {:?}", image_index, swapchain);
                        Ok(())
                    }
                    Err(error) => {
                        log::error!("Present error: {}", error);
                        Err(RendererError::VulkanError(error))
                    }
                }
            } else {
                // The present call really messed up here ...
                Err(RendererError::GenericFailure("Present call failed".into()))
            }
        })
    }

    fn are_instance_uniform_updates_needed(
        &mut self,
        uniform_updates: &[Option<RendererVkUniform>],
        _uniform_buffers: &[Subbuffer<RendererVkUniform>],
        instance_updates: &[Option<RendererVkInstance>],
        _instance_buffers: &[Subbuffer<RendererVkInstance>],
    ) -> bool {
        let instance_dirty_updates = instance_updates.iter().any(|x| x.is_some());
        let uniform_dirty_updates = uniform_updates.iter().any(|x| x.is_some());

        instance_dirty_updates || uniform_dirty_updates
    }

    // Generate updates for the instance/uniform buffers
    // necessary for an upcoming rendering path
    fn update_instance_uniform_buffers(
        &mut self,
        uniform_updates: Vec<Option<RendererVkUniform>>,
        uniform_buffers: Vec<Subbuffer<RendererVkUniform>>,
        instance_updates: Vec<Option<RendererVkInstance>>,
        instance_buffers: Vec<Subbuffer<RendererVkInstance>>,
    ) -> Result<Arc<PrimaryAutoCommandBuffer>, RendererError> {
        // We have some updates to issue, use this command buffer to do so
        let mut cmd_builder = AutoCommandBufferBuilder::primary(
            &*self.vk_cmd_buffer_allocator,
            self.present_queue_family(),
            vulkano::command_buffer::CommandBufferUsage::OneTimeSubmit,
        )?;

        let mut uniform_index: usize = 0;
        for uniform in uniform_updates {
            if let Some(uniform_update) = uniform {
                let buffer = uniform_buffers.get(uniform_index).unwrap();
                let uniform_data: Arc<RendererVkUniform> = uniform_update.into();

                cmd_builder.update_buffer(buffer.clone(), uniform_data)?;
            }

            uniform_index += 1;
        }

        let mut instance_index: usize = 0;
        for instance in instance_updates {
            if let Some(instance_update) = instance {
                let buffer = instance_buffers.get(instance_index).unwrap();
                let instance_data: Arc<RendererVkInstance> = instance_update.into();

                cmd_builder.update_buffer(buffer.clone(), instance_data)?;
            }

            instance_index += 1;
        }

        // Build the command buffer for updates and submit
        match cmd_builder.build() {
            Ok(cmd_buffer) => Ok(Arc::new(cmd_buffer)),
            Err(err) => Err(RendererError::VulkanValidationError(err.to_string())),
        }
    }
}
