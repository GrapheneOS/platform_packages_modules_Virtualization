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

//! Provides helper functions to operate with dma heaps.

use anyhow::{Context, Result};
use dma_buf_heap_bindgen::dma_heap_allocation_data;
use nix::fcntl::OFlag;
use std::fs::File;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};

mod ioctl;

const DMA_HEAP_SYSTEM: &str = "/dev/dma_heap/system";

/// Allocates dma buffer from the system heap.
pub fn dma_buf_alloc(size: usize) -> Result<OwnedFd> {
    let dma_heap = File::open(DMA_HEAP_SYSTEM).context("failed to open {DMA_HEAP_SYSTEM}")?;

    let mut data = dma_heap_allocation_data {
        len: size as u64,
        fd: 0,
        fd_flags: OFlag::O_RDWR.bits() as u32 | OFlag::O_CLOEXEC.bits() as u32,
        heap_flags: 0,
    };

    // SAFETY: dma_heap is opened /dev/dma_heap/system and data is valid dma_heap_allocation_data.
    let _ = unsafe {
        ioctl::dma_heap_alloc(dma_heap.as_raw_fd(), &mut data).context("dma_heap_alloc failed")?
    };
    // SAFETY: The `dma_heap_alloc` call was successful, so `data.fd` contains a valid `dma_buf_fd`
    // created by the kernel.
    unsafe { Ok(OwnedFd::from_raw_fd(data.fd as RawFd)) }
}
