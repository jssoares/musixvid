//! The application: owns everything and runs one frame per redraw.
//!
//! Per frame: clock -> FrameContext -> scene file (SceneRuntime ->
//! SceneState) -> GPU uniforms -> particles (compute + draw into the HDR
//! scene) -> bloom -> for each output: tonemap + post (+ overlay) -> present.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use winit::application::ApplicationHandler;
use winit::event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow};
use winit::keyboard::{Key, NamedKey};
use winit::window::{Window, WindowId};

mod bench;
mod frame;
mod input;
mod scene_io;
mod setup;
mod track_io;

pub use frame::tonemap_params;
pub use setup::{contain_rect, output_aspect};
// Shared between sibling files (frame.rs, input.rs, setup.rs).
use bench::{Bench, FrameStats};
use setup::clamp_area;

use crate::analysis::Analysis;
use crate::camera::{ViewUniform, project_to_screen};
use crate::cards::{Marker, PICK_RADIUS, Thing, nearest, thing_at};
use crate::fly::Fly;
use crate::bodies::Bodies;
use crate::lattice::{self, Lattice};
use crate::frame::{FrameBuilder, FrameContext};
use crate::gpu::Gpu;
use crate::output::OutputWindow;
use crate::inspector::InspectorData;
use crate::overlay::{Overlay, OverlayData};
use crate::mass::MassReadback;
use crate::particles::Particles;
use crate::playback::Playback;
use crate::post::{Bloom, SceneTarget, TonemapParams};
use crate::quality::{PRESETS, Quality, REFERENCE_PARTICLES};
use crate::scene::{ScenePacker, camera_from_state, depth_from_state};
use crate::scene_file::{DiskChange, Names, SceneRuntime, SceneState, SceneWatcher, on_disk_change, save_scene_text, write_checked};
use crate::shaders::Shaders;
use crate::replay::{Checkpoints, CpuSim};
use crate::sim_clock::{SimClock, clamp_dt, grid_index};

pub struct Options {
    /// The analysis bundle to start with; None opens on the scene alone and
    /// waits for a track to be dropped.
    pub bundle: Option<PathBuf>,
    /// Audio (and .mid) files to open at start, as if dropped on the window.
    pub open: Vec<PathBuf>,
    pub audio: Option<PathBuf>,
    pub preset: usize,
    /// Benchmark mode: seconds to spend on each preset, uncapped.
    pub bench_secs: Option<f64>,
    pub fullscreen: bool,
    /// Start paused instead of playing straight away.
    pub paused: bool,
    /// Export/deterministic mode (`--deterministic`): ignore the sinks' mass
    /// read back from the GPU. That readback arrives 1-2 frames late
    /// depending on timing, so it is the one input that makes live playback
    /// only *close* to repeatable; without it, the same music gives exactly
    /// the same scene state at any frame rate.
    pub deterministic: bool,
    /// Output/render resolution (`--size WxH`, `--portrait`). `None`: follow
    /// the window. The window is fitted to the monitor with this aspect.
    pub output_size: Option<(u32, u32)>,
    /// Scene file or directory (`--scene`); see `default_scene_dir`.
    pub scene: PathBuf,
}

/// `scenes/default` in the repository (next to the engine crate).
pub fn default_scene_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("scenes").join("default")
}

/// How strongly the section palette grades the final image.
const PALETTE_MIX: f32 = 0.35;

/// winit drives us through this. The engine is created lazily in `resumed`,
/// because windows may only be created once the event loop is running.
pub struct App {
    options: Options,
    engine: Option<Engine>,
    pub error: Option<anyhow::Error>,
}

impl App {
    pub fn new(options: Options) -> App {
        App { options, engine: None, error: None }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.engine.is_some() {
            return;
        }
        match Engine::new(event_loop, &self.options) {
            Ok(engine) => self.engine = Some(engine),
            Err(e) => {
                self.error = Some(e);
                event_loop.exit();
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        if let Some(engine) = &mut self.engine {
            engine.window_event(event_loop, id, event);
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        if let Some(engine) = &mut self.engine {
            #[cfg(target_os = "linux")]
            engine.poll_wayland_drop();
            engine.schedule_next_frame(event_loop);
        }
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        // Our drag-and-drop queue lives on winit's Wayland connection, so
        // let it go while that connection is still open.
        #[cfg(target_os = "linux")]
        if let Some(engine) = &mut self.engine {
            engine.wayland_drop = None;
        }
    }
}

struct Engine {
    gpu: Gpu,
    shaders: Shaders,
    analysis: Analysis,
    playback: Playback,
    frame_builder: FrameBuilder,
    /// Watches the scene file and re-parses it on change.
    watcher: SceneWatcher,
    /// Evaluates the current scene each frame (rebuilt on reload).
    runtime: SceneRuntime,
    /// Error from building a runtime for a reloaded scene (old one keeps running).
    runtime_error: Option<String>,
    packer: ScenePacker,
    /// The one simulation clock: fixed steps of music time (see sim_clock.rs).
    sim: SimClock,
    /// Saved copies of the CPU simulation every 10 s, so seeking is quick
    /// (see replay.rs). Cleared on a new track, scene reload or card edit.
    checkpoints: Checkpoints,
    /// The last grid step, while the running simulation is an exact replay
    /// of the song from the start (no pause, skipped step or edit since);
    /// only then is it copied into `checkpoints`. None otherwise.
    clean_step: Option<i64>,
    /// `--deterministic`: ignore the late sink-mass readback (see `Options`).
    deterministic: bool,
    /// The newest simulated state, redrawn on frames without a new step.
    last_state: SceneState,
    last_ctx: FrameContext,

    preset: usize,
    quality: Quality,
    /// Overlay trims, multiplied onto the scene's own exposure / bloom.
    exposure: f32,
    bloom_intensity: f32,

    scene: SceneTarget,
    bloom: Bloom,
    particles: Particles,
    /// Reads back how much each sink holds (its `mass`), without stalling.
    mass: MassReadback,
    /// ...and what each sink ate since the last copy (`feed.give_back`).
    eaten: MassReadback,
    lattice: Lattice,
    /// Generic layers drawn just after the haze (see layer.rs).
    layers: crate::layer::Layers,
    bodies: Bodies,
    outputs: Vec<OutputWindow>,
    overlay: Overlay,

    last_frame: Instant,
    next_frame: Instant,
    stats: FrameStats,
    /// The user's own camera (zoom/pan/orbit with the mouse and keys).
    fly: Fly,
    /// Mouse state for flying: cursor in physical pixels, an active drag,
    /// the last left press (for double-click) and whether Shift is held.
    cursor: [f32; 2],
    drag: Option<Drag>,
    last_press: Option<(Instant, [f32; 2])>,
    shift: bool,
    /// Last frame's markers, so a double-click can tell "empty space".
    last_markers: Vec<Marker>,
    /// Last frame's inspector copy of the scene and the runtime generation
    /// it was copied at (see `inspector_data`).
    insp_cache: Option<(u64, crate::scene_file::Scene)>,
    /// When Esc (or the close button) was pressed with unsaved changes; a
    /// second press within 2 seconds quits anyway (see `try_quit`).
    quit_asked_at: Option<Instant>,
    bench: Option<Bench>,

    output_size: Option<(u32, u32)>,
    /// Open track: dropped files, the file chooser and the analysis job.
    open_track: track_io::OpenTrack,
    /// Native Wayland drag-and-drop (winit has none there); None elsewhere.
    #[cfg(target_os = "linux")]
    wayland_drop: Option<crate::wayland_drop::WaylandDrop>,
    /// When to set up `wayland_drop` (None once done). It must come after
    /// egui's clipboard: GNOME only talks to the newest one.
    #[cfg(target_os = "linux")]
    wayland_drop_at: Option<Instant>,
}

/// What a held mouse button is doing to the camera.
#[derive(Clone, Copy)]
enum Drag {
    Pan,
    Orbit,
}
