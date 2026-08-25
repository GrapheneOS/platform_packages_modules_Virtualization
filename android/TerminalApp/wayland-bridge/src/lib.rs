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

//! Wayland Android Bridge.

mod ffi;
mod host;
mod messages;
mod pixel_blob;
mod renderer;
mod wlcompositor;

use std::time::Duration;

use android_logger::Config;
use calloop::timer::{TimeoutAction, Timer};
use calloop::{EventLoop, channel};
use core::ffi::c_void;
use host::host_application::WlHostApplication;
use host::vk_fence_swapchain_poll::{FencePollProxy, VkFencePoller};
use log::LevelFilter;
use wlcompositor::state::compositor_entry;

use crate::host::host_application::HostToplevelItem;
use crate::messages::{WlHostElementState, WlHostPhysicalSize, WlHostToCompositorMessage};
use crate::renderer::vulkan::surface::swapchain::RendererWindowSurfaceData;
use crate::wlcompositor::state::CompositorMessage;

use crate::host::android::android_event::android_event_set_tx;
use crate::host::android::android_messages::{
    AndroidEvent, AndroidFenceNotification, AndroidMouseEvent, KeyEvent, SurfaceEvent,
};
use crate::host::android::android_window::{native_window_attach, native_window_detach};
use crate::host::android::fence_poller_proxy::AndroidFencePollerProxy;

// Very useful for debugging in logcat
fn install_panic_hook() {
    std::panic::set_hook(Box::new(|panic_info| {
        let backtrace = std::backtrace::Backtrace::force_capture();
        log::error!("PANIC: {}, backtrace: {}", panic_info, backtrace);
    }));
}

/// Entry point for the compositor native code.
pub fn compositor_native_entry(files_dir: String, dpi: i32) {
    android_logger::init_once(Config::default().with_max_level(LevelFilter::Debug));
    install_panic_hook();
    log::info!("Here's native compositor code running! dpi: {}", dpi);

    // Start the compositor thread and retrieve a Sender used as
    // an rx for the compositor side.
    let compositor_sender = compositor_entry(files_dir, dpi);
    let mut event_loop: EventLoop<WlHostApplication> = EventLoop::try_new().unwrap();
    let handle = event_loop.handle();
    let mut host_app: WlHostApplication =
        WlHostApplication::new().expect("WlHostApplication/renderer should have been created.");

    // Insert Android side event handlers
    let (evt_send_tx, evt_send_rx) = channel::channel();
    // EVENT_SENDER.set(evt_send_tx).unwrap();
    android_event_set_tx(evt_send_tx);

    // Insert the handlers from the event sender here
    let loop_handle = handle.clone();
    handle.insert_source(evt_send_rx, move |event, _a, app| {
        match event {
            channel::Event::Msg(event) => match event {
                AndroidEvent::Surface(event) => match event {
                    SurfaceEvent::Created { app_activity_id, surface } => {
                        // Attach the surface (ANativeWindow pointer)
                        let render_data =
                            RendererWindowSurfaceData::Android(surface.clone().as_raw().as_ptr() as *mut c_void);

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

                                if let Some(mut info) = create_info {
                                    let width = surface.width();
                                    let height = surface.height();
                                    if width > 0 && height > 0 {
                                        info.target_window_size = [width, height];
                                        if let Some(HostToplevelItem::Android(per_window)) = app.host_get_per_toplevel_mut(host_surface) {
                                            per_window.create_info.target_window_size = [width, height];
                                        }

                                        // Sends the notification to the client that the window has been resized
                                        app.host_req_resize(host_surface, WlHostPhysicalSize {
                                            width: width.try_into().unwrap(), height: height.try_into().unwrap() });
                                    }

                                    // Attach the swapchain using the ANativeWindow
                                    app.host_os_req_attach_swapchain(render_data, info);
                                    native_window_attach(app_activity_id, surface);
                                } else {
                                    log::warn!("Tried to attach a swapchain to an unknown surface (missing create_info)");
                                }
                            } else {
                                log::warn!("Tried to attach a swapchain to an unknown surface (missing toplevel info)");
                            }
                        } else {
                            log::warn!("Tried to attach a swapchain to an unknown surface (missing host surface id)");
                        }
                    },
                    SurfaceEvent::Destroyed { app_activity_id } => {
                        native_window_detach(app_activity_id);
                    },
                    SurfaceEvent::Changed { app_activity_id, format, width, height } => {
                        let surface_id = app.host_android_surface_id_from_activity_id(app_activity_id);

                        if let Some(id) = surface_id {
                            // Resizes the local swapchain for the window
                            app.host_resize_window_swapchain(id, width, height);

                            // Sends the notification to the client that the window has been resized
                            app.host_req_resize(id, WlHostPhysicalSize {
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
                AndroidEvent::ActivityFinished { app_activity_id } => {
                    let surface_id =
                        app.host_android_surface_id_from_activity_id(app_activity_id);

                    if let Some(id) = surface_id {
                        app.host_req_close(id);

                        let timer = Timer::from_duration(Duration::from_secs(1));
                        let _ = loop_handle.insert_source(timer, move |_event, _metadata, app| {
                            app.host_force_close_window(id);
                            TimeoutAction::Drop
                        });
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
                }
                AndroidEvent::Mouse(event) => {
                    let activity_id = event.activity_id;
                    let surface = app.host_android_surface_id_from_activity_id(activity_id);

                    match event.mouse_event {
                        AndroidMouseEvent::Move(point) => {
                            if let Some(surf) = surface {
                                for current in point {
                                    // Pass each event as is
                                    app.host_req_cursor_moved(
                                        surf,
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
                        AndroidMouseEvent::Enter(_point) => {
                            if let Some(surface_id) = surface {
                                app.host_req_cursor_enter(surface_id);
                            }
                        },
                        AndroidMouseEvent::Exit(_point) => {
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

    // Create our fence poller thread (for Vulkan use) after epoll registration
    std::thread::spawn(move || {
        let mut poller = VkFencePoller::new(fence_poller_proxy);
        poller.poll_entry();
    });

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

    // Normal mode
    log::info!("Entering normal compositor mode");

    // Send the message over to establish our link with the compositor thread
    // (This scheme can be cleaned up as well)
    let _ = compositor_sender.send(
        wlcompositor::state::CompositorThreadMessage::CompositorMessage(link_establish_message),
    );

    host_app.host_os_req_attach_compositor_sender(compositor_sender);
    let _ = event_loop.run(None, &mut host_app, |_app| {});
}

#[unsafe(no_mangle)]
// Dummy function to satisfy the linking requirement for android_main
/// Android main entry point.
pub extern "C" fn android_main(_dummy: *mut c_void) {}
