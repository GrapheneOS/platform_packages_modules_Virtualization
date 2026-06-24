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
mod ffi;
mod host;
mod messages;
mod pixel_blob;
mod renderer;
mod wlcompositor;

use nix::unistd::sleep;

use android_logger::Config;
use calloop::{EventLoop, channel};
use core::ffi::c_void;
use host::host_application::WlHostApplication;
use host::vk_fence_swapchain_poll::{FencePollProxy, VkFencePoller};
use log::LevelFilter;
use std::time::Duration;
use wlcompositor::state::compositor_entry;

use crate::host::bit_to_symbol_map::{BitToSymbolMap, BitToValue};
use crate::host::host_application::HostToplevelItem;
use crate::messages::{
    WlHostBufferInfo, WlHostCommitInfo, WlHostElementState, WlHostPhysicalSize,
    WlHostToCompositorMessage,
};
use crate::pixel_blob::ShmPixelBlob;
use crate::renderer::vulkan::surface::swapchain::RendererWindowSurfaceData;
use crate::wlcompositor::state::CompositorMessage;

use crate::host::android::android_event::android_event_set_tx;
use crate::host::android::android_messages::{
    AndroidEvent, AndroidFenceNotification, AndroidMouseEvent, KeyEvent, SurfaceEvent,
};
use crate::host::android::android_window::{native_window_attach, native_window_detach};
use crate::host::android::fence_poller_proxy::AndroidFencePollerProxy;
use crate::host::android::jvm_interface::send_toast;

// Very useful for debugging in logcat
fn install_panic_hook() {
    std::panic::set_hook(Box::new(|panic_info| {
        let backtrace = std::backtrace::Backtrace::force_capture();
        log::error!("PANIC: {}, backtrace: {}", panic_info, backtrace);
    }));
}

pub fn compositor_native_entry() {
    android_logger::init_once(Config::default().with_max_level(LevelFilter::Debug));
    install_panic_hook();
    log::info!("Here's native compositor code running!");

    // Start the compositor thread and retrieve a Sender used as
    // an rx for the compositor side.
    let compositor_sender = compositor_entry();
    let mut event_loop: EventLoop<WlHostApplication> = EventLoop::try_new().unwrap();
    let handle = event_loop.handle();
    let mut host_app: WlHostApplication =
        WlHostApplication::new().expect("WlHostApplication/renderer should have been created.");

    // Insert Android side event handlers
    let (evt_send_tx, evt_send_rx) = channel::channel();
    // EVENT_SENDER.set(evt_send_tx).unwrap();
    android_event_set_tx(evt_send_tx);

    // Insert the handlers from the event sender here
    handle.insert_source(evt_send_rx, |event, _a, app| {
        match event {
            channel::Event::Msg(event) => match event {
                AndroidEvent::Surface(event) => match event {
                    SurfaceEvent::Created { app_activity_id, surface } => {
                        // Attach the surface (ANativeWindow pointer)
                        let render_data =
                            RendererWindowSurfaceData::Android(surface.clone().0.as_ptr() as *mut c_void);

                        let host_surface_id = app.host_android_surface_id_from_activity_id(app_activity_id);
                        if let Some(host_surface) = host_surface_id {
                            let toplevel = app.host_get_per_toplevel(host_surface);
                            if let Some(info) = toplevel {
                                let create_info = match info {
                                    HostToplevelItem::Android(data) => {
                                        Some(data.create_info.clone())
                                    },
                                    _ => {
                                        None
                                    }
                                };

                                if create_info.is_some() {
                                    // Attach the swapchain using the ANativeWindow
                                    app.host_os_req_attach_swapchain(render_data, create_info.unwrap());
                                    native_window_attach(app_activity_id, surface);
                                } else {
                                    // TODO: Panics are here for debugging purposes only
                                    // These should be handled more gracefully
                                    panic!("Tried to attach a swapchain to an unknown surface");
                                }
                            }

                        } else {
                            // Drop this (?) Should log this
                            panic!("Tried to attach a swapchain to an unknown surface");
                        }
                    },
                    SurfaceEvent::Destroyed { app_activity_id } => {
                        // TODO: We need to release the swapchain from the activity window.
                        // If no swapchain is attached, updates will be allowed but be ignored
                        native_window_detach(app_activity_id);
                    },
                    SurfaceEvent::Changed { app_activity_id, format, width, height, tx: _ } => {
                        let surface_id = app.host_android_surface_id_from_activity_id(app_activity_id);

                        if surface_id.is_some() {
                            // Resizes the local swapchain for the window
                            app.host_resize_window_swapchain(surface_id.unwrap(), width, height);

                            // Sends the notification to the client that the window has been resized
                            app.host_req_resize(surface_id.unwrap(), WlHostPhysicalSize {
                                width: width.try_into().unwrap(), height: height.try_into().unwrap() });
                        }

                        log::trace!(
                            "rust: waylandSurfaceChanged! app_activity_id: {}, format: {}, width: {}, height: {}",
                            app_activity_id,
                            format,
                            width,
                            height
                        );
                    }
                },
                AndroidEvent::Key(event) => match event {
                    KeyEvent::Key {app_activity_id, time, key, state, meta_state}=> {
                        let surface_id = app.host_android_surface_id_from_activity_id(app_activity_id);
                        // HACK HACK HACK: until we have input, simulate a keyboard enter event to get keystrokes functioning
                        if let Some(surface_id) = surface_id {
                            app.host_req_keyboard_enter(surface_id);
                        }
                        app.host_req_keyboard_input(key, Some(time), state, meta_state);
                    },
                    _ => {
                        log::warn!("Not sure if we ever get these from android? [{:#?}]", event)
                    }
                }
                AndroidEvent::Mouse(event) => {
                    let activity_id = event.activity_id;
                    let surface = app.host_android_surface_id_from_activity_id(activity_id);

                    match event.mouse_event {
                        AndroidMouseEvent::Move(point) => {
                            if surface.is_some() {
                                for current in point {
                                    // Pass each event as is
                                    app.host_req_cursor_moved(
                                        surface.unwrap(),
                                        current.px,
                                        current.py,
                                        current.time
                                    );
                                }

                                // End it with a frame request
                                app.host_req_mouse_frame();
                            }
                        },
                        AndroidMouseEvent::ButtonPress(mask, point) => {
                            // Detect the difference in mask from previous and issue events
                            let pressed_button_list = app.host_map_mouse_button_pressed(mask.mask);
                            log::debug!("press list = {:?}", pressed_button_list.clone());

                            for button in pressed_button_list {
                                app.host_req_mouse_input(WlHostElementState::Pressed, button, point.time);
                            }

                            app.host_req_mouse_frame();
                        },
                        AndroidMouseEvent::ButtonRelease(mask, point) => {
                            // Same as the press event
                            let released_button_list = app.host_map_mouse_button_release(mask.mask);
                            log::debug!("release list = {:?}", released_button_list.clone());

                            for button in released_button_list {
                                app.host_req_mouse_input(WlHostElementState::Released, button, point.time);
                            }

                            app.host_req_mouse_frame();
                        },
                        AndroidMouseEvent::Enter(point) => {
                            if let Some(surface_id) = surface {
                                app.host_req_cursor_enter(surface_id);
                            }
                        },
                        AndroidMouseEvent::Exit(point) => {
                            if let Some(surface_id) = surface {
                                app.host_req_cursor_leave(surface_id);
                            }
                        },
                        AndroidMouseEvent::WheelScroll(scroll_list) => {
                            if let Some(surface_id) = surface {
                                for scroll_event in scroll_list {
                                    app.host_req_mouse_wheel(surface_id,
                                        scroll_event.0 as f64,
                                        scroll_event.1 as f64,
                                        scroll_event.2
                                    );
                                }

                                app.host_req_mouse_frame();
                            }
                        },
                        _ => {}
                    }
                }
            },
            channel::Event::Closed => {
            }
        }
    }).unwrap();

    // VULKAN/RENDERER messages
    // Insert the handlers from the Vulkan fence/swapchain poller
    // The first channel created here is for communication TO the poller thread
    let (vk_poller_tx, vk_poller_rx) = channel::channel();
    let (vk_main_tx, vk_main_rx) = channel::channel();

    // The fence poller takes the request channel (vk_poller_tx) so it can issue it as
    // a notification event ONCE the thread has been started.
    let fence_poller_proxy = AndroidFencePollerProxy::new(
        vk_poller_rx, // Receive side of poll requests
        vk_main_tx,   // Transmit side of response/events resulting from polls
        vk_poller_tx, // Transmit channel used to SEND requests to the poller
    );

    // Create our fence poller thread (for Vulkan use)
    std::thread::spawn(move || {
        let mut poller = VkFencePoller::new(fence_poller_proxy);
        poller.poll_entry();
    });

    // Insert the Vulkan poll completion handler within the event loop
    handle
        .insert_source(vk_main_rx, |event, _a, app| {
            match event {
                channel::Event::Msg(completion) => {
                    // Hand off the completion request
                    match completion {
                        AndroidFenceNotification::Connection(req_sender) => {
                            app.host_os_req_attach_poller_sender(req_sender);
                        }
                        AndroidFenceNotification::Completion(fence_completion) => {
                            app.host_req_fence_completion(fence_completion);
                        }
                    }
                }
                channel::Event::Closed => {}
            }
        })
        .unwrap();

    // COMPOSITOR interfacing messages
    let (compositor_to_host_tx, host_rx) = channel::channel();

    // This is the message we send to the compositor thread to initiate
    // the connection with the host side.
    let link_establish_message = CompositorMessage {
        monolithic_sender: Some(compositor_to_host_tx.clone()),
        compositor_message: WlHostToCompositorMessage::None,
    };

    // Insert our host side compositor message handlers
    handle
        .insert_source(host_rx, |event, _, app| match event {
            channel::Event::Msg(host_message) => {
                app.host_on_event_default(host_message);
            }
            channel::Event::Closed => {}
        })
        .unwrap();

    if true {
        // Normal mode
        log::info!("Entering normal compositor mode");

        // Send the message over to establish our link with the compositor thread
        // (This scheme can be cleaned up as well)
        let _ = compositor_sender.send(
            wlcompositor::state::CompositorThreadMessage::CompositorMessage(link_establish_message),
        );

        host_app.host_os_req_attach_compositor_sender(compositor_sender);
        let _ = event_loop.run(None, &mut host_app, |_app| {});
    } else {
        // Test mode to verify that Window creation/SHM passing works correctly.
        // compositor_to_host_rx: can be used to send messages directly to the host loop
        //
        log::info!("Entering test mode");

        std::thread::spawn(move || {
            sleep(10);
            let _ =
                compositor_to_host_tx.send(messages::WlCompositorToHostMessage::SurfaceCreated(1));
            sleep(1);

            // Make a few pixel blobs here and fill with some solid colors
            let mut solid_0: ShmPixelBlob = ShmPixelBlob::default();
            let mut solid_1: ShmPixelBlob = ShmPixelBlob::default();

            // solid_0.dummy_resize(640, 480, 2560);
            solid_0.pack_fill_pixels(0xFF00FF00, 640, 480, 2560).unwrap();
            // solid_1.dummy_resize(640, 480, 2560);
            solid_1.pack_fill_pixels(0xFF0000FF, 640, 480, 2560).unwrap();

            let _ = compositor_to_host_tx.send(
                messages::WlCompositorToHostMessage::BufferDefinitionDirect(
                    1,
                    WlHostBufferInfo {
                        buffer_fd: solid_0.blob_raw_fd(),
                        width: 640,
                        height: 480,
                        stride: 2560,
                        offset: 0,
                        format: 1, // Fixed XRGB8888
                    },
                ),
            );

            sleep(2);

            // Define our other buffer
            let _ = compositor_to_host_tx.send(
                messages::WlCompositorToHostMessage::BufferDefinitionDirect(
                    2,
                    WlHostBufferInfo {
                        buffer_fd: solid_1.blob_raw_fd(),
                        width: 640,
                        height: 480,
                        stride: 2560,
                        offset: 0,
                        format: 1, // Fixed XRGB8888
                    },
                ),
            );
            // compositor_to_host_tx.send()
            // Window should be created and popped up now
            let _ = compositor_to_host_tx.send(messages::WlCompositorToHostMessage::SurfaceCommit(
                1,
                WlHostCommitInfo {
                    buffer_offset_x: 0,
                    buffer_offset_y: 0,
                    surface_offset: None,
                    buffer: Some(messages::HostBufferReference::Buffer(1)),
                    transform: messages::WlBufferTransform::Normal,
                    role_for_surface: messages::WlSurfaceRole::TopLevel,
                    host_surface_type: messages::WlHostSurfaceType::HostWindow,
                    toplevel_parent: None,
                    immediate_parent: None,
                    z_relative_to_parent: None,
                },
            ));

            let delay = Duration::from_millis(5);
            loop {
                // Push a second update to the window in case the first one does not show up
                let _ =
                    compositor_to_host_tx.send(messages::WlCompositorToHostMessage::SurfaceCommit(
                        1,
                        WlHostCommitInfo {
                            buffer_offset_x: 0,
                            buffer_offset_y: 0,
                            surface_offset: None,
                            buffer: Some(messages::HostBufferReference::Buffer(1)),
                            transform: messages::WlBufferTransform::Normal,
                            role_for_surface: messages::WlSurfaceRole::TopLevel,
                            host_surface_type: messages::WlHostSurfaceType::HostWindow,
                            toplevel_parent: None,
                            immediate_parent: None,
                            z_relative_to_parent: None,
                        },
                    ));

                std::thread::sleep(delay);
                let _ =
                    compositor_to_host_tx.send(messages::WlCompositorToHostMessage::SurfaceCommit(
                        1,
                        WlHostCommitInfo {
                            buffer_offset_x: 0,
                            buffer_offset_y: 0,
                            surface_offset: None,
                            buffer: Some(messages::HostBufferReference::Buffer(2)),
                            transform: messages::WlBufferTransform::Normal,
                            role_for_surface: messages::WlSurfaceRole::TopLevel,
                            host_surface_type: messages::WlHostSurfaceType::HostWindow,
                            toplevel_parent: None,
                            immediate_parent: None,
                            z_relative_to_parent: None,
                        },
                    ));
                // sleep(5);
                std::thread::sleep(delay);
            }
        });

        let _ = event_loop.run(None, &mut host_app, |_app| {});
    }
}

#[unsafe(no_mangle)]
// Dummy function to satisfy the linking requirement for android_main
pub extern "C" fn android_main(_dummy: *mut c_void) {}
