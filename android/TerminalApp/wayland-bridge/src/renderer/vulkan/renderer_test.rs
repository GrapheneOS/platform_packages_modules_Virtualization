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
impl DelegateRenderer {
    // Some dummy code that is used to ensure we can see the solid color output on
    // a window (for a single commit)
    pub fn test_blit_image(
        &mut self,
        swapchain: &mut DelegateRendererSwapchain,
        backing: &DelegateRendererBackingStore,
        surface_width: u32,
        surface_height: u32,
    ) -> bool {
        let mut cmd_builder = AutoCommandBufferBuilder::primary(
            self.vk_cmd_buffer_allocator.clone(),
            self.present_queue_family(),
            vulkano::command_buffer::CommandBufferUsage::OneTimeSubmit,
        )
        .unwrap();

        let pipeline_mgr = &mut self.pipeline_manager;
        let descriptor_set = pipeline_mgr.create_descriptor_set_for_surface().unwrap();

        let image_format = swapchain.get_color_format();
        let render_pass_for_format = pipeline_mgr.render_pass_for_format(image_format).unwrap();

        swapchain.create_frame_buffers_for_renderpass(render_pass_for_format.render_pass.clone());

        //let next_image = swapchain.get_next_image();
        let next_image = swapchain.get_next_image_paced();

        if next_image == None {
            return false;
        }

        let present_image = next_image.unwrap();
        let swapchain_image = swapchain.get_swapchain_image_at_index(present_image);
        let image = swapchain_image.0;
        let framebuffer = swapchain_image.1;
        let fence = swapchain_image.2;

        let backing_image_view = backing.image_view.clone();
        println!("image handle: {:?}", image.handle());

        // Allocate a buffer for the instance and the uniform
        let instance_buffer_create_info = BufferCreateInfo {
            flags: BufferCreateFlags::empty(),
            usage: BufferUsage::VERTEX_BUFFER | BufferUsage::TRANSFER_DST,
            sharing: vulkano::sync::Sharing::Exclusive,
            ..Default::default()
        };
        let instance_allocation_info = AllocationCreateInfo { ..Default::default() };

        let instance_buffer = Buffer::new_sized::<DelegateRendererVkInstance>(
            self.vk_allocator.clone(),
            instance_buffer_create_info,
            instance_allocation_info,
        )
        .unwrap();

        let uniform_buffer_create_info = BufferCreateInfo {
            flags: BufferCreateFlags::empty(),
            usage: BufferUsage::UNIFORM_BUFFER | BufferUsage::TRANSFER_DST,
            sharing: vulkano::sync::Sharing::Exclusive,
            ..Default::default()
        };

        let uniform_allocation_info = AllocationCreateInfo { ..Default::default() };

        let uniform_buffer = Buffer::new_sized::<DelegateRendererVkUniform>(
            self.vk_allocator.clone(),
            uniform_buffer_create_info,
            uniform_allocation_info,
        )
        .unwrap();

        let vk_uniform: Arc<DelegateRendererVkUniform> = DelegateRendererVkUniform {
            one_over_viewport_x: 1.0 / surface_width as f32,
            one_over_viewport_y: 1.0 / surface_height as f32,
            two_over_viewport_x: 2.0 / surface_width as f32,
            two_over_viewport_y: 2.0 / surface_height as f32,
            viewport_x: surface_width as f32,
            viewport_y: surface_height as f32,
            pad_0: 0.0,
            pad_1: 0.0,
        }
        .into();

        let vk_instance: Arc<DelegateRendererVkInstance> = DelegateRendererVkInstance {
            position_x: 0,
            position_y: 0,
            width: surface_width.try_into().unwrap(),
            height: surface_height.try_into().unwrap(),
            u0: 0.0,
            v0: 0.0,
            v1: 1.0,
            u1: 1.0,
        }
        .into();

        // Upload the data
        cmd_builder.update_buffer(uniform_buffer.clone(), vk_uniform).unwrap();
        cmd_builder.update_buffer(instance_buffer.clone(), vk_instance).unwrap();

        // Begin the render pass
        let mut render_pass_begin_info = RenderPassBeginInfo::framebuffer(framebuffer);

        render_pass_begin_info.clear_values = vec![None];
        let subpass_begin_info = SubpassBeginInfo::default();

        cmd_builder.begin_render_pass(render_pass_begin_info, subpass_begin_info).unwrap();
        let viewport = Viewport {
            offset: [0.0, 0.0],
            extent: [surface_width as f32, surface_height as f32],
            ..Default::default()
        };
        cmd_builder.set_viewport(0, smallvec![viewport]).unwrap();

        let instance_bytes = instance_buffer.clone().into_bytes();

        cmd_builder
            .bind_vertex_buffers(0, vec![self.vb_unit_square_as_bytes.clone(), instance_bytes])
            .unwrap();

        DelegateRendererPipelineManager::update_descriptor_set(
            descriptor_set.clone(),
            DelegateDescriptorUpdate {
                window_image: Some(backing_image_view),
                uniform: Some(uniform_buffer),
                sampler: None,
            },
        );

        cmd_builder.bind_pipeline_graphics(render_pass_for_format.gfx_pipeline.clone()).unwrap();
        cmd_builder
            .bind_descriptor_sets(
                vulkano::pipeline::PipelineBindPoint::Graphics,
                render_pass_for_format.gfx_pipeline_layout.clone(),
                0,
                vec![descriptor_set.clone()],
            )
            .unwrap();

        unsafe {
            cmd_builder.draw(4, 1, 0, 0).unwrap();
        }

        cmd_builder.end_render_pass(SubpassEndInfo { ..Default::default() }).unwrap();

        let cmd_buffer = cmd_builder.build().unwrap();

        //let wait_semaphore = SemaphoreSubmitInfo::new(semaphore);
        let signal_semaphore: Arc<Semaphore> =
            Semaphore::from_pool(self.vk_logical_device.clone()).unwrap().into();

        let cmd_buffer_submit_info = CommandBufferSubmitInfo::new(cmd_buffer.clone());
        let cmd_buffer_signal_info = SemaphoreSubmitInfo::new(signal_semaphore.clone());

        let mut sem_waits: Vec<SemaphoreSubmitInfo> = Vec::new();

        let semaphore_present_info = SemaphorePresentInfo::new(signal_semaphore.clone());
        let swapchain_present_info =
            SwapchainPresentInfo::swapchain_image_index(swapchain.swapchain(), present_image);
        //let completion_fence: Arc<Fence> =
        // Fence::from_pool(self.vk_logical_device.clone()).unwrap().into();

        self.vk_queue.with(|mut guard| {
            let cmd_submit_info = SubmitInfo {
                wait_semaphores: sem_waits,
                command_buffers: vec![cmd_buffer_submit_info],
                signal_semaphores: vec![cmd_buffer_signal_info],
                //signal_semaphores: vec![],
                ..Default::default()
            };

            let submit_infos = [cmd_submit_info];

            unsafe {
                let submit_return = guard.submit(&submit_infos, None);

                // Submit the present
                let present_info = PresentInfo {
                    swapchain_infos: vec![swapchain_present_info],
                    wait_semaphores: vec![semaphore_present_info],
                    ..Default::default()
                };

                let present_return = guard.present(&present_info).unwrap();
                let present_return_collection = present_return.collect::<Vec<_>>();
                for data in present_return_collection {
                    match data {
                        Ok(data) => {
                            println!("Present: {}", data);
                        }
                        Err(error) => {
                            println!("Error: {}", error);
                        }
                    }
                }
                println!("presented submit: {:?} index: {}", submit_return, present_image);
                guard.wait_idle().unwrap();
            }
        });

        true
        // WlDelegateGpuSubmissionResult::SurfaceRender(true, Some(cmd_buffer.clone()), None,
        // Some(fence.clone()))
    }

    pub fn test_clear_image(&mut self, swapchain: &mut DelegateRendererSwapchain) {
        let mut cmd_builder = AutoCommandBufferBuilder::primary(
            self.vk_cmd_buffer_allocator.clone(),
            self.present_queue_family(),
            vulkano::command_buffer::CommandBufferUsage::OneTimeSubmit,
        )
        .unwrap();

        let image_format = swapchain.get_color_format();
        let render_pass_for_format =
            self.pipeline_manager.render_pass_for_format(image_format).unwrap();

        swapchain.create_frame_buffers_for_renderpass(render_pass_for_format.render_pass.clone());

        let present_image = swapchain.get_next_image().unwrap();
        let image = present_image.0;
        let framebuffer = present_image.1;
        let semaphore = present_image.2;
        let index = present_image.3;
        let mut clear_info = ClearColorImageInfo::image(image);

        // Chose R+G (yellow?) for output color.
        clear_info.clear_value = ClearColorValue::Float([1.0, 1.0, 0.0, 1.0]);

        cmd_builder.clear_color_image(clear_info);

        let cmd_buffer = cmd_builder.build().unwrap();

        // Signal when the clear color image is complete. This will also be used to gate the
        // present.
        let signal_semaphore: Arc<Semaphore> =
            Semaphore::from_pool(self.vk_logical_device.clone()).unwrap().into();

        // Wait for the image to be ready
        let wait_semaphore = SemaphoreSubmitInfo::new(semaphore);
        let cmd_buffer_submit_info = CommandBufferSubmitInfo::new(cmd_buffer);
        let cmd_buffer_signal_info = SemaphoreSubmitInfo::new(signal_semaphore.clone());
        let semaphore_present_info = SemaphorePresentInfo::new(signal_semaphore.clone());
        let swapchain_present_info =
            SwapchainPresentInfo::swapchain_image_index(swapchain.swapchain(), index);

        self.vk_queue.with(|mut queue_guard| {
            let cmd_submit_info = SubmitInfo {
                wait_semaphores: vec![wait_semaphore],
                command_buffers: vec![cmd_buffer_submit_info],
                signal_semaphores: vec![cmd_buffer_signal_info],
                ..Default::default()
            };

            let submit_infos = [cmd_submit_info];
            // Submit the command buffer
            unsafe {
                let submit_return = queue_guard.submit(&submit_infos, None);

                // Submit the present
                let present_info = PresentInfo {
                    swapchain_infos: vec![swapchain_present_info],
                    wait_semaphores: vec![semaphore_present_info],
                    ..Default::default()
                };

                let present_return = queue_guard.present(&present_info).unwrap();
                println!("presented submit: {:?}", submit_return);
                queue_guard.wait_idle();
            }
        });

        unsafe {
            self.vk_logical_device.wait_idle();
        }
    }
}
