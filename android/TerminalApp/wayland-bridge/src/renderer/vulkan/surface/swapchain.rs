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

use smithay::reexports::ash::vk::ANativeWindow;
use std::collections::VecDeque;
use std::{sync::Arc, time::Duration};
use vulkano::command_buffer::{AutoCommandBufferBuilder, PrimaryAutoCommandBuffer};
use vulkano::device::{Device, physical::PhysicalDevice};
use vulkano::format::Format;
use vulkano::image::{
    ImageUsage, SwapchainImage,
    view::{ImageView, ImageViewCreateInfo},
};
use vulkano::pipeline::graphics::viewport::Viewport;
use vulkano::render_pass::{Framebuffer, FramebufferCreateInfo, RenderPass};
use vulkano::swapchain::{ColorSpace, Surface, SurfaceInfo, Swapchain, SwapchainCreateInfo};
use vulkano::sync::fence::Fence;

use crate::renderer::error::RendererError;

#[derive(Debug, Default)]
pub struct DelegateRendererPollInfo {
    pub issue_frame_cb: bool,
    pub issue_swapchain_poll: bool,
}

pub struct DelegateRendererSwapchainPoll {
    pub fence: Arc<Fence>,
    pub swapchain: Arc<Swapchain>,
}

impl DelegateRendererPollInfo {
    pub fn _frame_cb_only() -> Self {
        DelegateRendererPollInfo { issue_frame_cb: true, issue_swapchain_poll: false }
    }

    pub fn _swapchain_poll_only() -> Self {
        DelegateRendererPollInfo { issue_frame_cb: false, issue_swapchain_poll: true }
    }
}

#[derive(Debug)]
pub struct HostRendererSwapchain {
    _vk_physical_device: Arc<PhysicalDevice>,
    vk_logical_device: Arc<Device>,
    vk_surface: Option<Arc<Surface>>,
    vk_swapchain: Option<Arc<Swapchain>>,
    vk_swapchain_images: Option<Vec<Arc<SwapchainImage>>>,
    vk_swapchain_image_views: Option<Vec<Arc<ImageView<SwapchainImage>>>>,
    vk_swapchain_framebuffers: Option<Vec<Arc<Framebuffer>>>,
    swapchain_format_colorspace: (Format, ColorSpace),
    render_pass: Option<Arc<RenderPass>>,
    vk_images_queue: VecDeque<u32>,
    vk_pending_images_queue: VecDeque<u32>,
    vk_images_fence: Vec<Arc<Fence>>,
    vk_max_present_queue_depth: u32,
    vk_present_image_hold: u32,
    vk_present_queue_count: u32,
    vk_current_fence_index: usize,
    vk_pending_frame_cb: bool,
    pending_resize: Option<[i32; 2]>,
}

#[derive(Debug)]
pub enum RendererWindowSurfaceData {
    Android(*mut ANativeWindow),
}

impl HostRendererSwapchain {
    pub fn swapchain(&self) -> Arc<Swapchain> {
        self.vk_swapchain.clone().unwrap()
    }

    pub fn new(
        device: Arc<PhysicalDevice>,
        logical_device: Arc<Device>,
        present_queue_family: u32,
        max_present_queue_depth: u32,
        present_image_hold_count: u32,
        window_data: RendererWindowSurfaceData,
    ) -> Result<Self, RendererError> {
        // Create the associated surface and select a suitable color format for it
        let surface = HostRendererSwapchain::surface_for_toplevel(
            device.clone(),
            present_queue_family,
            window_data,
        )
        .ok_or(RendererError::GenericFailure("Vulkan surface creation failure".into()))?;

        let selected_format =
            HostRendererSwapchain::choose_swapchain_format(device.clone(), surface.clone())?;
        log::trace!("New Swapchain: surface: {:?} fmt/colorspace: {:?}", surface, selected_format);

        // Ensure that we can meet the max_present_queue_depth constraint
        let capabilities = device
            .surface_capabilities(&surface.clone(), SurfaceInfo::default())
            .map_err(|err| RendererError::VulkanValidationError(err.to_string()))?;

        let min_image_count = capabilities.min_image_count;
        let max_image_count = capabilities.max_image_count.unwrap_or(128);
        let image_count_range = min_image_count..=max_image_count;
        let selected_image_count = if max_present_queue_depth != 0 {
            assert!(present_image_hold_count <= max_present_queue_depth);
            // The max_present_queue_depth MUST be within the range of min_image_count and
            // max_image_count

            if !image_count_range.contains(&max_present_queue_depth) {
                panic!(
                    "max_present_queue_depth must be in the range of min/max image count: max_qd: {} min: {}, max: {}",
                    max_present_queue_depth, min_image_count, max_image_count
                );
            }

            // Use it directly as the queue depth
            max_present_queue_depth
        } else {
            // max_present_queue_depth is 0, so choose a swapchain image size count
            // that meets the following constraints:
            // 1) In the range of min_image_count and max_image_count
            // 2) Greater than or equal to present_image_hold_count if non zero

            if present_image_hold_count == 0 {
                2.max(min_image_count)
            } else {
                let min_queue_depth = present_image_hold_count + 1;

                if min_queue_depth < min_image_count { min_image_count } else { min_queue_depth }
            }
        };

        Ok(Self {
            vk_logical_device: logical_device,
            _vk_physical_device: device,
            vk_swapchain: None,
            vk_swapchain_images: None,
            vk_swapchain_image_views: None,
            vk_swapchain_framebuffers: None,
            render_pass: None,
            swapchain_format_colorspace: selected_format,
            vk_surface: Some(surface),
            vk_images_queue: VecDeque::new(),
            vk_images_fence: Vec::new(),
            vk_pending_images_queue: VecDeque::new(),
            pending_resize: None,
            vk_present_image_hold: present_image_hold_count,
            vk_max_present_queue_depth: selected_image_count,
            vk_present_queue_count: 0,
            vk_current_fence_index: 0,
            vk_pending_frame_cb: false,
        })
    }

    pub fn get_color_format(&self) -> Format {
        self.swapchain_format_colorspace.0
    }

    pub fn _get_color_space(&self) -> ColorSpace {
        self.swapchain_format_colorspace.1
    }

    pub fn _swapchain_dimensions(&self) -> [u32; 2] {
        match self.vk_swapchain.as_ref() {
            Some(swapchain) => swapchain.image_extent(),
            None => [0, 0],
        }
    }

    pub fn swapchain_preamble(
        &self,
        cmd_builder: &mut AutoCommandBufferBuilder<PrimaryAutoCommandBuffer>,
    ) -> Result<(), RendererError> {
        let swapchain_extent = self.vk_swapchain.as_ref().unwrap().image_extent();
        let viewport = Viewport {
            origin: [0.0, 0.0],
            dimensions: [swapchain_extent[0] as f32, swapchain_extent[1] as f32],
            depth_range: 0.0..1.0,
        };

        // Set the viewport to the swapchain extent on the supplied command buffer
        cmd_builder.set_viewport(0, [viewport]);
        Ok(())
    }

    pub fn on_surface_fence_completion(&mut self, _token: u32) -> DelegateRendererPollInfo {
        let mut polling = DelegateRendererPollInfo::default();

        self.vk_present_queue_count += 1;
        if self.vk_present_queue_count < self.vk_max_present_queue_depth {
            // Issue the frame callback immediately
            polling.issue_frame_cb = true;
        } else {
            // The queue is full, we want to defer the
            // frame callback till the next release cycle
            // Set an internal flag
            self.vk_pending_frame_cb = true;
        }

        if self.vk_present_queue_count > self.vk_present_image_hold {
            // If we hit this condition, then we need to issue a swapchain poll
            // request.
            polling.issue_swapchain_poll = true;
        }

        polling
    }

    pub fn get_next_image(&mut self) -> Option<u32> {
        if !self.vk_images_queue.is_empty() {
            let index = self.vk_images_queue.pop_front().unwrap();

            // Add this to the pending image queue
            self.vk_pending_images_queue.push_back(index);
            Some(index)
        } else {
            // We are empty
            None
        }
    }

    pub fn get_swapchain_image_at_index(
        &self,
        index: u32,
    ) -> (Arc<SwapchainImage>, Arc<Framebuffer>, Arc<Fence>) {
        let image_index = index as usize;

        let image = self.vk_swapchain_images.as_ref().unwrap().get(image_index).unwrap();
        let fb = self.vk_swapchain_framebuffers.as_ref().unwrap().get(image_index).unwrap();
        let fence = self.vk_images_fence.get(image_index).unwrap();

        (image.clone(), fb.clone(), fence.clone())
    }

    pub fn image_poll(&mut self) -> DelegateRendererSwapchainPoll {
        let poll_fence = &self.vk_images_fence[self.vk_current_fence_index];
        let poll_swapchain = self.vk_swapchain.as_ref().unwrap().clone();

        // Wrap around as needed
        self.vk_current_fence_index += 1;
        if self.vk_current_fence_index >= poll_swapchain.image_count().try_into().unwrap() {
            self.vk_current_fence_index = 0;
        }

        DelegateRendererSwapchainPoll { fence: poll_fence.clone(), swapchain: poll_swapchain }
    }

    pub fn image_finished(&mut self, index: u32) -> DelegateRendererPollInfo {
        // Add the image back to the queue
        let mut poll_return = DelegateRendererPollInfo::default();

        log::trace!("Image finished: {:?}", index);
        if index != u32::MAX {
            self.vk_present_queue_count -= 1;

            // Check if we have a pending release here, if we do
            // issue a frame callback
            poll_return.issue_frame_cb = self.vk_pending_frame_cb;
            self.vk_pending_frame_cb = false;

            self.vk_images_queue.push_back(index);

            // Try to find the index within the pending image queue
            let pending_find = self.vk_pending_images_queue.iter().position(|item| *item == index);

            match pending_find {
                Some(array_index) => {
                    // Remove the item at this index from the array
                    self.vk_pending_images_queue.remove(array_index);
                }
                None => {
                    log::error!("Invalid swapchain index was returned! {}", index)
                }
            }

            if let Some(resize) = self.pending_resize {
                // Note that there is a small chance that the capabilities returned
                // by the swapchain may have changed since we set this value
                //
                // This should be fixable by probing the swapchain once again
                // before issuing the swapchain resize.
                if let Err(error) = self.internal_resize(resize[0], resize[1]) {
                    log::error!("Deferred resize error: {}", error);
                }

                self.pending_resize = None;
            }
        } else {
            log::trace!("Image finished error: pending_frame_cb {}", self.vk_pending_frame_cb);
            // Issue the pending frame callback if it was previously requested
            poll_return.issue_frame_cb = self.vk_pending_frame_cb;
            self.vk_pending_frame_cb = false;
        }

        poll_return
    }

    // Acquires ownership of all images within the swapchain
    // as an initial start. This will allow us to implement
    // some form of frame pacing through wl_surface.frame callbacks
    fn acquire_images_after_creation(&mut self) -> Result<(), RendererError> {
        // Empty out our old references
        self.vk_images_fence.clear();
        self.vk_images_queue.clear();

        self.vk_current_fence_index = 0;
        self.vk_present_queue_count = 0;

        if !self.vk_pending_images_queue.is_empty() {
            log::warn!("Pending images are still in flight from old swapchain!");
        }
        self.vk_pending_images_queue.clear();

        let image_count = self.vk_swapchain.as_ref().unwrap().image_count();

        for _ in 0..image_count {
            let fence = Fence::from_pool(self.vk_logical_device.clone())?;
            let wrapped_fence: Arc<Fence> = fence.into();

            // SAFETY:
            // - The fence is kept alive in `wrapped_fence` and added to `vk_images_fence` vector.
            // - The swapchain is not replaced.
            let acquired = unsafe {
                vulkano::swapchain::acquire_next_image_raw(
                    self.vk_swapchain.as_ref().unwrap().as_ref(),
                    Some(Duration::from_secs(0)),
                    None,
                    Some(wrapped_fence.as_ref()),
                )
            }
            .map_err(|err| RendererError::VulkanValidationError(err.to_string()))?;

            // Wait for the fence (a small amount of time)
            wrapped_fence
                .wait(Some(Duration::from_millis(2)))
                .map_err(|err| RendererError::VulkanValidationError(err.to_string()))?;

            // Add the image index + fence pair to the vectors
            self.vk_images_queue.push_back(acquired.image_index);
            self.vk_images_fence.push(wrapped_fence.clone());
            log::trace!(
                "Acquired image index {} from swapchain {:?}",
                acquired.image_index,
                self.vk_swapchain
            );
        }

        Ok(())
    }

    fn create_image_views(&mut self) -> Result<(), RendererError> {
        // Creates the image views for the images
        let images = self.vk_swapchain_images.as_ref().unwrap();
        let mut views: Vec<Arc<ImageView<SwapchainImage>>> = vec![];

        for image in images {
            let img_view_create_info = ImageViewCreateInfo::from_image(image.as_ref());
            let view = ImageView::new(image.clone(), img_view_create_info)
                .map_err(|err| RendererError::VulkanValidationError(err.to_string()))?;

            views.push(view);
        }

        self.vk_swapchain_image_views = Some(views);
        Ok(())
    }

    pub fn create_frame_buffers_for_renderpass(
        &mut self,
        render_pass: Arc<RenderPass>,
    ) -> Result<(), RendererError> {
        let views = self.vk_swapchain_image_views.as_ref().unwrap();
        let mut framebuffers: Vec<Arc<Framebuffer>> = vec![];
        let fb_recreate = if self.vk_swapchain_framebuffers.is_some() {
            self.render_pass.as_ref().is_none_or(|rp| *rp != render_pass)
        } else {
            true
        };

        log::trace!("fb_recreate = {}", fb_recreate);

        if fb_recreate {
            for view in views {
                let fb_create_info = FramebufferCreateInfo {
                    attachments: vec![view.clone()],
                    // Grab it from the image view
                    extent: [0, 0],
                    layers: 1,
                    ..Default::default()
                };

                let framebuffer = Framebuffer::new(render_pass.clone(), fb_create_info)
                    .map_err(|err| RendererError::VulkanValidationError(err.to_string()))?;

                framebuffers.push(framebuffer);
            }

            self.vk_swapchain_framebuffers = Some(framebuffers);
            self.render_pass = Some(render_pass.clone());
        }

        Ok(())
    }

    fn choose_swapchain_format(
        physical_device: Arc<PhysicalDevice>,
        surface: Arc<Surface>,
    ) -> Result<(Format, ColorSpace), RendererError> {
        let swapchain_format_list = physical_device
            .surface_formats(&surface, SurfaceInfo::default())
            .map_err(|err| RendererError::VulkanValidationError(err.to_string()))?;

        let is_srgb = |f: Format| {
            matches!(
                f,
                Format::R8_SRGB
                    | Format::R8G8_SRGB
                    | Format::R8G8B8_SRGB
                    | Format::B8G8R8_SRGB
                    | Format::R8G8B8A8_SRGB
                    | Format::B8G8R8A8_SRGB
                    | Format::A8B8G8R8_SRGB_PACK32
            )
        };

        let position = swapchain_format_list
            .iter()
            .position(|swapchain_format| {
                (swapchain_format.1 == ColorSpace::SrgbNonLinear
                    || swapchain_format.1 == ColorSpace::ExtendedSrgbLinear)
                    && is_srgb(swapchain_format.0)
            })
            .or_else(|| {
                swapchain_format_list.iter().position(|swapchain_format| {
                    swapchain_format.1 == ColorSpace::SrgbNonLinear
                        || swapchain_format.1 == ColorSpace::ExtendedSrgbLinear
                })
            });

        let index = position.ok_or(RendererError::GenericFailure(
            "Could not find suitable swapchain format".into(),
        ))?;
        let capabilities = physical_device
            .surface_capabilities(&surface, SurfaceInfo::default())
            .map_err(|err| RendererError::VulkanValidationError(err.to_string()))?;

        log::trace!("swapchain capabilities: {:?}", capabilities);

        Ok(swapchain_format_list[index])
    }

    fn surface_for_toplevel(
        physical_device: Arc<PhysicalDevice>,
        present_queue_family: u32,
        window_data: RendererWindowSurfaceData,
    ) -> Option<Arc<Surface>> {
        match window_data {
            RendererWindowSurfaceData::Android(native_window) => {
                Self::surface_for_android(physical_device, present_queue_family, native_window)
            }
        }
    }

    fn surface_for_android(
        physical_device: Arc<PhysicalDevice>,
        _present_queue_family: u32,
        native_window: *mut ANativeWindow,
    ) -> Option<Arc<Surface>> {
        // SAFETY: Surface::from_android is safe when native_window is a valid pointer.
        let surface = unsafe {
            Surface::from_android(physical_device.instance().clone(), native_window, None)
                .unwrap_or_else(|err| {
                    panic!("Failed to create android surface: {}", err);
                })
        };

        Some(surface)
    }

    pub fn images_in_flight(&self) -> usize {
        match &self.vk_swapchain {
            Some(swapchain) => {
                let old_image_count = swapchain.image_count() as usize;
                let owned_image_count = self.vk_images_queue.len();

                if old_image_count >= owned_image_count {
                    let images_in_flight = old_image_count - owned_image_count;

                    // This means there are images that have not found their way back
                    // as of yet. We can simply issue the frame callbacks to the compositor
                    // or do something to wait
                    // TODO: Fix this
                    log::trace!(
                        "Pending frame callbacks here!! {}",
                        old_image_count - owned_image_count
                    );
                    images_in_flight
                } else {
                    0
                }
            }
            None => 0,
        }
    }

    pub fn images_available(&self) -> bool {
        log::trace!("vk_image_queue len {}", self.vk_images_queue.len());
        !self.vk_images_queue.is_empty()
    }

    fn create_info_for_swapchain(&self, width: i32, height: i32) -> SwapchainCreateInfo {
        SwapchainCreateInfo {
            min_image_count: self.vk_max_present_queue_depth,
            image_format: Some(self.swapchain_format_colorspace.0),
            image_array_layers: 1,
            image_color_space: self.swapchain_format_colorspace.1,
            image_extent: [width.try_into().unwrap(), height.try_into().unwrap()],
            // TRANSFER_DST is only used here to allow solid fills to be tested
            // it can be removed once the rendering is working
            image_usage: ImageUsage::COLOR_ATTACHMENT | ImageUsage::TRANSFER_DST,
            // Android only supports Inherit mode, fixed it for now, but
            // ultimately we should be probing the surface capabilities
            composite_alpha: vulkano::swapchain::CompositeAlpha::Inherit,
            ..Default::default()
        }
    }

    fn internal_resize(&mut self, width: i32, height: i32) -> Result<(), RendererError> {
        log::trace!("swapchain resize: {} {}", width, height);

        let create_info = self.create_info_for_swapchain(width, height);

        match &self.vk_swapchain {
            Some(swapchain) => {
                let recreate_info = swapchain
                    .recreate(create_info)
                    .map_err(|err| RendererError::VulkanValidationError(err.to_string()))?;

                self.vk_swapchain = Some(recreate_info.0);
                self.vk_swapchain_images = Some(recreate_info.1);

                // Drain all the images
                self.acquire_images_after_creation()?;
            }
            None => {
                // Create the new swapchain
                let new_swapchain = Swapchain::new(
                    self.vk_logical_device.clone(),
                    self.vk_surface.clone().unwrap(),
                    create_info,
                )
                .map_err(|err| RendererError::VulkanValidationError(err.to_string()))?;

                self.vk_swapchain = Some(new_swapchain.0);
                self.vk_swapchain_images = Some(new_swapchain.1);

                // Drain all the images
                self.acquire_images_after_creation()?;
            }
        }

        self.create_image_views()?;

        // Force recreation of framebuffers
        self.render_pass = None;
        Ok(())
    }

    pub fn resize(&mut self, width: i32, height: i32) -> Result<(), RendererError> {
        if self.images_in_flight() == 0 {
            // Resize immediately if we have no images in flight
            self.internal_resize(width, height)
        } else {
            // Set a message to do so on the image release
            self.pending_resize = Some([width, height]);
            Ok(())
        }
    }
}
