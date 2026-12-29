//! An output = one OS window that shows the scene. The app keeps a `Vec` of
//! these so multiple screens/projectors are a later feature, not a rewrite.

use std::sync::Arc;

use winit::window::Window;

use crate::gpu::Gpu;
use crate::post::Tonemap;
use crate::shaders::Shaders;

pub struct OutputWindow {
    pub window: Arc<Window>,
    /// The swapchain: a small set of images the OS compositor shows in turn.
    surface: wgpu::Surface<'static>,
    config: wgpu::SurfaceConfiguration,
    pub tonemap: Tonemap,
    /// The last image was "suboptimal": set the swapchain up again before
    /// taking the next one. (Doing it while still holding that image is an
    /// error in wgpu.)
    needs_reconfigure: bool,
}

impl OutputWindow {
    pub fn new(
        gpu: &Gpu,
        shaders: &Shaders,
        window: Arc<Window>,
        surface: wgpu::Surface<'static>,
        scene: &wgpu::TextureView,
        bloom: &wgpu::TextureView,
    ) -> OutputWindow {
        let caps = surface.get_capabilities(&gpu.adapter);
        // egui prefers a non-sRGB swapchain; our tonemap shader then applies
        // the sRGB curve itself.
        // Plain 8-bit formats first: some drivers also offer a float (HDR)
        // swapchain, which we don't want for an SDR output.
        let preferred = [wgpu::TextureFormat::Bgra8Unorm, wgpu::TextureFormat::Rgba8Unorm];
        let format = preferred
            .into_iter()
            .find(|f| caps.formats.contains(f))
            .unwrap_or(caps.formats[0]);
        // Mailbox: never blocks and never tears, shows the newest frame at
        // the next vblank. Lets us render above the refresh rate when
        // uncapped (useful to measure headroom). Fifo is the guaranteed
        // fallback (classic vsync).
        let present_mode = if caps.present_modes.contains(&wgpu::PresentMode::Mailbox) {
            wgpu::PresentMode::Mailbox
        } else {
            wgpu::PresentMode::Fifo
        };
        let size = window.inner_size();
        let config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format,
            width: size.width.max(1),
            height: size.height.max(1),
            present_mode,
            desired_maximum_frame_latency: 2,
            alpha_mode: caps.alpha_modes[0],
            view_formats: vec![],
            // Auto = standard sRGB (SDR). HDR displays are a later feature.
            color_space: wgpu::SurfaceColorSpace::Auto,
        };
        surface.configure(&gpu.device, &config);
        println!(
            "output: {}x{} {:?} {:?} (available: {:?})",
            config.width, config.height, format, present_mode, caps.present_modes
        );
        let tonemap = Tonemap::new(&gpu.device, shaders, format, scene, bloom);
        OutputWindow { window, surface, config, tonemap, needs_reconfigure: false }
    }

    pub fn format(&self) -> wgpu::TextureFormat {
        self.config.format
    }

    pub fn size(&self) -> (u32, u32) {
        (self.config.width, self.config.height)
    }

    pub fn resize(&mut self, device: &wgpu::Device, width: u32, height: u32) {
        if width == 0 || height == 0 {
            return; // minimised
        }
        self.config.width = width;
        self.config.height = height;
        self.surface.configure(device, &self.config);
    }

    /// Get the next swapchain image to draw into, or `None` to skip this frame.
    pub fn acquire(&mut self, device: &wgpu::Device) -> Option<wgpu::SurfaceTexture> {
        // The previous image has been shown by now, so it is safe to redo
        // the swapchain if the last frame asked for it.
        if self.needs_reconfigure {
            self.needs_reconfigure = false;
            self.surface.configure(device, &self.config);
        }
        match self.surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame) => Some(frame),
            wgpu::CurrentSurfaceTexture::Suboptimal(frame) => {
                // Still usable; reconfigure before the next frame.
                self.needs_reconfigure = true;
                Some(frame)
            }
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                self.surface.configure(device, &self.config);
                None
            }
            _ => None, // timeout / occluded / validation: just skip
        }
    }
}
