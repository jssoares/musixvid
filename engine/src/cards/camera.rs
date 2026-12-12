//! The Camera card: home view, the stereo moves, full turns and follow.

use super::*;
use crate::inspector_words::friendly;
use egui::{Rect, Sense, Vec2};

/// "Changes at most every" choices.
const EVERY: [(&str, Period); 5] =
    [("beat", Period::Beats(1.0)), ("2 beats", Period::Beats(2.0)), ("bar", Period::Bars(1.0)), ("2 bars", Period::Bars(2.0)), ("4 bars", Period::Bars(4.0))];

/// One plain sentence saying what the moves will do.
pub fn moves_summary(m: &Moves) -> String {
    let v = &m.views;
    let home = match (v.top_down, v.edge_on) {
        (true, true) => "Top-down or a flat line",
        (false, true) => "A flat line",
        _ => "Top-down",
    };
    let away = match (v.banked, v.straight) {
        (true, true) => "banks or goes straight across",
        (true, false) => "banks",
        (false, true) => "goes straight across",
        _ => "stays put",
    };
    let every = EVERY.iter().find(|(_, p)| *p == m.every).map_or("now and then", |(w, _)| w);
    let steer = match m.steer_by.as_deref() {
        None => "never steers".to_string(),
        Some("mix") => format!("{away} towards the side the sound leans"),
        Some(voice) => format!("{away} towards the side the {voice} leans"),
    };
    let mut s = format!("{home} when centred; {steer}, at most once a {every}, over {:.1} s, then back", m.turn_time);
    if m.calmness > 0.0 && m.calm_with_energy {
        s += "; calmer in quiet parts";
    }
    if m.spin.is_some() {
        s += "; full turns on big moments";
    }
    s + "."
}

/// A clickable view tile with a little drawing; returns true when clicked.
fn tile(ui: &mut Ui, on: bool, label: &str, kind: usize) -> bool {
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(64.0, 58.0), Sense::click());
    let p = ui.painter();
    let fg = if on { Color32::from_rgb(120, 200, 255) } else { Color32::from_gray(90) };
    p.rect_stroke(rect, 4.0, Stroke::new(if on { 2.0 } else { 1.0 }, fg), egui::StrokeKind::Inside);
    let box_ = Rect::from_center_size(rect.center() - Vec2::new(0.0, 7.0), Vec2::new(40.0, 28.0));
    let s = Stroke::new(1.0, fg);
    let c = box_.center();
    match kind {
        // Top-down: a square grid, stream coming from the top.
        0 => {
            for i in 0..4 {
                let f = i as f32 / 3.0;
                p.line_segment([box_.left_top() + Vec2::new(40.0 * f, 0.0), box_.left_bottom() + Vec2::new(40.0 * f, 0.0)], s);
                p.line_segment([box_.left_top() + Vec2::new(0.0, 28.0 * f), box_.right_top() + Vec2::new(0.0, 28.0 * f)], s);
            }
        }
        // Banked: a grid in perspective.
        1 => {
            for i in 0..4 {
                let f = i as f32 / 3.0;
                p.line_segment([Pos2::new(box_.left() + 14.0 + 12.0 * f, box_.top()), Pos2::new(box_.left() + 40.0 * f, box_.bottom())], s);
                p.line_segment([Pos2::new(box_.left() + 14.0 - 14.0 * f, box_.top() + 28.0 * f), Pos2::new(box_.left() + 26.0 + 14.0 * f, box_.top() + 28.0 * f)], s);
            }
        }
        // Straight across: grid lines running sideways, stream from the side.
        2 => {
            for i in 0..4 {
                let y = box_.top() + 28.0 * i as f32 / 3.0;
                p.line_segment([Pos2::new(box_.left(), y), Pos2::new(box_.right(), y)], s);
            }
        }
        // Edge-on: one flat line.
        _ => _ = p.line_segment([Pos2::new(box_.left(), c.y), Pos2::new(box_.right(), c.y)], Stroke::new(2.0, fg)),
    }
    // Arrow: where the stream comes in from.
    let (from, to) = if kind == 0 { (c - Vec2::new(0.0, 16.0), c - Vec2::new(0.0, 4.0)) } else { (c - Vec2::new(26.0, 0.0), c - Vec2::new(12.0, 0.0)) };
    p.arrow(from, to - from, Stroke::new(1.5, Color32::from_rgb(255, 190, 90)));
    p.text(rect.center_bottom() - Vec2::new(0.0, 8.0), Align2::CENTER_CENTER, label, egui::FontId::proportional(10.0), fg);
    resp.on_hover_text("click to use / not use this view").clicked()
}

/// A plain slider for a setting that isn't a `Value` (no ♪ toggle: it is
/// read once per change, so following the music makes no sense).
fn plain(ui: &mut Ui, ed: &mut Ed, label: &str, x: &mut f32, range: std::ops::RangeInclusive<f32>, key: &str) {
    if ui.add(egui::Slider::new(x, range).text(label)).changed() {
        ed.mark_field(format!("camera.moves.{key}"));
    }
}

/// A row of choice buttons; returns the picked index when it changes.
fn choices(ui: &mut Ui, label: &str, names: &[String], current: Option<usize>) -> Option<usize> {
    let mut picked = None;
    ui.horizontal_wrapped(|ui| {
        ui.label(label);
        for (i, n) in names.iter().enumerate() {
            if ui.selectable_label(current == Some(i), n).clicked() && current != Some(i) {
                picked = Some(i);
            }
        }
    });
    picked
}

pub(super) fn camera_card(ui: &mut Ui, ed: &mut Ed, scene: &mut Scene, voices: &[String]) {
    let c = &mut scene.camera;
    // Home view: the orbit's elevation (0 = top-down, more negative = lower).
    if let Position::Orbit { elevation, .. } = &mut c.pos {
        number(ui, ed, "Home view: top-down (0) … low cruise (-80)", elevation, -80.0..=0.0);
    }
    number(ui, ed, "Field of view", &mut c.fov, 20.0..=100.0);
    // Which way is up: keeps the horizon level when the camera steers.
    let ups = [[0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    let up_names = ["Y (flat 2D scenes)".to_string(), "Z (landscapes)".to_string()];
    if let Some(i) = choices(ui, "Up is", &up_names, ups.iter().position(|u| *u == c.up)) {
        c.up = ups[i];
        ed.mark_field("camera.up".into());
    }
    ui.separator();
    let Some(m) = &mut c.moves else {
        if ui.button("Turn on camera moves").on_hover_text("the camera visits the side the sound leans").clicked() {
            c.moves = Some(Moves::default());
            ed.mark_field("camera.moves".into());
        }
        follow(ui, ed, &mut c.follow);
        return;
    };
    ui.label(egui::RichText::new(moves_summary(m)).italics());
    ui.horizontal(|ui| {
        let v = &mut m.views;
        let mut flip = |on: &mut bool, label, kind| {
            if tile(ui, *on, label, kind) {
                *on = !*on;
                true
            } else {
                false
            }
        };
        let a = flip(&mut v.top_down, "top-down", 0);
        let b = flip(&mut v.edge_on, "flat line", 3);
        let cc = flip(&mut v.banked, "banked", 1);
        let d = flip(&mut v.straight, "straight", 2);
        if a || b || cc || d {
            ed.mark_field("camera.moves.views".into());
        }
    });
    // Steer by: the mix's stereo, one voice's, or nothing.
    let mut names = vec!["Stereo".to_string()];
    names.extend(voices.iter().filter(|v| *v != "mix").map(|v| format!("{} stereo", friendly(v))));
    names.push("Off".into());
    let current = match m.steer_by.as_deref() {
        None => names.len() - 1,
        Some("mix") => 0,
        Some(v) => voices.iter().filter(|x| *x != "mix").position(|x| x == v).map_or(0, |i| i + 1),
    };
    if let Some(i) = choices(ui, "Steer by", &names, Some(current)) {
        let others: Vec<&String> = voices.iter().filter(|v| *v != "mix").collect();
        m.steer_by = match i {
            0 => Some("mix".into()),
            i if i == names.len() - 1 => None,
            i => Some(others[i - 1].clone()),
        };
        ed.mark_field("camera.moves.steer_by".into());
    }
    let every_names: Vec<String> = EVERY.iter().map(|(w, _)| w.to_string()).collect();
    if let Some(i) = choices(ui, "Changes at most every", &every_names, EVERY.iter().position(|(_, p)| *p == m.every)) {
        m.every = EVERY[i].1;
        ed.mark_field("camera.moves.every".into());
    }
    // The owner wants this easy to find: how slowly the camera swings round.
    plain(ui, ed, "Turn slowness (seconds per turn)", &mut m.turn_time, 0.5..=30.0, "turn_time");
    let mut flat = m.flat * 100.0;
    plain(ui, ed, "Time spent flat (%)", &mut flat, 0.0..=95.0, "flat");
    m.flat = flat / 100.0;
    number(ui, ed, "Tilt (°)", &mut m.tilt, 0.0..=80.0);
    number(ui, ed, "Swing (°)", &mut m.swing, 0.0..=60.0);
    number(ui, ed, "Bank (roll, °)", &mut m.roll, 0.0..=120.0);
    plain(ui, ed, "Calmer when the track is calm", &mut m.calmness, 0.0..=1.0, "calmness");

    // Full turns.
    ui.separator();
    let mut spin_on = m.spin.is_some();
    if ui.checkbox(&mut spin_on, "Full turns on big moments").changed() {
        m.spin = spin_on.then(Spin::default);
        ed.mark_field("camera.moves.spin".into());
    }
    if let Some(s) = &mut m.spin {
        let mut changed = ui.checkbox(&mut s.on_sections, "Spin on section changes").changed();
        let mut on_hits = s.voice.is_some();
        if ui.checkbox(&mut on_hits, "Spin on strong hits").changed() {
            s.voice = on_hits.then(|| voices.iter().find(|v| *v == "drums").or(voices.first()).cloned().unwrap_or_default());
            changed = true;
        }
        if let Some(voice) = &mut s.voice {
            let names: Vec<String> = voices.iter().map(|v| friendly(v)).collect();
            if let Some(i) = choices(ui, "of", &names, voices.iter().position(|v| v == voice)) {
                *voice = voices[i].clone();
                changed = true;
            }
            changed |= ui.add(egui::Slider::new(&mut s.threshold, 0.0..=1.0).text("How strong a hit")).changed();
        }
        let bars = |p: &Period| if let Period::Bars(n) = p { *n } else { 2.0 };
        let (mut cool, mut time) = (bars(&s.cooldown), bars(&s.time));
        if ui.add(egui::Slider::new(&mut cool, 1.0..=16.0).step_by(1.0).text("How often at most (bars)")).changed() {
            s.cooldown = Period::Bars(cool);
            changed = true;
        }
        if ui.add(egui::Slider::new(&mut time, 0.5..=8.0).step_by(0.5).text("Spin time (bars)")).changed() {
            s.time = Period::Bars(time);
            changed = true;
        }
        changed |= ui.checkbox(&mut s.orbit, "Orbit too (circle round, not just roll)").changed();
        if changed {
            ed.mark_field("camera.moves.spin".into());
        }
    }

    egui::CollapsingHeader::new("Fine tuning").show(ui, |ui| {
        plain(ui, ed, "How small a lean counts", &mut m.sensitivity, 0.001..=0.05, "sensitivity");
        plain(ui, ed, "Compare with the last (s)", &mut m.compare_over, 1.0..=10.0, "compare_over");
        number(ui, ed, "Look sideways", &mut m.shift, 0.0..=2.0);
    });
    ui.separator();
    follow(ui, ed, &mut c.follow);
}

/// The existing follow-camera controls.
fn follow(ui: &mut Ui, ed: &mut Ed, f: &mut Option<crate::scene_file::Follow>) {
    if let Some(fo) = f {
        number(ui, ed, "Follow the action", &mut fo.amount, 0.0..=1.0);
        number(ui, ed, "Zoom in on it (closest)", &mut fo.zoom[0], 0.3..=1.0);
    }
}
