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

//! Device trees used by pvmfw as a base during validation.

#![no_std]

/// Base used during validation of CrosVM-generated DTs on AArch64.
pub const RAW: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/pvmfw_fdt_template_arm64.dtb"));

/// Base used during validation of CrosVM-generated DTs on x86_64.
#[cfg(target_arch = "x86_64")]
pub const RAW_X86_64: &[u8] =
    include_bytes!(concat!(env!("OUT_DIR"), "/pvmfw_fdt_template_x86_64.dtb"));
