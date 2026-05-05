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

//! Utility functions to query CPU related properties

use anyhow::Result;

// Returns the number of CPUs configured in the host system.
// This matches how crosvm determines the number of logical cores.
// For telemetry purposes only.
pub(crate) fn get_num_cpus() -> Option<usize> {
    // SAFETY: Only integer constants passed back and forth.
    let ret = unsafe { libc::sysconf(libc::_SC_NPROCESSORS_CONF) };
    if ret > 0 {
        ret.try_into().ok()
    } else {
        None
    }
}

// Checks if calling process is allowed to use all physical CPUs.
pub(crate) fn check_if_all_cpus_allowed() -> Result<bool> {
    let file = std::fs::read_to_string("/proc/self/status")?;
    let lines: Vec<_> = file.split('\n').collect();

    for line in lines {
        if line.contains("Cpus_allowed_list") {
            let prop: Vec<_> = line.split_whitespace().collect();
            if prop.len() != 2 {
                return Ok(false);
            }
            let cpu_list: Vec<_> = prop[1].split('-').collect();
            //Only contiguous Cpu list allowed
            if cpu_list.len() != 2 {
                return Ok(false);
            }
            if let Some(cpus) = get_num_cpus() {
                let max_cpu = cpu_list[1].parse::<usize>()?;
                if max_cpu == cpus - 1 {
                    return Ok(true);
                } else {
                    return Ok(false);
                }
            }
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nix::sched::{sched_setaffinity, CpuSet};
    use nix::unistd::getpid;

    #[test]
    fn test_get_num_cpus() {
        assert!(get_num_cpus().unwrap() > 0)
    }

    #[test]
    fn test_check_all_cpu_allowed_all_allowed() {
        let cpu_count = get_num_cpus().unwrap();
        let mut cpu_set = CpuSet::new();
        for i in 0..cpu_count {
            cpu_set.set(i).unwrap();
        }
        sched_setaffinity(getpid(), &cpu_set).unwrap();
        assert!(check_if_all_cpus_allowed().unwrap())
    }

    #[test]
    fn test_check_all_cpu_allowed_not_all_allowed() {
        let cpu_count = get_num_cpus().unwrap();
        if cpu_count == 1 {
            // Can't really run this test on single CPU.
            return;
        }
        let mut cpu_set = CpuSet::new();
        cpu_set.set(0).unwrap();
        for i in 1..cpu_count {
            cpu_set.unset(i).unwrap();
        }
        sched_setaffinity(getpid(), &cpu_set).unwrap();
        assert!(!check_if_all_cpus_allowed().unwrap());
    }
}
