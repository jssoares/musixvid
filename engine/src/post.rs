//! Post-processing: the HDR scene texture, bloom, and the tonemap pass that
//! writes into each output window.

use bytemuck::{Pod, Zeroable};
use wgpu::util::DeviceExt;

use crate::gpu::HDR_FORMAT;
use crate::shaders::{self, Shaders};

/// The off-screen texture the scene renders into. Its size comes from the
/// quality settings, not from any window, so outputs just sample it.
pub struct SceneTarget {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
    pub width: u32,
    pub height: u32,
}

impl SceneTarget {
    pub fn new(device: &wgpu::Device, width: u32, height: u32) -> SceneTarget {
        let (texture, view) = hdr_texture(device, "scene", width, height);
        SceneTarget { texture, view, width, height }
    }
}

fn hdr_texture(device: &wgpu::Device, label: &str, width: u32, height: u32) -> (wgpu::Texture, wgpu::TextureView) {
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size: wgpu::Extent3d { width: width.max(1), height: height.max(1), depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: HDR_FORMAT,
        // We render into it (RENDER_ATTACHMENT) and later read it in another
        // pass (TEXTURE_BINDING).
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        view_formats: &[],
    });
    let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
    (texture, view)
}

fn linear_sampler(device: &wgpu::Device) -> wgpu::Sampler {
    device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("linear clamp"),
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default() // clamp-to-edge addressing
    })
}

fn texture_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Texture {
            sample_type: wgpu::TextureSampleType::Float { filterable: true },
            view_dimension: wgpu::TextureViewDimension::D2,
            multisampled: false,
        },
        count: None,
    }
}

fn sampler_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
        count: None,
    }
}

/// `size`: bytes of the Rust struct. Declaring it makes wgpu compare it with
/// the shader when the pipeline is built (inside our error scope).
fn uniform_entry(binding: u32, size: u64) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::FRAGMENT,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: wgpu::BufferSize::new(size),
        },
        count: None,
    }
}

/// A render pipeline that draws one fullscreen triangle.
fn fullscreen_pipeline(
    device: &wgpu::Device,
    module: &wgpu::ShaderModule,
    layout: &wgpu::BindGroupLayout,
    fragment_entry: &str,
    format: wgpu::TextureFormat,
    blend: Option<wgpu::BlendState>,
) -> wgpu::RenderPipeline {
    let pl = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some(fragment_entry),
        bind_group_layouts: &[Some(layout)],
        immediate_size: 0,
    });
    device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some(fragment_entry),
        layout: Some(&pl),
        vertex: wgpu::VertexState {
            module,
            entry_point: Some("vs_fullscreen"),
            buffers: &[],
            compilation_options: Default::default(),
        },
        fragment: Some(wgpu::FragmentState {
            module,
            entry_point: Some(fragment_entry),
            targets: &[Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })],
            compilation_options: Default::default(),
        }),
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

fn fullscreen_pass(
    encoder: &mut wgpu::CommandEncoder,
    label: &str,
    target: &wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
    pipeline: &wgpu::RenderPipeline,
    group: &wgpu::BindGroup,
) {
    fullscreen_pass_in(encoder, label, target, load, pipeline, group, None);
}

/// Like `fullscreen_pass`, but drawing only into `viewport`
/// (`[x, y, width, height]` in target pixels) when given. The clear still
/// covers the whole target, so the rest stays black.
fn fullscreen_pass_in(
    encoder: &mut wgpu::CommandEncoder,
    label: &str,
    target: &wgpu::TextureView,
    load: wgpu::LoadOp<wgpu::Color>,
    pipeline: &wgpu::RenderPipeline,
    group: &wgpu::BindGroup,
    viewport: Option<[f32; 4]>,
) {
    let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
        label: Some(label),
        color_attachments: &[Some(wgpu::RenderPassColorAttachment {
            view: target,
            resolve_target: None,
            ops: wgpu::Operations { load, store: wgpu::StoreOp::Store },
            depth_slice: None,
        })],
        depth_stencil_attachment: None,
        timestamp_writes: None,
        occlusion_query_set: None,
        multiview_mask: None,
    });
    pass.set_pipeline(pipeline);
    pass.set_bind_group(0, group, &[]);
    if let Some([x, y, w, h]) = viewport {
        pass.set_viewport(x, y, w, h, 0.0, 1.0);
    }
    pass.draw(0..3, 0..1);
}

// ------------------------------------------------------------------ bloom ---

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
struct BloomParams {
    threshold: f32,
    knee: f32,
    _pad: [f32; 2],
}

struct BloomPipelines {
    down_first: wgpu::RenderPipeline,
    down: wgpu::RenderPipeline,
    up: wgpu::RenderPipeline,
}

pub struct Bloom {
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    params: wgpu::Buffer,
    pipelines: BloomPipelines,
    /// mips[0] is half the scene size, each next one half again.
    mips: Vec<wgpu::TextureView>,
    mip_textures: Vec<wgpu::Texture>,
    down_groups: Vec<wgpu::BindGroup>,
    up_groups: Vec<wgpu::BindGroup>,
}

impl Bloom {
    pub fn new(device: &wgpu::Device, shaders: &Shaders, scene: &SceneTarget, levels: u32) -> Bloom {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("bloom layout"),
            entries: &[texture_entry(0), sampler_entry(1), uniform_entry(2, BLOOM_PARAMS_SIZE)],
        });
        let params = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("bloom params"),
            contents: bytemuck::bytes_of(&BloomParams { threshold: 0.8, knee: 0.5, _pad: [0.0; 2] }),
            // COPY_DST: the scene sets the threshold every frame.
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
        });
        let pipelines = shaders::build_at_startup("bloom.wgsl", shaders, |s| build_bloom(device, s, &layout));
        let mut bloom = Bloom {
            layout,
            sampler: linear_sampler(device),
            params,
            pipelines,
            mips: Vec::new(),
            mip_textures: Vec::new(),
            down_groups: Vec::new(),
            up_groups: Vec::new(),
        };
        bloom.resize(device, scene, levels);
        bloom
    }

    /// Rebuild the mip chain for a new scene size or level count.
    pub fn resize(&mut self, device: &wgpu::Device, scene: &SceneTarget, levels: u32) {
        self.mips.clear();
        self.mip_textures.clear();
        let (mut w, mut h) = (scene.width, scene.height);
        for i in 0..levels.max(1) {
            w = (w / 2).max(1);
            h = (h / 2).max(1);
            let (texture, view) = hdr_texture(device, &format!("bloom mip {i}"), w, h);
            self.mip_textures.push(texture);
            self.mips.push(view);
        }
        let group = |src: &wgpu::TextureView| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("bloom group"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(src) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                    wgpu::BindGroupEntry { binding: 2, resource: self.params.as_entire_binding() },
                ],
            })
        };
        // down_groups[i] reads the level above mip i (the scene for i = 0).
        let mut down = vec![group(&scene.view)];
        for i in 1..self.mips.len() {
            down.push(group(&self.mips[i - 1]));
        }
        // up_groups[i] reads mip i (used to add it onto mip i-1).
        let up = self.mips.iter().map(group).collect();
        self.down_groups = down;
        self.up_groups = up;
    }

    /// Light above this (HDR) level blooms.
    pub fn set_threshold(&self, queue: &wgpu::Queue, threshold: f32) {
        let params = BloomParams { threshold: threshold.max(0.0), knee: 0.5, _pad: [0.0; 2] };
        queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&params));
    }

    pub fn reload(&mut self, device: &wgpu::Device, shaders: &Shaders) -> Result<(), String> {
        self.pipelines = build_bloom(device, shaders, &self.layout)?;
        Ok(())
    }

    /// The final blurred light, to be added onto the scene by the tonemapper.
    pub fn output(&self) -> &wgpu::TextureView {
        &self.mips[0]
    }

    pub fn encode(&self, encoder: &mut wgpu::CommandEncoder) {
        let clear = wgpu::LoadOp::Clear(wgpu::Color::BLACK);
        for (i, mip) in self.mips.iter().enumerate() {
            let pipeline = if i == 0 { &self.pipelines.down_first } else { &self.pipelines.down };
            fullscreen_pass(encoder, "bloom down", mip, clear, pipeline, &self.down_groups[i]);
        }
        // Walk back up, adding each smaller level onto the next bigger one
        // (LoadOp::Load keeps what the downsample wrote there).
        for i in (1..self.mips.len()).rev() {
            fullscreen_pass(encoder, "bloom up", &self.mips[i - 1], wgpu::LoadOp::Load, &self.pipelines.up, &self.up_groups[i]);
        }
    }
}

fn build_bloom(device: &wgpu::Device, shaders: &Shaders, layout: &wgpu::BindGroupLayout) -> Result<BloomPipelines, String> {
    let source = shaders.load("bloom.wgsl");
    shaders::check_bindings("bloom.wgsl", &source, &bloom_bindings())?;
    shaders::checked(device, || {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("bloom.wgsl"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        let add = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Add,
        };
        BloomPipelines {
            down_first: fullscreen_pipeline(device, &module, layout, "fs_downsample_first", HDR_FORMAT, None),
            down: fullscreen_pipeline(device, &module, layout, "fs_downsample", HDR_FORMAT, None),
            up: fullscreen_pipeline(
                device,
                &module,
                layout,
                "fs_upsample",
                HDR_FORMAT,
                Some(wgpu::BlendState { color: add, alpha: add }),
            ),
        }
    })
}

// ---------------------------------------------------------------- tonemap ---

#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct TonemapParams {
    pub exposure: f32,
    pub bloom_intensity: f32,
    pub encode_srgb: f32,
    pub time: f32,
    /// Post effects, 0 = off.
    pub vignette: f32,
    pub chromatic: f32,
    pub grain: f32,
    /// How strongly the section palette grades the image (0..1).
    pub palette_mix: f32,
    /// Camera shake as a screen offset in UV units.
    pub shake: [f32; 2],
    pub aspect: f32,
    pub _pad: f32,
    /// Section palette, linear RGB: dark, mid, highlight (w unused).
    pub palette: [[f32; 4]; 3],
}

impl Default for TonemapParams {
    fn default() -> Self {
        TonemapParams {
            exposure: 1.0,
            bloom_intensity: 0.8,
            aspect: 16.0 / 9.0,
            palette: [[0.0, 0.0, 0.0, 0.0], [0.5, 0.5, 0.5, 0.0], [1.0, 1.0, 1.0, 0.0]],
            ..Zeroable::zeroed()
        }
    }
}

const BLOOM_PARAMS_SIZE: u64 = std::mem::size_of::<BloomParams>() as u64;
const TONEMAP_PARAMS_SIZE: u64 = std::mem::size_of::<TonemapParams>() as u64;

/// What bloom.wgsl must declare (textures/samplers have no size to check).
pub(crate) fn bloom_bindings() -> [shaders::ExpectedBinding; 3] {
    use shaders::ExpectedBinding as B;
    [
        B { group: 0, binding: 0, size: 0, name: "texture", fields: vec![] },
        B { group: 0, binding: 1, size: 0, name: "sampler", fields: vec![] },
        B { group: 0, binding: 2, size: BLOOM_PARAMS_SIZE, name: "BloomParams", fields: vec![] },
    ]
}

/// What tonemap.wgsl must declare.
pub(crate) fn tonemap_bindings() -> [shaders::ExpectedBinding; 4] {
    use shaders::ExpectedBinding as B;
    [
        B { group: 0, binding: 0, size: 0, name: "texture", fields: vec![] },
        B { group: 0, binding: 1, size: 0, name: "texture", fields: vec![] },
        B { group: 0, binding: 2, size: 0, name: "sampler", fields: vec![] },
        B { group: 0, binding: 3, size: TONEMAP_PARAMS_SIZE, name: "TonemapParams", fields: tonemap_fields() },
    ]
}

/// Tonemap pass for one output (one swapchain format).
pub struct Tonemap {
    format: wgpu::TextureFormat,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    params: wgpu::Buffer,
    pipeline: wgpu::RenderPipeline,
    group: wgpu::BindGroup,
}

impl Tonemap {
    pub fn new(
        device: &wgpu::Device,
        shaders: &Shaders,
        format: wgpu::TextureFormat,
        scene: &wgpu::TextureView,
        bloom: &wgpu::TextureView,
    ) -> Tonemap {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("tonemap layout"),
            entries: &[texture_entry(0), texture_entry(1), sampler_entry(2), uniform_entry(3, TONEMAP_PARAMS_SIZE)],
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("tonemap params"),
            size: std::mem::size_of::<TonemapParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let sampler = linear_sampler(device);
        let pipeline = shaders::build_at_startup("tonemap.wgsl", shaders, |s| build_tonemap(device, s, &layout, format));
        let group = tonemap_group(device, &layout, scene, bloom, &sampler, &params);
        Tonemap { format, layout, sampler, params, pipeline, group }
    }

    /// Point at new scene/bloom textures after they were recreated.
    pub fn rebind(&mut self, device: &wgpu::Device, scene: &wgpu::TextureView, bloom: &wgpu::TextureView) {
        self.group = tonemap_group(device, &self.layout, scene, bloom, &self.sampler, &self.params);
    }

    pub fn reload(&mut self, device: &wgpu::Device, shaders: &Shaders) -> Result<(), String> {
        self.pipeline = build_tonemap(device, shaders, &self.layout, self.format)?;
        Ok(())
    }

    pub fn encode(
        &self,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        target: &wgpu::TextureView,
        params: TonemapParams,
        viewport: Option<[f32; 4]>,
    ) {
        let encode_srgb = if self.format.is_srgb() { 0.0 } else { 1.0 };
        let params = TonemapParams { encode_srgb, ..params };
        queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&params));
        let clear = wgpu::LoadOp::Clear(wgpu::Color::BLACK);
        fullscreen_pass_in(encoder, "tonemap", target, clear, &self.pipeline, &self.group, viewport);
    }
}

fn tonemap_group(
    device: &wgpu::Device,
    layout: &wgpu::BindGroupLayout,
    scene: &wgpu::TextureView,
    bloom: &wgpu::TextureView,
    sampler: &wgpu::Sampler,
    params: &wgpu::Buffer,
) -> wgpu::BindGroup {
    device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("tonemap group"),
        layout,
        entries: &[
            wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(scene) },
            wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(bloom) },
            wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(sampler) },
            wgpu::BindGroupEntry { binding: 3, resource: params.as_entire_binding() },
        ],
    })
}

fn build_tonemap(
    device: &wgpu::Device,
    shaders: &Shaders,
    layout: &wgpu::BindGroupLayout,
    format: wgpu::TextureFormat,
) -> Result<wgpu::RenderPipeline, String> {
    let source = shaders.load("tonemap.wgsl");
    shaders::check_bindings("tonemap.wgsl", &source, &tonemap_bindings())?;
    shaders::checked(device, || {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("tonemap.wgsl"),
            source: wgpu::ShaderSource::Wgsl(source.into()),
        });
        fullscreen_pipeline(device, &module, layout, "fs_tonemap", format, None)
    })
}

/// Byte offset of each `TonemapParams` field, by its WGSL name.
/// Checked against the shader at load time (see `shaders::check_bindings`).
pub(crate) fn tonemap_fields() -> Vec<(&'static str, usize)> {
    use std::mem::offset_of;
    vec![
        ("exposure", offset_of!(TonemapParams, exposure)),
        ("vignette", offset_of!(TonemapParams, vignette)),
        ("palette_mix", offset_of!(TonemapParams, palette_mix)),
        ("shake", offset_of!(TonemapParams, shake)),
        ("aspect", offset_of!(TonemapParams, aspect)),
        ("palette", offset_of!(TonemapParams, palette)),
    ]
}
