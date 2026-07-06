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
use thiserror::Error;

#[derive(Error, Debug)]
pub enum RendererError {
    #[error("Vulkan initialization failed: {0}")]
    Initialization(String),
    #[error("Vulkan library load failure: {0}")]
    LibraryLoadError(#[from] vulkano::LoadingError),
    #[error("Vulkan error: {0}")]
    VulkanError(#[from] vulkano::VulkanError),
    #[error("Vulkan validation error: {0}")]
    VulkanValidationError(String),
    #[error("Vulkan image error: {0}")]
    Image(#[from] vulkano::image::ImageError),
    #[error("Vulkan fence error: {0}")]
    Fence(#[from] vulkano::sync::fence::FenceError),
    #[error("Vulkan semaphore error: {0}")]
    Semaphore(#[from] vulkano::sync::semaphore::SemaphoreError),
    #[error("Vulkan command buffer begin error: {0}")]
    CommandBufferBegin(#[from] vulkano::command_buffer::CommandBufferBeginError),
    #[error("Vulkan clear error: {0}")]
    Clear(Box<vulkano::command_buffer::ClearError>),
    #[error("Vulkan allocation creation error: {0}")]
    AllocationCreation(#[from] vulkano::memory::allocator::AllocationCreationError),
    #[error("GPU Device Lost")]
    _DeviceLost,
    #[error("Out of Graphics Memory")]
    _OutOfMemory,
    #[error("Swapchain error: {0}")]
    _Swapchain(String),
    #[error("Number conversion error")]
    NumberConversionError(#[from] std::num::TryFromIntError),
    #[error("Generic renderer failure: {0}")]
    GenericFailure(String),
}

impl From<vulkano::command_buffer::ClearError> for RendererError {
    fn from(err: vulkano::command_buffer::ClearError) -> Self {
        RendererError::Clear(Box::new(err))
    }
}
