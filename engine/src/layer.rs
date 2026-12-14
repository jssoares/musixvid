//! Layers: the first seam of a generic drawing system.
//!
//! A layer is one thing drawn into the HDR scene each frame (a fractal,
//! later maybe the haze, the grid, ...). The frame code keeps a list of
//! them and walks it at ONE fixed slot: just after the haze, before the
//! black-hole cores (see `Particles::encode_draw`). For now only the
//! fractal uses it; the older passes keep their own fixed places.

use crate::scene_file::SceneState;
use crate::shaders::Shaders;

/// What a layer may look at while it gets ready for this frame.
pub struct LayerCtx<'a> {
    pub queue: &'a wgpu::Queue,
    /// The scene, evaluated for this frame.
    pub state: &'a SceneState,
    /// Width / height of the picture.
    pub aspect: f32,
    /// Height of the picture in pixels.
    pub height: u32,
}

/// One thing that draws into the HDR scene.
pub trait Layer {
    /// A short name for messages (e.g. "fractal").
    fn name(&self) -> &str;
    /// Upload this frame's numbers to the GPU (before the pass starts).
    fn prepare(&mut self, ctx: &LayerCtx);
    /// Draw into the already open pass on the HDR scene texture.
    fn encode(&self, pass: &mut wgpu::RenderPass);
    /// Rebuild after a shader file changed.
    fn reload(&mut self, device: &wgpu::Device, shaders: &Shaders) -> Result<(), String>;
}

/// The list of layers, drawn in order.
pub struct Layers {
    pub list: Vec<Box<dyn Layer>>,
}

impl Layers {
    /// Every layer the engine knows about (each draws nothing when its
    /// scene block is missing).
    pub fn new(device: &wgpu::Device, shaders: &Shaders) -> Layers {
        Layers { list: vec![Box::new(crate::fractal::FractalLayer::new(device, shaders))] }
    }

    pub fn prepare(&mut self, ctx: &LayerCtx) {
        for layer in &mut self.list {
            layer.prepare(ctx);
        }
    }

    pub fn encode(&self, pass: &mut wgpu::RenderPass) {
        for layer in &self.list {
            layer.encode(pass);
        }
    }

    /// Rebuild every layer; the first error (if any) names its layer.
    pub fn reload(&mut self, device: &wgpu::Device, shaders: &Shaders) -> Result<(), String> {
        let mut first_error = Ok(());
        for layer in &mut self.list {
            if let Err(e) = layer.reload(device, shaders) {
                if first_error.is_ok() {
                    first_error = Err(format!("{}: {e}", layer.name()));
                }
            }
        }
        first_error
    }
}
