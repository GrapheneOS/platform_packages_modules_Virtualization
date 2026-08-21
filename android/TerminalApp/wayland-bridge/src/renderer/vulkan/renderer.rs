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
use vulkano::VulkanLibrary;
use vulkano::buffer::{Buffer, BufferCreateFlags, BufferCreateInfo, BufferUsage, Subbuffer};
use vulkano::command_buffer::allocator::{
    StandardCommandBufferAllocator, StandardCommandBufferAllocatorCreateInfo,
};
use vulkano::command_buffer::{AutoCommandBufferBuilder, SubmitInfo};
use vulkano::descriptor_set::allocator::StandardDescriptorSetAllocator;
use vulkano::device::{
    Device, DeviceCreateInfo, DeviceExtensions, Features, Queue, QueueCreateFlags, QueueCreateInfo,
    QueueFlags, physical::PhysicalDevice, physical::PhysicalDeviceType,
};
use vulkano::instance::{Instance, InstanceCreateInfo, InstanceExtensions};
use vulkano::memory::allocator::{
    AllocationCreateInfo, MemoryAllocatePreference, MemoryUsage, StandardMemoryAllocator,
};

use smithay::reexports::wayland_server::protocol::wl_shm::Format;

use super::pipeline_manager::HostRendererPipelineManager;
use super::render_vertex::{RendererVertex, UNIT_SQUARE_BUFFER};

use super::super::error::RendererError;

#[derive(Debug)]
pub struct HostRenderer {
    _vk_library: Arc<VulkanLibrary>,
    _vk_instance: Arc<Instance>,
    _vk_physical_device: Arc<PhysicalDevice>,
    pub(super) vk_logical_device: Arc<Device>,
    vk_queue_family: u32,
    pub(super) vk_allocator: Arc<StandardMemoryAllocator>,
    pub(super) vk_cmd_buffer_allocator: Arc<StandardCommandBufferAllocator>,
    _vk_descriptor_set_allocator: Arc<StandardDescriptorSetAllocator>,
    pub(super) pipeline_manager: HostRendererPipelineManager,
    pub(super) vb_unit_square: Subbuffer<[RendererVertex]>,
    pub(super) vb_unit_square_as_bytes: Subbuffer<[u8]>,
    pub(super) vk_queue: Arc<Queue>,
}

impl HostRenderer {
    pub fn new() -> Result<HostRenderer, RendererError> {
        let library = VulkanLibrary::new()?;

        // Add the surface extensions we need for render output
        let mut instance_extensions = InstanceExtensions::empty();
        instance_extensions.khr_surface = true;
        instance_extensions.khr_android_surface = true;

        let validation_supported = library.layer_properties().is_ok_and(|mut properties| {
            properties
                .find(|layer_properties| layer_properties.name() == "VK_LAYER_KHRONOS_validation")
                .is_some()
        });

        let mut instance_create_info = InstanceCreateInfo {
            enabled_extensions: instance_extensions,
            enabled_layers: vec![],
            ..Default::default()
        };

        if validation_supported {
            instance_create_info.enabled_layers.push("VK_LAYER_KHRONOS_validation".to_string());
        }

        let instance = Instance::new(library.clone(), instance_create_info)
            .map_err(|err| RendererError::Initialization(err.to_string()))?;

        // We will choose an available GPU or virtual/CPU device
        let physical_devices = instance.enumerate_physical_devices()?;

        let capable_devices: Vec<_> = physical_devices
            .filter(|phys| {
                let dev_type = phys.properties().device_type;
                dev_type == PhysicalDeviceType::DiscreteGpu
                    || dev_type == PhysicalDeviceType::IntegratedGpu
                    || dev_type == PhysicalDeviceType::VirtualGpu
                    || dev_type == PhysicalDeviceType::Cpu
                    || dev_type == PhysicalDeviceType::Other
            })
            .collect();

        if capable_devices.is_empty() {
            return Err(RendererError::Initialization(
                "Could not locate a suitable Vulkan device.".to_string(),
            ));
        }

        // Select the very first device in the array
        let selected_device = capable_devices[0].clone();

        let queue_families = selected_device.queue_family_properties();
        log::info!("Selected Vulkan device: {}", selected_device.properties().device_name);

        // We are looking for a queue family which supports graphics operations
        // on this device.
        let found_queue_family = queue_families
            .iter()
            .position(|properties| properties.queue_flags.contains(QueueFlags::GRAPHICS));

        if found_queue_family.is_none() {
            return Err(RendererError::Initialization(
                "Failed to locate suitable graphics queue family".to_string(),
            ));
        }

        // Option is guaranteed to be available here otherwise, the
        // function will return an error
        let graphics_queue_family = found_queue_family.unwrap();

        let queue_create_info = QueueCreateInfo {
            flags: QueueCreateFlags::empty(),
            queue_family_index: graphics_queue_family.try_into()?,
            queues: [0.5].to_vec(),
            ..Default::default()
        };

        let enabled_device_extensions =
            DeviceExtensions { khr_swapchain: true, ..Default::default() };

        let enabled_device_features = Features { ..Default::default() };

        let vk_device_create_info = DeviceCreateInfo {
            queue_create_infos: [queue_create_info].to_vec(),
            enabled_extensions: enabled_device_extensions,
            enabled_features: enabled_device_features,
            ..Default::default()
        };

        // Create the Vulkan Device
        let (vk_device, vk_queues) = Device::new(selected_device.clone(), vk_device_create_info)
            .map_err(|err| RendererError::Initialization(err.to_string()))?;

        let generic_allocator: Arc<StandardMemoryAllocator> =
            StandardMemoryAllocator::new_default(vk_device.clone()).into();
        let generic_descriptor_allocator: Arc<StandardDescriptorSetAllocator> =
            StandardDescriptorSetAllocator::new(vk_device.clone()).into();

        let vertex_buffer_create_info = BufferCreateInfo {
            flags: BufferCreateFlags::empty(),
            usage: BufferUsage::VERTEX_BUFFER | BufferUsage::TRANSFER_DST,
            sharing: vulkano::sync::Sharing::Exclusive,
            ..Default::default()
        };

        // The unit square vertex buffer is placed in device memory
        let vertex_buffer = Buffer::new_slice::<RendererVertex>(
            &*generic_allocator,
            vertex_buffer_create_info,
            AllocationCreateInfo {
                usage: MemoryUsage::DeviceOnly,
                allocate_preference: MemoryAllocatePreference::AlwaysAllocate,
                ..Default::default()
            },
            UNIT_SQUARE_BUFFER.len().try_into()?,
        )
        .map_err(|err| RendererError::VulkanValidationError(err.to_string()))?;

        // Use this to allocate command buffers for submission to GPU
        let cmd_buffer_allocator: Arc<StandardCommandBufferAllocator> =
            StandardCommandBufferAllocator::new(
                vk_device.clone(),
                StandardCommandBufferAllocatorCreateInfo::default(),
            )
            .into();

        let mut upload_cmd_builder = AutoCommandBufferBuilder::primary(
            &*cmd_buffer_allocator,
            graphics_queue_family.try_into()?,
            vulkano::command_buffer::CommandBufferUsage::OneTimeSubmit,
        )?;

        // We're using an inline write as it is easier than maintaining a staging buffer
        // and the data we are uploading is pretty small
        upload_cmd_builder.update_buffer(vertex_buffer.clone(), UNIT_SQUARE_BUFFER)?;
        let update_cmd_buffer = upload_cmd_builder
            .build()
            .map_err(|err| RendererError::VulkanValidationError(err.to_string()))?;

        let queue = vk_queues.collect::<Vec<_>>()[0].clone();

        // Submit the command buffer to upload global vertex buffer
        queue.with(|mut guard| -> Result<(), RendererError> {
            let submit_info = [SubmitInfo {
                wait_semaphores: vec![],
                command_buffers: vec![Arc::new(update_cmd_buffer)],
                signal_semaphores: vec![],
                ..Default::default()
            }];

            // SAFETY:
            // - The `submit_info` contains a valid command buffer to update a static vertex buffer.
            // - We call `guard.wait_idle()` immediately after submission, ensuring the GPU
            //   completes the copy before we proceed, which avoids any resource race conditions.
            unsafe {
                guard.submit_unchecked(submit_info, None)?;
            }

            // Wait for the device to finish the copy
            guard.wait_idle().map_err(|err| RendererError::VulkanValidationError(err.to_string()))
        })?;

        // Create our pipeline manager
        let pipeline_manager = HostRendererPipelineManager::new(vk_device.clone())?;

        Ok(HostRenderer {
            _vk_library: library.clone(),
            _vk_instance: instance.clone(),
            _vk_physical_device: selected_device.clone(),
            vk_queue_family: graphics_queue_family.try_into()?,
            vk_logical_device: vk_device.clone(),
            vk_queue: queue.clone(),
            vk_allocator: generic_allocator.into(),
            vk_cmd_buffer_allocator: cmd_buffer_allocator.clone(),
            _vk_descriptor_set_allocator: generic_descriptor_allocator.clone(),
            pipeline_manager,
            vb_unit_square: vertex_buffer.clone().into(),
            vb_unit_square_as_bytes: vertex_buffer.clone().into_bytes(),
        })
    }

    pub fn logical_device(&self) -> Arc<Device> {
        self.vk_logical_device.clone()
    }

    pub fn present_queue_family(&self) -> u32 {
        self.vk_queue_family
    }

    pub fn allocator(&self) -> Arc<StandardMemoryAllocator> {
        self.vk_allocator.clone()
    }

    pub fn vk_format_for_shm(shm_format: Format) -> vulkano::format::Format {
        match shm_format {
            Format::Argb8888 | Format::Xrgb8888 => {
                // We can simply ignore the alpha component for the xrgb portion
                vulkano::format::Format::B8G8R8A8_SRGB
            }
            _ => vulkano::format::Format::B8G8R8A8_SRGB,
        }
    }
}
