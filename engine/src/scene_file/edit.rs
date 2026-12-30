//! Live editing helpers: name every `Value` in a scene by a path, and change
//! values by path.
//!
//! Path format (also used for the inspector's "modified" set):
//! - entities by id: `emitters[bass].rate`, `sinks[core].release.when`
//! - vectors by axis: `camera.pos.x`, `fields.gravity.z`, `vortices[v].axis.y`
//! - orbits: `emitters[a].pos.radius`, `.angle`, `.elevation`, `.axis.x`, `.around.x`
//! - scene signals: `signals.energy`
//! - operator arguments after the value: `emitters[bass].rate.range[1]`,
//!   `.smooth`, `.envelope.attack`, `.clamp[0]`, `.map.chorus`, `.map.default`,
//!   `.quantize`, `.curve`, `.below`, `.above`, `.lfo.period`, `.lfo.phase`
//! - nested values: `.scale`, `.offset` (operators), `.sum[0]` (combines)
//!
//! Each `Value` also keeps the parser's own index path (`emitters[0].rate`)
//! and YAML line, which is what a later save-to-file step maps back to.

use super::kinds::*;
use super::model::*;

/// Call `f` with the path and value of every `Value` in the scene, nested
/// ones (scale/offset arguments, sum/mul items) included.
pub fn for_each_value(scene: &mut Scene, f: &mut dyn FnMut(&str, &mut Value)) {
    let c = &mut scene.camera;
    position(&mut c.pos, "camera.pos", f);
    anchor(&mut c.target, "camera.target", f);
    value(&mut c.fov, "camera.fov", f);
    value(&mut c.roll, "camera.roll", f);
    if let Some(fo) = &mut c.follow {
        value(&mut fo.amount, "camera.follow.amount", f);
        value(&mut fo.zoom[0], "camera.follow.zoom[0]", f);
        value(&mut fo.zoom[1], "camera.follow.zoom[1]", f);
        value(&mut fo.smooth, "camera.follow.smooth", f);
    }
    if let Some(m) = &mut c.moves {
        value(&mut m.tilt, "camera.moves.tilt", f);
        value(&mut m.swing, "camera.moves.swing", f);
        value(&mut m.roll, "camera.moves.roll", f);
        value(&mut m.shift, "camera.moves.shift", f);
    }
    value(&mut scene.depth.fog_density, "depth.fog_density", f);
    value(&mut scene.world.bend, "world.bend", f);
    value(&mut scene.world.bend_radius, "world.bend_radius", f);
    value(&mut scene.world.bend_angle, "world.bend_angle", f);
    for (key, v) in scene.container.values_mut() {
        value(v, &format!("container.{key}"), f);
    }
    for (i, fr) in scene.fractals.iter_mut().enumerate() {
        for (key, v) in fr.values_mut() {
            value(v, &format!("fractal[{i}].{key}"), f);
        }
    }
    if let Some(m) = &mut scene.depth.fog_mix {
        value(&mut m.by, "depth.fog_color.by", f);
    }
    for (name, v) in &mut scene.signals {
        value(v, &format!("signals.{name}"), f);
    }
    for e in &mut scene.emitters {
        emitter_values(e, &format!("emitters[{}]", e.id), f);
    }
    for s in &mut scene.sinks {
        sink_values(s, &format!("sinks[{}]", s.id), f);
    }
    for v in &mut scene.vortices {
        vortex_values(v, &format!("vortices[{}]", v.id), f);
    }
    // A spawner's template: edits apply to the instances it makes next.
    for sp in &mut scene.spawners {
        let p = format!("spawners[{}].template", sp.id);
        match &mut sp.template {
            Template::Sink(s) => sink_values(s, &p, f),
            Template::Emitter(e) => emitter_values(e, &p, f),
            Template::Vortex(v) => vortex_values(v, &p, f),
        }
        if let Some(d) = &mut sp.drain {
            value(d, &format!("spawners[{}].drain", sp.id), f);
        }
    }
    let fl = &mut scene.fields;
    value(&mut fl.flow_scale, "fields.flow_scale", f);
    value(&mut fl.flow_speed, "fields.flow_speed", f);
    value(&mut fl.flow_strength, "fields.flow_strength", f);
    value(&mut fl.drag, "fields.drag", f);
    vec3(&mut fl.gravity, "fields.gravity", f);
    if let Some(fl) = &mut scene.fluid {
        for (key, v) in fl.values_mut() {
            value(v, &format!("fluid.{key}"), f);
        }
    }
    for (path, v) in scene.matter.values_mut() {
        value(v, &path, f);
    }
    let r = &mut scene.render;
    value(&mut r.exposure, "render.exposure", f);
    value(&mut r.bloom_intensity, "render.bloom_intensity", f);
    value(&mut r.bloom_threshold, "render.bloom_threshold", f);
    if let Some(m) = &mut r.background_mix {
        value(&mut m.by, "render.background.by", f);
    }
    let po = &mut scene.post;
    value(&mut po.vignette, "post.vignette", f);
    value(&mut po.chromatic, "post.chromatic", f);
    value(&mut po.grain, "post.grain", f);
    value(&mut po.shake, "post.shake", f);
    if let Some(l) = &mut scene.lattice {
        value(&mut l.spacing, "lattice.spacing", f);
        value(&mut l.intensity, "lattice.intensity", f);
        vec3(&mut l.pos, "lattice.pos", f);
        value(&mut l.size[0], "lattice.size[0]", f);
        value(&mut l.size[1], "lattice.size[1]", f);
        value(&mut l.wave_amplitude, "lattice.wave.amplitude", f);
        value(&mut l.wave_speed, "lattice.wave.speed", f);
        value(&mut l.wavelength, "lattice.wave.wavelength", f);
        value(&mut l.wells, "lattice.wells", f);
        value(&mut l.scroll[0], "lattice.scroll[0]", f);
        value(&mut l.scroll[1], "lattice.scroll[1]", f);
        if let Some(t) = &mut l.terrain {
            for (key, v) in t.values_mut() {
                value(v, &format!("lattice.terrain.{key}"), f);
            }
        }
    }
}

fn emitter_values(e: &mut Emitter, p: &str, f: &mut dyn FnMut(&str, &mut Value)) {
    position(&mut e.pos, &format!("{p}.pos"), f);
    if let Some(b) = &mut e.bursts {
        value(&mut b.count, &format!("{p}.bursts.count"), f);
    }
    match &mut e.direction {
        Direction::Any => {}
        Direction::Towards(a) => anchor(a, &format!("{p}.direction.towards"), f),
        Direction::Angle(v) => value(v, &format!("{p}.direction.angle"), f),
        Direction::Vector(xyz) => vec3(xyz, &format!("{p}.direction"), f),
    }
    number_values(e, p, f);
    for (i, v) in e.speed.iter_mut().enumerate() {
        value(v, &format!("{p}.speed[{i}]"), f);
    }
    for (i, v) in e.life.iter_mut().enumerate() {
        value(v, &format!("{p}.life[{i}]"), f);
    }
    color(&mut e.color, &format!("{p}.color"), f);
    body(&mut e.body, &format!("{p}.body"), f);
}

fn sink_values(s: &mut Sink, p: &str, f: &mut dyn FnMut(&str, &mut Value)) {
    position(&mut s.pos, &format!("{p}.pos"), f);
    number_values(s, p, f);
    if let Some(r) = &mut s.release {
        value(&mut r.when, &format!("{p}.release.when"), f);
        value(&mut r.force, &format!("{p}.release.force"), f);
    }
    body(&mut s.body, &format!("{p}.body"), f);
}

fn vortex_values(v: &mut Vortex, p: &str, f: &mut dyn FnMut(&str, &mut Value)) {
    position(&mut v.pos, &format!("{p}.pos"), f);
    number_values(v, p, f);
    vec3(&mut v.axis, &format!("{p}.axis"), f);
    body(&mut v.body, &format!("{p}.body"), f);
}

/// The value itself, then any values nested inside it.
/// The kind's plain number fields (see kinds.rs), as `{p}.{key}`.
fn number_values<E: Entity>(e: &mut E, p: &str, f: &mut dyn FnMut(&str, &mut Value)) {
    for_each_number_mut(e, &mut |key, v| value(v, &format!("{p}.{key}"), f));
}

fn color(c: &mut Color, p: &str, f: &mut dyn FnMut(&str, &mut Value)) {
    value(&mut c.hue, &format!("{p}.hue"), f);
    value(&mut c.sat, &format!("{p}.sat"), f);
    value(&mut c.value, &format!("{p}.value"), f);
    value(&mut c.intensity, &format!("{p}.intensity"), f);
}

/// An entity's `body:`, if it has one (paths like `sinks[core].body.size`).
fn body(b: &mut Option<Body>, p: &str, f: &mut dyn FnMut(&str, &mut Value)) {
    let Some(b) = b else { return };
    value(&mut b.sides, &format!("{p}.sides"), f);
    value(&mut b.size, &format!("{p}.size"), f);
    value(&mut b.rotation, &format!("{p}.rotation"), f);
    color(&mut b.color, &format!("{p}.color"), f);
    if let Some(t) = &mut b.trunk_color {
        color(t, &format!("{p}.trunk_color"), f);
    }
    if let Some(v) = &mut b.variant {
        value(v, &format!("{p}.variant"), f);
    }
    value(&mut b.morph, &format!("{p}.morph"), f);
    if let Some(v) = &mut b.morph_variant {
        value(v, &format!("{p}.morph_variant"), f);
    }
    value(&mut b.fill, &format!("{p}.fill"), f);
    value(&mut b.shade, &format!("{p}.shade"), f);
    value(&mut b.line_width, &format!("{p}.line_width"), f);
    value(&mut b.wobble, &format!("{p}.wobble"), f);
    value(&mut b.wobble_speed, &format!("{p}.wobble_speed"), f);
}

fn value(v: &mut Value, path: &str, f: &mut dyn FnMut(&str, &mut Value)) {
    f(path, v);
    if let Source::Combine(kind, items) = &mut v.source {
        let name = combine_name(*kind);
        for (i, item) in items.iter_mut().enumerate() {
            value(item, &format!("{path}.{name}[{i}]"), f);
        }
    }
    if let Source::Steps(st) = &mut v.source {
        for (i, item) in st.values.iter_mut().enumerate() {
            value(item, &format!("{path}.steps[{i}]"), f);
        }
    }
    if let Source::Accumulate(a) = &mut v.source {
        value(&mut a.input, &format!("{path}.accumulate"), f);
    }
    for op in &mut v.ops {
        match op {
            Op::Scale(inner) => value(inner, &format!("{path}.scale"), f),
            Op::Offset(inner) => value(inner, &format!("{path}.offset"), f),
            _ => {}
        }
    }
}

pub const AXES: [&str; 3] = ["x", "y", "z"];

fn vec3(xyz: &mut [Value; 3], path: &str, f: &mut dyn FnMut(&str, &mut Value)) {
    for (v, axis) in xyz.iter_mut().zip(AXES) {
        value(v, &format!("{path}.{axis}"), f);
    }
}

fn anchor(a: &mut Anchor, path: &str, f: &mut dyn FnMut(&str, &mut Value)) {
    if let Anchor::Point(xyz) = a {
        vec3(xyz, path, f);
    }
}

fn position(p: &mut Position, path: &str, f: &mut dyn FnMut(&str, &mut Value)) {
    match p {
        Position::Cartesian(xyz) => vec3(xyz, path, f),
        Position::Land { xyz, valley, ground } => {
            let [x, y, z] = xyz;
            value(x, &format!("{path}.{}", if *valley { "valley" } else { "x" }), f);
            value(y, &format!("{path}.y"), f);
            value(z, &format!("{path}.{}", if *ground { "ground" } else { "z" }), f);
        }
        Position::Orbit { around, radius, angle, elevation, axis } => {
            anchor(around, &format!("{path}.around"), f);
            value(radius, &format!("{path}.radius"), f);
            value(angle, &format!("{path}.angle"), f);
            value(elevation, &format!("{path}.elevation"), f);
            vec3(axis, &format!("{path}.axis"), f);
        }
    }
}

pub fn combine_name(c: Combine) -> &'static str {
    match c {
        Combine::Sum => "sum",
        Combine::Mul => "mul",
        Combine::Max => "max",
        Combine::Min => "min",
    }
}

/// The YAML key of an operator.
pub fn op_name(op: &Op) -> &'static str {
    match op {
        Op::Envelope { .. } => "envelope",
        Op::Smooth(_) => "smooth",
        Op::Curve(_) => "curve",
        Op::Range(..) => "range",
        Op::Notes(..) => "notes",
        Op::Scale(_) => "scale",
        Op::Offset(_) => "offset",
        Op::Clamp(..) => "clamp",
        Op::Map { .. } => "map",
        Op::Quantize(_) => "quantize",
        Op::Invert => "invert",
        Op::Below(_) => "below",
        Op::Above(_) => "above",
    }
}

/// The number inside a period (seconds, beats or bars).
pub fn period_mut(p: &mut Period) -> &mut f32 {
    match p {
        Period::Seconds(x) | Period::Beats(x) | Period::Bars(x) => x,
    }
}

/// An operator's numeric arguments, each with its path suffix
/// (e.g. `range[1]`). Scale/offset take a `Value` (see `for_each_value`).
pub fn op_args(op: &mut Op) -> Vec<(String, &mut f32)> {
    match op {
        Op::Envelope { attack, release } => {
            vec![("envelope.attack".into(), attack), ("envelope.release".into(), release)]
        }
        Op::Smooth(x) => vec![("smooth".into(), x)],
        Op::Curve(x) => vec![("curve".into(), x)],
        Op::Range(lo, hi) => vec![("range[0]".into(), lo), ("range[1]".into(), hi)],
        Op::Notes(lo, hi) => vec![("notes[0]".into(), lo), ("notes[1]".into(), hi)],
        Op::Clamp(lo, hi) => vec![("clamp[0]".into(), lo), ("clamp[1]".into(), hi)],
        Op::Map { keys, default } => {
            let mut args: Vec<(String, &mut f32)> = keys.iter_mut().map(|(k, x)| (format!("map.{k}"), x)).collect();
            if let Some(d) = default {
                args.push(("map.default".into(), d));
            }
            args
        }
        Op::Quantize(p) => vec![("quantize".into(), period_mut(p))],
        Op::Below(x) => vec![("below".into(), x)],
        Op::Above(x) => vec![("above".into(), x)],
        Op::Scale(_) | Op::Offset(_) | Op::Invert => Vec::new(),
    }
}

/// Numeric arguments of a value: its constant (empty suffix), LFO period
/// and phase, then every operator's arguments.
pub fn value_args(v: &mut Value) -> Vec<(String, &mut f32)> {
    let mut args = match &mut v.source {
        Source::Const(c) => vec![(String::new(), c)],
        Source::Lfo { period, phase, .. } => vec![("lfo.period".into(), period_mut(period)), ("lfo.phase".into(), phase)],
        _ => Vec::new(),
    };
    for op in &mut v.ops {
        args.extend(op_args(op));
    }
    args
}

/// Run `f` on the value at `path` (exact match). None if there is none.
pub fn with_value<R>(scene: &mut Scene, path: &str, f: impl FnOnce(&mut Value) -> R) -> Option<R> {
    let mut f = Some(f);
    let mut out = None;
    for_each_value(scene, &mut |p, v| {
        if p == path
            && let Some(f) = f.take()
        {
            out = Some(f(v));
        }
    });
    out
}

/// Set one number by path: a constant (`render.exposure`) or an argument of
/// a binding (`emitters[bass].rate.range[1]`).
pub fn set_number(scene: &mut Scene, path: &str, x: f32) -> Result<(), String> {
    // The value is the longest value path that `path` starts with.
    let mut best = String::new();
    for_each_value(scene, &mut |p, _| {
        let prefix = path == p || path.strip_prefix(p).is_some_and(|rest| rest.starts_with('.'));
        if prefix && p.len() > best.len() {
            best = p.to_string();
        }
    });
    if best.is_empty() {
        return Err(format!("{path}: no such value"));
    }
    let suffix = path[best.len()..].trim_start_matches('.').to_string();
    with_value(scene, &best, |v| match value_args(v).into_iter().find(|(s, _)| *s == suffix) {
        Some((_, slot)) => {
            *slot = x;
            Ok(())
        }
        None if suffix.is_empty() => Err(format!("{path} is a binding, not a constant")),
        None => Err(format!("{path}: no such argument")),
    })
    .unwrap_or_else(|| Err(format!("{path}: no such value")))
}

/// Constant -> binding: `{ from: signal, range: [c, c] }` (same output, now
/// ready to be widened). Bindings are left alone.
pub fn to_binding(v: &mut Value, signal: &str) {
    if let Source::Const(c) = v.source {
        v.source = Source::Signal(signal.to_string());
        v.ops = vec![Op::Range(c, c)];
        v.state = vec![OpState::default()];
    }
}

/// Binding -> constant: freeze its current (last evaluated) number.
pub fn to_constant(v: &mut Value) {
    v.source = Source::Const(v.last);
    v.ops.clear();
    v.state.clear();
}

/// Forget every smoother's and envelope's memory, as if the scene had just
/// been loaded from its file (used to replay the song from the start).
pub fn clear_state(scene: &mut Scene) {
    for_each_value(scene, &mut |_, v| v.state = vec![OpState::default(); v.ops.len()]);
}

/// Give every value one state slot per operator (after ops were added or
/// removed); existing slots keep their memory.
pub fn fit_state(scene: &mut Scene) {
    for_each_value(scene, &mut |_, v| v.state.resize(v.ops.len(), OpState::default()));
}

/// Dirty-path entry: where an edited value came from in the YAML file.
#[derive(Debug, Clone, PartialEq)]
pub struct EditOrigin {
    /// The parser's index path, e.g. `emitters[0].rate` (empty for colours
    /// and other non-`Value` fields).
    pub yaml_path: String,
    /// 1-based line of the value's YAML node (0 if unknown).
    pub line: usize,
}
