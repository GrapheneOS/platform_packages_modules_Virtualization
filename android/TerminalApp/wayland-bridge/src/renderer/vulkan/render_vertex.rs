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
use bytemuck::{AnyBitPattern, Zeroable};

// These need to be tightly packed
#[repr(C)]
#[derive(Debug, Clone, Copy, AnyBitPattern, Default)]
pub struct RendererVertex {
    position_x: f32,
    position_y: f32,
    u_index: u32,
    v_index: u32,
}

vulkano::impl_vertex!(RendererVertex, position_x, position_y, u_index, v_index);

// Unit square geometry, a triangle fan that covers the entire normalized device coordinate space
// It is scaled and translated by the vertex shader based on input parameters, see the pipeline
// manager file for details on this.
pub const UNIT_SQUARE_BUFFER: &[RendererVertex] = &[
    RendererVertex { position_x: -1.0, position_y: -1.0, u_index: 0, v_index: 0 }, // Top left
    RendererVertex { position_x: 1.0, position_y: -1.0, u_index: 1, v_index: 0 },  // Top right
    RendererVertex { position_x: 1.0, position_y: 1.0, u_index: 1, v_index: 1 },   // Bottom right
    RendererVertex { position_x: -1.0, position_y: 1.0, u_index: 0, v_index: 1 },  // Bottom left
];
