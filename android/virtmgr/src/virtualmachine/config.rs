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

//! VM configurations and creation parsing logic.

use crate::aidl as aidl_iface;
use crate::crosvm::SharedPathConfig;
use crate::debug_config::DebugConfig;
use crate::payload::{
    add_microdroid_payload_images, add_microdroid_system_images, add_microdroid_vendor_image,
};
use crate::virtualization_service::{
    check_use_relaxed_microdroid_rollback_protection, find_partition, CallingPartition,
};
use crate::virtualmachine::{check_no_additional_tenants, clone_file, MICRODROID_OS_NAME};
use anyhow::{anyhow, bail, ensure, Context, Result};
use binder::{self, ParcelFileDescriptor, Status};
use glob::glob;
use log::error;
use microdroid_payload_config::{ApexConfig, ApkConfig, Task, TaskType, VmPayloadConfig};
use serde::Deserialize;
use std::collections::{HashMap, HashSet};
use std::convert::TryInto;
use std::fs;
use std::fs::File;
use std::iter;
use std::ops::Range;
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use vbmeta::VbMetaImage;
use vmconfig::VmConfig;
use zip::ZipArchive;

static EARLY_VMS_CACHE: LazyLock<Mutex<HashMap<CallingPartition, Vec<EarlyVm>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

pub(crate) static COMBINED_VM_PROFILES: LazyLock<crate::vm_profiles::VmProfiles> =
    LazyLock::new(build_combined_vm_profiles);

// KEEP IN SYNC WITH early_vms.xsd
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct EarlyVm {
    pub(crate) name: String,
    pub(crate) cid: i32,
    pub(crate) path: String,
}

#[derive(Debug, Default, Deserialize)]
struct EarlyVms {
    early_vm: Vec<EarlyVm>,
}

/// Returns whether a VM config represents a "custom" virtual machine, which requires the
/// USE_CUSTOM_VIRTUAL_MACHINE.
pub fn is_custom_config(config: &aidl_iface::VirtualMachineConfig) -> bool {
    match config {
        aidl_iface::VirtualMachineConfig::RawConfig(_) => true,
        aidl_iface::VirtualMachineConfig::AppConfig(config) => {
            if config.customConfig.is_some() {
                true
            } else {
                (match &config.payload {
                    aidl_iface::Payload::ConfigPath(_) => true,
                    aidl_iface::Payload::PayloadConfig(payload_config) => {
                        !payload_config.extraApks.is_empty()
                    }
                }) || config.osName != MICRODROID_OS_NAME
            }
        }
    }
}

pub(crate) fn extract_vendor_hashtree_digest(
    config: &aidl_iface::VirtualMachineConfig,
) -> Result<Option<Vec<u8>>> {
    let aidl_iface::VirtualMachineConfig::AppConfig(config) = config else {
        return Ok(None);
    };
    let Some(custom_config) = &config.customConfig else {
        return Ok(None);
    };
    let Some(file) = custom_config.vendorImage.as_ref() else {
        return Ok(None);
    };

    let file = clone_file(file)?;
    let size =
        file.metadata().context("Failed to get metadata from microdroid vendor image")?.len();
    let vbmeta = VbMetaImage::verify_reader_region(&file, 0, size)
        .context("Failed to get vbmeta from microdroid-vendor.img")?;

    for descriptor in vbmeta.descriptors()?.iter() {
        if let vbmeta::Descriptor::Hashtree(_) = descriptor {
            let root_digest = hex::encode(descriptor.to_hashtree()?.root_digest());
            return Ok(Some(root_digest.as_bytes().to_vec()));
        }
    }
    Err(anyhow!("No hashtree digest is extracted from microdroid vendor image"))
}

pub(crate) fn assemble_shared_paths(
    shared_paths: &[aidl_iface::SharedPath],
    temporary_directory: &Path,
) -> Result<Vec<SharedPathConfig>, Status> {
    if shared_paths.is_empty() {
        return Ok(Vec::new());
    }

    shared_paths
        .iter()
        .map(|path| {
            Ok(SharedPathConfig {
                path: path.sharedPath.clone(),
                host_uid: path.hostUid,
                host_gid: path.hostGid,
                guest_uid: path.guestUid,
                guest_gid: path.guestGid,
                mask: path.mask,
                tag: path.tag.clone(),
                socket_path: temporary_directory
                    .join(&path.socketPath)
                    .to_string_lossy()
                    .to_string(),
            })
        })
        .collect()
}

pub(crate) fn append_kernel_param(
    param: &str,
    vm_config: &mut aidl_iface::VirtualMachineRawConfig,
) {
    if let Some(ref mut params) = vm_config.params {
        params.push(' ');
        params.push_str(param)
    } else {
        vm_config.params = Some(param.to_owned())
    }
}

pub(crate) fn extract_os_name_from_config_path(config: &Path) -> Option<String> {
    if config.extension()?.to_str()? != "json" {
        return None;
    }
    Some(config.with_extension("").file_name()?.to_str()?.to_owned())
}

pub(crate) fn extract_os_names_from_configs(config_glob_pattern: &str) -> Result<HashSet<String>> {
    let configs = glob(config_glob_pattern)?.collect::<Result<Vec<_>, _>>()?;
    let os_names =
        configs.iter().filter_map(|x| extract_os_name_from_config_path(x)).collect::<HashSet<_>>();
    Ok(os_names)
}

pub fn get_supported_os_names() -> Result<HashSet<String>> {
    if !cfg!(vendor_modules) {
        return Ok(iter::once(MICRODROID_OS_NAME.to_owned()).collect());
    }
    extract_os_names_from_configs("/apex/com.android.virt/etc/microdroid*.json")
}

pub fn build_combined_vm_profiles() -> crate::vm_profiles::VmProfiles {
    if !cfg!(vm_profiles) {
        return Default::default();
    }
    match crate::vm_profiles::VmProfiles::build_profiles(crate::vm_profiles::get_vm_profiles_paths())
    {
        Ok(vm_profiles) => vm_profiles,
        Err(e) => {
            error!("Failed to build combined vm profiles: {e:#?}");
            Default::default()
        }
    }
}

fn is_valid_os(os_name: &str) -> bool {
    crate::virtualmachine::SUPPORTED_OS_NAMES.contains(os_name)
}

impl EarlyVm {
    pub(crate) fn check_exe_paths_match<P: AsRef<Path>>(
        &self,
        calling_exe_path: P,
    ) -> binder::Result<()> {
        let actual_path = calling_exe_path.as_ref();
        if Path::new(&self.path)
            == Path::new("/").join(actual_path.strip_prefix("/system").unwrap_or(actual_path))
        {
            return Ok(());
        }
        Err(Status::new_service_specific_error_str(
            -1,
            Some(format!(
                "Early VM '{}' executable paths do not match. Expected: {}. Found: {:?}.",
                self.name,
                self.path,
                actual_path.display()
            )),
        ))
    }
}

pub(crate) fn find_early_vm<'a>(early_vms: &'a [EarlyVm], name: &str) -> Result<&'a EarlyVm> {
    let mut found_vm: Option<&EarlyVm> = None;
    for early_vm in early_vms {
        if early_vm.name != name {
            continue;
        }
        if found_vm.is_some() {
            bail!("Multiple VMs named '{name}' are found");
        }
        found_vm = Some(early_vm);
    }
    found_vm.ok_or_else(|| anyhow!("Can't find a VM named '{name}'"))
}

pub(crate) fn find_early_vm_for_partition(
    partition: CallingPartition,
    name: &str,
) -> Result<EarlyVm> {
    let early_vms = get_early_vms_in_partition(partition)
        .with_context(|| format!("Failed to get early VMs from {partition}"))?;
    Ok(find_early_vm(&early_vms, name)
        .with_context(|| format!("Failed to find early VM '{name}' in {partition}"))?
        .clone())
}

fn range_for_partition(partition: CallingPartition) -> Range<crate::virtualmachine::Cid> {
    match partition {
        CallingPartition::System => 100..200,
        CallingPartition::SystemExt | CallingPartition::Product => 200..300,
        CallingPartition::Vendor | CallingPartition::Odm => 300..400,
        CallingPartition::Unknown => 0..0,
    }
}

pub(crate) fn get_early_vms_in_path(xml_path: &Path) -> Result<Vec<EarlyVm>> {
    if !xml_path.exists() {
        bail!("{} doesn't exist", xml_path.display());
    }
    let xml =
        fs::read(xml_path).with_context(|| format!("Failed to read {}", xml_path.display()))?;
    let xml = String::from_utf8(xml)
        .with_context(|| format!("{} is not a valid UTF-8 file", xml_path.display()))?;
    let early_vms: EarlyVms = serde_xml_rs::from_str(&xml)
        .with_context(|| format!("Can't parse {}", xml_path.display()))?;
    Ok(early_vms.early_vm)
}

pub(crate) fn validate_cid_range(
    early_vms: &[EarlyVm],
    cid_range: &Range<crate::virtualmachine::Cid>,
) -> Result<()> {
    for early_vm in early_vms {
        let cid = early_vm
            .cid
            .try_into()
            .with_context(|| format!("VM '{}' uses Invalid CID {}", early_vm.name, early_vm.cid))?;
        ensure!(
            cid_range.contains(&cid),
            "VM '{}' uses CID {cid} which is out of range. Available CIDs: {cid_range:?}",
            early_vm.name
        );
    }
    Ok(())
}

fn get_early_vms_in_partition(partition: CallingPartition) -> Result<Vec<EarlyVm>> {
    let mut cache = EARLY_VMS_CACHE.lock().unwrap();
    if let Some(result) = cache.get(&partition) {
        let res = <Vec<EarlyVm> as Clone>::clone(result);
        return Ok(res);
    }
    let pattern = format!("/{partition}/etc/avf/early_vms*.xml");
    let mut early_vms = Vec::new();
    for entry in glob::glob(&pattern).with_context(|| format!("Failed to glob {}", &pattern))? {
        match entry {
            Ok(path) => early_vms.extend(get_early_vms_in_path(&path)?),
            Err(e) => error!("Error while globbing (but continuing) {}: {}", &pattern, e),
        }
    }
    validate_cid_range(&early_vms, &range_for_partition(partition))
        .with_context(|| format!("CID validation for {partition} failed"))?;
    cache.insert(partition, early_vms.clone());
    Ok(early_vms)
}

pub(crate) fn load_vm_payload_config_from_file(
    apk_file: &File,
    config_path: &str,
) -> Result<VmPayloadConfig> {
    let mut apk_zip = ZipArchive::new(apk_file)?;
    let config_file = apk_zip.by_name(config_path)?;
    Ok(serde_json::from_reader(config_file)?)
}

pub(crate) fn create_vm_payload_config(
    payload_config: &aidl_iface::VirtualMachinePayloadConfig,
) -> Result<VmPayloadConfig> {
    let payload_binary_name = &payload_config.payloadBinaryName;
    if payload_binary_name.contains('/') {
        bail!("Payload binary name must not specify a path: {payload_binary_name}");
    }

    let task = Task {
        type_: TaskType::MicrodroidLauncher,
        command: payload_binary_name.clone(),
        command_args: None,
        selinux_type: None,
    };

    let extra_apk_count = payload_config.extraApks.len();
    let extra_apks =
        (0..extra_apk_count).map(|i| ApkConfig { path: format!("extra-apk-{i}") }).collect();

    if check_use_relaxed_microdroid_rollback_protection().is_ok() {
        let apexes = vec![
            ApexConfig { name: String::from("com.android.i18n") },
            ApexConfig { name: String::from("com.android.appsearch") },
        ];
        Ok(VmPayloadConfig { task: Some(task), apexes, extra_apks, ..Default::default() })
    } else {
        Ok(VmPayloadConfig { task: Some(task), extra_apks, ..Default::default() })
    }
}

pub fn load_app_config(
    config: &aidl_iface::VirtualMachineAppConfig,
    debug_config: &DebugConfig,
    temporary_directory: &Path,
) -> Result<aidl_iface::VirtualMachineRawConfig> {
    let apk_file = clone_file(config.apk.as_ref().unwrap())?;
    let idsig_file = clone_file(config.idsig.as_ref().unwrap())?;
    let instance_file = clone_file(config.instanceImage.as_ref().unwrap())?;

    let storage_image = if let Some(file) = config.encryptedStorageImage.as_ref() {
        Some(clone_file(file)?)
    } else {
        None
    };

    let vm_payload_config;
    let extra_apk_files: Vec<_>;
    match &config.payload {
        aidl_iface::Payload::ConfigPath(config_path) => {
            vm_payload_config =
                load_vm_payload_config_from_file(&apk_file, config_path.as_str())
                    .with_context(|| format!("Couldn't read config from {config_path}"))?;
            extra_apk_files = vm_payload_config
                .extra_apks
                .iter()
                .enumerate()
                .map(|(i, apk)| {
                    File::open(PathBuf::from(&apk.path))
                        .with_context(|| format!("Failed to open extra apk #{i} {}", apk.path))
                })
                .collect::<Result<_>>()?;
        }
        aidl_iface::Payload::PayloadConfig(payload_config) => {
            vm_payload_config = create_vm_payload_config(payload_config)?;
            extra_apk_files =
                payload_config.extraApks.iter().map(clone_file).collect::<binder::Result<_>>()?;
        }
    };

    if !cfg!(advance_multitenancy) {
        check_no_additional_tenants(&vm_payload_config)?;
    }

    let payload_config_os = vm_payload_config.os.name.as_str();
    if !payload_config_os.is_empty() && payload_config_os != "microdroid" {
        bail!("'os' in payload config is deprecated");
    }

    let os_name = config.osName.as_str();
    if !is_valid_os(os_name) {
        bail!("Unknown OS \"{}\"", os_name);
    }

    let vm_config_path = PathBuf::from(format!("/apex/com.android.virt/etc/{os_name}.json"));
    let vm_config_file = File::open(vm_config_path)?;
    let mut vm_config = VmConfig::load(&vm_config_file)?.to_parcelable()?;

    if let Some(custom_config) = &config.customConfig {
        if let Some(file) = custom_config.customKernelImage.as_ref() {
            vm_config.kernel = Some(ParcelFileDescriptor::new(clone_file(file)?))
        }
        vm_config.gdbPort = custom_config.gdbPort;

        if let Some(file) = custom_config.vendorImage.as_ref() {
            add_microdroid_vendor_image(clone_file(file)?, &mut vm_config);
            append_kernel_param("androidboot.microdroid.mount_vendor=1", &mut vm_config)
        }

        vm_config.devices = aidl_iface::AssignedDevices::Devices(custom_config.devices.clone());
        vm_config.networkSupported = custom_config.networkSupported;

        for param in custom_config.extraKernelCmdlineParams.iter() {
            append_kernel_param(param, &mut vm_config);
        }

        vm_config.teeServices.clone_from(&custom_config.teeServices);

        vm_config.gdbPort = custom_config.gdbPort;
    }

    if config.autoStartAdbd && debug_config.debug_level == aidl_iface::DebugLevel::FULL {
        append_kernel_param("androidboot.microdroid.adbd.start=1", &mut vm_config);
    }

    if config.memoryMib > 0 {
        vm_config.memoryMib = config.memoryMib;
    }

    if os_name.ends_with("_16k") && cfg!(target_arch = "x86_64") {
        append_kernel_param("page_shift=14", &mut vm_config);
    }

    vm_config.name.clone_from(&config.name);
    vm_config.protectedVm = config.protectedVm;
    vm_config.cpuOptions = config.cpuOptions.clone();
    vm_config.hugePages = config.hugePages || vm_payload_config.hugepages;
    vm_config.boostUclamp = config.boostUclamp;
    vm_config.hostServices = config.hostServices.clone();
    vm_config.osName = config.osName.clone();
    vm_config.instanceId = config.instanceId;
    vm_config.ramdump = config.ramdump;
    vm_config.profileName = config.profileName.clone();

    vm_config.allowVgicItsInPvm = avf_aconfig::microdroid_pvm_gic_its();

    add_microdroid_system_images(config, instance_file, storage_image, os_name, &mut vm_config)?;

    add_microdroid_payload_images(
        config,
        debug_config,
        temporary_directory,
        apk_file,
        idsig_file,
        extra_apk_files,
        &vm_payload_config,
        &mut vm_config,
    )?;

    Ok(vm_config)
}

pub fn check_partitions_for_files(
    config: &aidl_iface::VirtualMachineRawConfig,
    calling_partition: CallingPartition,
) -> Result<()> {
    config
        .disks
        .iter()
        .flat_map(|disk| disk.partitions.iter())
        .filter_map(|partition| partition.image.as_ref())
        .try_for_each(|fd| check_partition_for_file(fd, calling_partition))?;

    config
        .disks
        .iter()
        .filter_map(|disk| disk.image.as_ref())
        .try_for_each(|fd| check_partition_for_file(fd, calling_partition))?;

    config.kernel.as_ref().map_or(Ok(()), |fd| check_partition_for_file(fd, calling_partition))?;
    config.initrd.as_ref().map_or(Ok(()), |fd| check_partition_for_file(fd, calling_partition))?;
    config
        .bootloader
        .as_ref()
        .map_or(Ok(()), |fd| check_partition_for_file(fd, calling_partition))?;

    Ok(())
}

fn check_partition_for_file(
    fd: &ParcelFileDescriptor,
    calling_partition: CallingPartition,
) -> Result<()> {
    let path = format!("/proc/self/fd/{}", fd.as_raw_fd());
    let link = fs::read_link(&path).with_context(|| format!("can't read_link {path}"))?;

    if cfg!(vendor_modules) && link == Path::new("/vendor/etc/avf/microdroid/microdroid_vendor.img")
    {
        return Ok(());
    }

    let fd_partition = find_partition(Some(&link))
        .with_context(|| format!("can't find_partition {}", link.display()))?;
    let is_fd_vendor =
        fd_partition == CallingPartition::Vendor || fd_partition == CallingPartition::Odm;
    let is_caller_vendor =
        calling_partition == CallingPartition::Vendor || calling_partition == CallingPartition::Odm;

    if is_fd_vendor != is_caller_vendor {
        bail!("{} can't be used for VM client in {calling_partition}", link.display());
    }

    Ok(())
}
