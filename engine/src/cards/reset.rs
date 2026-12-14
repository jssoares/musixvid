//! The Reset buttons: back to how this scene came (its original file, see
//! `scene_file::reset`). THE card -> YAML mapping, in one place:
//!
//! | card            | what its Reset puts back                                    |
//! |-----------------|-------------------------------------------------------------|
//! | Scene           | `render`, `post`, `palette`, `lattice.intensity` (grid brightness) the matter shading keys (`SHADE_KEYS`) and `world` |
//! | Camera          | `camera` (position, aim, lens, up, camera moves)            |
//! | Grid            | `lattice` (all of it, the Land's mountains included)        |
//! | Land            | `lattice.terrain`                                           |
//! | Fractal         | `fractal` (all of them)                                     |
//! | a well          | that one `sinks` item (by id)                               |
//! | an emitter      | that one `emitters` item                                    |
//! | a swirl         | that one `vortices` item                                    |
//! | a spawner       | that one `spawners` item                                    |
//! | Reset all (bar) | the whole file                                              |
//!
//! Only settings: particles, held matter and live wells keep going.

use std::path::Path;

use super::Thing;
use crate::inspector::Inspector;
use crate::scene_file::reset::{original_text, restore_scene};
use crate::scene_file::{ListEdit, Scene, parse_scene};

pub const HOVER: &str = "Back to how this scene came";

/// What a card's Reset covers (see the table above).
pub fn sections(open: Thing, scene: &Scene) -> Vec<String> {
    let item = |list: &str, id: Option<&String>| id.map(|id| vec![format!("{list}[{id}]")]).unwrap_or_default();
    match open {
        Thing::Scene => ["render", "post", "palette", "lattice.intensity", "world"].into_iter().chain(crate::scene_file::reset::SHADE_KEYS).map(String::from).collect(),
        Thing::Camera => vec!["camera".into()],
        Thing::Grid => vec!["lattice".into()],
        Thing::Terrain => vec!["lattice.terrain".into()],
        Thing::Haze => vec!["container".into()],
        Thing::Fractal => vec!["fractal".into()],
        Thing::Well(i) => item("sinks", scene.sinks.get(i).map(|t| &t.id)),
        Thing::Emitter(i) => item("emitters", scene.emitters.get(i).map(|t| &t.id)),
        Thing::Swirl(i) => item("vortices", scene.vortices.get(i).map(|t| &t.id)),
        Thing::Spawner(i) => item("spawners", scene.spawners.get(i).map(|t| &t.id)),
    }
}

/// Edits are recorded by index (`sinks[2].strength`); a section by id.
fn index_form(section: &str, scene: &Scene) -> String {
    let Some((list, rest)) = section.split_once('[') else { return section.to_string() };
    let id = rest.trim_end_matches(']');
    let ids: Vec<&str> = match list {
        "sinks" => scene.sinks.iter().map(|t| t.id.as_str()).collect(),
        "emitters" => scene.emitters.iter().map(|t| t.id.as_str()).collect(),
        "vortices" => scene.vortices.iter().map(|t| t.id.as_str()).collect(),
        _ => scene.spawners.iter().map(|t| t.id.as_str()).collect(),
    };
    ids.iter().position(|&x| x == id).map_or(section.to_string(), |i| format!("{list}[{i}]"))
}

/// Put `sections` of the working scene back to the original's: live now,
/// written by the next Save (like any card change). False (with a message)
/// if it can't be done; the scene is then left as it was.
pub fn reset(insp: &mut Inspector, scene: &mut Scene, path: Option<&Path>, sections: &[String]) -> bool {
    let Some(path) = path else { return false };
    let result = original_text(path).and_then(|text| {
        let (orig, _) = parse_scene(&text, "scene.original.yaml").map_err(|e| e.to_string())?;
        let mut copy = scene.clone();
        for s in sections {
            restore_scene(&mut copy, &orig, s)?;
        }
        Ok((text, copy))
    });
    match result {
        Ok((text, copy)) => {
            let old: Vec<String> = sections.iter().map(|s| index_form(s, scene)).collect();
            insp.forget(&old);
            *scene = copy;
            for s in sections {
                insp.mark_list(ListEdit::Restore { section: s.clone(), original: text.clone() });
            }
            true
        }
        Err(e) => {
            insp.message = Some(format!("can't reset: {e}"));
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene_file::{EditOrigin, save_scene_text};

    /// The real cruise scene, end to end at the data level: edit the camera
    /// and a well, save, Reset the camera card, save: the camera is the
    /// original's again (exact text), the well keeps its edit.
    #[test]
    fn camera_card_reset_on_cruise() {
        let src = concat!(env!("CARGO_MANIFEST_DIR"), "/../scenes/cruise/scene.yaml");
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/reset-tests/cruise");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("scene.yaml");
        let shipped = std::fs::read_to_string(src).unwrap();
        std::fs::write(&path, &shipped).unwrap();
        let (mut scene, _) = parse_scene(&shipped, "scene.yaml").unwrap();
        // Reset with no original file yet (nothing saved): scene.yaml is it.
        let mut insp = Inspector::default();
        assert!(reset(&mut insp, &mut scene, Some(&path), &["camera".to_string()]));
        let fov = scene.camera.fov.clone();
        let set = |v: &mut crate::scene_file::Value, x: f32| {
            let path = std::mem::take(&mut v.path);
            *v = crate::scene_file::Value::constant(x);
            v.path = path;
        };
        set(&mut scene.camera.fov, 77.0);
        let well = !scene.sinks.is_empty();
        if well {
            set(&mut scene.sinks[0].strength, 123.0);
        }
        let mut dirty = vec![EditOrigin { yaml_path: "camera.fov".into(), line: 0 }];
        if well {
            dirty.push(EditOrigin { yaml_path: "sinks[0].strength".into(), line: 0 });
        }
        let (saved, skipped) = save_scene_text(&shipped, &scene, &dirty, &[]).unwrap();
        assert!(skipped.is_empty(), "{skipped:?}");
        assert_ne!(saved, shipped);
        assert!(crate::scene_file::reset::keep_original(&path, &shipped).unwrap());
        std::fs::write(&path, &saved).unwrap();
        // Reset the camera card: live now...
        let mut insp = Inspector::default();
        assert!(reset(&mut insp, &mut scene, Some(&path), &["camera".to_string()]));
        assert_eq!(scene.camera.fov, fov);
        insp.accept();
        // ...and Save writes it back exactly.
        let (out, _) = save_scene_text(&saved, &scene, &[], &insp.lists).unwrap();
        let (back, _) = parse_scene(&out, "scene.yaml").unwrap();
        let (orig, _) = parse_scene(&shipped, "scene.yaml").unwrap();
        assert_eq!(back.camera, orig.camera);
        if well {
            assert_ne!(back.sinks[0], orig.sinks[0], "the well keeps its edit");
            // Reset all: the exact shipped file.
            let mut insp = Inspector::default();
            assert!(reset(&mut insp, &mut scene, Some(&path), &[String::new()]));
            insp.accept();
            assert_eq!(save_scene_text(&out, &scene, &[], &insp.lists).unwrap().0, shipped);
        }
    }
}
