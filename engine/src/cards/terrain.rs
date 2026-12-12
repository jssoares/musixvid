//! The Land card: mountains on the grid, the winding valley between them,
//! and how the camera follows the valley (`lattice.terrain`).

use super::*;

/// One colour picker that marks its field for saving.
fn colour(ui: &mut Ui, ed: &mut Ed, t: &mut Terrain, key: &str, label: &str) {
    ui.horizontal(|ui| {
        if let Some(c) = t.color_mut(key)
            && ui.color_edit_button_rgb(c).changed()
        {
            ed.mark_field(format!("lattice.terrain.{key}"));
        }
        ui.label(label);
    });
}

pub(super) fn terrain_card(ui: &mut Ui, ed: &mut Ed, scene: &mut Scene) {
    let Some(l) = &mut scene.lattice else {
        ui.label("The land is made from the grid: add a Grid first (+ Add).");
        return;
    };
    let Some(t) = &mut l.terrain else {
        ui.label("The grid is flat.");
        if ui.button("Turn on mountains and a valley").on_hover_text("the grid rises into mountains; the camera follows a winding valley between them").clicked() {
            l.terrain = Some(Terrain::default());
            ed.mark_field("lattice.terrain".into());
        }
        return;
    };
    ui.label(egui::RichText::new("Mountains").strong());
    number(ui, ed, "mountain height", &mut t.height, 0.0..=3.0);
    number(ui, ed, "roughness (smooth ← → jagged)", &mut t.roughness, 0.0..=1.0);
    number(ui, ed, "snow above this height (0 = no snow)", &mut t.snow_line, 0.0..=3.0);
    colour(ui, ed, t, "low_color", "low slopes");
    colour(ui, ed, t, "high_color", "high slopes");
    colour(ui, ed, t, "snow_color", "snow");
    number(ui, ed, "landscape number (try another)", &mut t.seed, 0.0..=50.0);
    ui.separator();
    ui.label(egui::RichText::new("Valley").strong());
    number(ui, ed, "valley floor width", &mut t.valley_width, 0.1..=4.0);
    number(ui, ed, "how far it winds left and right", &mut t.wind, 0.0..=4.0);
    number(ui, ed, "distance between bends", &mut t.bend_every, 1.0..=30.0);
    ui.separator();
    ui.label(egui::RichText::new("Path").strong());
    number(ui, ed, "steer into the bends (0 = just slide)", &mut t.steer, 0.0..=1.5);
    number(ui, ed, "look ahead (distance)", &mut t.look_ahead, 0.5..=10.0);
    ui.label(egui::RichText::new("Flying speed is the grid's forward scroll (Grid card).").italics());
}
