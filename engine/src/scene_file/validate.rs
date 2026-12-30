//! Reference checks (signals, voices, entities) and dependency order.

use std::collections::{HashMap, HashSet};

use super::error::{SceneError, SceneErrors};
use super::kinds::*;
use super::model::*;
use crate::analysis::Manifest;
use crate::scene::{MAX_EMITTERS, MAX_SINKS, MAX_SPAWNERS, MAX_VORTICES};

/// The names a scene may refer to (from an analysis manifest, plus extras).
#[derive(Debug, Clone, Default)]
pub struct Names {
    pub signals: HashSet<String>,
    pub voices: HashSet<String>,
    /// Every voice of the bundle as (id, friendly label), in manifest order.
    /// WHY: the cards' "Reacts to" / "Appears on" lists come from here, so
    /// a bundle without stems (or MIDI-only) offers only what it really has.
    pub sounds: Vec<(String, String)>,
    /// Song tempo and bar length (0 = unknown: 120 bpm, 4 beats), used to
    /// compare periods in different units (e.g. `lead: 8s` vs `life: 2bars`).
    pub bpm: f64,
    pub beats_per_bar: f64,
    /// No track is open yet: accept every signal and voice name (they all
    /// read as silence), so any scene can be shown while waiting for one.
    pub any_name: bool,
}

impl Names {
    pub fn from_manifest(m: &Manifest) -> Names {
        let mut n = Names::default();
        n.signals.extend(m.signals.iter().map(|s| s.name.clone()));
        n.voices.extend(m.voices.iter().map(|v| v.id.clone()));
        n.voices.extend(m.events.keys().cloned());
        n.bpm = m.bpm();
        n.beats_per_bar = super::grid::Grid::from_manifest(m).beats_per_bar() as f64;
        n.any_name = m.no_track;
        n.sounds = m.voices.iter().map(|v| (v.id.clone(), crate::inspector_words::voice_label(v))).collect();
        // Event voices the `voices` list forgot, in a stable order.
        let mut extra: Vec<&String> = m.events.keys().filter(|k| !m.voices.iter().any(|v| &v.id == *k)).collect();
        extra.sort();
        n.sounds.extend(extra.into_iter().map(|k| (k.clone(), crate::inspector_words::friendly(k))));
        n
    }

    pub fn has_signal(&self, name: &str) -> bool {
        self.any_name || self.signals.contains(name)
    }

    pub fn has_voice(&self, name: &str) -> bool {
        self.any_name || self.voices.contains(name)
    }
}

/// Which entity list an entity lives in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EntityRef {
    Emitter(usize),
    Sink(usize),
    Vortex(usize),
}

/// Evaluation order worked out by `validate`.
#[derive(Debug, Clone, Default)]
pub struct Plan {
    /// Indices into `scene.signals`, dependencies first.
    pub signal_order: Vec<usize>,
    /// Entities, `around` targets first.
    pub entity_order: Vec<EntityRef>,
    pub entity_ids: HashMap<String, EntityRef>,
}

pub fn validate(scene: &Scene, names: &Names) -> Result<Plan, SceneErrors> {
    let mut errs = Vec::new();
    let err = |errs: &mut Vec<SceneError>, line, path: &str, msg: String| {
        errs.push(SceneError::new(&scene.file, line, path, msg));
    };

    // How many of each thing fit (the GPU has room for only so many). Checked
    // here, not only when reading the file, so Add and Duplicate in the app
    // can't go past them either.
    let limits = [
        ("emitters", scene.emitters.len(), MAX_EMITTERS, scene.emitters.get(MAX_EMITTERS).map(|e| pos_line(&e.pos))),
        ("sinks", scene.sinks.len(), MAX_SINKS, scene.sinks.get(MAX_SINKS).map(|e| pos_line(&e.pos))),
        ("vortices", scene.vortices.len(), MAX_VORTICES, scene.vortices.get(MAX_VORTICES).map(|e| pos_line(&e.pos))),
        ("spawners", scene.spawners.len(), MAX_SPAWNERS, scene.spawners.get(MAX_SPAWNERS).map(|s| s.line)),
        ("fractal", scene.fractals.len(), crate::fractal::MAX_FRACTALS, None),
    ];
    for (list, count, max, line) in limits {
        if count > max {
            err(&mut errs, line.unwrap_or(0), list, format!("at most {max} allowed in v1, found {count}"));
        }
    }

    // Entity ids must be unique across all three lists.
    let mut entity_ids = HashMap::new();
    let mut entities: Vec<(EntityRef, &str, &Position)> = Vec::new();
    entities.extend(scene.emitters.iter().enumerate().map(|(i, e)| (EntityRef::Emitter(i), e.id.as_str(), &e.pos)));
    entities.extend(scene.sinks.iter().enumerate().map(|(i, e)| (EntityRef::Sink(i), e.id.as_str(), &e.pos)));
    entities.extend(scene.vortices.iter().enumerate().map(|(i, e)| (EntityRef::Vortex(i), e.id.as_str(), &e.pos)));
    for (r, id, pos) in &entities {
        // WHY: save-back finds things by paths like `sinks[well].radius`,
        // so a `.`, `[` or `]` in an id would break saving.
        if !id_ok(id) {
            let list = match r {
                EntityRef::Emitter(i) => format!("emitters[{i}].id"),
                EntityRef::Sink(i) => format!("sinks[{i}].id"),
                EntityRef::Vortex(i) => format!("vortices[{i}].id"),
            };
            err(&mut errs, pos_line(pos), &list, format!("bad id \"{id}\": use only letters, digits, `_` and `-`"));
        }
        if entity_ids.insert(id.to_string(), *r).is_some() {
            err(&mut errs, pos_line(pos), "", format!("duplicate entity id \"{id}\""));
        }
    }

    // Every value: signals and voices must exist.
    let scene_signals: HashSet<&str> = scene.signals.iter().map(|(n, _)| n.as_str()).collect();
    // `{ from: mass }` also works on fixed sinks (their own mass), so note
    // which values belong to one (by address: a value lives in one place).
    let mut in_sink: HashSet<*const Value> = HashSet::new();
    for k in &scene.sinks {
        sink_values(k, &mut |v, _| walk(v, &mut |w| _ = in_sink.insert(w as *const Value)));
    }
    let check = |v: &Value, in_burst: bool, in_template: bool, errs: &mut Vec<SceneError>| {
        walk(v, &mut |v| {
            let bad = match &v.source {
                Source::Signal(s) if s == "mass" => (!in_template && !in_sink.contains(&(v as *const Value)))
                    .then(|| "`mass` only works inside spawners[].template or on a sink (else use `mass: <sink-id>`)".to_string()),
                Source::Mass(id) if !matches!(entity_ids.get(id), Some(EntityRef::Sink(_))) => {
                    Some(format!("`mass: {id}`: no fixed sink with that id"))
                }
                Source::Signal(s) if INSTANCE_SOURCES.contains(&s.as_str()) => (!in_template).then(|| {
                    format!("`{s}` only works inside spawners[].template (age, age_s, arrival, to_event, strength, seed, seed2)")
                }),
                Source::Signal(s)
                    if !scene_signals.contains(s.as_str())
                        && !names.has_signal(s)
                        && !FOCUS_SOURCES.contains(&s.as_str()) =>
                {
                    Some(format!("unknown signal \"{s}\""))
                }
                Source::Hits(s) | Source::Pitch(s) | Source::Note(s) if !names.has_voice(s) => Some(format!("unknown voice \"{s}\"")),
                Source::Steps(st) => match &st.on {
                    SpawnOn::Voice(s) if !names.has_voice(s) => Some(format!("steps: unknown voice \"{s}\" in `on`")),
                    SpawnOn::Signal(s) => Some(format!("steps: `on: {s}` (a signal) only works on spawners")),
                    _ if st.values.is_empty() => Some("steps: needs at least one value".into()),
                    _ => None,
                },
                Source::Accumulate(a) => acc_problem(&a.input, names),
                Source::Velocity if !in_burst => Some("`velocity` only works inside bursts.count".into()),
                Source::Section | Source::Orientation if !matches!(v.ops.first(), Some(Op::Map { .. })) => {
                    Some("`section`/`orientation` are labels: follow with `map`".into())
                }
                _ => None,
            };
            if let Some(msg) = bad {
                err(errs, v.line, &v.path, msg);
            }
        });
    };
    for_each_value(scene, &mut |v, in_burst| check(v, in_burst, false, &mut errs));
    // Spawners: their templates may use the per-instance sources.
    let mut spawner_ids = HashSet::new();
    for sp in &scene.spawners {
        let path = format!("spawners.{}", sp.id);
        if !id_ok(&sp.id) {
            err(&mut errs, sp.line, &format!("{path}.id"), format!("bad id \"{}\": use only letters, digits, `_` and `-`", sp.id));
        }
        if !spawner_ids.insert(sp.id.as_str()) || entity_ids.contains_key(&sp.id) {
            err(&mut errs, sp.line, &path, format!("duplicate id \"{}\"", sp.id));
        }
        // An instance created `lead` early must still be alive on its event.
        if in_beats(sp.lead, names) > in_beats(sp.life, names) + 1e-6 {
            err(
                &mut errs,
                sp.line,
                &format!("{path}.lead"),
                format!("`lead` ({}) is longer than `life` ({}): the instance would die before its event; make `life` longer", period_text(sp.lead), period_text(sp.life)),
            );
        }
        if let SpawnOn::Voice(voice) = &sp.on
            && !names.has_voice(voice)
        {
            err(&mut errs, sp.line, &format!("{path}.on"), format!("unknown voice \"{voice}\""));
        }
        if let SpawnOn::Signal(s) = &sp.on
            && !names.has_signal(s)
        {
            err(&mut errs, sp.line, &format!("{path}.on"), format!("unknown signal \"{s}\""));
        }
        if let Template::Emitter(e) = &sp.template
            && let Some(b) = &e.bursts
            && !names.has_voice(&b.on)
        {
            err(&mut errs, b.count.line, &format!("{path}.bursts.on"), format!("unknown voice \"{}\"", b.on));
        }
        template_values(&sp.template, &mut |v, in_burst| check(v, in_burst, true, &mut errs));
    }
    for e in &scene.emitters {
        if let Some(b) = &e.bursts
            && !names.has_voice(&b.on)
        {
            err(&mut errs, b.count.line, "bursts.on", format!("{}: unknown voice \"{}\"", e.id, b.on));
        }
    }

    // Entity references (`around`, `towards`, camera target).
    let check_anchor = |a: &Anchor, line: usize, path: &str, errs: &mut Vec<SceneError>| {
        if let Anchor::Entity(id) = a
            && !entity_ids.contains_key(id)
        {
            err(errs, line, path, format!("unknown entity \"{id}\""));
        }
    };
    for (_, id, pos) in &entities {
        if let Position::Orbit { around, .. } = pos {
            check_anchor(around, pos_line(pos), &format!("{id}.pos.around"), &mut errs);
        }
    }
    for e in &scene.emitters {
        if let Direction::Towards(a) = &e.direction {
            check_anchor(a, pos_line(&e.pos), &format!("{}.direction.towards", e.id), &mut errs);
        }
    }
    for sp in &scene.spawners {
        let (pos, dir) = match &sp.template {
            Template::Sink(k) => (&k.pos, None),
            Template::Emitter(e) => (&e.pos, Some(&e.direction)),
            Template::Vortex(v) => (&v.pos, None),
        };
        if let Position::Orbit { around, .. } = pos {
            check_anchor(around, pos_line(pos), &format!("spawners.{}.pos.around", sp.id), &mut errs);
        }
        if let Some(Direction::Towards(a)) = dir {
            check_anchor(a, pos_line(pos), &format!("spawners.{}.direction.towards", sp.id), &mut errs);
        }
    }
    if let Position::Orbit { around, .. } = &scene.camera.pos {
        check_anchor(around, pos_line(&scene.camera.pos), "camera.pos.around", &mut errs);
    }
    check_anchor(&scene.camera.target, scene.camera.fov.line, "camera.target", &mut errs);
    // `camera.moves` names voices: `bass stereo`, `spin: { on: [drums] }`.
    if let Some(m) = &scene.camera.moves {
        let line = m.tilt.line;
        if let Some(v) = m.steer_by.as_ref().filter(|v| *v != "mix" && !names.has_voice(v)) {
            err(&mut errs, line, "camera.moves.steer_by", format!("unknown voice \"{v}\""));
        }
        if let Some(v) = m.spin.as_ref().and_then(|s| s.voice.as_ref()).filter(|v| !names.has_voice(v)) {
            err(&mut errs, line, "camera.moves.spin.on", format!("unknown voice \"{v}\""));
        }
    }
    if !errs.is_empty() {
        return Err(SceneErrors(errs));
    }

    // Dependency order: scene signals by the signals they read...
    let sig_deps: Vec<(String, usize, Vec<String>)> = scene
        .signals
        .iter()
        .map(|(n, v)| {
            let mut deps = Vec::new();
            walk(v, &mut |v| {
                if let Source::Signal(s) = &v.source
                    && scene_signals.contains(s.as_str())
                {
                    deps.push(s.clone());
                }
            });
            (n.clone(), v.line, deps)
        })
        .collect();
    let signal_order = topo_sort(&sig_deps).map_err(|(i, cycle)| {
        SceneErrors(vec![SceneError::new(&scene.file, sig_deps[i].1, "signals", format!("cycle: {cycle}"))])
    })?;

    // ...and entities by what they orbit `around`.
    let ent_deps: Vec<(String, usize, Vec<String>)> = entities
        .iter()
        .map(|(_, id, pos)| {
            let deps = match pos {
                Position::Orbit { around: Anchor::Entity(t), .. } => vec![t.clone()],
                _ => Vec::new(),
            };
            (id.to_string(), pos_line(pos), deps)
        })
        .collect();
    let order = topo_sort(&ent_deps).map_err(|(i, cycle)| {
        SceneErrors(vec![SceneError::new(&scene.file, ent_deps[i].1, "pos.around", format!("cycle: {cycle}"))])
    })?;
    let entity_order = order.into_iter().map(|i| entities[i].0).collect();
    Ok(Plan { signal_order, entity_order, entity_ids })
}

/// Visit a value and every value nested inside it (combine items, scale/offset).
/// Ids may only use `A-Z a-z 0-9 _ -` (and can't be empty).
/// A period's length in beats (at the song's average tempo).
fn in_beats(p: Period, names: &Names) -> f64 {
    let bpm = if names.bpm > 0.0 { names.bpm } else { 120.0 };
    let bar = if names.beats_per_bar > 0.0 { names.beats_per_bar } else { 4.0 };
    match p {
        Period::Seconds(s) => s as f64 * bpm / 60.0,
        Period::Beats(n) => n as f64,
        Period::Bars(n) => n as f64 * bar,
    }
}

/// A period as written in the scene file (`2s`, `1beat`, `7bars`).
fn period_text(p: Period) -> String {
    match p {
        Period::Seconds(n) => format!("{n}s"),
        Period::Beats(n) => format!("{n}beat{}", if n == 1.0 { "" } else { "s" }),
        Period::Bars(n) => format!("{n}bar{}", if n == 1.0 { "" } else { "s" }),
    }
}

/// What an `accumulate` input may not use. WHY: its running total is worked
/// out once, ahead of time, from the analysis alone, so it can't read
/// anything that only exists while the scene runs (scene signals, focus,
/// instance values, masses, held notes) or another accumulate.
fn acc_problem(input: &Value, names: &Names) -> Option<String> {
    let mut bad = None;
    walk(input, &mut |w| {
        let why = match &w.source {
            Source::Signal(s) if !names.has_signal(s) => Some(format!("\"{s}\" (only analysis signals)")),
            Source::Mass(_) => Some("mass".into()),
            Source::Velocity => Some("velocity".into()),
            Source::Pitch(_) | Source::Note(_) => Some("pitch/note".into()),
            Source::Accumulate(_) => Some("another accumulate".into()),
            _ => None,
        };
        if bad.is_none() {
            bad = why;
        }
    });
    bad.map(|b| format!("accumulate can't use {b}: its input is precomputed from the analysis"))
}

pub fn id_ok(id: &str) -> bool {
    !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

pub fn walk(v: &Value, f: &mut dyn FnMut(&Value)) {
    f(v);
    if let Source::Combine(_, items) = &v.source {
        items.iter().for_each(|i| walk(i, f));
    }
    if let Source::Steps(st) = &v.source {
        st.values.iter().for_each(|i| walk(i, f));
    }
    if let Source::Accumulate(a) = &v.source {
        walk(&a.input, f);
    }
    for op in &v.ops {
        if let Op::Scale(x) | Op::Offset(x) = op {
            walk(x, f);
        }
    }
}

/// Visit every value of a spawner template; the flag is true for `bursts.count`.
pub fn template_values(t: &Template, f: &mut dyn FnMut(&Value, bool)) {
    match t {
        Template::Emitter(e) => emitter_values(e, f),
        Template::Sink(k) => sink_values(k, f),
        Template::Vortex(v) => vortex_values(v, f),
    }
}

fn pos_values(p: &Position, f: &mut dyn FnMut(&Value, bool)) {
    match p {
        Position::Cartesian(xyz) | Position::Land { xyz, .. } => xyz.iter().for_each(|v| f(v, false)),
        Position::Orbit { around, radius, angle, elevation, axis } => {
            if let Anchor::Point(xyz) = around {
                xyz.iter().for_each(|v| f(v, false));
            }
            [radius, angle, elevation].into_iter().chain(axis).for_each(|v| f(v, false));
        }
    }
}

fn body_values(b: &Option<Body>, f: &mut dyn FnMut(&Value, bool)) {
    if let Some(b) = b {
        let c = &b.color;
        [&b.sides, &b.size, &b.rotation, &c.hue, &c.sat, &c.value, &c.intensity]
            .into_iter()
            .chain([&b.fill, &b.shade, &b.line_width, &b.wobble, &b.wobble_speed, &b.morph])
            .chain(b.variant.iter().chain(&b.morph_variant))
            .chain(b.trunk_color.iter().flat_map(|t| [&t.hue, &t.sat, &t.value, &t.intensity]))
            .for_each(|v| f(v, false));
    }
}

fn emitter_values(e: &Emitter, f: &mut dyn FnMut(&Value, bool)) {
    pos_values(&e.pos, f);
    body_values(&e.body, f);
    if let Some(b) = &e.bursts {
        f(&b.count, true);
    }
    match &e.direction {
        Direction::Angle(v) => f(v, false),
        Direction::Vector(xyz) | Direction::Towards(Anchor::Point(xyz)) => xyz.iter().for_each(|v| f(v, false)),
        _ => {}
    }
    let c = &e.color;
    numbers(e)
        .chain([&c.hue, &c.sat, &c.value, &c.intensity])
        .chain(&e.speed)
        .chain(&e.life)
        .for_each(|v| f(v, false));
}

fn sink_values(k: &Sink, f: &mut dyn FnMut(&Value, bool)) {
    pos_values(&k.pos, f);
    body_values(&k.body, f);
    numbers(k).for_each(|v| f(v, false));
    if let Some(r) = &k.release {
        f(&r.when, false);
        f(&r.force, false);
    }
}

fn vortex_values(v: &Vortex, f: &mut dyn FnMut(&Value, bool)) {
    pos_values(&v.pos, f);
    body_values(&v.body, f);
    numbers(v).chain(&v.axis).for_each(|x| f(x, false));
}

/// Visit every top-level value in the scene (not spawner templates); the
/// flag is true for `bursts.count`.
fn for_each_value(s: &Scene, f: &mut dyn FnMut(&Value, bool)) {
    s.signals.iter().for_each(|(_, v)| f(v, false));
    s.emitters.iter().for_each(|e| emitter_values(e, f));
    s.sinks.iter().for_each(|k| sink_values(k, f));
    s.vortices.iter().for_each(|v| vortex_values(v, f));
    let pos = pos_values;
    let c = &s.camera;
    pos(&c.pos, f);
    if let Anchor::Point(xyz) = &c.target {
        xyz.iter().for_each(|v| f(v, false));
    }
    if let Some(fo) = &c.follow {
        [&fo.amount, &fo.zoom[0], &fo.zoom[1], &fo.smooth].into_iter().for_each(|v| f(v, false));
    }
    if let Some(m) = &c.moves {
        [&m.tilt, &m.swing, &m.roll, &m.shift].into_iter().for_each(|v| f(v, false));
    }
    let (fl, r, p) = (&s.fields, &s.render, &s.post);
    [&c.fov, &c.roll, &s.depth.fog_density, &fl.flow_scale, &fl.flow_speed, &fl.flow_strength, &fl.drag]
        .into_iter()
        .chain(&fl.gravity)
        .chain(r.background_mix.iter().chain(&s.depth.fog_mix).map(|m| &m.by))
        .chain([&r.exposure, &r.bloom_intensity, &r.bloom_threshold, &p.vignette, &p.chromatic, &p.grain, &p.shake])
        .for_each(|v| f(v, false));
    if let Some(l) = &s.lattice {
        [&l.spacing, &l.intensity, &l.wave_amplitude, &l.wave_speed, &l.wavelength, &l.wells]
            .into_iter()
            .chain(&l.pos)
            .chain(&l.size)
            .chain(&l.scroll)
            .for_each(|v| f(v, false));
        if let Some(t) = &l.terrain {
            let mut t = t.clone(); // `values_mut` wants `&mut`; checked once per load
            t.values_mut().iter().for_each(|(_, v)| f(v, false));
        }
    }
    s.container.clone().values_mut().iter().for_each(|(_, v)| f(v, false));
    for fr in &s.fractals {
        fr.clone().values_mut().iter().for_each(|(_, v)| f(v, false));
    }
    // `values_mut` wants `&mut`; this runs once per load.
    if let Some(fl) = &s.fluid {
        fl.clone().values_mut().iter().for_each(|(_, v)| f(v, false));
    }
    s.matter.clone().values_mut().iter().for_each(|(_, v)| f(v, false));
    // A white hole's `drain` (an `accumulate`, so its input is checked too).
    s.spawners.iter().filter_map(|sp| sp.drain.as_ref()).for_each(|v| f(v, false));
}

fn pos_line(p: &Position) -> usize {
    match p {
        Position::Cartesian(xyz) | Position::Land { xyz, .. } => xyz[0].line,
        Position::Orbit { radius, angle, .. } => radius.line.max(angle.line),
    }
}

/// Order `(name, line, deps)` so dependencies come first (Kahn-style DFS).
/// On a cycle returns the index of a node in it and a "a -> b -> a" description.
fn topo_sort(nodes: &[(String, usize, Vec<String>)]) -> Result<Vec<usize>, (usize, String)> {
    let index: HashMap<&str, usize> = nodes.iter().enumerate().map(|(i, n)| (n.0.as_str(), i)).collect();
    // 0 = unvisited, 1 = on the current path, 2 = done.
    let mut mark = vec![0u8; nodes.len()];
    let mut order = Vec::new();
    fn visit(
        i: usize,
        nodes: &[(String, usize, Vec<String>)],
        index: &HashMap<&str, usize>,
        mark: &mut [u8],
        order: &mut Vec<usize>,
        path: &mut Vec<usize>,
    ) -> Result<(), (usize, String)> {
        if mark[i] == 2 {
            return Ok(());
        }
        if mark[i] == 1 {
            let start = path.iter().position(|&p| p == i).unwrap_or(0);
            let mut names: Vec<&str> = path[start..].iter().map(|&p| nodes[p].0.as_str()).collect();
            names.push(&nodes[i].0);
            return Err((i, names.join(" -> ")));
        }
        mark[i] = 1;
        path.push(i);
        for d in &nodes[i].2 {
            if let Some(&j) = index.get(d.as_str()) {
                visit(j, nodes, index, mark, order, path)?;
            }
        }
        path.pop();
        mark[i] = 2;
        order.push(i);
        Ok(())
    }
    for i in 0..nodes.len() {
        visit(i, nodes, &index, &mut mark, &mut order, &mut Vec::new())?;
    }
    Ok(order)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene_file::parse_scene;

    #[test]
    fn bad_id_names_file_line_and_field() {
        let text = "sinks:\n  - id: my.well\n    pos: [0, 0, 0]\n    strength: 1\n    radius: 0.3\n";
        let (scene, _) = parse_scene(text, "scene.yaml").unwrap();
        let e = validate(&scene, &Names::default()).unwrap_err().to_string();
        assert!(e.contains("scene.yaml:") && e.contains("sinks[0].id") && e.contains("bad id \"my.well\""), "{e}");
        assert!(id_ok("well_2-b") && !id_ok("a[0]") && !id_ok(""));
    }
}
