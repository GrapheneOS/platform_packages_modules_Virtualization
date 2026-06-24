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
use crate::messages::HostSurfaceId;
use std::collections::VecDeque;
use std::sync::Arc;
use std::time::{Duration, Instant};
use vulkano::swapchain::{AcquireNextImageInfo, Swapchain};
use vulkano::sync::fence::Fence;
use vulkano::{Validated, VulkanError};

use crate::messages::{WlHostFenceCompletion, WlHostPollRequest};

#[derive(Debug)]
pub enum WlHostFencePoll {
    // Fence, token and target surface id for notification
    Normal(Arc<Fence>, u32, HostSurfaceId),

    // Fence, image index and target surface id for notification
    SwapchainImageRelease(Arc<Fence>, u32, HostSurfaceId),
}

impl WlHostFencePoll {
    pub fn fence(&self) -> Arc<Fence> {
        match self {
            Self::Normal(fence, _, _) => fence.clone(),
            Self::SwapchainImageRelease(fence, _, _) => fence.clone(),
            _ => {
                panic!("Undefined fence poll type! {:?}", self);
            }
        }
    }

    // Use this when an image has been acquired as a result of a swapchain poll
    //
    pub fn from_swapchain_poll(swapchain_poll: &WlHostSwapchainPoll, swapchain_index: u32) -> Self {
        WlHostFencePoll::SwapchainImageRelease(
            swapchain_poll.fence_to_use.clone(),
            swapchain_index,
            swapchain_poll.surface_id,
        )
    }
}

// Conversion implementations to convert
// a poll request to the appropriate types
// used internally by the fence poll thread
impl From<WlHostPollRequest> for WlHostFencePoll {
    fn from(value: WlHostPollRequest) -> Self {
        match value {
            WlHostPollRequest::Fence(fence, token, surface_id) => {
                WlHostFencePoll::Normal(fence, token, surface_id)
            }
            _ => {
                panic!("Shouldn't be here really!");
            }
        }
    }
}

impl From<WlHostPollRequest> for WlHostSwapchainPoll {
    fn from(value: WlHostPollRequest) -> Self {
        match value {
            WlHostPollRequest::SwapchainPoll(fence, swapchain, surface_id) => {
                // We can do an implicit reset of the fence
                unsafe {
                    let _ = fence.reset();
                }

                WlHostSwapchainPoll {
                    swapchain: swapchain,
                    fence_to_use: fence,
                    surface_id: surface_id,
                    time_added: Instant::now(),
                }
            }
            _ => {
                panic!("Shouldn't be here really!");
            }
        }
    }
}

impl WlHostSwapchainPoll {
    pub fn has_timed_out(&self) -> bool {
        self.time_added.elapsed() >= Duration::from_millis(250)
    }
}

#[derive(Debug)]
pub struct WlHostSwapchainPoll {
    // The swapchain to use to poll for a new image index
    swapchain: Arc<Swapchain>,

    // This fence is to be used as an input into
    fence_to_use: Arc<Fence>,

    // The surface that is associated with this polling operation
    surface_id: HostSurfaceId,

    // Time added (for poll timeouts)
    time_added: Instant,
}

impl WlHostSwapchainPoll {
    pub fn swapchain(&self) -> Arc<Swapchain> {
        self.swapchain.clone()
    }

    pub fn fence(&self) -> Arc<Fence> {
        self.fence_to_use.clone()
    }

    pub fn surface_id(&self) -> HostSurfaceId {
        self.surface_id
    }

    pub fn time_added(&self) -> Instant {
        self.time_added
    }
}

pub trait FencePollProxy {
    fn recv(&mut self) -> Option<WlHostPollRequest>;
    fn try_recv(&mut self) -> Option<WlHostPollRequest>;
    fn completion(&mut self, completion: WlHostFenceCompletion);

    /// Called at the start of the loop to send over
    /// the object that can be used to make poll
    /// requests to the thread.
    fn notify_connection(&mut self);
}

pub struct VkFencePoller<T>
where
    T: FencePollProxy,
{
    proxy: T,
}

impl<T> VkFencePoller<T>
where
    T: FencePollProxy,
{
    pub fn new(proxy: T) -> Self {
        Self { proxy: proxy }
    }

    pub fn poll_entry(&mut self) {
        self.vk_fence_swapchain_poll();
    }

    pub fn vk_fence_swapchain_poll(&mut self) {
        let mut fence_vec: VecDeque<WlHostFencePoll> = VecDeque::new();
        let mut swapchain_vec: VecDeque<WlHostSwapchainPoll> = VecDeque::new();

        // Send over our sender to the main thread (we can be sent fence poll operations)
        self.proxy.notify_connection();

        loop {
            let swapchain_empty =
                self.fence_poll_swapchain_pass(&mut fence_vec, &mut swapchain_vec);
            let fence_empty = self.fence_poll_fence_pass(&mut fence_vec);

            if fence_empty && swapchain_empty {
                // If both poll lists are empty, we can block waiting for incoming polling requests
                // println!("Blocking receive...");
                let poll_req_result = self.proxy.recv();
                match poll_req_result {
                    Some(poll_req) => {
                        // Add the fence to the back of the list
                        match poll_req {
                            WlHostPollRequest::Fence(_, _, _) => {
                                // println!("fence poll req");
                                fence_vec.push_back(WlHostFencePoll::from(poll_req));
                            }
                            WlHostPollRequest::SwapchainPoll(_, _, _) => {
                                // let m = poll_req.clone();
                                // println!("swapchain poll req swp");
                                swapchain_vec.push_back(WlHostSwapchainPoll::from(poll_req));
                            }
                        }
                    }
                    None => {
                        panic!("Receive error on fence poll thread");
                    }
                }
            } else {
                // Drain the fence receiver path and populate the appropriate lists as needed
                // Have a way to limit the number of poll requests to drain per pass to prevent
                // spending too much CPU time here.
                let mut drains_per_pass: u32 = 3;
                // println!("Non-empty recv");
                while drains_per_pass > 0 {
                    let poll_req_result = self.proxy.try_recv();
                    match poll_req_result {
                        Some(poll_req) => {
                            // Add the fence to the back of the list
                            match poll_req {
                                WlHostPollRequest::Fence(_, _, _) => {
                                    // println!("fence poll req -> ne");
                                    fence_vec.push_back(WlHostFencePoll::from(poll_req));
                                }
                                WlHostPollRequest::SwapchainPoll(_, _, _) => {
                                    //let m = poll_req.clone();
                                    // println!("swap poll req -> ne swp");
                                    swapchain_vec.push_back(WlHostSwapchainPoll::from(poll_req));
                                }
                            }
                        }
                        None => {
                            // Break the loop
                            break;
                        }
                    }
                    drains_per_pass -= 1;
                }
            }
        }
    }

    pub fn fence_poll_fence_pass(&mut self, fence_list: &mut VecDeque<WlHostFencePoll>) -> bool {
        if fence_list.len() > 0 {
            fence_list.retain(|fence| {
                let wait_fence = fence.fence();

                let wait_result = wait_fence.wait(Some(Duration::from_secs(0)));
                match wait_result {
                    Ok(_) => {
                        let completion = match fence {
                            WlHostFencePoll::Normal(_, token, surface_id) => {
                                WlHostFenceCompletion::SurfaceFenceCompleted(*token, *surface_id)
                            }
                            WlHostFencePoll::SwapchainImageRelease(_, image_index, surface_id) => {
                                WlHostFenceCompletion::SwapchainImageReleased(
                                    *image_index,
                                    *surface_id,
                                )
                            }
                        };

                        log::trace!("Fence completion: {:?}", completion);
                        self.proxy.completion(completion);
                        false
                    }
                    Err(err) => {
                        if err != VulkanError::Timeout {
                            panic!("Unknown error from fence poll pass {}", err);
                        }
                        true
                    }
                }
            });

            fence_list.len() == 0
        } else {
            true
        }
    }

    pub fn fence_poll_swapchain_pass(
        &mut self,
        fence_list: &mut VecDeque<WlHostFencePoll>,
        swapchain_list: &mut VecDeque<WlHostSwapchainPoll>,
    ) -> bool {
        if swapchain_list.len() > 0 {
            swapchain_list.retain(|swapchain_poll| {
                let acquire_info = AcquireNextImageInfo {
                    timeout: Some(Duration::from_secs(0)),
                    semaphore: None,
                    fence: Some(swapchain_poll.fence()),
                    ..Default::default()
                };

                unsafe {
                    let swapchain_result =
                        swapchain_poll.swapchain().acquire_next_image(&acquire_info);
                    match swapchain_result {
                        Ok(acquired_image) => {
                            let image_index = acquired_image.image_index;
                            log::trace!("Image acquired: {:?}", acquired_image);
                            // Now that we have acquired a new image from the swapchain, move it to
                            // the fence list so it can be polled for actual release
                            fence_list.push_back(WlHostFencePoll::from_swapchain_poll(
                                swapchain_poll,
                                image_index,
                            ));

                            // An intermediate notification can be sent here (where we have acquired
                            // a new image, but the associated fence has
                            // not been signaled). However, I am not entirely sure how useful that
                            // notification would be.
                            false
                        }
                        Err(err) => {
                            let err_completion = WlHostFenceCompletion::SwapchainImageReleased(
                                u32::MAX,
                                swapchain_poll.surface_id(),
                            );
                            match err {
                                Validated::Error(vk_error) => {
                                    if vk_error == VulkanError::OutOfDate {
                                        log::error!("swapchain out of date!");
                                        return false;
                                    } else if vk_error != VulkanError::Timeout
                                        && vk_error != VulkanError::NotReady
                                    {
                                        log::error!(
                                            "Unknown error from swapchain poll pass {}",
                                            vk_error
                                        );
                                        self.proxy.completion(err_completion);
                                        return false;
                                    } else {
                                        if swapchain_poll.has_timed_out() {
                                            log::error!("Swapchain time out!");
                                            // If we have timed out, we need to send an error as
                                            // well
                                            self.proxy.completion(err_completion);
                                            return false;
                                        }
                                        return true;
                                    }
                                }
                                Validated::ValidationError(validation_error) => {
                                    log::error!("validation error:");
                                    log::error!("context: {}", validation_error.context);
                                    log::error!("problem: {}", validation_error.problem);
                                    let completion = WlHostFenceCompletion::SwapchainImageReleased(
                                        u32::MAX,
                                        swapchain_poll.surface_id(),
                                    );
                                    self.proxy.completion(completion);
                                    return false;
                                }
                            }
                        }
                    }
                }
            });

            // If we have drained this list than we are empty in this pass
            swapchain_list.len() == 0
        } else {
            true
        }
    }
}
