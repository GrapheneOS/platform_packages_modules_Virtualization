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
    error::RendererError, vulkan::pipeline_manager::pipeline_manager::HostRendererPipelineManager,
};
use std::sync::Arc;
use vulkano::shader::{ShaderModule, ShaderModuleCreateInfo};

// Shader SPV files can be included directly here
// They need to be converted in a u32 slice in order for them
// to be used at the API level
pub const VERTEX_SHADER_SPV: &[u8] = include_bytes!("../../../../shaders/shader.vert.spv");
pub const FRAGMENT_SHADER_SPV: &[u8] = include_bytes!("../../../../shaders/shader.frag.spv");

pub fn create_u32_vec_for_spv(included_bytes_spv: &[u8]) -> Vec<u32> {
    included_bytes_spv
        .chunks_exact(4)
        .map(|data| {
            let v: [u8; 4] = [data[0], data[1], data[2], data[3]];
            u32::from_ne_bytes(v)
        })
        .collect::<Vec<u32>>()
}

impl HostRendererPipelineManager {
    pub fn create_shader_module(
        &self,
        spv_code: &[u8],
    ) -> Result<Arc<ShaderModule>, RendererError> {
        let spv_u32 = create_u32_vec_for_spv(spv_code);
        let spv_slice = spv_u32.as_slice();

        let module_create_info = ShaderModuleCreateInfo::new(spv_slice);

        unsafe {
            ShaderModule::new(self.device.clone(), module_create_info)
                .map_err(|err| RendererError::VulkanValidatedError(err))
        }
    }
}
