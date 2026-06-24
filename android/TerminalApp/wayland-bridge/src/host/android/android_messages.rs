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

use crate::ffi::events::MetaState;
use crate::messages::{
    WlHostElementState, WlHostFenceCompletion, WlHostMouseButton, WlHostPollRequest,
};
use calloop::channel;

pub enum AndroidFenceNotification {
    Completion(WlHostFenceCompletion),
    Connection(channel::Sender<WlHostPollRequest>),
}

#[derive(Debug)]
pub struct InputPoint {
    pub time: u32, // In ms, use the Android provided timestamp for this
    pub px: f64,
    pub py: f64,
}

#[derive(Debug)]
pub struct AndroidButtonMask {
    pub mask: u32,
}

#[derive(Debug)]
pub enum AndroidMouseEvent {
    Enter(InputPoint),
    Exit(InputPoint),
    Move(Vec<InputPoint>),
    ButtonPress(AndroidButtonMask, InputPoint),
    ButtonRelease(AndroidButtonMask, InputPoint),
    WheelScroll(Vec<(f32, f32, u32)>),
}

#[derive(Debug)]
pub struct MouseEvent {
    pub activity_id: u64,
    pub mouse_event: AndroidMouseEvent,
}

#[derive(Debug)]
pub enum AndroidEvent {
    Surface(SurfaceEvent),
    Key(KeyEvent),
    Mouse(MouseEvent),
}

#[derive(Debug)]
pub enum SurfaceEvent {
    Created {
        app_activity_id: u64,
        surface: crate::ffi::windows::Surface,
    },
    Changed {
        app_activity_id: u64,
        format: i32,
        width: i32,
        height: i32,
        tx: channel::SyncSender<()>,
    },
    Destroyed {
        app_activity_id: u64,
    },
}

#[derive(Debug)]
pub enum KeyEvent {
    // TODO: are enter/exit required here - yes but from pointer?
    Enter {
        app_activity_id: u64,
        serial: u32,
        keys: Vec<u32>,
    },
    Leave {
        app_activity_id: u64,
        serial: u32,
    },
    Key {
        app_activity_id: u64,
        time: u32,
        key: u32,
        state: WlHostElementState,
        meta_state: MetaState,
    },
}
