//! Scene files (`scenes/<name>/scene.yaml`): loading, validation and per-frame
//! evaluation of bindings. See `docs/scene-format.md` for the format.
//!
//! Flow: `load_scene` (YAML -> `Scene`) -> `SceneRuntime::new` (checks names,
//! sorts dependencies) -> `SceneRuntime::evaluate` each frame -> `SceneState`.

mod edit;
mod error;
mod eval;
mod feed;
pub use feed::FRONT as FEED_FRONT;
mod focus;
pub mod grid;
pub mod kinds;
mod matter;
mod model;
mod moves;
mod parse;
mod parse_value;
pub mod reset;
mod runtime;
mod spawn;
mod save;
mod state;
mod validate;
mod watcher;
mod wells;
mod yaml;

use std::path::{Path, PathBuf};

pub use edit::*;
pub use error::{SceneError, SceneErrors};
pub use kinds::Entity;
pub use matter::*;
pub use model::*;
pub use parse::parse_scene;
pub use parse_value::{on_from_word, on_to_word};
pub use runtime::SceneRuntime;
pub use save::{DiskChange, ListEdit, on_disk_change, restore_text, save_edits, save_scene_text, source_name, write_checked};
pub use state::*;
pub use validate::{Names, validate};
pub use watcher::SceneWatcher;

/// A directory means `<dir>/scene.yaml`.
pub fn scene_path(path: &Path) -> PathBuf {
    if path.is_dir() { path.join("scene.yaml") } else { path.to_path_buf() }
}

/// Read and parse a scene file (or directory). Ok also returns warnings.
pub fn load_scene(path: &Path) -> Result<(Scene, Vec<SceneError>), SceneErrors> {
    let path = scene_path(path);
    let file = path.file_name().map_or("scene.yaml".into(), |f| f.to_string_lossy().into_owned());
    let text = std::fs::read_to_string(&path)
        .map_err(|e| SceneErrors(vec![SceneError::new(&file, 0, "", format!("cannot read {}: {e}", path.display()))]))?;
    parse_scene(&text, &file)
}
