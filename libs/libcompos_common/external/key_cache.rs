// Copyright (C) 2026 The Android Open Source Project
//
//  Licensed under the Apache License, Version 2.0 (the "License");
//  you may not use this file except in compliance with the License.
//  You may obtain a copy of the License at
//
//      http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

//! This crate provides a C-compatible Foreign Function Interface (FFI) for managing a CompOS
//! key caches.

use anyhow::Result;
use compos_bindgen::{
    ACompOs_KeyCache_OdsignMetrics, ACompOs_KeyCache_SignCallback, ACompOs_KeyCache_Status,
    ACompOs_KeyCache_Status_ACOMPOS_KEY_CACHE_STATUS_FAILURE as KEY_CACHE_STATUS_FAILURE,
    ACompOs_KeyCache_Status_ACOMPOS_KEY_CACHE_STATUS_SIGNING_FAILURE as KEY_CACHE_STATUS_SIGNING_FAILURE,
    ACompOs_KeyCache_Status_ACOMPOS_KEY_CACHE_STATUS_SUCCESS as KEY_CACHE_STATUS_SUCCESS,
    ACompOs_KeyCache_Status_ACOMPOS_KEY_CACHE_STATUS_UNABLE_TO_RETRIEVE_PUBLIC_KEY as KEY_CACHE_STATUS_UNABLE_TO_RETRIEVE_PUBLIC_KEY,
    ACompOs_KeyCache_Status_ACOMPOS_KEY_CACHE_STATUS_UNABLE_TO_SET_SYSTEM_PROPERTY as KEY_CACHE_STATUS_UNABLE_TO_SET_SYSTEM_PROPERTY,
    ACompOs_KeyCache_Status_ACOMPOS_KEY_CACHE_STATUS_UNABLE_TO_VALIDATE_KEY_CACHE as KEY_CACHE_STATUS_UNABLE_TO_VALIDATE_KEY_CACHE,
    ACompOs_KeyCache_Status_ACOMPOS_KEY_CACHE_STATUS_UNSET as KEY_CACHE_STATUS_UNSET,
    ACompOs_KeyCache_Type,
    ACompOs_KeyCache_Type_ACOMPOS_KEY_CACHE_TYPE_VERIFIED_DEX2OAT as KEY_CACHE_TYPE_VERIFIED_DEX2OAT,
    ACompOs_KeyCache_VerifyCallback,
};

#[cfg(not(test))]
use compos_bindgen::ACompOs_KeyCache_Status_ACOMPOS_KEY_CACHE_STATUS_UNABLE_TO_START_VM as KEY_CACHE_STATUS_UNABLE_TO_START_VM;

use compos_common::compos_client::{CompOsType, CompOsVmProfile, VmCpuTopology, VmParameters};
use compos_common::{DEX2OAT_KEY_CACHE_PATH, DEX2OAT_KEY_CACHE_TMP_PATH, get_vm_config_path};
use compos_manifest_proto::compos_key_cache::{CompOSKeyDetails, ComposKeyCache};
#[cfg(not(test))]
use compos_wrappers::paths::root_rebase;
#[cfg(not(test))]
use compos_wrappers::system_properties;
#[cfg(test)]
use compos_wrappers_with_mocks::mock_paths::root_rebase;
#[cfg(test)]
use compos_wrappers_with_mocks::mock_system_properties as system_properties;
use protobuf::Message;
use serde::Deserialize;
use std::collections::HashSet;
use std::ffi::c_void;
use std::io::Read;

const COMPOS_VERIFY_PATH: &str = "/apex/com.android.compos/bin/compos_verify";
const COMPOS_APP_DIR: &str = "/apex/com.android.compos/app";
const APEX_INFO_PATH: &str = "/apex/apex-info-list.xml";

const DEX2OAT_INSTANCE_NAME: &str = "dex2oat";
const COMPOS_DATA_ROOT: &str = "/data/misc/apexdata/com.android.compos";

struct KeyCacheConfig {
    cache_path: &'static str,
    done_prop: &'static str,
    tmp_key_path: &'static str,
    compos_verify_type: &'static str,
    instance_name: &'static str,
}

const CONFIGS: &[KeyCacheConfig] = &[
    // ACOMPOS_KEY_CACHE_TYPE_VERIFIED_DEX2OAT
    KeyCacheConfig {
        cache_path: DEX2OAT_KEY_CACHE_PATH,
        done_prop: "odsign.compos-app-public-key.done",
        tmp_key_path: DEX2OAT_KEY_CACHE_TMP_PATH,
        compos_verify_type: "dex2oat",
        instance_name: DEX2OAT_INSTANCE_NAME,
    },
];

fn get_config(
    cache_type: ACompOs_KeyCache_Type,
) -> Result<&'static KeyCacheConfig, ACompOs_KeyCache_Status> {
    CONFIGS.get(cache_type as usize).ok_or(KEY_CACHE_STATUS_FAILURE)
}

/// This structure is used to parse the JSON configuration files for AVF virtual machines.
#[derive(Deserialize)]
struct VmConfig {
    apexes: Vec<serde_json::Value>,
    #[serde(default)]
    extra_apks: Vec<serde_json::Value>,
}

fn calculate_environment_hash(
    cache_type: ACompOs_KeyCache_Type,
) -> Result<String, ACompOs_KeyCache_Status> {
    if cache_type != KEY_CACHE_TYPE_VERIFIED_DEX2OAT {
        return Err(KEY_CACHE_STATUS_FAILURE);
    }
    let config = get_config(cache_type)?;

    let mut hasher = bssl_crypto::digest::Sha256::new();

    // Hash the vb_meta digest.
    if let Ok(Some(vbmeta_digest)) = system_properties::read("ro.boot.vbmeta.digest") {
        hasher.update(vbmeta_digest.as_bytes());
    }

    // Hash the instance_id and instance_img to ensure the key is regenerated if the instance is
    // reset.
    let instance_dir_str = format!("{}/{}", COMPOS_DATA_ROOT, config.instance_name);
    let instance_id_path = root_rebase(&format!("{}/instance_id", instance_dir_str));
    if let Ok(instance_id) = std::fs::read(&instance_id_path) {
        hasher.update(&instance_id);
    }
    let instance_img_path = root_rebase(&format!("{}/instance.img", instance_dir_str));
    if let Ok(instance_img) = std::fs::read(&instance_img_path) {
        hasher.update(&instance_img);
    }

    // Retrieve and Hash the Apexes contained in the json config.
    let (content, apk_hash) = find_vm_config_in_apk()?;
    hasher.update(apk_hash.as_bytes());
    let config =
        serde_json::from_str::<VmConfig>(&content).map_err(|_| KEY_CACHE_STATUS_FAILURE)?;

    // Hash the extra apks content.
    for extra_apk in &config.extra_apks {
        if let Some(path) = extra_apk.get("path").and_then(|v| v.as_str()) {
            let full_path = root_rebase(path);
            if let Ok(extra_apk_content) = std::fs::read(full_path) {
                hasher.update(&extra_apk_content);
            }
        }
    }

    let mut apex_names = HashSet::new();
    let mut has_classpath_substitution = false;
    for apex in &config.apexes {
        if let Some(name) = apex.get("name").and_then(|v| v.as_str()) {
            if name == "{CLASSPATH}" {
                has_classpath_substitution = true;
            } else if !name.is_empty() {
                apex_names.insert(name.to_string());
            }
        }
    }

    // Hash the Apexes contained in the Bootclasshpath environment variable.
    if has_classpath_substitution {
        if let Ok(boot_classpath) = std::env::var("BOOTCLASSPATH") {
            for path in boot_classpath.split(':') {
                if let Some(rest) = path.strip_prefix("/apex/") {
                    if let Some(end) = rest.find('/') {
                        apex_names.insert(rest[..end].to_string());
                    }
                }
            }
        }
    }
    let mut sorted_apexes: Vec<_> = apex_names.into_iter().collect();
    sorted_apexes.sort();

    let apex_info_path = root_rebase(APEX_INFO_PATH);

    // The apex-info-list.xml contains `<apex-info>` tags, one for each APEX on the system.
    // We parse this XML to find the entries for the APEXes included in the VM config.
    if let Ok(xml_content) = std::fs::read_to_string(apex_info_path) {
        for name in sorted_apexes {
            // Find the <apex-info> tag for the current APEX name. Example format:
            // <apex-info moduleName="com.android.art" ... isActive="true" ... />
            if let Some(start) = xml_content.find(&format!("moduleName=\"{}\"", name)) {
                if let Some(end) = xml_content[start..].find("/>") {
                    let info = &xml_content[start..start + end];
                    // Only hash the info if the APEX is active. The entire <apex-info ... />
                    // tag content is included in the hash.
                    if info.contains("isActive=\"true\"") {
                        hasher.update(info.as_bytes());
                    }
                }
            }
        }
    }

    // Merge all of the hashes together.
    let digest = hasher.digest();
    Ok(hex::encode(digest))
}

fn find_vm_config_in_apk() -> Result<(String, String), ACompOs_KeyCache_Status> {
    let has_system_ext = root_rebase("/system_ext").exists();

    let vm_parameters = VmParameters {
        name: "ComposGetDex2OatKey".to_owned(),
        base_os: "microdroid".to_owned(),
        cpu_topology: VmCpuTopology::OneCpu,
        debug_mode: false,
        compos_type: CompOsType::Dex2Oat,
        memory_mib: None,
        prefer_staged: false,
        vm_profile: CompOsVmProfile::Verify,
    };
    let config_path =
        get_vm_config_path(&vm_parameters, has_system_ext).map_err(|_| KEY_CACHE_STATUS_FAILURE)?;

    // Try to find the CompOS Payload APK in /apex/com.android.compos/app.
    let app_dir = root_rebase(COMPOS_APP_DIR);
    let app_glob = app_dir.join("**").join("CompOSPayloadApp*.apk");

    let entries: Vec<_> = glob::glob(app_glob.to_str().ok_or(KEY_CACHE_STATUS_FAILURE)?)
        .map_err(|_| KEY_CACHE_STATUS_FAILURE)?
        .filter_map(|e| e.ok())
        .collect();

    if entries.len() != 1 {
        return Err(KEY_CACHE_STATUS_FAILURE);
    }

    let entry = &entries[0];
    if let Ok(mut file) = std::fs::File::open(entry) {
        // Hash the entire APK as part of the environment.
        let mut hasher = bssl_crypto::digest::Sha256::new();
        let mut file_content = Vec::new();
        file.read_to_end(&mut file_content).map_err(|_| KEY_CACHE_STATUS_FAILURE)?;
        hasher.update(&file_content);
        let apk_hash = hex::encode(hasher.digest());

        // Use the hash of the APK to ensure the VM config hasn't changed.
        let file = std::fs::File::open(entry).map_err(|_| KEY_CACHE_STATUS_FAILURE)?;

        // Extract the json config.
        if let Ok(mut archive) = zip::ZipArchive::new(file) {
            if let Ok(mut config_file) = archive.by_name(&config_path) {
                let mut content = String::new();
                if config_file.read_to_string(&mut content).is_ok() {
                    return Ok((content, apk_hash));
                }
            }
        }
    }
    Err(KEY_CACHE_STATUS_UNABLE_TO_VALIDATE_KEY_CACHE)
}

fn validate_key_cache_internal(
    cache_path: &std::path::Path,
    current_hash: &str,
    verify_cb: ACompOs_KeyCache_VerifyCallback,
    user_data: *mut c_void,
    done_prop: &str,
) -> ACompOs_KeyCache_Status {
    let data = match std::fs::read(cache_path) {
        Ok(d) => d,
        Err(_) => return KEY_CACHE_STATUS_UNABLE_TO_VALIDATE_KEY_CACHE,
    };
    let signed_key = match ComposKeyCache::parse_from_bytes(&data) {
        Ok(k) => k,
        Err(_) => return KEY_CACHE_STATUS_FAILURE,
    };

    let key = match CompOSKeyDetails::parse_from_bytes(&signed_key.compos_key_details_blob) {
        Ok(k) => k,
        Err(_) => return KEY_CACHE_STATUS_FAILURE,
    };

    if key.environment_hash != current_hash {
        return KEY_CACHE_STATUS_UNABLE_TO_VALIDATE_KEY_CACHE;
    }

    if let Some(cb) = verify_cb {
        // SAFETY: The caller provided callback is a valid callback that takes in the respective
        // arguments.
        let status = unsafe {
            cb(
                user_data,
                signed_key.compos_key_details_blob.as_ptr(),
                signed_key.compos_key_details_blob.len(),
                signed_key.signature.as_ptr(),
                signed_key.signature.len(),
            )
        };
        if status != KEY_CACHE_STATUS_SUCCESS {
            if status == KEY_CACHE_STATUS_UNABLE_TO_VALIDATE_KEY_CACHE {
                return status;
            }
            return KEY_CACHE_STATUS_UNABLE_TO_VALIDATE_KEY_CACHE;
        }
    } else {
        return KEY_CACHE_STATUS_FAILURE;
    }

    if system_properties::write(done_prop, "true").is_err() {
        return KEY_CACHE_STATUS_UNABLE_TO_SET_SYSTEM_PROPERTY;
    }
    KEY_CACHE_STATUS_SUCCESS
}

fn init_out_metrics(out_metrics: &mut ACompOs_KeyCache_OdsignMetrics) {
    *out_metrics = ACompOs_KeyCache_OdsignMetrics {
        hashing_time_ms: -1,
        key_validation_time_ms: -1,
        key_retrieval_time_ms: -1,
        key_regeneration_time_ms: -1,
        key_validation_status: KEY_CACHE_STATUS_UNSET,
        key_regeneration_status: KEY_CACHE_STATUS_UNSET,
    };
}

/// Validates a CompOS compilation key cache of the specified type.
///
/// Refer to the public C API header for the full documentation.
///
/// # Safety
/// - `user_data` must be a valid context pointer for the `verify_cb` callback.
/// - `out_metrics` must be null or point to a valid, properly aligned, and writable
///   `ACompOs_KeyCache_OdsignMetrics` struct.
#[no_mangle]
pub unsafe extern "C" fn ACompOs_KeyCache_validate(
    cache_type: ACompOs_KeyCache_Type,
    verify_cb: ACompOs_KeyCache_VerifyCallback,
    user_data: *mut c_void,
    out_metrics: *mut ACompOs_KeyCache_OdsignMetrics,
) -> ACompOs_KeyCache_Status {
    // SAFETY: The caller guarantees out_metrics is valid or null.
    let mut out_metrics = unsafe { out_metrics.as_mut() };
    if let Some(metrics) = out_metrics.as_deref_mut() {
        init_out_metrics(metrics);
    }

    let config = match get_config(cache_type) {
        Ok(c) => c,
        Err(status) => {
            if let Some(metrics) = out_metrics {
                metrics.key_validation_status = status;
            }
            return status;
        }
    };

    let cache_path = root_rebase(config.cache_path);
    if !cache_path.exists() {
        if let Some(metrics) = out_metrics {
            metrics.key_validation_status = KEY_CACHE_STATUS_UNABLE_TO_VALIDATE_KEY_CACHE;
        }
        return KEY_CACHE_STATUS_UNABLE_TO_VALIDATE_KEY_CACHE;
    }

    let start_hashing = std::time::Instant::now();
    let current_hash = match calculate_environment_hash(cache_type) {
        Ok(h) => h,
        Err(status) => {
            if let Some(metrics) = out_metrics {
                metrics.hashing_time_ms = start_hashing.elapsed().as_millis() as i64;
                metrics.key_validation_status = status;
            }
            return status;
        }
    };
    let hashing_ms = start_hashing.elapsed().as_millis() as i64;

    let start_validation = std::time::Instant::now();
    let status = validate_key_cache_internal(
        &cache_path,
        &current_hash,
        verify_cb,
        user_data,
        config.done_prop,
    );
    let validation_ms = start_validation.elapsed().as_millis() as i64;

    if let Some(metrics) = out_metrics {
        metrics.hashing_time_ms = hashing_ms;
        metrics.key_validation_time_ms = validation_ms;
        metrics.key_validation_status = status;
    }

    status
}

fn regenerate_key_cache_internal(
    config: &KeyCacheConfig,
    current_hash: String,
    sign_cb: ACompOs_KeyCache_SignCallback,
    user_data: *mut c_void,
    retrieval_ms: &mut i64,
) -> ACompOs_KeyCache_Status {
    let start_pvm = std::time::Instant::now();
    let public_key = match retrieve_public_key_from_pvm(config) {
        Ok(k) => k,
        Err(err) => {
            *retrieval_ms = start_pvm.elapsed().as_millis() as i64;
            return err;
        }
    };
    *retrieval_ms = start_pvm.elapsed().as_millis() as i64;

    let mut key = CompOSKeyDetails::new();
    key.public_key = public_key;
    key.environment_hash = current_hash;

    let blob = match key.write_to_bytes() {
        Ok(b) => b,
        Err(_) => return KEY_CACHE_STATUS_FAILURE,
    };

    let signature = if let Some(cb) = sign_cb {
        let mut sig = vec![0u8; 1024]; // Large enough buffer
        let mut sig_len = sig.len();
        // SAFETY: The caller provided callback is a valid callback that takes in the respective
        // arguments.
        let cb_status =
            unsafe { cb(user_data, blob.as_ptr(), blob.len(), sig.as_mut_ptr(), &mut sig_len) };
        if cb_status == KEY_CACHE_STATUS_SUCCESS {
            sig.truncate(sig_len);
            sig
        } else {
            return KEY_CACHE_STATUS_SIGNING_FAILURE;
        }
    } else {
        return KEY_CACHE_STATUS_FAILURE;
    };

    let mut signed_key = ComposKeyCache::new();
    signed_key.compos_key_details_blob = blob;
    signed_key.signature = signature;

    let data = match signed_key.write_to_bytes() {
        Ok(d) => d,
        Err(_) => return KEY_CACHE_STATUS_FAILURE,
    };
    let cache_path = root_rebase(config.cache_path);

    if let Some(parent) = cache_path.parent() {
        if std::fs::create_dir_all(parent).is_err() {
            return KEY_CACHE_STATUS_FAILURE;
        }
    }
    if std::fs::write(&cache_path, data).is_err() {
        return KEY_CACHE_STATUS_FAILURE;
    }

    // Ensure 0444 permissions.
    #[cfg(unix)]
    {
        use std::fs::Permissions;
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&cache_path, Permissions::from_mode(0o444));
    }

    if system_properties::write(config.done_prop, "true").is_err() {
        return KEY_CACHE_STATUS_UNABLE_TO_SET_SYSTEM_PROPERTY;
    }
    KEY_CACHE_STATUS_SUCCESS
}

/// Regenerates a CompOS compilation key cache of the specified type.
///
/// Refer to the public C API header for the full documentation.
///
/// # Safety
/// - `user_data` must be a valid context pointer for the `sign_cb` callback.
/// - `out_metrics` must be null or point to a valid, properly aligned, and writable
///   `ACompOs_KeyCache_OdsignMetrics` struct.
#[no_mangle]
pub unsafe extern "C" fn ACompOs_KeyCache_regenerate(
    cache_type: ACompOs_KeyCache_Type,
    sign_cb: ACompOs_KeyCache_SignCallback,
    user_data: *mut c_void,
    out_metrics: *mut ACompOs_KeyCache_OdsignMetrics,
) -> ACompOs_KeyCache_Status {
    // SAFETY: The caller guarantees out_metrics is valid or null.
    let mut out_metrics = unsafe { out_metrics.as_mut() };
    if let Some(metrics) = out_metrics.as_deref_mut() {
        init_out_metrics(metrics);
    }

    let _ = ACompOs_KeyCache_delete(cache_type);

    let start_total = std::time::Instant::now();
    let config = match get_config(cache_type) {
        Ok(c) => c,
        Err(status) => {
            if let Some(metrics) = out_metrics {
                metrics.key_regeneration_status = status;
            }
            return status;
        }
    };

    let start_hashing = std::time::Instant::now();
    let current_hash = match calculate_environment_hash(cache_type) {
        Ok(h) => h,
        Err(status) => {
            if let Some(metrics) = out_metrics {
                metrics.hashing_time_ms = start_hashing.elapsed().as_millis() as i64;
                metrics.key_regeneration_time_ms = start_total.elapsed().as_millis() as i64;
                metrics.key_regeneration_status = status;
            }
            return status;
        }
    };
    let hashing_ms = start_hashing.elapsed().as_millis() as i64;

    let mut retrieval_ms = -1;
    let status =
        regenerate_key_cache_internal(config, current_hash, sign_cb, user_data, &mut retrieval_ms);

    let regeneration_ms = start_total.elapsed().as_millis() as i64;
    if let Some(metrics) = out_metrics {
        metrics.hashing_time_ms = hashing_ms;
        metrics.key_retrieval_time_ms = retrieval_ms;
        metrics.key_regeneration_time_ms = regeneration_ms;
        metrics.key_regeneration_status = status;
    }

    status
}

#[cfg(test)]
fn retrieve_public_key_from_pvm(
    _config: &KeyCacheConfig,
) -> Result<Vec<u8>, ACompOs_KeyCache_Status> {
    let mock_path = root_rebase("/mock_public_key");
    if let Ok(key_hex) = std::fs::read_to_string(&mock_path) {
        if let Ok(key_bytes) = hex::decode(key_hex.trim()) {
            return Ok(key_bytes);
        }
    }
    Err(KEY_CACHE_STATUS_UNABLE_TO_RETRIEVE_PUBLIC_KEY)
}

#[cfg(not(test))]
fn retrieve_public_key_from_pvm(
    config: &KeyCacheConfig,
) -> Result<Vec<u8>, ACompOs_KeyCache_Status> {
    let tmp_key_path = root_rebase(config.tmp_key_path);

    // Ensure parent directory exists for the temporary key file.
    if let Some(parent) = tmp_key_path.parent() {
        std::fs::create_dir_all(parent).map_err(|_| KEY_CACHE_STATUS_FAILURE)?;
    }

    let mut cmd = std::process::Command::new(COMPOS_VERIFY_PATH);
    cmd.args([
        "--instance",
        config.instance_name,
        "retrieve-public-key",
        "--compos-type",
        config.compos_verify_type,
        "--out-file-name",
        tmp_key_path.to_str().ok_or(KEY_CACHE_STATUS_FAILURE)?,
    ]);

    let status = cmd.status().map_err(|_| KEY_CACHE_STATUS_UNABLE_TO_START_VM)?;

    if !status.success() {
        let _ = std::fs::remove_file(&tmp_key_path);
        return Err(KEY_CACHE_STATUS_UNABLE_TO_START_VM);
    }

    let key_content = std::fs::read(&tmp_key_path).map_err(|_| {
        let _ = std::fs::remove_file(&tmp_key_path);
        KEY_CACHE_STATUS_UNABLE_TO_RETRIEVE_PUBLIC_KEY
    })?;
    let _ = std::fs::remove_file(&tmp_key_path);

    if key_content.is_empty() {
        return Err(KEY_CACHE_STATUS_UNABLE_TO_RETRIEVE_PUBLIC_KEY);
    }

    Ok(key_content)
}

/// Deletes a CompOS compilation key cache of the specified type.
///
/// Refer to the public C API header for the full documentation.
#[no_mangle]
pub extern "C" fn ACompOs_KeyCache_delete(
    cache_type: ACompOs_KeyCache_Type,
) -> ACompOs_KeyCache_Status {
    let config = match get_config(cache_type) {
        Ok(c) => c,
        Err(status) => return status,
    };

    let cache_path = root_rebase(config.cache_path);
    if !cache_path.exists() {
        return KEY_CACHE_STATUS_SUCCESS;
    }
    if std::fs::remove_file(cache_path).is_err() {
        return KEY_CACHE_STATUS_FAILURE;
    }
    if system_properties::write(config.done_prop, "false").is_err() {
        return KEY_CACHE_STATUS_UNABLE_TO_SET_SYSTEM_PROPERTY;
    }
    KEY_CACHE_STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use compos_wrappers_with_mocks::mock_paths;
    use std::io::Write;
    use tempfile;

    fn create_mock_apk(base_dir: &std::path::Path, content: &str) {
        let apk_dir = base_dir.join("apex/com.android.compos/app/CompOSPayloadApp");
        std::fs::create_dir_all(&apk_dir).unwrap();
        let apk_path = apk_dir.join("CompOSPayloadApp.apk");

        let file = std::fs::File::create(&apk_path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::FileOptions::default();
        let config_path = get_vm_config_path(
            &VmParameters {
                name: "ComposGetDex2OatKey".to_owned(),
                base_os: "microdroid".to_owned(),
                cpu_topology: VmCpuTopology::OneCpu,
                debug_mode: false,
                compos_type: CompOsType::Dex2Oat,
                memory_mib: None,
                prefer_staged: false,
                vm_profile: CompOsVmProfile::Verify,
            },
            false,
        )
        .unwrap();
        zip.start_file(config_path, options).unwrap();
        zip.write_all(content.as_bytes()).unwrap();
        zip.finish().unwrap();
    }

    #[test]
    fn test_key_cache_management() {
        let temp = tempfile::tempdir().unwrap();
        let base_dir = temp.path();

        let root_rebase_ctx = mock_paths::root_rebase_context();
        let base_dir_clone = base_dir.to_path_buf();
        root_rebase_ctx
            .expect()
            .returning(move |p: &str| base_dir_clone.join(p.trim_start_matches('/')));

        let sys_props_read_ctx = compos_wrappers_with_mocks::mock_system_properties::read_context();
        sys_props_read_ctx.expect().returning(|_| Ok(None));

        let sys_props_write_ctx =
            compos_wrappers_with_mocks::mock_system_properties::write_context();
        sys_props_write_ctx.expect().returning(|_, _| Ok(()));

        // Create the expected directory structure.
        let apex_data_dir = base_dir.join("data/misc/apexdata/com.android.compos");
        std::fs::create_dir_all(&apex_data_dir).unwrap();

        let odsign_dir = base_dir.join("data/misc/odsign");
        std::fs::create_dir_all(&odsign_dir).unwrap();

        let public_key = vec![0xAAu8; 32];
        let mock_key_path = base_dir.join("mock_public_key");
        std::fs::write(&mock_key_path, hex::encode(&public_key)).unwrap();

        create_mock_apk(base_dir, r#"{"apexes": []}"#);

        let cache_type = KEY_CACHE_TYPE_VERIFIED_DEX2OAT;

        // 1. Regenerate
        unsafe extern "C" fn mock_sign(
            _user_data: *mut c_void,
            _data: *const u8,
            _len: usize,
            out_sig: *mut u8,
            out_sig_len: *mut usize,
        ) -> ACompOs_KeyCache_Status {
            // SAFETY: Caller ensures out_sig is valid for 64 bytes.
            unsafe {
                std::ptr::write_bytes(out_sig, 1u8, 64);
                *out_sig_len = 64;
            }
            KEY_CACHE_STATUS_SUCCESS
        }

        // SAFETY: Callback is valid, user_data is null, and out_metrics is null.
        let status = unsafe {
            ACompOs_KeyCache_regenerate(
                cache_type,
                Some(mock_sign),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        assert_eq!(status, KEY_CACHE_STATUS_SUCCESS);

        // 2. Validate
        unsafe extern "C" fn mock_verify(
            _user_data: *mut c_void,
            _data: *const u8,
            _len: usize,
            sig: *const u8,
            sig_len: usize,
        ) -> ACompOs_KeyCache_Status {
            // SAFETY: Caller ensures sig is valid for sig_len bytes.
            let signature = unsafe { std::slice::from_raw_parts(sig, sig_len) };
            if signature == [1u8; 64] { KEY_CACHE_STATUS_SUCCESS } else { KEY_CACHE_STATUS_FAILURE }
        }

        // SAFETY: Callback is valid, user_data is null, and out_metrics is null.
        let status = unsafe {
            ACompOs_KeyCache_validate(
                cache_type,
                Some(mock_verify),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        assert_eq!(status, KEY_CACHE_STATUS_SUCCESS);

        // 3. Delete
        let status = ACompOs_KeyCache_delete(cache_type);
        assert_eq!(status, KEY_CACHE_STATUS_SUCCESS);
        assert!(!root_rebase(CONFIGS[0].cache_path).exists());
    }

    #[test]
    fn test_get_apex_names_from_config() {
        let temp = tempfile::tempdir().unwrap();
        let base_dir = temp.path();

        let root_rebase_ctx = mock_paths::root_rebase_context();
        let base_dir_clone = base_dir.to_path_buf();
        root_rebase_ctx
            .expect()
            .returning(move |p: &str| base_dir_clone.join(p.trim_start_matches('/')));

        let sys_props_read_ctx = compos_wrappers_with_mocks::mock_system_properties::read_context();
        sys_props_read_ctx.expect().returning(|_| Ok(None));

        let content = r#"{
  "version": 1,
  "os": {
    "name": "microdroid"
  },
  "task": {
    "type": "executable",
    "command": "/apex/com.android.compos/bin/compsvc",
    "command_args": ["dex2oat"]
  },
  "extra_apks": [
    {
      "path": "/system/etc/security/fsverity/BuildManifest.apk"
    }
  ],
  "apexes": [
    {
      "name": "com.android.art"
    },
    {
      "name": "com.android.compos"
    },
    {
      "name": "com.android.sdkext"
    },
    {
      "name": "{CLASSPATH}"
    }
  ],
  "export_tombstones": true,
  "enable_authfs": true,
  "hugepages": true
}"#;
        create_mock_apk(base_dir, content);

        // Create mock extra apk.
        let extra_apk_path = base_dir.join("system/etc/security/fsverity/BuildManifest.apk");
        std::fs::create_dir_all(extra_apk_path.parent().unwrap()).unwrap();
        std::fs::write(extra_apk_path, "mock extra apk content").unwrap();

        // This effectively tests the consolidated hashing logic's ability to parse config.
        let _ = calculate_environment_hash(KEY_CACHE_TYPE_VERIFIED_DEX2OAT)
            .expect("Failed to get APEX names");
    }
}
