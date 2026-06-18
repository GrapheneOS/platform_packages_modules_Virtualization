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

//! Random number generator implementation for x86_64

use crate::rand::{Entropy, Error, Result};
use core::arch::x86_64::__cpuid_count;
use core::arch::x86_64::_rdrand64_step;

const RDRAND_MAX_RETRIES: i32 = 10;

/// Error type for rand operations.
#[derive(Debug, thiserror::Error)]
pub enum PlatformError {
    /// CPU does not have the necessary random number generator instruction.
    #[error("Unsupported CPU")]
    UnsupportedCpu,
    /// Hardware random number generator is not ready yet.
    #[error("No entropy")]
    NoEntropy,
}

pub(crate) const MAX_BYTES_PER_CALL: usize = size_of::<u64>();

fn rdrand_supported() -> bool {
    // SAFETY: CPUID itself and CPUID leaf EAX=1 are available on all x86-64 implementations
    // and has no memory-safety side effects.
    #[allow(unused_unsafe)]
    let cpuid = unsafe { __cpuid_count(1, 0) };
    cpuid.ecx & (1 << 30) != 0
}

pub(crate) fn init() -> Result<()> {
    if rdrand_supported() { Ok(()) } else { Err(Error::Platform(PlatformError::UnsupportedCpu)) }
}

/// Returns an array where the first `n_bytes` bytes hold entropy.
///
/// The rest of the array should be ignored.
pub(crate) fn platform_entropy(n_bytes: usize) -> Result<Entropy> {
    assert!(n_bytes <= MAX_BYTES_PER_CALL);

    for _ in 0..RDRAND_MAX_RETRIES {
        if let Some(random_data) = rdrand64() {
            return Ok(random_data.to_ne_bytes());
        }
        core::hint::spin_loop();
    }

    Err(Error::Platform(PlatformError::NoEntropy))
}

// Return 64 bits of random data from the RDRAND instruction, or `None` if the generator is not
// ready yet.
fn rdrand64() -> Option<u64> {
    let mut random_data = 0;
    // SAFETY: RDRAND is supported (checked during init).
    let success = unsafe { _rdrand64_step(&mut random_data) == 1 };
    if success { Some(random_data) } else { None }
}
