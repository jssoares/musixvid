//! "+ Add", duplicate and remove: build the new YAML (from the kind's
//! descriptor, see scene_file/kinds.rs) and record the list edit.

// `use super::*` pulls in what cards/mod.rs imports and defines (Thing,
// Scene, Inspector, ...), so this file need not repeat the list.
use super::*;
/// The YAML of a new spawner (`kind`: spawn-well, spawn-spark, spawn-swirl).
pub(super) fn spawner_template(kind: &str, id: &str, on: &str, at: [f32; 3]) -> String {
    let pos = format!("[{{ from: seed, range: [{:.2}, {:.2}] }}, {:.2}, {:.2}]", at[0] - 0.6, at[0] + 0.6, at[1], at[2]);
    let (rule, make, body) = match kind {
        "spawn-well" => (
            "threshold: 0.3\n  cooldown: 1beat\n  max: 4\n  life: 4bars",
            "sink",
            "strength: 1.5\n    radius: 0.4\n    body: { shape: blob, size: 0.1, color: { hue: 0.6, sat: 0.4, value: 1.0, intensity: 1.5 } }",
        ),
        "spawn-spark" => (
            "threshold: 0.3\n  cooldown: 1beat\n  max: 8\n  life: 1beat",
            "emitter",
            "rate: 400\n    spread: 360\n    speed: [0.2, 0.6]\n    life: [0.5, 1.5]\n    size: 2.0\n    color: { hue: 0.08, sat: 0.7, value: 1.0, intensity: 1.5 }",
        ),
        // The time-reverse of a well: holds a store of matter, sprays it
        // out (faster when the music is busy) while it wanders, shrinks and
        // dims as it empties, then closes.
        "spawn-white" => (
            "threshold: 0.3\n  cooldown: 4bars\n  max: 3\n  life: 64bars\n  store: 16\n  drain: { sum: [0.3, { from: level }] }\n  wander: 0.12\n  reach: 1.2",
            "emitter",
            "rate: { mul: [{ from: store, curve: 0.5 }, { from: level, range: [150, 900] }] }\n    spread: 360\n    speed: [0.05, 0.2]\n    life: [6, 10]\n    size: 1.5\n    spike: { from: store, curve: 0.7, range: [0, 0.7] }\n    push: { from: store, curve: 0.7, range: [0, 0.9] }\n    color: { hue: 0.6, sat: 0.1, value: 1.0, intensity: { from: store, range: [0.2, 1.2] } }",
        ),
        _ => ("threshold: 0.3\n  cooldown: 1bar\n  max: 3\n  life: 2bars", "vortex", "strength: 2.0\n    radius: 0.5"),
    };
    format!("- id: {id}\n  on: {on}\n  {rule}\n  make: {make}\n  template:\n    pos: {pos}\n    {body}\n")
}

/// What a new thing's YAML looks like (the musician never sees this).
pub(super) fn template(kind: &str, id: &str, at: [f32; 3]) -> String {
    match kinds::by_list(kind) {
        Some(k) => kinds::add_yaml(k, id, at),
        None => "lattice:\n  spacing: 0.12\n  color: \"#4a78d0\"\n  intensity: 0.4\n  wells: 0.3\n".to_string(),
    }
}

/// Parse a template into a one-thing scene.
pub(super) fn parse_template(kind: &str, yaml: &str) -> Option<Scene> {
    let text = if kind == "lattice" { yaml.to_string() } else { format!("{kind}:\n{}", yaml.lines().map(|l| format!("  {l}\n")).collect::<String>()) };
    parse_scene(&text, "new").ok().map(|(s, _)| s)
}

/// An id not used yet: `well`, `well-2`, `well-3`, ...
pub(super) fn fresh_id(scene: &Scene, stem: &str) -> String {
    let used = |id: &str| kinds::all_ids(scene).any(|used| used == id);
    (1..).map(|n| if n == 1 { stem.to_string() } else { format!("{stem}-{n}") }).find(|id| !used(id)).unwrap_or_default()
}

/// When the list a new thing of `kind` would go into is already full,
/// a short hint saying so (for the disabled Add / Duplicate button).
/// `kind` is a list name ("sinks", ...) or an Add menu kind ("spawn-well").
pub(super) fn full_hint(scene: &Scene, kind: &str) -> Option<String> {
    use crate::scene::{MAX_EMITTERS, MAX_SINKS, MAX_SPAWNERS, MAX_VORTICES};
    let (count, max, words) = match kind {
        "sinks" => (scene.sinks.len(), MAX_SINKS, "wells"),
        "emitters" => (scene.emitters.len(), MAX_EMITTERS, "emitters"),
        "vortices" => (scene.vortices.len(), MAX_VORTICES, "swirls"),
        k if k == "spawners" || k.starts_with("spawn-") => (scene.spawners.len(), MAX_SPAWNERS, "things that appear on a sound"),
        _ => return None,
    };
    (count >= max).then(|| format!("Full: a scene can have at most {max} {words}. Remove one first."))
}

/// Add a new thing of `kind` near `centre`; returns it so its card opens.
pub(super) fn add(scene: &mut Scene, insp: &mut Inspector, kind: &str, centre: [f32; 3], voices: &[String]) -> Option<Thing> {
    // The button is disabled when full; this is just a safety net.
    if full_hint(scene, kind).is_some() {
        return None;
    }
    if kind.starts_with("spawn-") {
        // Prefer the stem that suits the thing, else whatever the song has.
        let want = match kind {
            "spawn-well" => "bass",
            "spawn-spark" => "drums",
            "spawn-white" => "other",
            _ => "other",
        };
        let on = if voices.iter().any(|v| v == want) { want } else { voices.first().map_or("beat", |v| v.as_str()) };
        let id = fresh_id(scene, kind.trim_start_matches("spawn-"));
        let yaml = spawner_template(kind, &id, on, centre);
        let new = parse_template("spawners", &yaml)?;
        scene.spawners.extend(new.spawners);
        insp.mark_list(ListEdit::Add { list: "spawners".into(), yaml });
        return Some(Thing::Spawner(scene.spawners.len() - 1));
    }
    let stem = kinds::by_list(kind).map_or("grid", |k| k.stem);
    let id = fresh_id(scene, stem);
    let yaml = template(kind, &id, centre);
    let new = parse_template(kind, &yaml)?;
    let thing = match kind {
        "sinks" => {
            scene.sinks.extend(new.sinks);
            Thing::Well(scene.sinks.len() - 1)
        }
        "emitters" => {
            scene.emitters.extend(new.emitters);
            Thing::Emitter(scene.emitters.len() - 1)
        }
        "vortices" => {
            scene.vortices.extend(new.vortices);
            Thing::Swirl(scene.vortices.len() - 1)
        }
        _ => {
            scene.lattice = new.lattice;
            Thing::Grid
        }
    };
    insp.mark_list(ListEdit::Add { list: kind.to_string(), yaml });
    Some(thing)
}

/// The list a thing lives in, and its id.
pub(super) fn list_and_id(scene: &Scene, t: Thing) -> Option<(&'static str, String)> {
    Some(match t {
        Thing::Well(i) => ("sinks", scene.sinks.get(i)?.id.clone()),
        Thing::Emitter(i) => ("emitters", scene.emitters.get(i)?.id.clone()),
        Thing::Swirl(i) => ("vortices", scene.vortices.get(i)?.id.clone()),
        Thing::Spawner(i) => ("spawners", scene.spawners.get(i)?.id.clone()),
        Thing::Grid | Thing::Scene | Thing::Camera | Thing::Terrain | Thing::Haze | Thing::Fractal => ("lattice", String::new()),
    })
}

/// Copy a thing (slightly to the side so both are visible).
pub(super) fn duplicate(scene: &mut Scene, insp: &mut Inspector, t: Thing) -> Option<Thing> {
    let (list, from) = list_and_id(scene, t)?;
    if full_hint(scene, list).is_some() {
        return None;
    }
    let id = fresh_id(scene, &from);
    let thing = match t {
        Thing::Well(i) => {
            let mut c = scene.sinks[i].clone();
            c.id = id.clone();
            scene.sinks.push(c);
            Thing::Well(scene.sinks.len() - 1)
        }
        Thing::Emitter(i) => {
            let mut c = scene.emitters[i].clone();
            c.id = id.clone();
            scene.emitters.push(c);
            Thing::Emitter(scene.emitters.len() - 1)
        }
        Thing::Swirl(i) => {
            let mut c = scene.vortices[i].clone();
            c.id = id.clone();
            scene.vortices.push(c);
            Thing::Swirl(scene.vortices.len() - 1)
        }
        Thing::Spawner(i) => {
            let mut c = scene.spawners[i].clone();
            c.id = id.clone();
            scene.spawners.push(c);
            Thing::Spawner(scene.spawners.len() - 1)
        }
        Thing::Grid | Thing::Scene | Thing::Camera | Thing::Terrain | Thing::Haze | Thing::Fractal => return None,
    };
    insp.mark_list(ListEdit::Duplicate { list: list.to_string(), from, id });
    Some(thing)
}

pub(super) fn remove(scene: &mut Scene, insp: &mut Inspector, t: Thing) {
    if matches!(t, Thing::Scene | Thing::Camera | Thing::Terrain | Thing::Haze | Thing::Fractal) {
        return;
    }
    let Some((list, id)) = list_and_id(scene, t) else { return };
    match t {
        Thing::Well(i) => drop(scene.sinks.remove(i)),
        Thing::Emitter(i) => drop(scene.emitters.remove(i)),
        Thing::Swirl(i) => drop(scene.vortices.remove(i)),
        Thing::Spawner(i) => drop(scene.spawners.remove(i)),
        Thing::Grid => scene.lattice = None,
        Thing::Scene | Thing::Camera | Thing::Terrain | Thing::Haze | Thing::Fractal => {}
    }
    insp.mark_list(ListEdit::Remove { list: list.to_string(), id });
}
