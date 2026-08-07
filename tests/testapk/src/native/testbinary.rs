/*
 * Copyright 2024 The Android Open Source Project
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

//! A VM payload that exists to allow testing of the Rust wrapper for the VM payload APIs.

use anyhow::{Context, Result};
use com_android_microdroid_testservice::{
    aidl::com::android::microdroid::testservice::{
        IAppCallback::IAppCallback,
        ITestService::{BnTestService, ITestService, PORT},
    },
    binder::{
        BinderFeatures, ExceptionCode, Interface, IntoBinderResult, Result as BinderResult, Status,
        Strong,
    },
};
use log::{error, info};
use rustutils::android::system_properties;
use std::process::exit;
use std::string::String;
use std::vec::Vec;

vm_payload::main!(main);

// Entry point of the Service VM client.
fn main() {
    android_logger::init_once(
        android_logger::Config::default()
            .with_tag("microdroid_testlib_rust")
            .with_max_level(log::LevelFilter::Debug),
    );
    if let Err(e) = try_main() {
        error!("failed with {e:?}");
        exit(1);
    }
}

fn try_main() -> Result<()> {
    info!("Welcome to the Rust test binary");

    vm_payload::run_single_vsock_service(TestService::new_binder(), PORT.try_into()?)
}

struct TestService {}

impl Interface for TestService {}

impl TestService {
    fn new_binder() -> Strong<dyn ITestService> {
        BnTestService::new_binder(TestService {}, BinderFeatures::default())
    }
}

impl ITestService for TestService {
    fn quit(&self) -> BinderResult<()> {
        exit(0)
    }

    fn consumeMemory(&self, _size_bytes: i32) -> BinderResult<()> {
        unimplemented()
    }

    fn addInteger(&self, a: i32, b: i32) -> BinderResult<i32> {
        a.checked_add(b).ok_or_else(|| Status::new_exception(ExceptionCode::ILLEGAL_ARGUMENT, None))
    }

    fn getApkContentsPath(&self) -> BinderResult<String> {
        Ok(vm_payload::apk_contents_path().to_string_lossy().to_string())
    }

    fn getEncryptedStoragePath(&self) -> BinderResult<String> {
        Ok(vm_payload::encrypted_storage_path()
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or("".to_string()))
    }

    fn insecurelyExposeVmInstanceSecret(&self) -> BinderResult<Vec<u8>> {
        let mut secret = vec![0u8; 32];
        vm_payload::get_vm_instance_secret(b"identifier", secret.as_mut_slice());
        Ok(secret)
    }

    // Everything below here is unimplemented. Implementations may be added as needed.

    fn getEncryptedStorageSize(&self) -> BinderResult<i64> {
        unimplemented()
    }

    fn readProperty(&self, name: &str) -> BinderResult<String> {
        system_properties::read(name).map(|v| v.unwrap_or_default()).map_err(|e| {
            let message = format!("Failed to read property {name}: {e:?}");
            error!("{message}");
            let message_cstr = std::ffi::CString::new(message).unwrap();
            Status::new_service_specific_error(0, Some(&message_cstr))
        })
    }
    fn insecurelyExposeAttestationCdi(&self) -> BinderResult<Vec<u8>> {
        unimplemented()
    }
    fn getBcc(&self) -> BinderResult<Vec<u8>> {
        unimplemented()
    }
    fn runEchoReverseServer(&self) -> BinderResult<()> {
        unimplemented()
    }
    fn getEffectiveCapabilities(&self) -> BinderResult<Vec<String>> {
        unimplemented()
    }
    fn getUid(&self) -> BinderResult<i32> {
        unimplemented()
    }
    fn writeToFile(&self, _: &str, _: &str) -> BinderResult<()> {
        unimplemented()
    }
    fn readFromFile(&self, _: &str) -> BinderResult<String> {
        unimplemented()
    }
    fn getFilePermissions(&self, _: &str) -> BinderResult<i32> {
        unimplemented()
    }
    fn getMountFlags(&self, _: &str) -> BinderResult<i32> {
        unimplemented()
    }
    fn getPageSize(&self) -> BinderResult<i32> {
        unimplemented()
    }
    fn getNumCpus(&self) -> BinderResult<i32> {
        unimplemented()
    }
    fn requestCallback(&self, _: &Strong<dyn IAppCallback + 'static>) -> BinderResult<()> {
        unimplemented()
    }
    fn readLineFromConsole(&self) -> BinderResult<String> {
        unimplemented()
    }
    fn insecurelyReadPayloadRpData(&self) -> BinderResult<[u8; 32]> {
        unimplemented()
    }
    fn insecurelyWritePayloadRpData(&self, _: &[u8; 32]) -> BinderResult<()> {
        unimplemented()
    }
    fn isNewInstance(&self) -> BinderResult<bool> {
        unimplemented()
    }
    fn checkLibIcuIsAccessible(&self) -> BinderResult<()> {
        unimplemented()
    }
    fn requestEncryptedStoreSetup(&self) -> BinderResult<()> {
        unimplemented()
    }
    fn getHostname(&self) -> BinderResult<String> {
        unimplemented()
    }
    fn mountEncryptedAssets(&self, _: &str) -> BinderResult<String> {
        unimplemented()
    }
    fn getselinuxdomain(&self) -> BinderResult<String> {
        unimplemented()
    }
    fn startUdsServerWithData(&self, _: &str) -> BinderResult<()> {
        unimplemented()
    }
    fn startUdsClientAndGetData(&self) -> BinderResult<String> {
        unimplemented()
    }
    fn getPerUserEncryptedStoragePath(&self, _user_id: i32) -> BinderResult<String> {
        unimplemented()
    }
    fn waitForStorageState(&self, _target_state: i32) -> BinderResult<()> {
        unimplemented()
    }

    fn hasCpufreqPolicy0(&self) -> BinderResult<bool> {
        const CPU_FREQ_POLICY_PATH: &str = "/sys/devices/system/cpu/cpufreq/policy0";
        info!("checking if {CPU_FREQ_POLICY_PATH} exists");
        std::path::Path::new(CPU_FREQ_POLICY_PATH)
            .try_exists()
            .context("failed to check if {CPU_FREQ_POLICY_PATH} exists")
            .or_service_specific_exception(-1)
    }

    fn getKernelRelease(&self) -> BinderResult<String> {
        // SAFETY: libc::utsname contains only byte arrays and plain old data, so zeroed() is
        // sound.
        let mut utsname: libc::utsname = unsafe { std::mem::zeroed() };
        // SAFETY: libc::uname writes to the raw pointer which points to our valid local UTSName
        // stack variable.
        if unsafe { libc::uname(&mut utsname) } == 0 {
            // SAFETY: utsname.release is a C string null-terminated byte array correctly
            // populated by libc::uname.
            let release = unsafe { std::ffi::CStr::from_ptr(utsname.release.as_ptr()) };
            Ok(release.to_string_lossy().into_owned())
        } else {
            let message = "Failed to call libc::uname";
            error!("{message}");
            let message_cstr = std::ffi::CString::new(message).unwrap();
            Err(Status::new_service_specific_error(0, Some(&message_cstr)))
        }
    }

    fn getFileOwnerUid(&self, _path: &str) -> BinderResult<i32> {
        unimplemented()
    }
    fn getFileOwnerGid(&self, _path: &str) -> BinderResult<i32> {
        unimplemented()
    }
}

fn unimplemented<T>() -> BinderResult<T> {
    let message = c"Got a call to an unimplemented ITestService method in testbinary.rs";
    error!("{message:?}");
    Err(Status::new_exception(ExceptionCode::UNSUPPORTED_OPERATION, Some(message)))
}
