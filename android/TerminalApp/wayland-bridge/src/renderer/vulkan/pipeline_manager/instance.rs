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
pub struct RendererVkInstance {
    // ivec4 0
    pub position_x: i32, // x
    pub position_y: i32, // y
    pub width: i32,      // z
    pub height: i32,     // w

    // vec4 1
    pub u0: f32, // x
    pub v0: f32, // y
    pub u1: f32, // z
    pub v1: f32, // w
}

impl Default for RendererVkInstance {
    fn default() -> Self {
        RendererVkInstance {
            position_x: 0,
            position_y: 0,
            width: 1,
            height: 1,
            u0: 0.0,
            v0: 0.0,
            u1: 1.0,
            v1: 1.0,
        }
    }
}
