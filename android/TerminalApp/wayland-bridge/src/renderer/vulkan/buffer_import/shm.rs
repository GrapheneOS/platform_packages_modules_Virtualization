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
use rustix::mm::{MapFlags, ProtFlags, mmap, munmap};
use std::ptr::NonNull;
use vulkano::image::sys::ImageMemory;
use vulkano::image::{ImageAccess, ImageAspect, ImageDimensions};

use super::super::surface::backing_store::DelegateRendererBackingStore;
use super::super::surface::resources::HostRendererSurfaceResources;
use crate::{messages::WlBufferMapData, renderer::error::RendererError};

pub fn import_buffer(
    _surface_resources: &mut HostRendererSurfaceResources,
    backing: &DelegateRendererBackingStore,
    buffer_map: &WlBufferMapData,
) -> Result<(), RendererError> {
    let owned = &buffer_map.fd;

    let stride: usize = buffer_map.info.stride.try_into()?;
    let height: usize = buffer_map.info.height.try_into()?;
    let width: usize = buffer_map.info.width.try_into()?;
    let offset: usize = buffer_map.info.offset.try_into()?;
    let width_bytes = width
        .checked_mul(4)
        .ok_or_else(|| RendererError::GenericFailure("Width overflow".to_string()))?;
    if stride < width_bytes {
        return Err(RendererError::GenericFailure(
            "Source stride is smaller than width * 4".to_string(),
        ));
    }
    if !stride.is_multiple_of(4) {
        return Err(RendererError::GenericFailure(
            "Source stride is not a multiple of 4".to_string(),
        ));
    }

    let length = stride
        .checked_mul(height)
        .ok_or_else(|| RendererError::GenericFailure("Buffer size overflow".to_string()))?;

    let backing_image_and_view = backing.image();

    let inner_image = backing_image_and_view.1.inner().image.clone();

    let (dest_width, dest_height) = match inner_image.dimensions() {
        ImageDimensions::Dim2d { width, height, .. } => (width as usize, height as usize),
        _ => return Err(RendererError::GenericFailure("Unsupported image dimensions".to_string())),
    };

    if width > dest_width {
        return Err(RendererError::GenericFailure(
            "Width exceeds destination image width".to_string(),
        ));
    }
    if height > dest_height {
        return Err(RendererError::GenericFailure(
            "Height exceeds destination image height".to_string(),
        ));
    }

    let image_memory = inner_image.memory();
    // The image is only a single MIP level/array layer
    let layout = inner_image.subresource_layout(ImageAspect::Color, 0, 0)?;
    let dest_pitch: usize = layout.row_pitch as usize;

    // SAFETY: mmap and slice/pointer manipulations are safe when the file descriptor, length,
    // offsets, and Vulkan memory mapping are valid.
    unsafe {
        // Mmap the user supplied buffer as read only
        let data = mmap(
            std::ptr::null_mut(),
            length,
            ProtFlags::READ,
            MapFlags::PRIVATE,
            owned,
            offset.try_into()?,
        );

        match data {
            Ok(source_ptr) => {
                let source_pixels: NonNull<[u8]> =
                    std::slice::from_raw_parts(source_ptr as *mut u8, length).into();
                match image_memory {
                    ImageMemory::Normal(resource_memory) => {
                        if resource_memory.is_empty() {
                            return Err(RendererError::GenericFailure(
                                "Resource memory is empty".to_string(),
                            ));
                        }
                        let dest_size = resource_memory[0].size() as usize;
                        if height > 0 && width > 0 {
                            let last_row_start = (height - 1) * dest_pitch;
                            let width_bytes = width * 4;
                            let total_required_size = last_row_start + width_bytes;
                            if total_required_size > dest_size {
                                return Err(RendererError::GenericFailure(
                                    "Copy out of bounds for destination memory".to_string(),
                                ));
                            }
                        }

                        // Since this will be a single plane, we will use the first index
                        // into this buffer
                        let dest_ptr = resource_memory[0]
                            .mapped_ptr()
                            .expect("Image memory for SHM must be mapped");
                        let dest_pixels_slice = std::slice::from_raw_parts_mut(
                            dest_ptr.as_ptr().cast::<u8>(),
                            dest_size,
                        );

                        let mut source_pixels: *mut u32 = source_pixels.as_ptr().cast();
                        let mut dest_pixels: *mut u32 = dest_pixels_slice.as_mut_ptr().cast();

                        // Copy the pixel data into the resource memory
                        for _ in 0..height {
                            // Pointers are u32, so the count is the pixel width of the image
                            dest_pixels.copy_from(source_pixels, width);
                            dest_pixels = dest_pixels.add(dest_pitch / 4);
                            source_pixels = source_pixels.add(stride / 4);
                        }

                        // We have copied it over to the Vulkan buffer, unmap the memory
                        let _ = munmap(source_ptr, length);
                    }
                    _ => {
                        panic!("Memory backing image is not of the right type!");
                    }
                };

                Ok(())
            }
            Err(errno) => {
                // We can't really do anything, fill the backing store image with red
                let output = format!("mmap failure: {}", errno);
                Err(RendererError::GenericFailure(output))
            }
        }
    }
}
