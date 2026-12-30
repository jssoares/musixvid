//! Reset: back to how the scene came.
//!
//! WHY a separate file: saving from the cards rewrites `scene.yaml`, so after
//! the first save the shipped look would be gone. So the FIRST save from the
//! cards first copies `scene.yaml` to `scene.original.yaml` next to it, and
//! never touches that copy again (`write_checked` refuses to write it). Reset
//! reads the original; before any save there is none, and `scene.yaml`
//! itself is still the original. Only the exact scene file is loaded or
//! watched, so the copy is never taken for a scene. To make your current
//! look the new "original", delete `scene.original.yaml`.
//!
//! A reset is an ordinary edit: the running scene gets the original's
//! settings now (live), and Save writes them (see `ListEdit::Restore`).

use std::path::{Path, PathBuf};

use super::model::*;
use super::save::split_item;

const SUFFIX: &str = ".original.yaml";

/// `scenes/x/scene.yaml` -> `scenes/x/scene.original.yaml`.
pub fn original_path(scene_file: &Path) -> PathBuf {
    let stem = scene_file.file_stem().map_or("scene".into(), |s| s.to_string_lossy().into_owned());
    scene_file.with_file_name(format!("{stem}{SUFFIX}"))
}

/// Is this the pristine copy (never saved over)?
pub fn is_original(path: &Path) -> bool {
    path.file_name().is_some_and(|n| n.to_string_lossy().ends_with(SUFFIX))
}

/// Before a save: keep `text` (the file as it is before its first save) as
/// the original, unless there is one already. True if it was made now.
pub fn keep_original(scene_file: &Path, text: &str) -> std::io::Result<bool> {
    use std::io::Write;
    // `create_new`: never replaces an existing original, even in a race.
    match std::fs::OpenOptions::new().write(true).create_new(true).open(original_path(scene_file)) {
        Ok(mut f) => f.write_all(text.as_bytes()).map(|_| true),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e),
    }
}

/// The text Reset goes back to: the original, or the scene file itself if
/// nothing has been saved yet.
pub fn original_text(scene_file: &Path) -> Result<String, String> {
    let orig = original_path(scene_file);
    let path = if orig.exists() { orig } else { scene_file.to_path_buf() };
    std::fs::read_to_string(&path).map_err(|e| format!("cannot read {}: {e}", path.display()))
}

/// The matter shading keys (Scene card): each is reset on its own.
pub const SHADE_KEYS: [&str; 13] = ["fluid.doppler", "fluid.doppler_speed", "fluid.horizon_fade", "fluid.horizon_start", "fluid.horizon_end", "fluid.glow_cap", "fluid.keep_swirl", "fluid.swirl_size", "fluid.arms", "fluid.arm_strength", "fluid.arm_wind", "fluid.arm_speed", "fluid.settle"];

/// Put `section` (see save/restore.rs for the names) of the running scene
/// back to the original's. Err if there is nothing to go back to.
pub fn restore_scene(scene: &mut Scene, orig: &Scene, section: &str) -> Result<(), String> {
    if let Some((list, id)) = split_item(section) {
        fn put<T: Clone>(mine: &mut [T], theirs: &[T], id: &str, id_of: impl Fn(&T) -> &str) -> Result<(), String> {
            let src = theirs.iter().find(|t| id_of(t) == id).ok_or(format!("`{id}` was added after, so it has no original"))?;
            let dst = mine.iter_mut().find(|t| id_of(t) == id).ok_or(format!("no `{id}` in the scene"))?;
            *dst = src.clone();
            Ok(())
        }
        return match list {
            "sinks" => put(&mut scene.sinks, &orig.sinks, id, |t| &t.id),
            "emitters" => put(&mut scene.emitters, &orig.emitters, id, |t| &t.id),
            "vortices" => put(&mut scene.vortices, &orig.vortices, id, |t| &t.id),
            _ => put(&mut scene.spawners, &orig.spawners, id, |t| &t.id),
        };
    }
    match section {
        "" => {
            let file = std::mem::take(&mut scene.file);
            *scene = orig.clone();
            scene.file = file;
        }
        "camera" => scene.camera = orig.camera.clone(),
        "depth" => scene.depth = orig.depth.clone(),
        "world" => scene.world = orig.world.clone(),
        "container" => scene.container = orig.container.clone(),
        "fractal" => scene.fractals = orig.fractals.clone(),
        "render" => scene.render = orig.render.clone(),
        "post" => scene.post = orig.post.clone(),
        "palette" => scene.palette = orig.palette.clone(),
        "fields" => scene.fields = orig.fields.clone(),
        "lattice" => scene.lattice = orig.lattice.clone(),
        "lattice.terrain" | "lattice.intensity" => {
            // No grid on one side: nothing of the grid's to put back.
            let (Some(l), Some(o)) = (&mut scene.lattice, &orig.lattice) else { return Ok(()) };
            if section == "lattice.terrain" {
                l.terrain = o.terrain.clone();
            } else {
                l.intensity = o.intensity.clone();
            }
        }
        _ if SHADE_KEYS.contains(&section) => {
            // No matter plane on one side: nothing to put back.
            let (Some(f), Some(o)) = (&mut scene.fluid, &orig.fluid) else { return Ok(()) };
            let mut o = o.clone();
            let key = &section["fluid.".len()..];
            let src = o.values_mut().into_iter().find(|(k, _)| *k == key).map(|(_, v)| v.clone());
            if let (Some(src), Some((_, dst))) = (src, f.values_mut().into_iter().find(|(k, _)| *k == key)) {
                *dst = src;
            }
        }
        _ => return Err(format!("{section}: can't be reset")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene_file::parse::parse_scene;
    use crate::scene_file::{ListEdit, restore_text, save_scene_text};

    const ORIG: &str = "\
# the look as shipped
camera:
  pos: [0, -2, 1]   # low and back
  fov: 50
render:
  exposure: 1.2
lattice:
  intensity: 0.4
  spacing: 0.1
sinks:
  - id: core
    strength: 2
";

    fn tmp(name: &str) -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/reset-tests").join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("scene.yaml")
    }

    #[test]
    fn resetting_one_section_leaves_the_rest() {
        let edited = ORIG.replace("fov: 50", "fov: 80").replace("exposure: 1.2", "exposure: 3").replace("strength: 2", "strength: 9");
        let out = restore_text(&edited, ORIG, "camera").unwrap();
        assert!(out.contains("fov: 50") && out.contains("# low and back"), "{out}");
        assert!(out.contains("exposure: 3") && out.contains("strength: 9"), "{out}");
        let out = restore_text(&out, ORIG, "sinks[core]").unwrap();
        assert!(out.contains("strength: 2") && out.contains("exposure: 3"), "{out}");
        // A nested key, and a whole-file reset.
        let edited = ORIG.replace("intensity: 0.4", "intensity: 1.5").replace("spacing: 0.1", "spacing: 0.3");
        let out = restore_text(&edited, ORIG, "lattice.intensity").unwrap();
        assert!(out.contains("intensity: 0.4") && out.contains("spacing: 0.3"), "{out}");
        assert_eq!(restore_text(&edited, ORIG, "").unwrap(), ORIG);
        // Resetting every section by hand also gives back the exact file.
        let mut out = edited.clone();
        for s in ["camera", "render", "lattice", "sinks[core]"] {
            out = restore_text(&out, ORIG, s).unwrap();
        }
        assert_eq!(out, ORIG);
    }

    #[test]
    fn sections_missing_on_one_side() {
        // Added after (not in the original): taken out. Removed since: put back.
        let added = ORIG.replace("  fov: 50\n", "  fov: 50\n  roll: 0.3\n");
        assert_eq!(restore_text(&added, ORIG, "camera.roll").unwrap(), ORIG);
        let no_grid = ORIG.replace("lattice:\n  intensity: 0.4\n  spacing: 0.1\n", "");
        let back = restore_text(&no_grid, ORIG, "lattice").unwrap();
        assert!(back.contains("lattice:\n  intensity: 0.4\n  spacing: 0.1\n"), "{back}");
        parse_scene(&back, "scene.yaml").unwrap();
    }

    #[test]
    fn live_reset_matches_the_original() {
        let (orig, _) = parse_scene(ORIG, "scene.yaml").unwrap();
        let (mut scene, _) = parse_scene(&ORIG.replace("fov: 50", "fov: 80").replace("spacing: 0.1", "spacing: 0.3"), "scene.yaml").unwrap();
        restore_scene(&mut scene, &orig, "camera").unwrap();
        assert_eq!(scene.camera, orig.camera);
        assert_ne!(scene.lattice, orig.lattice, "grid untouched by a camera reset");
        restore_scene(&mut scene, &orig, "lattice").unwrap();
        assert_eq!(scene.lattice, orig.lattice);
        assert!(restore_scene(&mut scene, &orig, "sinks[new]").is_err());
        // Saved like any edit: a Restore list edit writes the original's text back.
        let edited = ORIG.replace("fov: 50", "fov: 80");
        let (live, _) = parse_scene(ORIG, "scene.yaml").unwrap();
        let lists = [ListEdit::Restore { section: "camera".into(), original: ORIG.into() }];
        assert_eq!(save_scene_text(&edited, &live, &[], &lists).unwrap().0, ORIG);
    }

    #[test]
    fn the_original_is_made_once_and_never_saved_over() {
        let path = tmp("once");
        std::fs::write(&path, ORIG).unwrap();
        // Nothing saved yet: no original file, the scene file is the original.
        assert!(!original_path(&path).exists());
        assert_eq!(original_text(&path).unwrap(), ORIG);
        assert!(keep_original(&path, ORIG).unwrap());
        let later = ORIG.replace("fov: 50", "fov: 80");
        std::fs::write(&path, &later).unwrap();
        assert!(!keep_original(&path, &later).unwrap(), "second save keeps the first original");
        assert_eq!(original_text(&path).unwrap(), ORIG);
        assert_eq!(original_path(&path).file_name().unwrap(), "scene.original.yaml");
        assert!(crate::scene_file::write_checked(&original_path(&path), &later).is_err());
        assert_eq!(std::fs::read_to_string(original_path(&path)).unwrap(), ORIG);
    }
}
