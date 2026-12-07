//! Picking: which Thing a click or a spawned instance belongs to.

// `use super::*` pulls in what cards/mod.rs imports and defines (Thing,
// Scene, Inspector, ...), so this file need not repeat the list.
use super::*;
/// The list a spawner's template belongs to.
pub(super) fn template_list(t: &Template) -> &'static str {
    match t {
        Template::Sink(_) => "sinks",
        Template::Emitter(_) => "emitters",
        Template::Vortex(_) => "vortices",
    }
}

/// Which spawner made a spawned instance in `list`. A spawned well carries
/// its mass key (`spawner#n`); emitters and swirls don't, so the first
/// spawner that makes that kind is used.
pub fn spawner_of(scene: &Scene, list: &str, key: &str) -> Option<usize> {
    if let Some((id, _)) = key.split_once('#') {
        return scene.spawners.iter().position(|s| s.id == id);
    }
    scene.spawners.iter().position(|s| template_list(&s.template) == list)
}

/// What clicking entry `i` of the evaluated `list` picks: a fixed thing, or
/// (past the fixed ones) the spawner that made that instance.
pub fn thing_at(scene: &Scene, list: &str, i: usize, key: &str) -> Option<Thing> {
    let fixed = match list {
        "sinks" => scene.sinks.len(),
        "emitters" => scene.emitters.len(),
        _ => scene.vortices.len(),
    };
    if i >= fixed {
        return spawner_of(scene, list, key).map(Thing::Spawner);
    }
    Some(match list {
        "sinks" => Thing::Well(i),
        "emitters" => Thing::Emitter(i),
        _ => Thing::Swirl(i),
    })
}

/// Index of the marker nearest to `click`, if any is within `max` points.
pub fn nearest(markers: &[Marker], click: [f32; 2], max: f32) -> Option<usize> {
    let dist = |m: &Marker| ((m.pos[0] - click[0]).powi(2) + (m.pos[1] - click[1]).powi(2)).sqrt();
    markers
        .iter()
        .enumerate()
        .filter(|(_, m)| dist(m) <= max)
        .min_by(|a, b| dist(a.1).total_cmp(&dist(b.1)))
        .map(|(i, _)| i)
}
