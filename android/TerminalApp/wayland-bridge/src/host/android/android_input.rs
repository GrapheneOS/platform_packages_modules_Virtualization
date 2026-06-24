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

use crate::ffi::events::{KeyEvent as NdkKeyEvent, MotionEvent};
use evdev::KeyCode as LinuxKeyCode;

use crate::host::android::android_messages::{AndroidButtonMask, AndroidEvent, KeyEvent};
use crate::host::android::android_messages::{AndroidMouseEvent, InputPoint};
use crate::host::bit_to_symbol_map::BitToValue;
use crate::host::host_application::WlHostApplication;
use crate::messages::{WlHostElementState, WlHostMouseButton};

const WHEEL_SCROLL_MULTIPLIER: f32 = 15.0;

pub fn handle_android_motion_event(
    motion_event: &MotionEvent,
    app_activity_id: u64,
) -> Option<AndroidMouseEvent> {
    // convert nanosec to millisec
    let time_ms = (motion_event.event_time() / 1_000_000) as u32;

    // android supports multi-touch, ignore this for now
    let pointer_idx = 0;

    let x = motion_event.pointer_at_index(pointer_idx).x() as f64;
    let y = motion_event.pointer_at_index(pointer_idx).y() as f64;
    let raw_x = motion_event.pointer_at_index(pointer_idx).raw_x() as f64;
    let raw_y = motion_event.pointer_at_index(pointer_idx).raw_y() as f64;
    let source = motion_event.source() as u32;

    let input_point = InputPoint { time: time_ms, px: x, py: y };

    log::debug!("handling android motion event at time: {} for source {:?}", time_ms, source);
    log::debug!("pointer count on motion event: {}", motion_event.pointer_count());

    let action = (motion_event.action() & android_rs::AMOTION_EVENT_ACTION_MASK as i32) as u32;

    match action {
        android_rs::AMOTION_EVENT_ACTION_HOVER_ENTER => {
            log::debug!(
                "should emit wl_pointer::Event::Enter, x: {}, y: {}, activity_id: {}",
                x,
                y,
                app_activity_id
            );

            Some(AndroidMouseEvent::Enter(input_point))
        }
        android_rs::AMOTION_EVENT_ACTION_HOVER_EXIT => {
            log::debug!("should emit wl_pointer::Event::Exit, activity_id: {}", app_activity_id);

            Some(AndroidMouseEvent::Exit(input_point))
        }
        android_rs::AMOTION_EVENT_ACTION_HOVER_MOVE | android_rs::AMOTION_EVENT_ACTION_MOVE => {
            let mut events = Vec::new();

            for motion_evt in motion_event.history() {
                let historical_event_time = (motion_evt.event_time() / 1_000_000) as u32;

                for pointer in motion_evt.pointers() {
                    let pos_x = pointer.x();
                    let pos_y = pointer.y();
                    let raw_x = pointer.raw_x();
                    let raw_y = pointer.raw_y();
                    let pointer_index = pointer.pointer_index();
                    let input_point = InputPoint {
                        time: historical_event_time,
                        px: pos_x as f64,
                        py: pos_y as f64,
                    };

                    log::debug!(
                        "pointer {}: px: {} py: {} rawx: {} rawy: {}",
                        pointer_index,
                        pos_x,
                        pos_y,
                        raw_x,
                        raw_y
                    );
                    log::debug!("pointer {}: time = {}", pointer_index, historical_event_time);

                    // Only forward the events from the very first pointer
                    if pointer_index == 0 {
                        events.push(input_point);
                    }
                }
            }

            events.push(input_point);
            log::debug!(
                "should emit wl_pointer::Event::Motion, x: {}, y: {}, raw_x: {}, raw_y: {}, activity_id: {}",
                x,
                y,
                raw_x,
                raw_y,
                app_activity_id
            );

            log::debug!("for action_move, size of history: {}", motion_event.history_size());
            Some(AndroidMouseEvent::Move(events))
        }
        android_rs::AMOTION_EVENT_ACTION_DOWN | android_rs::AMOTION_EVENT_ACTION_BUTTON_PRESS => {
            // per gemini, android will often send down for first button press and button_press for
            // subsequent ones
            let button_mask = if source == android_rs::AINPUT_SOURCE_MOUSE
                || source == android_rs::AINPUT_SOURCE_TOUCHPAD
            {
                AndroidButtonMask { mask: motion_event.button_state() }
            } else {
                AndroidButtonMask { mask: 0 }
            };

            log::debug!(
                "should emit wl_pointer::Event::Pressed, button: {:?}, activity_id: {}",
                button_mask,
                app_activity_id
            );
            log::debug!("likely this should translate into motion + button smithay events");
            Some(AndroidMouseEvent::ButtonPress(button_mask, input_point))
        }
        android_rs::AMOTION_EVENT_ACTION_UP | android_rs::AMOTION_EVENT_ACTION_BUTTON_RELEASE => {
            let button_mask = if source == android_rs::AINPUT_SOURCE_MOUSE
                || source == android_rs::AINPUT_SOURCE_TOUCHPAD
            {
                AndroidButtonMask { mask: motion_event.button_state() }
            } else {
                AndroidButtonMask { mask: 0 }
            };

            log::debug!(
                "should emit wl_pointer::Event::Released, button: {:?}, activity_id: {}",
                button_mask,
                app_activity_id
            );
            Some(AndroidMouseEvent::ButtonRelease(button_mask, input_point))
        }
        android_rs::AMOTION_EVENT_ACTION_SCROLL => {
            let mut scroll_events = Vec::new();

            for evt in motion_event.history() {
                let historical_event_time = (evt.event_time() / 1_000_000) as u32;

                for pointer in evt.pointers() {
                    let v_scroll = pointer
                        .axis_value(android_rs::AMOTION_EVENT_AXIS_VSCROLL as i32)
                        * WHEEL_SCROLL_MULTIPLIER;
                    let h_scroll = pointer
                        .axis_value(android_rs::AMOTION_EVENT_AXIS_HSCROLL as i32)
                        * WHEEL_SCROLL_MULTIPLIER;
                    let pointer_index = pointer.pointer_index();

                    log::debug!("pointer {}: vs: {} hs: {}", pointer_index, v_scroll, h_scroll);
                    log::debug!("pointer {}: time = {}", pointer_index, historical_event_time);

                    // Only log the events for the first pointer
                    if pointer_index == 0 {
                        scroll_events.push((h_scroll, v_scroll, historical_event_time));
                    }
                }
            }

            let v_scroll = motion_event
                .pointer_at_index(pointer_idx)
                .axis_value(android_rs::AMOTION_EVENT_AXIS_VSCROLL as i32)
                * WHEEL_SCROLL_MULTIPLIER;
            let h_scroll = motion_event
                .pointer_at_index(pointer_idx)
                .axis_value(android_rs::AMOTION_EVENT_AXIS_HSCROLL as i32)
                * WHEEL_SCROLL_MULTIPLIER;

            scroll_events.push((h_scroll, v_scroll, time_ms));

            // Android scroll values are usually -1.0 to 1.0. Will need to scale these
            // to Wayland "discrete" steps (e.g., 15.0 or 120.0 per tick).
            log::debug!(
                "should emit wl_pointer::Event::Axis, time: {}, v_scroll: {}, h_scroll: {}, activity_id: {}",
                time_ms,
                v_scroll,
                h_scroll,
                app_activity_id
            );
            Some(AndroidMouseEvent::WheelScroll(scroll_events))
        }
        _ => None,
    }
}

pub fn handle_android_key_event(
    key_event: &NdkKeyEvent,
    app_activity_id: u64,
) -> Option<AndroidEvent> {
    let action = key_event.action() as u32;
    // convert nanosec to millisec
    let event_time = (key_event.event_time() / 1_000_000) as u32;

    let state = match action {
        android_rs::AKEY_EVENT_ACTION_DOWN => WlHostElementState::Pressed,
        android_rs::AKEY_EVENT_ACTION_UP => WlHostElementState::Released,
        // We don't map repeat for now, unless it's needed after testing
        _ => return None,
    };

    let Some(linux_key) = map_android_enum_to_linux(key_event.key_code()) else {
        // Drop unmapped keycodes
        log::warn!("Dropping unknown keycode: {:#?}", key_event.key_code());
        return None;
    };

    Some(AndroidEvent::Key(KeyEvent::Key {
        app_activity_id: app_activity_id,
        time: event_time,
        // evdev is 8 off from xkb
        key: u32::from(linux_key.code()) + 8,
        state: state,
        meta_state: key_event.meta_state().into(),
    }))
}

/// Exhaustive Enum Mapping
/// Maps `android_rs::AKEYCODE_*` -> `evdev::Key`
fn map_android_enum_to_linux(code: i32) -> Option<LinuxKeyCode> {
    match code as u32 {
        // --- Alphabet ---
        android_rs::AKEYCODE_A => Some(LinuxKeyCode::KEY_A),
        android_rs::AKEYCODE_B => Some(LinuxKeyCode::KEY_B),
        android_rs::AKEYCODE_C => Some(LinuxKeyCode::KEY_C),
        android_rs::AKEYCODE_D => Some(LinuxKeyCode::KEY_D),
        android_rs::AKEYCODE_E => Some(LinuxKeyCode::KEY_E),
        android_rs::AKEYCODE_F => Some(LinuxKeyCode::KEY_F),
        android_rs::AKEYCODE_G => Some(LinuxKeyCode::KEY_G),
        android_rs::AKEYCODE_H => Some(LinuxKeyCode::KEY_H),
        android_rs::AKEYCODE_I => Some(LinuxKeyCode::KEY_I),
        android_rs::AKEYCODE_J => Some(LinuxKeyCode::KEY_J),
        android_rs::AKEYCODE_K => Some(LinuxKeyCode::KEY_K),
        android_rs::AKEYCODE_L => Some(LinuxKeyCode::KEY_L),
        android_rs::AKEYCODE_M => Some(LinuxKeyCode::KEY_M),
        android_rs::AKEYCODE_N => Some(LinuxKeyCode::KEY_N),
        android_rs::AKEYCODE_O => Some(LinuxKeyCode::KEY_O),
        android_rs::AKEYCODE_P => Some(LinuxKeyCode::KEY_P),
        android_rs::AKEYCODE_Q => Some(LinuxKeyCode::KEY_Q),
        android_rs::AKEYCODE_R => Some(LinuxKeyCode::KEY_R),
        android_rs::AKEYCODE_S => Some(LinuxKeyCode::KEY_S),
        android_rs::AKEYCODE_T => Some(LinuxKeyCode::KEY_T),
        android_rs::AKEYCODE_U => Some(LinuxKeyCode::KEY_U),
        android_rs::AKEYCODE_V => Some(LinuxKeyCode::KEY_V),
        android_rs::AKEYCODE_W => Some(LinuxKeyCode::KEY_W),
        android_rs::AKEYCODE_X => Some(LinuxKeyCode::KEY_X),
        android_rs::AKEYCODE_Y => Some(LinuxKeyCode::KEY_Y),
        android_rs::AKEYCODE_Z => Some(LinuxKeyCode::KEY_Z),

        // --- Numbers ---
        android_rs::AKEYCODE_0 => Some(LinuxKeyCode::KEY_0),
        android_rs::AKEYCODE_1 => Some(LinuxKeyCode::KEY_1),
        android_rs::AKEYCODE_2 => Some(LinuxKeyCode::KEY_2),
        android_rs::AKEYCODE_3 => Some(LinuxKeyCode::KEY_3),
        android_rs::AKEYCODE_4 => Some(LinuxKeyCode::KEY_4),
        android_rs::AKEYCODE_5 => Some(LinuxKeyCode::KEY_5),
        android_rs::AKEYCODE_6 => Some(LinuxKeyCode::KEY_6),
        android_rs::AKEYCODE_7 => Some(LinuxKeyCode::KEY_7),
        android_rs::AKEYCODE_8 => Some(LinuxKeyCode::KEY_8),
        android_rs::AKEYCODE_9 => Some(LinuxKeyCode::KEY_9),

        // --- Modifiers ---
        android_rs::AKEYCODE_SHIFT_LEFT => Some(LinuxKeyCode::KEY_LEFTSHIFT),
        android_rs::AKEYCODE_SHIFT_RIGHT => Some(LinuxKeyCode::KEY_RIGHTSHIFT),
        android_rs::AKEYCODE_CTRL_LEFT => Some(LinuxKeyCode::KEY_LEFTCTRL),
        android_rs::AKEYCODE_CTRL_RIGHT => Some(LinuxKeyCode::KEY_RIGHTCTRL),
        android_rs::AKEYCODE_ALT_LEFT => Some(LinuxKeyCode::KEY_LEFTALT),
        android_rs::AKEYCODE_ALT_RIGHT => Some(LinuxKeyCode::KEY_RIGHTALT),
        android_rs::AKEYCODE_META_LEFT => Some(LinuxKeyCode::KEY_LEFTMETA),
        android_rs::AKEYCODE_META_RIGHT => Some(LinuxKeyCode::KEY_RIGHTMETA),
        android_rs::AKEYCODE_CAPS_LOCK => Some(LinuxKeyCode::KEY_CAPSLOCK),
        android_rs::AKEYCODE_ESCAPE => Some(LinuxKeyCode::KEY_ESC),

        // --- Navigation & Editing ---
        android_rs::AKEYCODE_ENTER => Some(LinuxKeyCode::KEY_ENTER),
        android_rs::AKEYCODE_DEL => Some(LinuxKeyCode::KEY_BACKSPACE),
        android_rs::AKEYCODE_FORWARD_DEL => Some(LinuxKeyCode::KEY_DELETE),
        android_rs::AKEYCODE_TAB => Some(LinuxKeyCode::KEY_TAB),
        android_rs::AKEYCODE_SPACE => Some(LinuxKeyCode::KEY_SPACE),
        android_rs::AKEYCODE_DPAD_UP => Some(LinuxKeyCode::KEY_UP),
        android_rs::AKEYCODE_DPAD_DOWN => Some(LinuxKeyCode::KEY_DOWN),
        android_rs::AKEYCODE_DPAD_LEFT => Some(LinuxKeyCode::KEY_LEFT),
        android_rs::AKEYCODE_DPAD_RIGHT => Some(LinuxKeyCode::KEY_RIGHT),
        android_rs::AKEYCODE_MOVE_HOME => Some(LinuxKeyCode::KEY_HOME),
        android_rs::AKEYCODE_MOVE_END => Some(LinuxKeyCode::KEY_END),
        android_rs::AKEYCODE_PAGE_UP => Some(LinuxKeyCode::KEY_PAGEUP),
        android_rs::AKEYCODE_PAGE_DOWN => Some(LinuxKeyCode::KEY_PAGEDOWN),
        android_rs::AKEYCODE_INSERT => Some(LinuxKeyCode::KEY_INSERT),

        // --- Function Keys ---
        android_rs::AKEYCODE_F1 => Some(LinuxKeyCode::KEY_F1),
        android_rs::AKEYCODE_F2 => Some(LinuxKeyCode::KEY_F2),
        android_rs::AKEYCODE_F3 => Some(LinuxKeyCode::KEY_F3),
        android_rs::AKEYCODE_F4 => Some(LinuxKeyCode::KEY_F4),
        android_rs::AKEYCODE_F5 => Some(LinuxKeyCode::KEY_F5),
        android_rs::AKEYCODE_F6 => Some(LinuxKeyCode::KEY_F6),
        android_rs::AKEYCODE_F7 => Some(LinuxKeyCode::KEY_F7),
        android_rs::AKEYCODE_F8 => Some(LinuxKeyCode::KEY_F8),
        android_rs::AKEYCODE_F9 => Some(LinuxKeyCode::KEY_F9),
        android_rs::AKEYCODE_F10 => Some(LinuxKeyCode::KEY_F10),
        android_rs::AKEYCODE_F11 => Some(LinuxKeyCode::KEY_F11),
        android_rs::AKEYCODE_F12 => Some(LinuxKeyCode::KEY_F12),

        // --- Punctuation ---
        android_rs::AKEYCODE_MINUS => Some(LinuxKeyCode::KEY_MINUS),
        android_rs::AKEYCODE_EQUALS => Some(LinuxKeyCode::KEY_EQUAL),
        android_rs::AKEYCODE_LEFT_BRACKET => Some(LinuxKeyCode::KEY_LEFTBRACE),
        android_rs::AKEYCODE_RIGHT_BRACKET => Some(LinuxKeyCode::KEY_RIGHTBRACE),
        android_rs::AKEYCODE_BACKSLASH => Some(LinuxKeyCode::KEY_BACKSLASH),
        android_rs::AKEYCODE_SEMICOLON => Some(LinuxKeyCode::KEY_SEMICOLON),
        android_rs::AKEYCODE_APOSTROPHE => Some(LinuxKeyCode::KEY_APOSTROPHE),
        android_rs::AKEYCODE_SLASH => Some(LinuxKeyCode::KEY_SLASH),
        android_rs::AKEYCODE_COMMA => Some(LinuxKeyCode::KEY_COMMA),
        android_rs::AKEYCODE_PERIOD => Some(LinuxKeyCode::KEY_DOT),
        android_rs::AKEYCODE_GRAVE => Some(LinuxKeyCode::KEY_GRAVE),

        // --- Numpad ---
        android_rs::AKEYCODE_NUMPAD_0 => Some(LinuxKeyCode::KEY_KP0),
        android_rs::AKEYCODE_NUMPAD_1 => Some(LinuxKeyCode::KEY_KP1),
        android_rs::AKEYCODE_NUMPAD_2 => Some(LinuxKeyCode::KEY_KP2),
        android_rs::AKEYCODE_NUMPAD_3 => Some(LinuxKeyCode::KEY_KP3),
        android_rs::AKEYCODE_NUMPAD_4 => Some(LinuxKeyCode::KEY_KP4),
        android_rs::AKEYCODE_NUMPAD_5 => Some(LinuxKeyCode::KEY_KP5),
        android_rs::AKEYCODE_NUMPAD_6 => Some(LinuxKeyCode::KEY_KP6),
        android_rs::AKEYCODE_NUMPAD_7 => Some(LinuxKeyCode::KEY_KP7),
        android_rs::AKEYCODE_NUMPAD_8 => Some(LinuxKeyCode::KEY_KP8),
        android_rs::AKEYCODE_NUMPAD_9 => Some(LinuxKeyCode::KEY_KP9),
        android_rs::AKEYCODE_NUMPAD_DIVIDE => Some(LinuxKeyCode::KEY_KPSLASH),
        android_rs::AKEYCODE_NUMPAD_MULTIPLY => Some(LinuxKeyCode::KEY_KPASTERISK),
        android_rs::AKEYCODE_NUMPAD_SUBTRACT => Some(LinuxKeyCode::KEY_KPMINUS),
        android_rs::AKEYCODE_NUMPAD_ADD => Some(LinuxKeyCode::KEY_KPPLUS),
        android_rs::AKEYCODE_NUMPAD_DOT => Some(LinuxKeyCode::KEY_KPDOT),
        android_rs::AKEYCODE_NUMPAD_ENTER => Some(LinuxKeyCode::KEY_KPENTER),
        android_rs::AKEYCODE_NUM_LOCK => Some(LinuxKeyCode::KEY_NUMLOCK),

        // --- Android Specials mapped to Linux Standards ---
        android_rs::AKEYCODE_BACK => Some(LinuxKeyCode::KEY_BACK),
        android_rs::AKEYCODE_HOME => Some(LinuxKeyCode::KEY_HOMEPAGE),
        android_rs::AKEYCODE_MENU => Some(LinuxKeyCode::KEY_MENU),
        android_rs::AKEYCODE_SEARCH => Some(LinuxKeyCode::KEY_SEARCH),
        android_rs::AKEYCODE_APP_SWITCH => None, // Map 'Recents' to a programmable key

        // --- Media Keys ---
        android_rs::AKEYCODE_VOLUME_UP => Some(LinuxKeyCode::KEY_VOLUMEUP),
        android_rs::AKEYCODE_VOLUME_DOWN => Some(LinuxKeyCode::KEY_VOLUMEDOWN),
        android_rs::AKEYCODE_VOLUME_MUTE => Some(LinuxKeyCode::KEY_MUTE),
        android_rs::AKEYCODE_MEDIA_PLAY_PAUSE => Some(LinuxKeyCode::KEY_PLAYPAUSE),
        android_rs::AKEYCODE_MEDIA_STOP => Some(LinuxKeyCode::KEY_STOP),
        android_rs::AKEYCODE_MEDIA_NEXT => Some(LinuxKeyCode::KEY_NEXTSONG),
        android_rs::AKEYCODE_MEDIA_PREVIOUS => Some(LinuxKeyCode::KEY_PREVIOUSSONG),

        // Catch-all
        _ => None,
    }
}

pub fn mouse_symbol_map() -> Vec<BitToValue<WlHostMouseButton>> {
    let primary = (android_rs::AMOTION_EVENT_BUTTON_PRIMARY as u32).trailing_zeros();
    let secondary = (android_rs::AMOTION_EVENT_BUTTON_SECONDARY as u32).trailing_zeros();
    let tertiary = (android_rs::AMOTION_EVENT_BUTTON_TERTIARY as u32).trailing_zeros();
    let back = (android_rs::AMOTION_EVENT_BUTTON_BACK as u32).trailing_zeros();
    let forward = (android_rs::AMOTION_EVENT_BUTTON_FORWARD as u32).trailing_zeros();

    // Build the bitmask mapper for the mouse buttons
    vec![
        BitToValue { bit_symbol: WlHostMouseButton::Left, bit_number: primary },
        BitToValue { bit_symbol: WlHostMouseButton::Right, bit_number: secondary },
        BitToValue { bit_symbol: WlHostMouseButton::Middle, bit_number: tertiary },
        BitToValue { bit_symbol: WlHostMouseButton::Back, bit_number: back },
        BitToValue { bit_symbol: WlHostMouseButton::Forward, bit_number: forward },
    ]
}
