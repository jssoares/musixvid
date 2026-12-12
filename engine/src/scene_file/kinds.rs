//! One descriptor per kind of thing in a scene (emitter, well, swirl).
//!
//! WHY: the same facts about a kind ("a well has `strength`, default 0, shown
//! as 'pull' on its card") used to be typed out in parse.rs, edit.rs,
//! validate.rs, inspector.rs and cards.rs. Now they live here once, in a
//! [`KindDesc`] table, and those files loop over the table.
//!
//! What the table covers: the YAML keys a kind accepts, its plain number
//! fields (`strength`, `radius`, ...) with their defaults, which of them the
//! inspector shows, the card sliders, and the YAML a "+ Add" writes.
//! What it does not cover: fields with their own shape (positions, colours,
//! `release`, `axis`, `bursts`, `direction`, `body`). Those stay as plain
//! code in each file, because a `match` there is easier to read than a
//! generic description of them. The emitter's inspector panel is also
//! hand-written: its numbers are mixed in with `bursts` and `direction`.
//!
//! # Worked example: give swirls a new number field `twist`
//!
//! 1. model.rs: add `pub twist: Value,` to `struct Vortex`.
//! 2. Here, in `VORTEX`: add `"twist"` to `keys`, and a row to `numbers`:
//!    `NumberField { key: "twist", default: 0.0, inspector: true },`
//!    (add a `CardSlider` too if the musician should see it on the card).
//! 3. Here, in `impl Entity for Vortex`: add `"twist" => &self.twist` to
//!    `number` and `"twist" => &mut self.twist` to `number_mut`.
//! 4. Construct it in parse.rs (`twist: Value::constant(0.0)`; the loop
//!    there overwrites it from the file) and use it in runtime.rs.
//!
//! Parsing, validation, editing, saving and the inspector then pick it up.
//! The test `every_number_field_round_trips` checks steps 2 and 3 agree.

use super::model::{Emitter, Scene, Sink, Value, Vortex};

/// A plain number field (a bindable [`Value`]) of a kind.
pub struct NumberField {
    /// The YAML key, also the last part of its edit path (`sinks[w].radius`).
    pub key: &'static str,
    /// Used when the file leaves the key out.
    pub default: f32,
    /// Shown in the Advanced inspector (labelled with its key).
    pub inspector: bool,
}

/// A slider on the thing's on-screen card.
pub struct CardSlider {
    pub key: &'static str,
    /// What the musician reads, e.g. "pull" for a well's `strength`.
    pub label: &'static str,
    pub min: f32,
    pub max: f32,
}

/// Everything the shared code needs to know about one kind.
pub struct KindDesc {
    /// The scene's list key: `sinks`, `emitters`, `vortices`.
    pub list: &'static str,
    /// The `make:` word in a spawner: `sink`, `emitter`, `vortex`.
    pub make: &'static str,
    /// Start of a new thing's id (`well`, `well-2`, ...).
    pub stem: &'static str,
    /// Entry in the "+ Add" menu.
    pub menu_label: &'static str,
    /// After the id in the inspector's header, e.g. "well (pulls in)".
    pub inspector_word: &'static str,
    /// Every key the YAML may use (anything else is an "unknown key").
    pub keys: &'static [&'static str],
    pub numbers: &'static [NumberField],
    /// Card sliders, top to bottom.
    pub card: &'static [CardSlider],
    /// YAML after `- id:` and `pos:` for a thing made by "+ Add"
    /// (each line after the first indented by two spaces).
    pub add_yaml: &'static str,
}

const fn num(key: &'static str, default: f32, inspector: bool) -> NumberField {
    NumberField { key, default, inspector }
}

const fn slider(key: &'static str, label: &'static str, min: f32, max: f32) -> CardSlider {
    CardSlider { key, label, min, max }
}

pub const EMITTER: KindDesc = KindDesc {
    list: "emitters",
    make: "emitter",
    stem: "emitter",
    menu_label: "Emitter",
    inspector_word: "emitter",
    keys: &["id", "pos", "rate", "bursts", "direction", "spread", "speed", "life", "size", "weight", "pull", "pull_radius", "color", "shape", "body", "grounded", "matter", "bump", "spike", "push", "deflect", "deflect_radius"],
    numbers: &[num("rate", 0.0, true), num("spread", 360.0, true), num("size", 1.0, true), num("weight", 1.0, true), num("pull", 0.0, true), num("pull_radius", 0.4, true), num("bump", 0.0, true), num("spike", 0.0, true), num("push", 0.0, true), num("deflect", 0.0, true), num("deflect_radius", 0.3, true)],
    // The card puts shape and colour pickers after the first slider.
    card: &[slider("rate", "amount", 0.0, 1000.0), slider("spread", "spread", 0.0, 360.0), slider("weight", "particle weight", 0.0, 5.0), slider("pull", "Pull", -3.0, 5.0), slider("pull_radius", "pull reach", 0.05, 1.5), slider("bump", "Hill in the grid under it", 0.0, 0.5), slider("spike", "How tall the spike is", 0.0, 1.5), slider("push", "How hard it pushes the grid", 0.0, 1.0), slider("deflect", "How strongly white holes deflect passing matter", 0.0, 2.0), slider("deflect_radius", "How far the deflection reaches", 0.05, 1.0)],
    add_yaml: "rate: 60\n  spread: 360\n  speed: [0.1, 0.3]\n  life: [3.0, 6.0]\n  size: 2.0\n  color: { hue: 0.1, sat: 0.6, value: 1.0, intensity: 1.0 }\n",
};

pub const SINK: KindDesc = KindDesc {
    list: "sinks",
    make: "sink",
    stem: "well",
    menu_label: "Well",
    inspector_word: "well (pulls in)",
    keys: &["id", "pos", "strength", "radius", "absorb", "hold", "release", "body", "attract", "merge", "disc"],
    numbers: &[num("strength", 0.0, true), num("radius", 0.5, true), num("hold", 8.0, false), num("attract", 0.0, false)],
    card: &[slider("radius", "size", 0.05, 1.5), slider("strength", "pull", -3.0, 5.0)],
    add_yaml: "strength: 1.0\n  radius: 0.4\n  body:\n    shape: blob\n    size: 0.1\n    color: { hue: 0.6, sat: 0.4, value: 1.0, intensity: 1.5 }\n    wobble: 0.1\n",
};

pub const VORTEX: KindDesc = KindDesc {
    list: "vortices",
    make: "vortex",
    stem: "swirl",
    menu_label: "Swirl",
    inspector_word: "swirl",
    keys: &["id", "pos", "strength", "radius", "axis", "body"],
    numbers: &[num("strength", 0.0, true), num("radius", 0.4, true)],
    card: &[slider("strength", "spin", -5.0, 5.0), slider("radius", "size", 0.05, 2.0)],
    add_yaml: "strength: 1.0\n  radius: 0.5\n",
};

/// All kinds, in "+ Add" menu order.
pub const KINDS: [&KindDesc; 3] = [&SINK, &EMITTER, &VORTEX];

/// The descriptor for a list key (`sinks`), if it is one.
pub fn by_list(list: &str) -> Option<&'static KindDesc> {
    KINDS.into_iter().find(|k| k.list == list)
}

/// The YAML list item "+ Add" writes for a new thing of `kind` at `at`.
pub fn add_yaml(kind: &KindDesc, id: &str, at: [f32; 3]) -> String {
    let pos = format!("[{:.2}, {:.2}, {:.2}]", at[0], at[1], at[2]);
    format!("- id: {id}\n  pos: {pos}\n  {}", kind.add_yaml)
}

/// A struct that is one kind of thing: links it to its descriptor and lets
/// shared code reach its number fields by YAML key.
pub trait Entity {
    const DESC: &'static KindDesc;
    fn id(&self) -> &str;
    /// The number field called `key`; `None` if `key` is not in `DESC.numbers`.
    fn number(&self, key: &str) -> Option<&Value>;
    fn number_mut(&mut self, key: &str) -> Option<&mut Value>;
}

impl Entity for Emitter {
    const DESC: &'static KindDesc = &EMITTER;
    fn id(&self) -> &str {
        &self.id
    }
    fn number(&self, key: &str) -> Option<&Value> {
        Some(match key {
            "rate" => &self.rate,
            "spread" => &self.spread,
            "size" => &self.size,
            "weight" => &self.weight,
            "pull" => &self.pull,
            "pull_radius" => &self.pull_radius,
            "bump" => &self.bump,
            "spike" => &self.spike,
            "push" => &self.push,
            "deflect" => &self.deflect,
            "deflect_radius" => &self.deflect_radius,
            _ => return None,
        })
    }
    fn number_mut(&mut self, key: &str) -> Option<&mut Value> {
        Some(match key {
            "rate" => &mut self.rate,
            "spread" => &mut self.spread,
            "size" => &mut self.size,
            "weight" => &mut self.weight,
            "pull" => &mut self.pull,
            "pull_radius" => &mut self.pull_radius,
            "bump" => &mut self.bump,
            "spike" => &mut self.spike,
            "push" => &mut self.push,
            "deflect" => &mut self.deflect,
            "deflect_radius" => &mut self.deflect_radius,
            _ => return None,
        })
    }
}

impl Entity for Sink {
    const DESC: &'static KindDesc = &SINK;
    fn id(&self) -> &str {
        &self.id
    }
    fn number(&self, key: &str) -> Option<&Value> {
        Some(match key {
            "strength" => &self.strength,
            "radius" => &self.radius,
            "hold" => &self.hold,
            "attract" => &self.attract,
            _ => return None,
        })
    }
    fn number_mut(&mut self, key: &str) -> Option<&mut Value> {
        Some(match key {
            "strength" => &mut self.strength,
            "radius" => &mut self.radius,
            "hold" => &mut self.hold,
            "attract" => &mut self.attract,
            _ => return None,
        })
    }
}

impl Entity for Vortex {
    const DESC: &'static KindDesc = &VORTEX;
    fn id(&self) -> &str {
        &self.id
    }
    fn number(&self, key: &str) -> Option<&Value> {
        Some(match key {
            "strength" => &self.strength,
            "radius" => &self.radius,
            _ => return None,
        })
    }
    fn number_mut(&mut self, key: &str) -> Option<&mut Value> {
        Some(match key {
            "strength" => &mut self.strength,
            "radius" => &mut self.radius,
            _ => return None,
        })
    }
}

/// Every number field of `e`, in `DESC.numbers` order.
pub fn numbers<E: Entity>(e: &E) -> impl Iterator<Item = &Value> {
    E::DESC.numbers.iter().map(|f| e.number(f.key).expect("DESC.numbers and number() disagree"))
}

/// Call `f(key, value)` for every number field of `e`, in `DESC.numbers` order.
pub fn for_each_number_mut<E: Entity>(e: &mut E, f: &mut dyn FnMut(&'static str, &mut Value)) {
    for field in E::DESC.numbers {
        f(field.key, e.number_mut(field.key).expect("DESC.numbers and number_mut() disagree"));
    }
}

/// The ids in one of the scene's id-keyed lists (`emitters`, `sinks`,
/// `vortices`, `spawners`), in file order. A plain match: each list is a
/// different field of `Scene`.
pub fn ids<'a>(scene: &'a Scene, list: &str) -> Vec<&'a str> {
    match list {
        "emitters" => scene.emitters.iter().map(|e| e.id()).collect(),
        "sinks" => scene.sinks.iter().map(|e| e.id()).collect(),
        "vortices" => scene.vortices.iter().map(|e| e.id()).collect(),
        "spawners" => scene.spawners.iter().map(|e| e.id.as_str()).collect(),
        _ => Vec::new(),
    }
}

/// Every id in the scene (ids are unique across all lists).
pub fn all_ids(scene: &Scene) -> impl Iterator<Item = &str> {
    ["emitters", "sinks", "vortices", "spawners"].into_iter().flat_map(|list| ids(scene, list))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene_file::{EditOrigin, parse_scene, save_edits, set_number};

    /// The `Entity` impl for a list, read back from a parsed scene.
    fn number_in(scene: &Scene, list: &str, key: &str) -> Option<f32> {
        let v = match list {
            "emitters" => scene.emitters[0].number(key),
            "sinks" => scene.sinks[0].number(key),
            "vortices" => scene.vortices[0].number(key),
            _ => None,
        }?;
        match v.source {
            crate::scene_file::Source::Const(x) if v.ops.is_empty() => Some(x),
            _ => None,
        }
    }

    /// Every descriptor field survives edit -> save -> parse, which checks
    /// that `DESC.numbers`, `number`/`number_mut`, edit paths and the save
    /// lookup all agree.
    #[test]
    fn every_number_field_round_trips() {
        for kind in KINDS {
            // Write every field so save can patch it in place.
            let fields: String = kind.numbers.iter().map(|f| format!("    {}: 1.0\n", f.key)).collect();
            let text = format!("{}:\n  - id: t\n    pos: [0, 0, 0]\n{fields}", kind.list);
            let (mut scene, _) = parse_scene(&text, "t").unwrap();
            let mut edits = Vec::new();
            for (n, f) in kind.numbers.iter().enumerate() {
                let x = 2.0 + n as f32;
                set_number(&mut scene, &format!("{}[t].{}", kind.list, f.key), x).unwrap();
                edits.push(EditOrigin { yaml_path: format!("{}[0].{}", kind.list, f.key), line: 0 });
            }
            let (saved, skipped) = save_edits(&text, &scene, edits.iter()).unwrap();
            assert!(skipped.is_empty(), "{}: {skipped:?}", kind.list);
            let (back, _) = parse_scene(&saved, "t").unwrap();
            for (n, f) in kind.numbers.iter().enumerate() {
                assert_eq!(number_in(&back, kind.list, f.key), Some(2.0 + n as f32), "{}.{}", kind.list, f.key);
            }
        }
    }

    /// Leaving a field out gives its descriptor default.
    #[test]
    fn missing_fields_use_descriptor_defaults() {
        for kind in KINDS {
            let (scene, _) = parse_scene(&format!("{}:\n  - id: t\n    pos: [0, 0, 0]\n", kind.list), "t").unwrap();
            for f in kind.numbers {
                assert_eq!(number_in(&scene, kind.list, f.key), Some(f.default), "{}.{}", kind.list, f.key);
            }
        }
    }

    /// Card sliders only name number fields.
    #[test]
    fn card_sliders_name_number_fields() {
        for kind in KINDS {
            for s in kind.card {
                assert!(kind.numbers.iter().any(|f| f.key == s.key), "{}: {}", kind.list, s.key);
                assert!(kind.keys.contains(&s.key));
            }
        }
    }
}
