//! YAML tree -> typed `Scene` (structure and types; references are checked later
//! by `validate`, because that needs the analysis bundle's signal names).

use super::error::{SceneError, SceneErrors};
use super::kinds::*;
use super::model::*;
use super::parse_value::{Parser, join};
use super::yaml::{self, Kind, Node};

/// Parse `text` (named `file` in messages). Ok also returns warnings.
pub fn parse_scene(text: &str, file: &str) -> Result<(Scene, Vec<SceneError>), SceneErrors> {
    let root = yaml::parse(text, file).map_err(|e| SceneErrors(vec![e]))?;
    let mut p = Parser { file: file.to_string(), errors: Vec::new(), warnings: Vec::new() };
    let scene = scene(&mut p, &root);
    // Report in file order.
    p.warnings.sort_by_key(|w| w.line);
    p.errors.sort_by_key(|e| e.line);
    if p.errors.is_empty() { Ok((scene, p.warnings)) } else { Err(SceneErrors(p.errors)) }
}

/// Look up an optional key of a map node.
fn get<'a>(node: &'a Node, key: &str) -> Option<&'a Node> {
    match &node.kind {
        Kind::Map(m) => m.iter().find(|(k, _)| k == key).map(|(_, v)| v),
        _ => None,
    }
}

/// Optional value with a default.
fn val(p: &mut Parser, node: &Node, key: &str, path: &str, default: f32) -> Value {
    match get(node, key) {
        Some(n) => p.value(n, &join(path, key)),
        None => Value::constant(default),
    }
}

fn scene(p: &mut Parser, root: &Node) -> Scene {
    p.entries(root, "");
    p.check_keys(
        root,
        "",
        &["camera", "depth", "signals", "emitters", "sinks", "vortices", "fields", "palette", "render", "post", "lattice", "spawners", "absorb_scale", "fluid", "matter", "world", "container", "fractal"],
    );
    let signals = match get(root, "signals") {
        Some(n) => p.entries(n, "signals").iter().map(|(k, v)| (k.clone(), p.value(v, &join("signals", k)))).collect(),
        None => Vec::new(),
    };
    let scene = Scene {
        file: p.file.clone(),
        camera: camera(p, get(root, "camera")),
        depth: depth(p, get(root, "depth")),
        world: world(p, get(root, "world")),
        container: container(p, get(root, "container")),
        fractals: list(p, root, "fractal", crate::fractal::MAX_FRACTALS, fractal),
        signals,
        emitters: list(p, root, "emitters", crate::scene::MAX_EMITTERS, emitter),
        sinks: list(p, root, "sinks", 8, sink),
        vortices: list(p, root, "vortices", 8, vortex),
        fields: fields(p, get(root, "fields")),
        palette: palette(p, get(root, "palette")),
        render: render(p, get(root, "render")),
        post: post(p, get(root, "post")),
        lattice: get(root, "lattice").map(|n| lattice(p, n)),
        spawners: list(p, root, "spawners", 16, spawner),
        // At least 1, so dividing by it is always safe.
        absorb_scale: get(root, "absorb_scale").map_or(2000.0, |n| p.number(n, "absorb_scale")).max(1.0),
        fluid: get(root, "fluid").map(|n| super::matter::parse_fluid(p, n)),
        matter: get(root, "matter").map(|n| super::matter::parse_matter(p, n)).unwrap_or_default(),
    };
    check_emitter_matter(p, root, &scene);
    scene
}

/// An emitter's `matter:` must name a state from `matter.states`; otherwise
/// its particles would quietly have no state at all.
fn check_emitter_matter(p: &mut Parser, root: &Node, scene: &Scene) {
    let Some(Kind::Seq(items)) = get(root, "emitters").map(|n| &n.kind) else { return };
    for (i, (node, e)) in items.iter().zip(&scene.emitters).enumerate() {
        if e.matter.is_empty() || scene.matter.index(&e.matter).is_some() {
            continue;
        }
        let at = get(node, "matter").unwrap_or(node);
        let known: Vec<&str> = scene.matter.states.iter().map(|s| s.id.as_str()).collect();
        let msg = if known.is_empty() {
            format!("emitter matter `{}`: there is no `matter:` block with states", e.matter)
        } else {
            format!("emitter matter `{}` is not a state; the states are: {}", e.matter, known.join(", "))
        };
        p.error(at, &format!("emitters[{i}].matter"), msg);
    }
}

/// One `spawners:` entry. The template is a normal sink/emitter/vortex
/// without an `id` (instances are named after the spawner).
fn spawner(p: &mut Parser, node: &Node, path: &str) -> Spawner {
    p.entries(node, path);
    p.check_keys(node, path, &["id", "on", "threshold", "cooldown", "max", "when_full", "life", "lead", "make", "template", "store", "drain", "wander", "reach", "formation", "fade_out", "ringdown", "ring_freq", "swallow", "min_gap"]);
    let id = id(p, node, path);
    let on = match get(node, "on").map(|n| p.text(n, &join(path, "on"))) {
        Some(s) => crate::scene_file::parse_value::on_from_word(&s),
        None => {
            p.error(node, path, "missing `on` (a voice, beat, bar or section)");
            SpawnOn::Beat
        }
    };
    let threshold = get(node, "threshold").map_or(0.0, |n| p.number(n, &join(path, "threshold")));
    let cooldown = get(node, "cooldown").map(|n| p.period(n, &join(path, "cooldown")));
    let max = get(node, "max").map_or(4.0, |n| p.number(n, &join(path, "max")));
    if !(1.0..=32.0).contains(&max) {
        p.error(node, &join(path, "max"), "expected 1..32");
    }
    let replace_oldest = match get(node, "when_full").map(|n| p.text(n, &join(path, "when_full"))) {
        None => false,
        Some(s) if s == "skip" => false,
        Some(s) if s == "replace" => true,
        Some(_) => {
            p.error(node, &join(path, "when_full"), "expected skip or replace");
            false
        }
    };
    let life = match get(node, "life") {
        Some(n) => p.period(n, &join(path, "life")),
        None => {
            p.error(node, path, "missing `life` (e.g. 2s or 4bars)");
            Period::Seconds(1.0)
        }
    };
    // `lead` is optional: 0 means "create on the event", as before.
    let lead = get(node, "lead").map_or(Period::Seconds(0.0), |n| p.period(n, &join(path, "lead")));
    let tp = join(path, "template");
    let make = get(node, "make").map(|n| p.text(n, &join(path, "make"))).unwrap_or_default();
    let empty = Node { line: node.line, kind: Kind::Map(Vec::new()) };
    let tnode = match get(node, "template") {
        Some(n) => n,
        None => {
            p.error(node, path, "missing `template`");
            &empty
        }
    };
    let template = match make.as_str() {
        "sink" => {
            if get(tnode, "release").is_some() {
                p.error(tnode, &tp, "`release` is not supported on spawned sinks yet");
            }
            let mut s = sink(p, tnode, &tp);
            s.release = None;
            s.id = id.clone();
            Template::Sink(s)
        }
        "emitter" => Template::Emitter(Emitter { id: id.clone(), ..emitter(p, tnode, &tp) }),
        "vortex" => Template::Vortex(Vortex { id: id.clone(), ..vortex(p, tnode, &tp) }),
        _ => {
            p.error(node, &join(path, "make"), "expected sink, emitter or vortex");
            Template::Vortex(Vortex { id: id.clone(), ..vortex(p, tnode, &tp) })
        }
    };
    // White holes (all optional, 0 = off): a store that drains, then retires.
    let num0 = |p: &mut Parser, k: &str| get(node, k).map_or(0.0, |n| p.number(n, &join(path, k)).max(0.0));
    let store = num0(p, "store");
    let wander = num0(p, "wander");
    let reach = num0(p, "reach");
    // Black holes dying away (all optional, 0 = off).
    let fade_out = num0(p, "fade_out");
    let ringdown = num0(p, "ringdown").min(1.0);
    let ring_freq = num0(p, "ring_freq");
    let swallow = num0(p, "swallow");
    let min_gap = num0(p, "min_gap");
    let drain = get(node, "drain").map(|n| {
        let dp = join(path, "drain");
        let input = p.value(n, &dp);
        Value {
            source: Source::Accumulate(Box::new(Accumulate { input, decay: 0.0, table: Vec::new(), built_from: None })),
            line: n.line,
            path: dp,
            ..Value::constant(0.0)
        }
    });
    let formation = get(node, "formation").map(|n| {
        let fp = join(path, "formation");
        p.check_keys(n, &fp, &["shapes", "edge", "fuzz", "hold", "size", "count", "faint", "off_centre", "speed", "scatter", "charge", "leak", "release", "spread"]);
        if !matches!(template, Template::Emitter(_)) {
            p.error(n, &fp, "`formation` needs `make: emitter`");
        }
        let d = crate::scene_file::model::Formation::default();
        let mut num = |k: &str, def: f32, lo: f32, hi: f32| get(n, k).map_or(def, |v| p.number(v, &join(&fp, k)).clamp(lo, hi));
        let (hold, size, count) = (num("hold", d.hold, 0.0, 16.0), num("size", d.size, 0.01, 4.0), num("count", d.count, 1.0, 5000.0));
        let (faint, off_centre) = (num("faint", d.faint, 0.0, 1.0), num("off_centre", d.off_centre, 0.0, 1.0));
        let (speed, scatter) = (num("speed", d.speed, 0.0, 10.0), num("scatter", d.scatter, 0.0, 2.0));
        let (charge, leak) = (num("charge", d.charge, 0.0, 100.0), num("leak", d.leak, 0.0, 100.0));
        let (release, spread) = (num("release", d.release, 0.01, 1000.0), num("spread", d.spread, 0.0, 80.0));
        let (edge, fuzz) = (num("edge", d.edge, 0.0, 1.0), num("fuzz", d.fuzz, 0.0, 1.0));
        let mut shapes = Vec::new();
        if let Some(sn) = get(n, "shapes") {
            if let Kind::Seq(items) = &sn.kind {
                for it in items {
                    let name = p.text(it, &join(&fp, "shapes"));
                    if crate::formation::known_name(&name) {
                        shapes.push(name);
                    } else {
                        let groups: Vec<&str> = crate::formation::GROUPS.iter().map(|(g, _)| *g).collect();
                        p.error(it, &join(&fp, "shapes"), format!("unknown shape `{name}`; expected a group ({}, all) or one of {}", groups.join(", "), crate::formation::SHAPES.join(", ")));
                    }
                }
            } else {
                p.error(sn, &join(&fp, "shapes"), "expected a list of shape names");
            }
        }
        crate::scene_file::model::Formation { shapes, edge, fuzz, hold, size, count, faint, off_centre, speed, scatter, charge, leak, release, spread }
    });
    Spawner { id, on, threshold, cooldown, max: max as usize, replace_oldest, life, lead, template, store, drain, wander, reach, formation, fade_out, ringdown, ring_freq, swallow, min_gap, line: node.line }
}

/// Parse a list of entities (`emitters:` etc.) with a size limit.
fn list<T>(p: &mut Parser, root: &Node, key: &str, max: usize, f: fn(&mut Parser, &Node, &str) -> T) -> Vec<T> {
    let Some(node) = get(root, key) else { return Vec::new() };
    let Kind::Seq(items) = &node.kind else {
        p.error(node, key, "expected a list");
        return Vec::new();
    };
    if items.len() > max {
        p.error(node, key, format!("at most {max} allowed in v1, found {}", items.len()));
    }
    items.iter().enumerate().map(|(i, n)| f(p, n, &format!("{key}[{i}]"))).collect()
}

fn id(p: &mut Parser, node: &Node, path: &str) -> String {
    match get(node, "id") {
        Some(n) => p.text(n, &join(path, "id")),
        // Templates take their spawner's id instead.
        None if path.ends_with(".template") => String::new(),
        None => {
            p.error(node, path, "missing `id`");
            String::new()
        }
    }
}

/// Three values from `[x, y]` / `[x, y, z]` (z defaults to 0).
fn vec3(p: &mut Parser, node: &Node, path: &str) -> [Value; 3] {
    match &node.kind {
        Kind::Seq(s) if s.len() == 2 || s.len() == 3 => {
            let z = s.get(2).map(|n| p.value(n, &format!("{path}[2]"))).unwrap_or(Value::constant(0.0));
            [p.value(&s[0], &format!("{path}[0]")), p.value(&s[1], &format!("{path}[1]")), z]
        }
        _ => {
            p.error(node, path, "expected [x, y] or [x, y, z]");
            [Value::constant(0.0), Value::constant(0.0), Value::constant(0.0)]
        }
    }
}

/// A point or an entity id.
fn anchor(p: &mut Parser, node: &Node, path: &str) -> Anchor {
    match node.as_str() {
        Some(id) => Anchor::Entity(id.to_string()),
        None => Anchor::Point(vec3(p, node, path)),
    }
}

fn position(p: &mut Parser, node: Option<&Node>, path: &str) -> Position {
    let Some(node) = node else { return Position::origin() };
    let path = &join(path, "pos");
    if let Kind::Seq(_) = node.kind {
        return Position::Cartesian(vec3(p, node, path));
    }
    p.entries(node, path);
    if let Some(around) = get(node, "around") {
        p.check_keys(node, path, &["around", "radius", "angle", "elevation", "axis"]);
        let axis = match get(node, "axis") {
            Some(a) => vec3(p, a, &join(path, "axis")),
            None => [Value::constant(0.0), Value::constant(0.0), Value::constant(1.0)],
        };
        return Position::Orbit {
            around: anchor(p, around, &join(path, "around")),
            radius: val(p, node, "radius", path, 0.0),
            angle: val(p, node, "angle", path, 0.0),
            elevation: val(p, node, "elevation", path, 0.0),
            axis,
        };
    }
    p.check_keys(node, path, &["x", "y", "z", "valley", "ground"]);
    // `valley` replaces `x` and `ground` replaces `z` (placed on the land).
    let valley = get(node, "valley").is_some();
    let ground = get(node, "ground").is_some();
    if valley && get(node, "x").is_some() {
        p.error(node, path, "give either `x` or `valley`, not both");
    }
    if ground && get(node, "z").is_some() {
        p.error(node, path, "give either `z` or `ground`, not both");
    }
    let xyz = [
        val(p, node, if valley { "valley" } else { "x" }, path, 0.0),
        val(p, node, "y", path, 0.0),
        val(p, node, if ground { "ground" } else { "z" }, path, 0.0),
    ];
    if valley || ground { Position::Land { xyz, valley, ground } } else { Position::Cartesian(xyz) }
}

/// `[min, max]` of values, or one value used for both.
fn min_max(p: &mut Parser, node: &Node, key: &str, path: &str, default: [f32; 2]) -> [Value; 2] {
    let path = &join(path, key);
    match get(node, key) {
        None => [Value::constant(default[0]), Value::constant(default[1])],
        Some(n) => match &n.kind {
            Kind::Seq(s) if s.len() == 2 => [p.value(&s[0], &format!("{path}[0]")), p.value(&s[1], &format!("{path}[1]"))],
            _ => {
                let v = p.value(n, path);
                [v.clone(), v]
            }
        },
    }
}

fn emitter(p: &mut Parser, node: &Node, path: &str) -> Emitter {
    p.entries(node, path);
    p.check_keys(
        node,
        path,
        EMITTER.keys,
    );
    let bursts = get(node, "bursts").map(|b| {
        let bp = join(path, "bursts");
        p.check_keys(b, &bp, &["on", "count"]);
        let on = match get(b, "on") {
            Some(n) => p.text(n, &join(&bp, "on")),
            None => {
                p.error(b, &bp, "missing `on: <voice>`");
                String::new()
            }
        };
        Bursts { on, count: val(p, b, "count", &bp, 100.0) }
    });
    let direction = match get(node, "direction") {
        None => Direction::Any,
        Some(d) => {
            let dp = join(path, "direction");
            if let Some(t) = get(d, "towards") {
                Direction::Towards(anchor(p, t, &join(&dp, "towards")))
            } else if let Kind::Seq(_) = d.kind {
                Direction::Vector(vec3(p, d, &dp))
            } else {
                Direction::Angle(p.value(d, &dp))
            }
        }
    };
    let color = hsvi(p, get(node, "color"), &join(path, "color"), 0.0);
    let mut e = Emitter {
        id: id(p, node, path),
        pos: position(p, get(node, "pos"), path),
        // Number fields are filled in by `numbers` below.
        rate: Value::constant(0.0),
        bursts,
        direction,
        spread: Value::constant(0.0),
        speed: min_max(p, node, "speed", path, [0.2, 0.6]),
        life: min_max(p, node, "life", path, [1.5, 4.0]),
        size: Value::constant(0.0),
        weight: Value::constant(0.0),
        pull: Value::constant(0.0),
        pull_radius: Value::constant(0.0),
        bump: Value::constant(0.0),
        spike: Value::constant(0.0),
        push: Value::constant(0.0),
        deflect: Value::constant(0.0),
        deflect_radius: Value::constant(0.0),
        color,
        shape: particle_shape(p, node, path),
        body: body(p, node, path),
        grounded: get(node, "grounded").map(|n| p.boolean(n, &join(path, "grounded"))).unwrap_or(false),
        matter: get(node, "matter").map(|n| p.text(n, &join(path, "matter"))).unwrap_or_default(),
    };
    numbers(p, node, path, &mut e);
    e
}

/// Read every number field of a thing from its YAML (or use its default).
/// The list of fields and defaults is the kind's descriptor (kinds.rs).
fn numbers<E: Entity>(p: &mut Parser, node: &Node, path: &str, e: &mut E) {
    for f in E::DESC.numbers {
        *e.number_mut(f.key).expect("DESC.numbers and number_mut() disagree") = val(p, node, f.key, path, f.default);
    }
}

/// An emitter's optional `shape:` (what its particles look like).
fn particle_shape(p: &mut Parser, node: &Node, path: &str) -> ParticleShape {
    let Some(n) = get(node, "shape") else { return ParticleShape::Dot };
    let name = n.as_str().unwrap_or("");
    match ParticleShape::ALL.into_iter().find(|s| s.name() == name) {
        Some(s) => s,
        None => {
            p.error(n, &join(path, "shape"), "expected dot, chevron, square, triangle, ring, streak or drop");
            ParticleShape::Dot
        }
    }
}

/// `{ hue, sat, value, intensity }`; a missing map is white at intensity 1.
/// `sat` defaults to `default_sat`.
fn hsvi(p: &mut Parser, node: Option<&Node>, path: &str, default_sat: f32) -> Color {
    let empty = Node { kind: Kind::Map(Vec::new()), line: 0 };
    let c = node.unwrap_or(&empty);
    p.check_keys(c, path, &["hue", "sat", "value", "intensity"]);
    Color {
        hue: val(p, c, "hue", path, 0.0),
        sat: val(p, c, "sat", path, default_sat),
        value: val(p, c, "value", path, 1.0),
        intensity: val(p, c, "intensity", path, 1.0),
    }
}

/// The optional `body:` of any entity.
fn body(p: &mut Parser, entity: &Node, entity_path: &str) -> Option<Body> {
    let node = get(entity, "body")?;
    let path = join(entity_path, "body");
    p.entries(node, &path);
    p.check_keys(
        node,
        &path,
        &[
            "shape",
            "sides",
            "size",
            "rotation",
            "color",
            "trunk_color",
            "variant",
            "morph",
            "morph_variant",
            "fill",
            "shade",
            "line_width",
            "wobble",
            "wobble_speed",
            "sphere",
        ],
    );
    let shape = match get(node, "shape") {
        None => Shape::Circle,
        Some(n) => {
            let name = n.as_str().unwrap_or("");
            match Shape::ALL.into_iter().find(|s| s.name() == name) {
                Some(s) => s,
                None => {
                    p.error(n, &join(&path, "shape"), "expected circle, polygon, star, blob, tree, cactus or cloud");
                    Shape::Circle
                }
            }
        }
    };
    let default_sides = match shape {
        Shape::Star => 5.0,
        Shape::Cactus => 2.0, // arms
        _ => 6.0,             // a tree with 6 or more: round crown
    };
    let sides = val(p, node, "sides", &path, default_sides);
    // Fewer than 3 corners is not a shape. (Bound values are clamped later.)
    if let (Source::Const(c), Some(n)) = (&sides.source, get(node, "sides"))
        && *c < 3.0
        && !shape.is_plant()
    {
        p.error(n, &join(&path, "sides"), "must be at least 3");
    }
    // The plant-only fields mean nothing on other shapes: say so rather
    // than silently ignore them.
    if !shape.is_plant() {
        for key in ["trunk_color", "variant", "morph", "morph_variant"] {
            // Clouds pick their puff layout with `variant` too.
            if key == "variant" && shape.has_variants() {
                continue;
            }
            if let Some(n) = get(node, key) {
                let msg = if key == "variant" { "only for plants and clouds (shape: tree, cactus or cloud)" } else { "only for plants (shape: tree or cactus)" };
                p.error(n, &join(&path, key), msg);
            }
        }
    }
    let optional = |p: &mut Parser, key: &str| get(node, key).map(|n| p.value(n, &join(&path, key)));
    let variant = optional(p, "variant");
    let morph_variant = optional(p, "morph_variant");
    let trunk_color = get(node, "trunk_color").map(|n| hsvi(p, Some(n), &join(&path, "trunk_color"), 0.0));
    // Only the blob morphs unless asked: it is what makes it a blob.
    let wobble = if shape == Shape::Blob { 0.15 } else { 0.0 };
    Some(Body {
        shape,
        sides,
        size: val(p, node, "size", &path, 0.05),
        rotation: val(p, node, "rotation", &path, 0.0),
        color: hsvi(p, get(node, "color"), &join(&path, "color"), 0.0),
        trunk_color,
        variant,
        morph: val(p, node, "morph", &path, 0.0),
        morph_variant,
        fill: val(p, node, "fill", &path, 0.0),
        shade: val(p, node, "shade", &path, 0.0),
        line_width: val(p, node, "line_width", &path, 0.1),
        wobble: val(p, node, "wobble", &path, wobble),
        wobble_speed: val(p, node, "wobble_speed", &path, 0.3),
        sphere: get(node, "sphere").map(|n| p.boolean(n, &join(&path, "sphere"))).unwrap_or(false),
    })
}

fn sink(p: &mut Parser, node: &Node, path: &str) -> Sink {
    p.entries(node, path);
    p.check_keys(node, path, SINK.keys);
    let release = get(node, "release").map(|r| {
        let rp = join(path, "release");
        p.check_keys(r, &rp, &["when", "force"]);
        if get(r, "when").is_none() {
            p.error(r, &rp, "missing `when`");
        }
        Release { when: val(p, r, "when", &rp, 0.0), force: val(p, r, "force", &rp, 1.0) }
    });
    let mut s = Sink {
        id: id(p, node, path),
        pos: position(p, get(node, "pos"), path),
        // Filled in by `numbers` below.
        strength: Value::constant(0.0),
        radius: Value::constant(0.0),
        hold: Value::constant(0.0),
        absorb: get(node, "absorb").map(|n| p.boolean(n, &join(path, "absorb"))).unwrap_or(false),
        release,
        body: body(p, node, path),
        attract: Value::constant(0.0),
        merge: get(node, "merge").map(|n| p.boolean(n, &join(path, "merge"))).unwrap_or(false),
        disc: get(node, "disc").map(|n| disc(p, n, &join(path, "disc"))),
    };
    numbers(p, node, path, &mut s);
    s
}

/// `disc: { radius, spin, anti }`, plain numbers; missing ones use the defaults.
fn disc(p: &mut Parser, node: &Node, path: &str) -> Disc {
    p.check_keys(node, path, &["radius", "spin", "anti"]);
    let mut d = Disc::default();
    for (key, x) in [("radius", &mut d.radius), ("spin", &mut d.spin), ("anti", &mut d.anti)] {
        if let Some(n) = get(node, key) {
            *x = p.number(n, &join(path, key));
        }
    }
    d.radius = d.radius.max(0.0);
    d.anti = d.anti.clamp(0.0, 1.0);
    d
}

fn vortex(p: &mut Parser, node: &Node, path: &str) -> Vortex {
    p.entries(node, path);
    p.check_keys(node, path, VORTEX.keys);
    let axis = match get(node, "axis") {
        Some(a) => vec3(p, a, &join(path, "axis")),
        None => [Value::constant(0.0), Value::constant(0.0), Value::constant(1.0)],
    };
    let mut v = Vortex {
        id: id(p, node, path),
        pos: position(p, get(node, "pos"), path),
        // Filled in by `numbers` below.
        strength: Value::constant(0.0),
        radius: Value::constant(0.0),
        axis,
        body: body(p, node, path),
    };
    numbers(p, node, path, &mut v);
    v
}

fn camera(p: &mut Parser, node: Option<&Node>) -> Camera {
    let empty = Node { kind: Kind::Map(Vec::new()), line: 0 };
    let node = node.unwrap_or(&empty);
    p.entries(node, "camera");
    p.check_keys(node, "camera", &["projection", "pos", "target", "fov", "roll", "up", "follow", "moves"]);
    let projection = match get(node, "projection").map(|n| (n, n.as_str())) {
        None | Some((_, Some("orthographic"))) => Projection::Orthographic,
        Some((_, Some("perspective"))) => Projection::Perspective,
        Some((n, _)) => {
            p.error(n, "camera.projection", "expected perspective or orthographic");
            Projection::Orthographic
        }
    };
    // Default eye: on the +z axis, far enough that y spans -1..1 at fov 45.
    let pos = match get(node, "pos") {
        Some(_) => position(p, get(node, "pos"), "camera"),
        None => Position::Cartesian([Value::constant(0.0), Value::constant(0.0), Value::constant(2.414)]),
    };
    let target = match get(node, "target") {
        Some(t) => anchor(p, t, "camera.target"),
        None => Anchor::Point([Value::constant(0.0), Value::constant(0.0), Value::constant(0.0)]),
    };
    let up = get(node, "up").map_or([0.0, 1.0, 0.0], |n| up(p, n));
    let follow = get(node, "follow").map(|n| follow(p, n));
    let moves = get(node, "moves").map(|n| moves(p, n));
    Camera { projection, pos, target, fov: val(p, node, "fov", "camera", 45.0), roll: val(p, node, "roll", "camera", 0.0), up, follow, moves }
}

/// `camera.up`: three plain numbers, not all zero, made unit length.
/// WHY plain numbers: "up" is a fixed choice of world, not something to animate.
fn up(p: &mut Parser, node: &Node) -> [f32; 3] {
    let nums: Option<Vec<f32>> = match &node.kind {
        Kind::Seq(s) if s.len() == 3 => s.iter().map(|n| n.as_f32()).collect(),
        _ => None,
    };
    let v = nums.map(|n| glam::Vec3::new(n[0], n[1], n[2])).unwrap_or(glam::Vec3::ZERO);
    if v.length() < 1e-6 {
        p.error(node, "camera.up", "expected three numbers like [0, 1, 0] (y up) or [0, 0, 1] (z up)");
        return [0.0, 1.0, 0.0];
    }
    v.normalize().to_array()
}

/// `camera.moves.spin`; every key is optional (see `Spin::default`).
fn spin(p: &mut Parser, node: &Node) -> Spin {
    let path = "camera.moves.spin";
    p.entries(node, path);
    p.check_keys(node, path, &["on", "threshold", "cooldown", "time", "orbit"]);
    let mut s = Spin::default();
    if let Some(n) = get(node, "on") {
        // `on: [sections, drums]`: section changes and/or one voice's hits.
        let items = match &n.kind {
            Kind::Seq(items) => items.iter().collect(),
            _ => vec![n],
        };
        s.on_sections = false;
        s.voice = None;
        for item in items {
            match p.text(item, "camera.moves.spin.on").as_str() {
                "sections" => s.on_sections = true,
                voice => s.voice = Some(voice.to_string()),
            }
        }
    }
    if let Some(n) = get(node, "threshold") {
        s.threshold = p.number(n, "camera.moves.spin.threshold");
    }
    if let Some(n) = get(node, "cooldown") {
        s.cooldown = p.period(n, "camera.moves.spin.cooldown");
    }
    if let Some(n) = get(node, "time") {
        s.time = p.period(n, "camera.moves.spin.time");
    }
    if let Some(n) = get(node, "orbit") {
        s.orbit = match n.kind {
            Kind::Bool(b) => b,
            _ => {
                p.error(n, "camera.moves.spin.orbit", "expected true or false");
                false
            }
        };
    }
    s
}

/// `camera.moves`; every key is optional (see `Moves::default`).
fn moves(p: &mut Parser, node: &Node) -> Moves {
    let path = "camera.moves";
    p.entries(node, path);
    let keys = ["steer_by", "sensitivity", "compare_over", "every", "turn_time", "views", "tilt", "swing", "roll", "shift", "calm_with", "calmness", "flat", "across", "spin"];
    p.check_keys(node, path, &keys);
    let mut m = Moves::default();
    let num = |p: &mut Parser, key: &str, x: &mut f32| {
        if let Some(n) = get(node, key) {
            *x = p.number(n, &join(path, key));
        }
    };
    num(p, "sensitivity", &mut m.sensitivity);
    num(p, "compare_over", &mut m.compare_over);
    num(p, "turn_time", &mut m.turn_time);
    num(p, "calmness", &mut m.calmness);
    num(p, "flat", &mut m.flat);
    num(p, "across", &mut m.across);
    m.spin = get(node, "spin").map(|n| spin(p, n));
    if let Some(n) = get(node, "steer_by") {
        // `stereo` = the mix, `bass stereo` = that voice, `none` = off.
        let text = p.text(n, "camera.moves.steer_by");
        m.steer_by = match text.trim() {
            "none" | "off" => None,
            "stereo" => Some("mix".into()),
            t => match t.strip_suffix(" stereo") {
                Some(voice) => Some(voice.trim().to_string()),
                None => {
                    p.error(n, "camera.moves.steer_by", "expected stereo, <voice> stereo or none");
                    None
                }
            },
        };
    }
    if let Some(n) = get(node, "every") {
        m.every = p.period(n, "camera.moves.every");
    }
    if let Some(n) = get(node, "calm_with") {
        m.calm_with_energy = match p.text(n, "camera.moves.calm_with").as_str() {
            "energy" => true,
            "none" => false,
            _ => {
                p.error(n, "camera.moves.calm_with", "expected energy or none");
                true
            }
        };
    }
    if let Some(n) = get(node, "views") {
        let Kind::Seq(items) = &n.kind else {
            p.error(n, "camera.moves.views", "expected a list, e.g. [top_down, banked, straight]");
            return m;
        };
        m.views = Views { top_down: false, banked: false, straight: false, edge_on: false };
        for item in items {
            match item.as_str() {
                Some("top_down") => m.views.top_down = true,
                Some("banked") => m.views.banked = true,
                Some("straight") => m.views.straight = true,
                Some("edge_on") => m.views.edge_on = true,
                _ => p.error(item, "camera.moves.views", "expected top_down, edge_on, banked or straight"),
            }
        }
    }
    for (key, v) in [("tilt", &mut m.tilt), ("swing", &mut m.swing), ("roll", &mut m.roll), ("shift", &mut m.shift)] {
        if let Some(n) = get(node, key) {
            *v = p.value(n, &join(path, key));
        }
    }
    m
}

fn follow(p: &mut Parser, node: &Node) -> Follow {
    let path = "camera.follow";
    p.entries(node, path);
    p.check_keys(node, path, &["amount", "zoom", "smooth"]);
    // zoom is a [closest, home] pair; anything else is an error.
    let zoom = match get(node, "zoom").map(|n| (n, &n.kind)) {
        None => [Value::constant(0.6), Value::constant(1.0)],
        Some((_, Kind::Seq(items))) if items.len() == 2 => {
            [p.value(&items[0], "camera.follow.zoom[0]"), p.value(&items[1], "camera.follow.zoom[1]")]
        }
        Some((n, _)) => {
            p.error(n, "camera.follow.zoom", "expected [closest, home], e.g. [0.55, 1.0]");
            [Value::constant(0.6), Value::constant(1.0)]
        }
    };
    Follow { amount: val(p, node, "amount", path, 0.7), zoom, smooth: val(p, node, "smooth", path, 1.5) }
}

/// `container:`; every key is optional (see `Container::default`).
fn container(p: &mut Parser, node: Option<&Node>) -> Container {
    let mut c = Container::default();
    let Some(node) = node else { return c };
    p.entries(node, "container");
    p.check_keys(node, "container", &["strength", "tones", "colors", "rainbow", "wrap", "scale", "drift", "softness", "grid_fade", "presence", "flash"]);
    for (key, dst) in c.values_mut() {
        if let Some(n) = get(node, key) {
            *dst = p.value(n, &join("container", key));
        }
    }
    if let Some(n) = get(node, "colors") {
        match &n.kind {
            Kind::Seq(items) => c.colors = items.iter().map(|i| p.color(i, "container.colors")).collect(),
            _ => p.error(n, "container.colors", "expected a list of colours like [\"#1a3a6a\", \"#593d27\"]"),
        }
    }
    if let Some(n) = get(node, "rainbow") {
        c.rainbow = p.boolean(n, "container.rainbow");
    }
    if let Some(n) = get(node, "wrap") {
        match n.as_str().and_then(ContainerWrap::from_name) {
            Some(w) => c.wrap = w,
            None => p.error(n, "container.wrap", "expected horizon, above_below or sphere"),
        }
    }
    if let Some(n) = get(node, "presence") {
        match n.as_str().and_then(ContainerPresence::from_name) {
            Some(w) => c.presence = w,
            None => p.error(n, "container.presence", "expected always, build or flash"),
        }
    }
    c
}

/// One `fractal:` entry; every key is optional (see `Fractal::new`).
fn fractal(p: &mut Parser, node: &Node, path: &str) -> Fractal {
    let mut f = Fractal::new(path);
    p.entries(node, path);
    p.check_keys(node, path, &["kind", "center", "zoom", "rotation", "iterations", "c", "power", "colors", "color_cycle", "color_density", "smooth", "strength", "blend", "edge_glow", "interior"]);
    for (key, dst) in f.values_mut() {
        // `center[0]` lives at item 0 of `center:`.
        let found = match key.split_once('[') {
            Some((list, idx)) => get(node, list).and_then(|n| match &n.kind {
                Kind::Seq(items) => items.get(if idx.starts_with('0') { 0 } else { 1 }),
                _ => None,
            }),
            None => get(node, key),
        };
        if let Some(n) = found {
            *dst = p.value(n, &join(path, key));
        }
    }
    for pair in ["center", "c"] {
        if let Some(n) = get(node, pair)
            && !matches!(&n.kind, Kind::Seq(items) if items.len() == 2)
        {
            p.error(n, &join(path, pair), "expected two numbers like [0.3, -0.5]");
        }
    }
    if let Some(n) = get(node, "colors") {
        match &n.kind {
            Kind::Seq(items) => f.colors = items.iter().map(|i| p.color(i, &join(path, "colors"))).collect(),
            _ => p.error(n, &join(path, "colors"), "expected a list of colours like [\"#1a3a6a\", \"#ffcc66\"]"),
        }
    }
    if let Some(n) = get(node, "smooth") {
        f.smooth = p.boolean(n, &join(path, "smooth"));
    }
    if let Some(n) = get(node, "kind") {
        match n.as_str().and_then(FractalKind::from_name) {
            Some(k) => f.kind = k,
            None => p.error(n, &join(path, "kind"), "expected julia, mandelbrot or burning_ship"),
        }
    }
    if let Some(n) = get(node, "blend") {
        match n.as_str().and_then(FractalBlend::from_name) {
            Some(b) => f.blend = b,
            None => p.error(n, &join(path, "blend"), "expected add or over"),
        }
    }
    f
}

fn world(p: &mut Parser, node: Option<&Node>) -> World {
    let mut w = World::default();
    let Some(node) = node else { return w };
    p.check_keys(node, "world", &["bend", "bend_radius", "bend_angle"]);
    for (key, dst) in [("bend", &mut w.bend), ("bend_radius", &mut w.bend_radius), ("bend_angle", &mut w.bend_angle)] {
        if let Some(n) = get(node, key) {
            *dst = p.value(n, &join("world", key));
        }
    }
    w
}

fn depth(p: &mut Parser, node: Option<&Node>) -> Depth {
    let mut d = Depth { fog_density: Value::constant(0.0), fog_color: [0.0; 3], fog_mix: None, size_attenuation: false };
    let Some(node) = node else { return d };
    p.check_keys(node, "depth", &["fog", "size_attenuation"]);
    if let Some(fog) = get(node, "fog") {
        p.check_keys(fog, "depth.fog", &["density", "color"]);
        d.fog_density = val(p, fog, "density", "depth.fog", 0.0);
        if let Some(c) = get(fog, "color") {
            (d.fog_color, d.fog_mix) = scene_color(p, c, "depth.fog.color");
        }
    }
    if let Some(n) = get(node, "size_attenuation") {
        d.size_attenuation = p.boolean(n, "depth.size_attenuation");
    }
    d
}

fn fields(p: &mut Parser, node: Option<&Node>) -> Fields {
    let empty = Node { kind: Kind::Map(Vec::new()), line: 0 };
    let node = node.unwrap_or(&empty);
    p.check_keys(node, "fields", &["flow", "drag", "gravity"]);
    let flow = get(node, "flow").unwrap_or(&empty);
    p.check_keys(flow, "fields.flow", &["scale", "speed", "strength"]);
    let gravity = match get(node, "gravity") {
        Some(g) => vec3(p, g, "fields.gravity"),
        None => [Value::constant(0.0), Value::constant(0.0), Value::constant(0.0)],
    };
    Fields {
        flow_scale: val(p, flow, "scale", "fields.flow", 2.0),
        flow_speed: val(p, flow, "speed", "fields.flow", 0.1),
        flow_strength: val(p, flow, "strength", "fields.flow", 0.0),
        drag: val(p, node, "drag", "fields", 0.6),
        gravity,
    }
}

fn palette(p: &mut Parser, node: Option<&Node>) -> Vec<(String, Palette)> {
    let Some(node) = node else { return Vec::new() };
    let mut out = Vec::new();
    for (label, cols) in p.entries(node, "palette").to_vec() {
        let path = join("palette", &label);
        match &cols.kind {
            Kind::Seq(s) if s.len() == 3 => {
                let pal = [p.color(&s[0], &path), p.color(&s[1], &path), p.color(&s[2], &path)];
                out.push((label, pal));
            }
            _ => p.error(&cols, &path, "expected three colours [dark, mid, highlight]"),
        }
    }
    out
}

fn render(p: &mut Parser, node: Option<&Node>) -> Render {
    let empty = Node { kind: Kind::Map(Vec::new()), line: 0 };
    let node = node.unwrap_or(&empty);
    p.check_keys(node, "render", &["particle", "exposure", "bloom", "background"]);
    let bloom = get(node, "bloom").unwrap_or(&empty);
    p.check_keys(bloom, "render.bloom", &["intensity", "threshold"]);
    let (background, background_mix) = match get(node, "background") {
        Some(n) => scene_color(p, n, "render.background"),
        None => ([0.0; 3], None),
    };
    Render {
        particle: get(node, "particle").map(|n| p.text(n, "render.particle")).unwrap_or_else(|| "points".into()),
        exposure: val(p, node, "exposure", "render", 1.0),
        bloom_intensity: val(p, bloom, "intensity", "render.bloom", 0.8),
        bloom_threshold: val(p, bloom, "threshold", "render.bloom", 1.0),
        background,
        background_mix,
    }
}

/// A plain colour (`"#hex"` / `[r, g, b]`), or `{ mix: [a, b], by: v }`
/// that fades from colour a to colour b as the value goes 0 -> 1.
fn scene_color(p: &mut Parser, node: &Node, path: &str) -> ([f32; 3], Option<ColorMix>) {
    if !matches!(node.kind, Kind::Map(_)) {
        return (p.color(node, path), None);
    }
    p.check_keys(node, path, &["mix", "by"]);
    let pair = match get(node, "mix").map(|n| &n.kind) {
        Some(Kind::Seq(s)) if s.len() == 2 => Some((p.color(&s[0], path), p.color(&s[1], path))),
        _ => None,
    };
    let Some((from, to)) = pair else {
        p.error(node, path, "expected mix: [colour, colour] and by: <value>");
        return ([0.0; 3], None);
    };
    let by = val(p, node, "by", path, 0.0);
    (from, Some(ColorMix { to, by }))
}

fn post(p: &mut Parser, node: Option<&Node>) -> Post {
    let empty = Node { kind: Kind::Map(Vec::new()), line: 0 };
    let node = node.unwrap_or(&empty);
    p.check_keys(node, "post", &["vignette", "chromatic", "grain", "shake"]);
    Post {
        vignette: val(p, node, "vignette", "post", 0.0),
        chromatic: val(p, node, "chromatic", "post", 0.0),
        grain: val(p, node, "grain", "post", 0.0),
        shake: val(p, node, "shake", "post", 0.0),
    }
}

fn lattice(p: &mut Parser, node: &Node) -> Lattice {
    let path = "lattice";
    p.entries(node, path);
    p.check_keys(node, path, &["spacing", "color", "intensity", "pos", "size", "wave", "wells", "scroll", "terrain", "feed", "thin", "thin_even", "core", "hole_tint", "well_color", "spike_color"]);
    let empty = Node { kind: Kind::Map(Vec::new()), line: 0 };
    let wave = get(node, "wave").unwrap_or(&empty);
    p.check_keys(wave, "lattice.wave", &["amplitude", "speed", "wavelength"]);
    let pos = match get(node, "pos") {
        Some(n) => vec3(p, n, "lattice.pos"),
        None => [Value::constant(0.0), Value::constant(0.0), Value::constant(0.0)],
    };
    let spacing = val(p, node, "spacing", path, 0.2);
    // A fixed spacing of 0 would mean infinitely many lines; catch it here.
    // (Bound spacings are clamped at runtime instead.)
    if let (Source::Const(c), Some(n)) = (&spacing.source, get(node, "spacing"))
        && *c <= 0.0
    {
        p.error(n, "lattice.spacing", "must be greater than 0");
    }
    let core = get(node, "core");
    if let Some(c) = core {
        p.check_keys(c, "lattice.core", &["size", "ring", "glow", "lopsided", "width", "fade_grid"]);
    }
    let core_num = |p: &mut Parser, key: &str, default: f32| match core.and_then(|c| get(c, key)) {
        Some(n) => p.number(n, &join("lattice.core", key)).max(0.0),
        None => default,
    };
    let core_size = core_num(p, "size", 0.0);
    let core_ring = core_num(p, "ring", 0.5);
    let core_glow = core_num(p, "glow", 0.0);
    let core_lopsided = core_num(p, "lopsided", 0.6);
    let core_width = core_num(p, "width", 0.08);
    let core_fade_grid = core_num(p, "fade_grid", 0.0);
    Lattice {
        core_size,
        core_ring,
        core_glow,
        core_lopsided,
        core_width,
        core_fade_grid,
        spacing,
        // A cool, dim blue: faint by default, it is a background.
        color: get(node, "color").map(|n| p.color(n, "lattice.color")).unwrap_or([0.25, 0.4, 0.8]),
        intensity: val(p, node, "intensity", path, 0.3),
        pos,
        size: min_max(p, node, "size", path, [0.0, 0.0]),
        wave_amplitude: val(p, wave, "amplitude", "lattice.wave", 0.0),
        wave_speed: val(p, wave, "speed", "lattice.wave", 1.5),
        wavelength: val(p, wave, "wavelength", "lattice.wave", 8.0),
        wells: val(p, node, "wells", path, 0.0),
        scroll: min_max(p, node, "scroll", path, [0.0, 0.0]),
        terrain: get(node, "terrain").map(|n| terrain(p, n)),
        feed: get(node, "feed").map(|n| feed(p, n)),
        thin: get(node, "thin").map(|n| p.number(n, "lattice.thin").max(0.0)).unwrap_or(0.0),
        thin_even: get(node, "thin_even").map(|n| p.boolean(n, "lattice.thin_even")).unwrap_or(false),
        hole_tint: get(node, "hole_tint").map(|n| p.number(n, "lattice.hole_tint").clamp(0.0, 1.0)).unwrap_or(0.0),
        // From the particles' own palette: the warm disc dust, the white flash.
        well_color: get(node, "well_color").map(|n| p.color(n, "lattice.well_color")).unwrap_or_else(|| hex_default("#ffb070")),
        spike_color: get(node, "spike_color").map(|n| p.color(n, "lattice.spike_color")).unwrap_or_else(|| hex_default("#e8f0ff")),
    }
}

/// A built-in default colour, written as hex like in a scene file.
fn hex_default(hex: &str) -> [f32; 3] {
    super::parse_value::parse_hex(hex).expect("valid built-in colour")
}

/// `lattice.feed`: plain numbers, each with a default.
fn feed(p: &mut Parser, node: &Node) -> Feed {
    let path = "lattice.feed";
    p.entries(node, path);
    p.check_keys(node, path, &["rate", "radius", "spread", "fade", "bright", "radiate", "matter", "wide", "relax", "inflow", "letgo", "finer", "give_back"]);
    // A number if the key is there, else the default.
    let mut num = |key: &str, default: f32| match get(node, key) {
        Some(n) => p.number(n, &join(path, key)),
        None => default,
    };
    let rate = num("rate", 0.3);
    let radius = num("radius", 1.0).max(0.0);
    let spread = num("spread", 0.3).max(0.0);
    let fade = num("fade", 6.0).max(0.0);
    let bright = num("bright", 1.0).max(0.0);
    let radiate = num("radiate", 0.0).max(0.0);
    let wide = num("wide", 0.0).max(0.0);
    let relax = num("relax", 30.0).max(0.0);
    let inflow = num("inflow", 0.0).max(0.0);
    // `letgo`: seconds a squeezed grid takes to let go. (`finer`, from the
    // old endless-zoom inflow, is still accepted and ignored.)
    let letgo = num("letgo", 8.0).max(0.0);
    let _ = num("finer", 0.0);
    let give_back = num("give_back", 0.1).clamp(0.0, 1.0);
    let matter = get(node, "matter").map(|n| p.text(n, &join(path, "matter"))).unwrap_or_default();
    Feed { rate, radius, spread, fade, bright, radiate, matter, wide, relax, inflow, letgo, give_back }
}

fn terrain(p: &mut Parser, node: &Node) -> Terrain {
    let path = "lattice.terrain";
    p.entries(node, path);
    let mut t = Terrain::default();
    let mut keys: Vec<&str> = Terrain::COLORS.to_vec();
    for (key, v) in t.values_mut() {
        keys.push(key);
        // Left out: keep the default, which already knows its path.
        if let Some(n) = get(node, key) {
            *v = p.value(n, &join(path, key));
        }
    }
    p.check_keys(node, path, &keys);
    for key in Terrain::COLORS {
        if let Some(n) = get(node, key) {
            let c = p.color(n, &join(path, key));
            *t.color_mut(key).expect("a colour key") = c;
        }
    }
    t
}
