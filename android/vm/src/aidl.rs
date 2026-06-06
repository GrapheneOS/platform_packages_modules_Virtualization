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

//! AIDL interfaces used by `vm`.

pub use android_system_virtualizationservice::aidl::android::system::virtualizationservice::{
    AssignableDevice::AssignableDevice, AssignableDeviceSelector::AssignableDeviceSelector,
    CpuOptions::CpuOptions, CpuOptions::CpuTopology::CpuTopology,
    IVirtualizationService::IVirtualizationService, PartitionType::PartitionType,
    VirtualMachineAppConfig::CustomConfig::CustomConfig,
    VirtualMachineAppConfig::DebugLevel::DebugLevel, VirtualMachineAppConfig::Payload::Payload,
    VirtualMachineAppConfig::VirtualMachineAppConfig, VirtualMachineConfig::VirtualMachineConfig,
    VirtualMachinePayloadConfig::VirtualMachinePayloadConfig,
    VirtualMachineState::VirtualMachineState,
};
use serde::Serialize;

/// Wrapper providing zero-copy serialization for the AIDL `AssignableDevice` type.
///
/// Ideally, the AIDL definition would use `@RustDerive(Serialize=true)` but that is not currently
/// supported. The `AssignableDeviceSerializerInner` ensures that if the AIDL definition changes
/// (e.g. fields are added or removed) without a corresponding update here, the build will fail.
#[derive(Serialize)]
#[serde(transparent)]
pub struct AssignableDeviceSerializer<'a>(
    #[serde(with = "AssignableDeviceSerializerInner")] pub &'a AssignableDevice,
);

#[derive(Serialize)]
#[serde(remote = "AssignableDevice")]
#[allow(non_snake_case)]
struct AssignableDeviceSerializerInner {
    #[serde(rename = "node")]
    pub sysfsPath: Option<String>,
    #[serde(rename = "dtbo_label")]
    pub dtboLabel: String,
}
