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

//! A library for managing encrypted tenants, shared between encrypted_store
//! and microdroid_manager for non-CE and CE storage respectively.

use anyhow::{Context, Result};
use log::{info, warn};
use std::fs;
use std::os::android::fs::MetadataExt;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::str::FromStr;

#[derive(Clone, Debug)]
/// Specify a directory to create
pub struct DirSpec {
    /// Directory name
    pub name: String,

    /// Directory UID
    pub uid: u32,

    /// Directory GID
    pub gid: u32,
}

impl FromStr for DirSpec {
    type Err = anyhow::Error;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let parts: Vec<&str> = s.split(':').collect();
        if parts.len() != 3 {
            anyhow::bail!("Invalid format for --config-dir. Expected name:uid:gid, got {}", s);
        }
        let name = parts[0].trim().to_string();
        let uid: u32 = parts[1].trim().parse().context("Invalid UID in --config-dir")?;
        let gid: u32 = parts[2].trim().parse().context("Invalid GID in --config-dir")?;
        Ok(DirSpec { name, uid, gid })
    }
}

fn setup_dir(mountpoint: &Path, dir_spec: &DirSpec) -> Result<()> {
    info!(
        "Setting up directory: name={}, uid={}, gid={}",
        dir_spec.name, dir_spec.uid, dir_spec.gid
    );
    let dir_path = mountpoint.join(&dir_spec.name);

    if !dir_path.exists() {
        fs::create_dir(&dir_path)
            .with_context(|| format!("Failed to create directory {}", dir_path.display()))?;
        fs::set_permissions(&dir_path, fs::Permissions::from_mode(0o700))
            .with_context(|| format!("Failed to chmod directory {}", dir_path.display()))?;
        nix::unistd::chown(
            &dir_path,
            Some(nix::unistd::Uid::from_raw(dir_spec.uid)),
            Some(nix::unistd::Gid::from_raw(dir_spec.gid)),
        )
        .with_context(|| format!("Failed to chown directory {}", dir_path.display()))?;

        info!(
            "Created directory {} with uid {} and gid {}",
            dir_path.display(),
            dir_spec.uid,
            dir_spec.gid
        );
    } else {
        // Update the ownership of the directory if it already exists.
        nix::unistd::chown(
            &dir_path,
            Some(nix::unistd::Uid::from_raw(dir_spec.uid)),
            Some(nix::unistd::Gid::from_raw(dir_spec.gid)),
        )
        .with_context(|| format!("Failed to chown directory {}", dir_path.display()))?;
    }
    Ok(())
}

/// Sync the directories at the given mountpoint.
///
/// This function will create the directories if they don't exist, update the ownership of the
/// directories if they already exist, and remove the directories that are not in the given
/// directory specifications.
pub fn sync_dirs(mountpoint: &Path, dir_specs: &Vec<DirSpec>) -> Result<()> {
    let configured_names: std::collections::HashSet<&str> =
        dir_specs.iter().map(|d| d.name.as_str()).collect();

    for dir_spec in dir_specs {
        setup_dir(mountpoint, dir_spec)?;
    }

    remove_unconfigured_dirs(mountpoint, &configured_names)?;

    Ok(())
}

fn remove_unconfigured_dirs(
    mountpoint: &Path,
    configured_names: &std::collections::HashSet<&str>,
) -> Result<()> {
    if mountpoint.exists() {
        for entry in fs::read_dir(mountpoint)? {
            let entry = entry?;
            let file_type = entry.file_type()?;
            if file_type.is_dir() {
                let file_name = entry.file_name();
                let name = file_name.to_string_lossy();
                if name != "lost+found" && !configured_names.contains(name.as_ref()) {
                    let path = entry.path();
                    info!("Removing unconfigured directory {}", path.display());

                    // Take ownership and permissions of the directory before deleting
                    nix::unistd::chown(&path, Some(nix::unistd::Uid::current()), None)
                        .with_context(|| format!("Failed to chown directory {}", path.display()))?;
                    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))
                        .with_context(|| format!("Failed to chmod directory {}", path.display()))?;

                    fs::remove_dir_all(&path).with_context(|| {
                        format!("Failed to remove unconfigured directory {}", path.display())
                    })?;
                }
            }
        }
    }
    Ok(())
}

/// Check and set up permissions for user directory
pub fn ensure_users_dir_permissions(dir: &Path) -> Result<()> {
    let metadata = std::fs::metadata(dir)?;
    if !metadata.is_dir() {
        anyhow::bail!("{dir:?} is not a directory");
    }
    let cur_owner = (metadata.st_uid(), metadata.st_gid());
    let want_owner = (microdroid_uids::ROOT_UID, microdroid_uids::MICRODROID_PAYLOAD_GID);
    if cur_owner != want_owner {
        warn!("{dir:?} owner ({cur_owner:?}) doesn't match with ({want_owner:?}). Adjusting");
        nix::unistd::chown(dir, Some(want_owner.0.into()), Some(want_owner.1.into()))?;
    }

    // Allow root to read/write, allow payload only to enter subdirectories
    // drwx--x---
    let want_mode = 0o710;
    let cur_mode = metadata.permissions().mode() & 0o7777;
    if cur_mode == want_mode {
        return Ok(());
    }
    warn!("Mode at {dir:?}({cur_mode:o}) is not {want_mode:o}. Adjusting");
    std::fs::set_permissions(dir, PermissionsExt::from_mode(want_mode))
        .context("Failed to chmod users directory")
}
