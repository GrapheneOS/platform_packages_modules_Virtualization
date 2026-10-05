/*
 * Copyright 2021 The Android Open Source Project
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *      http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

//! Timeouts for common situations, with support for longer timeouts when using nested
//! virtualization.

use std::sync::LazyLock;
use std::time::Duration;

/// Holder for the various timeouts we use.
#[derive(Debug, Copy, Clone)]
pub struct Timeouts {
    /// Total time that odrefresh may take to perform compilation
    pub odrefresh_max_execution_time: Duration,
    /// Time we wait for a VM to start and notify us that its payload is ready.
    pub vm_max_time_to_ready: Duration,
    /// Time we wait for a VM to exit once the payload has finished.
    pub vm_max_time_to_exit: Duration,
}

/// The timeouts that are appropriate on the current platform.
pub static TIMEOUTS: LazyLock<Timeouts> = LazyLock::new(|| {
    let multiplier = hw_timeout_multiplier::vm_timeout_multiplier();
    // Note: the source of truth for this odrefresh timeout is art/odrefresh/odrefresh.cc.
    Timeouts {
        // TODO(b/448607351): consider reverting to have a smaller timeout on real HW.
        odrefresh_max_execution_time: Duration::from_secs(480),
        // Match virtmgr's BOOT_HANGUP_TIMEOUT (60s * multiplier) in android/virtmgr/src/crosvm/
        // since the previous 15s timeout was exceeded on busy devices (b/562725529).
        // TODO(b/567192843): Revisit how libvmclient handles waiting and timeouts for Microdroid
        // VMs (e.g. separating waiting for PayloadState::Started from PayloadState::Ready).
        vm_max_time_to_ready: Duration::from_secs(60 * multiplier),
        vm_max_time_to_exit: Duration::from_secs(5 * multiplier),
    }
});
