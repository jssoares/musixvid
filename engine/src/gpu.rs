//! The wgpu basics shared by everything that draws.
//!
//! - `Instance`: entry point to the graphics API (Vulkan here).
//! - `Adapter`: one physical GPU.
//! - `Device`: our logical connection to it; creates buffers, textures, pipelines.
//! - `Queue`: where recorded command buffers are submitted for execution.

use anyhow::{Context, Result};

/// The format of the off-screen scene: 16-bit float per channel, so colours
/// can go far above 1.0 (HDR) before bloom and tonemapping squash them.
pub const HDR_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;

pub struct Gpu {
    pub instance: wgpu::Instance,
    pub adapter: wgpu::Adapter,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
}

impl Gpu {
    /// `compatible` is any surface we want to present to, so wgpu picks a GPU
    /// that can actually drive our window.
    pub fn new(instance: wgpu::Instance, compatible: &wgpu::Surface<'_>) -> Result<Gpu> {
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            // Prefer a discrete GPU once one is installed.
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: Some(compatible),
            ..Default::default()
        }))
        .context("no suitable GPU adapter found")?;

        let info = adapter.get_info();
        println!("GPU: {} ({:?}, driver {} {})", info.name, info.backend, info.driver, info.driver_info);

        // Ask for the adapter's real limits (e.g. bigger storage buffers on a
        // dGPU) rather than the conservative WebGPU defaults.
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("musixvid device"),
            required_limits: adapter.limits(),
            ..Default::default()
        }))
        .context("creating GPU device")?;

        Ok(Gpu { instance, adapter, device, queue })
    }
}
