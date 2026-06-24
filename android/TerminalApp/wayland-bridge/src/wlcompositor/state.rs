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
use smithay::input::keyboard::{XkbConfig, xkb};
use smithay::wayland::compositor::{
    BufferAssignment, CompositorClientState, CompositorState, SUBSURFACE_ROLE,
    SubsurfaceCachedState, SurfaceAttributes, TraversalAction, get_parent, get_role, with_states,
    with_surface_tree_downward,
};
use smithay::wayland::output::OutputManagerState;
use smithay::wayland::selection::data_device::DataDeviceState;
// use smithay::wayland::shm::{ShmState, with_buffer_contents, get_shm_buffer_pool};
use smithay::backend::renderer::{BufferType, buffer_type};
use smithay::desktop::{
    PopupKind, PopupManager, find_popup_root_surface, get_popup_toplevel_coords,
};
use smithay::input::{Seat, SeatState};
use smithay::output::{Mode, Output, PhysicalProperties, Scale, Subpixel};
use smithay::reexports::calloop::channel::{Channel, Event, Sender, channel};
use smithay::reexports::calloop::{
    EventLoop, Interest, Mode as CallloopMode, PostAction, generic::Generic,
};
use smithay::reexports::wayland_server::backend::{ClientId, GlobalId};
use smithay::reexports::wayland_server::{Display, DisplayHandle, Resource};
use smithay::reexports::wayland_server::{
    protocol::wl_buffer::WlBuffer, protocol::wl_surface::WlSurface,
};
use smithay::utils::{Logical, Point, SerialCounter, Size};
use smithay::wayland::seat::CURSOR_IMAGE_ROLE;
use smithay::wayland::shell::xdg::{
    PopupSurface, SurfaceCachedState, XDG_POPUP_ROLE, XDG_TOPLEVEL_ROLE, XdgPopupSurfaceData,
    XdgShellState, decoration::XdgDecorationState,
};
use smithay::wayland::shm::{ShmState, with_buffer_contents};

use smithay::wayland::socket::ListeningSocketSource;

use log::{info, trace};
use std::cell::RefCell;
use std::env::set_var;
use std::ffi::OsString;
use std::process::id;
use std::sync::Arc;
use std::time::Instant;

use super::object_mapper::WlDelegateObjectMapper;
use smithay::delegate_compositor;

use crate::messages::{
    HostBufferReference, HostSurfaceId, WlBufferTransform, WlCompositorToHostMessage,
    WlHostBufferInfo, WlHostCommitInfo, WlHostSurfaceType, WlHostToCompositorMessage,
    WlSurfaceRole,
};
use crate::pixel_blob::ShmPixelBlob;

#[derive(Debug)]
pub struct CompositorMessage {
    pub monolithic_sender: Option<calloop::channel::Sender<WlCompositorToHostMessage>>,
    pub compositor_message: WlHostToCompositorMessage,
}

pub struct CallloopData {
    compositor: Compositor,
    display_handle: DisplayHandle,
    sender: Sender<CompositorThreadMessage>,
}

#[derive(Debug)]
pub enum CompositorThreadMessage {
    CompositorMessage(CompositorMessage),
    ClientConnect(ClientId),
    ClientDisconnect(ClientId),
}

pub struct Compositor {
    // Smithay components
    pub state: CompositorState,
    pub xdg_state: XdgShellState,
    pub decoration_state: XdgDecorationState,
    pub data_device_state: DataDeviceState,
    pub main_output: smithay::output::Output,
    pub main_output_global: GlobalId,
    pub output_manager: OutputManagerState,
    pub shm_state: ShmState,
    pub seat_state: SeatState<Compositor>,
    pub main_seat: Seat<Self>,
    pub popup_manager: PopupManager,
    pub socket_name: OsString,
    pub event_serial: SerialCounter,
    pub monolithic_sender: Option<calloop::channel::Sender<WlCompositorToHostMessage>>,
    pub display_handle: DisplayHandle,
    pub host_object_mapper: WlDelegateObjectMapper,
    pub instant_at_start: Instant,
}

#[derive(Debug)]
pub struct DelegateClientState {
    pub compositor_client_state: CompositorClientState,
    pub connection_sender: Sender<CompositorThreadMessage>,
}

impl Compositor {
    pub fn message_to_host(&self, message: WlCompositorToHostMessage) {
        if let Some(sender) = &self.monolithic_sender {
            let _ = sender.send(message);
        }
    }

    pub fn new(
        event_loop: &mut EventLoop<CallloopData>,
        display: Display<Compositor>,
        comm_channel: Channel<CompositorThreadMessage>,
    ) -> Self {
        let display_hnd = display.handle();

        // Create the states
        let compositor_state = CompositorState::new::<Self>(&display_hnd);

        // We may need to use new_with_capabilities here, depending on what we can do in
        // Android.
        let xdg_state = XdgShellState::new::<Self>(&display_hnd);

        let decoration_state = XdgDecorationState::new::<Self>(&display_hnd);

        let data_device_state = DataDeviceState::new::<Self>(&display_hnd);

        // TODO: Add more supported SHM formats (as we can potentially support more), we currently
        // only support the required XRGB8888/ARGB8888.
        let shm_state = ShmState::new::<Self>(&display_hnd, vec![]);

        let mut seat_state = SeatState::new();

        /* This seat can be dynamic (we can have the delegate indicate what type of input it
         * supports) */
        let mut main_seat: Seat<Self> = seat_state.new_wl_seat(&display_hnd, "main");

        // We should also add some default modes here, we can expand this as needed.
        let output = Output::new(
            "Android Remote Screen".to_string(),
            PhysicalProperties {
                // This is the physical raw size of the display in mm
                size: Size::from((300, 300)),
                subpixel: Subpixel::Unknown,
                make: "Android".to_string(),
                model: "Android".to_string(),
            },
        );

        let output_global = output.create_global::<Self>(&display_hnd);
        let mode = Mode { size: Size::from((1920, 1080)), refresh: 60000 };

        // Add a 1920x1080 default mode
        output.set_preferred(mode.clone());

        output.change_current_state(
            Some(mode),
            Some(smithay::utils::Transform::Normal),
            Some(Scale::Integer(1)),
            Some(Point::from((0, 0))),
        );
        output.set_preferred(mode.clone());

        // XDG output manager
        let output_manager = OutputManagerState::new_with_xdg_output::<Self>(&display_hnd);

        // We need to let xkb{common,etc} know where xkb symols are. This should not be hardcoded
        // long term, but it should work for now. search order appears to be:
        // XDG_CONFIG_HOME, $HOME/.config/xkb, $XKB_CONFIG_EXTRA_PATH, XKB_CONFIG_ROOT, then
        // data dir of xkeyboard-config package
        unsafe {
            set_var(
                "XKB_CONFIG_ROOT",
                "/data/user/0/com.android.virtualization.terminal/files/xkb",
            );
        }

        // Add keyboard and pointer
        // xkb values taken from /etc/default/keyboard on gLinux workstation
        let _ = main_seat
            .add_keyboard(
                XkbConfig { layout: "us", model: "pc105", ..XkbConfig::default() },
                200,
                2,
            )
            .unwrap();
        main_seat.add_pointer();

        // Preparing the Wayland socket requires XDG_RUNTIME_DIR to be set, as a quick hack set it
        // here: This function is not MT-safe (this variable should be set an upper level)
        unsafe {
            set_var("XDG_RUNTIME_DIR", "/data/user/0/com.android.virtualization.terminal/files");
        }

        let socket_dir = "/data/user/0/com.android.virtualization.terminal/files";
        let socket_name_str = "wayland-0";
        let socket_path = std::path::Path::new(socket_dir).join(socket_name_str);
        // Remove existing socket file if it exists to avoid bind errors
        let _ = std::fs::remove_file(&socket_path);

        let listening_socket = match ListeningSocketSource::with_name(socket_name_str) {
            Ok(n) => n,
            Err(error) => {
                panic!("Binding error: {:?}", error);
            }
        };
        let socket_name = listening_socket.socket_name().to_os_string();

        let loop_handle = event_loop.handle();

        // Insert the event receiver for delegate -> compositor communication
        loop_handle
            .insert_source(comm_channel, |event, _, state| {
                match event {
                    Event::Msg(compositor_message) => {
                        match compositor_message {
                            CompositorThreadMessage::ClientConnect(client_id) => {
                                trace!("msg: Client connect {:?}", client_id);
                            }
                            CompositorThreadMessage::ClientDisconnect(client_id) => {
                                trace!("msg: Client disconnect {:?}", client_id);
                                state.compositor.on_client_disconnected(client_id);
                            }
                            CompositorThreadMessage::CompositorMessage(compositor_msg) => {
                                trace!("compositor msg: {:?}", compositor_msg.compositor_message);
                                match compositor_msg.monolithic_sender {
                                    Some(mono_sender) => {
                                        state.compositor.monolithic_sender = Some(mono_sender);
                                        let _ = state
                                            .compositor
                                            .monolithic_sender
                                            .as_ref()
                                            .unwrap()
                                            .send(
                                                WlCompositorToHostMessage::CompositorConnectionInfo(
                                                    id(),
                                                ),
                                            );
                                    }
                                    _ => {}
                                }

                                // Here is where we intercept messages from the delegate and
                                // handle them
                                match compositor_msg.compositor_message {
                                    WlHostToCompositorMessage::FrameCallback(surface_id) => {
                                        state.compositor.on_frame_callback(surface_id);
                                    }
                                    WlHostToCompositorMessage::CursorMoved(
                                        surface_id,
                                        move_x,
                                        move_y,
                                        time,
                                    ) => {
                                        state
                                            .compositor
                                            .on_cursor_move(surface_id, move_x, move_y, time);
                                    }
                                    WlHostToCompositorMessage::CursorEntered(surface_id) => {
                                        state.compositor.on_cursor_enter(surface_id);
                                    }
                                    WlHostToCompositorMessage::CursorLeft(surface_id) => {
                                        state.compositor.on_cursor_leave(surface_id);
                                    }
                                    WlHostToCompositorMessage::KeyboardEnter(surface_id) => {
                                        state.compositor.on_keyboard_enter(surface_id);
                                    }
                                    WlHostToCompositorMessage::KeyboardLeave(surface_id) => {
                                        state.compositor.on_keyboard_leave(surface_id);
                                    }
                                    WlHostToCompositorMessage::Keyboard(
                                        keycode,
                                        time,
                                        element_state,
                                        meta_state,
                                    ) => {
                                        state.compositor.on_keyboard(
                                            keycode,
                                            time,
                                            element_state,
                                            meta_state,
                                        );
                                    }
                                    WlHostToCompositorMessage::MouseInput(
                                        surface_id,
                                        element_state,
                                        button,
                                        time,
                                    ) => {
                                        state.compositor.on_mouse_input(
                                            surface_id,
                                            element_state,
                                            button,
                                            time,
                                        );
                                    }
                                    WlHostToCompositorMessage::MouseFrame => {
                                        state.compositor.on_mouse_frame();
                                    }
                                    WlHostToCompositorMessage::MouseWheel(
                                        surface_id,
                                        h_scroll,
                                        v_scroll,
                                        time,
                                    ) => {
                                        state
                                            .compositor
                                            .on_mouse_wheel(surface_id, h_scroll, v_scroll, time);
                                    }
                                    WlHostToCompositorMessage::CloseRequested(surface_id) => {
                                        state.compositor.on_close_requested(surface_id);
                                    }
                                    WlHostToCompositorMessage::Resized(
                                        surface_id,
                                        new_dimensions,
                                    ) => {
                                        state.compositor.on_resize(surface_id, new_dimensions);
                                    }
                                    WlHostToCompositorMessage::SurfaceEnterOutput(surface_id) => {
                                        state.compositor.on_surface_enter(surface_id);
                                    }
                                    WlHostToCompositorMessage::SurfaceLeaveOutput(surface_id) => {
                                        state.compositor.on_surface_leave(surface_id);
                                    }
                                    WlHostToCompositorMessage::BufferRelease(buffer_id) => {
                                        // Issue the buffer release to WlBuffer object
                                        let buffer = state
                                            .compositor
                                            .host_object_mapper
                                            .get_buffer_info_from_id(buffer_id);

                                        match buffer {
                                            Some(object) => {
                                                let wl_buffer = WlBuffer::from_id(
                                                    &state.display_handle,
                                                    object.clone(),
                                                )
                                                .unwrap();
                                                wl_buffer.release();
                                            }
                                            None => {}
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                    Event::Closed => {}
                }
            })
            .expect("Failed to insert delegate/compositor event into event loop");

        // Create the listening socket for Wayland
        // Insert the client stream socket?
        loop_handle
            .insert_source(listening_socket, move |client_stream, _, state| {
                let client_state = Arc::new(DelegateClientState {
                    compositor_client_state: CompositorClientState::default(),
                    connection_sender: state.sender.clone(),
                });

                trace!("New client! {:?}", client_stream);
                let _client = state
                    .display_handle
                    .insert_client(client_stream, client_state.clone())
                    .unwrap();
            })
            .expect("Failed to insert client connection listener");

        // Display handler (according to sample)
        loop_handle
            .insert_source(
                Generic::new(display, Interest::READ, CallloopMode::Level),
                |_, display, state| {
                    unsafe {
                        display.get_mut().dispatch_clients(&mut state.compositor).unwrap();

                        // TODO: The Anvil sample does not include this call, but it must be here in
                        // order for it to work. Figure out where this is
                        // called within Anvil. NOTE: This is done in the
                        // event loop display.get_mut().flush_clients().
                        // unwrap();
                    }
                    Ok(PostAction::Continue)
                },
            )
            .unwrap();

        info!("Wayland on: {}", socket_name.to_str().unwrap());
        Self {
            state: compositor_state,
            xdg_state,
            decoration_state,
            shm_state,
            seat_state,
            main_seat,
            socket_name,
            main_output: output,
            main_output_global: output_global,
            output_manager,
            popup_manager: PopupManager::default(),
            event_serial: SerialCounter::new(),
            monolithic_sender: None,
            display_handle: display_hnd,
            data_device_state: data_device_state,
            host_object_mapper: WlDelegateObjectMapper::new(),
            instant_at_start: Instant::now(),
        }
    }

    pub fn unconstrain_popup(surface: &PopupSurface) {
        let kind: PopupKind = surface.clone().into();
        let toplevel = find_popup_root_surface(&kind);

        if let Ok(toplevel_parent) = toplevel {
            let mut toplevel_geometry = with_states(&toplevel_parent, |data| {
                data.cached_state.get::<SurfaceCachedState>().current().geometry
            })
            .unwrap_or_default();

            let popup_toplevel = get_popup_toplevel_coords(&kind);
            toplevel_geometry.loc -= popup_toplevel;

            // Unconstrain our popup and reposition it
            surface.with_pending_state(|state| {
                state.geometry = state.positioner.get_unconstrained_geometry(toplevel_geometry);
            });
        } else {
            let err = toplevel.unwrap_err();
        }
    }

    pub fn popup_position_in_toplevel(popup: &PopupKind) -> Point<i32, Logical> {
        let toplevel = find_popup_root_surface(popup);
        let mut popup_coords = get_popup_toplevel_coords(popup);

        // Add the toplevel geometry (as the position is relative to the specified toplevel
        // geometry) and it is not taken into account by get_popup_toplevel_coords as we
        // want the raw window coordinates.
        if let Ok(toplevel_parent) = toplevel {
            let geometry = with_states(&toplevel_parent, |data| {
                data.cached_state.get::<SurfaceCachedState>().current().geometry
            })
            .unwrap_or_default();

            let wl_popup_surface = popup.wl_surface();

            let popup_geo = with_states(wl_popup_surface, |states| {
                states
                    .data_map
                    .get::<XdgPopupSurfaceData>()
                    .unwrap()
                    .lock()
                    .unwrap()
                    .current
                    .geometry
            });

            let popup_geo_pending = with_states(wl_popup_surface, |states| {
                states
                    .data_map
                    .get::<XdgPopupSurfaceData>()
                    .unwrap()
                    .lock()
                    .unwrap()
                    .server_pending
                    .unwrap_or_default()
            });

            trace!("coord: {:?} popup_geo: {:?} top_geo: {:?}", popup_coords, popup_geo, geometry);
            trace!("popup_geo pending: {:?}", popup_geo_pending);

            popup_coords += popup_geo.loc;
            popup_coords += geometry.loc;
            popup_coords
        } else {
            Point::default()
        }
    }

    pub fn get_toplevel_parent(surface: &WlSurface) -> Option<WlSurface> {
        let mut wl_surface = surface.clone();

        while let Some(parent) = get_parent(&wl_surface) {
            wl_surface = parent.clone();

            let surface_role = Compositor::get_delegate_role_for_surface(&parent);
            if surface_role == WlSurfaceRole::TopLevel {
                return Some(parent.clone());
            }
        }

        None
    }

    pub fn get_delegate_role_for_surface(surface: &WlSurface) -> WlSurfaceRole {
        let surface_role: WlSurfaceRole = match get_role(surface) {
            Some(role_name) => {
                if role_name == XDG_TOPLEVEL_ROLE {
                    WlSurfaceRole::TopLevel
                } else if role_name == SUBSURFACE_ROLE {
                    WlSurfaceRole::Subsurface
                } else if role_name == CURSOR_IMAGE_ROLE {
                    // TODO: May need to do something about this
                    // as it is assumed that we can't set the cursor
                    // image on Android
                    WlSurfaceRole::Cursor
                } else if role_name == XDG_POPUP_ROLE {
                    WlSurfaceRole::Popup
                } else {
                    WlSurfaceRole::TopLevel
                }
            }
            None => {
                // Assume a top level surface for now
                WlSurfaceRole::TopLevel
            }
        };

        surface_role
    }

    // Generate the buffer delegate information for a newly created buffer
    pub fn get_buffer_definition(
        buffer: &WlBuffer,
        shm_blob: &mut ShmPixelBlob,
    ) -> WlHostBufferInfo {
        let buffer_type = buffer_type(buffer);

        if let Some(backing_type) = buffer_type {
            match backing_type {
                BufferType::Shm => {
                    // NOTE that this function is not in the default smithay package as it does not
                    // expose the buffer fd. However, we need this to avoid copying the image
                    // so it has been added.

                    let buffer_info = with_buffer_contents(buffer, |pixel_data, _, data| {
                        shm_blob
                            .pack_pixels(
                                unsafe { pixel_data.byte_add(data.offset as usize) },
                                data.width.try_into().unwrap(),
                                data.height.try_into().unwrap(),
                                data.stride.try_into().unwrap(),
                            )
                            .unwrap();

                        (data.width, data.height, data.offset, data.stride, data.format)
                    })
                    .unwrap();

                    // Fill our the DelegateBufferInfo
                    // Offset is always 0 if we use the SHM blob path
                    WlHostBufferInfo {
                        buffer_fd: shm_blob.blob_raw_fd(),
                        width: buffer_info.0,
                        height: buffer_info.1,
                        offset: 0,
                        stride: buffer_info.3,
                        format: buffer_info.4 as u32,
                    }
                }
                _ => {
                    // We cannot use this type yet
                    WlHostBufferInfo {
                        buffer_fd: -1,
                        width: 1,
                        height: 1,
                        stride: 1,
                        offset: 0,
                        format: 0,
                    }
                }
            }
        } else {
            // We can't use this buffer
            WlHostBufferInfo { buffer_fd: -1, width: 1, height: 1, stride: 1, offset: 0, format: 0 }
        }
    }

    pub fn get_buffer_attachment_for_buffer(
        &mut self,
        buffer_assignment: &Option<BufferAssignment>,
    ) -> Option<HostBufferReference> {
        // We may insert a new buffer definition in here
        let object_mapper = &mut self.host_object_mapper;
        if let Some(assignment) = buffer_assignment {
            match assignment {
                BufferAssignment::Removed => Some(HostBufferReference::NullBuffer),
                BufferAssignment::NewBuffer(buffer) => {
                    if let Some(client) = buffer.client() {
                        let client_id = client.id();
                        let object_id = &buffer.id();

                        // See if there is a mapping available for this buffer object
                        if object_mapper
                            .delegate_buffer_id_exists(client_id.clone(), object_id.clone())
                        {
                            // Perform an update of the buffer
                            let blob = object_mapper
                                .get_shm_blob_mut(client_id.clone(), object_id.clone())
                                .unwrap();

                            // Buffer definition is already here, this will also update the SHM blob
                            // TODO: We should just update the buffer rather than doing all the
                            // other stuff around the update.
                            let _buffer_definition =
                                Compositor::get_buffer_definition(buffer, blob);

                            // We can use the buffer id as is
                            Some(HostBufferReference::Buffer(
                                object_mapper.get_buffer_id(client_id.clone(), object_id.clone()),
                            ))
                        } else {
                            // We need to generate a buffer definition and transfer it over to the
                            // delegate
                            let buffer_id =
                                object_mapper.get_buffer_id(client_id.clone(), object_id.clone());

                            // Do a bare update to the SHM pixel blob
                            let blob = object_mapper
                                .get_shm_blob_mut(client_id.clone(), object_id.clone())
                                .unwrap();
                            let buffer_definition = Compositor::get_buffer_definition(buffer, blob);

                            // Running in a single process mode with pidfd not available
                            // so this is our only option.
                            let msg = WlCompositorToHostMessage::BufferDefinitionDirect(
                                buffer_id,
                                buffer_definition,
                            );
                            self.message_to_host(msg);

                            // Return our buffer reference
                            Some(HostBufferReference::Buffer(buffer_id))
                        }
                    } else {
                        None
                    }
                }
            }
        } else {
            None
        }
    }

    fn get_subsurface_coords(surface: &WlSurface) -> Point<i32, Logical> {
        with_states(surface, |data| {
            let mut attributes = data.cached_state.get::<SubsurfaceCachedState>();
            let current = attributes.current();

            current.location
        })
    }

    pub fn get_children_with_parent_tree(surface: &WlSurface) -> Vec<WlSurface> {
        let surfaces = RefCell::new(Vec::new());

        // with_surface_tree_downward handles the complex logic of walking the
        // surface tree and presenting a linearized, correctly-ordered view
        // of the surfaces for rendering.
        with_surface_tree_downward(
            surface,
            (),
            |_, _, _| TraversalAction::DoChildren(()),
            // The closure is called for each surface in the correct
            // bottom-to-top rendering order.
            |surf, _, _| {
                surfaces.borrow_mut().push(surf.clone());
            },
            |_, _, _| true,
        );

        surfaces.into_inner()
    }

    pub fn get_subsurface_z_order(parent: &WlSurface, surface: &WlSurface) -> i32 {
        // let children = get_children_with_parent(&parent);
        let children = Self::get_children_with_parent_tree(parent);

        // println!("cwp: {:?} cwpt: {:?}", children, children_compare);

        let parent_z = children
            .iter()
            .position(|child| child.id() == parent.id())
            .expect("Parent surface was not found in child list!");
        let subsurface_z = children
            .iter()
            .position(|child| child.id() == surface.id())
            .expect("Subsurface is not found in child list!");

        // Compute relative Z-order of the surface
        let subsurface_position_i32: i32 = subsurface_z.try_into().unwrap();
        let parent_position_i32: i32 = parent_z.try_into().unwrap();
        let relative_z = subsurface_position_i32 - parent_position_i32;

        relative_z
    }

    // Retrieve host layer information for a particular surface, it must be a popup
    // or a subsurface. Note that this information could also be useful for mapping
    // this to host window/surfaces
    pub fn get_host_layer_info(
        &mut self,
        surface: &WlSurface,
    ) -> Option<(Option<HostSurfaceId>, i32, Point<i32, Logical>)> {
        let role = Compositor::get_delegate_role_for_surface(surface);

        if role == WlSurfaceRole::Popup {
            if let Some(kind) = self.popup_manager.find_popup(surface) {
                // Retrieve the parent surface
                if let Ok(parent) = find_popup_root_surface(&kind) {
                    // Technically should be a top level
                    assert!(
                        Compositor::get_delegate_role_for_surface(&parent)
                            == WlSurfaceRole::TopLevel
                    );

                    // Grab the position from the popup geometry
                    let popup_coords = Self::popup_position_in_toplevel(&kind);
                    let z_index = PopupManager::popups_for_surface(&parent)
                        .position(|kind| kind.0.wl_surface() == surface)
                        .unwrap();

                    let parent_id = self.host_object_mapper.get_surface_id_from_surface(&parent);

                    // The two variables can be used to render the layer on the top level surface
                    // toplevel_coords, z_index
                    // Relative Z order for popups will always be positive as they are to be on top
                    // of the surface.
                    // Also, in general sense, the popups will always be on the top of the stack.
                    // TODO: Fix the 100 z_index offset
                    return Some((parent_id, (z_index + 100) as i32, popup_coords));
                    // With the parent being the root surface to use for rendering
                }
            }
            // TODO: If any of these legs fail, we should print a warning and unmap this surface
        } else if role == WlSurfaceRole::Subsurface {
            // Subsurface type
            // Surface MUST have a parent
            let subsurface_coords = Compositor::get_subsurface_coords(surface);
            let parent = get_parent(surface).unwrap();
            let toplevel_parent = Compositor::get_toplevel_parent(surface).unwrap();

            // For the subsurfaces, the renderer only needs the Z-order of this particular surface
            // relative to its parent. Z of 0 will represent the parent, while values < 0 will be
            // below (or behind) the parent and values of > 0 will be in front (or above) the
            // parent.
            //
            //

            // while let Some(parent_surface) = get_parent(&parent) {
            //     match DelegateCompositor::get_delegate_role_for_surface(&parent_surface) {
            //         WlDelegateSurfaceRole::Popup => {
            //             // TODO: Need an appropriate strategy to handle popups in the stack
            //             println!("Encountered a popup in stack during Subsurface processing");
            //         },
            //         WlDelegateSurfaceRole::Subsurface => {
            //             // Will popups always be above the subsurfaces?
            //             // May need to account for this

            //             // Calculate the relative offsets as well
            //             toplevel_coords +=
            // DelegateCompositor::get_subsurface_coords(&parent_surface);
            // z_index += 1;             parent = parent_surface;
            //         },
            //         WlDelegateSurfaceRole::TopLevel => {
            //             parent = parent_surface;
            //             break;
            //         },
            //         _ => {
            //         }
            //     }
            // }

            // Find the Id of the parent surface
            let toplevel_id = self.host_object_mapper.get_surface_id_from_surface(&toplevel_parent);
            let relative_z = Self::get_subsurface_z_order(&parent, surface);

            return Some((toplevel_id, relative_z, subsurface_coords));
            // The two variables z_index and toplevel_coords can be used as the z index and
            // coordinates to render the layers on.

            // parent_surface will contain the surface we must render on to
        } else {
        }

        None
    }

    // Retrieve it for a host layer
    pub fn get_commit_info_for_host_layer(&mut self, surface: &WlSurface) -> WlHostCommitInfo {
        let role = Compositor::get_delegate_role_for_surface(surface);
        let layer_info = self.get_host_layer_info(surface);

        let buffer_desc = with_states(surface, |surface_data| {
            let mut attributes = surface_data.cached_state.get::<SurfaceAttributes>();
            let current = attributes.current();

            // We default to pixels (or physical) for these units
            let buffer_offset = current.buffer_delta.unwrap_or_default().to_physical(1);
            let transform = WlBufferTransform::from(current.buffer_transform);

            // TODO: We are going to issue the buffer release immediately
            // Remove this once we have added proper support for host layers
            let buffer_assignment = &current.buffer;

            if let Some(buffer) = buffer_assignment {
                match buffer {
                    BufferAssignment::NewBuffer(wl_buffer) => {
                        // Issue the release
                        wl_buffer.release();
                    }
                    _ => {}
                }
            }
            let buffer_attachment = self.get_buffer_attachment_for_buffer(buffer_assignment);

            // Signal that we have processed this already
            current.buffer = None;
            (buffer_attachment, buffer_offset, transform)
        });

        // Should be Some(x) for a host layer surface
        let layer_info_data = layer_info.expect("No layer info generated for host layer surface!");

        // Grab the immediate parent, so a rough surface tree can be built on the renderer side
        // so we can properly support sync subsurfaces with the host layer implementation
        let immediate_parent = match get_parent(surface) {
            Some(wl_surface) => self.host_object_mapper.get_surface_id_from_surface(&wl_surface),
            None => layer_info_data.0,
        };

        WlHostCommitInfo {
            // TODO: We must find some way to handle both the buffer offset and
            // subsurface/popup offsets
            buffer_offset_x: buffer_desc.1.x,
            buffer_offset_y: buffer_desc.1.y,
            surface_offset: Some(layer_info_data.2.into()),
            buffer: buffer_desc.0,
            transform: buffer_desc.2,
            role_for_surface: role,
            host_surface_type: WlHostSurfaceType::HostLayer,
            toplevel_parent: layer_info_data.0,
            // TODO: Add the appropriate surface id Option here
            immediate_parent: immediate_parent,
            z_relative_to_parent: Some(layer_info_data.1),
        }
    }

    // Generate the both the buffer and commit info
    pub fn get_commit_info_for_host_surface(&mut self, surface: &WlSurface) -> WlHostCommitInfo {
        let role = Compositor::get_delegate_role_for_surface(surface);

        with_states(surface, |surface_data| {
            let mut attributes = surface_data.cached_state.get::<SurfaceAttributes>();
            let current = attributes.current();

            let mut cached_state = surface_data.cached_state.get::<SurfaceCachedState>();
            let current_cached_state = cached_state.current();

            // Grab the current window geometry from the XDG surface to find the offset
            // we need to render the toplevel image at.
            let surface_offset = match current_cached_state.geometry {
                Some(rectangle) => Some((-rectangle.loc.x, -rectangle.loc.y)),
                None => None,
            };

            // We default to pixels (or physical) for these units
            let buffer_offset = current.buffer_delta.unwrap_or_default().to_physical(1);
            let transform = WlBufferTransform::from(current.buffer_transform);
            let buffer_assignment = &current.buffer;
            let buffer_attachment = self.get_buffer_attachment_for_buffer(buffer_assignment);

            // Signal that we have processed this already
            current.buffer = None;
            WlHostCommitInfo {
                buffer_offset_x: buffer_offset.x,
                buffer_offset_y: buffer_offset.y,
                surface_offset: surface_offset,
                buffer: buffer_attachment,
                transform: transform,
                role_for_surface: role,
                host_surface_type: WlHostSurfaceType::HostWindow,
                toplevel_parent: None,
                immediate_parent: None,
                z_relative_to_parent: None,
            }
        })
    }

    pub fn xdg_send_initial_configure(&self, surface: &WlSurface) {
        // Popup surface
        if let Some(popup) = self.popup_manager.find_popup(surface) {
            if let PopupKind::InputMethod(input) = popup {
                // TODO: Do we need an initial configure in this case?
            } else if let PopupKind::Xdg(xdg_popup) = popup {
                if !xdg_popup.is_initial_configure_sent() {
                    let popup_error = xdg_popup.send_configure();
                    match popup_error {
                        Ok(serial) => {}
                        Err(error) => {}
                    };
                }
            }
        }

        // Toplevel surface (if the initial configure hasn't been sent, send it now)
        let toplevel = self
            .xdg_state
            .toplevel_surfaces()
            .iter()
            .find(|toplevel| toplevel.wl_surface() == surface);

        if let Some(surface_toplevel) = toplevel {
            if !surface_toplevel.is_initial_configure_sent() {
                surface_toplevel.send_configure();
            }
        }
    }
}

pub fn compositor_entry() -> Sender<CompositorThreadMessage> {
    let display: Display<Compositor> = Display::new().unwrap();
    let display_handle = display.handle();
    let (sender, channel) = channel::<CompositorThreadMessage>();

    let returned_sender = sender.clone();
    // We will also create another pump thread here to convert a direct compositor message
    // for the appropriate type to use in the call loop.
    std::thread::spawn(move || {
        let mut event_loop: EventLoop<CallloopData> = EventLoop::try_new().unwrap();

        let state = Compositor::new(&mut event_loop, display, channel);
        let mut data = CallloopData {
            compositor: state.into(),
            display_handle: display_handle,
            sender: sender.clone(),
        };

        event_loop
            .run(None, &mut data, move |call_data| {
                // Our event loop
                let _ = call_data.display_handle.flush_clients().unwrap();
            })
            .unwrap();
    });

    // Send the channel information used

    // Return what is used for host -> compositor communications
    // We will need to send a message to set the compositor -> host communications
    // link
    returned_sender
}

delegate_compositor!(Compositor);
