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
use serde::Serialize as Serialize_Trait;
use serde_derive::{Deserialize, Serialize};
use smithay::reexports::wayland_server::protocol::{wl_output::Transform, wl_shm::Format};
use std::sync::Arc;
use std::{os::fd::OwnedFd, os::raw::c_int};
use vulkano::swapchain::Swapchain;
use vulkano::sync::fence::Fence;

#[derive(Debug)]
pub struct WlBufferMapData {
    pub info: WlHostBufferInfo,
    pub fd: OwnedFd,
}

#[derive(Debug, Clone)]
pub enum WlHostPollRequest {
    // Fence poll request (fence, token, surface id)
    Fence(Arc<Fence>, u32, HostSurfaceId),

    // Swapchain poll request (fence, swapchain, surface id)
    SwapchainPoll(Arc<Fence>, Arc<Swapchain>, HostSurfaceId),
}

#[derive(Debug)]
pub enum WlHostFenceCompletion {
    // A regular fence completion, contains a user defined token and the surface id
    // from which the GPU work originated from
    SurfaceFenceCompleted(u32, HostSurfaceId),

    // A swapchain image release case in which both the new image was acquired
    // and the "acquire" fence was signaled. The swapchain image index and the
    // surface id are sent back to the event loop
    SwapchainImageReleased(u32, HostSurfaceId),
}

impl WlHostFenceCompletion {
    pub fn surface_id(&self) -> HostSurfaceId {
        match self {
            Self::SurfaceFenceCompleted(_, surface_id) => *surface_id,
            Self::SwapchainImageReleased(_, surface_id) => *surface_id,
        }
    }
}

/// These are the target host surface types that we are
/// expected to map Wayland surfaces to. These will be used
/// to interface with the host windowing side as an indication
/// of what type.
#[derive(Debug, Serialize, Deserialize, PartialEq, Eq, Default, Clone)]
pub enum WlHostSurfaceType {
    // Host window
    HostWindow,
    // Host popup
    HostPopup,
    // A layer
    // It is to be rendered on top of a host window/popup object
    HostLayer,

    // Host is not used to render this surface
    // Updates of this type will not be forwarded to the delegate
    // It is intended to be used for cursors at the moment
    #[default]
    HostIgnore,
}

impl WlHostSurfaceType {
    pub fn host_direct_type(&self) -> bool {
        *self == WlHostSurfaceType::HostPopup || *self == WlHostSurfaceType::HostWindow
    }
}

#[derive(Debug, Serialize, Deserialize, Default, Clone, Copy, PartialEq, Eq)]
pub enum WlSurfaceRole {
    /// Top level window
    #[default]
    TopLevel,
    /// Subsurface
    Subsurface,
    /// Popup
    Popup,

    // Cursor type
    Cursor,
}

// The mapping of a surface role to a host surface type
// For now, only top levels will be mapped to a host side window
// the rest will be layered onto a window
pub fn host_surface_type_for_role(role: WlSurfaceRole) -> WlHostSurfaceType {
    match role {
        WlSurfaceRole::Popup => WlHostSurfaceType::HostLayer,
        WlSurfaceRole::Subsurface => WlHostSurfaceType::HostLayer,
        WlSurfaceRole::TopLevel => WlHostSurfaceType::HostWindow,
        WlSurfaceRole::Cursor => WlHostSurfaceType::HostIgnore,
    }
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct WlHostBufferInfo {
    pub buffer_fd: i32,
    pub width: i32,
    pub height: i32,
    pub stride: i32,
    pub offset: i32,

    // FourCC format
    pub format: u32,
}

#[derive(Debug, Serialize, Deserialize, Clone)]
pub enum HostBufferReference {
    NullBuffer,
    Buffer(HostBufferId),
}

#[derive(Debug, Clone)]
pub struct WlHostApplicationWindowCreate {
    pub src_buffer_size: [i32; 2],
    pub target_window_size: [i32; 2],
    pub host_window_type: WlHostSurfaceType,
    pub surface_id: HostSurfaceId,
    pub surface_format: Format,
}

#[derive(Debug, Clone)]
pub enum HostToplevelOperation {
    ToplevelCreate(WlHostApplicationWindowCreate),
    ToplevelDestroy(HostSurfaceId),
    ToplevelMap(HostSurfaceId),
    ToplevelUnmap(HostSurfaceId),
}

#[derive(Debug, Serialize, Deserialize, Default, Clone)]
pub struct WlHostCommitInfo {
    pub buffer_offset_x: i32,
    pub buffer_offset_y: i32,

    /// The surface offset relative to this surfaces immediate parent
    /// A None is equivalent to 0,0
    pub surface_offset: Option<(i32, i32)>,
    /// Set to None to indicate that there is no new buffer
    /// to be attached. When Some(n), a proper buffer
    /// or a null buffer was attached to the surface
    pub buffer: Option<HostBufferReference>,
    pub transform: WlBufferTransform,
    pub role_for_surface: WlSurfaceRole,
    pub host_surface_type: WlHostSurfaceType,
    /// Set to the top level surface id to which this
    /// surface "belongs" to
    pub toplevel_parent: Option<HostSurfaceId>,
    /// Set to the immediate parent of this particular surface (if applicable)
    /// This is so the renderer can have an idea about the hierarchical relationships
    /// between surfaces within a top level domain.
    pub immediate_parent: Option<HostSurfaceId>,
    /// Relative to the parent (parent = 0), < 0 is behind parent, > 0 is in front
    /// of parent
    pub z_relative_to_parent: Option<i32>,
}

impl WlHostCommitInfo {
    pub fn buffer_input_offset(&self) -> [i32; 2] {
        // For now, we start at the origin, but the viewporter protocol may need this changed
        [0, 0]
    }

    pub fn buffer_input_size(&self, buffer_width: i32, buffer_height: i32) -> [i32; 2] {
        // For now, this will be the entire buffer, but as above, the viewporter protocol
        // may end up changing this
        [buffer_width, buffer_height]
    }

    pub fn surface_output_size_offseted(
        &self,
        buffer_width: i32,
        buffer_height: i32,
    ) -> Option<[i32; 2]> {
        let output_size = self.surface_output_size(buffer_width, buffer_height);

        if output_size[0] == 0 || output_size[1] == 0 {
            None
        } else {
            Some([output_size[0] + self.buffer_offset_x, output_size[1] + self.buffer_offset_y])
        }
    }

    pub fn surface_output_size(&self, buffer_width: i32, buffer_height: i32) -> [i32; 2] {
        // Take into account the buffer scales
        let buffer_input_size = self.buffer_input_size(buffer_width, buffer_height);

        let scaled_width = buffer_input_size[0] / 1;
        let scaled_height = buffer_input_size[1] / 1;

        let surface_size = match &self.buffer {
            Some(reference) => {
                match reference {
                    HostBufferReference::NullBuffer => {
                        // Why are we here? We shouldn't be here
                        [0, 0]
                    }
                    HostBufferReference::Buffer(_) => match self.transform {
                        crate::messages::WlBufferTransform::Normal
                        | crate::messages::WlBufferTransform::Ccw180
                        | crate::messages::WlBufferTransform::Flipped
                        | crate::messages::WlBufferTransform::Flipped180Ccw => {
                            [scaled_width, scaled_height]
                        }
                        _ => [scaled_height, scaled_width],
                    },
                }
            }
            None => [0, 0],
        };

        surface_size
    }
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
pub enum WlHostMouseButton {
    /// Left mouse button
    Left,
    /// Middle mouse button
    Middle,
    /// Right mouse button
    Right,
    /// Back mouse button.
    Back,
    /// Forward mouse button.
    Forward,
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
pub enum WlHostElementState {
    Pressed,
    Released,
}

#[derive(Debug, Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
pub struct WlHostPhysicalSize {
    pub width: u32,
    pub height: u32,
}

/// Simple mirror image of the transform Wayland
#[derive(Debug, Serialize, Deserialize, Default, Clone)]
pub enum WlBufferTransform {
    /// No transform
    #[default]
    Normal,
    /// 90 degrees counter clock wise
    Ccw90,
    /// 180 degrees counter clock wise
    Ccw180,
    /// 270 degrees counter clock wise
    Ccw270,
    /// Flipped around vertex axis
    Flipped,
    /// Flipped and rotate 90 degrees counter clock wise
    Flipped90Ccw,
    /// Flipped and rotate 180 degrees counter clock wise
    Flipped180Ccw,
    /// Flipped and rotate 270 degrees counter clock wise
    Flipped270Ccw,
}

impl From<Transform> for WlBufferTransform {
    fn from(value: Transform) -> Self {
        match value {
            Transform::Normal => WlBufferTransform::Normal,
            Transform::Flipped => WlBufferTransform::Flipped,
            Transform::_90 => WlBufferTransform::Ccw90,
            Transform::_180 => WlBufferTransform::Ccw180,
            Transform::_270 => WlBufferTransform::Ccw270,
            Transform::Flipped90 => WlBufferTransform::Flipped90Ccw,
            Transform::Flipped180 => WlBufferTransform::Flipped180Ccw,
            Transform::Flipped270 => WlBufferTransform::Flipped270Ccw,
            _ => {
                panic!("Failed to convert transform for {:?}", value);
            }
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct DelegateBufferDescription {
    pub file_descriptor: c_int,
    pub process_id: u32,
}

pub type HostSurfaceId = u32;
pub type HostBufferId = u32;

// Copy of Android's metastate, was not declared serializable.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct MetaState {
    pub alt_on: bool,
    pub alt_left_on: bool,
    pub alt_right_on: bool,
    pub shift_on: bool,
    pub shift_left_on: bool,
    pub shift_right_on: bool,
    pub sym_on: bool,
    pub function_on: bool,
    pub ctrl_on: bool,
    pub ctrl_left_on: bool,
    pub ctrl_right_on: bool,
    pub meta_on: bool,
    pub meta_left_on: bool,
    pub meta_right_on: bool,
    pub caps_lock_on: bool,
    pub num_lock_on: bool,
    pub scroll_lock_on: bool,
}

impl From<ndk::event::MetaState> for MetaState {
    fn from(value: ndk::event::MetaState) -> Self {
        let mut state = MetaState::default();
        state.alt_on = value.alt_on();
        state.alt_left_on = value.alt_left_on();
        state.alt_right_on = value.alt_right_on();
        state.shift_on = value.shift_on();
        state.shift_left_on = value.shift_left_on();
        state.shift_right_on = value.shift_right_on();
        state.sym_on = value.sym_on();
        state.function_on = value.sym_on();
        state.ctrl_on = value.ctrl_on();
        state.ctrl_left_on = value.ctrl_left_on();
        state.ctrl_right_on = value.ctrl_right_on();
        state.meta_on = value.meta_on();
        state.meta_left_on = value.meta_left_on();
        state.meta_right_on = value.meta_right_on();
        state.caps_lock_on = value.caps_lock_on();
        state.num_lock_on = value.num_lock_on();
        state.scroll_lock_on = value.scroll_lock_on();
        return state;
    }
}

/// Host to compositor messages
/// These will be defined to be as close as possible
/// to the winit window/device events so as to give
/// the delegate enough room to translate from the underlying
/// message format.
/// The ObjectId is used to indicate the particular window that
/// the message was generated for.
#[derive(Debug, Serialize, Deserialize)]
pub enum WlHostToCompositorMessage {
    None,
    CloseRequested(HostSurfaceId),
    Focused(HostSurfaceId, bool),
    Resized(HostSurfaceId, WlHostPhysicalSize),
    FrameCallback(HostSurfaceId),
    /// X and Y in pixels relative to the top left corner of the "client"
    /// portion of the window
    /// The u32 is the timestamp in milliseconds
    CursorMoved(HostSurfaceId, f64, f64, u32),
    CursorEntered(HostSurfaceId),
    CursorLeft(HostSurfaceId),
    KeyboardEnter(HostSurfaceId),
    KeyboardLeave(HostSurfaceId),
    /// The first value represents the raw key code to be set
    /// to the client
    Keyboard(u32, Option<u32>, WlHostElementState, MetaState),
    MouseInput(HostSurfaceId, WlHostElementState, WlHostMouseButton, u32),
    /// f64 has the pixel delta of the scroll amount
    /// There is also a line delta method, that will
    /// need to be supported as well depending on
    /// the type of input received
    MouseWheel(
        HostSurfaceId, //surface
        f64,           //h_scroll
        f64,           //v_scroll
        u32,           //time
    ),
    /// A frame event (similar to Wayland .frame) which signifies
    /// the end of a series of related mouse events
    MouseFrame,
    RedrawRequested(HostSurfaceId),

    /// Send a notification to the compositor to
    /// issue a buffer release to the client
    BufferRelease(HostBufferId),

    // Enter and leave will typically be used
    // for when the surface is mapped/unmapped
    /// Surface has entered the virtual "output"
    SurfaceEnterOutput(HostSurfaceId),

    /// Surface has left the virtual "output"
    SurfaceLeaveOutput(HostSurfaceId),
}

/// Compositor to host messages
#[derive(Debug, Serialize, Deserialize)]
pub enum WlCompositorToHostMessage {
    NoOp,
    SurfaceCreated(HostSurfaceId),
    SurfaceDestroyed(HostSurfaceId),
    BufferDefinition(HostBufferId, WlHostBufferInfo),
    /// Used to indicate that the whole pidfd/pidfd_open routine
    /// is not necessary as the host+renderer and the compositor
    /// share the same process.
    BufferDefinitionDirect(HostBufferId, WlHostBufferInfo),
    BufferDestroy(HostBufferId),
    SurfaceCommit(HostSurfaceId, WlHostCommitInfo),
    DeferredSurfaceCommit(HostSurfaceId, WlHostCommitInfo),
    /// The first is the actual surface, the second is the parent id
    /// The initial relative z order is also transmitted
    DeferredSurfaceAssociation(HostSurfaceId, HostSurfaceId, i32),
    BufferTest(DelegateBufferDescription),
    CompositorConnectionInfo(u32),
    ConnectionInitiate,
}

/// Some helper functions for dealing with this type
impl WlCompositorToHostMessage {
    pub fn deferred_surface_association(&self) -> (HostSurfaceId, HostSurfaceId, i32) {
        match self {
            Self::DeferredSurfaceAssociation(parent, surface, relative_z) => {
                (*parent, *surface, *relative_z)
            }
            _ => {
                panic!("Message is not a deferred surface association type");
            }
        }
    }

    pub fn compositor_pid(&self) -> u32 {
        match self {
            Self::CompositorConnectionInfo(pid) => *pid,
            _ => {
                panic!("Message is not a compositor pid type");
            }
        }
    }

    pub fn surface_id(&self) -> HostSurfaceId {
        match self {
            Self::DeferredSurfaceAssociation(id, _, _) => *id,
            Self::DeferredSurfaceCommit(id, _) => *id,
            Self::SurfaceCommit(id, _) => *id,
            Self::SurfaceCreated(id) => *id,
            Self::SurfaceDestroyed(id) => *id,
            _ => {
                panic!("Message does not have a surface id");
            }
        }
    }

    pub fn buffer_id(&self) -> HostBufferId {
        match self {
            Self::BufferDefinition(buffer_id, _) => *buffer_id,
            Self::BufferDefinitionDirect(buffer_id, _) => *buffer_id,
            Self::BufferDestroy(buffer_id) => *buffer_id,
            _ => {
                panic!("Message does not have a buffer id");
            }
        }
    }

    pub fn buffer_info(&self) -> &WlHostBufferInfo {
        match self {
            Self::BufferDefinition(_, buffer_def) => buffer_def,
            Self::BufferDefinitionDirect(_, buffer_def) => buffer_def,
            _ => {
                panic!("Message does not have a buffer definition");
            }
        }
    }

    pub fn commit_info(&self) -> &WlHostCommitInfo {
        match self {
            Self::DeferredSurfaceCommit(_, commit) => commit,
            Self::SurfaceCommit(_, commit) => commit,
            _ => {
                panic!("Message does not have commit info attached");
            }
        }
    }
}
