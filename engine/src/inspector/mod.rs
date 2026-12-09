//! Live scene inspector (part of the egui overlay).
//!
//! Each frame the app hands us a copy of the running scene (with each value's
//! latest result in `Value::last`). The widgets edit that copy directly; if
//! anything changed, the app gives the copy back to `SceneRuntime::replace_scene`,
//! which validates it and keeps all smoother/envelope state.
//!
//! Every edit is recorded under a path like `emitters[bass].rate.range[1]`
//! (see `scene_file::edit`) so we can show "modified" markers.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::ops::RangeInclusive;

use egui::{Color32, RichText, Ui};

use crate::inspector_words::{self as words, friendly, summary};
use crate::scene_file::*;

// The widget for each kind of field lives in fields.rs.
mod fields;
use fields::*;

/// Samples kept per value for the sparkline.
const HISTORY: usize = 90;
const AMBER: Color32 = Color32::from_rgb(240, 180, 60);
const RED: Color32 = Color32::from_rgb(255, 90, 90);

/// Inspector memory kept between frames.
#[derive(Default)]
pub struct Inspector {
    /// Edited paths -> where they live in the YAML file (for save-back).
    pub dirty: BTreeMap<String, EditOrigin>,
    /// Paths edited this frame; moved into `dirty` once the edit is accepted.
    pending: Vec<(String, EditOrigin)>,
    /// Things added / copied / removed (by the cards) and not saved yet.
    pub lists: Vec<ListEdit>,
    pending_lists: Vec<ListEdit>,
    history: HashMap<String, VecDeque<f32>>,
    /// Why the last edit was rejected.
    pub message: Option<String>,
    /// The scene file changed on disk while edits were unsaved: ask the
    /// musician (Reload or Keep mine) instead of throwing the edits away.
    pub disk_changed: bool,
}

/// What the app gives the inspector each frame (and gets back).
#[derive(Default)]
pub struct InspectorData {
    /// Working copy of the running scene (None: no scene).
    pub scene: Option<Scene>,
    /// Signal names a value may read (analysis + scene signals), sorted.
    pub signals: Vec<String>,
    /// Event voices (for `hits`, `pitch`, `bursts.on`), sorted.
    pub voices: Vec<String>,
    /// The bundle's voices as (id, friendly label), for the cards' lists.
    pub sounds: Vec<(String, String)>,
    /// Out: the copy was edited; apply it.
    pub changed: bool,
    /// Out: "revert all" was pressed; reload from file.
    pub revert: bool,
    /// Out: "Save" (or Ctrl+S) was pressed; write the edits into the file.
    pub save: bool,
    /// Out: a Reset covering the camera was pressed; drop the mouse-held view
    /// so the scene's own camera is back.
    pub release_view: bool,
    /// The scene file (Reset reads the original next to it).
    pub path: Option<std::path::PathBuf>,
}

impl Inspector {
    /// The runtime took this frame's edit.
    pub fn accept(&mut self) {
        self.dirty.extend(self.pending.drain(..));
        self.lists.append(&mut self.pending_lists);
        self.message = None;
    }

    /// The runtime refused this frame's edit (the scene is unchanged).
    pub fn reject(&mut self, msg: String) {
        self.pending.clear();
        self.pending_lists.clear();
        self.message = Some(msg);
    }

    /// The edits were written to the file. `skipped` lists the ones that
    /// couldn't be (each starts with its YAML path); those stay "unsaved".
    pub fn saved(&mut self, skipped: Vec<String>) {
        self.lists.clear();
        self.dirty.retain(|_, o| skipped.iter().any(|m| m.starts_with(&format!("{}:", o.yaml_path))));
        self.disk_changed = false;
        let n = skipped.len();
        self.message = if n == 0 { None } else { Some(format!("{n} change{} couldn't be saved: {}", if n == 1 { "" } else { "s" }, skipped.join("; "))) };
    }

    /// A fresh scene was loaded from file: nothing is modified any more.
    pub fn clear(&mut self) {
        self.dirty.clear();
        self.pending.clear();
        self.lists.clear();
        self.pending_lists.clear();
        self.history.clear();
        self.message = None;
        self.disk_changed = false;
    }

    /// Anything not written to the file yet?
    pub fn unsaved(&self) -> bool {
        !self.dirty.is_empty() || !self.lists.is_empty()
    }

    /// Record an edit made outside the panel (by a card). It counts once
    /// the runtime accepts this frame's scene.
    pub fn mark(&mut self, path: &str, origin: EditOrigin) {
        self.pending.push((path.to_string(), origin));
    }

    /// A reset put these paths back (each with everything inside it; ""
    /// = all): their earlier edits are no longer wanted.
    pub fn forget(&mut self, paths: &[String]) {
        let under = |k: &str| paths.iter().any(|p| p.is_empty() || k.strip_prefix(p.as_str()).is_some_and(|r| r.is_empty() || r.starts_with(['.', '['])));
        self.dirty.retain(|k, _| !under(k));
        self.pending.retain(|(k, _)| !under(k));
        if paths.iter().any(String::is_empty) {
            self.lists.clear();
            self.pending_lists.clear();
        }
    }

    /// Record an added / copied / removed thing (see `mark`).
    pub fn mark_list(&mut self, edit: ListEdit) {
        self.pending_lists.push(edit);
    }

    /// Is `path`, or anything inside it, modified?
    fn is_dirty(&self, path: &str) -> bool {
        self.dirty.keys().any(|k| k.strip_prefix(path).is_some_and(|r| r.is_empty() || r.starts_with(['.', '['])))
    }
}

/// Shared bits passed down the widget tree.
struct Ed<'a> {
    insp: &'a mut Inspector,
    signals: &'a [String],
    voices: &'a [String],
    changed: bool,
}

impl Ed<'_> {
    fn mark(&mut self, path: &str, origin: &EditOrigin) {
        self.changed = true;
        self.insp.pending.push((path.to_string(), origin.clone()));
    }
}

/// Where a non-`Value` field lives in the file (no line recorded for these).
fn origin(yaml_path: String) -> EditOrigin {
    EditOrigin { yaml_path, line: 0 }
}

/// Draw the inspector sections.
pub fn ui(ui: &mut Ui, insp: &mut Inspector, d: &mut InspectorData) {
    let unsaved = insp.unsaved();
    ui.horizontal(|ui| {
        if unsaved {
            ui.colored_label(AMBER, format!("● {} unsaved change{}", insp.dirty.len(), if insp.dirty.len() == 1 { "" } else { "s" }));
        } else {
            ui.label("all changes saved");
        }
        // Ctrl+S anywhere in the window saves too (COMMAND = Cmd on a Mac).
        let shortcut = ui.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::S));
        let save = ui.add_enabled(unsaved, egui::Button::new("Save"));
        if (save.on_hover_text("write these changes into the scene file (Ctrl+S); comments and layout are kept").clicked() || shortcut) && unsaved {
            d.save = true;
        }
        let revert = ui.add_enabled(unsaved, egui::Button::new("Undo all"));
        if revert.on_hover_text("throw away unsaved changes: reload the scene from its file").clicked() {
            d.revert = true;
        }
    });
    if let Some(m) = &insp.message {
        ui.colored_label(RED, m);
    }
    if insp.disk_changed {
        let n = insp.dirty.len() + insp.lists.len();
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(AMBER, "the file changed on disk:");
            if ui.button(format!("Reload (lose {n} edit{})", if n == 1 { "" } else { "s" })).clicked() {
                d.revert = true;
            }
            if ui.button("Keep mine").on_hover_text("keep your edits; saving writes only them into the new file").clicked() {
                insp.disk_changed = false;
            }
        });
    }
    let Some(scene) = &mut d.scene else { return };
    let mut ed = Ed { insp, signals: &d.signals, voices: &d.voices, changed: false };
    let ed = &mut ed;

    // WHY these groups: a musician thinks in what they see (the space, the
    // things in it, the look) and what moves it (music links), not in the
    // order of the YAML file.
    group(ui, "Space", "where things are: camera, depth and the grid", |ui| {
    header(ed, "Camera", "camera").show(ui, |ui| {
        let c = &mut scene.camera;
        let mut proj = c.projection;
        ui.horizontal(|ui| {
            ui.label("projection");
            egui::ComboBox::from_id_salt("camera.projection").selected_text(format!("{proj:?}")).show_ui(ui, |ui| {
                ui.selectable_value(&mut proj, Projection::Perspective, "Perspective");
                ui.selectable_value(&mut proj, Projection::Orthographic, "Orthographic");
            });
        });
        if proj != c.projection {
            c.projection = proj;
            ed.mark("camera.projection", &origin("camera.projection".into()));
        }
        position(ui, ed, "camera.pos", &mut c.pos);
        anchor(ui, ed, "camera.target", &mut c.target);
        value(ui, ed, "fov", "camera.fov", &mut c.fov);
        value(ui, ed, "roll", "camera.roll", &mut c.roll);
    });

    header(ed, "Depth", "depth").show(ui, |ui| {
        let dp = &mut scene.depth;
        value(ui, ed, "fog density", "depth.fog_density", &mut dp.fog_density);
        fields::color_or_mix(ui, ed, "fog colour", "depth.fog_color", &mut dp.fog_color, dp.fog_mix.as_mut());
        if ui.checkbox(&mut dp.size_attenuation, "size attenuation").changed() {
            ed.mark("depth.size_attenuation", &origin("depth.size_attenuation".into()));
        }
    });

    if let Some(l) = &mut scene.lattice {
        header(ed, "Grid (lattice)", "lattice").show(ui, |ui| {
            value(ui, ed, "spacing", "lattice.spacing", &mut l.spacing);
            color(ui, ed, "color", "lattice.color", &mut l.color);
            value(ui, ed, "intensity", "lattice.intensity", &mut l.intensity);
            vec3(ui, ed, "lattice.pos", &mut l.pos);
            value(ui, ed, "width (0 = fill)", "lattice.size[0]", &mut l.size[0]);
            value(ui, ed, "height (0 = fill)", "lattice.size[1]", &mut l.size[1]);
            value(ui, ed, "wave amplitude", "lattice.wave.amplitude", &mut l.wave_amplitude);
            value(ui, ed, "wave speed", "lattice.wave.speed", &mut l.wave_speed);
            value(ui, ed, "wavelength", "lattice.wave.wavelength", &mut l.wavelength);
            value(ui, ed, "wells", "lattice.wells", &mut l.wells);
        });
    }

    header(ed, "Currents and gravity", "fields").show(ui, |ui| {
        let f = &mut scene.fields;
        value(ui, ed, "flow scale", "fields.flow_scale", &mut f.flow_scale);
        value(ui, ed, "flow speed", "fields.flow_speed", &mut f.flow_speed);
        value(ui, ed, "flow strength", "fields.flow_strength", &mut f.flow_strength);
        value(ui, ed, "drag", "fields.drag", &mut f.drag);
        vec3(ui, ed, "fields.gravity", &mut f.gravity);
    });
    });

    group(ui, "Things", "everything that moves: emitters, wells and swirls", |ui| {
    for (i, e) in scene.emitters.iter_mut().enumerate() {
        let p = format!("emitters[{}]", e.id);
        let title = format!("{}   {}", e.id, words::emitter_kind(e));
        header(ed, &title, &p).show(ui, |ui| emitter(ui, ed, &p, i, e));
    }

    {
        for (i, s) in scene.sinks.iter_mut().enumerate() {
            let p = format!("sinks[{}]", s.id);
            header(ed, &format!("{}   {}", s.id, Sink::DESC.inspector_word), &p).show(ui, |ui| {
                position(ui, ed, &format!("{p}.pos"), &mut s.pos);
                numbers(ui, ed, &p, s);
                if ui.checkbox(&mut s.absorb, "absorb").changed() {
                    ed.mark(&format!("{p}.absorb"), &origin(format!("sinks[{i}].absorb")));
                }
                if let Some(r) = &mut s.release {
                    value(ui, ed, "release when", &format!("{p}.release.when"), &mut r.when);
                    value(ui, ed, "release force", &format!("{p}.release.force"), &mut r.force);
                }
                body(ui, ed, &p, &format!("sinks[{i}]"), &mut s.body);
            });
        }
    }

    {
        for (i, v) in scene.vortices.iter_mut().enumerate() {
            let p = format!("vortices[{}]", v.id);
            header(ed, &format!("{}   {}", v.id, Vortex::DESC.inspector_word), &p).show(ui, |ui| {
                position(ui, ed, &format!("{p}.pos"), &mut v.pos);
                numbers(ui, ed, &p, v);
                vec3(ui, ed, &format!("{p}.axis"), &mut v.axis);
                body(ui, ed, &p, &format!("vortices[{i}]"), &mut v.body);
            });
        }
    }

    });

    group(ui, "Look", "colours, glow and finishing effects", |ui| {
    header(ed, "Palette", "palette").show(ui, |ui| {
        ui.small("dark / mid / highlight (picker shows sRGB, stored linear)");
        for (label, pal) in &mut scene.palette {
            ui.label(label.as_str());
            for (i, rgb) in pal.iter_mut().enumerate() {
                color(ui, ed, ["dark", "mid", "highlight"][i], &format!("palette.{label}[{i}]"), rgb);
            }
        }
    });

    header(ed, "Render", "render").show(ui, |ui| {
        let r = &mut scene.render;
        ui.label(format!("particle: {}", r.particle));
        value(ui, ed, "exposure", "render.exposure", &mut r.exposure);
        value(ui, ed, "bloom intensity", "render.bloom_intensity", &mut r.bloom_intensity);
        value(ui, ed, "bloom threshold", "render.bloom_threshold", &mut r.bloom_threshold);
        fields::color_or_mix(ui, ed, "background", "render.background", &mut r.background, r.background_mix.as_mut());
    });

    header(ed, "Post", "post").show(ui, |ui| {
        let p = &mut scene.post;
        value(ui, ed, "vignette", "post.vignette", &mut p.vignette);
        value(ui, ed, "chromatic", "post.chromatic", &mut p.chromatic);
        value(ui, ed, "grain", "post.grain", &mut p.grain);
        value(ui, ed, "shake", "post.shake", &mut p.shake);
    });

    });

    group(ui, "Music links", "named links to the music, usable by any value above", |ui| {
        if scene.signals.is_empty() {
            ui.small("none yet");
        }
        for (name, v) in &mut scene.signals {
            value(ui, ed, name, &format!("signals.{name}"), v);
        }
    });

    d.changed = ed.changed;
}

/// A top-level group (open by default) with a one-line explanation on hover.
fn group(ui: &mut Ui, title: &str, about: &str, body: impl FnOnce(&mut Ui)) {
    egui::CollapsingHeader::new(RichText::new(title).strong().size(15.0))
        .default_open(true)
        .show(ui, body)
        .header_response
        .on_hover_text(about);
}

/// A collapsible section; its title gets a `*` when something inside changed.
fn header(ed: &Ed, title: &str, path: &str) -> egui::CollapsingHeader<'static> {
    let text = if ed.insp.is_dirty(path) { RichText::new(format!("{title} *")).color(AMBER) } else { RichText::new(title) };
    // A fixed id keeps the open/closed state when the title changes.
    egui::CollapsingHeader::new(text).id_salt(path)
}

/// The kind's number fields marked `inspector: true` in kinds.rs.
fn numbers<E: Entity>(ui: &mut Ui, ed: &mut Ed, p: &str, e: &mut E) {
    for f in E::DESC.numbers.iter().filter(|f| f.inspector) {
        let v = e.number_mut(f.key).expect("DESC.numbers and number_mut() disagree");
        value(ui, ed, f.key, &format!("{p}.{}", f.key), v);
    }
}
