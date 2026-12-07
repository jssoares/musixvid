//! `SceneState`: the plain-data result of evaluating a scene for one frame.
//! The GPU side reads this; it holds no bindings and no references.

use glam::Vec3;

pub use super::model::Projection;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Hsvi {
    pub hue: f32,
    pub sat: f32,
    pub value: f32,
    pub intensity: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EmitterState {
    pub id: String,
    pub pos: Vec3,
    /// Continuous particles per second.
    pub rate: f32,
    /// Unit vector; zero means "all directions".
    pub direction: Vec3,
    /// Cone spread in degrees.
    pub spread: f32,
    pub speed: [f32; 2],
    pub life: [f32; 2],
    pub size: f32,
    /// Mass each particle adds to a sink that holds it.
    pub weight: f32,
    /// Pulls like a well of this strength (0 = no pull); see `add_pull_sinks`.
    pub pull: f32,
    pub pull_radius: f32,
    pub color: Hsvi,
    /// What each particle looks like (copied into particles at spawn).
    pub shape: super::model::ParticleShape,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SinkState {
    pub id: String,
    /// Who owns the mass: the id for fixed sinks, `spawner#trigger` for a
    /// spawned one (stable while the instance lives, whatever its GPU slot).
    pub key: String,
    pub pos: Vec3,
    /// Negative repels.
    pub strength: f32,
    pub radius: f32,
    pub absorb: bool,
    /// Longest a particle stays held (seconds).
    pub hold: f32,
}

impl SinkState {
    /// Key prefix of the implicit sink an emitter's `pull` makes.
    pub const PULL_KEY: &'static str = "pull:";

    /// Is this the implicit sink of a pulling emitter (not a real well)?
    pub fn is_pull(&self) -> bool {
        self.key.starts_with(Self::PULL_KEY)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct VortexState {
    pub id: String,
    pub pos: Vec3,
    pub strength: f32,
    pub radius: f32,
    /// Unit spin axis.
    pub axis: Vec3,
}

/// Particles to spawn this frame: one per fired event of the emitter's voice.
#[derive(Debug, Clone, PartialEq)]
pub struct Burst {
    /// Index into `SceneState::emitters`.
    pub emitter: usize,
    pub count: u32,
    /// The event's strength.
    pub velocity: f32,
    /// The event's pitch class 0..1 (C = 0), if it has a pitch.
    pub pitch: Option<f32>,
}

/// A sink letting go of what it holds (rising edge of `release.when`).
#[derive(Debug, Clone, PartialEq)]
pub struct ReleaseTrigger {
    /// Index into `SceneState::sinks`.
    pub sink: usize,
    pub force: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct CameraState {
    pub projection: Projection,
    pub pos: Vec3,
    pub target: Vec3,
    /// Vertical field of view, degrees (perspective only).
    pub fov: f32,
    /// Degrees.
    pub roll: f32,
    /// Orthographic view size multiplier from `camera.follow` (1 = authored).
    pub view_scale: f32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DepthState {
    pub fog_density: f32,
    pub fog_color: [f32; 3],
    pub size_attenuation: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct FieldsState {
    pub flow_scale: f32,
    pub flow_speed: f32,
    pub flow_strength: f32,
    pub drag: f32,
    pub gravity: Vec3,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct RenderState {
    pub particle: String,
    pub exposure: f32,
    pub bloom_intensity: f32,
    pub bloom_threshold: f32,
    pub background: [f32; 3],
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct PostState {
    pub vignette: f32,
    pub chromatic: f32,
    pub grain: f32,
    pub shake: f32,
}

/// The background grid for this frame (see `model::Lattice`).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LatticeState {
    pub spacing: f32,
    /// Linear RGB already multiplied by the intensity.
    pub color: [f32; 3],
    pub pos: Vec3,
    /// Full width and height; 0 = fill the frame.
    pub size: [f32; 2],
    pub wave_amplitude: f32,
    pub wave_speed: f32,
    pub wavelength: f32,
    pub wells: f32,
    /// How far the lines have scrolled, in lines (0..1, x and y): the
    /// shader shifts every line by this much of a spacing.
    pub scroll: [f32; 2],
}

/// One visible body for this frame (see `model::Body`).
#[derive(Debug, Clone, PartialEq)]
pub struct BodyState {
    pub shape: super::model::Shape,
    /// The owning entity's position.
    pub pos: Vec3,
    pub sides: f32,
    pub size: f32,
    /// Degrees.
    pub rotation: f32,
    /// Linear RGB rim colour, already multiplied by the intensity.
    pub color: [f32; 3],
    pub fill: f32,
    pub shade: f32,
    pub line_width: f32,
    pub wobble: f32,
    pub wobble_speed: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SceneState {
    pub emitters: Vec<EmitterState>,
    pub sinks: Vec<SinkState>,
    pub vortices: Vec<VortexState>,
    pub bursts: Vec<Burst>,
    pub releases: Vec<ReleaseTrigger>,
    pub camera: CameraState,
    pub depth: DepthState,
    pub fields: FieldsState,
    /// Linear RGB [dark, mid, highlight] for the current section.
    pub palette: [[f32; 3]; 3],
    pub render: RenderState,
    pub post: PostState,
    pub lattice: Option<LatticeState>,
    /// Visible bodies: emitters' first, then sinks', then vortices'.
    pub bodies: Vec<BodyState>,
    /// Scene signal values (name, value), handy for the overlay.
    pub signals: Vec<(String, f32)>,
    /// Spawned things dropped this frame because a GPU list was full.
    pub dropped: usize,
}
