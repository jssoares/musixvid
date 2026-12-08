//! The Open track controls: a small "Open track…" bar in the bottom-left
//! corner, and a card in the middle of the screen while there is something
//! to say (no track yet, getting a track ready, or a problem).

use egui::{Align2, Color32, Context, RichText};

use crate::overlay::ACCENT;
use crate::track::FORMATS_IN_WORDS;

/// A track being got ready, as the panel shows it.
#[derive(Clone, Debug, Default)]
pub struct Busy {
    pub file: String,
    pub with_midi: bool,
    /// The stage, in plain words.
    pub stage: String,
    /// Rough percentage of the whole analysis.
    pub percent: u8,
    pub cancelling: bool,
}

/// What the panel shows (filled in by the app) and which buttons were
/// pressed (read back by the app after drawing).
#[derive(Clone, Debug, Default)]
pub struct TrackPanel {
    /// The open track's name; None while no track is open.
    pub track_name: Option<String>,
    pub busy: Option<Busy>,
    pub error: Option<String>,
    /// A file is being dragged over the window.
    pub hovering: bool,
    /// The file chooser is open (its button is greyed out meanwhile).
    pub chooser_open: bool,
    // Pressed this frame:
    pub open: bool,
    pub cancel: bool,
    pub dismiss_error: bool,
}

const ERROR_RED: Color32 = Color32::from_rgb(255, 110, 100);

pub fn track_panel(ctx: &Context, p: &mut TrackPanel) {
    corner_bar(ctx, p);
    // One card in the middle, most important first.
    let centre = |id: &str| egui::Area::new(egui::Id::unique(id)).anchor(Align2::CENTER_CENTER, [0.0, 0.0]);
    if let Some(error) = p.error.clone() {
        centre("track_error").show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_max_width(460.0);
                ui.label(RichText::new("Couldn't open the track").heading());
                ui.label(RichText::new(error).color(ERROR_RED));
                if ui.button("OK").clicked() {
                    p.dismiss_error = true;
                }
            });
        });
    } else if let Some(busy) = &p.busy {
        centre("track_busy").show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_width(420.0);
                ui.label(RichText::new("Getting the track ready").heading());
                let midi = if busy.with_midi { "  (with its MIDI file)" } else { "" };
                ui.label(format!("{}{midi}", busy.file));
                ui.add_space(4.0);
                ui.label(&busy.stage);
                ui.add(
                    egui::ProgressBar::new(busy.percent as f32 / 100.0)
                        .fill(ACCENT.gamma_multiply(0.8))
                        .text(format!("{}%", busy.percent)),
                );
                ui.small("The first time takes a few minutes. Next time this track opens straight away.");
                ui.add_space(4.0);
                if busy.cancelling {
                    ui.label(RichText::new("Stopping…").weak());
                } else if ui.button("Cancel").on_hover_text("stop getting this track ready").clicked() {
                    p.cancel = true;
                }
            });
        });
    } else if p.hovering {
        centre("track_hover").show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.label(RichText::new("Let go to open this track").heading().color(ACCENT));
            });
        });
    } else if p.track_name.is_none() {
        centre("track_empty").show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_max_width(440.0);
                ui.vertical_centered(|ui| {
                    ui.label(RichText::new("Drop a track here").heading());
                    ui.label(format!("{FORMATS_IN_WORDS}."));
                    ui.small("Drop its .mid file at the same time to use the notes and tempo from your sequencer.");
                    ui.add_space(6.0);
                    if ui.add_enabled(!p.chooser_open, egui::Button::new("🎵 Open track…")).clicked() {
                        p.open = true;
                    }
                });
            });
        });
    }
}

/// Bottom-left: the open track's name and the button to open another.
fn corner_bar(ctx: &Context, p: &mut TrackPanel) {
    egui::Area::new(egui::Id::unique("track_bar")).anchor(Align2::LEFT_BOTTOM, [12.0, -12.0]).show(ctx, |ui| {
        egui::Frame::popup(ui.style()).show(ui, |ui| {
            ui.horizontal(|ui| {
                let enabled = !p.chooser_open && p.busy.is_none();
                if ui
                    .add_enabled(enabled, egui::Button::new("🎵 Open track…"))
                    .on_hover_text("open an audio file (or drop one on the window)")
                    .clicked()
                {
                    p.open = true;
                }
                match &p.track_name {
                    Some(name) => ui.label(name),
                    None => ui.label(RichText::new("no track").weak()),
                };
            });
        });
    });
}
