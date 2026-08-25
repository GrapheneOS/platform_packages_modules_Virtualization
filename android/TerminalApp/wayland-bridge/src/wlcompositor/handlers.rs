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
use std::time::Instant;

use evdev::KeyCode;
use smithay::backend::input::{ButtonState, KeyState, Keycode};
use smithay::desktop::WindowSurfaceType;
use smithay::desktop::utils::under_from_surface_tree;
use smithay::input::keyboard::KeyboardHandle;
use smithay::input::pointer::{AxisFrame, ButtonEvent, MotionEvent};
use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::XdgToplevel;
use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode;
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::backend::ClientId;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{Point, Size};
use smithay::wayland::compositor::SurfaceAttributes;
use smithay::wayland::compositor::with_states;

use crate::messages::*;
use crate::wlcompositor::object_mapper::DelegateClientResource;
use crate::wlcompositor::state::Compositor;

mod compositor;
mod generic;
mod xdg;

impl Compositor {
    pub fn wl_time(&self) -> u32 {
        let now = Instant::now();
        let timestamp = now.duration_since(self.instant_at_start);
        let timestamp_ms = timestamp.as_millis();

        timestamp_ms as u32
    }

    pub fn on_surface_leave(&mut self, surface_id: HostSurfaceId) {
        let surface_info = self.host_object_mapper.get_surface_info_from_id(surface_id);

        if let Some(info) = surface_info {
            if let Ok(wl_surface) = WlSurface::from_id(&self.display_handle, info.0.clone()) {
                //wl_surface.leave();
                log::debug!("Surface leave {}", surface_id);
                self.main_output.leave(&wl_surface);
            }
        }
    }

    pub fn on_surface_enter(&mut self, surface_id: HostSurfaceId) {
        let surface_info = self.host_object_mapper.get_surface_info_from_id(surface_id);

        if let Some(info) = surface_info {
            if let Ok(wl_surface) = WlSurface::from_id(&self.display_handle, info.0.clone()) {
                //wl_surface.enter();
                log::debug!("Surface enter {}", surface_id);
                self.main_output.enter(&wl_surface);
            }
        }
    }

    pub fn on_resize(&mut self, surface_id: HostSurfaceId, new_dimensions: WlHostPhysicalSize) {
        // For a resize message, we generally need a shell object available to use for this
        // particular surface
        let surface_info = self.host_object_mapper.get_surface_info_from_id(surface_id);

        if let Some(info) = surface_info {
            let role = info.1;
            let surface_object = info.0;

            // Ensure we can obtain a surface
            if let Ok(_wl_surface) =
                WlSurface::from_id(&self.display_handle, surface_object.clone())
            {
                if let Some(role_info) = role {
                    let xdg_toplevel_from_id =
                        XdgToplevel::from_id(&self.display_handle, role_info.1.clone());
                    if let Ok(xdg_toplevel) = xdg_toplevel_from_id {
                        // Issue the resize request
                        if let Some(toplevel_surface) = self.xdg_state.get_toplevel(&xdg_toplevel) {
                            // Suggest a new size in logical surface coordinates
                            let logical_width = (new_dimensions.width / self.scale as u32).max(1);
                            let logical_height = (new_dimensions.height / self.scale as u32).max(1);
                            toplevel_surface.with_pending_state(|state| {
                                state.size = Some(Size::from((
                                    logical_width.try_into().unwrap(),
                                    logical_height.try_into().unwrap(),
                                )));
                                state.decoration_mode = Some(Mode::ServerSide);
                            });

                            // Issue a configure notification (to change the window size)
                            toplevel_surface.send_pending_configure();
                        }
                    } else {
                        // This is an error as we should not be issuing close requests
                        // to any other XDG object type.
                    }
                }
            }
        }
    }

    pub fn on_frame_callback(&mut self, surface_id: HostSurfaceId) {
        if let Some(surface) = self.host_object_mapper.get_surface_info_from_id(surface_id) {
            if let Ok(wl_surface) = WlSurface::from_id(&self.display_handle, surface.0.clone()) {
                with_states(&wl_surface, |states| {
                    let mut callbacks = states.cached_state.get::<SurfaceAttributes>();
                    let list = std::mem::take(&mut callbacks.current().frame_callbacks);

                    for cb in list {
                        cb.done(1);
                    }
                });
            }
        }
    }

    pub fn on_cursor_move(
        &mut self,
        surface_id: HostSurfaceId,
        movex: f64,
        movey: f64,
        time: u32,
        meta_state_raw: u32,
    ) {
        log::debug!("cursor_move: {} {} {}", surface_id, movex, movey);

        if let Some(keyboard) = self.main_seat.get_keyboard() {
            self.sync_modifiers_raw(&keyboard, meta_state_raw, time);
        }

        // The delegate will give us the toplevel window that the pointer was moved on
        // We'll need to proceed down the stack and figure out which window to issue
        // the event to.
        let pointer = self.main_seat.get_pointer().unwrap();
        let Some(surface) = self.host_object_mapper.get_surface_info_from_id(surface_id) else {
            log::warn!("on_cursor_move received invalid surface_id: {}", surface_id);
            return;
        };
        let wl_surface = WlSurface::from_id(&self.display_handle, surface.0.clone());

        if let Ok(target_surface) = wl_surface {
            let logical_x = movex / self.scale as f64;
            let logical_y = movey / self.scale as f64;

            // Leave this here as we can use this to handle input on surface stacks
            let target = under_from_surface_tree(
                &target_surface,
                Point::from((logical_x, logical_y)),
                (0, 0),
                WindowSurfaceType::POPUP | WindowSurfaceType::SUBSURFACE,
            );

            log::debug!(
                "target = {:?} input = {:?} client = {:?}",
                target,
                target_surface,
                target_surface.client()
            );
            pointer.motion(
                self,
                Some((target_surface, Point::from((0.0, 0.0)))),
                &MotionEvent {
                    location: Point::from((logical_x, logical_y)),
                    serial: self.event_serial.next_serial(),
                    time,
                },
            );
            // pointer.frame(self);
        }
    }

    pub fn on_mouse_wheel(
        &mut self,
        _surface_id: HostSurfaceId,
        h_scroll: f64,
        v_scroll: f64,
        time: u32,
        meta_state_raw: u32,
    ) {
        if let Some(keyboard) = self.main_seat.get_keyboard() {
            self.sync_modifiers_raw(&keyboard, meta_state_raw, time);
        }

        let pointer = self.main_seat.get_pointer().unwrap();
        let axis_frame = AxisFrame::new(time)
            .source(smithay::backend::input::AxisSource::Wheel)
            .value(smithay::backend::input::Axis::Vertical, v_scroll)
            .value(smithay::backend::input::Axis::Horizontal, h_scroll);

        pointer.axis(self, axis_frame);
        // pointer.frame(self);
    }

    pub fn on_mouse_frame(&mut self) {
        let pointer = self.main_seat.get_pointer().unwrap();
        pointer.frame(self);
    }

    pub fn on_mouse_input(
        &mut self,
        _surface_id: HostSurfaceId,
        element_state: WlHostElementState,
        button: WlHostMouseButton,
        time: u32,
        meta_state_raw: u32,
    ) {
        if let Some(keyboard) = self.main_seat.get_keyboard() {
            self.sync_modifiers_raw(&keyboard, meta_state_raw, time);
        }

        let pointer = self.main_seat.get_pointer().unwrap();

        if let Some(surface) = pointer.current_focus() {
            if !pointer.is_grabbed() && element_state == WlHostElementState::Pressed {
                // Switch our keyboard focus over
                if let Some(keyboard) = self.main_seat.get_keyboard() {
                    keyboard.set_focus(self, Some(surface), self.event_serial.next_serial());
                }
            }
        }

        // These codes are taken from the input-event-codes.h usr/linux header
        // TODO: Use constants for this
        let button_code: u32 = match button {
            WlHostMouseButton::Back => 0x116,
            WlHostMouseButton::Forward => 0x115,
            WlHostMouseButton::Left => 0x110,
            WlHostMouseButton::Right => 0x111,
            WlHostMouseButton::Middle => 0x112,
        };

        // Done quickly here to convert the ElementState to a ButtonState
        let button_state = match element_state {
            WlHostElementState::Pressed => ButtonState::Pressed,
            WlHostElementState::Released => ButtonState::Released,
        };

        pointer.button(
            self,
            &ButtonEvent {
                serial: self.event_serial.next_serial(),
                time,
                button: button_code,
                state: button_state,
            },
        );
        // pointer.frame(self);
    }

    pub fn on_close_requested(&mut self, surface_id: HostSurfaceId) {
        let delegate_mapper = &mut self.host_object_mapper;
        let object = delegate_mapper.get_surface_info_from_id(surface_id);

        if let Some(surface_info) = object {
            if let Some(role_info) = &surface_info.1 {
                // Retrieve the top level XDG surface
                let xdg_toplevel_from_id =
                    XdgToplevel::from_id(&self.display_handle, role_info.1.clone());
                if let Ok(xdg_toplevel) = xdg_toplevel_from_id {
                    // Issue the close request
                    log::info!("Close request issued!");
                    xdg_toplevel.close();
                } else {
                    // This is an error as we should not be issuing close requests
                    // to any other XDG object type.
                }
            }
        }
    }

    pub fn on_keyboard_enter(&mut self, surface_id: HostSurfaceId) {
        log::debug!("keyboard enter: {}", surface_id);
        if let Some(keyboard) = self.main_seat.get_keyboard() {
            if let Some(surface) = self.host_object_mapper.get_surface_info_from_id(surface_id) {
                if let Ok(wl_surface) = WlSurface::from_id(&self.display_handle, surface.0.clone())
                {
                    keyboard.set_focus(self, Some(wl_surface), self.event_serial.next_serial());
                }
            }
        }
    }

    pub fn on_keyboard_leave(&mut self, surface_id: HostSurfaceId) {
        log::debug!("keyboard leave: {}", surface_id);
        if let Some(keyboard) = self.main_seat.get_keyboard() {
            keyboard.set_focus(self, None, self.event_serial.next_serial());
        }
    }

    pub fn on_cursor_enter(&mut self, _surface_id: HostSurfaceId) {
        // Pointer enter focus is handled in pointer motion
    }

    pub fn on_cursor_leave(&mut self, surface_id: HostSurfaceId) {
        log::debug!("cursor leave: {}", surface_id);
    }

    pub fn on_keyboard(
        &mut self,
        key_code: u32,
        event_time: Option<u32>,
        state: WlHostElementState,
        meta_state: MetaState,
    ) {
        let key_state = match state {
            WlHostElementState::Pressed => KeyState::Pressed,
            WlHostElementState::Released => KeyState::Released,
        };
        let time = event_time.unwrap_or_else(|| self.wl_time());

        let keyboard = self.main_seat.get_keyboard().unwrap();
        // sync mod state before sending our key
        self.sync_modifiers(&keyboard, meta_state, time);
        keyboard.input::<(), _>(
            self,
            Keycode::from(key_code),
            key_state,
            self.event_serial.next_serial(),
            time,
            |_, _, _| smithay::input::keyboard::FilterResult::Forward,
        );
    }

    fn sync_modifiers(
        &mut self,
        keyboard: &KeyboardHandle<Compositor>,
        meta_state: MetaState,
        event_time: u32,
    ) {
        let current_mods = keyboard.modifier_state();

        if meta_state.shift_on() != current_mods.shift {
            log::error!(
                "WAYLAND-ANDROID-BRIDGE: shift mod mismatch, android: {}, smithay: {}, FIXING",
                meta_state.shift_on(),
                current_mods.shift
            );
            let action = if meta_state.shift_on() { KeyState::Pressed } else { KeyState::Released };
            let keycode = if meta_state.shift_left_on() {
                KeyCode::KEY_LEFTSHIFT
            } else {
                KeyCode::KEY_RIGHTSHIFT
            };
            keyboard.input::<(), _>(
                self,
                Keycode::from(u32::from(keycode.code()) + 8),
                action,
                self.event_serial.next_serial(),
                event_time,
                |_, _, _| smithay::input::keyboard::FilterResult::Forward,
            );
        }
        if meta_state.alt_on() != current_mods.alt {
            log::error!(
                "WAYLAND-ANDROID-BRIDGE: alt mod mismatch, android: {}, smithay: {}, FIXING",
                meta_state.alt_on(),
                current_mods.alt
            );
            let action = if meta_state.alt_on() { KeyState::Pressed } else { KeyState::Released };
            let keycode =
                if meta_state.alt_left_on() { KeyCode::KEY_LEFTALT } else { KeyCode::KEY_RIGHTALT };
            keyboard.input::<(), _>(
                self,
                Keycode::from(u32::from(keycode.code()) + 8),
                action,
                self.event_serial.next_serial(),
                event_time,
                |_, _, _| smithay::input::keyboard::FilterResult::Forward,
            );
        }
        if meta_state.meta_on() != current_mods.logo {
            log::error!(
                "WAYLAND-ANDROID-BRIDGE: meta mod mismatch, android: {}, smithay: {}, FIXING",
                meta_state.meta_on(),
                current_mods.logo
            );
            let action = if meta_state.meta_on() { KeyState::Pressed } else { KeyState::Released };
            let keycode = if meta_state.meta_left_on() {
                KeyCode::KEY_LEFTMETA
            } else {
                KeyCode::KEY_RIGHTMETA
            };
            keyboard.input::<(), _>(
                self,
                Keycode::from(u32::from(keycode.code()) + 8),
                action,
                self.event_serial.next_serial(),
                event_time,
                |_, _, _| smithay::input::keyboard::FilterResult::Forward,
            );
        }
        if meta_state.ctrl_on() != current_mods.ctrl {
            log::error!(
                "WAYLAND-ANDROID-BRIDGE: ctrl mod mismatch, android: {}, smithay: {}, FIXING",
                meta_state.ctrl_on(),
                current_mods.ctrl
            );
            let action = if meta_state.ctrl_on() { KeyState::Pressed } else { KeyState::Released };
            let keycode = if meta_state.ctrl_left_on() {
                KeyCode::KEY_LEFTCTRL
            } else {
                KeyCode::KEY_RIGHTCTRL
            };
            keyboard.input::<(), _>(
                self,
                Keycode::from(u32::from(keycode.code()) + 8),
                action,
                self.event_serial.next_serial(),
                event_time,
                |_, _, _| smithay::input::keyboard::FilterResult::Forward,
            );
        }
        // TODO: sync the other mods too? caps_lock probably...
    }

    fn sync_modifiers_raw(
        &mut self,
        keyboard: &KeyboardHandle<Compositor>,
        meta_state_raw: u32,
        event_time: u32,
    ) {
        let current_mods = keyboard.modifier_state();

        let shift_on = (meta_state_raw & android_rs::AMETA_SHIFT_ON) != 0;
        if shift_on != current_mods.shift {
            log::error!(
                "WAYLAND-ANDROID-BRIDGE: shift mod mismatch, android: {}, smithay: {}, FIXING",
                shift_on,
                current_mods.shift
            );
            if shift_on {
                let keycode = if (meta_state_raw & android_rs::AMETA_SHIFT_LEFT_ON) != 0 {
                    KeyCode::KEY_LEFTSHIFT
                } else {
                    KeyCode::KEY_RIGHTSHIFT
                };
                keyboard.input::<(), _>(
                    self,
                    Keycode::from(u32::from(keycode.code()) + 8),
                    KeyState::Pressed,
                    self.event_serial.next_serial(),
                    event_time,
                    |_, _, _| smithay::input::keyboard::FilterResult::Forward,
                );
            } else {
                keyboard.input::<(), _>(
                    self,
                    Keycode::from(u32::from(KeyCode::KEY_LEFTSHIFT.code()) + 8),
                    KeyState::Released,
                    self.event_serial.next_serial(),
                    event_time,
                    |_, _, _| smithay::input::keyboard::FilterResult::Forward,
                );
                keyboard.input::<(), _>(
                    self,
                    Keycode::from(u32::from(KeyCode::KEY_RIGHTSHIFT.code()) + 8),
                    KeyState::Released,
                    self.event_serial.next_serial(),
                    event_time,
                    |_, _, _| smithay::input::keyboard::FilterResult::Forward,
                );
            }
        }
        let alt_on = (meta_state_raw & android_rs::AMETA_ALT_ON) != 0;
        if alt_on != current_mods.alt {
            log::error!(
                "WAYLAND-ANDROID-BRIDGE: alt mod mismatch, android: {}, smithay: {}, FIXING",
                alt_on,
                current_mods.alt
            );
            if alt_on {
                let keycode = if (meta_state_raw & android_rs::AMETA_ALT_LEFT_ON) != 0 {
                    KeyCode::KEY_LEFTALT
                } else {
                    KeyCode::KEY_RIGHTALT
                };
                keyboard.input::<(), _>(
                    self,
                    Keycode::from(u32::from(keycode.code()) + 8),
                    KeyState::Pressed,
                    self.event_serial.next_serial(),
                    event_time,
                    |_, _, _| smithay::input::keyboard::FilterResult::Forward,
                );
            } else {
                keyboard.input::<(), _>(
                    self,
                    Keycode::from(u32::from(KeyCode::KEY_LEFTALT.code()) + 8),
                    KeyState::Released,
                    self.event_serial.next_serial(),
                    event_time,
                    |_, _, _| smithay::input::keyboard::FilterResult::Forward,
                );
                keyboard.input::<(), _>(
                    self,
                    Keycode::from(u32::from(KeyCode::KEY_RIGHTALT.code()) + 8),
                    KeyState::Released,
                    self.event_serial.next_serial(),
                    event_time,
                    |_, _, _| smithay::input::keyboard::FilterResult::Forward,
                );
            }
        }
        let meta_on = (meta_state_raw & android_rs::AMETA_META_ON) != 0;
        if meta_on != current_mods.logo {
            log::error!(
                "WAYLAND-ANDROID-BRIDGE: meta mod mismatch, android: {}, smithay: {}, FIXING",
                meta_on,
                current_mods.logo
            );
            if meta_on {
                let keycode = if (meta_state_raw & android_rs::AMETA_META_LEFT_ON) != 0 {
                    KeyCode::KEY_LEFTMETA
                } else {
                    KeyCode::KEY_RIGHTMETA
                };
                keyboard.input::<(), _>(
                    self,
                    Keycode::from(u32::from(keycode.code()) + 8),
                    KeyState::Pressed,
                    self.event_serial.next_serial(),
                    event_time,
                    |_, _, _| smithay::input::keyboard::FilterResult::Forward,
                );
            } else {
                keyboard.input::<(), _>(
                    self,
                    Keycode::from(u32::from(KeyCode::KEY_LEFTMETA.code()) + 8),
                    KeyState::Released,
                    self.event_serial.next_serial(),
                    event_time,
                    |_, _, _| smithay::input::keyboard::FilterResult::Forward,
                );
                keyboard.input::<(), _>(
                    self,
                    Keycode::from(u32::from(KeyCode::KEY_RIGHTMETA.code()) + 8),
                    KeyState::Released,
                    self.event_serial.next_serial(),
                    event_time,
                    |_, _, _| smithay::input::keyboard::FilterResult::Forward,
                );
            }
        }
        let ctrl_on = (meta_state_raw & android_rs::AMETA_CTRL_ON) != 0;
        if ctrl_on != current_mods.ctrl {
            log::error!(
                "WAYLAND-ANDROID-BRIDGE: ctrl mod mismatch, android: {}, smithay: {}, FIXING",
                ctrl_on,
                current_mods.ctrl
            );
            if ctrl_on {
                let keycode = if (meta_state_raw & android_rs::AMETA_CTRL_LEFT_ON) != 0 {
                    KeyCode::KEY_LEFTCTRL
                } else {
                    KeyCode::KEY_RIGHTCTRL
                };
                keyboard.input::<(), _>(
                    self,
                    Keycode::from(u32::from(keycode.code()) + 8),
                    KeyState::Pressed,
                    self.event_serial.next_serial(),
                    event_time,
                    |_, _, _| smithay::input::keyboard::FilterResult::Forward,
                );
            } else {
                keyboard.input::<(), _>(
                    self,
                    Keycode::from(u32::from(KeyCode::KEY_LEFTCTRL.code()) + 8),
                    KeyState::Released,
                    self.event_serial.next_serial(),
                    event_time,
                    |_, _, _| smithay::input::keyboard::FilterResult::Forward,
                );
                keyboard.input::<(), _>(
                    self,
                    Keycode::from(u32::from(KeyCode::KEY_RIGHTCTRL.code()) + 8),
                    KeyState::Released,
                    self.event_serial.next_serial(),
                    event_time,
                    |_, _, _| smithay::input::keyboard::FilterResult::Forward,
                );
            }
        }
    }

    pub fn on_client_disconnected(&mut self, id: ClientId) {
        let client_resource_list = self.host_object_mapper.client_disconnected(id);

        if let Some(list) = client_resource_list {
            for resource in list {
                // We are simply notifying the delegate to also clean up
                match resource {
                    DelegateClientResource::Buffer(buffer_id, _) => {
                        self.message_to_host(WlCompositorToHostMessage::BufferDestroy(buffer_id));
                    }
                    DelegateClientResource::Surface(surface_id, _) => {
                        self.message_to_host(WlCompositorToHostMessage::SurfaceDestroyed(
                            surface_id,
                        ));
                    }
                }
            }
        }
    }
}
