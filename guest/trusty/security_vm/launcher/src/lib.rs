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

//! Library that exposes run_vm api to launch a vm

use android_system_virtualizationservice::aidl::android::system::virtualizationservice::{
    CpuOptions::CpuOptions, CpuOptions::CpuTopology::CpuTopology,
    IVirtualizationService::IVirtualizationService, VirtualMachineConfig::VirtualMachineConfig,
    VirtualMachineRawConfig::VirtualMachineRawConfig,
};
use android_system_virtualizationservice::binder::{self, ParcelFileDescriptor, Strong};
use anyhow::{Context, Result, bail, ensure};
use hypervisor_props::is_protected_vm_supported;
use log::{info, trace, warn};
use nix::fcntl::OFlag;
use serde::Deserialize;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use vmclient::VmInstance;

const INSTANCE_ID_SIZE: usize = 64;

/// Config parameters to launch vm
#[derive(Default)]
pub struct VmConfig {
    /// Path to the trusty kernel image.
    pub kernel: PathBuf,

    /// Whether the kernel should be loaded as a bootloader
    pub load_kernel_as_bootloader: bool,

    /// Whether the VM is protected or not.
    pub protected: bool,

    /// Name of the VM
    pub name: String,

    /// Memory size of the VM in MiB
    pub memory_size_mib: i32,

    /// CPU Topology exposed to the VM <one-cpu|match-host>
    pub cpu_topology: Option<CpuTopology>,

    /// Custom VM firmware to use (test & development only)
    pub custom_pvmfw: Option<PathBuf>,

    /// tee_services to initialize
    pub tee_services: Vec<String>,

    /// Path to a file containing the VM instance ID.
    pub vm_instance_id: Option<PathBuf>,

    /// File to stream console output.
    pub console_out: Option<File>,

    /// File to stream logs.
    pub log: Option<File>,

    /// Whether to use the early virtmgr.
    pub early: bool,

    /// Whether the VM should use Secretkeeper.
    pub enable_secretkeeper: bool,

    /// Name of the scheduling profile to use for the VM.
    pub profile_name: Option<String>,
}

/// Runs the vm and returns a VmInstance if successful
pub fn run_vm(config: VmConfig) -> Result<VmInstance> {
    let service = get_service(config.early)?;

    let kernel = File::open(&config.kernel)
        .with_context(|| format!("Failed to open {:?}", &config.kernel))?;
    let kernel = ParcelFileDescriptor::new(kernel);

    // If --load-kernel-as-bootloader option is present, then load kernel as bootloader
    let (kernel, bootloader) =
        if config.load_kernel_as_bootloader { (None, Some(kernel)) } else { (Some(kernel), None) };

    let protected_vm = if is_protected_vm_supported().unwrap_or(false) {
        config.protected
    } else {
        if config.protected {
            warn!("protected VM is not supported; launch non-protected VM");
        }
        false
    };

    let custom_pvmfw = if let Some(path) = config.custom_pvmfw {
        let file = File::open(&path).with_context(|| format!("Failed to open {path:?}"))?;
        Some(ParcelFileDescriptor::new(file))
    } else {
        None
    };

    let instance_id = if let Some(path) = config.vm_instance_id.as_ref() {
        info!("Loading VM Instance ID from file: {path:?}");
        load_instance_id(path)?
    } else {
        warn!("No VM Instance ID file provided. Using default instance ID.");
        [0u8; INSTANCE_ID_SIZE]
    };

    if config.cpu_topology.is_some() && config.profile_name.is_some() {
        bail!(
            "Both cpu_topology and profile_name are specified. \
             Specify either cpu_topology or profile_name (recommended), not both."
        );
    } else if config.cpu_topology.is_none() && config.profile_name.is_none() {
        info!("Neither cpu_topology nor profile_name was specified. Defaulting to one-cpu.");
    }

    let vm_config = VirtualMachineConfig::RawConfig(VirtualMachineRawConfig {
        name: config.name.to_owned(),
        kernel,
        bootloader,
        protectedVm: protected_vm,
        customPvmfw: custom_pvmfw,
        memoryMib: config.memory_size_mib,
        swiotlbMib: 1,
        // Default to a single-CPU topology if none is specified. The default implementation
        // of `CpuOptions` yields standard AIDL defaults (e.g., false, 0, None), guaranteeing
        // that unassigned or newly added fields receive safe, predictable defaults without
        // causing unintended behavior in the service.
        // This would be overridden if profile_name is specified.
        cpuOptions: CpuOptions {
            cpuTopology: config.cpu_topology.unwrap_or(CpuTopology::CpuCount(1)),
            ..Default::default()
        },
        platformVersion: "~1.0".to_owned(),
        teeServices: config.tee_services,
        instanceId: instance_id,
        enableSecretkeeper: config.enable_secretkeeper,
        profileName: config.profile_name,
        ..Default::default()
    });

    info!("creating VM with config {:?}", &vm_config);

    let vm = VmInstance::create(
        service.as_ref(),
        &vm_config,
        // console_in, console_out, and log will be redirected to the kernel log by virtmgr
        config.console_out,
        None,
        config.log,
        None,
    )
    .context("Failed to create VM")?;
    vm.vm.start().context("Failed to start VM")?;
    info!("started VM");

    Ok(vm)
}

fn get_service(early: bool) -> Result<Strong<dyn IVirtualizationService>> {
    let virtmgr = if early {
        vmclient::VirtualizationService::new_early()
    } else {
        vmclient::VirtualizationService::new()
    }
    .context("Failed to spawn VirtualizationService")?;
    virtmgr.connect().context("Failed to connect to VirtualizationService")
}

fn load_instance_id(path: &Path) -> Result<[u8; INSTANCE_ID_SIZE]> {
    let mut file =
        File::open(path).with_context(|| format!("open VM Instance ID file: {:?}", path))?;

    let metadata = file
        .metadata()
        .with_context(|| format!("get metadata for VM Instance ID file: {:?}", path))?;

    ensure!(
        metadata.len() == INSTANCE_ID_SIZE as u64,
        "VM Instance ID file {:?} has incorrect size. Expected {}, Got {}",
        path,
        INSTANCE_ID_SIZE,
        metadata.len()
    );

    let mut buffer = [0u8; INSTANCE_ID_SIZE];
    file.read_exact(&mut buffer)
        .with_context(|| format!("read VM Instance ID file: {:?}", path))?;
    Ok(buffer)
}

/// Defines the structure of a single RPC service configuration in the JSON file.
#[derive(Deserialize, Debug)]
pub struct RpcServiceConfig {
    port: i32,
    /// Accessor name
    pub accessor_name: String,
    /// Internal rpc service name
    pub internal_rpc_service_name: String,
}

/// Parses a JSON file containing an array of RPC service configurations.
pub fn parse_rpc_service_configs(path: &Path) -> Result<Vec<RpcServiceConfig>> {
    let file =
        File::open(path).with_context(|| format!("open RPC services config at '{path:?}'"))?;
    serde_json::from_reader(file).with_context(|| format!("parse JSON from '{path:?}'"))
}

/// Creates a binder `accessor` that connects to a specific port of an RPC service
/// within the given VM instance. It then registers this accessor with the
/// Android service manager under a public name
fn register_accessor(vm: &VmInstance, config: &RpcServiceConfig) -> Result<()> {
    trace!("Registering service '{}' on port {}", &config.accessor_name, config.port);
    let accessor = vm
        .vm
        .createAccessorBinder(&config.internal_rpc_service_name, config.port)
        .with_context(|| format!("create accessor binder for '{config:?}'"))?;
    let accessor_delegator = binder::delegate_accessor(&config.internal_rpc_service_name, accessor)
        .with_context(|| format!("delegate accessor for '{}'", config.accessor_name))?;

    // TODO(b/429217397): Use a proper way to register an accessor.
    binder::add_service(&config.accessor_name, accessor_delegator)
        .with_context(|| format!("add accessor service: {}", config.accessor_name))?;
    info!("Registered service '{}' on port {}", config.accessor_name, config.port);
    Ok(())
}

/// Creates a pipe and spawns a thread to forward the VM's output to stdout.
pub fn create_log_writer(prefix: &str) -> Result<File> {
    let (reader_fd, writer_fd) =
        nix::unistd::pipe2(OFlag::O_CLOEXEC).context("Failed to create pipe for VM output")?;
    let reader = File::from(reader_fd);
    let writer = File::from(writer_fd);

    std::thread::Builder::new()
        .name(format!("vm-log-{prefix}"))
        .spawn(move || {
            let reader = BufReader::new(reader);
            for line in reader.lines() {
                let Ok(line) = line else {
                    break;
                };
                // Prefix guest logs to distinguish them from launcher logs
                info!("vm: {line}");
            }
        })
        .context("Failed to spawn VM logging thread")?;
    Ok(writer)
}

/// Parses the RpcServiceConfigs from the file and registers the accessors
pub fn register_accessors(vm: &VmInstance, config_path: &Path) -> Result<()> {
    let configs = parse_rpc_service_configs(config_path)?;
    ensure!(!configs.is_empty(), "RPC services config file at '{:?}' is empty", config_path);

    info!("Registering {} RPC service(s) from {}...", configs.len(), config_path.display());
    for config in &configs {
        register_accessor(vm, config)?;
    }
    Ok(())
}
