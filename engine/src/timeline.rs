//! The timeline strip along the bottom of the live window: song sections,
//! bar ticks, a loudness line, faint event markers (drive releases, wells)
//! and the playhead. Click or drag to jump. Live app only: it is part of the
//! overlay, so it hides with TAB and never reaches --snapshot/--video.

use crate::analysis::Analysis;
use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, Vec2};

/// How tall the strip is, in points.
pub const HEIGHT: f32 = 40.0;
/// Loudness samples kept for the sparkline.
const LOUD_BUCKETS: usize = 600;

/// Everything the strip shows that does not change from frame to frame.
#[derive(Default)]
pub struct Timeline {
    pub duration_s: f64,
    /// (start, end, label, tint index): repeated labels share a tint.
    pub sections: Vec<(f64, f64, String, usize)>,
    pub bars: Vec<f64>,
    /// Peak mix loudness per bucket, 0..1.
    pub loud: Vec<f32>,
    /// (time, true = drive release / false = well, spawner id).
    pub marks: Vec<(f64, u8, String)>,
    /// Runtime generation the marks were made for.
    pub marks_gen: Option<u64>,
    pub show_marks: bool,
}

/// What the user asked for on the strip this frame.
#[derive(Default)]
pub struct Action {
    pub seek: Option<f64>,
    pub toggle_play: bool,
}

impl Timeline {
    pub fn new(a: &Analysis) -> Timeline {
        let m = &a.manifest;
        let duration_s = a.duration_s();
        let mut labels: Vec<&str> = Vec::new();
        let sections = m
            .sections
            .iter()
            .map(|s| {
                let tint = labels.iter().position(|l| *l == s.label).unwrap_or_else(|| {
                    labels.push(&s.label);
                    labels.len() - 1
                });
                (s.start_s, s.end_s, s.label.clone(), tint)
            })
            .collect();
        let loud = match a.signals.get("mix.rms") {
            Some(sig) if duration_s > 0.0 => {
                let mut v: Vec<f32> = (0..LOUD_BUCKETS)
                    .map(|b| {
                        (0..4)
                            .map(|k| sig.sample(duration_s * (b as f64 * 4.0 + k as f64 + 0.5) / (LOUD_BUCKETS as f64 * 4.0), 0))
                            .fold(0.0f32, f32::max)
                    })
                    .collect();
                let peak = v.iter().copied().fold(0.0f32, f32::max);
                if peak > 0.0 {
                    v.iter_mut().for_each(|x| *x /= peak);
                }
                v
            }
            _ => Vec::new(),
        };
        Timeline { duration_s, sections, bars: m.downbeats_s.clone(), loud, marks: Vec::new(), marks_gen: None, show_marks: true }
    }

    /// Replace the event markers with `marks` from the scene's spawners.
    pub fn set_marks(&mut self, gen_: u64, marks: Vec<(String, u8, Vec<f64>)>) {
        self.marks = marks.into_iter().flat_map(|(id, kind, ts)| ts.into_iter().map(move |t| (t, kind, id.clone()))).collect();
        self.marks.sort_by(|a, b| a.0.total_cmp(&b.0));
        self.marks_gen = Some(gen_);
    }
}

/// Timeline mark kinds (see `SceneRuntime::spawn_marks`).
pub const MARK_WELL: u8 = 0;
pub const MARK_DRIVE: u8 = 1;
pub const MARK_WHITE: u8 = 2;

/// Muted section tints (repeated labels share one).
const TINTS: [Color32; 6] = [
    Color32::from_rgb(70, 95, 140),
    Color32::from_rgb(120, 80, 130),
    Color32::from_rgb(70, 120, 100),
    Color32::from_rgb(140, 105, 60),
    Color32::from_rgb(130, 70, 75),
    Color32::from_rgb(85, 110, 125),
];

fn mmss(t: f64) -> String {
    let t = t.max(0.0) as u64;
    format!("{}:{:02}", t / 60, t % 60)
}

/// Draw the strip and return what the user did on it.
pub fn draw(ctx: &egui::Context, tl: &mut Timeline, time_s: f64, playing: bool) -> Action {
    let mut act = Action::default();
    let dur = tl.duration_s.max(1e-3);
    let width = (ctx.content_rect().width() - 24.0).max(200.0);
    egui::Area::new(egui::Id::unique("timeline")).anchor(Align2::LEFT_BOTTOM, [12.0, -12.0]).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).inner_margin(4.0).show(ui, |ui| {
            ui.set_width(width - 8.0);
            ui.set_height(HEIGHT - 8.0);
            ui.horizontal_centered(|ui| {
                let icon = if playing { "Pause" } else { "Play" };
                if ui.add(egui::Button::new(egui::RichText::new(icon).small()).min_size(Vec2::new(44.0, 26.0))).on_hover_text(if playing { "pause (Space)" } else { "play (Space)" }).clicked() {
                    act.toggle_play = true;
                }
                ui.label(egui::RichText::new(format!("{} / {}", mmss(time_s), mmss(dur))).monospace().small());
                let toggle_w = 48.0;
                let track_w = (ui.available_width() - toggle_w - 8.0).max(50.0);
                let (track, resp) = ui.allocate_exact_size(Vec2::new(track_w, HEIGHT - 10.0), Sense::click_and_drag());
                track_ui(ui, tl, track, &resp, time_s, dur, &mut act);
                let marks = ui.selectable_label(tl.show_marks, egui::RichText::new("Marks").small()).on_hover_text("show or hide the faint event marks (drive releases, wells and white holes)");
                if marks.clicked() {
                    tl.show_marks = !tl.show_marks;
                }
            });
        });
    });
    act
}

fn track_ui(ui: &egui::Ui, tl: &Timeline, r: Rect, resp: &egui::Response, time_s: f64, dur: f64, act: &mut Action) {
    let p = ui.painter_at(r);
    let x_of = |t: f64| r.left() + (t / dur).clamp(0.0, 1.0) as f32 * r.width();
    let t_of = |x: f32| ((x - r.left()) / r.width()).clamp(0.0, 1.0) as f64 * dur;
    let blocks_h = r.height() - 9.0;
    let blocks = Rect::from_min_size(r.min, Vec2::new(r.width(), blocks_h));
    p.rect_filled(r, 3.0, Color32::from_black_alpha(90));

    // Section blocks: shared tint per label, alternating brightness.
    for (i, (s, e, label, tint)) in tl.sections.iter().enumerate() {
        let b = Rect::from_x_y_ranges(x_of(*s)..=x_of(*e), blocks.y_range());
        let a = if i % 2 == 0 { 70 } else { 45 };
        let c = TINTS[tint % TINTS.len()];
        p.rect_filled(b.shrink2(Vec2::new(0.5, 0.0)), 2.0, Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), a));
        if b.width() > 30.0 {
            let font = FontId::proportional(11.0);
            let g = p.layout(label.clone(), font, Color32::from_white_alpha(150), b.width() - 6.0);
            p.galley(Pos2::new(b.left() + 3.0, b.top() + 1.0), g, Color32::WHITE);
        }
    }
    // Bar ticks along the bottom of the blocks.
    let tick = Stroke::new(1.0, Color32::from_white_alpha(22));
    let px_per_bar = if tl.bars.len() > 1 { r.width() / tl.bars.len() as f32 } else { 0.0 };
    if px_per_bar >= 2.0 {
        for &b in &tl.bars {
            let x = x_of(b);
            p.line_segment([Pos2::new(x, blocks.bottom() - 4.0), Pos2::new(x, blocks.bottom())], tick);
        }
    }
    // Loudness sparkline under the blocks.
    if tl.loud.len() > 1 {
        let base = r.bottom() - 1.0;
        let pts: Vec<Pos2> = tl.loud.iter().enumerate().map(|(i, v)| Pos2::new(r.left() + r.width() * i as f32 / (tl.loud.len() - 1) as f32, base - v * 8.0)).collect();
        p.add(egui::Shape::line(pts, Stroke::new(1.0, Color32::from_white_alpha(90))));
    }
    // Event markers, faint: drive releases amber, wells blue, white holes ice.
    if tl.show_marks {
        for (t, kind, _) in &tl.marks {
            let x = x_of(*t);
            // Wells are frequent: short and fainter; drive releases are rare.
            let (c, h) = match *kind {
                MARK_DRIVE => (crate::overlay::ACCENT.gamma_multiply(0.6), blocks.height()),
                MARK_WHITE => (Color32::from_rgba_unmultiplied(225, 240, 255, 150), blocks.height() * 0.7),
                _ => (Color32::from_rgba_unmultiplied(120, 170, 255, 40), blocks.height() * 0.4),
            };
            p.line_segment([Pos2::new(x, blocks.top()), Pos2::new(x, blocks.top() + h)], Stroke::new(1.0, c));
            p.circle_filled(Pos2::new(x, blocks.top() + 2.0), 2.0, c);
        }
    }
    // Playhead.
    let x = x_of(time_s);
    p.line_segment([Pos2::new(x, r.top()), Pos2::new(x, r.bottom())], Stroke::new(2.0, crate::overlay::ACCENT));

    if let Some(pos) = resp.interact_pointer_pos()
        && (resp.clicked() || resp.dragged())
    {
        let t = t_of(pos.x);
        if (t - time_s).abs() > 0.05 {
            act.seek = Some(t);
        }
    }
    if let Some(pos) = resp.hover_pos() {
        let t = t_of(pos.x);
        let mut tip = format!("{} — click or drag to jump here", mmss(t));
        if let Some((_, _, label, _)) = tl.sections.iter().find(|s| t >= s.0 && t < s.1) {
            tip = format!("{} · section “{label}” — click or drag to jump here", mmss(t));
        }
        let near = 4.0 * dur / r.width() as f64;
        if tl.show_marks
            && let Some((mt, kind, id)) = tl.marks.iter().find(|m| (m.0 - t).abs() < near)
        {
            let what = match *kind {
                MARK_DRIVE => "the drive releases a shape",
                MARK_WHITE => "a white hole opens",
                _ => "a well appears",
            };
            tip.push_str(&format!("\n{}: {what} ({id})", mmss(*mt)));
        }
        tip.push_str("\nblocks = song sections, ticks = bars, line = loudness");
        resp.clone().on_hover_text_at_pointer(tip);
    }
}
