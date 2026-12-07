//! On-screen cards: click a thing in the scene (a well, an emitter, a swirl,
//! the grid) and a small card with a few big controls opens beside it.
//!
//! WHY a second UI next to the Advanced panel: a musician wants to touch what
//! they see, not hunt through a tree of settings. The cards edit the same
//! working copy of the scene as the panel (see `inspector.rs`), so live
//! apply, "unsaved" marks and Save all work the same way.

use egui::{Align2, Color32, Context, Pos2, Stroke, Ui};

use crate::inspector::{Inspector, InspectorData};
use crate::inspector_words::summary;
use crate::scene_file::*;
use crate::scene_file::kinds::{self, CardSlider};

// The card code is split by job; the glob imports below let the files use
// each other's helpers by plain name.
mod add;
mod pick;
mod widgets;
use add::*;
use widgets::*;
pub use pick::{nearest, spawner_of, thing_at};
pub use widgets::{read_reaction, reacts_to};

/// Something in the scene that can be clicked. The number is its position
/// in the scene's list (`sinks`, `emitters`, `vortices`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Thing {
    Well(usize),
    Emitter(usize),
    Swirl(usize),
    Grid,
    /// A spawner (picked by clicking one of the things it made).
    Spawner(usize),
    /// The whole scene's look (opened from the toolbar).
    Scene,
}

/// A thing and where it is drawn on screen (in egui points).
#[derive(Clone, Debug)]
pub struct Marker {
    pub thing: Thing,
    pub pos: [f32; 2],
}

/// Card memory kept between frames.
#[derive(Default)]
pub struct Cards {
    /// The thing whose card is open.
    pub open: Option<Thing>,
    /// Show the full Advanced panel too.
    pub advanced: bool,
}

/// How close (in points) a click must be to a thing to pick it.
pub const PICK_RADIUS: f32 = 30.0;

/// The corner toolbar: + Add, Save (with the unsaved dot), Advanced.
pub fn toolbar(ctx: &Context, cards: &mut Cards, insp: &mut Inspector, d: &mut InspectorData, centre: [f32; 3]) {
    let shortcut = ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::S));
    egui::Area::new(egui::Id::unique("toolbar")).anchor(Align2::RIGHT_TOP, [-12.0, 12.0]).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.horizontal(|ui| {
                if let Some(scene) = &mut d.scene {
                    ui.menu_button("+ Add", |ui| {
                        let mut menu: Vec<_> = kinds::KINDS.iter().map(|k| (k.menu_label, k.list)).collect();
                        if scene.lattice.is_none() {
                            menu.push(("Grid", "lattice"));
                        }
                        menu.extend([("Well that appears on a sound", "spawn-well"), ("Spark burst on a sound", "spawn-spark"), ("Swirl on a sound", "spawn-swirl")]);
                        for (label, kind) in menu {
                            if kind == "spawn-well" {
                                ui.separator();
                            }
                            if ui.button(label).clicked() {
                                cards.open = add(scene, insp, kind, centre, &d.voices);
                                d.changed = true;
                                ui.close();
                            }
                        }
                    });
                }
                let unsaved = insp.unsaved();
                let save = if unsaved { "● Save" } else { "Save" };
                if (ui.add_enabled(unsaved, egui::Button::new(save)).on_hover_text("write your changes into the scene file (Ctrl+S)").clicked() || shortcut) && unsaved {
                    d.save = true;
                }
                if ui.selectable_label(cards.open == Some(Thing::Scene), "🎨 Scene").on_hover_text("background, glow, grain, camera").clicked() {
                    cards.open = if cards.open == Some(Thing::Scene) { None } else { Some(Thing::Scene) };
                }
                ui.toggle_value(&mut cards.advanced, "⚙ Advanced");
            });
            if let Some(m) = &insp.message {
                ui.colored_label(Color32::from_rgb(255, 90, 90), m);
            }
        });
    });
}

/// The Scene card: background, glow, exposure, grain, vignette, grid and
/// camera follow.
fn scene_card(ui: &mut Ui, ed: &mut Ed, scene: &mut Scene) {
    ui.horizontal(|ui| {
        if ui.color_edit_button_rgb(&mut scene.render.background).changed() {
            ed.mark_field("render.background".into());
        }
        ui.label("background");
    });
    for (name, pal) in &mut scene.palette {
        ui.horizontal(|ui| {
            for (j, c) in pal.iter_mut().enumerate() {
                if ui.color_edit_button_rgb(c).changed() {
                    ed.mark_field(format!("palette.{name}[{j}]"));
                }
            }
            ui.label(format!("{name} colours"));
        });
    }
    number(ui, ed, "glow", &mut scene.render.bloom_intensity, 0.0..=3.0);
    number(ui, ed, "exposure", &mut scene.render.exposure, 0.1..=4.0);
    number(ui, ed, "grain", &mut scene.post.grain, 0.0..=0.5);
    number(ui, ed, "vignette", &mut scene.post.vignette, 0.0..=1.5);
    if let Some(fo) = &mut scene.camera.follow {
        number(ui, ed, "camera follows the action", &mut fo.amount, 0.0..=1.0);
    }
    if let Some(l) = &mut scene.lattice {
        number(ui, ed, "grid brightness", &mut l.intensity, 0.0..=2.0);
    }
}

/// Hover rings, click picking and the open card.
pub fn cards(ctx: &Context, cards: &mut Cards, insp: &mut Inspector, d: &mut InspectorData, markers: &[Marker]) {
    let Some(scene) = &mut d.scene else { return };
    // Clicks on egui's own windows/buttons are not clicks on the scene.
    let over_ui = ctx.is_pointer_over_egui();
    let hovered = ctx.pointer_hover_pos().filter(|_| !over_ui).and_then(|p| nearest(markers, [p.x, p.y], PICK_RADIUS));
    let painter = ctx.layer_painter(egui::LayerId::background());
    if let Some(i) = hovered {
        painter.circle_stroke(Pos2::from(markers[i].pos), 22.0, Stroke::new(2.0, Color32::from_white_alpha(140)));
    }
    if ctx.input(|i| i.pointer.primary_clicked()) && !over_ui {
        cards.open = match hovered {
            Some(i) => Some(markers[i].thing),
            // The grid fills the whole background, so a click on "nothing"
            // is a click on the grid. A second click on nothing closes it.
            None if cards.open.is_none() && scene.lattice.is_some() => Some(Thing::Grid),
            None => None,
        };
    }
    let Some(open) = cards.open else { return };
    let screen = ctx.content_rect();
    // A spawner with nothing alive right now, the Scene card, or a grid whose
    // centre is off screen: top right.
    let pos = match markers.iter().find(|m| m.thing == open) {
        Some(m) => {
            painter.circle_stroke(Pos2::from(m.pos), 22.0, Stroke::new(2.5, crate::overlay::ACCENT));
            m.pos
        }
        None if matches!(open, Thing::Spawner(_) | Thing::Scene | Thing::Grid) => [screen.max.x - 360.0, screen.min.y + 80.0],
        None => return,
    };

    let mut ed = Ed { insp, changed: false };
    let mut action = None;
    let title = match (open, list_and_id(scene, open)) {
        (Thing::Scene, _) => "Scene".into(),
        (Thing::Spawner(_), Some((_, id))) => format!("{id} (appears on a sound)"),
        (_, Some((_, id))) if !id.is_empty() => id,
        _ => "Grid".into(),
    };
    // Beside the thing; flipped to the left near the right edge.
    let x = if pos[0] + 360.0 > screen.max.x { pos[0] - 370.0 } else { pos[0] + 36.0 };
    let y = (pos[1] - 40.0).clamp(screen.min.y + 8.0, (screen.max.y - 340.0).max(8.0));
    egui::Window::new(title).id(egui::Id::unique("card")).fixed_pos([x, y]).collapsible(false).resizable(false).show(ctx, |ui| {
        match open {
            Thing::Spawner(i) => spawner_card(ui, &mut ed, &d.sounds, &d.signals, i, &mut scene.spawners[i]),
            Thing::Scene => scene_card(ui, &mut ed, scene),
            Thing::Well(i) => {
                let s = &mut scene.sinks[i];
                sliders(ui, &mut ed, s, Sink::DESC.card);
                if let Some(b) = &mut s.body {
                    hue(ui, &mut ed, &mut b.color);
                    number(ui, &mut ed, "wobble", &mut b.wobble, 0.0..=0.5);
                }
                if ui.checkbox(&mut s.absorb, "Swallows matter").on_hover_text("particles that reach it are held and make it heavier").changed() {
                    ed.mark_field(format!("sinks[{i}].absorb"));
                }
                if s.absorb {
                    number(ui, &mut ed, "holds for (seconds)", &mut s.hold, 0.5..=30.0);
                }
                reacts(ui, &mut ed, &d.sounds, &d.signals, &mut s.strength);
            }
            Thing::Emitter(i) => {
                let e = &mut scene.emitters[i];
                // Shape and colour pickers go after the first slider ("amount").
                let (first, rest) = Emitter::DESC.card.split_at(1);
                sliders(ui, &mut ed, e, first);
                ui.horizontal(|ui| {
                    ui.label("shape");
                    for s in ParticleShape::ALL {
                        if ui.selectable_label(e.shape == s, s.name()).clicked() && e.shape != s {
                            e.shape = s;
                            ed.mark_field(format!("emitters[{i}].shape"));
                        }
                    }
                });
                hue(ui, &mut ed, &mut e.color);
                sliders(ui, &mut ed, e, rest);
                reacts(ui, &mut ed, &d.sounds, &d.signals, &mut e.rate);
            }
            Thing::Swirl(i) => {
                let v = &mut scene.vortices[i];
                sliders(ui, &mut ed, v, Vortex::DESC.card);
                reacts(ui, &mut ed, &d.sounds, &d.signals, &mut v.strength);
            }
            Thing::Grid => {
                let Some(l) = &mut scene.lattice else { return };
                number(ui, &mut ed, "brightness", &mut l.intensity, 0.0..=2.0);
                number(ui, &mut ed, "spacing", &mut l.spacing, 0.02..=0.5);
                ui.horizontal(|ui| {
                    if ui.color_edit_button_rgb(&mut l.color).changed() {
                        ed.mark_field("lattice.color".into());
                    }
                    ui.label("colour");
                });
                number(ui, &mut ed, "sag into wells", &mut l.wells, 0.0..=1.0);
                ui.label("sway");
                reacts(ui, &mut ed, &d.sounds, &d.signals, &mut l.wave_amplitude);
            }
        }
        ui.separator();
        ui.horizontal(|ui| {
            if !matches!(open, Thing::Grid | Thing::Scene) && ui.button("Duplicate").clicked() {
                action = Some("dup");
            }
            if open != Thing::Scene && ui.button("Remove").clicked() {
                action = Some("remove");
            }
            if ui.button("Close").clicked() {
                action = Some("close");
            }
        });
    });
    match action {
        Some("dup") => {
            cards.open = duplicate(scene, ed.insp, open).or(cards.open);
            ed.changed = true;
        }
        Some("remove") => {
            remove(scene, ed.insp, open);
            cards.open = None;
            ed.changed = true;
        }
        Some(_) => cards.open = None,
        None => {}
    }
    d.changed |= ed.changed;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nearest_picks_closest_within_radius() {
        let m = |x, y| Marker { thing: Thing::Grid, pos: [x, y] };
        let markers = [m(100.0, 100.0), m(120.0, 100.0), m(400.0, 400.0)];
        assert_eq!(nearest(&markers, [115.0, 101.0], PICK_RADIUS), Some(1));
        assert_eq!(nearest(&markers, [95.0, 100.0], PICK_RADIUS), Some(0));
        assert_eq!(nearest(&markers, [250.0, 250.0], PICK_RADIUS), None);
        assert_eq!(nearest(&[], [0.0, 0.0], PICK_RADIUS), None);
    }

    #[test]
    fn reacts_to_builds_a_smoothed_binding() {
        let v = reacts_to(1.0, Some("bass.rms"), 0.5);
        assert_eq!(v.source, Source::Signal("bass.rms".into()));
        assert!(matches!(v.ops[..], [Op::Smooth(_), Op::Range(lo, hi)] if lo == 1.0 && hi == 2.0));
        assert_eq!(v.state.len(), v.ops.len());
        // And it reads back as what the card shows.
        assert_eq!(read_reaction(&v), (Some("bass.rms"), 1.0, 0.5));
        // "None" is a plain number; the beat is a pulse.
        assert_eq!(reacts_to(0.3, None, 1.0).source, Source::Const(0.3));
        assert_eq!(reacts_to(0.3, Some("beat.phase"), 1.0).source, Source::BeatPhase);
        // Moving the resting number keeps how much it reacts.
        let mut v = v;
        set_resting(&mut v, 2.0);
        assert_eq!(read_reaction(&v).1, 2.0);
        assert!(matches!(v.ops[1], Op::Range(2.0, 3.0)));
    }

    /// A `--no-stems` + MIDI bundle: the lists show only what it has.
    #[test]
    fn sound_lists_come_from_the_bundle() {
        let m = crate::analysis::parse_manifest(
            r#"{"format": "musixvid-analysis", "version": 1,
            "source": {"file": "x.wav", "sha256": "a", "duration_s": 1.0, "sample_rate": 48000, "channels": 2},
            "signal_rate_hz": 100, "frames": 100,
            "voices": [{"id": "mix", "source": "mix"},
                       {"id": "midi.ch1", "source": "midi", "channel": 1, "name": "Hausbass NUC"}],
            "signals": [{"name": "mix.rms", "file": "m.f32", "channels": 1}],
            "events": {"mix": [], "midi.ch1": []}}"#,
        )
        .unwrap();
        let names = Names::from_manifest(&m);
        let signals: Vec<String> = names.signals.iter().cloned().collect();
        let reacts: Vec<String> = reacts_choices(&names.sounds, &signals).into_iter().map(|c| c.0).collect();
        assert_eq!(reacts, ["None", "Whole mix", "Beat", "Bar"]);
        let appears: Vec<(String, String)> = appears_choices(&names.sounds);
        let labels: Vec<&str> = appears.iter().map(|c| c.0.as_str()).collect();
        assert_eq!(labels, ["Whole mix", "Hausbass NUC (MIDI 1)", "Beat", "Bar", "Section"]);
        assert_eq!(appears[1].1, "midi.ch1");
    }

    /// Clicking a spawned instance opens its spawner's card.
    #[test]
    fn picking_an_instance_resolves_to_its_spawner() {
        let mut yaml = String::from("sinks:\n");
        yaml += &template("sinks", "fixed", [0.0; 3]).lines().map(|l| format!("  {l}\n")).collect::<String>();
        yaml += "spawners:\n";
        for (kind, id) in [("spawn-swirl", "a"), ("spawn-well", "b")] {
            yaml += &spawner_template(kind, id, "bass", [0.0; 3]).lines().map(|l| format!("  {l}\n")).collect::<String>();
        }
        let (scene, _) = parse_scene(&yaml, "x").unwrap();
        assert_eq!(thing_at(&scene, "sinks", 0, "fixed"), Some(Thing::Well(0)));
        assert_eq!(thing_at(&scene, "sinks", 1, "b#3"), Some(Thing::Spawner(1)));
        assert_eq!(thing_at(&scene, "vortices", 0, ""), Some(Thing::Spawner(0)));
        assert_eq!(thing_at(&scene, "emitters", 0, ""), None);
    }

    #[test]
    fn templates_parse() {
        for kind in ["sinks", "emitters", "vortices", "lattice"] {
            let yaml = template(kind, "x", [0.0, 0.5, 0.0]);
            assert!(parse_template(kind, &yaml).is_some(), "{kind}");
        }
        for kind in ["spawn-well", "spawn-spark", "spawn-swirl"] {
            let yaml = spawner_template(kind, "x", "bass", [0.0, 0.5, 0.0]);
            let s = parse_template("spawners", &yaml).unwrap_or_else(|| panic!("{kind}: {yaml}"));
            assert_eq!(s.spawners.len(), 1, "{kind}");
        }
    }
}
