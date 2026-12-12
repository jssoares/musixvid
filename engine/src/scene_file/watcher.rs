//! Hot reload: watch a scene file and re-parse it when it changes.
//!
//! On error the previous scene stays active and `error()` holds the message
//! for the overlay. A successful reload hands back a fresh `Scene`; the caller
//! builds a new `SceneRuntime` from it, so binding state (smoothers, holds)
//! is reset on every reload.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};

use notify::{RecommendedWatcher, RecursiveMode, Watcher};

use super::error::SceneError;
use super::model::Scene;
use super::validate::{Names, validate};
use super::{load_scene, scene_path};

pub struct SceneWatcher {
    path: PathBuf,
    names: Names,
    scene: Scene,
    warnings: Vec<SceneError>,
    error: Option<String>,
    /// Text we wrote ourselves (inspector "Save"). When the file changes to
    /// exactly this, it's our own save echoing back, not a hand edit: the
    /// running scene already matches it, so don't restart it.
    saved: Option<String>,
    events: Receiver<notify::Result<notify::Event>>,
    // Kept alive: dropping it stops the watching.
    _watcher: RecommendedWatcher,
}

impl SceneWatcher {
    /// Load `path` (a scene file or directory holding `scene.yaml`) and start
    /// watching it. Fails only if the very first load fails.
    pub fn new(path: &Path, names: Names) -> anyhow::Result<SceneWatcher> {
        let path = scene_path(path);
        let (scene, warnings) = load_checked(&path, &names).map_err(anyhow::Error::msg)?;
        let (tx, events) = channel();
        let mut watcher = notify::recommended_watcher(tx)?;
        // Watch the folder: editors often save by replacing the file.
        let dir = path.parent().unwrap_or(Path::new("."));
        watcher.watch(dir, RecursiveMode::NonRecursive)?;
        Ok(SceneWatcher { path, names, scene, warnings, error: None, saved: None, events, _watcher: watcher })
    }

    /// Call once per frame. Returns the new scene if the file changed and
    /// loaded cleanly (rebuild the runtime from it).
    pub fn poll(&mut self) -> Option<&Scene> {
        let mut changed = false;
        while let Ok(event) = self.events.try_recv() {
            if let Ok(e) = event
                && e.paths.iter().any(|p| p.file_name() == self.path.file_name())
                && (e.kind.is_modify() || e.kind.is_create())
            {
                changed = true;
            }
        }
        if !changed {
            return None;
        }
        if let Some(saved) = &self.saved
            && std::fs::read_to_string(&self.path).is_ok_and(|t| &t == saved)
        {
            // Our own save: refresh our copy quietly, the runtime keeps going.
            self.reload();
            return None;
        }
        self.saved = None;
        self.reload()
    }

    /// The inspector just wrote `text` to the file (see `saved`).
    pub fn mark_saved(&mut self, text: String) {
        self.saved = Some(text);
    }

    /// Re-read the file now (the overlay's "reload" button). Same result
    /// as `poll` after a change.
    pub fn reload(&mut self) -> Option<&Scene> {
        match load_checked(&self.path, &self.names) {
            Ok((scene, warnings)) => {
                self.scene = scene;
                self.warnings = warnings;
                self.error = None;
                Some(&self.scene)
            }
            Err(e) => {
                self.error = Some(e);
                None
            }
        }
    }

    /// A new track was opened: check the scene against its sounds from now on.
    pub fn set_names(&mut self, names: Names) {
        self.names = names;
    }

    /// The scene file being watched.
    pub fn path(&self) -> &Path {
        &self.path
    }
    pub fn scene(&self) -> &Scene {
        &self.scene
    }
    /// The last reload error, if the file currently on disk is broken.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
    pub fn warnings(&self) -> &[SceneError] {
        &self.warnings
    }
}

/// Load and validate; errors become one display string.
fn load_checked(path: &Path, names: &Names) -> Result<(Scene, Vec<SceneError>), String> {
    let (scene, warnings) = load_scene(path).map_err(|e| e.to_string())?;
    validate(&scene, names).map_err(|e| e.to_string())?;
    Ok((scene, warnings))
}
