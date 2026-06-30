/*
 * Copyright (C) 2021 The Android Open Source Project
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

//! A tool to verify a CompOS signature. It starts a CompOS VM as part of this to retrieve the
//!  public key. The tool is intended to be run by odsign during boot.

use android_logger::LogId;
use anyhow::{Context, Result, anyhow, bail};
use binder::ProcessState;
use clap::{Parser, Subcommand, ValueEnum};
use command_fds::inherited::{init_inherited_fds, take_fd_ownership};
use compos_aidl_interface::aidl::com::android::compos::{
    ICompOsService::ICompOsService, IVerifiedDex2OatService::IVerifiedDex2OatService,
};
use compos_common::compos_client::{
    CompOsService, CompOsType, CompOsVmProfile, ComposClient, VmCpuTopology, VmParameters,
};
use compos_common::odrefresh::{
    CURRENT_ARTIFACTS_SUBDIR, ODREFRESH_OUTPUT_ROOT_DIR, PENDING_ARTIFACTS_SUBDIR,
    TEST_ARTIFACTS_SUBDIR,
};
use compos_common::{
    COMPOS_DATA_ROOT, CURRENT_INSTANCE_DIR, IDSIG_FILE, IDSIG_MANIFEST_APK_FILE,
    IDSIG_MANIFEST_EXT_APK_FILE, INSTANCE_ID_FILE, INSTANCE_IMAGE_FILE, TEST_INSTANCE_DIR,
    compos_memory_mib,
};
use log::error;
use std::fs;
use std::fs::File;
use std::io::{Read, Write};
use std::os::unix::io::RawFd;
use std::path::Path;

const MAX_FILE_SIZE_BYTES: u64 = 100 * 1024;

#[derive(Parser)]
struct Args {
    /// Type of the VM instance
    #[clap(long, value_enum, default_value = "current")]
    instance: Instance,

    /// Starts the VM in debug mode
    #[clap(long, action)]
    debug: bool,

    /// OS for the VM.
    #[clap(long, default_value = "microdroid")]
    os: String,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Subcommand)]
enum Commands {
    /// Retrieves a specific CompOS key.
    #[command(name = "retrieve-public-key")]
    RetrievePublicKey {
        /// The name of the key to fetch.
        #[arg(short, long, value_parser = parse_compos_type, default_value = "odrefresh")]
        compos_type: CompOsType,

        // Optional file path to write the public key to.
        #[arg(short, long, conflicts_with = "out_fd", required_unless_present = "out_fd")]
        out_file_name: Option<String>,

        /// Optional file descriptor to write the public key to.
        #[arg(short, long)]
        out_fd: Option<RawFd>,
    },
}

fn parse_compos_type(s: &str) -> Result<CompOsType, String> {
    match s {
        "odrefresh" => Ok(CompOsType::OdRefresh),
        "dex2oat" => Ok(CompOsType::Dex2Oat),
        _ => Err(format!("Invalid CompOS type: {s}")),
    }
}

#[derive(ValueEnum, Clone)]
enum Instance {
    Current,
    Pending,
    Test,
    Dex2oat,
}

fn main() {
    // SAFETY: We call this at the very beginning of the program to safely claim
    // ownership of inherited FDs and set CLOEXEC on them.
    unsafe { init_inherited_fds().unwrap() };

    android_logger::init_once(
        android_logger::Config::default()
            .with_tag("compos_verify")
            .with_max_level(log::LevelFilter::Info)
            .with_log_buffer(LogId::System), // Needed to log successfully early in boot
    );

    if let Err(e) = try_main() {
        error!("{e:?}");
        std::process::exit(1)
    }
}

fn try_main() -> Result<()> {
    let args = Args::parse();

    let (instance_subdir, artifacts_subdir) = match args.instance {
        Instance::Current => (CURRENT_INSTANCE_DIR, CURRENT_ARTIFACTS_SUBDIR),
        Instance::Pending => (CURRENT_INSTANCE_DIR, PENDING_ARTIFACTS_SUBDIR),
        Instance::Test => (TEST_INSTANCE_DIR, TEST_ARTIFACTS_SUBDIR),
        Instance::Dex2oat => (compos_common::DEX2OAT_INSTANCE_DIR, CURRENT_ARTIFACTS_SUBDIR),
    };

    let instance_dir = Path::new(COMPOS_DATA_ROOT).join(instance_subdir);
    let artifacts_dir = Path::new(ODREFRESH_OUTPUT_ROOT_DIR).join(artifacts_subdir);

    if !instance_dir.is_dir() {
        bail!("{:?} is not a directory", instance_dir);
    }

    // We need to start the thread pool to be able to receive Binder callbacks
    ProcessState::start_thread_pool();

    match &args.command {
        Some(Commands::RetrievePublicKey { out_file_name, out_fd, .. }) => {
            let public_key = start_vm_and_retrieve_key(&args, &instance_dir)?;
            if let Some(path) = out_file_name {
                fs::write(path, public_key).context("Failed to write public key to file")?;
            } else if let Some(fd) = out_fd {
                let owned_fd =
                    take_fd_ownership(*fd).context("Failed to take ownership of out_fd")?;
                let mut file = File::from(owned_fd);
                file.write_all(&public_key).context("Failed to write public key to fd")?;
            }
            Ok(())
        }
        None => {
            if matches!(args.instance, Instance::Dex2oat) {
                bail!(
                    "Artifact verification is not supported for Dex2Oat instance in compos_verify"
                );
            }
            let public_key = start_vm_and_retrieve_key(&args, &instance_dir)?;
            run_verify(&public_key, &artifacts_dir)
        }
    }
}

fn start_vm_and_retrieve_key(args: &Args, instance_dir: &Path) -> Result<Vec<u8>> {
    let (compos_type, vm_name) = match &args.command {
        Some(Commands::RetrievePublicKey { compos_type, .. }) => {
            let name = match compos_type {
                CompOsType::OdRefresh => "ComposOdRefreshKey",
                CompOsType::Dex2Oat => "ComposGetDex2OatKey",
            };
            (*compos_type, name)
        }
        None => (CompOsType::OdRefresh, "ComposVerify"),
    };

    let idsig = instance_dir.join(IDSIG_FILE);
    let idsig_manifest_apk = instance_dir.join(IDSIG_MANIFEST_APK_FILE);
    let idsig_manifest_ext_apk = instance_dir.join(IDSIG_MANIFEST_EXT_APK_FILE);

    let instance_id_file = instance_dir.join(INSTANCE_ID_FILE);
    let instance_id: [u8; 64] = if cfg!(llpvm_changes) {
        fs::read(instance_id_file)?.try_into().map_err(|_| anyhow!("Failed to get instance_id"))?
    } else {
        [0u8; 64]
    };

    let instance_image_path = instance_dir.join(INSTANCE_IMAGE_FILE);
    let instance_image =
        File::open(instance_image_path).context("Failed to open instance image")?;

    let virtmgr = vmclient::VirtualizationService::new()?;
    let virtualization_service = virtmgr.connect()?;

    let vm_instance = ComposClient::start(
        &*virtualization_service,
        instance_id,
        instance_image,
        &idsig,
        &idsig_manifest_apk,
        &idsig_manifest_ext_apk,
        &VmParameters {
            name: vm_name.to_owned(),
            base_os: args.os.clone(),
            // We must match the CPU topology and memory size used during compilation.
            // Otherwise, the generated Device Tree Blob (DTB) will have a different measurement,
            // causing Secretkeeper to reject the VM's identity (DicePolicyError) when we try
            // to retrieve the key.
            cpu_topology: match compos_type {
                CompOsType::OdRefresh => VmCpuTopology::OneCpu,
                CompOsType::Dex2Oat => VmCpuTopology::MatchHost,
            },
            debug_mode: args.debug,
            compos_type,
            memory_mib: match compos_type {
                CompOsType::OdRefresh => Option::default(),
                CompOsType::Dex2Oat => Some(compos_memory_mib()?),
            },
            prefer_staged: bool::default(),
            vm_profile: CompOsVmProfile::Verify,
        },
    )?;

    let (public_key, service) = retrieve_public_key(&vm_instance, compos_type)?;
    vm_instance.shutdown(&service);
    Ok(public_key)
}

fn run_verify(public_key: &[u8], artifacts_dir: &Path) -> Result<()> {
    let info = artifacts_dir.join("compos.info");
    let signature = artifacts_dir.join("compos.info.signature");

    let info = read_small_file(&info).context("Failed to read compos.info")?;
    let signature = read_small_file(&signature).context("Failed to read compos.info signature")?;

    if !compos_verify_native::verify(public_key, &signature, &info) {
        bail!("Signature verification failed");
    }

    Ok(())
}

fn retrieve_public_key(
    vm_instance: &ComposClient,
    compos_type: CompOsType,
) -> Result<(Vec<u8>, CompOsService)> {
    match compos_type {
        CompOsType::Dex2Oat => {
            let service: binder::Strong<dyn IVerifiedDex2OatService> =
                vm_instance.connect_service()?;
            let key = service.getPublicKey().context("Getting dex2oat key")?;
            Ok((key, CompOsService::Dex2Oat(service)))
        }
        CompOsType::OdRefresh => {
            let service: binder::Strong<dyn ICompOsService> = vm_instance.connect_service()?;
            let key = service.getPublicKey().context("Getting odrefresh key")?;
            Ok((key, CompOsService::OdRefresh(service)))
        }
    }
}

fn read_small_file(file: &Path) -> Result<Vec<u8>> {
    let mut file = File::open(file)?;
    if file.metadata()?.len() > MAX_FILE_SIZE_BYTES {
        bail!("File is too big");
    }
    let mut data = Vec::new();
    file.read_to_end(&mut data)?;
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn verify_args() {
        // Check that the command parsing has been configured in a valid way.
        Args::command().debug_assert();
    }
}
