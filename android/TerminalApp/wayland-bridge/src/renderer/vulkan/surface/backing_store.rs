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
use smithay::reexports::wayland_server::protocol::wl_shm::Format;
use vulkano::device::{Device, physical::PhysicalDevice};
use vulkano::image::{
    Image, ImageCreateFlags, ImageCreateInfo, ImageLayout, ImageUsage,
    view::{ImageView, ImageViewCreateInfo},
};
use vulkano::memory::allocator::{
    AllocationCreateInfo, FreeListAllocator, GenericMemoryAllocator, MemoryTypeFilter,
};

use crate::renderer::error::RendererError;

use super::super::renderer::HostRenderer;

use std::fmt::Debug;
use std::sync::Arc;

#[derive(Debug)]
pub struct DelegateRendererBackingStore {
    vk_physical_device: Arc<PhysicalDevice>,
    vk_logical_device: Arc<Device>,
    vk_allocator: Arc<GenericMemoryAllocator<FreeListAllocator>>,
    image_size: [i32; 2],
    image: Arc<Image>,
    image_view: Arc<ImageView>,
    format: Format,
}

impl DelegateRendererBackingStore {
    pub fn new(
        device: Arc<PhysicalDevice>,
        logical_device: Arc<Device>,
        allocator: Arc<GenericMemoryAllocator<FreeListAllocator>>,
        width: i32,
        height: i32,
        fmt: Format,
    ) -> Result<Self, RendererError> {
        // For software/SHM buffers we simply use the SAMPLED usage
        // For the others, we will need more flags (at the least TRANSFER_DST)
        let image_create = ImageCreateInfo {
            extent: [width.try_into().unwrap(), height.try_into().unwrap(), 1],
            tiling: vulkano::image::ImageTiling::Linear,
            usage: ImageUsage::SAMPLED,
            flags: ImageCreateFlags::empty(),
            format: HostRenderer::vk_format_for_shm(fmt),
            ..Default::default()
        };

        let image_allocation_info = AllocationCreateInfo {
            memory_type_filter: MemoryTypeFilter::HOST_SEQUENTIAL_WRITE,
            ..Default::default()
        };

        let image = Image::new(allocator.clone(), image_create, image_allocation_info)?;
        let view_create_info = ImageViewCreateInfo::from_image(image.as_ref());

        let image_view = ImageView::new(image.clone(), view_create_info)?;

        Ok(Self {
            vk_physical_device: device.clone(),
            vk_logical_device: logical_device.clone(),
            vk_allocator: allocator.clone(),
            image_size: [width, height],
            image: image.clone(),
            image_view: image_view,
            format: fmt,
        })
    }

    pub fn image(&self) -> (Arc<ImageView>, Arc<Image>) {
        (self.image_view.clone(), self.image.clone())
    }

    pub fn has_alpha(&self) -> bool {
        // The SHM/DmaBuf format should be used for this as
        // there are no (explicit) XRGB formats within Vulkan
        self.format == Format::Argb8888
    }

    pub fn resize(&mut self, width: i32, height: i32) -> Result<(), RendererError> {
        let image_create = ImageCreateInfo {
            extent: [width.try_into().unwrap(), height.try_into().unwrap(), 1],
            tiling: vulkano::image::ImageTiling::Linear,
            usage: ImageUsage::SAMPLED,
            flags: ImageCreateFlags::empty(),
            format: HostRenderer::vk_format_for_shm(self.format),
            initial_layout: ImageLayout::Undefined,
            ..Default::default()
        };

        let image_allocation_info = AllocationCreateInfo {
            memory_type_filter: MemoryTypeFilter::HOST_SEQUENTIAL_WRITE,
            ..Default::default()
        };

        let image = Image::new(self.vk_allocator.clone(), image_create, image_allocation_info)?;
        let view_create_info = ImageViewCreateInfo::from_image(image.as_ref());
        let image_view = ImageView::new(image.clone(), view_create_info)?;

        // It is presumed that the memory for this image is freed once it is overwritten
        self.image = image;
        self.image_view = image_view;
        self.image_size = [width, height];

        Ok(())
    }
}
