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
mod camera;
mod fractal;
mod haze;
mod pick;
pub mod reset;
mod terrain;
pub mod track;
mod widgets;
use add::*;
use widgets::*;
pub use pick::{nearest, spawner_of, thing_at};
pub use widgets::{
    Follow, Oscillate, StepsCard, follow_value, oscillate_summary, oscillate_value, read_follow, read_oscillate, read_steps, steps_summary, steps_value,
    toggle_follow,
};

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
    /// The camera (opened from the toolbar).
    Camera,
    /// The grid's mountains and valley (toolbar, or from the Grid card).
    Terrain,
    /// The background haze (`container:`, toolbar).
    Haze,
    /// The full-screen fractals (`fractal:`, toolbar).
    Fractal,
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

impl Cards {
    /// Close the open card if its thing is no longer in `scene` (e.g. the
    /// scene file was edited by hand and now has fewer spawners).
    pub fn close_if_gone(&mut self, scene: &Scene) {
        if let Some(open) = self.open
            && list_and_id(scene, open).is_none()
        {
            self.open = None;
        }
    }
}

/// How close (in points) a click must be to a thing to pick it.
pub const PICK_RADIUS: f32 = 30.0;

/// The top menu: Open track, + Add, Save (with the unsaved dot), Advanced.
pub fn toolbar(ctx: &Context, cards: &mut Cards, insp: &mut Inspector, d: &mut InspectorData, centre: [f32; 3], track: &mut track::TrackPanel) {
    let shortcut = ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::S));
    egui::Area::new(egui::Id::unique("toolbar")).anchor(Align2::RIGHT_TOP, [-12.0, 12.0]).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.horizontal(|ui| {
                track::track_buttons(ui, track);
                if let Some(scene) = &mut d.scene {
                    ui.menu_button("+ Add", |ui| {
                        let mut menu: Vec<_> = kinds::KINDS.iter().map(|k| (k.menu_label, k.list)).collect();
                        if scene.lattice.is_none() {
                            menu.push(("Grid", "lattice"));
                        }
                        menu.extend([("Well that appears on a sound", "spawn-well"), ("Spark burst on a sound", "spawn-spark"), ("Swirl on a sound", "spawn-swirl"), ("White hole", "spawn-white")]);
                        for (label, kind) in menu {
                            if kind == "spawn-well" {
                                ui.separator();
                            }
                            // A full list: the button is greyed out and says why.
                            let full = full_hint(scene, kind);
                            let button = ui.add_enabled(full.is_none(), egui::Button::new(label));
                            let button = match &full {
                                Some(hint) => button.on_disabled_hover_text(hint),
                                None => button,
                            };
                            if button.clicked() {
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
                if ui.selectable_label(cards.open == Some(Thing::Scene), "🎨 Scene").on_hover_text("background, glow, grain").clicked() {
                    cards.open = if cards.open == Some(Thing::Scene) { None } else { Some(Thing::Scene) };
                }
                if ui.selectable_label(cards.open == Some(Thing::Camera), "🎥 Camera").on_hover_text("home view, moves with the stereo, full turns").clicked() {
                    cards.open = if cards.open == Some(Thing::Camera) { None } else { Some(Thing::Camera) };
                }
                if ui.selectable_label(cards.open == Some(Thing::Haze), "🌫 Haze").on_hover_text("the soft background haze the world is held inside").clicked() {
                    cards.open = if cards.open == Some(Thing::Haze) { None } else { Some(Thing::Haze) };
                }
                if ui.selectable_label(cards.open == Some(Thing::Fractal), "❄ Fractal").on_hover_text("an endlessly detailed pattern behind everything").clicked() {
                    cards.open = if cards.open == Some(Thing::Fractal) { None } else { Some(Thing::Fractal) };
                }
                if ui.selectable_label(cards.open == Some(Thing::Terrain), "⛰ Land").on_hover_text("mountains on the grid and the winding valley the camera follows").clicked() {
                    cards.open = if cards.open == Some(Thing::Terrain) { None } else { Some(Thing::Terrain) };
                }
                ui.separator();
                if let Some(scene) = &mut d.scene
                    && ui.button("Reset all").on_hover_text(format!("{}: every card", reset::HOVER)).clicked()
                    && reset::reset(insp, scene, d.path.as_deref(), &[String::new()])
                {
                    // Things may come back or go: their cards' numbers change.
                    cards.open = None;
                    d.changed = true;
                    d.release_view = true;
                }
                ui.toggle_value(&mut cards.advanced, "⚙ Advanced");
            });
            if let Some(m) = &insp.message {
                ui.colored_label(Color32::from_rgb(255, 90, 90), m);
            }
        });
    });
}

/// The Scene card: background, glow, exposure, grain, vignette and grid
/// (the camera has its own card).
fn scene_card(ui: &mut Ui, ed: &mut Ed, scene: &mut Scene) {
    ui.horizontal(|ui| {
        // A `{ mix: ... }` background follows the music: a picker here
        // would save over it with one colour, so only say so.
        if scene.render.background_mix.is_some() {
            ui.label("background: a mix of two colours (edit in the file)");
        } else {
            if ui.color_edit_button_rgb(&mut scene.render.background).changed() {
                ed.mark_field("render.background".into());
            }
            ui.label("background");
        }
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
    if let Some(l) = &mut scene.lattice {
        number(ui, ed, "grid brightness", &mut l.intensity, 0.0..=2.0);
    }
    // `world:`: the very big, very gentle saddle the whole world bends into.
    ui.separator();
    number(ui, ed, "How much the world bends", &mut scene.world.bend, 0.0..=1.0);
    number(ui, ed, "How big the bend is (bigger is gentler)", &mut scene.world.bend_radius, 5.0..=500.0);
    number(ui, ed, "Which way the world bends up (degrees from ahead)", &mut scene.world.bend_angle, -180.0..=180.0);
    // `fluid.doppler`, `fluid.horizon_fade`, `fluid.glow_cap`: how the
    // matter is shaded (colour and brightness only).
    if let Some(f) = &mut scene.fluid {
        ui.separator();
        number(ui, ed, "How much the dust's colour follows its motion", &mut f.doppler, 0.0..=1.0);
        number(ui, ed, "How fast it must move for the full colour change", &mut f.doppler_speed, 0.05..=3.0);
        number(ui, ed, "How much far-away dust fades out", &mut f.horizon_fade, 0.0..=1.0);
        number(ui, ed, "How far away the fade starts", &mut f.horizon_start, 0.0..=20.0);
        number(ui, ed, "How far away the fade is complete", &mut f.horizon_end, 0.0..=30.0);
        number(ui, ed, "How much bright clumps of dust are held back", &mut f.glow_cap, 0.0..=1.0);
        // Galaxies round strong black holes (all 0 = off).
        number(ui, ed, "How much matter keeps swirling round a black hole", &mut f.keep_swirl, 0.0..=1.0);
        number(ui, ed, "How wide a black hole's swirling disc is", &mut f.swirl_size, 0.0..=6.0);
        number(ui, ed, "How many spiral arms", &mut f.arms, 0.0..=4.0);
        number(ui, ed, "How strong the spiral arms are", &mut f.arm_strength, 0.0..=0.5);
        number(ui, ed, "How tightly the arms wind", &mut f.arm_wind, 0.0..=6.0);
        number(ui, ed, "How fast the arms turn (turns per minute)", &mut f.arm_speed, 0.0..=6.0);
        // `fluid.settle`: dust from high or low sources glides onto the sheet.
        number(ui, ed, "How slowly dust from above and below sinks onto the grid (0 = at once)", &mut f.settle, 0.0..=2.0);
    }
}

/// Hover rings, click picking and the open card.
pub fn cards(ctx: &Context, cards: &mut Cards, insp: &mut Inspector, d: &mut InspectorData, markers: &[Marker]) {
    let Some(scene) = &mut d.scene else { return };
    // Clicks on egui's own windows/buttons are not clicks on the scene.
    let over_ui = ctx.is_pointer_over_egui();
    let hovered = ctx.pointer_hover_pos().filter(|_| !over_ui).and_then(|p| nearest(markers, [p.x, p.y], PICK_RADIUS));
    let painter = ctx.layer_painter(egui::LayerId::background());
    // Only while the mouse is moving: a pointer resting over the picture
    // would otherwise flash rings round everything drifting under it.
    let mouse_moving = ctx.input(|i| i.pointer.time_since_last_movement()) < 1.5;
    if let (Some(i), true) = (hovered, mouse_moving) {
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
    // The open thing may be gone (e.g. the scene file was edited by hand and
    // now has fewer wells or spawners). Then just close the card.
    if list_and_id(scene, open).is_none() {
        cards.open = None;
        return;
    }
    let screen = ctx.content_rect();
    // A spawner with nothing alive right now, the Scene card, or a grid whose
    // centre is off screen: top right.
    let pos = match markers.iter().find(|m| m.thing == open) {
        Some(m) => {
            painter.circle_stroke(Pos2::from(m.pos), 22.0, Stroke::new(2.5, crate::overlay::ACCENT));
            m.pos
        }
        None if matches!(open, Thing::Spawner(_) | Thing::Scene | Thing::Camera | Thing::Grid | Thing::Terrain | Thing::Haze | Thing::Fractal) => [screen.max.x - 360.0, screen.min.y + 80.0],
        None => return,
    };

    let mut ed = Ed { insp, changed: false, choices: follow_choices(&d.sounds, &d.signals), sounds: d.sounds.clone() };
    let mut action = None;
    let title = match (open, list_and_id(scene, open)) {
        (Thing::Scene, _) => "Scene".into(),
        (Thing::Camera, _) => "Camera".into(),
        (Thing::Terrain, _) => "Land".into(),
        (Thing::Haze, _) => "Background haze".into(),
        (Thing::Fractal, _) => "Fractal".into(),
        (Thing::Spawner(_), Some((_, id))) => format!("{id} (appears on a sound)"),
        (_, Some((_, id))) if !id.is_empty() => id,
        _ => "Grid".into(),
    };
    // Beside the thing; flipped to the left near the right edge.
    let x = if pos[0] + 360.0 > screen.max.x { pos[0] - 370.0 } else { pos[0] + 36.0 };
    let y = (pos[1] - 40.0).clamp(screen.min.y + 8.0, (screen.max.y - 340.0).max(8.0));
    egui::Window::new(title).id(egui::Id::unique("card")).fixed_pos([x, y]).collapsible(false).resizable(false).show(ctx, |ui| {
        match open {
            Thing::Spawner(i) => {
                let Some(sp) = scene.spawners.get_mut(i) else { return };
                spawner_card(ui, &mut ed, &d.sounds, i, sp)
            }
            Thing::Scene => scene_card(ui, &mut ed, scene),
            Thing::Camera => camera::camera_card(ui, &mut ed, scene, &d.voices),
            Thing::Terrain => terrain::terrain_card(ui, &mut ed, scene),
            Thing::Haze => haze::haze_card(ui, &mut ed, scene),
            Thing::Fractal => fractal::fractal_card(ui, &mut ed, scene),
            Thing::Well(i) => {
                let Some(s) = scene.sinks.get_mut(i) else { return };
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
            }
            Thing::Emitter(i) => {
                let Some(e) = scene.emitters.get_mut(i) else { return };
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
                if ui.checkbox(&mut e.grounded, "Stays on the land").on_hover_text("wells, swirls and the wind don't move its particles: for rivers, moss, paths").changed() {
                    ed.mark_field(format!("emitters[{i}].grounded"));
                }
            }
            Thing::Swirl(i) => {
                let Some(v) = scene.vortices.get_mut(i) else { return };
                sliders(ui, &mut ed, v, Vortex::DESC.card);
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
                // `lattice.thin_even`: far cells fade as squares.
                if ui
                    .checkbox(&mut l.thin_even, "Fade far lines evenly in both directions")
                    .on_hover_text("far away, the lines across the view and the lines towards the horizon fade out together, so the far grid fades as whole squares; off = each line fades by its own gap (needs a crowd fade, `thin`)")
                    .changed()
                {
                    ed.mark_field("lattice.thin_even".into());
                }
                // `lattice.hole_tint`: colour shift down wells and up spikes.
                if ui
                    .add(egui::Slider::new(&mut l.hole_tint, 0.0..=1.0).text("How much the lines change colour near holes"))
                    .on_hover_text("down a black hole's funnel the lines warm towards the first colour below, up a white hole's spike they cool towards the second; 0 = off")
                    .changed()
                {
                    ed.mark_field("lattice.hole_tint".into());
                }
                // `lattice.core`: the black sphere at the bottom of every black hole.
                if ui
                    .add(egui::Slider::new(&mut l.core_size, 0.0..=1.0).text("How big a black hole's dark core is"))
                    .on_hover_text("a solid black ball at the bottom of every black hole's funnel that hides everything inside and behind it; its radius as a share of the funnel's depth, so it grows with the hole; 0 = off")
                    .changed()
                {
                    ed.mark_field("lattice.core".into());
                }
                if ui
                    .add(egui::Slider::new(&mut l.core_ring, 0.0..=2.0).text("How bright the ring at its edge is"))
                    .on_hover_text("a thin warm-white ring of light just outside the dark core's edge; 0 = none")
                    .changed()
                {
                    ed.mark_field("lattice.core".into());
                }
                let glow_sliders = [
                    (&mut l.core_glow, 0.0..=3.0, "How brightly a feeding black hole's edge glows", "a soft amber-gold halo round the dark core (the disc colour, warm white at the very edge), as bright as the hole is swallowing matter right now; a starving hole stays pure black; 0 = off"),
                    (&mut l.core_lopsided, 0.0..=1.0, "How lopsided the glow is (brighter where matter comes towards us)", "the swirling matter is brighter on the side where it comes towards the camera and dimmer where it goes away (a crescent); seen from straight above it is even; 0 = even all round"),
                    (&mut l.core_width, 0.01..=0.3, "How wide the glow is", "how far the glow reaches out from the core's edge, as a share of its radius"),
                    (&mut l.core_fade_grid, 0.0..=1.0, "Fade the grid lines into the dark core", "grid lines fade out as they near a core, over this share of its radius, so the funnel ends in the dark instead of a bright squeezed circle; 0 = off"),
                ];
                for (v, range, text, hover) in glow_sliders {
                    if ui.add(egui::Slider::new(v, range).text(text)).on_hover_text(hover).changed() {
                        ed.mark_field("lattice.core".into());
                    }
                }
                ui.horizontal(|ui| {
                    if ui.color_edit_button_rgb(&mut l.well_color).changed() {
                        ed.mark_field("lattice.well_color".into());
                    }
                    ui.label("Colour deep in a black hole");
                });
                ui.horizontal(|ui| {
                    if ui.color_edit_button_rgb(&mut l.spike_color).changed() {
                        ed.mark_field("lattice.spike_color".into());
                    }
                    ui.label("Colour at a white hole's tip");
                });
                number(ui, &mut ed, "sway", &mut l.wave_amplitude, 0.0..=0.1);
                number(ui, &mut ed, "sway speed (slower ← → faster)", &mut l.wave_speed, 0.0..=4.0);
                // Drift: where the grid sits (follow the music to make it
                // lean), and an endless scroll in lines per beat.
                let [px, py, _] = &mut l.pos;
                number_with(ui, &mut ed, "Drift sideways", px, -1.0..=1.0, &drift_presets(0, &d.signals));
                number_with(ui, &mut ed, "Drift forwards", py, -1.0..=1.0, &drift_presets(1, &d.signals));
                let [sx, sy] = &mut l.scroll;
                number(ui, &mut ed, "scroll speed sideways (lines/beat)", sx, -2.0..=2.0);
                number(ui, &mut ed, "scroll speed forwards (lines/beat)", sy, -2.0..=2.0);
                // `lattice.feed.wide`: finer grid spreading from feeding wells.
                if let Some(f) = &mut l.feed {
                    let mut plain = |ui: &mut Ui, label: &str, key: &str, x: &mut f32, range: std::ops::RangeInclusive<f32>, hover: &str| {
                        if ui.add(egui::Slider::new(x, range).text(label)).on_hover_text(hover).changed() {
                            ed.mark_field(format!("lattice.feed.{key}"));
                        }
                    };
                    plain(ui, "How fast finer grid spreads", "wide", &mut f.wide, 0.0..=2.0, "how fast (units a second) the division (cells split in two, then four) travels out from a well that swallows matter, over the whole grid; 0 = only a patch round the well");
                    plain(ui, "How slowly it relaxes (s)", "relax", &mut f.relax, 1.0..=120.0, "seconds the whole grid takes to go back to normal once a wave has crossed it; new waves start once it has");
                    plain(ui, "How hard holes squeeze the grid", "inflow", &mut f.inflow, 0.0..=1.0, "the grid lines round each pulling well are pulled in towards it, bunched up so the grid looks finer there; the more a hole feeds, the tighter it squeezes (0.5 = cells a quarter as wide at the core); 0 = off");
                    plain(ui, "How slowly it lets go", "letgo", &mut f.letgo, 0.5..=60.0, "seconds a hole takes to let the grid go back to normal once it stops feeding");
                    plain(ui, "How much dust black holes send back out", "radiate", &mut f.radiate, 0.0..=1000.0, "most faint grains a second a black hole sends back out (Hawking-like); it only gives back matter it has swallowed; 0 = none");
                    plain(ui, "How much a black hole gives back of what it swallowed", "give_back", &mut f.give_back, 0.0..=1.0, "share of the matter a black hole has actually swallowed that it sends back out as faint grains; a hole that has eaten nothing sends nothing");
                }
                let label = if l.terrain.is_some() { "⛰ Mountains and valley…" } else { "⛰ Add mountains…" };
                if ui.button(label).clicked() {
                    action = Some("land");
                }
            }
        }
        ui.separator();
        ui.horizontal(|ui| {
            if !matches!(open, Thing::Grid | Thing::Scene | Thing::Camera | Thing::Terrain | Thing::Haze | Thing::Fractal) {
                // A full list: Duplicate is greyed out and says why.
                let full = list_and_id(scene, open).and_then(|(list, _)| full_hint(scene, list));
                let button = ui.add_enabled(full.is_none(), egui::Button::new("Duplicate"));
                let button = match &full {
                    Some(hint) => button.on_disabled_hover_text(hint),
                    None => button,
                };
                if button.clicked() {
                    action = Some("dup");
                }
            }
            if !matches!(open, Thing::Scene | Thing::Camera | Thing::Terrain | Thing::Haze | Thing::Fractal) && ui.button("Remove").clicked() {
                action = Some("remove");
            }
            if ui.button("Reset").on_hover_text(reset::HOVER).clicked() {
                action = Some("reset");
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
        Some("land") => cards.open = Some(Thing::Terrain),
        Some("reset") => {
            let sections = reset::sections(open, scene);
            ed.changed |= reset::reset(ed.insp, scene, d.path.as_deref(), &sections);
            d.release_view |= open == Thing::Camera;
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

    /// The ♪ toggle: a constant becomes a smoothed binding around its
    /// number, reads back as the card shows it, and turns back into the
    /// same constant (keeping its place in the file).
    #[test]
    fn follow_toggle_builds_and_removes_a_binding() {
        let mut c = Value::constant(1.0);
        c.path = "sinks[w].strength".into();
        c.line = 7;
        // Slider 0..4: width 2, so "how much" 0.5 swings by 1.
        let v = toggle_follow(&c, "bass.rms", 2.0);
        assert_eq!(v.source, Source::Signal("bass.rms".into()));
        assert!(matches!(v.ops[..], [Op::Smooth(_), Op::Range(lo, hi)] if lo == 1.0 && hi == 2.0));
        assert_eq!(v.state.len(), v.ops.len());
        assert_eq!((v.path.as_str(), v.line), ("sinks[w].strength", 7));
        assert_eq!(read_follow(&v, 2.0), Some(Follow { signal: "bass.rms".into(), amount: 0.5, smooth: 0.15 }));
        // Off again: the plain number, same place.
        let off = toggle_follow(&v, "bass.rms", 2.0);
        assert_eq!(off.source, Source::Const(1.0));
        assert!(off.ops.is_empty());
        assert_eq!((off.path.as_str(), off.line), ("sinks[w].strength", 7));
        assert_eq!(read_follow(&off, 2.0), None);
        // The beat is a pulse; pan swings both ways around the number.
        let f = |signal: &str| Follow { signal: signal.into(), amount: 1.0, smooth: 0.2 };
        assert_eq!(follow_value(0.3, &f("beat.phase"), 1.0).source, Source::BeatPhase);
        let mut pan = follow_value(0.25, &f("mix.pan"), 0.5);
        assert_eq!(read_follow(&pan, 0.5), Some(f("mix.pan")));
        // Moving the slider moves the centre and keeps how much it follows.
        set_resting(&mut pan, -0.5);
        assert_eq!(resting(&pan), -0.5);
        assert_eq!(read_follow(&pan, 0.5), Some(f("mix.pan")));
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
        let follows: Vec<String> = follow_choices(&names.sounds, &signals).into_iter().map(|c| c.0).collect();
        assert_eq!(follows, ["Whole mix", "Beat", "Bar"]);
        // The grid's drift offers the action always, stereo only if there.
        let drift: Vec<String> = drift_presets(0, &signals).into_iter().map(|c| c.1).collect();
        assert_eq!(drift, ["focus.x"]);
        let appears: Vec<(String, String)> = appears_choices(&names.sounds);
        let labels: Vec<&str> = appears.iter().map(|c| c.0.as_str()).collect();
        assert_eq!(labels, ["Whole mix", "Hausbass NUC (MIDI 1)", "Beat", "Bar", "Section"]);
        assert_eq!(appears[1].1, "midi.ch1");
    }

    /// Clicking a spawned instance opens its spawner's card.
    /// "+ Add > White hole" makes a valid emitter spawner with a store.
    #[test]
    fn white_hole_template_parses() {
        let yaml = spawner_template("spawn-white", "white", "other", [0.0; 3]);
        let text = format!("spawners:\n{}", yaml.lines().map(|l| format!("  {l}\n")).collect::<String>());
        let (scene, _) = parse_scene(&text, "x").unwrap();
        let sp = &scene.spawners[0];
        assert!(sp.store > 0.0 && sp.wander > 0.0 && sp.reach > 0.0 && sp.drain.is_some());
        assert!(matches!(sp.template, Template::Emitter(_)));
    }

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

    /// "Oscillate": every option builds the expected binding and reads back.
    #[test]
    fn oscillate_builds_each_option_and_reads_back() {
        let plain = Oscillate { shape: LfoShape::Tri, period: Period::Bars(8.0), phase: 0.25, amount: 0.25, louder: None };
        let v = oscillate_value(1.0, &plain);
        assert_eq!(v.source, Source::Lfo { shape: LfoShape::Tri, period: Period::Bars(8.0), phase: 0.25 });
        assert!(matches!(&v.ops[..], [Op::Range(lo, hi), Op::Scale(k), Op::Offset(b)]
            if (*lo, *hi) == (-1.0, 1.0) && k.source == Source::Const(0.25) && b.source == Source::Const(1.0)));
        assert_eq!(v.state.len(), v.ops.len());
        assert_eq!(read_oscillate(&v), Some((plain.clone(), 1.0)));
        // Each shape and unit survives the trip.
        for shape in [LfoShape::Sine, LfoShape::Saw, LfoShape::Square, LfoShape::Noise] {
            let o = Oscillate { shape, period: Period::Beats(2.0), ..plain.clone() };
            assert_eq!(read_oscillate(&oscillate_value(0.0, &o)), Some((o, 0.0)));
        }
        // Louder: "how far" becomes the sound's smoothed loudness times the amount.
        let loud = Oscillate { louder: Some("mix.rms".into()), ..plain.clone() };
        let v = oscillate_value(1.0, &loud);
        let Op::Scale(k) = &v.ops[1] else { panic!() };
        assert_eq!(k.source, Source::Signal("mix.rms".into()));
        assert!(matches!(k.ops[..], [Op::Smooth(_), Op::Range(z, a)] if z == 0.0 && a == 0.25));
        assert_eq!(read_oscillate(&v), Some((loud, 1.0)));
        // The slider moves the centre; the swing stays.
        let mut m = oscillate_value(1.0, &plain);
        set_resting(&mut m, 3.0);
        assert_eq!(resting(&m), 3.0);
        assert_eq!(read_oscillate(&m), Some((plain, 3.0)));
        // Not ours: a follow binding, a plain LFO.
        assert_eq!(read_oscillate(&Value::constant(1.0)), None);
        assert_eq!(read_oscillate(&follow_value(0.0, &Follow { signal: "bass.rms".into(), amount: 1.0, smooth: 0.1 }, 1.0)), None);
    }

    #[test]
    fn oscillate_summary_reads_like_a_sentence() {
        let o = Oscillate { shape: LfoShape::Sine, period: Period::Bars(8.0), phase: 0.0, amount: 0.25, louder: None };
        assert_eq!(summary(&oscillate_value(0.0, &o)), "swings every 8 bars · ±0.25");
        let o = Oscillate { louder: Some("mix.rms".into()), period: Period::Beats(1.0), ..o };
        assert_eq!(summary(&oscillate_value(0.0, &o)), "swings every 1 beat · ±0.25 · wider when Whole mix is loud");
    }

    /// Saved to YAML and loaded again, the card still sees its oscillation.
    #[test]
    fn oscillate_survives_a_save() {
        use crate::scene_file::{EditOrigin, parse_scene, save_edits, with_value};
        let text = "render:\n  exposure: 1.2   # bright\n";
        let (mut scene, _) = parse_scene(text, "scene.yaml").unwrap();
        for louder in [None, Some("mix.rms".to_string())] {
            let o = Oscillate { shape: LfoShape::Saw, period: Period::Bars(8.0), phase: 0.5, amount: 0.3, louder };
            with_value(&mut scene, "render.exposure", |v| *v = Value { path: v.path.clone(), line: v.line, ..oscillate_value(1.2, &o) }).unwrap();
            let edit = EditOrigin { yaml_path: "render.exposure".into(), line: 0 };
            let (out, _) = save_edits(text, &scene, [edit].iter()).unwrap();
            assert!(out.contains("# bright"), "{out}");
            let (mut again, _) = parse_scene(&out, "scene.yaml").unwrap();
            let back = with_value(&mut again, "render.exposure", |v| read_oscillate(v)).unwrap();
            assert_eq!(back, Some((o, 1.2)), "{out}");
        }
    }
}
