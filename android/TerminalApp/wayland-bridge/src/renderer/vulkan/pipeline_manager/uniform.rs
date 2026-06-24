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
use vulkano::buffer::BufferContents;

#[repr(C)]
#[derive(Debug, BufferContents, Clone, Copy)]
pub struct RendererVkUniform {
    // vec4 0
    pub one_over_viewport_x: f32, // x
    pub one_over_viewport_y: f32, // y
    pub two_over_viewport_x: f32, // z
    pub two_over_viewport_y: f32, // w
    // vec4 1
    pub viewport_x: f32, // x
    pub viewport_y: f32, // y
    pub pad_0: f32,      // z
    pub pad_1: f32,      // w
}

impl Default for RendererVkUniform {
    fn default() -> Self {
        RendererVkUniform {
            one_over_viewport_x: 1.0,
            one_over_viewport_y: 1.0,
            two_over_viewport_x: 2.0,
            two_over_viewport_y: 2.0,
            viewport_x: 1.0,
            viewport_y: 1.0,
            pad_0: 0.0,
            pad_1: 0.0,
        }
    }
}

impl RendererVkUniform {
    pub fn new(width: i32, height: i32) -> Self {
        if width <= 0 || height <= 0 {
            panic!("Invalid viewport dimensions {}x{}", width, height);
        }

        let width_as_f32: f32 = width as f32;
        let height_as_f32: f32 = height as f32;

        RendererVkUniform {
            one_over_viewport_x: 1.0 / width_as_f32,
            one_over_viewport_y: 1.0 / height_as_f32,
            two_over_viewport_x: 2.0 / width_as_f32,
            two_over_viewport_y: 2.0 / height_as_f32,
            viewport_x: width_as_f32,
            viewport_y: height_as_f32,
            pad_0: 0.0,
            pad_1: 0.0,
        }
    }
}
