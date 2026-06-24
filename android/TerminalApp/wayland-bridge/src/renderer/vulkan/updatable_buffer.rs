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
#[derive(Debug, Clone, Copy)]
pub struct RendererUpdatableBuffer<T> {
    data: T,
    is_dirty: bool,
}

// Any update dirties this buffer
impl<T> RendererUpdatableBuffer<T>
where
    T: Copy + Clone,
{
    pub fn new(initial_data: T) -> Self {
        Self { data: initial_data, is_dirty: true }
    }

    pub fn update(&mut self, new_data: T) {
        self.data = new_data;
        self.is_dirty = true;
    }

    pub fn get(&mut self) -> (bool, T) {
        let returned_tuple = (self.is_dirty, self.data);
        self.is_dirty = false;

        returned_tuple
    }
}
