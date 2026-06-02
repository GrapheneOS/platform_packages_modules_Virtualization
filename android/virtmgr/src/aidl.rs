// Copyright 2025, The Android Open Source Project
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

//! Re-exports AIDL types commonly used in this crate.

pub use android_os_permissions_aidl::aidl::android::os::{
    IPermissionController::IPermissionController,
};
pub use android_system_virtualizationcommon::aidl::android::system::virtualizationcommon::{
    Atom::{Atom, PsiMonitorFailedReported::PsiMonitorFailedReported, VmBooted::VmBooted, VmCreationRequested::VmCreationRequested, VmExited::VmExited},
    Certificate::Certificate,
    DeathReason::DeathReason,
    ErrorCode::ErrorCode,
    IEncryptedStoreKEK::{BnEncryptedStoreKEK, IEncryptedStoreKEK},
    IGuestAgent::IGuestAgent,
    IMicrodroidGuestAgent::{BnMicrodroidGuestAgent, IMicrodroidGuestAgent},
};
pub use android_system_virtualizationservice::aidl::android::system::virtualizationservice::{
    AssignableDevice::AssignableDevice,
    DeviceAssignmentConfig::DeviceAssignmentConfig,
    CpuOptions::CpuOptions,
    CpuOptions::CpuTopology::CpuTopology,
    DiskImage::DiskImage,
    IVirtualMachine::{IVirtualMachine, BnVirtualMachine, ERROR_UNEXPECTED},
    IVirtualMachineCallback::IVirtualMachineCallback,
    IVirtualizationService::{BnVirtualizationService, IVirtualizationService},
    InputDevice::InputDevice,
    Partition::Partition,
    PartitionType::PartitionType,
    SharedPath::SharedPath,
    VirtualMachineAppConfig::{DebugLevel::DebugLevel, Payload::Payload, VirtualMachineAppConfig},
    VirtualMachineConfig::VirtualMachineConfig,
    VirtualMachineDebugInfo::VirtualMachineDebugInfo,
    VirtualMachineDisplay::VirtualMachineDisplay,
    DisplayConfig::DisplayConfig,
    VirtualMachinePayloadConfig::VirtualMachinePayloadConfig,
    VirtualMachineRawConfig::VirtualMachineRawConfig,
    VirtualMachineState::VirtualMachineState,
};
pub use android_system_virtualmachineservice::aidl::android::system::virtualmachineservice::{
    IVirtualMachineService::{BnVirtualMachineService, IVirtualMachineService},
};
pub use android_system_virtualizationservice_internal::aidl::android::system::virtualizationservice_internal::IVirtualizationServiceInternal::IVirtualizationServiceInternal;
pub use android_hardware_security_secretkeeper::aidl::android::hardware::security::secretkeeper::{
    ISecretkeeper::{BnSecretkeeper, ISecretkeeper},
    SecretId::SecretId,
    PublicKey::PublicKey,
};
pub use android_hardware_security_authgraph::aidl::android::hardware::security::authgraph::{
    Arc::Arc,
    IAuthGraphKeyExchange::{BnAuthGraphKeyExchange, BpAuthGraphKeyExchange, IAuthGraphKeyExchange},
    Identity::Identity,
    KeInitResult::KeInitResult,
    Key::Key,
    PubKey::PubKey,
    SessionIdSignature::SessionIdSignature,
    SessionInfo::SessionInfo,
    SessionInitiationInfo::SessionInitiationInfo,
};
pub use android_frameworks_stats::aidl::android::frameworks::stats::{
    IStats::{BnStats, BpStats, IStats},
    VendorAtom::VendorAtom,
};
pub use android_hardware_security_secureclock::aidl::android::hardware::security::secureclock::{
    ISecureClock::{BnSecureClock, BpSecureClock, ISecureClock},
    TimeStampToken::TimeStampToken,
};
