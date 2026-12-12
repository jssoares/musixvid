//! The Background haze card (`container:`): the soft, dark, slowly
//! drifting haze the whole world is held inside.

use super::*;

/// A row of choices that marks its field for saving.
fn choice<T: Copy + PartialEq>(ui: &mut Ui, ed: &mut Ed, label: &str, key: &str, v: &mut T, options: &[(T, &str, &str)]) {
    ui.horizontal(|ui| {
        ui.label(label);
        for &(o, name, hover) in options {
            if ui.selectable_label(*v == o, name).on_hover_text(hover).clicked() && *v != o {
                *v = o;
                ed.mark_field(format!("container.{key}"));
            }
        }
    });
}

pub(super) fn haze_card(ui: &mut Ui, ed: &mut Ed, scene: &mut Scene) {
    let c = &mut scene.container;
    if matches!(c.strength.source, Source::Const(x) if x <= 0.0) {
        ui.label("No background haze: the world floats in the dark.");
        if ui.button("Turn on the background haze").on_hover_text("a faint, dark haze in the scene's colours that slowly drifts round the camera").clicked() {
            set_resting(&mut c.strength, 0.05);
            if c.grid_fade.path.is_empty() || matches!(c.grid_fade.source, Source::Const(x) if x <= 0.0) {
                set_resting(&mut c.grid_fade, 0.6);
            }
            ed.mark_field("container".into());
        }
        return;
    }
    number(ui, ed, "How strong the haze is (breathes with ♪)", &mut c.strength, 0.0..=0.3);
    choice(ui, ed, "Shows", "presence", &mut c.presence, &[
        (ContainerPresence::Always, "always", "the haze is always there"),
        (ContainerPresence::Build, "builds up over the song", "almost invisible at the start, fully there by the end"),
        (ContainerPresence::Flash, "only in flashes", "only shows when 'Flashes with' below is up"),
    ]);
    number(ui, ed, "Flashes with ♪ (extra haze on big moments)", &mut c.flash, 0.0..=1.0);
    ui.separator();
    number(ui, ed, "How many tones", &mut c.tones, 1.0..=8.0);
    choice(ui, ed, "Wraps around", "wrap", &mut c.wrap, &[
        (ContainerWrap::Horizon, "the horizon", "the tones chase each other round the horizon"),
        (ContainerWrap::AboveBelow, "above and below", "light above, dark below, with an S-shaped border"),
        (ContainerWrap::Sphere, "two poles", "the tones spiral in towards a pole above and one below"),
    ]);
    if ui.checkbox(&mut c.rainbow, "Rainbow (every hue round the camera)").changed() {
        ed.mark_field("container.rainbow".into());
    }
    if !c.rainbow {
        if c.colors.is_empty() {
            ui.horizontal(|ui| {
                ui.label("Tone colours: from the scene's palette");
                if ui.button("Pick my own").clicked() {
                    c.colors = vec![[0.01, 0.04, 0.12], [0.1, 0.05, 0.02]];
                    ed.mark_field("container.colors".into());
                }
            });
        } else {
            ui.horizontal(|ui| {
                for col in c.colors.iter_mut() {
                    if ui.color_edit_button_rgb(col).changed() {
                        ed.mark_field("container.colors".into());
                    }
                }
                ui.label("Tone colours");
                if ui.small_button("+").clicked() && c.colors.len() < MAX_TONES {
                    c.colors.push(*c.colors.last().unwrap_or(&[0.05; 3]));
                    ed.mark_field("container.colors".into());
                }
            });
        }
    }
    ui.separator();
    number(ui, ed, "Pattern size (bigger = more, smaller swirls)", &mut c.scale, 0.2..=4.0);
    number(ui, ed, "How fast it drifts (turns per minute)", &mut c.drift, -3.0..=3.0);
    number(ui, ed, "How soft and fuzzy the borders are", &mut c.softness, 0.0..=1.0);
    number(ui, ed, "How much the far grid fades into the haze", &mut c.grid_fade, 0.0..=1.0);
}
