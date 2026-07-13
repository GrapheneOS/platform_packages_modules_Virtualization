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
use vulkano::device::{Device, DeviceOwned, physical::PhysicalDevice};
use vulkano::image::{
    ImageAccess, ImageCreateFlags, ImageDescriptorLayouts, ImageDimensions, ImageInner,
    ImageLayout, ImageUsage,
    sys::{Image, ImageCreateInfo, RawImage},
    view::{ImageView, ImageViewCreateInfo},
};
use vulkano::memory::allocator::{
    AllocationCreateInfo, MemoryAllocator, MemoryUsage, StandardMemoryAllocator,
};

use crate::renderer::error::RendererError;

use super::super::renderer::HostRenderer;

use std::fmt::Debug;
use std::sync::Arc;

#[derive(Debug)]
pub struct DelegateRendererImage {
    pub inner: Arc<Image>,
    pub layout_initialized: std::sync::atomic::AtomicBool,
}

// SAFETY:
// - `inner` is an `Arc<Image>` which implements `DeviceOwned` correctly.
// - We delegate the `device()` method directly to the `inner` image, ensuring the returned device
//   reference is valid and matches the one associated with the image.
unsafe impl DeviceOwned for DelegateRendererImage {
    fn device(&self) -> &Arc<Device> {
        self.inner.device()
    }
}

// SAFETY:
// - `inner` is a valid Vulkan `Image` object.
// - The returned `ImageInner` correctly references `self.inner` and spans all of its layers and
//   mipmap levels, satisfying the safety contract of `ImageAccess::inner`.
unsafe impl ImageAccess for DelegateRendererImage {
    fn inner(&self) -> ImageInner<'_> {
        ImageInner {
            image: &self.inner,
            first_layer: 0,
            num_layers: self.inner.dimensions().array_layers(),
            first_mipmap_level: 0,
            num_mipmap_levels: self.inner.mip_levels(),
        }
    }

    fn initial_layout_requirement(&self) -> ImageLayout {
        ImageLayout::General
    }

    fn final_layout_requirement(&self) -> ImageLayout {
        ImageLayout::General
    }

    fn descriptor_layouts(&self) -> Option<ImageDescriptorLayouts> {
        Some(ImageDescriptorLayouts {
            storage_image: ImageLayout::General,
            combined_image_sampler: ImageLayout::General,
            sampled_image: ImageLayout::General,
            input_attachment: ImageLayout::General,
        })
    }

    unsafe fn layout_initialized(&self) {
        self.layout_initialized.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    fn is_layout_initialized(&self) -> bool {
        self.layout_initialized.load(std::sync::atomic::Ordering::Relaxed)
    }
}

#[derive(Debug)]
pub struct DelegateRendererBackingStore {
    _vk_physical_device: Arc<PhysicalDevice>,
    vk_logical_device: Arc<Device>,
    vk_allocator: Arc<StandardMemoryAllocator>,
    image_size: [i32; 2],
    image: Arc<DelegateRendererImage>,
    image_view: Arc<ImageView<DelegateRendererImage>>,
    format: Format,
}

impl DelegateRendererBackingStore {
    pub fn new(
        device: Arc<PhysicalDevice>,
        logical_device: Arc<Device>,
        allocator: Arc<StandardMemoryAllocator>,
        width: i32,
        height: i32,
        fmt: Format,
    ) -> Result<Self, RendererError> {
        // For software/SHM buffers we simply use the SAMPLED usage
        // For the others, we will need more flags (at the least TRANSFER_DST)
        // TODO(b/525049588): Upgrade from vulkano 0.33 where ImageTiling::Linear and
        //                    AllocationType::Linear is unsupported for bind_memory().
        let image_create = ImageCreateInfo {
            dimensions: ImageDimensions::Dim2d {
                width: width.try_into().unwrap(),
                height: height.try_into().unwrap(),
                array_layers: 1,
            },
            tiling: vulkano::image::ImageTiling::Linear,
            usage: ImageUsage::SAMPLED,
            flags: ImageCreateFlags::empty(),
            format: Some(HostRenderer::vk_format_for_shm(fmt)),
            ..Default::default()
        };

        let image_allocation_info =
            AllocationCreateInfo { usage: MemoryUsage::Upload, ..Default::default() };

        let raw_image = RawImage::new(logical_device.clone(), image_create)?;
        let requirements = raw_image.memory_requirements()[0];
        // TODO(b/525049588): Upgrade from vulkano 0.33 where AllocationType::Linear is unsupported
        //                    for bind_memory().
        let image_allocation = allocator.allocate(
            requirements,
            vulkano::memory::allocator::AllocationType::NonLinear,
            image_allocation_info,
            None,
        )?;
        let vk_image = raw_image.bind_memory([image_allocation]).map_err(|(err, _, _)| err)?;
        let image = Arc::new(DelegateRendererImage {
            inner: Arc::new(vk_image),
            layout_initialized: std::sync::atomic::AtomicBool::new(false),
        });

        let view_create_info = ImageViewCreateInfo::from_image(image.as_ref());
        let image_view = ImageView::new(image.clone(), view_create_info)
            .map_err(|err| RendererError::VulkanValidationError(err.to_string()))?;

        Ok(Self {
            _vk_physical_device: device.clone(),
            vk_logical_device: logical_device.clone(),
            vk_allocator: allocator.clone(),
            image_size: [width, height],
            image: image.clone(),
            image_view,
            format: fmt,
        })
    }

    pub fn image(&self) -> (Arc<ImageView<DelegateRendererImage>>, Arc<DelegateRendererImage>) {
        (self.image_view.clone(), self.image.clone())
    }

    pub fn has_alpha(&self) -> bool {
        // The SHM/DmaBuf format should be used for this as
        // there are no (explicit) XRGB formats within Vulkan
        self.format == Format::Argb8888
    }

    pub fn resize(&mut self, width: i32, height: i32) -> Result<(), RendererError> {
        // TODO(b/525049588): Upgrade from vulkano 0.33 where ImageTiling::Linear and
        //                    AllocationType::Linear is unsupported for bind_memory().
        let image_create = ImageCreateInfo {
            dimensions: ImageDimensions::Dim2d {
                width: width.try_into().unwrap(),
                height: height.try_into().unwrap(),
                array_layers: 1,
            },
            tiling: vulkano::image::ImageTiling::Linear,
            usage: ImageUsage::SAMPLED,
            flags: ImageCreateFlags::empty(),
            format: Some(HostRenderer::vk_format_for_shm(self.format)),
            initial_layout: ImageLayout::Undefined,
            ..Default::default()
        };

        let image_allocation_info =
            AllocationCreateInfo { usage: MemoryUsage::Upload, ..Default::default() };

        let raw_image = RawImage::new(self.vk_logical_device.clone(), image_create)?;
        let requirements = raw_image.memory_requirements()[0];
        let image_allocation = self.vk_allocator.allocate(
            requirements,
            vulkano::memory::allocator::AllocationType::NonLinear,
            image_allocation_info,
            None,
        )?;
        let vk_image = raw_image.bind_memory([image_allocation]).map_err(|(err, _, _)| err)?;
        let image = Arc::new(DelegateRendererImage {
            inner: Arc::new(vk_image),
            layout_initialized: std::sync::atomic::AtomicBool::new(false),
        });

        let view_create_info = ImageViewCreateInfo::from_image(image.as_ref());
        let image_view = ImageView::new(image.clone(), view_create_info)
            .map_err(|err| RendererError::VulkanValidationError(err.to_string()))?;

        // It is presumed that the memory for this image is freed once it is overwritten
        self.image = image;
        self.image_view = image_view;
        self.image_size = [width, height];

        Ok(())
    }
}
