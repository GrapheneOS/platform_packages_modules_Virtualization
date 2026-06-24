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
use jni::JNIEnv;
use jni::JavaVM;
use jni::errors::Error;
use jni::objects::{JClass, JString};
use jni::sys::{jint, jlong, jobject};
use std::os::fd::IntoRawFd;
use std::sync::OnceLock;

use calloop::channel;

use super::android_event::android_event_send;
use super::android_input::{handle_android_key_event, handle_android_motion_event};
use super::android_messages::{AndroidEvent, SurfaceEvent};
use crate::compositor_native_entry;
use crate::host::android::android_messages::MouseEvent;

static JAVA_VM: OnceLock<JavaVM> = OnceLock::new();

pub fn call_within_jvm_env<F, T, E>(func: F) -> Result<T, E>
where
    F: FnOnce(&mut JNIEnv<'_>) -> Result<T, E>,
    E: From<Error>,
{
    // TODO: The capacity refers to local references. Figure out
    // the correct number for our use case. 10 was chosen randomly.
    JAVA_VM.get().unwrap().get_env().unwrap().with_local_frame(10, func)
}

// Feel free to copy a kotlin function's signature and ask gemini to
// write the jni call :)
pub fn send_toast(text: &str) {
    let mut env = JAVA_VM.get().unwrap().get_env().unwrap();
    let toast_text_jstring = env.new_string(text).unwrap();
    let _ = env
        .call_static_method(
            "com/android/virtualization/terminal/Application",
            "sendToast",
            "(Ljava/lang/String;)V",
            &[(&toast_text_jstring).into()],
        )
        .unwrap();
}

#[unsafe(no_mangle)]
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub extern "system" fn Java_com_android_virtualization_terminal_Application_motionEventHandler<
    'local,
>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    app_activity_id: jlong,
    java_motion_event: jobject,
) {
    // Safe because java_key_event parameter is not nullable in Kotlin side
    let ndk_motion_event =
        unsafe { ndk::event::MotionEvent::from_java(env.get_raw(), java_motion_event).unwrap() };

    if let Some(event) = handle_android_motion_event(&ndk_motion_event, app_activity_id as u64) {
        log::info!("activity_id: {}, motion_event: {:?}", app_activity_id, event);
        let mouse_event = AndroidEvent::Mouse(MouseEvent {
            activity_id: app_activity_id as u64,
            mouse_event: event,
        });
        android_event_send(mouse_event);
    }
}

#[unsafe(no_mangle)]
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub extern "system" fn Java_com_android_virtualization_terminal_Application_keyEventHandler<
    'local,
>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    app_activity_id: jlong,
    java_key_event: jobject,
) {
    log::trace!("rust: KeyEvent received from Android, handling");
    // Safe because java_key_event parameter is not nullable in Kotlin side
    let ndk_key_event =
        unsafe { ndk::event::KeyEvent::from_java(env.get_raw(), java_key_event).unwrap() };
    if let Some(event) = handle_android_key_event(&ndk_key_event, app_activity_id as u64) {
        log::info!("activity_id: {}, keyevent: {:?}", app_activity_id, event);
        android_event_send(event);
    }
}

// Slim JNI naming wrapper
#[unsafe(no_mangle)]
pub extern "system" fn Java_com_android_virtualization_terminal_Application_nativeEntry<'local>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
) {
    let jvm = env.get_java_vm().unwrap();
    JAVA_VM.set(jvm).unwrap();
    compositor_native_entry();
}

#[unsafe(no_mangle)]
#[allow(clippy::not_unsafe_ptr_arg_deref)]
pub extern "system" fn Java_com_android_virtualization_terminal_Application_waylandSurfaceCreated<
    'local,
>(
    env: JNIEnv<'local>,
    _class: JClass<'local>,
    app_activity_id: jlong,
    surface: jobject, // android.view.Surface
) {
    log::trace!("rust: waylandSurfaceCreated!");
    // The NDK's `NativeWindow` has a safe constructor that takes a JNI `jobject`
    // representing a `Surface`
    let native_window = unsafe {
        ndk::native_window::NativeWindow::from_surface(env.get_native_interface(), surface)
    };

    match native_window {
        Some(window) => {
            android_event_send(AndroidEvent::Surface(SurfaceEvent::Created {
                app_activity_id: app_activity_id as u64,
                surface: window,
            }));
        }
        None => log::error!("Failed to create ANativeWindow from surface"),
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_android_virtualization_terminal_Application_waylandSurfaceChanged<
    'local,
>(
    mut _env: JNIEnv<'local>,
    _class: JClass<'local>,
    app_activity_id: jlong,
    format: jint,
    width: jint,
    height: jint,
) {
    log::trace!("rust: waylandSurfaceChanged!");
    let (tx, rx) = channel::sync_channel(1);
    android_event_send(AndroidEvent::Surface(SurfaceEvent::Changed {
        app_activity_id: app_activity_id as u64,
        format,
        width,
        height,
        tx,
    }));
}

#[unsafe(no_mangle)]
pub extern "system" fn Java_com_android_virtualization_terminal_Application_waylandSurfaceEventNoArg<
    'local,
>(
    mut _env: JNIEnv<'local>,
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
    mut env: JNIEnv<'local>,
    _class: JClass<'local>,
    path: JString<'local>,
) -> jint {
    let path_str: String = match env.get_string(&path) {
        Ok(s) => s.into(),
        Err(e) => {
            log::error!("Failed to get path string: {:?}", e);
            return -1;
        }
    };

    let flags = rustix::fs::OFlags::PATH | rustix::fs::OFlags::CLOEXEC;
    match rustix::fs::open(&path_str, flags, rustix::fs::Mode::empty()) {
        Ok(fd) => fd.into_raw_fd(),
        Err(e) => {
            log::error!("Failed to open {} with O_PATH: {:?}", path_str, e);
            -1
        }
    }
}
