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
use vulkano::image::{ImageAspect, ImageMemory};

use super::super::surface::backing_store::DelegateRendererBackingStore;
use super::super::surface::resources::HostRendererSurfaceResources;
use crate::{messages::WlBufferMapData, renderer::error::RendererError};

pub fn import_buffer(
    _surface_resources: &mut HostRendererSurfaceResources,
    backing: &DelegateRendererBackingStore,
    buffer_map: &WlBufferMapData,
) -> Result<(), RendererError> {
    let owned = &buffer_map.fd;
    let length: usize = buffer_map.info.stride as usize * buffer_map.info.height as usize;
    let height = buffer_map.info.height;
    let width: usize = buffer_map.info.width as usize;
    let backing_image_and_view = backing.image();

    let image_memory = backing_image_and_view.1.memory();
    // The image is only a single MIP level/array layer
    let layout = backing_image_and_view.1.subresource_layout(ImageAspect::Color, 0, 0)?;

    unsafe {
        // Mmap the user supplied buffer as read only
        let data = mmap(
            std::ptr::null_mut(),
            length,
            ProtFlags::READ,
            MapFlags::PRIVATE,
            owned,
            buffer_map.info.offset.try_into().unwrap(),
        );

        match data {
            Ok(source_ptr) => {
                let source_pixels: NonNull<[u8]> =
                    std::slice::from_raw_parts(source_ptr as *mut u8, length).into();
                match image_memory {
                    ImageMemory::Normal(resource_memory) => {
                        // Since this will be a single plane, we will use the first index
                        // into this buffer
                        let dest_pixels_slice = resource_memory[0]
                            .mapped_slice(0..resource_memory[0].size())
                            .unwrap()
                            .unwrap_or_else(|error| {
                                panic!("Image memory for SHM cannot be accessed: {}", error);
                            });

                        let source_pitch: usize = buffer_map.info.stride as usize;
                        let dest_pitch: usize = layout.row_pitch as usize;
                        let mut source_pixels: *mut u32 = source_pixels.as_ptr().cast();
                        let mut dest_pixels: *mut u32 = dest_pixels_slice.as_ptr().cast();

                        // Copy the pixel data into the resource memory
                        for _ in 0..height {
                            // Pointers are u32, so the count is the pixel width of the image
                            dest_pixels.copy_from(source_pixels, width);
                            dest_pixels = dest_pixels.add(dest_pitch / 4);
                            source_pixels = source_pixels.add(source_pitch / 4);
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
