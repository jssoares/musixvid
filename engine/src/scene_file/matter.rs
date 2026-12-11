//! `fluid:` (a flowing field that carries particles) and `matter:` (states
//! particles can be in, and the changes between them).
//!
//! WHY one file for model, parsing and evaluation: both blocks are new and
//! self-contained; keeping them together makes the whole feature readable in
//! one place. Nothing here is tied to a theme: "vapour", "rain" or "disc" are
//! just names a scene gives its states.

use super::eval::{Ctx, eval};
use super::model::Value;
use super::parse_value::{Parser, join};
use super::yaml::{Kind, Node};

/// Slot counts on the GPU. Must equal MAX_STATES / MAX_CHANGES in fluid.wgsl.
pub const MAX_STATES: usize = 8;
pub const MAX_CHANGES: usize = 16;

/// Which way the flow's plane faces.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Facing {
    /// The x-y plane, facing the default camera (rising smoke, rain).
    #[default]
    Front,
    /// The x-z plane, lying flat like a floor (a disc seen from above).
    Up,
}

/// `fluid:` — a 2D fluid on a plane in the 3D world.
#[derive(Debug, Clone, PartialEq)]
pub struct Fluid {
    pub facing: Facing,
    pub centre: [Value; 3],
    /// Width and height of the plane in scene units.
    pub size: [Value; 2],
    /// How strongly particles ride the flow (0 = not at all: the old look).
    pub carry: Value,
    /// Vorticity confinement: keeps small curls spinning instead of fading.
    pub curl: Value,
    /// How fast the flow settles back to the wind (per second).
    pub calm: Value,
    /// How strongly wells drain the flow towards them.
    pub wells: Value,
    /// How strongly swirls (vortices) spin the flow.
    pub swirls: Value,
    /// How strongly emitters blow into the flow.
    pub push: Value,
    /// The breeze the flow settles to (speed along the plane's x, y).
    pub wind: [Value; 2],
    /// Gusts: how fast the scene's `fields.flow` noise blows (added to the wind).
    pub gusts: Value,
    /// Crowded matter rises (+) or sinks (-), which makes it billow.
    pub lift: Value,
    /// The ground's height (scene y), if there is one: matter lands on it.
    pub ground: Option<Value>,
    /// How opaque soft matter looks (thin mist .. solid cloud).
    pub thickness: Value,
    /// How strongly every well also spins the flow around itself (0 = not
    /// at all: the old look). Bigger, stronger wells spin harder.
    pub spin: Value,
    /// Matter sinks into the wells' dents like the grid does (0 = stays on
    /// the flat plane). Use the same number as `lattice.wells` to make the
    /// matter lie in the grid's dents. Only for `facing: front`.
    pub dent: Value,
    /// With `dent`: how high above the dented sheet matter floats (scene
    /// units). Each particle gets its own height up to this, so matter is a
    /// thin layer, not a flat skin.
    pub hover: Value,
    /// How fast matter far above or below the sheet glides down (or up)
    /// onto it, in scene units a second (0 = it is put on the sheet at
    /// once). Near the sheet it still eases in as before; only matter that
    /// starts well off it, e.g. from an emitter placed high or low, comes in
    /// slowly, so it is seen streaming in from above and below.
    pub settle: Value,
    /// How the matter's colour follows its motion (0 = off): coming towards
    /// the camera it turns icy blue-white and brighter, going away amber and
    /// dimmer; deep in a well it reddens and fades; near a white hole's
    /// spike it cools a little. Colour and brightness only.
    pub doppler: Value,
    /// The speed (scene units/s, relative to the drifting flow) that gives
    /// the full Doppler shift.
    pub doppler_speed: Value,
    /// How much matter fades with distance from the camera (0 = off),
    /// between `horizon_start` and `horizon_end` (scene units).
    pub horizon_fade: Value,
    pub horizon_start: Value,
    pub horizon_end: Value,
    /// How much piled-up matter's brightness is held back (0 = off): a soft
    /// knee on how crowded it is, so dense clumps stop glowing like orbs.
    pub glow_cap: Value,
    /// Galaxies round strong black holes (all 0 = off). `keep_swirl`
    /// (0..1): the share of its inward fall matter loses inside a hole's
    /// disc, so it keeps circling; `swirl_size`: the disc's radius in
    /// units of the hole's radius x sqrt(strength).
    pub keep_swirl: Value,
    pub swirl_size: Value,
    /// Spiral arms in those discs: how many (0 = off), how strongly matter
    /// is herded onto them (units per second), how tightly they wind (0 =
    /// straight spokes), and how fast the pattern turns (turns per minute;
    /// keep it a plain number so seeking stays exact).
    pub arms: Value,
    pub arm_strength: Value,
    pub arm_wind: Value,
    pub arm_speed: Value,
}

/// A number field with its YAML path set, so cards can save it even when
/// the file left it out.
fn num(path: &str, key: &str, x: f32) -> Value {
    Value { path: join(path, key), ..Value::constant(x) }
}

impl Default for Fluid {
    fn default() -> Fluid {
        let v = |k: &str, x: f32| num("fluid", k, x);
        Fluid {
            facing: Facing::Front,
            centre: [v("centre[0]", 0.0), v("centre[1]", 0.0), v("centre[2]", 0.0)],
            size: [v("size[0]", 4.0), v("size[1]", 2.25)],
            carry: v("carry", 1.0),
            curl: v("curl", 0.3),
            calm: v("calm", 0.3),
            wells: v("wells", 1.0),
            swirls: v("swirls", 1.0),
            push: v("push", 1.0),
            wind: [v("wind[0]", 0.0), v("wind[1]", 0.0)],
            gusts: v("gusts", 0.0),
            lift: v("lift", 0.0),
            ground: None,
            thickness: v("thickness", 1.0),
            spin: v("spin", 0.0),
            dent: v("dent", 0.0),
            hover: v("hover", 0.03),
            settle: v("settle", 0.0),
            doppler: v("doppler", 0.0),
            doppler_speed: v("doppler_speed", 1.0),
            horizon_fade: v("horizon_fade", 0.0),
            horizon_start: v("horizon_start", 5.0),
            horizon_end: v("horizon_end", 12.0),
            glow_cap: v("glow_cap", 0.0),
            keep_swirl: v("keep_swirl", 0.0),
            swirl_size: v("swirl_size", 2.5),
            arms: v("arms", 0.0),
            arm_strength: v("arm_strength", 0.0),
            arm_wind: v("arm_wind", 2.0),
            arm_speed: v("arm_speed", 1.0),
        }
    }
}

impl Fluid {
    /// Every number with its key, for parsing, saving and validation.
    pub fn values_mut(&mut self) -> Vec<(&'static str, &mut Value)> {
        let [cx, cy, cz] = &mut self.centre;
        let [sw, sh] = &mut self.size;
        let [wx, wy] = &mut self.wind;
        let mut out: Vec<(&'static str, &mut Value)> = vec![
            ("centre[0]", cx),
            ("centre[1]", cy),
            ("centre[2]", cz),
            ("size[0]", sw),
            ("size[1]", sh),
            ("carry", &mut self.carry),
            ("curl", &mut self.curl),
            ("calm", &mut self.calm),
            ("wells", &mut self.wells),
            ("swirls", &mut self.swirls),
            ("push", &mut self.push),
            ("wind[0]", wx),
            ("wind[1]", wy),
            ("gusts", &mut self.gusts),
            ("lift", &mut self.lift),
            ("thickness", &mut self.thickness),
            ("spin", &mut self.spin),
            ("dent", &mut self.dent),
            ("hover", &mut self.hover),
            ("settle", &mut self.settle),
            ("doppler", &mut self.doppler),
            ("doppler_speed", &mut self.doppler_speed),
            ("horizon_fade", &mut self.horizon_fade),
            ("horizon_start", &mut self.horizon_start),
            ("horizon_end", &mut self.horizon_end),
            ("glow_cap", &mut self.glow_cap),
            ("keep_swirl", &mut self.keep_swirl),
            ("swirl_size", &mut self.swirl_size),
            ("arms", &mut self.arms),
            ("arm_strength", &mut self.arm_strength),
            ("arm_wind", &mut self.arm_wind),
            ("arm_speed", &mut self.arm_speed),
        ];
        if let Some(g) = &mut self.ground {
            out.push(("ground", g));
        }
        out
    }
}

/// One state matter can be in, with its look and how it moves.
#[derive(Debug, Clone, PartialEq)]
pub struct MatterState {
    pub id: String,
    /// Linear RGB.
    pub color: [f32; 3],
    /// Brightness of its light (0 = lit only, no glow of its own).
    pub glow: Value,
    pub size: Value,
    /// 0 = separate dots, 1 = one soft continuous mass.
    pub soft: Value,
    /// How strongly the flow carries it (0 = ignores the flow).
    pub carry: Value,
    /// Pull downwards (scene units / s²).
    pub gravity: Value,
    /// Push upwards (scene units / s²).
    pub lift: Value,
    /// How quickly its own speed dies away (per second).
    pub drag: Value,
    /// Seconds it lives once it reaches this state (0 = keeps its time).
    pub life: Value,
    /// Random wandering (scene units / s): spreads matter into soft masses.
    pub wander: Value,
    /// Pull towards where the matter is more crowded (scene units / s²):
    /// it gathers into separate masses with gaps between them.
    pub gather: Value,
    /// How long its dots are drawn along their motion (1 = the scene's
    /// usual streak, 0 = round dots). Low values stop fast orbiting matter
    /// from drawing thin lines and arcs.
    pub stretch: Value,
    /// Churn: small swirling eddies of its own (scene units / s) that tear
    /// smooth arcs into clumps and curls. 0 = off.
    pub churn: Value,
    /// Size of the churn's eddies (scene units).
    pub churn_size: Value,
}

impl MatterState {
    fn new(id: &str, i: usize) -> MatterState {
        let path = format!("matter.states[{i}]");
        let v = |k: &str, x: f32| num(&path, k, x);
        MatterState {
            id: id.to_string(),
            color: [1.0, 1.0, 1.0],
            glow: v("glow", 1.0),
            size: v("size", 1.0),
            soft: v("soft", 0.0),
            carry: v("carry", 1.0),
            gravity: v("gravity", 0.0),
            lift: v("lift", 0.0),
            drag: v("drag", 0.0),
            life: v("life", 0.0),
            wander: v("wander", 0.0),
            gather: v("gather", 0.0),
            stretch: v("stretch", 1.0),
            churn: v("churn", 0.0),
            churn_size: v("churn_size", 0.3),
        }
    }

    pub fn values_mut(&mut self) -> [(&'static str, &mut Value); 13] {
        [
            ("glow", &mut self.glow),
            ("size", &mut self.size),
            ("soft", &mut self.soft),
            ("carry", &mut self.carry),
            ("gravity", &mut self.gravity),
            ("lift", &mut self.lift),
            ("drag", &mut self.drag),
            ("life", &mut self.life),
            ("wander", &mut self.wander),
            ("gather", &mut self.gather),
            ("stretch", &mut self.stretch),
            ("churn", &mut self.churn),
            ("churn_size", &mut self.churn_size),
        ]
    }
}

/// What a change looks at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Condition {
    /// Scene y.
    Height,
    /// How fast it moves.
    Speed,
    /// Seconds since it reached this state.
    Age,
    /// How crowded it is around it (1 = busy).
    Crowd,
    /// Distance to the nearest well that pulls.
    Well,
    /// Height above the ground (`fluid.ground`).
    Ground,
    /// Always true: the `chance` alone decides (bind it to a sound).
    Always,
}

impl Condition {
    pub const ALL: [Condition; 7] =
        [Condition::Height, Condition::Speed, Condition::Age, Condition::Crowd, Condition::Well, Condition::Ground, Condition::Always];

    pub fn name(self) -> &'static str {
        match self {
            Condition::Height => "height",
            Condition::Speed => "speed",
            Condition::Age => "age",
            Condition::Crowd => "crowd",
            Condition::Well => "well",
            Condition::Ground => "ground",
            Condition::Always => "always",
        }
    }

    /// Plain words for the cards.
    pub fn label(self) -> &'static str {
        match self {
            Condition::Height => "its height",
            Condition::Speed => "its speed",
            Condition::Age => "seconds in this state",
            Condition::Crowd => "how crowded it is",
            Condition::Well => "distance to a well",
            Condition::Ground => "height above the ground",
            Condition::Always => "always (chance decides)",
        }
    }

    /// The id the shader switches on (its index in `ALL`).
    pub fn gpu_id(self) -> u32 {
        Condition::ALL.iter().position(|&c| c == self).unwrap_or(0) as u32
    }
}

/// `from` turns into `to` when the condition is above / below `limit`;
/// `chance` is the share that changes per second (1 = all at once).
#[derive(Debug, Clone, PartialEq)]
pub struct Change {
    pub from: String,
    pub to: String,
    pub when: Condition,
    /// true: when the measure is above `limit`; false: below.
    pub above: bool,
    pub limit: Value,
    pub chance: Value,
}

/// `matter:` — the states and the changes between them.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Matter {
    pub states: Vec<MatterState>,
    pub changes: Vec<Change>,
}

impl Matter {
    /// Index of a state by id.
    pub fn index(&self, id: &str) -> Option<usize> {
        self.states.iter().position(|s| s.id == id)
    }

    /// Every bindable number with its YAML path.
    pub fn values_mut(&mut self) -> Vec<(String, &mut Value)> {
        let mut out = Vec::new();
        for (i, s) in self.states.iter_mut().enumerate() {
            for (k, v) in s.values_mut() {
                out.push((format!("matter.states[{i}].{k}"), v));
            }
        }
        for (i, c) in self.changes.iter_mut().enumerate() {
            let side = if c.above { "above" } else { "below" };
            out.push((format!("matter.changes[{i}].{side}"), &mut c.limit));
            out.push((format!("matter.changes[{i}].chance"), &mut c.chance));
        }
        out
    }
}

// ---------------------------------------------------------------- parsing

fn get<'a>(node: &'a Node, key: &str) -> Option<&'a Node> {
    match &node.kind {
        Kind::Map(m) => m.iter().find(|(k, _)| k == key).map(|(_, v)| v),
        _ => None,
    }
}

pub(super) fn parse_fluid(p: &mut Parser, node: &Node) -> Fluid {
    let path = "fluid";
    p.entries(node, path);
    let mut f = Fluid::default();
    let mut keys = vec!["facing", "centre", "size", "wind", "ground"];
    for (key, v) in f.values_mut() {
        keys.push(key.split('[').next().unwrap_or(key));
        if let Some(n) = get(node, key) {
            *v = p.value(n, &join(path, key));
        }
    }
    // Pairs and triples: `centre: [0, 0.5, 0]`.
    for (key, len) in [("centre", 3), ("size", 2), ("wind", 2)] {
        let Some(n) = get(node, key) else { continue };
        let Kind::Seq(items) = &n.kind else {
            p.error(n, &join(path, key), format!("expected a list of {len} numbers"));
            continue;
        };
        if items.len() != len {
            p.error(n, &join(path, key), format!("expected {len} numbers"));
            continue;
        }
        let target: Vec<&mut Value> = match key {
            "centre" => f.centre.iter_mut().collect(),
            "size" => f.size.iter_mut().collect(),
            _ => f.wind.iter_mut().collect(),
        };
        for (i, (item, v)) in items.iter().zip(target).enumerate() {
            *v = p.value(item, &format!("{path}.{key}[{i}]"));
        }
    }
    if let Some(n) = get(node, "ground") {
        f.ground = Some(p.value(n, "fluid.ground"));
    }
    if let Some(n) = get(node, "facing") {
        match p.text(n, "fluid.facing").as_str() {
            "front" => f.facing = Facing::Front,
            "up" => f.facing = Facing::Up,
            other => p.error(n, "fluid.facing", format!("`{other}`: use front or up")),
        }
    }
    p.check_keys(node, path, &keys);
    f
}

pub(super) fn parse_matter(p: &mut Parser, node: &Node) -> Matter {
    p.check_keys(node, "matter", &["states", "changes"]);
    let mut m = Matter::default();
    if let Some(states) = get(node, "states") {
        let Kind::Seq(items) = &states.kind else {
            p.error(states, "matter.states", "expected a list of states");
            return m;
        };
        for (i, n) in items.iter().enumerate() {
            let path = format!("matter.states[{i}]");
            let id = get(n, "id").map(|x| p.text(x, &join(&path, "id"))).unwrap_or_default();
            if id.is_empty() {
                p.error(n, &path, "every state needs an `id`");
            }
            let mut s = MatterState::new(&id, i);
            let mut keys = vec!["id", "color"];
            for (key, v) in s.values_mut() {
                keys.push(key);
                if let Some(x) = get(n, key) {
                    *v = p.value(x, &join(&path, key));
                }
            }
            if let Some(c) = get(n, "color") {
                s.color = p.color(c, &join(&path, "color"));
            }
            p.check_keys(n, &path, &keys);
            m.states.push(s);
        }
        if m.states.len() > MAX_STATES {
            p.error(states, "matter.states", format!("at most {MAX_STATES} states"));
        }
    }
    if let Some(changes) = get(node, "changes") {
        let Kind::Seq(items) = &changes.kind else {
            p.error(changes, "matter.changes", "expected a list of changes");
            return m;
        };
        for (i, n) in items.iter().enumerate() {
            let path = format!("matter.changes[{i}]");
            p.check_keys(n, &path, &["from", "to", "when", "above", "below", "chance"]);
            let word = |p: &mut Parser, k: &str| get(n, k).map(|x| p.text(x, &join(&path, k))).unwrap_or_default();
            let (from, to) = (word(p, "from"), word(p, "to"));
            for (k, id) in [("from", &from), ("to", &to)] {
                if m.index(id).is_none() {
                    p.error(n, &join(&path, k), format!("`{id}` is not one of matter.states"));
                }
            }
            let when_word = word(p, "when");
            let when = Condition::ALL.into_iter().find(|c| c.name() == when_word).unwrap_or_else(|| {
                let names: Vec<_> = Condition::ALL.iter().map(|c| c.name()).collect();
                p.error(n, &join(&path, "when"), format!("`{when_word}`: use one of {}", names.join(", ")));
                Condition::Always
            });
            let (above, limit) = match (get(n, "above"), get(n, "below")) {
                (Some(x), None) => (true, p.value(x, &join(&path, "above"))),
                (None, Some(x)) => (false, p.value(x, &join(&path, "below"))),
                (None, None) => (true, num(&path, "above", f32::NEG_INFINITY)),
                (Some(_), Some(_)) => {
                    p.error(n, &path, "give `above` or `below`, not both");
                    (true, Value::constant(0.0))
                }
            };
            let chance = match get(n, "chance") {
                Some(x) => p.value(x, &join(&path, "chance")),
                None => num(&path, "chance", 1.0),
            };
            m.changes.push(Change { from, to, when, above, limit, chance });
        }
        if m.changes.len() > MAX_CHANGES {
            p.error(changes, "matter.changes", format!("at most {MAX_CHANGES} changes"));
        }
    }
    m
}

// ------------------------------------------------------------- evaluating

/// `fluid:` evaluated for one frame.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct FluidFrame {
    pub facing: Facing,
    pub centre: [f32; 3],
    pub size: [f32; 2],
    pub carry: f32,
    pub curl: f32,
    pub calm: f32,
    pub wells: f32,
    pub swirls: f32,
    pub push: f32,
    pub wind: [f32; 2],
    pub gusts: f32,
    pub lift: f32,
    pub ground: Option<f32>,
    pub thickness: f32,
    pub spin: f32,
    pub dent: f32,
    pub hover: f32,
    pub settle: f32,
    pub doppler: f32,
    pub doppler_speed: f32,
    pub horizon_fade: f32,
    pub horizon_start: f32,
    pub horizon_end: f32,
    pub glow_cap: f32,
    pub keep_swirl: f32,
    pub swirl_size: f32,
    pub arms: f32,
    pub arm_strength: f32,
    pub arm_wind: f32,
    /// The arm pattern's angle now (radians, from `arm_speed` x time).
    pub arm_angle: f32,
}

/// One state evaluated for one frame.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct StateFrame {
    pub color: [f32; 3],
    pub glow: f32,
    pub size: f32,
    pub soft: f32,
    pub carry: f32,
    pub gravity: f32,
    pub lift: f32,
    pub drag: f32,
    pub life: f32,
    pub wander: f32,
    pub gather: f32,
    pub stretch: f32,
    pub churn: f32,
    pub churn_size: f32,
}

/// One change evaluated for one frame (states as indices).
#[derive(Debug, Clone, PartialEq)]
pub struct ChangeFrame {
    pub from: u32,
    pub to: u32,
    pub when: Condition,
    pub above: bool,
    pub limit: f32,
    pub chance: f32,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct MatterFrame {
    /// State ids, in slot order (emitters name their starting state).
    pub ids: Vec<String>,
    pub states: Vec<StateFrame>,
    pub changes: Vec<ChangeFrame>,
}

pub(super) fn eval_fluid(f: &mut Fluid, cx: &Ctx) -> FluidFrame {
    let e = |v: &mut Value| eval(v, cx);
    FluidFrame {
        facing: f.facing,
        centre: [e(&mut f.centre[0]), e(&mut f.centre[1]), e(&mut f.centre[2])],
        size: [e(&mut f.size[0]).max(0.1), e(&mut f.size[1]).max(0.1)],
        carry: e(&mut f.carry).max(0.0),
        curl: e(&mut f.curl).max(0.0),
        calm: e(&mut f.calm).max(0.0),
        wells: e(&mut f.wells),
        swirls: e(&mut f.swirls),
        push: e(&mut f.push),
        wind: [e(&mut f.wind[0]), e(&mut f.wind[1])],
        gusts: e(&mut f.gusts),
        lift: e(&mut f.lift),
        ground: f.ground.as_mut().map(e),
        thickness: e(&mut f.thickness).max(0.0),
        spin: e(&mut f.spin),
        dent: e(&mut f.dent),
        hover: e(&mut f.hover).max(0.0),
        settle: e(&mut f.settle).max(0.0),
        doppler: e(&mut f.doppler).clamp(0.0, 1.0),
        doppler_speed: e(&mut f.doppler_speed).max(0.01),
        horizon_fade: e(&mut f.horizon_fade).clamp(0.0, 1.0),
        horizon_start: e(&mut f.horizon_start).max(0.0),
        horizon_end: e(&mut f.horizon_end).max(0.0),
        glow_cap: e(&mut f.glow_cap).clamp(0.0, 1.0),
        keep_swirl: e(&mut f.keep_swirl).clamp(0.0, 1.0),
        swirl_size: e(&mut f.swirl_size).max(0.0),
        arms: e(&mut f.arms).round().clamp(0.0, 8.0),
        arm_strength: e(&mut f.arm_strength).max(0.0),
        arm_wind: e(&mut f.arm_wind),
        arm_angle: (e(&mut f.arm_speed) as f64 * cx.frame.t / 60.0).rem_euclid(1.0) as f32 * std::f32::consts::TAU,
    }
}

pub(super) fn eval_matter(m: &mut Matter, cx: &Ctx) -> MatterFrame {
    let mut out = MatterFrame { ids: m.states.iter().take(MAX_STATES).map(|s| s.id.clone()).collect(), ..Default::default() };
    for s in m.states.iter_mut().take(MAX_STATES) {
        out.states.push(StateFrame {
            color: s.color,
            glow: eval(&mut s.glow, cx).max(0.0),
            size: eval(&mut s.size, cx).max(0.0),
            soft: eval(&mut s.soft, cx).clamp(0.0, 1.0),
            carry: eval(&mut s.carry, cx),
            gravity: eval(&mut s.gravity, cx),
            lift: eval(&mut s.lift, cx),
            drag: eval(&mut s.drag, cx).max(0.0),
            life: eval(&mut s.life, cx).max(0.0),
            wander: eval(&mut s.wander, cx).max(0.0),
            gather: eval(&mut s.gather, cx),
            stretch: eval(&mut s.stretch, cx).max(0.0),
            churn: eval(&mut s.churn, cx).max(0.0),
            churn_size: eval(&mut s.churn_size, cx).max(0.01),
        });
    }
    let states = &m.states;
    let index = |id: &str| states.iter().position(|s| s.id == id);
    for c in m.changes.iter_mut().take(MAX_CHANGES) {
        let (Some(from), Some(to)) = (index(&c.from), index(&c.to)) else { continue };
        out.changes.push(ChangeFrame {
            from: from as u32,
            to: to as u32,
            when: c.when,
            above: c.above,
            limit: eval(&mut c.limit, cx),
            chance: eval(&mut c.chance, cx).clamp(0.0, 1.0),
        });
    }
    out
}

/// Does a particle whose measure is `x` pass this change's test? Mirrors
/// `change_passes` in fluid.wgsl (the GPU does the real work; this copy is
/// what the tests check).
#[allow(dead_code)]
pub fn change_passes(above: bool, limit: f32, x: f32) -> bool {
    if above { x > limit } else { x < limit }
}

/// Chance that a passing particle changes within one step of `dt` seconds,
/// for a `chance` given per second. Mirrors `step_chance` in fluid.wgsl.
pub fn step_chance(chance: f32, dt: f32) -> f32 {
    if chance >= 1.0 { 1.0 } else { 1.0 - (1.0 - chance.max(0.0)).powf(dt) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene_file::parse_scene;

    const SCENE: &str = "
fluid: { facing: up, size: [6, 4], carry: 0.8, ground: -1 }
matter:
  states:
    - { id: vapour, color: '#ffffff', soft: 1 }
    - { id: rain, gravity: 2, life: 3 }
  changes:
    - { from: vapour, to: rain, when: crowd, above: 1.5, chance: 0.5 }
    - { from: rain, to: vapour, when: ground, below: 0.01 }
emitters:
  - { id: sea, matter: vapour }
";

    #[test]
    fn parses_fluid_and_matter() {
        let (scene, _) = parse_scene(SCENE, "t").expect("parses");
        let f = scene.fluid.as_ref().expect("fluid");
        assert_eq!(f.facing, Facing::Up);
        assert!(f.ground.is_some());
        assert_eq!(f.size[0].path, "fluid.size[0]");
        let m = &scene.matter;
        assert_eq!(m.states.len(), 2);
        assert_eq!(m.changes[0].when, Condition::Crowd);
        assert!(m.changes[0].above);
        assert!(!m.changes[1].above);
        assert_eq!(m.changes[1].limit.path, "matter.changes[1].below");
        assert_eq!(scene.emitters[0].matter, "vapour");
    }

    #[test]
    fn unknown_state_is_an_error() {
        let bad = "matter: { states: [{ id: a }], changes: [{ from: a, to: b, when: age, above: 1 }] }";
        assert!(parse_scene(bad, "t").is_err());
        let bad_when = "matter: { states: [{ id: a }], changes: [{ from: a, to: a, when: moon }] }";
        assert!(parse_scene(bad_when, "t").is_err());
        let bad_emitter = "matter: { states: [{ id: a }] }\nemitters: [{ id: e, pos: [0, 0, 0], matter: b }]";
        let err = parse_scene(bad_emitter, "t").expect_err("unknown emitter state is an error").to_string();
        assert!(err.contains("not a state"), "{err}");
    }

    #[test]
    fn change_tests_and_chances() {
        assert!(change_passes(true, 1.0, 1.5));
        assert!(!change_passes(true, 1.0, 0.5));
        assert!(change_passes(false, 0.2, 0.1));
        // A missing limit (above -inf) always passes.
        assert!(change_passes(true, f32::NEG_INFINITY, -1e9));
        assert_eq!(step_chance(1.0, 0.01), 1.0);
        assert_eq!(step_chance(0.0, 0.01), 0.0);
        // Half per second: two half-second steps leave a quarter unchanged.
        let p = step_chance(0.75, 0.5);
        assert!(((1.0 - p) * (1.0 - p) - 0.25).abs() < 1e-5);
    }
}
