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
use crate::messages::WlSurfaceRole;
use crate::wlcompositor::state::Compositor;
use smithay::{delegate_xdg_shell, delegate_xdg_decoration};
use smithay::desktop::{PopupKeyboardGrab, PopupKind, PopupPointerGrab, find_popup_root_surface};
use smithay::input::Seat;
use smithay::reexports::wayland_server::{
    Resource, protocol::wl_seat::WlSeat, protocol::wl_surface::WlSurface,
};
use smithay::utils::Serial;
use smithay::wayland::shell::xdg::{
    Configure, PopupSurface, PositionerState, ShellClient, ToplevelSurface, XdgShellHandler,
    XdgShellState,
    decoration::{XdgDecorationHandler},
};
use smithay::reexports::wayland_protocols::xdg::decoration::zv1::server::zxdg_toplevel_decoration_v1::Mode;

impl XdgShellHandler for Compositor {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState {
        &mut self.xdg_state
    }

    // The parent surface of a toplevel changed, this relationship
    // will be managed completely by the host windowing system as
    // this will be the best place to do it.
    fn parent_changed(&mut self, _surface: ToplevelSurface) {}

    // We can use this to send window title changes to the
    // toplevel surface
    fn title_changed(&mut self, _surface: ToplevelSurface) {}

    fn new_toplevel(&mut self, surface: ToplevelSurface) {
        let wl_surface = surface.wl_surface();
        let surface_object_id = wl_surface.id();
        let xdg_toplevel_object_id = surface.xdg_toplevel().id();

        match wl_surface.client() {
            Some(_surface_client) => {
                // The association between the wl_surface and the new XDG toplevel should be
                // made here.
                self.host_object_mapper.assign_surface_role(
                    surface_object_id,
                    WlSurfaceRole::TopLevel,
                    xdg_toplevel_object_id,
                );
            }
            None => {
                // The surface does not have a client?
            }
        }
    }

    fn new_client(&mut self, _client: ShellClient) {}

    fn popup_destroyed(&mut self, _surface: PopupSurface) {
        self.popup_manager.cleanup();
    }

    fn new_popup(&mut self, surface: PopupSurface, _positioner: PositionerState) {
        let wl_surface = surface.wl_surface();
        let surface_object_id = wl_surface.id();
        let xdg_popup_object_id = surface.xdg_popup().id();

        match wl_surface.client() {
            Some(_surface_client) => {
                self.host_object_mapper.assign_surface_role(
                    surface_object_id,
                    WlSurfaceRole::Popup,
                    xdg_popup_object_id,
                );

                // Track the popup within the popup manager
                if let Err(err) = self.popup_manager.track_popup(PopupKind::from(surface.clone())) {
                    log::error!("Error: Failed to track popup: {}", err);
                }
            }
            None => {
                // The surface also does not have a client here?
            }
        }

        // The unconstrain_geometry should be used here to properly position the popup surface
        // relative to the toplevel window that belongs to it. The spec says its information
        // is relative to its parent surface, however, given the current design, we need it
        // to be relative to the toplevel. Keep this in mind
        // *** TODO ***
        Compositor::unconstrain_popup(&surface);
    }

    fn grab(&mut self, surface: PopupSurface, seat: WlSeat, serial: Serial) {
        let kind = self.popup_manager.find_popup(surface.wl_surface());
        let seat: Option<Seat<Compositor>> = Seat::from_resource(&seat);

        if let Some(delegate_seat) = seat {
            // We need a root surface
            if let Some(popup_kind) = kind {
                let root_surface = find_popup_root_surface(&popup_kind);
                if let Ok(root) = root_surface {
                    // Issue the grab to the popup manager
                    let grab_result =
                        self.popup_manager.grab_popup(root, popup_kind, &delegate_seat, serial);

                    // We are mostly following the Anvil implementation for this
                    if let Ok(mut grab) = grab_result {
                        // Handle the grab here (optionally we could handle touch)
                        let seat_keyboard = delegate_seat.get_keyboard();
                        let seat_pointer = delegate_seat.get_pointer();

                        // 1. Validate Keyboard ONLY
                        if let Some(keyboard) = &seat_keyboard {
                            if keyboard.is_grabbed()
                                && !(keyboard.has_grab(serial)
                                    || keyboard.has_grab(grab.previous_serial().unwrap_or(serial)))
                            {
                                // If the grab was not initiated by the keyboard, don't kill it
                                if keyboard.has_grab(serial) {
                                    grab.ungrab(smithay::desktop::PopupUngrabStrategy::All);
                                    return;
                                }
                            }
                        }

                        // 2. Validate Pointer ONLY
                        if let Some(pointer) = &seat_pointer {
                            if pointer.is_grabbed()
                                && !(pointer.has_grab(serial)
                                    || pointer.has_grab(
                                        grab.previous_serial().unwrap_or_else(|| grab.serial()),
                                    ))
                            {
                                // If the grab was not initiated by the pointer, don't kill it
                                if pointer.has_grab(serial) {
                                    grab.ungrab(smithay::desktop::PopupUngrabStrategy::All);
                                    return;
                                }
                            }
                        }

                        // 3. Establish Grab/Focus ONLY after both validations pass!
                        if let Some(keyboard) = seat_keyboard {
                            keyboard.set_focus(self, grab.current_grab(), serial);
                            keyboard.set_grab(self, PopupKeyboardGrab::new(&grab), serial);
                        }

                        if let Some(pointer) = seat_pointer {
                            pointer.set_grab(
                                self,
                                PopupPointerGrab::new(&grab),
                                serial,
                                smithay::input::pointer::Focus::Keep,
                            );
                        }
                    }
                }
            }
        }
        // if let Some(compositor_seat) = seat {

        // }
        // let grab = self.popup_manager.grab_popup(root, popup, seat, serial)
    }

    fn ack_configure(&mut self, _surface: WlSurface, _configure: Configure) {
        // let popup = self.popup_manager.find_popup(&surface);

        // if let Some(kind) = popup {
        //     match configure {
        //         wayland::shell::xdg::Configure::Popup(popup_cfg) => {
        //             let pos_in_toplevel = Self::popup_position_in_toplevel(&kind);
        //             // Compute the raw position within the appropriate toplevel surface and
        // transfer it over             println!("popup_position: {:?}", pos_in_toplevel);
        //         },
        //         wayland::shell::xdg::Configure::Toplevel(toplevel_cfg) => {
        //         }
        //     }
        // }
    }

    fn reposition_request(
        &mut self,
        surface: PopupSurface,
        positioner: PositionerState,
        token: u32,
    ) {
        surface.with_pending_state(|state| {
            let geometry = positioner.get_geometry();
            state.geometry = geometry;
            state.positioner = positioner;
        });

        Compositor::unconstrain_popup(&surface);
        surface.send_repositioned(token);
    }
}

delegate_xdg_shell!(Compositor);

impl XdgDecorationHandler for Compositor {
    fn new_decoration(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(Mode::ServerSide);
        });
        toplevel.send_configure();
    }

    fn request_mode(&mut self, toplevel: ToplevelSurface, _mode: Mode) {
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(Mode::ServerSide);
        });
        toplevel.send_configure();
    }

    fn unset_mode(&mut self, toplevel: ToplevelSurface) {
        toplevel.with_pending_state(|state| {
            state.decoration_mode = Some(Mode::ServerSide);
        });
        toplevel.send_configure();
    }
}

delegate_xdg_decoration!(Compositor);
