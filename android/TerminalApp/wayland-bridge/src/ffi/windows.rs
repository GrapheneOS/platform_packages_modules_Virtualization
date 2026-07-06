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
    ANativeWindow, ANativeWindow_acquire, ANativeWindow_fromSurface, ANativeWindow_release,
};
use std::ptr::NonNull;

#[derive(Debug)]
pub struct Surface {
    surface: NonNull<ANativeWindow>,
}

impl Surface {
    pub unsafe fn from_java(env: *mut jni::sys::JNIEnv, obj: jni::sys::jobject) -> Option<Self> {
        // SAFETY: A valid pointer is passed from Java, and verified by AMotionEvent_fromJava
        let surface = unsafe { ANativeWindow_fromSurface(env as *mut _, obj as *mut _) };
        NonNull::new(surface as *mut _).map(|surface| Self { surface })
    }

    pub fn as_raw(&self) -> NonNull<ANativeWindow> {
        self.surface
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
