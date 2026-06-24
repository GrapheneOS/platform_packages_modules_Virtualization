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
use vulkano::ValidationError;
use vulkano::buffer::AllocateBufferError;
use vulkano::image::AllocateImageError;

#[derive(Error, Debug)]
pub enum RendererError {
    #[error("Vulkan initialization failed: {0}")]
    Initialization(String),
    #[error("Vulkan library load failure: {0}")]
    LibraryLoadError(#[from] vulkano::LoadingError),
    #[error("Vulkan error: {0}")]
    VulkanError(#[from] vulkano::VulkanError),
    #[error("Vulkan error: {0}")]
    VulkanValidatedError(#[from] vulkano::Validated<vulkano::VulkanError>),
    #[error("Vulkan validation error: {0}")]
    VulkanValidationError(#[from] Box<ValidationError>),
    #[error("Buffer allocation error: {0}")]
    BufferAllocationError(#[from] vulkano::Validated<AllocateBufferError>),
    #[error("Image allocation error: {0}")]
    ImageAllocationError(#[from] vulkano::Validated<AllocateImageError>),
    #[error("GPU Device Lost")]
    DeviceLost,
    #[error("Out of Graphics Memory")]
    OutOfMemory,
    #[error("Swapchain error: {0}")]
    Swapchain(String),
    #[error("Number conversion error")]
    NumberConversionError(#[from] std::num::TryFromIntError),
    #[error("Generic renderer failure: {0}")]
    GenericFailure(String),
}
