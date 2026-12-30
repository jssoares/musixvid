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
    /// Particles ignore wells, swirls and the wind (see `Emitter::grounded`).
    pub grounded: bool,
    /// The matter state id its particles start in ("" = none).
    pub matter: String,
    /// Height of the hill it raises in the grid (0 = none).
    pub bump: f32,
    /// Height of the spike it raises in the grid (0 = none).
    pub spike: f32,
    /// How hard it pushes the grid lines outward (0..1).
    pub push: f32,
    /// How strongly it steers passing matter round itself (0 = none).
    pub deflect: f32,
    /// How far that reaches.
    pub deflect_radius: f32,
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
    /// Drift speed towards the other wells (0 = none), see `wells.rs`.
    pub attract: f32,
    /// Merge with a well whose rim touches this one's.
    pub merge: bool,
    /// The event horizon: the body's size (radius), 0 without a body.
    pub rim: f32,
    /// Radius of the solid ball that hides particles behind it: the body's
    /// size when the body is a `sphere`, else 0.
    pub ball: f32,
    /// Normalised mass it holds (as last read back from the GPU).
    pub mass: f32,
    pub disc: Option<super::model::Disc>,
    /// `fade_out`: how much of a dying black hole is left (1 = whole, ->0
    /// as it dies away); the grid squeeze and radiation follow it down.
    pub fade: f32,
}

impl SinkState {
    /// A plain well at `pos` with no extras (handy for tests and pulls).
    pub fn plain(id: &str, key: &str, pos: Vec3, strength: f32, radius: f32) -> SinkState {
        SinkState {
            id: id.into(),
            key: key.into(),
            pos,
            strength,
            radius,
            absorb: false,
            hold: 8.0,
            attract: 0.0,
            merge: false,
            rim: 0.0,
            ball: 0.0,
            mass: 0.0,
            disc: None,
            fade: 1.0,
        }
    }

    /// The accretion disc as (radius in scene units, angular speed in
    /// radians per second), or None without a disc. Both grow with mass
    /// (like a real orbit: a heavier centre spins its matter faster).
    pub fn disc_orbit(&self) -> Option<(f32, f32)> {
        let d = self.disc?;
        // No body: measure from the capture zone instead of the rim.
        let base = if self.rim > 0.0 { self.rim } else { 0.15 * self.radius };
        let m = self.mass.clamp(0.0, 2.0);
        let radius = base * d.radius * (1.0 + 0.25 * m);
        let spin = std::f32::consts::TAU * d.spin * (1.0 + m);
        (radius > 0.0).then_some((radius, spin))
    }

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
    /// Which world direction is up on screen (`camera.up`).
    pub up: Vec3,
    /// Orthographic view size multiplier from `camera.follow` (1 = authored).
    pub view_scale: f32,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct DepthState {
    pub fog_density: f32,
    pub fog_color: [f32; 3],
    pub size_attenuation: bool,
    /// `world.bend`, `world.bend_radius`, `world.bend_angle` (degrees).
    pub bend: f32,
    pub bend_radius: f32,
    pub bend_angle: f32,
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
    /// `container.grid_fade`: how much the far grid fades into the haze (0 = off).
    pub haze_fade: f32,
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
    /// Mountains and valley, if `lattice.terrain` is set.
    pub terrain: Option<TerrainState>,
    /// Patches of finer grid around fed wells (`lattice.feed`); empty = none.
    pub feed: Vec<FeedSpot>,
    /// `lattice.feed.wide`: Some(level the whole grid is fed to, 0..2) =
    /// the finer grid spreads over the whole plane from the spots' fronts;
    /// None = finer grid only in patches round the spots.
    pub feed_plane: Option<f32>,
    /// `lattice.feed.inflow`: per sink (same order as the sinks), how hard
    /// it squeezes the grid (halvings at its core); empty = off.
    pub inflow: Vec<f32>,
    /// `lattice.thin`: dim lines closer than this on screen (fraction of
    /// the screen height); 0 = off.
    pub thin: f32,
    /// `lattice.thin_even`: fade by the cell's smaller side, both directions.
    pub thin_even: bool,
    /// `lattice.core`: black-hole core radius as a share of the funnel depth
    /// (0 = off) and its photon ring's brightness.
    pub core_size: f32,
    pub core_ring: f32,
    /// `lattice.core.glow` / `lopsided` / `width` / `fade_grid` (see the
    /// model), the glow's colour (`well_color`, unscaled), the swirl sense
    /// round +z (+1 = counter-clockwise seen from above, as `fluid.spin`
    /// turns the flow) and per sink (by key) how fed it is now, 0..1.
    pub core_glow: f32,
    pub core_lopsided: f32,
    pub core_width: f32,
    pub core_fade_grid: f32,
    pub core_glow_color: [f32; 3],
    pub core_spin: f32,
    pub core_fed: Vec<(String, f32)>,
    /// Hills in the grid under emitters with `bump` (white holes):
    /// [x, y, height, unused]; empty = none.
    pub bumps: Vec<[f32; 4]>,
    /// Spikes under emitters with `spike` / `push` (white holes):
    /// [x, y, height, push]; empty = none.
    pub spikes: Vec<[f32; 4]>,
    /// `lattice.hole_tint` (0 = off) and the well / spike end colours
    /// (linear RGB already multiplied by the intensity).
    pub hole_tint: f32,
    pub well_color: [f32; 3],
    pub spike_color: [f32; 3],
}

/// One patch of finer grid around a well that swallowed matter.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FeedSpot {
    /// Centre (the well, or where it was), world units.
    pub pos: Vec3,
    /// 0 = normal grid, 1 = cells split in two, 2 = split in four.
    pub fed: f32,
    /// How far the finer mesh reaches right now, scene units.
    pub radius: f32,
    /// Extra brightness of the new lines (fresh growth glows).
    pub glow: f32,
}

/// The land for this frame (see `model::Terrain`).
#[derive(Debug, Clone, PartialEq)]
pub struct TerrainState {
    /// Shape and where it has scrolled to.
    pub land: crate::terrain::Land,
    pub snow_line: f32,
    /// Linear RGB, already multiplied by the grid's intensity.
    pub low: [f32; 3],
    pub high: [f32; 3],
    pub snow: [f32; 3],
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
    /// Plants: tree trunk colour, like `color` (equal to it if unset).
    pub trunk_color: [f32; 3],
    /// Plants and clouds: outline within the family (tree 0..5, cactus 0..3, cloud 0..3).
    pub variant: u32,
    /// Plants: 0 = this plant .. 1 = the other plant (tree <-> cactus).
    pub morph: f32,
    /// Plants: the other family's variant that `morph` blends towards.
    pub morph_variant: u32,
    pub fill: f32,
    pub shade: f32,
    pub line_width: f32,
    pub wobble: f32,
    pub wobble_speed: f32,
    /// Solid dark ball inside the rim (see `Body::sphere`).
    pub sphere: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SceneState {
    /// `container:` this frame; None = off (nothing drawn).
    pub container: Option<ContainerState>,
    /// `fractal:` this frame, in drawing order; only the ones that show.
    pub fractals: Vec<FractalState>,
    pub emitters: Vec<EmitterState>,
    pub sinks: Vec<SinkState>,
    pub vortices: Vec<VortexState>,
    pub bursts: Vec<Burst>,
    pub releases: Vec<ReleaseTrigger>,
    /// Wells merged away this frame as (gone key, key of the well that
    /// took them in), so the GPU hands their particles over.
    pub merges: Vec<(String, String)>,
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
    /// `lattice.feed.give_back`: radius of each pulling sink's eating core,
    /// as a share of its radius (0 = sinks swallow nothing).
    pub eat_core: f32,
    /// `fluid:` this frame (None = the scene has no fluid).
    pub fluid: Option<super::matter::FluidFrame>,
    /// `matter:` states and changes this frame.
    pub matter: super::matter::MatterFrame,
    /// `formation:` figures thrown out this frame (written straight into
    /// the particle buffer, see src/formation.rs).
    pub formations: Vec<crate::formation::FormationBurst>,
}

/// `container:` evaluated for one frame (see the model).
#[derive(Debug, Clone, PartialEq)]
pub struct ContainerState {
    /// strength x presence: the haze's brightness now.
    pub strength: f32,
    /// Up to `MAX_TONES` linear RGB tones.
    pub tones: Vec<[f32; 3]>,
    pub rainbow: bool,
    /// 0 horizon, 1 above_below, 2 sphere.
    pub wrap: u32,
    pub scale: f32,
    /// The drift so far, in turns.
    pub phase: f32,
    pub softness: f32,
}

/// One `fractal:` evaluated for one frame (see the model).
#[derive(Debug, Clone, PartialEq)]
pub struct FractalState {
    /// 0 julia, 1 mandelbrot, 2 burning_ship.
    pub kind: u32,
    pub center: [f32; 2],
    pub zoom: f32,
    /// Radians.
    pub rotation: f32,
    pub iterations: f32,
    pub c: [f32; 2],
    pub power: f32,
    /// Up to `MAX_TONES` linear RGB colours, outside first.
    pub colors: Vec<[f32; 3]>,
    pub color_cycle: f32,
    pub color_density: f32,
    pub smooth: bool,
    pub strength: f32,
    /// True for `blend: over`.
    pub over: bool,
    pub edge_glow: f32,
    pub interior: f32,
}

/// The haze shader has room for this many tones.
pub const MAX_TONES: usize = 8;
