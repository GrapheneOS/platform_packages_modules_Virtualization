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
use evdev::KeyCode as LinuxKeyCode;
use ndk::event::{ButtonState, KeyEvent as NdkKeyEvent, MotionAction, MotionEvent};
use ndk::event::{Keycode as NdkKeyCode, Source};
use ndk_sys::AMOTION_EVENT_BUTTON_PRIMARY;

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
    let source = motion_event.source();

    let input_point = InputPoint { time: time_ms, px: x, py: y };

    log::debug!("handling android motion event at time: {} for source {:?}", time_ms, source);
    log::debug!("pointer count on motion event: {}", motion_event.pointer_count());

    match motion_event.action() {
        MotionAction::HoverEnter => {
            log::debug!(
                "should emit wl_pointer::Event::Enter, x: {}, y: {}, activity_id: {}",
                x,
                y,
                app_activity_id
            );

            Some(AndroidMouseEvent::Enter(input_point))
        }
        MotionAction::HoverExit => {
            log::debug!("should emit wl_pointer::Event::Exit, activity_id: {}", app_activity_id);

            Some(AndroidMouseEvent::Exit(input_point))
        }
        MotionAction::HoverMove | MotionAction::Move => {
            let mut events = Vec::new();

            for motion_evt in motion_event.history() {
                let historical_event_time = (motion_evt.event_time() / 1_000_000) as u32;
                let history_index = motion_evt.history_index();
                let pointer_count = motion_evt.pointers().len();

                // Take only the first pointer of this event (assume mouse input)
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
        MotionAction::Down | MotionAction::ButtonPress => {
            // per gemini, android will often send down for first button press and button_press for
            // subsequent ones
            let button_mask = match source {
                Source::Mouse | Source::Touchpad => {
                    AndroidButtonMask { mask: motion_event.button_state().0 }
                }
                // Source:: Touchscreen => { AndroidButtonMask { mask: AMOTION_EVENT_BUTTON_PRIMARY
                // }},
                _ => AndroidButtonMask { mask: 0 },
            };

            log::debug!(
                "should emit wl_pointer::Event::Pressed, button: {:?}, activity_id: {}",
                button_mask,
                app_activity_id
            );
            log::debug!("likely this should translate into motion + button smithay events");
            Some(AndroidMouseEvent::ButtonPress(button_mask, input_point))
        }
        MotionAction::Up | MotionAction::ButtonRelease => {
            let button_mask = match source {
                Source::Mouse | Source::Touchpad => {
                    AndroidButtonMask { mask: motion_event.button_state().0 }
                }
                _ => AndroidButtonMask { mask: 0 },
            };

            log::debug!(
                "should emit wl_pointer::Event::Released, button: {:?}, activity_id: {}",
                button_mask,
                app_activity_id
            );
            Some(AndroidMouseEvent::ButtonRelease(button_mask, input_point))
        }
        MotionAction::Scroll => {
            let mut scroll_events = Vec::new();

            for evt in motion_event.history() {
                let historical_event_time = (evt.event_time() / 1_000_000) as u32;
                let history_index = evt.history_index();
                let event_pointer_count = evt.pointers().len();

                for pointer in evt.pointers() {
                    let v_scroll =
                        pointer.axis_value(ndk::event::Axis::Vscroll) * WHEEL_SCROLL_MULTIPLIER;
                    let h_scroll =
                        pointer.axis_value(ndk::event::Axis::Hscroll) * WHEEL_SCROLL_MULTIPLIER;
                    let pointer_index = pointer.pointer_index();

                    log::debug!("pointer {}: vs: {} hs: {}", pointer_index, v_scroll, h_scroll);
                    log::debug!("pointer {}: time = {}", pointer_index, historical_event_time);

                    // Only log the events for the first pointer
                    if pointer_index == 0 {
                        scroll_events.push((h_scroll, v_scroll, historical_event_time));
                    }
                }
            }

            let v_scroll =
                motion_event.pointer_at_index(pointer_idx).axis_value(ndk::event::Axis::Vscroll)
                    * WHEEL_SCROLL_MULTIPLIER;
            let h_scroll =
                motion_event.pointer_at_index(pointer_idx).axis_value(ndk::event::Axis::Hscroll)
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
    let action = key_event.action();
    // convert nanosec to millisec
    let event_time = (key_event.event_time() / 1_000_000) as u32;

    let state = match action {
        ndk::event::KeyAction::Down => WlHostElementState::Pressed,
        ndk::event::KeyAction::Up => WlHostElementState::Released,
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
/// Maps `ndk::event::NdkKeyCode` -> `evdev::Key`
fn map_android_enum_to_linux(code: NdkKeyCode) -> Option<LinuxKeyCode> {
    match code {
        // --- Alphabet ---
        NdkKeyCode::A => Some(LinuxKeyCode::KEY_A),
        NdkKeyCode::B => Some(LinuxKeyCode::KEY_B),
        NdkKeyCode::C => Some(LinuxKeyCode::KEY_C),
        NdkKeyCode::D => Some(LinuxKeyCode::KEY_D),
        NdkKeyCode::E => Some(LinuxKeyCode::KEY_E),
        NdkKeyCode::F => Some(LinuxKeyCode::KEY_F),
        NdkKeyCode::G => Some(LinuxKeyCode::KEY_G),
        NdkKeyCode::H => Some(LinuxKeyCode::KEY_H),
        NdkKeyCode::I => Some(LinuxKeyCode::KEY_I),
        NdkKeyCode::J => Some(LinuxKeyCode::KEY_J),
        NdkKeyCode::K => Some(LinuxKeyCode::KEY_K),
        NdkKeyCode::L => Some(LinuxKeyCode::KEY_L),
        NdkKeyCode::M => Some(LinuxKeyCode::KEY_M),
        NdkKeyCode::N => Some(LinuxKeyCode::KEY_N),
        NdkKeyCode::O => Some(LinuxKeyCode::KEY_O),
        NdkKeyCode::P => Some(LinuxKeyCode::KEY_P),
        NdkKeyCode::Q => Some(LinuxKeyCode::KEY_Q),
        NdkKeyCode::R => Some(LinuxKeyCode::KEY_R),
        NdkKeyCode::S => Some(LinuxKeyCode::KEY_S),
        NdkKeyCode::T => Some(LinuxKeyCode::KEY_T),
        NdkKeyCode::U => Some(LinuxKeyCode::KEY_U),
        NdkKeyCode::V => Some(LinuxKeyCode::KEY_V),
        NdkKeyCode::W => Some(LinuxKeyCode::KEY_W),
        NdkKeyCode::X => Some(LinuxKeyCode::KEY_X),
        NdkKeyCode::Y => Some(LinuxKeyCode::KEY_Y),
        NdkKeyCode::Z => Some(LinuxKeyCode::KEY_Z),

        // --- Numbers ---
        NdkKeyCode::Keycode0 => Some(LinuxKeyCode::KEY_0),
        NdkKeyCode::Keycode1 => Some(LinuxKeyCode::KEY_1),
        NdkKeyCode::Keycode2 => Some(LinuxKeyCode::KEY_2),
        NdkKeyCode::Keycode3 => Some(LinuxKeyCode::KEY_3),
        NdkKeyCode::Keycode4 => Some(LinuxKeyCode::KEY_4),
        NdkKeyCode::Keycode5 => Some(LinuxKeyCode::KEY_5),
        NdkKeyCode::Keycode6 => Some(LinuxKeyCode::KEY_6),
        NdkKeyCode::Keycode7 => Some(LinuxKeyCode::KEY_7),
        NdkKeyCode::Keycode8 => Some(LinuxKeyCode::KEY_8),
        NdkKeyCode::Keycode9 => Some(LinuxKeyCode::KEY_9),

        // --- Modifiers ---
        NdkKeyCode::ShiftLeft => Some(LinuxKeyCode::KEY_LEFTSHIFT),
        NdkKeyCode::ShiftRight => Some(LinuxKeyCode::KEY_RIGHTSHIFT),
        NdkKeyCode::CtrlLeft => Some(LinuxKeyCode::KEY_LEFTCTRL),
        NdkKeyCode::CtrlRight => Some(LinuxKeyCode::KEY_RIGHTCTRL),
        NdkKeyCode::AltLeft => Some(LinuxKeyCode::KEY_LEFTALT),
        NdkKeyCode::AltRight => Some(LinuxKeyCode::KEY_RIGHTALT),
        NdkKeyCode::MetaLeft => Some(LinuxKeyCode::KEY_LEFTMETA),
        NdkKeyCode::MetaRight => Some(LinuxKeyCode::KEY_RIGHTMETA),
        NdkKeyCode::CapsLock => Some(LinuxKeyCode::KEY_CAPSLOCK),
        NdkKeyCode::Escape => Some(LinuxKeyCode::KEY_ESC),

        // --- Navigation & Editing ---
        NdkKeyCode::Enter => Some(LinuxKeyCode::KEY_ENTER),
        NdkKeyCode::Del => Some(LinuxKeyCode::KEY_BACKSPACE), /* unverified ai out: "Del" in */
        // Android is Backspace
        NdkKeyCode::ForwardDel => Some(LinuxKeyCode::KEY_DELETE), /* unverified ai out: */
        // "ForwardDel" is Delete
        NdkKeyCode::Tab => Some(LinuxKeyCode::KEY_TAB),
        NdkKeyCode::Space => Some(LinuxKeyCode::KEY_SPACE),
        NdkKeyCode::DpadUp => Some(LinuxKeyCode::KEY_UP),
        NdkKeyCode::DpadDown => Some(LinuxKeyCode::KEY_DOWN),
        NdkKeyCode::DpadLeft => Some(LinuxKeyCode::KEY_LEFT),
        NdkKeyCode::DpadRight => Some(LinuxKeyCode::KEY_RIGHT),
        NdkKeyCode::MoveHome => Some(LinuxKeyCode::KEY_HOME),
        NdkKeyCode::MoveEnd => Some(LinuxKeyCode::KEY_END),
        NdkKeyCode::PageUp => Some(LinuxKeyCode::KEY_PAGEUP),
        NdkKeyCode::PageDown => Some(LinuxKeyCode::KEY_PAGEDOWN),
        NdkKeyCode::Insert => Some(LinuxKeyCode::KEY_INSERT),

        // --- Function Keys ---
        NdkKeyCode::F1 => Some(LinuxKeyCode::KEY_F1),
        NdkKeyCode::F2 => Some(LinuxKeyCode::KEY_F2),
        NdkKeyCode::F3 => Some(LinuxKeyCode::KEY_F3),
        NdkKeyCode::F4 => Some(LinuxKeyCode::KEY_F4),
        NdkKeyCode::F5 => Some(LinuxKeyCode::KEY_F5),
        NdkKeyCode::F6 => Some(LinuxKeyCode::KEY_F6),
        NdkKeyCode::F7 => Some(LinuxKeyCode::KEY_F7),
        NdkKeyCode::F8 => Some(LinuxKeyCode::KEY_F8),
        NdkKeyCode::F9 => Some(LinuxKeyCode::KEY_F9),
        NdkKeyCode::F10 => Some(LinuxKeyCode::KEY_F10),
        NdkKeyCode::F11 => Some(LinuxKeyCode::KEY_F11),
        NdkKeyCode::F12 => Some(LinuxKeyCode::KEY_F12),

        // --- Punctuation ---
        NdkKeyCode::Minus => Some(LinuxKeyCode::KEY_MINUS),
        NdkKeyCode::Equals => Some(LinuxKeyCode::KEY_EQUAL),
        NdkKeyCode::LeftBracket => Some(LinuxKeyCode::KEY_LEFTBRACE),
        NdkKeyCode::RightBracket => Some(LinuxKeyCode::KEY_RIGHTBRACE),
        NdkKeyCode::Backslash => Some(LinuxKeyCode::KEY_BACKSLASH),
        NdkKeyCode::Semicolon => Some(LinuxKeyCode::KEY_SEMICOLON),
        NdkKeyCode::Apostrophe => Some(LinuxKeyCode::KEY_APOSTROPHE),
        NdkKeyCode::Slash => Some(LinuxKeyCode::KEY_SLASH),
        NdkKeyCode::Comma => Some(LinuxKeyCode::KEY_COMMA),
        NdkKeyCode::Period => Some(LinuxKeyCode::KEY_DOT),
        NdkKeyCode::Grave => Some(LinuxKeyCode::KEY_GRAVE),

        // --- Numpad ---
        NdkKeyCode::Numpad0 => Some(LinuxKeyCode::KEY_KP0),
        NdkKeyCode::Numpad1 => Some(LinuxKeyCode::KEY_KP1),
        NdkKeyCode::Numpad2 => Some(LinuxKeyCode::KEY_KP2),
        NdkKeyCode::Numpad3 => Some(LinuxKeyCode::KEY_KP3),
        NdkKeyCode::Numpad4 => Some(LinuxKeyCode::KEY_KP4),
        NdkKeyCode::Numpad5 => Some(LinuxKeyCode::KEY_KP5),
        NdkKeyCode::Numpad6 => Some(LinuxKeyCode::KEY_KP6),
        NdkKeyCode::Numpad7 => Some(LinuxKeyCode::KEY_KP7),
        NdkKeyCode::Numpad8 => Some(LinuxKeyCode::KEY_KP8),
        NdkKeyCode::Numpad9 => Some(LinuxKeyCode::KEY_KP9),
        NdkKeyCode::NumpadDivide => Some(LinuxKeyCode::KEY_KPSLASH),
        NdkKeyCode::NumpadMultiply => Some(LinuxKeyCode::KEY_KPASTERISK),
        NdkKeyCode::NumpadSubtract => Some(LinuxKeyCode::KEY_KPMINUS),
        NdkKeyCode::NumpadAdd => Some(LinuxKeyCode::KEY_KPPLUS),
        NdkKeyCode::NumpadDot => Some(LinuxKeyCode::KEY_KPDOT),
        NdkKeyCode::NumpadEnter => Some(LinuxKeyCode::KEY_KPENTER),
        NdkKeyCode::NumLock => Some(LinuxKeyCode::KEY_NUMLOCK),

        // --- Android Specials mapped to Linux Standards ---
        NdkKeyCode::Back => Some(LinuxKeyCode::KEY_BACK),
        NdkKeyCode::Home => Some(LinuxKeyCode::KEY_HOMEPAGE),
        NdkKeyCode::Menu => Some(LinuxKeyCode::KEY_MENU),
        NdkKeyCode::Search => Some(LinuxKeyCode::KEY_SEARCH),
        NdkKeyCode::AppSwitch => None, // Map 'Recents' to a programmable key

        // --- Media Keys ---
        NdkKeyCode::VolumeUp => Some(LinuxKeyCode::KEY_VOLUMEUP),
        NdkKeyCode::VolumeDown => Some(LinuxKeyCode::KEY_VOLUMEDOWN),
        NdkKeyCode::VolumeMute => Some(LinuxKeyCode::KEY_MUTE),
        NdkKeyCode::MediaPlayPause => Some(LinuxKeyCode::KEY_PLAYPAUSE),
        NdkKeyCode::MediaStop => Some(LinuxKeyCode::KEY_STOP),
        NdkKeyCode::MediaNext => Some(LinuxKeyCode::KEY_NEXTSONG),
        NdkKeyCode::MediaPrevious => Some(LinuxKeyCode::KEY_PREVIOUSSONG),

        // Catch-all
        _ => None,
    }
}

fn is_modifier_key(key: NdkKeyCode) -> bool {
    return key == NdkKeyCode::ShiftLeft
        || key == NdkKeyCode::ShiftRight
        || key == NdkKeyCode::CtrlLeft
        || key == NdkKeyCode::CtrlRight
        || key == NdkKeyCode::AltLeft
        || key == NdkKeyCode::AltRight
        || key == NdkKeyCode::MetaLeft
        || key == NdkKeyCode::MetaRight
        || key == NdkKeyCode::CapsLock
        || key == NdkKeyCode::Escape;
}

pub fn mouse_symbol_map() -> Vec<BitToValue<WlHostMouseButton>> {
    let primary = ndk_sys::AMOTION_EVENT_BUTTON_PRIMARY.trailing_zeros();
    let secondary = ndk_sys::AMOTION_EVENT_BUTTON_SECONDARY.trailing_zeros();
    let tertiary = ndk_sys::AMOTION_EVENT_BUTTON_TERTIARY.trailing_zeros();
    let back = ndk_sys::AMOTION_EVENT_BUTTON_BACK.trailing_zeros();
    let forward = ndk_sys::AMOTION_EVENT_BUTTON_FORWARD.trailing_zeros();

    // Build the bitmask mapper for the mouse buttons
    vec![
        BitToValue { bit_symbol: WlHostMouseButton::Left, bit_number: primary },
        BitToValue { bit_symbol: WlHostMouseButton::Right, bit_number: secondary },
        BitToValue { bit_symbol: WlHostMouseButton::Middle, bit_number: tertiary },
        BitToValue { bit_symbol: WlHostMouseButton::Back, bit_number: back },
        BitToValue { bit_symbol: WlHostMouseButton::Forward, bit_number: forward },
    ]
}
