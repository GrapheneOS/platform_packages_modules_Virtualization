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
use crate::renderer::{
    error::RendererError, vulkan::pipeline_manager::HostRendererPipelineManager,
};
use std::sync::Arc;
use vulkano::shader::ShaderModule;

// Shader SPV files can be included directly here
// They need to be converted in a u32 slice in order for them
// to be used at the API level
pub const VERTEX_SHADER_SPV: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shader.vert.spv"));
pub const FRAGMENT_SHADER_SPV: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/shader.frag.spv"));

impl HostRendererPipelineManager {
    pub fn create_shader_module(
        &self,
        spv_code: &[u8],
    ) -> Result<Arc<ShaderModule>, RendererError> {
        // SAFETY: The `spv_code` is compiled from trusted GLSL shader source code at build time,
        // so we assume it represents a valid SPIR-V module. Passing invalid SPIR-V bytecode
        // can cause undefined behavior in Vulkan drivers.
        unsafe {
            ShaderModule::from_bytes(self.device.clone(), spv_code)
                .map_err(|err| RendererError::VulkanValidationError(err.to_string()))
        }
    }
}
