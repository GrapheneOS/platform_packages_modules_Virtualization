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

//! Encapsulates logic around vm_profile.json files.
//!
//! VM profile provides a simple way to encapsulate a mapping from a "VM type" to the resources VMs
//! of such type should use. Such encapsulation allows vendors and OEMs to override the default
//! configuration on their devices. A VM profile is basically a mapping from a free form ascii
//! string (name of the profile) to a set of the configuration options it defines. For now only
//! scheduling profile is supported.
//!
//! Order in which vm_profile.json files take precedent.
//! An order in which the vm_profiles.json files are scanned is defined like this:
//!     * /apex/com.android.virt/etc/vm_profiles.json
//!     * /system/etc/avf/vm_profiles.json
//!     * /system_ext/etc/avf/vm_profiles.json
//!     * /product/etc/avf/vm_profiles.json
//!     * /vendor/etc/avf/vm_profiles.json
//! If same profile is defined in the multiple files, the last file scanned in the ordered above
//! will take precedent. This provides an easy way for the vendors to override the profile based on
//! the performance characteristics of the HW.
//!
//! Scheduling profile.
//! Currently the following scheduling-related properties can be specified in a vm_profile:
//!     * CPU topology of the VM. Which is one of the following options:
//!         * explicitly set number of vCPUs;
//!         * match the CPU topology of the host.
//!     * Whether VM uses virtcpufreq feature (only supported if CPU topology matches host).
//!
//! The VM profile can be specified in the VirtualMachineAppConfig and VirtualMachineRawConfig, and
//! will take precedence over the scheduling configuration defined in the cpuOptions.
//! When using the /apex/com.android.virt/bin/vm cli the VM profile can be specified via --profile
//! arg.

// TODO(ioffe): make non-public
pub mod cpu_utils;

use crate::cpu_utils::{check_if_all_cpus_allowed, get_num_cpus};
use anyhow::{Context, Result, ensure};
use indexmap::IndexMap;
use log::{info, warn};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::File;
use std::ops::Deref;
use std::path::Path;

const VIRT_APEX_VM_PROFILES_JSON_PATH: &str = "/apex/com.android.virt/etc/vm_profiles.json";
const SYSTEM_VM_PROFILES_JSON_PATH: &str = "/system/etc/avf/vm_profiles.json";
const SYSTEM_EXT_VM_PROFILES_JSON_PATH: &str = "/system_ext/etc/avf/vm_profiles.json";
const PRODUCT_VM_PROFILES_JSON_PATH: &str = "/product/etc/avf/vm_profiles.json";
const VENDOR_VM_PROFILES_JSON_PATH: &str = "/vendor/etc/avf/vm_profiles.json";

/// Returns list of the locations for the vm_profile.json files.
pub fn get_vm_profiles_paths() -> Vec<&'static Path> {
    vec![
        Path::new(VIRT_APEX_VM_PROFILES_JSON_PATH),
        Path::new(SYSTEM_VM_PROFILES_JSON_PATH),
        Path::new(SYSTEM_EXT_VM_PROFILES_JSON_PATH),
        Path::new(PRODUCT_VM_PROFILES_JSON_PATH),
        Path::new(VENDOR_VM_PROFILES_JSON_PATH),
    ]
}

/// Represents a set of physical CPUs.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct CpuSet(Vec<usize>);

impl CpuSet {
    fn validate(&self, num_phys_cpus: usize) -> Result<()> {
        let n = self.0.len();
        for i in 0..n {
            let cpu = self.0[i];
            ensure!(cpu < num_phys_cpus, "invalid CPU {cpu} at position {i}");
            for j in 0..i {
                ensure!(cpu != self.0[j], "duplicate CPU {cpu} at positions {i} and {j}");
            }
        }
        Ok(())
    }
}

impl<const N: usize> From<[usize; N]> for CpuSet {
    fn from(arr: [usize; N]) -> Self {
        Self(Vec::from(arr))
    }
}

impl CpuSet {
    /// Converts the cpu set into comma separate string that can be parsed by crosvm CLI.
    pub fn to_crosvm_arg_string(&self) -> String {
        self.0.iter().map(|c| c.to_string()).collect::<Vec<String>>().join(",")
    }
}

/// Configures physical CPUs each vCPU can run on.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct VCpuAffinityConfig {
    /// Configures cpu set for each of the vCPU. Keys of the map are numbers of vCPUs.
    /// If vCPU is omitted, then it will be scheduled on any available physical CPU.
    pub vcpus: BTreeMap<usize, CpuSet>,
}

impl<const N: usize> From<[(usize, CpuSet); N]> for VCpuAffinityConfig {
    fn from(arr: [(usize, CpuSet); N]) -> Self {
        Self { vcpus: BTreeMap::from(arr) }
    }
}

impl VCpuAffinityConfig {
    /// Converts the vcpu affinity config into a string that can be used in --cpu-affinity arg of
    /// crosvm CLI.
    pub fn to_crosvm_arg_string(&self) -> String {
        self.vcpus
            .iter()
            .map(|(cpu, cpu_set)| format!("{cpu}={}", cpu_set.to_crosvm_arg_string()))
            .collect::<Vec<String>>()
            .join(":")
    }
}

/// Explicit CPU topology configuration of a VM.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct VCpuTopologyConfig {
    /// Number of vCPUs the VM should have.
    pub num_cpus: usize,
    /// Configures physical CPUs each vCPU can run on.
    pub vcpu_affinity: Option<VCpuAffinityConfig>,
}

impl VCpuTopologyConfig {
    fn validate(&self) -> Result<()> {
        let Some(vcpu_affinity) = &self.vcpu_affinity else {
            return Ok(());
        };
        let num_phys_cpus = get_num_cpus().context("failed to get number of physical CPUs")?;
        for (vcpu, cpu_set) in &vcpu_affinity.vcpus {
            cpu_set
                .validate(num_phys_cpus)
                .with_context(|| format!("invalid cpu set for vCPU {vcpu}"))?;
        }
        Ok(())
    }
}

impl Default for VCpuTopologyConfig {
    fn default() -> VCpuTopologyConfig {
        VCpuTopologyConfig { num_cpus: 1, vcpu_affinity: None }
    }
}

/// Represent a CPU topology of a scheduling part of a VM profile.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum CpuTopology {
    /// Number of vCPUs the VM will have.
    VCpuTopology(VCpuTopologyConfig),
    /// VM vCPU topology should match the CPU topology of the host. If set to true then `num_cpus`
    /// must not be set.
    MatchHost,
}

impl Default for CpuTopology {
    fn default() -> CpuTopology {
        CpuTopology::VCpuTopology(Default::default())
    }
}

/// Represent a scheduling part of a VM profile.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct VmSchedProfile {
    /// CPU topology of this VM profile.
    pub cpu_topology: CpuTopology,
    /// Whether VM uses virtcpufreq feature. Only supported if cpu_topology="match_host".
    pub use_virtfreq: bool,
    /// Whether UClamp boosting (`--boost-uclamp`) is enabled for the VM.
    #[serde(default)]
    pub boost_uclamp: bool,
}

impl VmSchedProfile {
    fn validate(&self) -> Result<()> {
        if self.use_virtfreq {
            ensure!(
                self.cpu_topology == CpuTopology::MatchHost,
                "use_virtfreq requires cpu_topology.match_host"
            );
        }
        match &self.cpu_topology {
            CpuTopology::VCpuTopology(config) => config.validate(),
            CpuTopology::MatchHost => Ok(()),
        }
    }

    /// Computes the actual scheduling profile based on the CPU affinity of the calling process.
    pub fn compute_actual_sched_profile(&self) -> Result<VmSchedProfile> {
        match self.cpu_topology {
            CpuTopology::MatchHost => {
                if check_if_all_cpus_allowed()? {
                    Ok(self.clone())
                } else {
                    warn!(
                        "not all CPUs are allowed, falling back to VCpuTopology with num_cpus: `nr_cpus`"
                    );
                    Ok(VmSchedProfile {
                        cpu_topology: CpuTopology::VCpuTopology(VCpuTopologyConfig {
                            num_cpus: get_num_cpus().context("failed to get CPU count")?,
                            vcpu_affinity: None,
                        }),
                        use_virtfreq: false,
                        boost_uclamp: self.boost_uclamp,
                    })
                }
            }
            CpuTopology::VCpuTopology(_) => Ok(self.clone()),
        }
    }

    /// Returns number of vCPUs a VM with given scheduling profile will have.
    #[allow(dead_code)]
    pub fn get_num_vcpus(&self) -> Result<usize> {
        match &self.cpu_topology {
            CpuTopology::MatchHost => get_num_cpus(),
            CpuTopology::VCpuTopology(vcpu_topology) => Ok(vcpu_topology.num_cpus),
        }
    }
}

/// Represents a VM profile.
#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct VmProfile {
    /// Name of this VM profile.
    pub name: String,
    /// Scheduling part of this VM profile.
    pub sched: VmSchedProfile,
}

impl VmProfile {
    fn validate(&self) -> Result<()> {
        ensure!(!self.name.is_empty(), "name can't be empty");
        self.sched.validate()
    }
}

/// Represents a list of VM profiles collected from different locations.
#[derive(Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct VmProfiles(Vec<VmProfile>);

impl Deref for VmProfiles {
    type Target = Vec<VmProfile>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl VmProfiles {
    /// Builds a `VmProfiles` object from the list of the paths to the vm_profiles.json files.
    /// If several different vm_profiles.json have vm profiles with the same name defined, then the
    /// last one in the `vm_profile_file_paths` wins.
    /// Non-existent files are skipped.
    pub fn build_profiles(vm_profile_file_paths: Vec<&Path>) -> Result<Self> {
        let mut merged_profiles = IndexMap::new();
        for path in &vm_profile_file_paths {
            let vm_profiles = VmProfiles::parse(path)?;
            for vm_profile in vm_profiles.0 {
                if let Some(old) = merged_profiles.insert(vm_profile.clone().name, vm_profile) {
                    info!("overriding vm_profile {} with value from {path:?}", old.name);
                }
            }
        }
        Ok(VmProfiles(merged_profiles.into_values().collect()))
    }

    /// Returns a VmProfile with given name, or None if there is no profile with such name.
    pub fn get(&self, name: &str) -> Option<&VmProfile> {
        self.0.iter().find(|p| p.name == *name)
    }

    fn parse(path: &Path) -> Result<VmProfiles> {
        let file = match File::open(path) {
            Ok(file) => file,
            Err(e) => {
                return match e.kind() {
                    std::io::ErrorKind::NotFound => Ok(VmProfiles(Vec::new())),
                    _ => Err(e.into()),
                };
            }
        };
        let vm_profiles: VmProfiles = serde_json::from_reader(file)?;
        for vm_profile in &*vm_profiles {
            vm_profile
                .validate()
                .with_context(|| format!("invalid vm_profile {} in {path:?}", vm_profile.name))?
        }
        Ok(vm_profiles)
    }
}

#[cfg(test)]
#[allow(clippy::needless_update)]
mod tests {
    use super::*;
    use nix::sched::{CpuSet as NixCpuSet, sched_setaffinity};
    use nix::unistd::getpid;
    use std::path::PathBuf;
    use tempfile::NamedTempFile;

    #[test]
    fn test_cpu_set_from() {
        assert_eq!(CpuSet::from([3, 5, 7]), CpuSet(vec![3, 5, 7]));
    }

    #[test]
    fn test_vcpu_affinity_config_from() {
        assert_eq!(
            VCpuAffinityConfig::from([(0, CpuSet::from([3, 5])), (1, CpuSet::from([0, 1]))]),
            VCpuAffinityConfig {
                vcpus: BTreeMap::from([(0, CpuSet(vec![3, 5])), (1, CpuSet(vec![0, 1]))])
            }
        );
    }

    #[test]
    fn test_to_crosvm_arg_cpu_set() {
        let cpu_set = CpuSet(vec![1, 2, 5]);
        assert_eq!("1,2,5", cpu_set.to_crosvm_arg_string());
    }

    #[test]
    fn test_to_crosvm_arg_string_per_vcpu_affinity() {
        let vcpu_affinity = VCpuAffinityConfig {
            vcpus: BTreeMap::from([
                (0, CpuSet(vec![1, 2])),
                (1, CpuSet(vec![3, 4])),
                (2, CpuSet(vec![2, 3, 5])),
            ]),
        };
        assert_eq!("0=1,2:1=3,4:2=2,3,5", vcpu_affinity.to_crosvm_arg_string());
    }

    #[test]
    fn test_cpu_set_validate_valid() -> Result<()> {
        let cpu_set = CpuSet(vec![0, 3, 5]);
        cpu_set.validate(7)
    }

    #[test]
    fn test_cpu_set_validate_invalid_cpu() -> Result<()> {
        let cpu_set = CpuSet(vec![0, 5, 8]);
        assert!(cpu_set.validate(6).is_err());
        Ok(())
    }

    #[test]
    fn test_cpu_set_validate_duplicate_cpu() -> Result<()> {
        let cpu_set = CpuSet(vec![0, 5, 3, 2, 5]);
        assert!(cpu_set.validate(6).is_err());
        Ok(())
    }

    #[test]
    fn test_vm_sched_profile_validate_valid_match_host() -> Result<()> {
        let valid = VmSchedProfile {
            cpu_topology: CpuTopology::MatchHost,
            use_virtfreq: true,
            ..Default::default()
        };
        valid.validate()
    }

    #[test]
    fn test_vm_sched_profile_validate_valid_num_cpus_no_affinity() -> Result<()> {
        let valid = VmSchedProfile {
            cpu_topology: CpuTopology::VCpuTopology(VCpuTopologyConfig {
                num_cpus: 3,
                vcpu_affinity: None,
            }),
            use_virtfreq: false,
            ..Default::default()
        };
        valid.validate()
    }

    #[test]
    fn test_vm_sched_profile_validate_invalid_num_cpus_with_virtfreq() -> Result<()> {
        let invalid = VmSchedProfile {
            cpu_topology: CpuTopology::VCpuTopology(VCpuTopologyConfig {
                num_cpus: 3,
                vcpu_affinity: None,
            }),
            use_virtfreq: true,
            ..Default::default()
        };
        assert!(invalid.validate().is_err());
        Ok(())
    }

    #[test]
    fn test_vm_sched_profile_validate_valid_num_cpus_per_vcpu_affinity() -> Result<()> {
        let vcpu_affinity = VCpuAffinityConfig {
            vcpus: BTreeMap::from([(0, CpuSet(vec![0])), (2, CpuSet(vec![0]))]),
        };
        let valid = VmSchedProfile {
            cpu_topology: CpuTopology::VCpuTopology(VCpuTopologyConfig {
                num_cpus: 3,
                vcpu_affinity: Some(vcpu_affinity),
            }),
            use_virtfreq: false,
            ..Default::default()
        };
        valid.validate()
    }

    #[test]
    fn test_vm_sched_profile_validate_invalid_per_vcpu_affinity_invalid_cpuset() -> Result<()> {
        // Should be safe to assume that we won't have devices with 17240 CPUs for a while.
        let vcpu_affinity = VCpuAffinityConfig {
            vcpus: BTreeMap::from([
                (0, CpuSet(vec![0])),
                (1, CpuSet(vec![1])),
                (2, CpuSet(vec![0, 5, 17239])),
            ]),
        };
        let valid = VmSchedProfile {
            cpu_topology: CpuTopology::VCpuTopology(VCpuTopologyConfig {
                num_cpus: 3,
                vcpu_affinity: Some(vcpu_affinity),
            }),
            use_virtfreq: false,
            ..Default::default()
        };
        assert!(valid.validate().is_err());
        Ok(())
    }

    fn write_vm_profiles(vm_profiles: Vec<VmProfile>) -> Result<NamedTempFile> {
        let tmpfile = NamedTempFile::new()?;
        std::fs::write(&tmpfile, serde_json::to_string(&vm_profiles)?)?;
        Ok(tmpfile)
    }

    #[test]
    fn test_build_vm_profiles() -> Result<()> {
        let vm_profiles1 = write_vm_profiles(vec![
            VmProfile {
                name: "first".to_string(),
                sched: VmSchedProfile {
                    cpu_topology: CpuTopology::VCpuTopology(VCpuTopologyConfig {
                        num_cpus: 3,
                        vcpu_affinity: None,
                        ..Default::default()
                    }),
                    use_virtfreq: false,
                    ..Default::default()
                },
            },
            VmProfile {
                name: "overridden".to_string(),
                sched: VmSchedProfile {
                    cpu_topology: CpuTopology::MatchHost,
                    use_virtfreq: true,
                    ..Default::default()
                },
                ..Default::default()
            },
        ])?;
        let vm_profiles2 = write_vm_profiles(vec![
            VmProfile {
                name: "overridden".to_string(),
                sched: VmSchedProfile {
                    cpu_topology: CpuTopology::MatchHost,
                    use_virtfreq: false,
                    ..Default::default()
                },
                ..Default::default()
            },
            VmProfile {
                name: "second".to_string(),
                sched: VmSchedProfile {
                    cpu_topology: CpuTopology::MatchHost,
                    use_virtfreq: true,
                    ..Default::default()
                },
                ..Default::default()
            },
        ])?;

        let vm_profiles3 = write_vm_profiles(vec![VmProfile {
            name: "per_vcpu_affinity".to_string(),
            sched: VmSchedProfile {
                cpu_topology: CpuTopology::VCpuTopology(VCpuTopologyConfig {
                    num_cpus: 2,
                    vcpu_affinity: Some(VCpuAffinityConfig::from([
                        (0, CpuSet(vec![0])),
                        (1, CpuSet(vec![1])),
                    ])),
                    ..Default::default()
                }),
                use_virtfreq: false,
                ..Default::default()
            },
        }])?;

        let paths = vec![
            vm_profiles1.path(),
            Path::new("/data/local/tmp/does/not/exist"),
            vm_profiles2.path(),
            vm_profiles3.path(),
        ];
        let vm_profiles = VmProfiles::build_profiles(paths)?;
        assert_eq!(
            vm_profiles,
            VmProfiles(vec![
                VmProfile {
                    name: "first".to_string(),
                    sched: VmSchedProfile {
                        cpu_topology: CpuTopology::VCpuTopology(VCpuTopologyConfig {
                            num_cpus: 3,
                            vcpu_affinity: None,
                            ..Default::default()
                        }),
                        use_virtfreq: false,
                        ..Default::default()
                    },
                },
                VmProfile {
                    name: "overridden".to_string(),
                    sched: VmSchedProfile {
                        cpu_topology: CpuTopology::MatchHost,
                        use_virtfreq: false,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                VmProfile {
                    name: "second".to_string(),
                    sched: VmSchedProfile {
                        cpu_topology: CpuTopology::MatchHost,
                        use_virtfreq: true,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                VmProfile {
                    name: "per_vcpu_affinity".to_string(),
                    sched: VmSchedProfile {
                        cpu_topology: CpuTopology::VCpuTopology(VCpuTopologyConfig {
                            num_cpus: 2,
                            vcpu_affinity: Some(VCpuAffinityConfig::from([
                                (0, CpuSet(vec![0])),
                                (1, CpuSet(vec![1])),
                            ])),
                            ..Default::default()
                        }),
                        use_virtfreq: false,
                        ..Default::default()
                    },
                },
            ])
        );
        Ok(())
    }

    #[test]
    fn test_vm_profiles_get() {
        let vm_profiles = VmProfiles(vec![
            VmProfile {
                name: "foo".to_string(),
                sched: VmSchedProfile {
                    cpu_topology: CpuTopology::MatchHost,
                    use_virtfreq: true,
                    ..Default::default()
                },
                ..Default::default()
            },
            VmProfile {
                name: "bar".to_string(),
                sched: VmSchedProfile {
                    cpu_topology: CpuTopology::VCpuTopology(VCpuTopologyConfig {
                        num_cpus: 5,
                        vcpu_affinity: None,
                        ..Default::default()
                    }),
                    use_virtfreq: false,
                    ..Default::default()
                },
            },
        ]);

        assert_eq!(
            *vm_profiles.get("bar").unwrap(),
            VmProfile {
                name: "bar".to_string(),
                sched: VmSchedProfile {
                    cpu_topology: CpuTopology::VCpuTopology(VCpuTopologyConfig {
                        num_cpus: 5,
                        vcpu_affinity: None,
                        ..Default::default()
                    }),
                    use_virtfreq: false,
                    ..Default::default()
                },
            }
        );
        assert_eq!(vm_profiles.get("baz"), None);
        assert_eq!(
            *vm_profiles.get("foo").unwrap(),
            VmProfile {
                name: "foo".to_string(),
                sched: VmSchedProfile {
                    cpu_topology: CpuTopology::MatchHost,
                    use_virtfreq: true,
                    ..Default::default()
                },
                ..Default::default()
            }
        );
    }

    #[test]
    fn test_compute_actual_shed_profile_num_cpus() -> Result<()> {
        let sched_config = VmSchedProfile {
            cpu_topology: CpuTopology::VCpuTopology(VCpuTopologyConfig {
                num_cpus: 7,
                vcpu_affinity: None,
            }),
            use_virtfreq: false,
            ..Default::default()
        };
        assert_eq!(sched_config.compute_actual_sched_profile()?, sched_config);
        Ok(())
    }

    #[test]
    fn test_compute_actual_shed_profile_match_host_all_cpus_allowed() -> Result<()> {
        let cpu_count = get_num_cpus().unwrap();
        let mut cpu_set = NixCpuSet::new();
        for i in 0..cpu_count {
            cpu_set.set(i)?;
        }
        sched_setaffinity(getpid(), &cpu_set)?;
        let sched_config = VmSchedProfile {
            cpu_topology: CpuTopology::MatchHost,
            use_virtfreq: true,
            ..Default::default()
        };
        assert_eq!(sched_config.compute_actual_sched_profile()?, sched_config);
        Ok(())
    }

    #[test]
    fn test_compute_actual_shed_profile_match_host_not_all_cpus_allowed() -> Result<()> {
        let cpu_count = get_num_cpus().unwrap();
        if cpu_count == 1 {
            // Can't really run this test on single CPU.
            return Ok(());
        }

        let mut cpu_set = NixCpuSet::new();
        cpu_set.set(0)?;
        for i in 1..cpu_count {
            cpu_set.unset(i)?;
        }
        sched_setaffinity(getpid(), &cpu_set)?;
        let sched_config = VmSchedProfile {
            cpu_topology: CpuTopology::MatchHost,
            use_virtfreq: true,
            ..Default::default()
        };
        assert_eq!(
            sched_config.compute_actual_sched_profile()?,
            VmSchedProfile {
                cpu_topology: CpuTopology::VCpuTopology(VCpuTopologyConfig {
                    num_cpus: cpu_count,
                    vcpu_affinity: None,
                    ..Default::default()
                }),
                use_virtfreq: false,
                ..Default::default()
            }
        );
        Ok(())
    }

    #[test]
    fn test_get_num_vcpus_cpu_topology_num_cpus() -> Result<()> {
        let sched_config = VmSchedProfile {
            cpu_topology: CpuTopology::VCpuTopology(VCpuTopologyConfig {
                num_cpus: 5,
                vcpu_affinity: None,
                ..Default::default()
            }),
            use_virtfreq: false,
            ..Default::default()
        };
        assert_eq!(5, sched_config.get_num_vcpus()?);
        Ok(())
    }

    #[test]
    fn test_get_num_vcpus_cpu_topology_match_host() -> Result<()> {
        let sched_config = VmSchedProfile {
            cpu_topology: CpuTopology::MatchHost,
            use_virtfreq: false,
            ..Default::default()
        };
        assert_eq!(get_num_cpus()?, sched_config.get_num_vcpus()?);
        Ok(())
    }

    #[test]
    fn test_can_parse_vm_profiles_files() -> Result<()> {
        for path in get_vm_profiles_paths() {
            VmProfiles::parse(path)?;
        }
        Ok(())
    }

    // This test ensures that profiles for system VMs (e.g. compos) are defined.
    #[test]
    fn test_system_vm_profiles_are_defined() -> Result<()> {
        let vm_profiles = VmProfiles::build_profiles(get_vm_profiles_paths())?;

        let expected_profiles = vec![
            // Following 2 profiles are used by the CompOS VMs.
            "CompOS_Compile",
            "CompOs_Verify",
            // Used in the MicrodroidTestApp.CTS
            "TestProfile1",
        ];
        for profile in &expected_profiles {
            assert!(vm_profiles.get(profile).is_some(), "{profile} profile is missing");
        }
        Ok(())
    }

    // Ensure that default vm_profile is backwards compatible. If you are adding new field, the make
    // sure they have a reasonable default value. If you are changing one of the existing fields,
    // then you are most likely doing something wrong...
    #[test]
    fn test_default_profile() {
        assert_eq!(
            VmProfile::default(),
            VmProfile {
                name: "".to_string(),
                sched: VmSchedProfile {
                    cpu_topology: CpuTopology::VCpuTopology(VCpuTopologyConfig {
                        num_cpus: 1,
                        vcpu_affinity: None,
                    }),
                    use_virtfreq: false,
                    ..Default::default()
                }
            }
        );
    }

    /// This test ensures that changes to the vm_profiles.json schema are implemented in a backwards
    /// compatible way.
    #[test]
    fn test_vm_profiles_are_backwards_compatible() -> Result<()> {
        let mut golden_profiles_paths = std::fs::read_dir("testdata/golden")
            .context("failed to read_dir testdata/golden")?
            .map(|res| res.map(|entry| entry.path()).unwrap())
            .collect::<Vec<PathBuf>>();
        // Ensure consistent scanning of the collected vm_profiles.json files.
        golden_profiles_paths.sort();

        let vm_profiles = VmProfiles::build_profiles(
            golden_profiles_paths.iter().map(|p| p.as_path()).collect::<Vec<&Path>>(),
        )?;

        assert_eq!(
            vm_profiles.0,
            vec![
                VmProfile {
                    name: "V1_just_cpus".to_string(),
                    sched: VmSchedProfile {
                        cpu_topology: CpuTopology::VCpuTopology(VCpuTopologyConfig {
                            num_cpus: 7,
                            vcpu_affinity: None,
                            ..Default::default()
                        }),
                        use_virtfreq: false,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                VmProfile {
                    name: "V1_MatchHost".to_string(),
                    sched: VmSchedProfile {
                        cpu_topology: CpuTopology::MatchHost,
                        use_virtfreq: false,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                VmProfile {
                    name: "V1_VirtFreq".to_string(),
                    sched: VmSchedProfile {
                        cpu_topology: CpuTopology::MatchHost,
                        use_virtfreq: true,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                VmProfile {
                    name: "V1_vcpu_affinity".to_string(),
                    sched: VmSchedProfile {
                        cpu_topology: CpuTopology::VCpuTopology(VCpuTopologyConfig {
                            num_cpus: 5,
                            vcpu_affinity: Some(VCpuAffinityConfig::from([
                                (0, CpuSet::from([0, 1])),
                                (1, CpuSet::from([1])),
                                (3, CpuSet::from([0, 1, 2, 3])),
                                (4, CpuSet::from([3, 4]))
                            ])),
                            ..Default::default()
                        }),
                        use_virtfreq: false,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                VmProfile {
                    name: "V1_BoostUclamp".to_string(),
                    sched: VmSchedProfile {
                        cpu_topology: CpuTopology::MatchHost,
                        use_virtfreq: false,
                        boost_uclamp: true,
                        ..Default::default()
                    },
                    ..Default::default()
                }
            ]
        );
        Ok(())
    }
}
