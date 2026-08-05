// Copyright 2026 The Android Open Source Project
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

use android_rs::{
    ANativeWindow, ANativeWindow_acquire, ANativeWindow_fromSurface, ANativeWindow_getHeight,
    ANativeWindow_getWidth, ANativeWindow_release,
};
use jni::Env;
use jni::objects::JObject;
use std::ptr::NonNull;

#[derive(Debug)]
pub struct Surface {
    surface: NonNull<ANativeWindow>,
}

impl Surface {
    /// Creates a `Surface` from a Java `Surface` object.
    ///
    /// # Safety
    ///
    /// The caller must ensure that:
    /// - `env` is a valid JNI environment pointer.
    /// - `obj` is a valid Java `Surface` object reference (or null, which returns `None`).
    /// - The function is called from a thread that is attached to the JVM.
    pub fn from_java(env: &Env<'_>, obj: &JObject<'_>) -> Option<Self> {
        // SAFETY: The JNIEnv and JObject are safe wrappers guaranteeing validity of the pointers.
        let surface = unsafe { ANativeWindow_fromSurface(env.get_raw(), obj.as_raw()) };
        NonNull::new(surface as *mut _).map(|surface| Self { surface })
    }

    pub fn as_raw(&self) -> NonNull<ANativeWindow> {
        self.surface
    }

    pub fn width(&self) -> i32 {
        // SAFETY: The surface pointer is guaranteed to be valid during the lifetime of this struct.
        unsafe { ANativeWindow_getWidth(self.surface.as_ptr()) }
    }

    pub fn height(&self) -> i32 {
        // SAFETY: The surface pointer is guaranteed to be valid during the lifetime of this struct.
        unsafe { ANativeWindow_getHeight(self.surface.as_ptr()) }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        // SAFETY: Validated when instantiated
        unsafe { ANativeWindow_release(self.surface.as_ptr()) }
    }
}

impl Clone for Surface {
    fn clone(&self) -> Self {
        // SAFETY: Validated when instantiated
        unsafe { ANativeWindow_acquire(self.surface.as_ptr()) };
        Self { surface: self.surface }
    }
}

// SAFETY: *ANativeWindow can be moved between threads.
unsafe impl Send for Surface {}

// SAFETY: *ANativeWindow can be used from multiple threads concurrently.
unsafe impl Sync for Surface {}
