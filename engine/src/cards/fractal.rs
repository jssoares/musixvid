//! The Fractal card (`fractal:`): full-screen fractals drawn behind the
//! world. One foldable section per fractal, plus a button to add one.

use super::*;

/// What a new fractal looks like: a lacy Julia set whose colours step
/// along with the beat. Written into the scene file as it stands here.
const NEW: &str = "\
- kind: julia
  center: [0, 0]
  zoom: 0
  rotation: 0
  iterations: 250
  c: [-0.78, 0.12]
  colors: [\"#03020a\", \"#1b2a6b\", \"#3fa0c8\", \"#f2e6b0\", \"#c8502a\"]
  color_cycle: { from: time, scale: 0.02 }
  color_density: 0.035
  strength: 0.5
  edge_glow: 0.5
  interior: 1
";

/// `NEW` as the `i`-th fractal of a scene.
/// WHY parse it `i + 1` times over: the parser then gives it the right
/// place in the list, so its values know they are `fractal[i]...`.
fn new_fractal(i: usize) -> Option<Fractal> {
    let item: String = NEW.lines().map(|l| format!("  {l}\n")).collect();
    let (mut scene, _) = parse_scene(&format!("fractal:\n{}", item.repeat(i + 1)), "new").ok()?;
    scene.fractals.pop()
}

/// Add a fractal to the scene, and to the file on the next Save.
pub(super) fn add_fractal(scene: &mut Scene, insp: &mut Inspector) -> bool {
    let Some(f) = new_fractal(scene.fractals.len()) else { return false };
    scene.fractals.push(f);
    insp.mark_list(ListEdit::Add { list: "fractal".into(), yaml: NEW.into() });
    true
}

pub(super) fn fractal_card(ui: &mut Ui, ed: &mut Ed, scene: &mut Scene) {
    if scene.fractals.is_empty() {
        ui.label("No fractal: an endlessly detailed pattern behind everything.");
    }
    let many = scene.fractals.len() > 1;
    for (i, f) in scene.fractals.iter_mut().enumerate() {
        // Each section gets its own widget ids (the sliders are the same).
        ui.push_id(i, |ui| {
            if many {
                let title = format!("Fractal {}", i + 1);
                egui::CollapsingHeader::new(title).default_open(i == 0).show(ui, |ui| one(ui, ed, i, f));
            } else {
                one(ui, ed, i, f);
            }
        });
    }
    if scene.fractals.len() < crate::fractal::MAX_FRACTALS {
        let label = if scene.fractals.is_empty() { "Turn on a fractal" } else { "+ Add another fractal" };
        if ui.button(label).on_hover_text("drawn behind the grid and the matter").clicked() {
            ed.changed |= add_fractal(scene, ed.insp);
        }
    }
}

/// The settings of one fractal.
fn one(ui: &mut Ui, ed: &mut Ed, i: usize, f: &mut Fractal) {
    let key = |k: &str| format!("fractal[{i}].{k}");
    number(ui, ed, "How bright it is (0 = off)", &mut f.strength, 0.0..=1.5);
    choice(ui, ed, "Shape", key("kind"), &mut f.kind, &[
        (FractalKind::Julia, "Julia", "lace and spirals that can change shape with the music"),
        (FractalKind::Mandelbrot, "Mandelbrot", "the famous one: a fixed shape to dive into"),
        (FractalKind::BurningShip, "Burning ship", "jagged, like a ship with masts on fire"),
    ]);
    if f.kind == FractalKind::Julia {
        number(ui, ed, "Morph it one way", &mut f.c[0], -1.5..=1.0);
        number(ui, ed, "Morph it the other way", &mut f.c[1], -1.0..=1.0);
    }
    number(ui, ed, "How deep we look in (+1 = twice as close)", &mut f.zoom, -1.0..=15.0);
    number(ui, ed, "Look left / right", &mut f.center[0], -2.0..=2.0);
    number(ui, ed, "Look down / up", &mut f.center[1], -2.0..=2.0);
    number(ui, ed, "Turn it (degrees)", &mut f.rotation, -180.0..=180.0);
    ui.separator();
    if f.colors.is_empty() {
        ui.horizontal(|ui| {
            ui.label("Colours: from the scene's palette");
            if ui.button("Pick my own").clicked() {
                f.colors = vec![[0.0, 0.0, 0.01], [0.01, 0.05, 0.2], [0.2, 0.5, 0.7], [0.9, 0.8, 0.5]];
                ed.mark_field(key("colors"));
            }
        });
    } else {
        ui.horizontal(|ui| {
            for col in f.colors.iter_mut() {
                if ui.color_edit_button_rgb(col).changed() {
                    ed.mark_field(key("colors"));
                }
            }
            if f.colors.len() < MAX_TONES && ui.small_button("+").on_hover_text("one more colour").clicked() {
                f.colors.push(*f.colors.last().unwrap_or(&[0.1; 3]));
                ed.mark_field(key("colors"));
            }
            if f.colors.len() > 1 && ui.small_button("-").on_hover_text("one colour fewer").clicked() {
                f.colors.pop();
                ed.mark_field(key("colors"));
            }
            ui.label("Colours");
        });
    }
    number(ui, ed, "Slide the colours along", &mut f.color_cycle, 0.0..=1.0);
    number(ui, ed, "How tightly the colours are packed", &mut f.color_density, 0.0..=0.2);
    number(ui, ed, "How much the fine edges glow", &mut f.edge_glow, 0.0..=2.0);
    ui.collapsing("More", |ui| {
        number(ui, ed, "How dark the inside is", &mut f.interior, 0.0..=1.0);
        number(ui, ed, "Detail (more = finer, but slower to draw)", &mut f.iterations, 20.0..=1500.0);
        number(ui, ed, "How many arms (2 = the classic shape)", &mut f.power, 2.0..=8.0);
        if ui.checkbox(&mut f.smooth, "Smooth colours (off = stripes)").changed() {
            ed.mark_field(key("smooth"));
        }
        choice(ui, ed, "Drawn as", key("blend"), &mut f.blend, &[
            (FractalBlend::Add, "light", "adds its light to what is behind it"),
            (FractalBlend::Over, "paint", "covers what is behind it"),
        ]);
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene_file::reset::restore_scene;
    use crate::scene_file::{EditOrigin, restore_text, save_scene_text};

    fn set(v: &mut Value, x: f32, dirty: &mut Vec<EditOrigin>) {
        set_resting(v, x);
        dirty.push(EditOrigin { yaml_path: v.path.clone(), line: v.line });
    }

    fn field(path: &str) -> EditOrigin {
        EditOrigin { yaml_path: path.into(), line: 0 }
    }

    /// Two fractals added on the card to a scene with none, then edited and
    /// saved in one go: the file loads back as the same thing, and Reset
    /// takes them out again.
    #[test]
    fn added_fractals_save_load_and_reset() {
        let text = "# my scene\nrender:\n  exposure: 1.2   # bright\n";
        let (mut scene, _) = parse_scene(text, "scene.yaml").unwrap();
        let orig = scene.clone();
        let lists = vec![ListEdit::Add { list: "fractal".into(), yaml: NEW.into() }; 2];
        for i in 0..2 {
            scene.fractals.push(new_fractal(i).unwrap());
        }
        let mut dirty = Vec::new();
        set(&mut scene.fractals[1].zoom, 3.5, &mut dirty);
        set(&mut scene.fractals[1].center[1], -0.25, &mut dirty);
        // `power` isn't in the new fractal's text: it is added.
        set(&mut scene.fractals[0].power, 3.0, &mut dirty);
        scene.fractals[1].kind = FractalKind::BurningShip;
        scene.fractals[1].blend = FractalBlend::Over;
        scene.fractals[0].smooth = false;
        scene.fractals[0].colors = vec![[0.0, 0.0, 1.0], [1.0, 0.0, 0.0]];
        dirty.extend(["fractal[1].kind", "fractal[1].blend", "fractal[0].smooth", "fractal[0].colors"].map(field));

        let (out, skipped) = save_scene_text(text, &scene, &dirty, &lists).unwrap();
        assert!(skipped.is_empty(), "{skipped:?}\n{out}");
        assert!(out.starts_with(text), "the rest of the file is untouched:\n{out}");
        let (mut back, _) = parse_scene(&out, "scene.yaml").unwrap();
        let (a, b) = (&back.fractals[0], &back.fractals[1]);
        assert_eq!((resting(&a.power), a.smooth, a.colors.len()), (3.0, false, 2), "{out}");
        assert_eq!((resting(&b.zoom), resting(&b.center[1])), (3.5, -0.25));
        assert_eq!((b.kind, b.blend), (FractalKind::BurningShip, FractalBlend::Over));
        assert_eq!(resting(&a.zoom), 0.0, "the first one keeps its own zoom");

        restore_scene(&mut back, &orig, "fractal").unwrap();
        assert!(back.fractals.is_empty());
        assert!(parse_scene(&restore_text(&out, text, "fractal").unwrap(), "scene.yaml").unwrap().0.fractals.is_empty());
    }

    /// The example scenes keep their comments when a card edit is saved.
    #[test]
    fn example_scene_keeps_its_text() {
        let text = include_str!("../../../scenes/fractal-julia/scene.yaml");
        let (mut scene, _) = parse_scene(text, "scene.yaml").unwrap();
        let mut dirty = Vec::new();
        set(&mut scene.fractals[0].iterations, 400.0, &mut dirty);
        let (out, skipped) = save_scene_text(text, &scene, &dirty, &[]).unwrap();
        assert!(skipped.is_empty(), "{skipped:?}");
        assert_eq!(out, text.replace("iterations: 300", "iterations: 400"));
    }
}
