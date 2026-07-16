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

//! ioctls for dma heap buffer
use nix::ioctl_readwrite;

use dma_buf_heap_bindgen::{DMA_HEAP_IOC_MAGIC, dma_heap_allocation_data};

ioctl_readwrite!(dma_heap_alloc, DMA_HEAP_IOC_MAGIC, 0, dma_heap_allocation_data);
