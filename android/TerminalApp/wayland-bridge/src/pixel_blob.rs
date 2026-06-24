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
use std::ffi::c_void;
use std::num::NonZero;
use std::os::fd::{AsRawFd, OwnedFd};

use nix::errno::Errno;
use nix::libc::{dup, memcpy};
use nix::sys::memfd::{MFdFlags, memfd_create};
use nix::sys::mman::{MapFlags, ProtFlags, mmap, munmap};
use nix::unistd::ftruncate;

use nix::libc::off_t;

#[derive(Default, Debug)]
pub struct ShmPixelBlob {
    memfd_ownedfd: Option<OwnedFd>,
    pixel_width: u32,
    pixel_height: u32,
    pixel_stride: usize,
    buffer_size: usize,
}

impl ShmPixelBlob {
    pub fn get_image_description(&self) -> Option<(u32, u32, usize)> {
        if self.memfd_ownedfd.is_some() {
            Some((self.pixel_width, self.pixel_height, self.pixel_stride))
        } else {
            None
        }
    }

    pub fn dummy_resize(&mut self, width: u32, height: u32, stride: usize) {
        self.internal_resize(width, height, stride).unwrap();
        self.pixel_width = width;
        self.pixel_height = height;
        self.pixel_stride = stride;
    }

    fn internal_resize(&mut self, width: u32, height: u32, stride: usize) -> Result<(), Errno> {
        let height_usize = height as usize;
        let packed_size: usize = height_usize.checked_mul(stride).unwrap();

        if let Some(memfd) = &self.memfd_ownedfd {
            if packed_size != self.buffer_size {
                ftruncate(memfd, packed_size as off_t)?;
                self.buffer_size = packed_size;
            }
            Ok(())
        } else {
            let memory_fd = memfd_create("", MFdFlags::empty());
            match memory_fd {
                Ok(created_fd) => {
                    ftruncate(&created_fd, packed_size as off_t)?;
                    self.memfd_ownedfd = Some(created_fd);
                    self.buffer_size = packed_size;
                    Ok(())
                }
                Err(error) => Err(error),
            }
        }
    }

    fn internal_pack_pixels(
        &mut self,
        data: *const u8,
        width: u32,
        height: u32,
        stride: usize,
    ) -> Result<(), Errno> {
        // log::info!("p0");
        self.internal_resize(width, height, stride)?;

        let packed_non_zero = NonZero::new(self.buffer_size).unwrap();

        // log::info!("p1");
        unsafe {
            let buffer = mmap(
                None,
                packed_non_zero,
                ProtFlags::PROT_WRITE,
                MapFlags::MAP_SHARED,
                self.memfd_ownedfd.as_ref().unwrap(),
                0,
            );

            match buffer {
                Ok(pointer) => {
                    // Copy the block over in one swoop
                    // log::info!("p2");
                    memcpy(pointer.as_ptr(), data as *const c_void, packed_non_zero.into());
                    munmap(pointer, packed_non_zero.into())?;

                    self.pixel_width = width;
                    self.pixel_height = height;
                    self.pixel_stride = stride;
                    Ok(())
                }
                Err(error) => {
                    // log::info!("p3");
                    Err(error)
                }
            }
        }
    }

    pub fn pack_fill_pixels(
        &mut self,
        data: u32,
        width: u32,
        height: u32,
        stride: usize,
    ) -> Result<(), Errno> {
        // log::info!("p0");
        self.internal_resize(width, height, stride)?;

        let packed_non_zero = NonZero::new(self.buffer_size).unwrap();

        // log::info!("p1");
        unsafe {
            let buffer = mmap(
                None,
                packed_non_zero,
                ProtFlags::PROT_WRITE,
                MapFlags::MAP_SHARED,
                self.memfd_ownedfd.as_ref().unwrap(),
                0,
            );

            // log::info!("p2");
            match buffer {
                Ok(pointer) => {
                    let target_pointer = pointer;
                    // Copy the block over in one swoop
                    let mut destination = pointer.as_ptr();
                    let mut line: u32 = 0;
                    let mut pixel: u32 = 0;
                    let mut line_ptr: *mut u32 = destination as *mut u32;

                    while line < height {
                        while pixel < width {
                            *line_ptr = data;
                            line_ptr = line_ptr.add(1);
                            pixel = pixel + 1;
                        }

                        destination = destination.byte_add(stride);
                        line = line + 1;
                        pixel = 0;
                        line_ptr = destination as *mut u32;
                    }
                    // log::info!("p3");
                    munmap(target_pointer, packed_non_zero.into())?;

                    // log::info!("p4");
                    self.pixel_width = width;
                    self.pixel_height = height;
                    self.pixel_stride = stride;
                    Ok(())
                }
                Err(error) => Err(error),
            }
        }
    }

    fn internal_unpack_pixels(
        &self,
        data: *mut u8,
        width: u32,
        height: u32,
        output_stride: usize,
    ) -> Result<(), Errno> {
        if let Some(memfd) = &self.memfd_ownedfd {
            let nonzero_buffer_length = NonZero::new(self.buffer_size as usize).unwrap();
            unsafe {
                let buffer = mmap(
                    None,
                    nonzero_buffer_length,
                    ProtFlags::PROT_READ,
                    MapFlags::empty(),
                    memfd,
                    0,
                );

                match buffer {
                    Ok(pointer) => {
                        let mut destination = data;
                        let mut source = pointer.as_ptr();
                        let mut line: u32 = 0;

                        // Copy the image over
                        while line < height {
                            memcpy(destination as *mut c_void, source, self.pixel_stride as usize);

                            destination = destination.byte_add(output_stride);
                            source = source.byte_add(self.pixel_stride);
                            line = line + 1;
                        }

                        munmap(pointer, nonzero_buffer_length.into())?;
                        Ok(())
                    }
                    Err(error) => Err(error),
                }
            }
        } else {
            Err(Errno::EINVAL)
        }
    }

    pub fn pack_pixels(
        &mut self,
        data: *const u8,
        width: u32,
        height: u32,
        stride: usize,
    ) -> Result<(), Errno> {
        // log::info!("w {} h {} stride {}", width, height, stride);
        if let Some(_memfd) = &self.memfd_ownedfd {
            // log::info!("mfd already created");
            self.internal_pack_pixels(data, width, height, stride)
        } else {
            // Create the memfd and try and attach the supplied image data
            let memory_fd = memfd_create("", MFdFlags::empty());
            match memory_fd {
                Ok(created_fd) => {
                    // log::info!("mfd created successfully");
                    self.memfd_ownedfd = Some(created_fd);
                    // Attach the fd
                    self.internal_pack_pixels(data, width, height, stride)
                }
                Err(error) => Err(error),
            }
        }
    }

    pub fn unpack_pixels(
        &self,
        data: *mut u8,
        width: u32,
        height: u32,
        output_stride: usize,
    ) -> Result<(), Errno> {
        if let Some(memfd) = &self.memfd_ownedfd {
            self.internal_unpack_pixels(data, width, height, output_stride)
        } else {
            Err(Errno::EINVAL)
        }
    }

    pub fn blob_raw_fd(&self) -> i32 {
        if let Some(owned) = &self.memfd_ownedfd {
            // The file descriptor for the block here is used a cheap
            // way to prevent the closing of the file descriptor from under the
            // renderer.
            //
            //
            unsafe { dup(owned.as_raw_fd()) }
        } else {
            -1
        }
    }
}
