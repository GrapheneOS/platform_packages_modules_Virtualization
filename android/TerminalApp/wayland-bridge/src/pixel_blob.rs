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
    fn internal_resize(&mut self, _width: u32, height: u32, stride: usize) -> Result<(), Errno> {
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
        self.internal_resize(width, height, stride)?;

        let packed_non_zero = NonZero::new(self.buffer_size).unwrap();

        // SAFETY: mmap is safe as the owned fd is valid.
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

                    memcpy(pointer.as_ptr(), data as *const c_void, packed_non_zero.into());
                    munmap(pointer, packed_non_zero.into())?;

                    self.pixel_width = width;
                    self.pixel_height = height;
                    self.pixel_stride = stride;
                    Ok(())
                }
                Err(error) => Err(error),
            }
        }
    }

    pub fn pack_pixels(
        &mut self,
        data: *const u8,
        width: u32,
        height: u32,
        stride: usize,
    ) -> Result<(), Errno> {
        if let Some(_memfd) = &self.memfd_ownedfd {
            self.internal_pack_pixels(data, width, height, stride)
        } else {
            // Create the memfd and try and attach the supplied image data
            let memory_fd = memfd_create("", MFdFlags::empty());
            match memory_fd {
                Ok(created_fd) => {
                    self.memfd_ownedfd = Some(created_fd);
                    // Attach the fd
                    self.internal_pack_pixels(data, width, height, stride)
                }
                Err(error) => Err(error),
            }
        }
    }

    pub fn blob_raw_fd(&self) -> i32 {
        if let Some(owned) = &self.memfd_ownedfd {
            // The file descriptor for the block here is used a cheap
            // way to prevent the closing of the file descriptor from under the
            // renderer.
            //
            //
            // SAFETY: dup is safe as the owned fd is valid.
            unsafe { dup(owned.as_raw_fd()) }
        } else {
            -1
        }
    }
}
