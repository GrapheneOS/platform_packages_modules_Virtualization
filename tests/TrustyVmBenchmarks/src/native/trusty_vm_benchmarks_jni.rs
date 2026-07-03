/*
 * Copyright (c) 2026, The Android Open Source Project
 *
 * Licensed under the Apache License, Version 2.0 (the "License");
 * you may not use this file except in compliance with the License.
 * You may obtain a copy of the License at
 *
 *     http://www.apache.org/licenses/LICENSE-2.0
 *
 * Unless required by applicable law or agreed to in writing, software
 * distributed under the License is distributed on an "AS IS" BASIS,
 * WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
 * See the License for the specific language governing permissions and
 * limitations under the License.
 */

//! JNI bindings to call into `run_vm` from Java.

use anyhow::{Context, Result, anyhow};
use jni::JNIEnv;
use jni::objects::{JClass, JString};
use jni::sys::{jboolean, jlong};
use log::{debug, error, info};
use once_cell::sync::Lazy;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::thread::sleep;
use std::time::{Duration, Instant};
use vm_launcher::{
    VmConfig, create_log_writer, parse_rpc_service_configs, register_accessors, run_vm,
};

const DEFAULT_VM_BOOT_WAIT_SECS: u64 = 5;
static RUNNING_VM: Lazy<Mutex<Option<vmclient::VmInstance>>> = Lazy::new(|| Mutex::new(None));
const ERROR_BOOT: jlong = -1;
const ERROR_RPC_REGISTRATION: jlong = -2;
const ERROR_JNI: jlong = -3;

type VmBootResult<T> = std::result::Result<T, VmBootError>;

#[derive(Debug)]
enum VmBootError {
    Boot(anyhow::Error),
    RpcRegistration(anyhow::Error),
    Jni(anyhow::Error),
}

impl VmBootError {
    fn error_code(&self) -> jlong {
        match self {
            Self::Boot(_err) => ERROR_BOOT,
            Self::RpcRegistration(_err) => ERROR_RPC_REGISTRATION,
            Self::Jni(_err) => ERROR_JNI,
        }
    }
}

impl From<anyhow::Error> for VmBootError {
    fn from(err: anyhow::Error) -> Self {
        Self::Boot(err)
    }
}

impl From<jni::errors::Error> for VmBootError {
    fn from(err: jni::errors::Error) -> Self {
        Self::Jni(err.into())
    }
}

/// Initializes the logger. Called once from Java's static block.
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_android_trusty_vm_benchmarks_TrustyJni_init(
    _env: JNIEnv,
    _class: JClass,
) {
    android_logger::init_once(
        android_logger::Config::default()
            .with_tag("trusty_benchmarks_jni")
            .with_max_level(log::LevelFilter::Debug),
    );
}

/// Boots up trusty vm
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_android_trusty_vm_benchmarks_TrustyJni_bootVm(
    mut env: JNIEnv,
    _class: JClass,
    kernel_path: JString,
    rpc_service_config: JString,
    vm_name: JString,
) -> jlong {
    let vm_name: String = match env.get_string(&vm_name) {
        Ok(value) => value.into(),
        Err(e) => {
            error!("vm_name value not found {e:?}");
            return ERROR_JNI;
        }
    };

    try_run_vm(env, kernel_path, rpc_service_config, vm_name.clone())
        .inspect(|_| info!("{vm_name} VM booted successfully."))
        .inspect_err(|e| error!("failed to boot {vm_name} VM: {e:?}"))
        .unwrap_or_else(|e| e.error_code())
}

fn try_run_vm(
    mut env: JNIEnv,
    kernel_path: JString,
    rpc_service_config: JString,
    vm_name: String,
) -> VmBootResult<jlong> {
    let kernel_path: String = env.get_string(&kernel_path)?.into();

    debug!("Starting {vm_name} VM for benchmark");
    let console_out = create_log_writer("test_trusty_vm")?;

    // Creates only one pipe and one thread for efficiency.
    let log_out = console_out.try_clone().context("Failed to clone console_out fd for log_out")?;

    let config = VmConfig {
        kernel: PathBuf::from(kernel_path),
        protected: true,
        name: vm_name,
        memory_size_mib: 16,
        console_out: Some(console_out),
        log: Some(log_out),
        ..Default::default()
    };
    let start = Instant::now();
    let mut rpc_binder_latency = 0;
    let vm = run_vm(config).context("failed to boot VM")?;
    let rpc_service_config_str: String = env.get_string(&rpc_service_config)?.into();

    if !rpc_service_config_str.is_empty() {
        let rpc_service_config_path = Path::new(&rpc_service_config_str);
        check_vm_connectivity(&vm, rpc_service_config_path)
            .context("failed to check connectivity to vm")
            .map_err(VmBootError::RpcRegistration)?;
        rpc_binder_latency =
            start.elapsed().as_millis().try_into().context("duration overflowed jlong range")?;
    } else {
        debug!("rpc_service_config not found. sleeping for {} secs", DEFAULT_VM_BOOT_WAIT_SECS);
        sleep(Duration::from_secs(DEFAULT_VM_BOOT_WAIT_SECS));
    }

    let mut guard =
        RUNNING_VM.lock().map_err(|e| anyhow!("RUNNING_VM mutex is poisoned {:?}", e))?;
    *guard = Some(vm);
    Ok(rpc_binder_latency)
}

fn check_vm_connectivity(vm: &vmclient::VmInstance, rpc_service_config_path: &Path) -> Result<()> {
    register_accessors(vm, rpc_service_config_path)?;
    let configs = parse_rpc_service_configs(rpc_service_config_path)?;

    let rpc_service_name = configs[0].internal_rpc_service_name.clone();
    let accessor_service_name = configs[0].accessor_name.clone();

    let _accessor_provider =
        binder::AccessorProvider::new(std::slice::from_ref(&rpc_service_name), move |s| {
            binder::wait_for_service(&accessor_service_name.clone())
                .and_then(|service| binder::Accessor::from_binder(s, service))
        })
        .with_context(|| {
            format!("failed to create accessor provider for '{}'", &rpc_service_name)
        })?;

    let _vm_service = binder::get_service(&rpc_service_name)
        .with_context(|| format!("failed to access service {}", &rpc_service_name))?;
    Ok(())
}

/// Shuts down security_vm
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_android_trusty_vm_benchmarks_TrustyJni_shutdownVm(
    _env: JNIEnv,
    _class: JClass,
) -> jboolean {
    try_shutdown_vm()
        .inspect(|_| info!("Vm shutdown successfully"))
        .inspect_err(|e| error!("failed to shutdown VM : {e:?}"))
        .is_ok()
        .into()
}

fn try_shutdown_vm() -> Result<()> {
    let mut guard =
        RUNNING_VM.lock().map_err(|e| anyhow!("RUNNING_VM mutex is poisoned {:?}", e))?;
    if let Some(vm_instance) = guard.take() {
        vm_instance.stop()?;
    }
    Ok(())
}
