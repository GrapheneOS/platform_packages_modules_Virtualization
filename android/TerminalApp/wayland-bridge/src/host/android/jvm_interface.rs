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
use jni::errors::{Error, Result, ThrowRuntimeExAndDefault};
use jni::objects::{JClass, JString};
use jni::sys::{jint, jlong, jobject};
use jni::{Env, EnvUnowned, JavaVM};
use std::os::fd::IntoRawFd;

use super::android_event::android_event_send;
use super::android_input::{handle_android_key_event, handle_android_motion_event};
use super::android_messages::{AndroidEvent, SurfaceEvent};
use crate::compositor_native_entry;
use crate::host::android::android_messages::MouseEvent;

pub fn call_within_jvm_env<F, T, E>(func: F) -> std::result::Result<T, E>
where
    F: FnOnce(&mut Env<'_>) -> std::result::Result<T, E>,
    E: From<Error>,
{
    // TODO: The capacity refers to local references. Figure out
    // the correct number for our use case. 10 was chosen randomly.
    JavaVM::singleton().expect("JavaVM hasn't been initialized").with_local_frame(10, func)
}

#[unsafe(no_mangle)]
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub extern "system" fn Java_com_android_virtualization_terminal_Application_motionEventHandler<
    'local,
>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    app_activity_id: jlong,
    java_motion_event: jobject,
) {
    env.with_env(|env| -> Result<()> {
        // SAFETY: The JNIEnv and java_motion_event are valid pointers passed from Java.
        let ndk_motion_event = unsafe {
            crate::ffi::events::MotionEvent::from_java(env.get_raw() as *mut _, java_motion_event)
                .unwrap()
        };

        if let Some(event) = handle_android_motion_event(&ndk_motion_event, app_activity_id as u64)
        {
            log::info!("activity_id: {}, motion_event: {:?}", app_activity_id, event);
            let mouse_event = AndroidEvent::Mouse(MouseEvent {
                activity_id: app_activity_id as u64,
                mouse_event: event,
            });
            android_event_send(mouse_event);
        }
        Ok(())
    })
    .resolve::<ThrowRuntimeExAndDefault>();
}

#[unsafe(no_mangle)]
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub extern "system" fn Java_com_android_virtualization_terminal_Application_keyEventHandler<
    'local,
>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    app_activity_id: jlong,
    java_key_event: jobject,
) {
    log::trace!("rust: KeyEvent received from Android, handling");

    env.with_env(|env| -> Result<()> {
        // SAFETY: The JNIEnv and java_key_event are valid pointers passed from Java.
        let ndk_key_event = unsafe {
            crate::ffi::events::KeyEvent::from_java(env.get_raw() as *mut _, java_key_event)
                .unwrap()
        };
        if let Some(event) = handle_android_key_event(&ndk_key_event, app_activity_id as u64) {
            log::info!("activity_id: {}, keyevent: {:?}", app_activity_id, event);
            android_event_send(event);
        }
        Ok(())
    })
    .resolve::<ThrowRuntimeExAndDefault>();
}

// Slim JNI naming wrapper
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_android_virtualization_terminal_Application_nativeEntry<'local>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    files_dir: JString<'local>,
) {
    let files_dir_str: String = env
        .with_env(|env| -> Result<String> { env.get_string(&files_dir).map(String::from) })
        .resolve::<ThrowRuntimeExAndDefault>();

    // with_env() initialize JavaVM::singleton()
    env.with_env(|_env| -> Result<()> {
        compositor_native_entry(files_dir_str);
        Ok(())
    })
    .resolve::<ThrowRuntimeExAndDefault>()
}

#[unsafe(no_mangle)]
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub extern "system" fn Java_com_android_virtualization_terminal_Application_waylandSurfaceCreated<
    'local,
>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    app_activity_id: jlong,
    surface: jobject, // android.view.Surface
) {
    log::trace!("rust: waylandSurfaceCreated!");

    env.with_env(|env| -> Result<()> {
        if let Some(surface) =
            // SAFETY: The JNIEnv and surface are valid pointers passed from Java.
            unsafe {
                crate::ffi::windows::Surface::from_java(env.get_raw() as *mut _, surface)
            }
        {
            android_event_send(AndroidEvent::Surface(SurfaceEvent::Created {
                app_activity_id: app_activity_id as u64,
                surface,
            }));
        } else {
            log::error!("Failed to create ANativeWindow from surface");
        }
        Ok(())
    })
    .resolve::<ThrowRuntimeExAndDefault>();
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_android_virtualization_terminal_Application_waylandSurfaceChanged<
    'local,
>(
    mut _env: EnvUnowned<'local>,
    _class: JClass<'local>,
    app_activity_id: jlong,
    format: jint,
    width: jint,
    height: jint,
) {
    log::trace!("rust: waylandSurfaceChanged!");
    android_event_send(AndroidEvent::Surface(SurfaceEvent::Changed {
        app_activity_id: app_activity_id as u64,
        format,
        width,
        height,
    }));
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_android_virtualization_terminal_Application_waylandSurfaceEventNoArg<
    'local,
>(
    mut _env: EnvUnowned<'local>,
    _class: JClass<'local>,
    app_activity_id: jlong,
    event: jint,
) {
    log::trace!("rust: waylandSurfaceEventNoArg!");
    // event 1 means surface destroyed
    // event 2 means redraw needed, we don't handle this for now
    if event == 1 {
        android_event_send(AndroidEvent::Surface(SurfaceEvent::Destroyed {
            app_activity_id: app_activity_id as u64,
        }));
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_android_virtualization_terminal_Application_openSocketFileOPath<
    'local,
>(
    mut env: EnvUnowned<'local>,
    _class: JClass<'local>,
    path: JString<'local>,
) -> jint {
    let path_str: String = env
        .with_env(|env| -> Result<String> { env.get_string(&path).map(String::from) })
        .resolve::<ThrowRuntimeExAndDefault>();

    let flags = rustix::fs::OFlags::PATH | rustix::fs::OFlags::CLOEXEC;
    match rustix::fs::open(&path_str, flags, rustix::fs::Mode::empty()) {
        Ok(fd) => fd.into_raw_fd(),
        Err(e) => {
            log::error!("Failed to open {path_str:?} with O_PATH: {e:?}");
            -1
        }
    }
}
