//! The typed scene: what `scene.yaml` says, after parsing, before evaluation.
//!
//! Every number is a `Value` (constant or binding). Each `Value` also carries
//! the small state its operators need (smoothers, envelopes, holds), so the
//! runtime that owns the scene owns that state too.

/// A length of time: seconds, or musical (locked to the beat grid).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Period {
    Seconds(f32),
    Beats(f32),
    Bars(f32),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LfoShape {
    Sine,
    Tri,
    Saw,
    Square,
    Noise,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Combine {
    Sum,
    Mul,
    Max,
    Min,
}

/// Where a value's number comes from (before operators).
#[derive(Debug, Clone, PartialEq)]
pub enum Source {
    Const(f32),
    /// Analysis signal or scene signal, by name.
    Signal(String),
    Hits(String),
    Pitch(String),
    /// Latest event pitch of a voice as a MIDI note number (continuous).
    Note(String),
    Lfo { shape: LfoShape, period: Period, phase: f32 },
    Time,
    BeatPhase,
    BarPhase,
    SectionProgress,
    SectionIndex,
    /// 1 from the start of the last section on, else 0.
    SectionLast,
    /// 0..1 through the whole track.
    SongProgress,
    /// Beats per second right now (the tempo / 60), from the beat grid.
    Tempo,
    /// The section label; only meaningful followed by `map`.
    Section,
    /// The output's orientation label (`portrait`/`landscape`); only with `map`.
    Orientation,
    /// Output width / height.
    Aspect,
    /// The strength of the event being spawned (only inside `bursts.count`).
    Velocity,
    /// Matter held by the named fixed sink, 0..1-ish (`mass: <sink-id>`).
    Mass(String),
    Combine(Combine, Vec<Value>),
    /// Steps through a list of values, one step per musical event (`steps:`).
    Steps(Box<Steps>),
    /// Running total over the song of another value (`accumulate:`).
    Accumulate(Box<Accumulate>),
}

/// `{ accumulate: <value>, decay }`: adds up `input` per second (each hit
/// counts once if the input is a bare `hits:`), leaking `decay` per second.
#[derive(Debug, Clone, PartialEq)]
pub struct Accumulate {
    pub input: Value,
    /// Fraction lost per second (0 = keep everything forever).
    pub decay: f32,
    /// The running total sampled every `ACC_STEP` seconds from the start of
    /// the song, filled in by the runtime. WHY precomputed: the value is
    /// then a pure function of time, so seeking either way and replaying
    /// give exactly the same answer (a live running sum would be lost on a
    /// seek).
    pub table: Vec<f32>,
    /// `input` and `decay` the table was built from (rebuilt only on change).
    pub built_from: Option<(Value, f32)>,
}

/// Seconds between entries of `Accumulate::table`.
pub const ACC_STEP: f64 = 1.0 / 60.0;

/// `{ steps: [..], on, threshold, every, glide }`: the value is
/// `values[k % len]`, where k counts the qualifying events so far.
#[derive(Debug, Clone, PartialEq)]
pub struct Steps {
    pub values: Vec<Value>,
    /// What advances it (a voice's events, beat, bar or section change).
    pub on: SpawnOn,
    /// Voice events weaker than this are ignored.
    pub threshold: f32,
    /// Advance on every n-th qualifying event (1 = every one).
    pub every: u32,
    /// Seconds to ease from the old step to the new one (0 = jump).
    pub glide: f32,
    /// Sorted times of the qualifying events, filled in by the runtime at
    /// scene load. WHY stored here: k is then a binary search, a pure
    /// function of time, so seeking and replaying give the same value.
    pub times: Vec<f64>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Op {
    Envelope { attack: f32, release: f32 },
    Smooth(f32),
    Curve(f32),
    Range(f32, f32),
    /// MIDI notes lo..hi -> 0..1 (clamped).
    Notes(f32, f32),
    Scale(Box<Value>),
    Offset(Box<Value>),
    Clamp(f32, f32),
    /// Section label (or numeric key) -> number.
    Map { keys: Vec<(String, f32)>, default: Option<f32> },
    Quantize(Period),
    Invert,
    /// 1 if x < k else 0 (used by `release.when`).
    Below(f32),
    /// 1 if x > k else 0.
    Above(f32),
}

/// Per-operator memory, kept between frames.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct OpState {
    /// Last output (smoothers, envelopes, holds).
    pub value: Option<f32>,
    /// Last grid slot seen by `quantize`.
    pub slot: Option<i64>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Value {
    pub source: Source,
    pub ops: Vec<Op>,
    /// One entry per op.
    pub state: Vec<OpState>,
    pub line: usize,
    pub path: String,
    /// Result of the latest evaluation (shown live by the inspector).
    pub last: f32,
}

impl Value {
    pub fn constant(v: f32) -> Value {
        Value { source: Source::Const(v), ops: Vec::new(), state: Vec::new(), line: 0, path: String::new(), last: v }
    }
}

/// A point that follows something: a fixed (bindable) point or an entity.
// Built once per load, so the size difference between variants doesn't matter.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum Anchor {
    Point([Value; 3]),
    Entity(String),
}

// Built once per load, so the size difference between variants doesn't matter.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum Position {
    /// `[x, y]`, `[x, y, z]` or `{ x, y, z }`.
    Cartesian([Value; 3]),
    /// `{ around, radius, angle, elevation, axis }` (angles in degrees).
    Orbit { around: Anchor, radius: Value, angle: Value, elevation: Value, axis: [Value; 3] },
    /// `{ x | valley, y, z | ground }`: placed on the land of
    /// `lattice.terrain`. With `valley` the x is measured from the valley's
    /// centre line (at this y); with `ground` the z is height above the
    /// ground there. Without terrain both act like plain `x` / `z`.
    Land { xyz: [Value; 3], valley: bool, ground: bool },
}

impl Position {
    pub fn origin() -> Position {
        Position::Cartesian([Value::constant(0.0), Value::constant(0.0), Value::constant(0.0)])
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Direction {
    /// No direction given: particles leave in all directions.
    Any,
    Towards(Anchor),
    /// Angle in degrees in the z = 0 plane.
    Angle(Value),
    Vector([Value; 3]),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Bursts {
    pub on: String,
    pub count: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Color {
    pub hue: Value,
    pub sat: Value,
    pub value: Value,
    pub intensity: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Emitter {
    pub id: String,
    pub pos: Position,
    pub rate: Value,
    pub bursts: Option<Bursts>,
    pub direction: Direction,
    pub spread: Value,
    pub speed: [Value; 2],
    pub life: [Value; 2],
    pub size: Value,
    /// How much each particle adds to a sink's `mass` while held (`weight:`,
    /// default 1). Read at spawn and kept by the particle.
    pub weight: Value,
    /// The emitter also pulls like a well of this strength (`pull:`,
    /// default 0 = no pull), without swallowing anything.
    pub pull: Value,
    /// How far that pull reaches (`pull_radius:`, default 0.4).
    pub pull_radius: Value,
    pub color: Color,
    /// What each particle looks like (`shape:`). Fixed per scene.
    pub shape: ParticleShape,
    /// Optional visible shape at the emitter (`None` = invisible).
    pub body: Option<Body>,
    /// Its particles stay where they are put (`grounded: true`): wells,
    /// swirls and the wind leave them alone; only `fields` gravity and drag
    /// move them. For things painted on the land (rivers, moss).
    pub grounded: bool,
    /// The `matter:` state its particles start in (`matter:`, "" = none).
    pub matter: String,
    /// A gentle hill in the grid under the emitter (height; 0 = none).
    pub bump: Value,
    /// White hole: an upward spike in the grid under it (height; 0 = none).
    pub spike: Value,
    /// White hole: how hard it pushes the grid lines outward (0 = none, 1 = most).
    pub push: Value,
    /// White hole: steers passing matter round it (`deflect:`, 0 = none):
    /// the inward part of a particle's motion turns sideways, so foreign
    /// matter flows round the hole while its own spray (outward) is untouched.
    pub deflect: Value,
    /// How far the deflection reaches (`deflect_radius:`, default 0.3).
    pub deflect_radius: Value,
}

/// The look of one particle. Fixed per scene (not bindable), because it is
/// stored in each particle when it spawns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ParticleShape {
    /// A soft glowing point (the original look).
    #[default]
    Dot,
    /// An arrowhead pointing where the particle flies.
    Chevron,
    Square,
    /// A triangle pointing where the particle flies.
    Triangle,
    /// A hollow circle.
    Ring,
    /// A thin line stretched along the particle's velocity.
    Streak,
    /// A raindrop, its point leading.
    Drop,
}

impl ParticleShape {
    pub const ALL: [ParticleShape; 7] = [
        ParticleShape::Dot,
        ParticleShape::Chevron,
        ParticleShape::Square,
        ParticleShape::Triangle,
        ParticleShape::Ring,
        ParticleShape::Streak,
        ParticleShape::Drop,
    ];

    /// The YAML spelling.
    pub fn name(self) -> &'static str {
        match self {
            ParticleShape::Dot => "dot",
            ParticleShape::Chevron => "chevron",
            ParticleShape::Square => "square",
            ParticleShape::Triangle => "triangle",
            ParticleShape::Ring => "ring",
            ParticleShape::Streak => "streak",
            ParticleShape::Drop => "drop",
        }
    }

    /// The number the shader uses to pick the outline (its place in `ALL`;
    /// must match the ids in `fs_particle` in particles.wgsl).
    pub fn gpu_id(self) -> u32 {
        ParticleShape::ALL.iter().position(|&s| s == self).unwrap_or(0) as u32
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Release {
    pub when: Value,
    pub force: Value,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Sink {
    pub id: String,
    pub pos: Position,
    pub strength: Value,
    pub radius: Value,
    pub absorb: bool,
    /// Longest a particle stays held, in seconds (`hold:`, default 8), so
    /// mass can't grow forever.
    pub hold: Value,
    pub release: Option<Release>,
    pub body: Option<Body>,
    /// How fast this well drifts towards the other wells (`attract:`,
    /// default 0 = stays where its `pos` says).
    pub attract: Value,
    /// Rims never overlap: touching wells merge (`merge:`, default false).
    pub merge: bool,
    /// Swallowed particles orbit in a flat disc (`disc:`), if set.
    pub disc: Option<Disc>,
}

/// A sink's accretion disc (`disc: { radius, spin, anti }`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Disc {
    /// Disc radius as a multiple of the rim (body size).
    pub radius: f32,
    /// Turns per second at mass 0 (heavier wells spin faster).
    pub spin: f32,
    /// Share of held particles that become "antiparticles" (inverted
    /// colour, opposite spin), 0..1.
    pub anti: f32,
}

impl Default for Disc {
    fn default() -> Self {
        Disc { radius: 1.6, spin: 0.5, anti: 0.0 }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Vortex {
    pub id: String,
    pub pos: Position,
    pub strength: Value,
    pub radius: Value,
    pub axis: [Value; 3],
    pub body: Option<Body>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Projection {
    Orthographic,
    Perspective,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Camera {
    pub projection: Projection,
    pub pos: Position,
    pub target: Anchor,
    pub fov: Value,
    pub roll: Value,
    /// `camera.up`: which world direction is "up" on screen, a unit vector.
    /// [0, 1, 0] for flat scenes; [0, 0, 1] for landscapes whose height is z.
    pub up: [f32; 3],
    /// `camera.follow`: drift towards and zoom in on the action. None = off.
    pub follow: Option<Follow>,
    /// `camera.moves`: turn towards the side the stereo leans. None = off.
    pub moves: Option<Moves>,
}

/// `camera.moves`: see `moves.rs` and docs/scene-format.md.
#[derive(Debug, Clone, PartialEq)]
pub struct Moves {
    /// Whose stereo steers: "mix" (`stereo`), a voice (`bass stereo`), or None.
    pub steer_by: Option<String>,
    /// How small a lean (pan now minus recent average) still counts.
    pub sensitivity: f32,
    /// Seconds of recent average to compare the pan against.
    pub compare_over: f32,
    /// Changes start at most this often, on the grid.
    pub every: Period,
    /// Seconds to swing round.
    pub turn_time: f32,
    /// Which views the moves may use.
    pub views: Views,
    /// Banked view: degrees of tilt away from home, sideways swing, roll.
    pub tilt: Value,
    pub swing: Value,
    pub roll: Value,
    /// Banked view: sideways look offset.
    pub shift: Value,
    /// Share of the time to spend in a flat home view (0..1).
    pub flat: f32,
    /// Landscape output only: turn the picture this many degrees, one way
    /// then the other on each homecoming (0 = off, 90 = stream crosses
    /// the screen sideways).
    pub across: f32,
    /// `spin`: full turns on big moments. None = off.
    pub spin: Option<Spin>,
    /// Calm passages move less (`calm_with: energy`).
    pub calm_with_energy: bool,
    /// 0 = ignore the feel, 1 = calm passages hardly move.
    pub calmness: f32,
}

/// `camera.moves.views`: the flat home views (top-down, edge-on) and the
/// side views (banked, straight across).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Views {
    pub top_down: bool,
    pub banked: bool,
    pub straight: bool,
    pub edge_on: bool,
}

impl Default for Views {
    fn default() -> Self {
        Views { top_down: true, banked: true, straight: false, edge_on: false }
    }
}

/// `camera.moves.spin`: a full 360° turn on big moments.
#[derive(Debug, Clone, PartialEq)]
pub struct Spin {
    /// Spin on section changes.
    pub on_sections: bool,
    /// Spin on this voice's hits at least `threshold` strong.
    pub voice: Option<String>,
    pub threshold: f32,
    /// At most one spin per this long.
    pub cooldown: Period,
    /// How long one turn takes.
    pub time: Period,
    /// Also circle round the scene, not just roll.
    pub orbit: bool,
}

impl Default for Spin {
    fn default() -> Self {
        // WHY no voice: not every track has a "drums" stem, and a scene that
        // names a missing voice is rejected. Hits are only used when `on:` names a voice.
        Spin { on_sections: true, voice: None, threshold: 0.8, cooldown: Period::Bars(4.0), time: Period::Bars(2.0), orbit: false }
    }
}

impl Default for Moves {
    fn default() -> Self {
        // WHY a path on each default: a card edit can then be saved into the file.
        let v = |x: f32, key: &str| Value { path: format!("camera.moves.{key}"), ..Value::constant(x) };
        Moves {
            steer_by: Some("mix".into()),
            sensitivity: 0.008,
            compare_over: 4.0,
            every: Period::Bars(1.0),
            turn_time: 2.5,
            views: Views::default(),
            tilt: v(35.0, "tilt"),
            swing: v(25.0, "swing"),
            roll: v(70.0, "roll"),
            shift: v(0.9, "shift"),
            flat: 0.6,
            across: 0.0,
            spin: None,
            calm_with_energy: true,
            calmness: 0.8,
        }
    }
}

/// `camera.follow`: blends the authored camera towards the `focus.*` sources.
#[derive(Debug, Clone, PartialEq)]
pub struct Follow {
    /// 0 = ignore the action, 1 = centre on it fully.
    pub amount: Value,
    /// Distance (or ortho view size) multiplier: [closest, home]. 1 = authored.
    pub zoom: [Value; 2],
    /// Smoothing time constant, seconds.
    pub smooth: Value,
}

/// `container:`: a soft procedural haze behind everything, so the world
/// feels held inside something instead of floating in a void. Computed per
/// pixel from the viewing direction (no sprites). Off by default
/// (`strength: 0`): no draw at all, scenes without it render as before.
#[derive(Debug, Clone, PartialEq)]
pub struct Container {
    /// How bright the haze is at full presence (0 = off). Keep it small.
    pub strength: Value,
    /// How many tones (swirls) wrap round the camera (rounded, 1..8).
    pub tones: Value,
    /// The tones' colours (linear RGB); empty = taken from the palette.
    pub colors: Vec<[f32; 3]>,
    /// A continuous hue wrap instead of the tone colours.
    pub rainbow: bool,
    pub wrap: ContainerWrap,
    /// Pattern size: bigger = more, smaller swirls.
    pub scale: Value,
    /// How fast the pattern drifts (turns per minute, integrated over time).
    pub drift: Value,
    /// How fuzzy the borders between tones are, 0..1.
    pub softness: Value,
    /// How much the far grid fades into the haze, 0..1.
    pub grid_fade: Value,
    pub presence: ContainerPresence,
    /// Presence added on top (e.g. on big moments); the only presence in
    /// `presence: flash`.
    pub flash: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerWrap {
    /// Tones chase each other round the horizon.
    Horizon,
    /// Light above, dark below, with an S-shaped border.
    AboveBelow,
    /// Spirals towards two poles.
    Sphere,
}

impl ContainerWrap {
    pub const NAMES: [&str; 3] = ["horizon", "above_below", "sphere"];
    pub fn name(self) -> &'static str {
        Self::NAMES[self as usize]
    }
    pub fn from_name(s: &str) -> Option<ContainerWrap> {
        [ContainerWrap::Horizon, ContainerWrap::AboveBelow, ContainerWrap::Sphere].into_iter().find(|w| w.name() == s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContainerPresence {
    Always,
    /// Rises with the song's progress (faint at the start, full at the end).
    Build,
    /// Only `flash`.
    Flash,
}

impl ContainerPresence {
    pub const NAMES: [&str; 3] = ["always", "build", "flash"];
    pub fn name(self) -> &'static str {
        Self::NAMES[self as usize]
    }
    pub fn from_name(s: &str) -> Option<ContainerPresence> {
        [ContainerPresence::Always, ContainerPresence::Build, ContainerPresence::Flash].into_iter().find(|w| w.name() == s)
    }
}

impl Container {
    /// The bindable keys, in file order.
    pub const VALUES: [&str; 7] = ["strength", "tones", "scale", "drift", "softness", "grid_fade", "flash"];
    pub fn values_mut(&mut self) -> [(&'static str, &mut Value); 7] {
        [
            ("strength", &mut self.strength),
            ("tones", &mut self.tones),
            ("scale", &mut self.scale),
            ("drift", &mut self.drift),
            ("softness", &mut self.softness),
            ("grid_fade", &mut self.grid_fade),
            ("flash", &mut self.flash),
        ]
    }
}

impl Default for Container {
    fn default() -> Container {
        let v = |k: &str, x: f32| Value { path: format!("container.{k}"), ..Value::constant(x) };
        Container {
            strength: v("strength", 0.0),
            tones: v("tones", 2.0),
            colors: Vec::new(),
            rainbow: false,
            wrap: ContainerWrap::Horizon,
            scale: v("scale", 1.0),
            drift: v("drift", 0.3),
            softness: v("softness", 0.6),
            grid_fade: v("grid_fade", 0.0),
            presence: ContainerPresence::Always,
            flash: v("flash", 0.0),
        }
    }
}

/// `fractal:` (a list): a full-screen escape-time fractal drawn behind the
/// world, just after the haze. Every number can follow the music.
#[derive(Debug, Clone, PartialEq)]
pub struct Fractal {
    pub kind: FractalKind,
    /// The point of the plane in the middle of the screen: [x, y].
    pub center: [Value; 2],
    /// How deep we look: each +1 shows the shape 2x bigger. 0 = whole set.
    pub zoom: Value,
    /// Turns the picture, in degrees.
    pub rotation: Value,
    /// How many steps each pixel tries before giving up (detail near the edge).
    pub iterations: Value,
    /// The Julia shape: [re, im]. Only used by `kind: julia`.
    pub c: [Value; 2],
    /// The exponent in z -> z^power + c (2 = the classic shapes).
    pub power: Value,
    /// Colours from the outside in (linear RGB); empty = the scene palette.
    pub colors: Vec<[f32; 3]>,
    /// Shifts the colours along the bands (1 = one full trip round them).
    pub color_cycle: Value,
    /// How many colour bands per escape step (smaller = wider bands).
    pub color_density: Value,
    /// Smooth colouring (no steps between bands).
    pub smooth: bool,
    /// Brightness (0 = off).
    pub strength: Value,
    pub blend: FractalBlend,
    /// Extra light on the thin filaments along the set's edge.
    pub edge_glow: Value,
    /// How dark the inside of the set is: 1 = black, 0 = coloured.
    pub interior: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FractalKind {
    Julia,
    Mandelbrot,
    BurningShip,
}

impl FractalKind {
    pub const NAMES: [&str; 3] = ["julia", "mandelbrot", "burning_ship"];
    pub fn name(self) -> &'static str {
        Self::NAMES[self as usize]
    }
    pub fn from_name(s: &str) -> Option<FractalKind> {
        [FractalKind::Julia, FractalKind::Mandelbrot, FractalKind::BurningShip].into_iter().find(|k| k.name() == s)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FractalBlend {
    /// Adds light on top (like the haze).
    Add,
    /// Paints over what is below, `strength` = how opaque.
    Over,
}

impl FractalBlend {
    pub const NAMES: [&str; 2] = ["add", "over"];
    pub fn name(self) -> &'static str {
        Self::NAMES[self as usize]
    }
    pub fn from_name(s: &str) -> Option<FractalBlend> {
        [FractalBlend::Add, FractalBlend::Over].into_iter().find(|k| k.name() == s)
    }
}

impl Fractal {
    /// The bindable keys with one number, in file order.
    pub const VALUES: [&str; 9] = ["zoom", "rotation", "iterations", "power", "color_cycle", "color_density", "strength", "edge_glow", "interior"];
    /// Every bindable value with its key (pairs as `center[0]` etc.).
    pub fn values_mut(&mut self) -> [(&'static str, &mut Value); 13] {
        let [cx, cy] = &mut self.center;
        let [cr, ci] = &mut self.c;
        [
            ("center[0]", cx),
            ("center[1]", cy),
            ("zoom", &mut self.zoom),
            ("rotation", &mut self.rotation),
            ("iterations", &mut self.iterations),
            ("c[0]", cr),
            ("c[1]", ci),
            ("power", &mut self.power),
            ("color_cycle", &mut self.color_cycle),
            ("color_density", &mut self.color_density),
            ("strength", &mut self.strength),
            ("edge_glow", &mut self.edge_glow),
            ("interior", &mut self.interior),
        ]
    }

    /// The defaults, with value paths under `path` (e.g. `fractal[0]`).
    pub fn new(path: &str) -> Fractal {
        let v = |k: &str, x: f32| Value { path: format!("{path}.{k}"), ..Value::constant(x) };
        Fractal {
            kind: FractalKind::Julia,
            center: [v("center[0]", 0.0), v("center[1]", 0.0)],
            zoom: v("zoom", 0.0),
            rotation: v("rotation", 0.0),
            iterations: v("iterations", 200.0),
            c: [v("c[0]", -0.8), v("c[1]", 0.156)],
            power: v("power", 2.0),
            colors: Vec::new(),
            color_cycle: v("color_cycle", 0.0),
            color_density: v("color_density", 0.05),
            smooth: true,
            strength: v("strength", 0.5),
            blend: FractalBlend::Add,
            edge_glow: v("edge_glow", 0.5),
            interior: v("interior", 1.0),
        }
    }
}

/// `world:`: the whole world's shape. Only drawing changes (the final
/// world -> clip step); the simulation and all motion stay flat.
#[derive(Debug, Clone, PartialEq)]
pub struct World {
    /// How much the world bends into a saddle (0 = flat, off; 1 = the full
    /// curvature of `bend_radius`). Height is offset by
    /// bend * (a^2 - b^2) / (2 bend_radius), with (a, b) the offset from the
    /// camera's ground position along / across `bend_angle`: up (towards the
    /// camera side, +z) along that axis, down across it.
    pub bend: Value,
    /// The saddle's radius of curvature (scene units): the bigger, the gentler.
    pub bend_radius: Value,
    /// The axis that bends up, in degrees from +y (ahead), turning towards +x.
    pub bend_angle: Value,
}

impl Default for World {
    fn default() -> World {
        let v = |k: &str, x: f32| Value { path: format!("world.{k}"), ..Value::constant(x) };
        World { bend: v("bend", 0.0), bend_radius: v("bend_radius", 100.0), bend_angle: v("bend_angle", 0.0) }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Depth {
    pub fog_density: Value,
    pub fog_color: [f32; 3],
    /// Optional `{ mix: [a, b], by: v }`: fades `fog_color` (= a) towards b.
    pub fog_mix: Option<ColorMix>,
    pub size_attenuation: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Fields {
    pub flow_scale: Value,
    pub flow_speed: Value,
    pub flow_strength: Value,
    pub drag: Value,
    pub gravity: [Value; 3],
}

#[derive(Debug, Clone, PartialEq)]
pub struct Render {
    pub particle: String,
    pub exposure: Value,
    pub bloom_intensity: Value,
    pub bloom_threshold: Value,
    pub background: [f32; 3],
    /// Optional `{ mix: [a, b], by: v }`: fades `background` (= a) towards b.
    pub background_mix: Option<ColorMix>,
}

/// The bindable part of a scene colour written `{ mix: [a, b], by: v }`.
/// The first colour `a` stays in the plain colour field (so the colour
/// pickers keep working on it); this holds the second one and the amount.
#[derive(Debug, Clone, PartialEq)]
pub struct ColorMix {
    /// Linear RGB reached when `by` is 1.
    pub to: [f32; 3],
    /// 0 = the first colour, 1 = `to` (clamped to 0..1).
    pub by: Value,
}

impl ColorMix {
    /// Blend `from` towards `to` by `t` (clamped to 0..1).
    pub fn blend(from: [f32; 3], to: [f32; 3], t: f32) -> [f32; 3] {
        let t = t.clamp(0.0, 1.0);
        [0, 1, 2].map(|i| from[i] + (to[i] - from[i]) * t)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Post {
    pub vignette: Value,
    pub chromatic: Value,
    pub grain: Value,
    pub shake: Value,
}

/// A faint grid of lines behind the particles (`lattice:`). See
/// docs/scene-format.md for what each field does.
#[derive(Debug, Clone, PartialEq)]
pub struct Lattice {
    /// Distance between neighbouring lines, scene units.
    pub spacing: Value,
    /// Linear RGB, like `render.background`.
    pub color: [f32; 3],
    /// Brightness multiplier (HDR: above ~1 starts to bloom).
    pub intensity: Value,
    /// Centre of the grid; z moves it towards (+) or away from (-) the viewer.
    pub pos: [Value; 3],
    /// Full width and height; 0 means "fill the frame".
    pub size: [Value; 2],
    /// Sideways sway of each line, scene units.
    pub wave_amplitude: Value,
    /// Radians per second.
    pub wave_speed: Value,
    /// Scene units between lines that sway in step.
    pub wavelength: Value,
    /// How strongly sinks dent the grid (0 = off).
    pub wells: Value,
    /// Endless drift: lines per beat sideways (x) and forwards (y).
    pub scroll: [Value; 2],
    /// Mountains and a winding valley (`terrain:`); None = a flat grid.
    pub terrain: Option<Terrain>,
    /// The grid grows finer around wells that swallow matter (`feed:`).
    /// None = off (the grid never changes).
    pub feed: Option<Feed>,
    /// Fade the grid's lines where they crowd together on screen (`thin:`,
    /// a gap as a fraction of the screen height; lines closer than that
    /// dim, gone at 40 % of it). 0 = off. Hides the bright band the far
    /// grid makes at a grazing angle.
    pub thin: f32,
    /// `thin_even: true`: fade both line directions by the cell's smaller
    /// on-screen side, so the far grid fades out as whole squares (the
    /// lines towards the horizon fade where the lines across do). Off by
    /// default: each line fades by its own gap to the next parallel line.
    pub thin_even: bool,
    /// `core: { size, ring }`: every black hole (a well that pulls) gets a
    /// solid black sphere at the bottom of its funnel that hides everything
    /// inside and behind it. `size` = its radius as a share of the funnel's
    /// depth (0 = off, the default); `ring` = brightness of the thin photon
    /// ring at its edge (0 = none).
    /// `glow` (0 = off, the default): instead of (or with) the ring, the
    /// edge of a FEEDING hole glows: a soft amber-gold halo (`well_color`),
    /// warm white at the very edge, brighter on the side where the swirling
    /// matter comes towards the camera, as bright as the hole is currently
    /// swallowing (a starving hole is pure black). `lopsided` = how much
    /// brighter that side is (0 = even), `width` = how far the halo reaches
    /// (share of the radius), `fade_grid` = grid lines fade out over that
    /// share of the radius as they near the core (0 = off).
    pub core_size: f32,
    pub core_ring: f32,
    pub core_glow: f32,
    pub core_lopsided: f32,
    pub core_width: f32,
    pub core_fade_grid: f32,
    /// Colour shift near holes (`hole_tint:`, 0..1, 0 = off): down a well's
    /// dent the lines turn towards `well_color` (redshift), up a white
    /// hole's spike towards `spike_color` (blueshift). Colour only.
    pub hole_tint: f32,
    /// Linear RGB at the bottom of a well (`well_color:`).
    pub well_color: [f32; 3],
    /// Linear RGB at the tip of a spike (`spike_color:`).
    pub spike_color: [f32; 3],
}

/// `lattice.feed`: wells that swallow matter feed the grid around them.
/// Extra lines appear between the old ones (half, then quarter spacing),
/// spread outward, start bright, and fade back once feeding stops. The well
/// also slowly sends faint grains back out (`radiate`).
/// Plain numbers (not bindable): they describe how the world works.
#[derive(Debug, Clone, PartialEq)]
pub struct Feed {
    /// How fast a well feeds, per second, per unit of its pull. Fed 1 =
    /// cells split in two, fed 2 = cells split in four.
    pub rate: f32,
    /// Largest reach of the finer mesh around a well, scene units.
    pub radius: f32,
    /// How fast the finer mesh spreads outward, scene units per second.
    pub spread: f32,
    /// Seconds to fade back to the normal grid once feeding stops.
    pub fade: f32,
    /// Extra brightness of freshly grown lines (0 = none).
    pub bright: f32,
    /// Grains per second sent back out by a fully fed well (0 = none).
    pub radiate: f32,
    /// Matter state of those grains (`matter.states` name; "" = default).
    pub matter: String,
    /// `wide`: how fast (scene units per second) a front of finer grid
    /// spreads out from a feeding well over the WHOLE grid, like a slow
    /// tide: half spacing first, quarter spacing behind it as feeding goes
    /// on. 0 = off (finer grid only in a patch of `radius` round the well).
    pub wide: f32,
    /// With `wide`: seconds the whole grid takes to relax from quarter
    /// spacing back to the normal grid once a wave has crossed it.
    pub relax: f32,
    /// `inflow`: how hard pulling wells squeeze the grid. Round each well
    /// the grid's own lines are pulled in towards its core (bunched up, so
    /// the grid looks finer there); a hungry well tightens to 4 x this many
    /// halvings at its core (0.5 = cells a quarter as wide) over ~2.5 s,
    /// a weak one less; 0 = off.
    pub inflow: f32,
    /// With `inflow`: seconds a well takes to let go of the grid once it
    /// stops feeding.
    pub letgo: f32,
    /// `give_back`: share (0..1) of the matter a well has actually
    /// swallowed that it may send back out as `radiate` grains. A well
    /// that has eaten nothing sends nothing (default 0.1).
    pub give_back: f32,
}

/// `lattice.terrain`: lifts the grid into mountains around a winding valley
/// that the camera follows. Lengths in scene units.
#[derive(Debug, Clone, PartialEq)]
pub struct Terrain {
    /// How tall the mountains get.
    pub height: Value,
    /// 0 = smooth hills, 1 = jagged.
    pub roughness: Value,
    /// Width of the flat valley floor (where the sea / river is).
    pub valley_width: Value,
    /// How far the valley swings left and right.
    pub wind: Value,
    /// Typical distance between two bends.
    pub bend_every: Value,
    /// Picks a different landscape (whole numbers).
    pub seed: Value,
    /// Lines higher than this are snow (0 = no snow).
    pub snow_line: Value,
    /// Linear RGB of low land, high land and snow.
    pub low_color: [f32; 3],
    pub high_color: [f32; 3],
    pub snow_color: [f32; 3],
    /// How strongly the camera turns into the bends (0 = only slides sideways).
    pub steer: Value,
    /// How far ahead the camera looks to see where the valley goes.
    pub look_ahead: Value,
}

impl Default for Terrain {
    fn default() -> Terrain {
        // WHY a path on each default: a card edit can then be saved into the file.
        let v = |x: f32, key: &str| Value { path: format!("lattice.terrain.{key}"), ..Value::constant(x) };
        Terrain {
            height: v(1.0, "height"),
            roughness: v(0.5, "roughness"),
            valley_width: v(1.0, "valley_width"),
            wind: v(1.0, "wind"),
            bend_every: v(6.0, "bend_every"),
            seed: v(1.0, "seed"),
            snow_line: v(0.8, "snow_line"),
            // Linear RGB: a grassy green, a brown-grey rock, snow white.
            low_color: [0.05, 0.25, 0.04],
            high_color: [0.25, 0.18, 0.12],
            snow_color: [1.0, 1.0, 1.0],
            steer: v(0.7, "steer"),
            look_ahead: v(3.0, "look_ahead"),
        }
    }
}

impl Terrain {
    /// The settings that are numbers, with their YAML keys (in file order).
    pub fn values_mut(&mut self) -> [(&'static str, &mut Value); 9] {
        [
            ("height", &mut self.height),
            ("roughness", &mut self.roughness),
            ("valley_width", &mut self.valley_width),
            ("wind", &mut self.wind),
            ("bend_every", &mut self.bend_every),
            ("seed", &mut self.seed),
            ("snow_line", &mut self.snow_line),
            ("steer", &mut self.steer),
            ("look_ahead", &mut self.look_ahead),
        ]
    }

    pub const COLORS: [&'static str; 3] = ["low_color", "high_color", "snow_color"];

    pub fn color_mut(&mut self, key: &str) -> Option<&mut [f32; 3]> {
        match key {
            "low_color" => Some(&mut self.low_color),
            "high_color" => Some(&mut self.high_color),
            "snow_color" => Some(&mut self.snow_color),
            _ => None,
        }
    }
}

/// The outline a body draws. Fixed per scene (not bindable).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shape {
    Circle,
    /// Regular polygon with `sides` corners.
    Polygon,
    /// Star with `sides` points.
    Star,
    /// A circle that morphs organically (wobbles by default).
    Blob,
    /// Trunk and crown, standing on the body's position (`sides` < 5: pine).
    Tree,
    /// Saguaro column standing on the body's position, `sides` arms (0..2).
    Cactus,
    /// Cumulus cloud: round puffs on a flat bottom, about 2.5x wider than tall.
    Cloud,
}

impl Shape {
    pub const ALL: [Shape; 7] = [Shape::Circle, Shape::Polygon, Shape::Star, Shape::Blob, Shape::Tree, Shape::Cactus, Shape::Cloud];

    /// Plants stand on their position instead of being centred on it, and
    /// use `sides` for their own small counts (so it may be below 3).
    pub fn is_plant(self) -> bool {
        matches!(self, Shape::Tree | Shape::Cactus)
    }

    /// Shapes that come in several outlines picked with `variant:`.
    pub fn has_variants(self) -> bool {
        self.is_plant() || self == Shape::Cloud
    }

    /// How many outlines a plant family has (`variant:` 0..n-1).
    /// Tree: round, pine, palm, bush, willow, poplar.
    /// Cactus: saguaro, barrel, prickly pear, organ pipe.
    /// Cloud: cumulus, towering, flat (stratocumulus), twin heaps.
    pub fn variant_count(self) -> u32 {
        match self {
            Shape::Tree => 6,
            Shape::Cactus => 4,
            Shape::Cloud => 4,
            _ => 1,
        }
    }

    /// The other plant family, the one `morph` blends towards.
    pub fn other_plant(self) -> Shape {
        if self == Shape::Tree { Shape::Cactus } else { Shape::Tree }
    }

    /// A raw (maybe bound, maybe fractional) variant number as a whole
    /// variant of this family: rounded down, then wrapped, so
    /// `{ from: seed, scale: 6 }` picks each of six variants equally often.
    pub fn variant_index(self, raw: f32) -> u32 {
        // The small nudge keeps an exact `2` from landing on 1.9999 -> 1.
        let n = self.variant_count() as i64;
        ((raw + 1e-4).floor() as i64).rem_euclid(n) as u32
    }

    /// The YAML spelling.
    pub fn name(self) -> &'static str {
        match self {
            Shape::Circle => "circle",
            Shape::Polygon => "polygon",
            Shape::Star => "star",
            Shape::Blob => "blob",
            Shape::Tree => "tree",
            Shape::Cactus => "cactus",
            Shape::Cloud => "cloud",
        }
    }
}

/// A visible shape drawn at an entity (`body:`). See docs/scene-format.md.
#[derive(Debug, Clone, PartialEq)]
pub struct Body {
    pub shape: Shape,
    /// Corners of a polygon / points of a star.
    pub sides: Value,
    /// Radius in scene units.
    pub size: Value,
    /// Degrees, counter-clockwise.
    pub rotation: Value,
    /// Rim colour (glows additively). On plants: the crown / cactus body.
    pub color: Color,
    /// Plants only: trunk colour of trees. `None` = same as `color`.
    pub trunk_color: Option<Color>,
    /// Plants and clouds: which outline of the family (see `variant_count`).
    /// `None` = from `sides` like before (tree: below 5 = pine).
    pub variant: Option<Value>,
    /// Plants only: 0 = this plant, 1 = the other plant (tree <-> cactus).
    pub morph: Value,
    /// Plants only: the other plant's variant that `morph` blends towards.
    /// `None` = the same number as `variant`.
    pub morph_variant: Option<Value>,
    /// Inside brightness as a fraction of the rim colour (0 = hollow).
    pub fill: Value,
    /// How much the inside darkens what is behind it (0..1).
    pub shade: Value,
    /// Rim thickness, as a fraction of `size`.
    pub line_width: Value,
    /// How far the outline morphs (fraction of `size`).
    pub wobble: Value,
    /// Morph speed, cycles per second.
    pub wobble_speed: Value,
    /// Fill the inside with a solid dark ball that hides the particles
    /// behind it (a black hole the accretion disc orbits).
    pub sphere: bool,
}

/// Three linear-RGB colours: dark, mid, highlight.
pub type Palette = [[f32; 3]; 3];

#[derive(Debug, Clone, PartialEq)]
pub struct Scene {
    /// File name used in error messages.
    pub file: String,
    pub camera: Camera,
    pub depth: Depth,
    /// `world:` (the saddle bend); default flat.
    pub world: World,
    /// `container:` (the background haze); default off.
    pub container: Container,
    /// `fractal:` (a list, drawn in order after the haze); default none.
    pub fractals: Vec<Fractal>,
    /// Scene signals in the order written (the runtime sorts them).
    pub signals: Vec<(String, Value)>,
    pub emitters: Vec<Emitter>,
    pub sinks: Vec<Sink>,
    pub vortices: Vec<Vortex>,
    pub fields: Fields,
    /// Section label -> palette; `default` is stored under "default".
    pub palette: Vec<(String, Palette)>,
    pub render: Render,
    pub post: Post,
    /// Optional background grid; `None` when the scene has no `lattice:`.
    pub lattice: Option<Lattice>,
    /// Things created by the music (see `Spawner`).
    pub spawners: Vec<Spawner>,
    /// Held particles that count as mass 1.0 (`absorb_scale:`, default 2000).
    pub absorb_scale: f32,
    /// The flowing field particles ride in (`fluid:`); None = no fluid.
    pub fluid: Option<super::matter::Fluid>,
    /// States particles can be in and the changes between them (`matter:`).
    pub matter: super::matter::Matter,
}

/// Per-instance sources, valid only inside `spawners[].template`. They are
/// stored as `Source::Signal(name)` (so code that lists every source kind
/// keeps working) and resolved per instance by `eval`:
/// `age` 0..1 over the instance's life, `age_s` seconds since spawn,
/// `strength` of the spawning event, `seed`/`seed2` random 0..1 per instance,
/// `arrival` 0 at creation → 1 at the event (then keeps rising) and
/// `to_event` seconds until the event (negative after it).
/// `mass` (particles held / `absorb_scale`) is also allowed on fixed sinks.
/// Built-in sources computed each frame: `focus.*` from the live scene (one
/// frame late, see `focus.rs`), `moves.*` from `camera.moves` (see `moves.rs`).
pub const FOCUS_SOURCES: [&str; 7] = ["focus.x", "focus.y", "focus.z", "focus.spread", "focus.activity", "moves.lane", "moves.side"];

pub const INSTANCE_SOURCES: [&str; 9] = ["age", "age_s", "strength", "seed", "seed2", "mass", "arrival", "to_event", "store"];

/// What makes a spawner fire.
#[derive(Debug, Clone, PartialEq)]
pub enum SpawnOn {
    /// A voice's events (like `hits:`).
    Voice(String),
    Beat,
    Bar,
    Section,
    /// An analysis signal (a dotted name, e.g. `mix.band.high`), spawners
    /// only: it can fire while the signal, averaged over the last
    /// `SIGNAL_WINDOW` seconds, is at or above the spawner's `threshold`
    /// (checked every `SIGNAL_STEP` s; `cooldown` and `max` pace it).
    Signal(String),
}

/// `SpawnOn::Signal`: how often the signal is checked, and how long it is
/// averaged over (so one bright flicker does not open anything).
pub const SIGNAL_STEP: f64 = 0.1;
pub const SIGNAL_WINDOW: f64 = 2.0;

/// The entity a spawner makes copies of.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq)]
pub enum Template {
    Sink(Sink),
    Emitter(Emitter),
    Vortex(Vortex),
}

/// Creates short-lived instances of `template` when a musical event happens.
#[derive(Debug, Clone, PartialEq)]
pub struct Spawner {
    pub id: String,
    pub on: SpawnOn,
    /// Events weaker than this are ignored.
    pub threshold: f32,
    /// Minimum time between spawns (`None` = no limit).
    pub cooldown: Option<Period>,
    /// Most instances alive at once.
    pub max: usize,
    /// When full: replace the oldest (true) or skip the event (false).
    pub replace_oldest: bool,
    /// How long each instance lives (counted from its creation).
    pub life: Period,
    /// How long BEFORE its event each instance is created (0 = on the
    /// event). WHY: the analysis is offline, so we know events in advance
    /// and can let a thing travel in and arrive exactly on the hit.
    pub lead: Period,
    pub template: Template,
    /// White holes: how much matter each instance holds, in seconds of
    /// emptying at `drain` 1 (0 = off: instances live their `life`). The
    /// instance retires once it is empty; `from: store` reads what's left.
    pub store: f32,
    /// How fast the store empties (per second; analysis-only inputs, like
    /// `accumulate`). Kept as an `accumulate` of the input so the level
    /// left is a pure function of time. None = 1 per second.
    pub drain: Option<Value>,
    /// Wandering: speed of each instance's own smooth noise path (scene
    /// units per second, roughly); 0 = off.
    pub wander: f32,
    /// ...and how far it strays from its `pos` (scene units).
    pub reach: f32,
    /// `formation:` (emitter spawners only): each hit throws out a faint
    /// rigid figure of particles from in front of the camera (None = off).
    pub formation: Option<Formation>,
    /// Black holes dying away (sink spawners; all 0 = off): after its
    /// `life` an instance lingers `fade_out` more seconds while its pull,
    /// funnel, core and squeeze shrink smoothly to nothing...
    pub fade_out: f32,
    /// ...with a ringdown: decaying wobbles of size and depth, this big
    /// (0..1; scaled by the hole's strength, so weak holes just fade)...
    pub ringdown: f32,
    /// ...this many per second.
    pub ring_freq: f32,
    /// Black holes swallowing smaller ones (sink spawners with `merge`;
    /// 0 = off): seconds a swallowed hole takes to be drawn into the
    /// survivor while shrinking, and the survivor to grow. When on, a well
    /// without a body uses its visible dark core (`lattice.core`) as its rim.
    pub swallow: f32,
    /// Room between holes (0 = off): a new instance is not made when it
    /// would appear closer than this (scene units) to a live instance of
    /// any spawner that also has a `min_gap`.
    pub min_gap: f32,
    pub line: usize,
}

/// A spawner's `formation:` block. Each instance, on its first frame,
/// throws one figure of particles (shape picked at random per hit) out of
/// the camera lens. It flies forward holding its form for `hold` beats,
/// then breaks up into ordinary particles of the emitter template (its
/// colour, size, life, matter and weight; its `pos` and `rate` are unused).
#[derive(Debug, Clone, PartialEq)]
pub struct Formation {
    /// Shape or group names to pick from (see `crate::formation::SHAPES`
    /// and `GROUPS`; `all` = every shape); empty = the old eight.
    pub shapes: Vec<String>,
    /// Share of a shape's specks on its outline (1 = all of them, the old
    /// look); the rest make a sparse soft fill inside.
    pub edge: f32,
    /// How far outline specks may stray past the edge (0 = a clean line).
    pub fuzz: f32,
    /// Beats it holds together before falling apart.
    pub hold: f32,
    /// Size on screen (1 = as tall as the picture) at full hit strength.
    pub size: f32,
    /// Particles in a figure at full hit strength.
    pub count: f32,
    /// 0 = full template brightness .. 1 = invisible.
    pub faint: f32,
    /// How far from the middle of the picture figures start (0 = centre, 1 = edge).
    pub off_centre: f32,
    /// Forward speed (scene units per second).
    pub speed: f32,
    /// How fast its specks drift apart while it holds (it diffuses
    /// into dust gradually, no sudden break).
    pub scatter: f32,
    /// Build-up per hit (times the hit's strength); 0 = every hit throws
    /// a shape. Above 0, hits only fill a store, and one shape leaves
    /// when the store reaches `release` (the store then empties).
    pub charge: f32,
    /// How much of the store leaks away per second.
    pub leak: f32,
    /// The store level that releases a shape.
    pub release: f32,
    /// Cone half-angle (degrees) of the directions shapes leave in
    /// (0 = straight ahead and a little down).
    pub spread: f32,
}

impl Default for Formation {
    fn default() -> Self {
        Formation { shapes: Vec::new(), edge: 1.0, fuzz: 0.0, hold: 1.0, size: 0.5, count: 800.0, faint: 0.6, off_centre: 0.5, speed: 1.0, scatter: 0.08, charge: 0.0, leak: 0.1, release: 3.0, spread: 0.0 }
    }
}
