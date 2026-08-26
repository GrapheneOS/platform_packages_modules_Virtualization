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
    AInputEvent, AInputEvent_release, AKeyEvent_fromJava, AKeyEvent_getAction,
    AKeyEvent_getEventTime, AKeyEvent_getKeyCode, AKeyEvent_getMetaState, AMotionEvent_fromJava,
    AMotionEvent_getAction, AMotionEvent_getAxisValue, AMotionEvent_getButtonState,
    AMotionEvent_getEventTime, AMotionEvent_getHistoricalAxisValue,
    AMotionEvent_getHistoricalEventTime, AMotionEvent_getHistoricalRawX,
    AMotionEvent_getHistoricalRawY, AMotionEvent_getHistoricalX, AMotionEvent_getHistoricalY,
    AMotionEvent_getHistorySize, AMotionEvent_getMetaState, AMotionEvent_getPointerCount,
    AMotionEvent_getRawX, AMotionEvent_getRawY, AMotionEvent_getX, AMotionEvent_getY,
};
use jni::Env;
use jni::objects::JObject;
use serde::{Deserialize, Serialize};
use std::os::raw::c_uint;
use std::ptr::NonNull;

pub struct MotionEvent {
    ptr: NonNull<AInputEvent>,
}

impl MotionEvent {
    /// Creates a `MotionEvent` from a Java `MotionEvent` object.
    ///
    /// # Safety
    ///
    /// The caller must ensure that:
    /// - `env` is a valid JNI environment pointer.
    /// - `obj` is a valid Java `MotionEvent` object reference (or null, which returns `None`).
    /// - The function is called from a thread that is attached to the JVM.
    pub fn from_java(env: &Env<'_>, obj: &JObject<'_>) -> Option<Self> {
        // SAFETY: The JNIEnv and JObject are safe wrappers guaranteeing validity of the pointers.
        let ptr = unsafe { AMotionEvent_fromJava(env.get_raw(), obj.as_raw()) };
        NonNull::new(ptr as *mut _).map(|ptr| Self { ptr })
    }

    pub fn event_time(&self) -> i64 {
        // SAFETY: Validated when instantiated
        unsafe { AMotionEvent_getEventTime(self.ptr.as_ptr()) }
    }

    pub fn source(&self) -> i32 {
        // SAFETY: Validated when instantiated
        unsafe { android_rs::AInputEvent_getSource(self.ptr.as_ptr()) }
    }

    pub fn pointer_count(&self) -> usize {
        // SAFETY: Validated when instantiated
        unsafe { AMotionEvent_getPointerCount(self.ptr.as_ptr()) }
    }

    pub fn action(&self) -> i32 {
        // SAFETY: Validated when instantiated
        unsafe { AMotionEvent_getAction(self.ptr.as_ptr()) }
    }

    pub fn button_state(&self) -> u32 {
        // SAFETY: Validated when instantiated
        unsafe { AMotionEvent_getButtonState(self.ptr.as_ptr()) as u32 }
    }

    pub fn meta_state(&self) -> u32 {
        // SAFETY: Validated when instantiated
        unsafe { AMotionEvent_getMetaState(self.ptr.as_ptr()) as u32 }
    }

    pub fn history_size(&self) -> usize {
        // SAFETY: Validated when instantiated
        unsafe { AMotionEvent_getHistorySize(self.ptr.as_ptr()) }
    }

    pub fn pointer_at_index(&self, index: usize) -> Pointer<'_> {
        Pointer { event: self, index }
    }

    pub fn history(&self) -> History<'_> {
        History { event: self, current: 0, size: self.history_size() }
    }
}

impl Drop for MotionEvent {
    fn drop(&mut self) {
        // SAFETY: Validated when instantiated
        unsafe { AInputEvent_release(self.ptr.as_ptr()) }
    }
}

pub struct Pointer<'a> {
    event: &'a MotionEvent,
    index: usize,
}

impl Pointer<'_> {
    pub fn x(&self) -> f32 {
        // SAFETY: Validated when instantiated
        unsafe { AMotionEvent_getX(self.event.ptr.as_ptr(), self.index) }
    }

    pub fn y(&self) -> f32 {
        // SAFETY: Validated when instantiated
        unsafe { AMotionEvent_getY(self.event.ptr.as_ptr(), self.index) }
    }

    pub fn raw_x(&self) -> f32 {
        // SAFETY: Validated when instantiated
        unsafe { AMotionEvent_getRawX(self.event.ptr.as_ptr(), self.index) }
    }

    pub fn raw_y(&self) -> f32 {
        // SAFETY: Validated when instantiated
        unsafe { AMotionEvent_getRawY(self.event.ptr.as_ptr(), self.index) }
    }

    pub fn axis_value(&self, axis: i32) -> f32 {
        // SAFETY: Validated when instantiated
        unsafe { AMotionEvent_getAxisValue(self.event.ptr.as_ptr(), axis, self.index) }
    }
}

pub struct History<'a> {
    event: &'a MotionEvent,
    current: usize,
    size: usize,
}

impl<'a> Iterator for History<'a> {
    type Item = HistoricalMotionEvent<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.current < self.size {
            let index = self.current;
            self.current += 1;
            Some(HistoricalMotionEvent { event: self.event, history_index: index })
        } else {
            None
        }
    }
}

pub struct HistoricalMotionEvent<'a> {
    event: &'a MotionEvent,
    history_index: usize,
}

impl HistoricalMotionEvent<'_> {
    pub fn event_time(&self) -> i64 {
        // SAFETY: Validated when instantiated
        unsafe { AMotionEvent_getHistoricalEventTime(self.event.ptr.as_ptr(), self.history_index) }
    }

    pub fn pointers(&self) -> HistoricalPointers<'_> {
        HistoricalPointers { hist_event: self, current: 0, size: self.event.pointer_count() }
    }
}

pub struct HistoricalPointers<'a> {
    hist_event: &'a HistoricalMotionEvent<'a>,
    current: usize,
    size: usize,
}

impl<'a> Iterator for HistoricalPointers<'a> {
    type Item = HistoricalPointer<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.current < self.size {
            let index = self.current;
            self.current += 1;
            Some(HistoricalPointer { hist_event: self.hist_event, pointer_index: index })
        } else {
            None
        }
    }
}

pub struct HistoricalPointer<'a> {
    hist_event: &'a HistoricalMotionEvent<'a>,
    pointer_index: usize,
}

impl HistoricalPointer<'_> {
    pub fn x(&self) -> f32 {
        // SAFETY: Validated when instantiated
        unsafe {
            AMotionEvent_getHistoricalX(
                self.hist_event.event.ptr.as_ptr(),
                self.pointer_index,
                self.hist_event.history_index,
            )
        }
    }

    pub fn y(&self) -> f32 {
        // SAFETY: Validated when instantiated
        unsafe {
            AMotionEvent_getHistoricalY(
                self.hist_event.event.ptr.as_ptr(),
                self.pointer_index,
                self.hist_event.history_index,
            )
        }
    }

    pub fn raw_x(&self) -> f32 {
        // SAFETY: Validated when instantiated
        unsafe {
            AMotionEvent_getHistoricalRawX(
                self.hist_event.event.ptr.as_ptr(),
                self.pointer_index,
                self.hist_event.history_index,
            )
        }
    }

    pub fn raw_y(&self) -> f32 {
        // SAFETY: Validated when instantiated
        unsafe {
            AMotionEvent_getHistoricalRawY(
                self.hist_event.event.ptr.as_ptr(),
                self.pointer_index,
                self.hist_event.history_index,
            )
        }
    }

    pub fn pointer_index(&self) -> usize {
        self.pointer_index
    }

    pub fn axis_value(&self, axis: i32) -> f32 {
        // SAFETY: Validated when instantiated
        unsafe {
            AMotionEvent_getHistoricalAxisValue(
                self.hist_event.event.ptr.as_ptr(),
                axis,
                self.pointer_index,
                self.hist_event.history_index,
            )
        }
    }
}

pub struct KeyEvent {
    ptr: NonNull<AInputEvent>,
}

impl KeyEvent {
    /// Creates a `KeyEvent` from a Java `KeyEvent` object.
    ///
    /// # Safety
    ///
    /// The caller must ensure that:
    /// - `env` is a valid JNI environment pointer.
    /// - `obj` is a valid Java `KeyEvent` object reference (or null, which returns `None`).
    /// - The function is called from a thread that is attached to the JVM.
    pub fn from_java(env: &Env<'_>, obj: &JObject<'_>) -> Option<Self> {
        // SAFETY: The JNIEnv and JObject are safe wrappers guaranteeing validity of the pointers.
        let ptr = unsafe { AKeyEvent_fromJava(env.get_raw(), obj.as_raw()) };
        NonNull::new(ptr as *mut _).map(|ptr| Self { ptr })
    }

    pub fn action(&self) -> i32 {
        // SAFETY: Validated when instantiated
        unsafe { AKeyEvent_getAction(self.ptr.as_ptr()) }
    }

    pub fn key_code(&self) -> i32 {
        // SAFETY: Validated when instantiated
        unsafe { AKeyEvent_getKeyCode(self.ptr.as_ptr()) }
    }

    pub fn meta_state(&self) -> MetaState {
        // SAFETY: Validated when instantiated
        unsafe { MetaState { state: AKeyEvent_getMetaState(self.ptr.as_ptr()) as c_uint } }
    }

    pub fn event_time(&self) -> i64 {
        // SAFETY: Validated when instantiated
        unsafe { AKeyEvent_getEventTime(self.ptr.as_ptr()) }
    }
}

impl Drop for KeyEvent {
    fn drop(&mut self) {
        // SAFETY: Validated when instantiated
        unsafe { AInputEvent_release(self.ptr.as_ptr()) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct MetaState {
    state: c_uint,
}

impl MetaState {
    pub fn shift_on(&self) -> bool {
        (self.state & android_rs::AMETA_SHIFT_ON) != 0
    }

    pub fn shift_left_on(&self) -> bool {
        (self.state & android_rs::AMETA_SHIFT_LEFT_ON) != 0
    }

    pub fn alt_on(&self) -> bool {
        (self.state & android_rs::AMETA_ALT_ON) != 0
    }

    pub fn alt_left_on(&self) -> bool {
        (self.state & android_rs::AMETA_ALT_LEFT_ON) != 0
    }

    pub fn meta_on(&self) -> bool {
        (self.state & android_rs::AMETA_META_ON) != 0
    }

    pub fn meta_left_on(&self) -> bool {
        (self.state & android_rs::AMETA_META_LEFT_ON) != 0
    }

    pub fn ctrl_on(&self) -> bool {
        (self.state & android_rs::AMETA_CTRL_ON) != 0
    }

    pub fn ctrl_left_on(&self) -> bool {
        (self.state & android_rs::AMETA_CTRL_LEFT_ON) != 0
    }
}
