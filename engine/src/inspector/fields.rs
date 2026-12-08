//! Field widgets for the Advanced inspector: one per kind of field (a
//! bindable value, a position, a colour, a body, ...), plus small pickers.

// `use super::*` pulls in what inspector/mod.rs imports and defines (Ed,
// Scene types, egui, ...), so this file need not repeat the list.
use super::*;

pub(super) fn emitter(ui: &mut Ui, ed: &mut Ed, p: &str, index: usize, e: &mut Emitter) {
    position(ui, ed, &format!("{p}.pos"), &mut e.pos);
    value(ui, ed, "rate", &format!("{p}.rate"), &mut e.rate);
    if let Some(b) = &mut e.bursts {
        ui.horizontal(|ui| {
            ui.label("bursts on");
            if pick(ui, &format!("{p}.bursts.on"), &mut b.on, ed.voices) {
                ed.mark(&format!("{p}.bursts.on"), &origin(format!("emitters[{index}].bursts.on")));
            }
        });
        value(ui, ed, "burst count", &format!("{p}.bursts.count"), &mut b.count);
    }
    match &mut e.direction {
        Direction::Any => {
            ui.label("direction: any");
        }
        Direction::Towards(a) => anchor(ui, ed, &format!("{p}.direction.towards"), a),
        Direction::Angle(v) => value(ui, ed, "direction angle", &format!("{p}.direction.angle"), v),
        Direction::Vector(xyz) => vec3(ui, ed, &format!("{p}.direction"), xyz),
    }
    value(ui, ed, "spread", &format!("{p}.spread"), &mut e.spread);
    value(ui, ed, "speed min", &format!("{p}.speed[0]"), &mut e.speed[0]);
    value(ui, ed, "speed max", &format!("{p}.speed[1]"), &mut e.speed[1]);
    value(ui, ed, "life min", &format!("{p}.life[0]"), &mut e.life[0]);
    value(ui, ed, "life max", &format!("{p}.life[1]"), &mut e.life[1]);
    value(ui, ed, "size", &format!("{p}.size"), &mut e.size);

    hsvi(ui, ed, &format!("{p}.color"), &mut e.color);
    // Particle shape: a fixed choice, so a dropdown rather than a value.
    ui.horizontal(|ui| {
        ui.label("shape");
        let mut changed = false;
        egui::ComboBox::from_id_salt(format!("{p}.shape")).selected_text(e.shape.name()).show_ui(ui, |ui| {
            for s in ParticleShape::ALL {
                changed |= ui.selectable_value(&mut e.shape, s, s.name()).changed();
            }
        });
        if changed {
            ed.mark(&format!("{p}.shape"), &origin(format!("emitters[{index}].shape")));
        }
    });
    if ui.checkbox(&mut e.grounded, "grounded").on_hover_text("wells, swirls and the wind leave its particles alone").changed() {
        ed.mark(&format!("{p}.grounded"), &origin(format!("emitters[{index}].grounded")));
    }
    body(ui, ed, p, &format!("emitters[{index}]"), &mut e.body);
}

/// An entity's `body:`, as a sub-section (nothing when it has none).
/// `yaml` is the entity's index path in the file, for the shape edit.
pub(super) fn body(ui: &mut Ui, ed: &mut Ed, p: &str, yaml: &str, b: &mut Option<Body>) {
    let Some(b) = b else { return };
    let p = format!("{p}.body");
    header(ed, "body", &p).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.label("shape");
            let mut changed = false;
            egui::ComboBox::from_id_salt(format!("{p}.shape")).selected_text(b.shape.name()).show_ui(ui, |ui| {
                for s in Shape::ALL {
                    changed |= ui.selectable_value(&mut b.shape, s, s.name()).changed();
                }
            });
            if changed {
                ed.mark(&format!("{p}.shape"), &origin(format!("{yaml}.body.shape")));
            }
        });
        value(ui, ed, "sides", &format!("{p}.sides"), &mut b.sides);
        value(ui, ed, "size", &format!("{p}.size"), &mut b.size);
        value(ui, ed, "rotation", &format!("{p}.rotation"), &mut b.rotation);
        hsvi(ui, ed, &format!("{p}.color"), &mut b.color);
        value(ui, ed, "fill", &format!("{p}.fill"), &mut b.fill);
        value(ui, ed, "shade", &format!("{p}.shade"), &mut b.shade);
        value(ui, ed, "line width", &format!("{p}.line_width"), &mut b.line_width);
        value(ui, ed, "wobble", &format!("{p}.wobble"), &mut b.wobble);
        value(ui, ed, "wobble speed", &format!("{p}.wobble_speed"), &mut b.wobble_speed);
        if b.shape.has_variants()
            && let Some(v) = &mut b.variant
        {
            value(ui, ed, "variant", &format!("{p}.variant"), v);
        }
        if b.shape.is_plant() {
            value(ui, ed, "morph", &format!("{p}.morph"), &mut b.morph);
            if let Some(v) = &mut b.morph_variant {
                value(ui, ed, "morph variant", &format!("{p}.morph_variant"), v);
            }
            if let Some(t) = &mut b.trunk_color {
                ui.label("trunk");
                hsvi(ui, ed, &format!("{p}.trunk_color"), t);
            }
        }
    });
}

/// Colour: a swatch of the live HSV result, then the four values.
pub(super) fn hsvi(ui: &mut Ui, ed: &mut Ed, p: &str, c: &mut Color) {
    ui.horizontal(|ui| {
        ui.label("colour");
        let hsva = egui::ecolor::Hsva::new(
            c.hue.last.rem_euclid(1.0),
            c.sat.last.clamp(0.0, 1.0),
            c.value.last.clamp(0.0, 1.0),
            1.0,
        );
        let (r, painter) = ui.allocate_painter(egui::vec2(28.0, 14.0), egui::Sense::hover());
        painter.rect_filled(r.rect, 2.0, Color32::from(hsva));
        ui.small(format!("x{:.2}", c.intensity.last));
    });
    value(ui, ed, "hue", &format!("{p}.hue"), &mut c.hue);
    value(ui, ed, "sat", &format!("{p}.sat"), &mut c.sat);
    value(ui, ed, "value", &format!("{p}.value"), &mut c.value);
    value(ui, ed, "intensity", &format!("{p}.intensity"), &mut c.intensity);
}

pub(super) fn vec3(ui: &mut Ui, ed: &mut Ed, path: &str, xyz: &mut [Value; 3]) {
    let name = path.rsplit('.').next().unwrap_or(path);
    for (v, axis) in xyz.iter_mut().zip(AXES) {
        value(ui, ed, &format!("{name}.{axis}"), &format!("{path}.{axis}"), v);
    }
}

pub(super) fn anchor(ui: &mut Ui, ed: &mut Ed, path: &str, a: &mut Anchor) {
    match a {
        Anchor::Point(xyz) => vec3(ui, ed, path, xyz),
        Anchor::Entity(id) => {
            let name = path.rsplit('.').next().unwrap_or(path);
            ui.label(format!("{name}: follows {id}"));
        }
    }
}

pub(super) fn position(ui: &mut Ui, ed: &mut Ed, path: &str, p: &mut Position) {
    match p {
        Position::Cartesian(xyz) | Position::Land { xyz, .. } => vec3(ui, ed, path, xyz),
        Position::Orbit { around, radius, angle, elevation, axis } => {
            anchor(ui, ed, &format!("{path}.around"), around);
            value(ui, ed, "radius", &format!("{path}.radius"), radius);
            value(ui, ed, "angle", &format!("{path}.angle"), angle);
            value(ui, ed, "elevation", &format!("{path}.elevation"), elevation);
            vec3(ui, ed, &format!("{path}.axis"), axis);
        }
    }
}

/// A colour picker for a linear-RGB colour (egui shows it as sRGB).
pub(super) fn color(ui: &mut Ui, ed: &mut Ed, label: &str, path: &str, rgb: &mut [f32; 3]) {
    color_or_mix(ui, ed, label, path, rgb, None);
}

/// A scene colour that may be a `{ mix: [a, b], by: v }`. Mixed, the picker
/// is hidden (saving it would overwrite the mix with one colour); the
/// fade amount is still shown and editable.
pub(super) fn color_or_mix(ui: &mut Ui, ed: &mut Ed, label: &str, path: &str, rgb: &mut [f32; 3], mix: Option<&mut ColorMix>) {
    if let Some(m) = mix {
        ui.label(format!("{label}: a mix of two colours (edit in the file)")).on_hover_text(path);
        value(ui, ed, &format!("{label} mix"), &format!("{path}.by"), &mut m.by);
        return;
    }
    let dirty = ed.insp.is_dirty(path);
    ui.horizontal(|ui| {
        ui.label(label_text(label, dirty)).on_hover_text(path);
        if egui::color_picker::color_edit_button_rgb(ui, rgb).changed() {
            ed.mark(path, &origin(path.to_string()));
        }
        // Color32 is sRGB-encoded, so this hex is what a colour picker shows.
        let c = Color32::from(egui::Rgba::from_rgb(rgb[0], rgb[1], rgb[2]));
        ui.small(format!("#{:02x}{:02x}{:02x}", c.r(), c.g(), c.b()));
    });
}

pub(super) fn label_text(label: &str, dirty: bool) -> RichText {
    if dirty { RichText::new(format!("{label} *")).color(AMBER) } else { RichText::new(label) }
}

/// One `Value`: label, editor or live number, sparkline, bind/fix button;
/// bindings then show their source and operator arguments underneath.
pub(super) fn value(ui: &mut Ui, ed: &mut Ed, label: &str, path: &str, v: &mut Value) {
    let origin = EditOrigin { yaml_path: v.path.clone(), line: v.line };
    let dirty = ed.insp.is_dirty(path);
    let hist = ed.insp.history.entry(path.to_string()).or_default();
    hist.push_back(v.last);
    if hist.len() > HISTORY {
        hist.pop_front();
    }
    let samples: Vec<f32> = hist.iter().copied().collect();

    let is_const = matches!(v.source, Source::Const(_));
    ui.horizontal(|ui| {
        ui.label(label_text(label, dirty)).on_hover_text(path);
        if let Source::Const(c) = &mut v.source {
            if ui.add(drag(c, path)).changed() {
                ed.mark(path, &origin);
            }
        } else {
            ui.label(RichText::new(format!("{:.3}", v.last)).monospace());
            sparkline(ui, &samples);
        }
        if is_const {
            let first = ed.signals.first().cloned();
            let button = ui.add_enabled(first.is_some(), egui::Button::new("bind").small());
            if button.on_hover_text("turn into { from: <signal>, range: [c, c] }").clicked()
                && let Some(signal) = first
            {
                to_binding(v, &signal);
                ed.mark(path, &origin);
            }
        } else if ui.small_button("fix").on_hover_text("freeze at the current value").clicked() {
            to_constant(v);
            ed.mark(path, &origin);
        }
    });
    if !matches!(v.source, Source::Const(_)) {
        // Plain-language line first ("follows bass loudness · 0.09 → 0.14").
        ui.indent((path, "summary"), |ui| ui.small(summary(v)));
        ui.indent(path, |ui| binding(ui, ed, path, v, &origin));
    }
}

/// Source and operator arguments of a binding.
pub(super) fn binding(ui: &mut Ui, ed: &mut Ed, path: &str, v: &mut Value, origin: &EditOrigin) {
    ui.horizontal(|ui| {
        ui.label("from");
        if source(ui, ed, path, &mut v.source) {
            ed.mark(&format!("{path}.from"), origin);
        }
    });
    if let Source::Combine(kind, items) = &mut v.source {
        let name = combine_name(*kind);
        for (i, item) in items.iter_mut().enumerate() {
            value(ui, ed, &format!("{name}[{i}]"), &format!("{path}.{name}[{i}]"), item);
        }
    }
    if let Source::Steps(st) = &mut v.source {
        for (i, item) in st.values.iter_mut().enumerate() {
            value(ui, ed, &format!("steps[{i}]"), &format!("{path}.steps[{i}]"), item);
        }
    }
    if let Source::Accumulate(a) = &mut v.source {
        value(ui, ed, "accumulate", &format!("{path}.accumulate"), &mut a.input);
    }
    for op in &mut v.ops {
        match op {
            Op::Scale(inner) => value(ui, ed, "scale", &format!("{path}.scale"), inner),
            Op::Offset(inner) => value(ui, ed, "offset", &format!("{path}.offset"), inner),
            Op::Invert => {
                ui.label("invert");
            }
            other => {
                let name = op_name(other);
                let unit = match other {
                    Op::Quantize(p) => period_unit(p),
                    _ => "",
                };
                ui.horizontal(|ui| {
                    ui.label(name);
                    for (suffix, x) in op_args(other) {
                        // `range[0]` -> no extra label; `envelope.attack` -> "attack".
                        let sub = suffix[name.len()..].trim_start_matches('.');
                        if !sub.starts_with('[') {
                            ui.small(sub);
                        }
                        let full = format!("{path}.{suffix}");
                        if ui.add(drag(x, &full)).changed() {
                            ed.mark(&full, origin);
                        }
                    }
                    ui.small(unit);
                });
            }
        }
    }
}

/// Source kinds offered in the dropdown (combines can't be switched to).
pub(super) const KINDS: [&str; 17] = [
    "signal",
    "hits",
    "pitch",
    "note",
    "lfo",
    "time",
    "beat_phase",
    "bar_phase",
    "section_progress",
    "section_index",
    "section_last",
    "song_progress",
    "tempo",
    "section",
    "orientation",
    "aspect",
    "velocity",
];

pub(super) fn kind(s: &Source) -> &'static str {
    match s {
        Source::Const(_) => "const",
        Source::Signal(_) => "signal",
        Source::Hits(_) => "hits",
        Source::Pitch(_) => "pitch",
        Source::Note(_) => "note",
        Source::Mass(_) => "mass",
        Source::Lfo { .. } => "lfo",
        Source::Time => "time",
        Source::BeatPhase => "beat_phase",
        Source::BarPhase => "bar_phase",
        Source::SectionProgress => "section_progress",
        Source::SectionIndex => "section_index",
        Source::SectionLast => "section_last",
        Source::SongProgress => "song_progress",
        Source::Tempo => "tempo",
        Source::Section => "section",
        Source::Orientation => "orientation",
        Source::Aspect => "aspect",
        Source::Velocity => "velocity",
        Source::Combine(c, _) => combine_name(*c),
        Source::Steps(_) => "steps",
        Source::Accumulate(_) => "accumulate",
    }
}

/// A new source of kind `k`, with a sensible first name.
pub(super) fn new_source(k: &str, ed: &Ed) -> Source {
    let first = |names: &[String]| names.first().cloned().unwrap_or_default();
    match k {
        "signal" => Source::Signal(first(ed.signals)),
        "hits" => Source::Hits(first(ed.voices)),
        "pitch" => Source::Pitch(first(ed.voices)),
        "note" => Source::Note(first(ed.voices)),
        "lfo" => Source::Lfo { shape: LfoShape::Sine, period: Period::Beats(1.0), phase: 0.0 },
        "beat_phase" => Source::BeatPhase,
        "bar_phase" => Source::BarPhase,
        "section_progress" => Source::SectionProgress,
        "section_index" => Source::SectionIndex,
        "section_last" => Source::SectionLast,
        "song_progress" => Source::SongProgress,
        "tempo" => Source::Tempo,
        "section" => Source::Section,
        "orientation" => Source::Orientation,
        "aspect" => Source::Aspect,
        "velocity" => Source::Velocity,
        _ => Source::Time,
    }
}

/// Source editor. Returns true if it changed.
pub(super) fn source(ui: &mut Ui, ed: &Ed, path: &str, s: &mut Source) -> bool {
    let mut changed = false;
    let current = kind(s);
    // Lists of values are edited item by item (steps: in the card ♪ menu).
    if matches!(s, Source::Combine(..) | Source::Steps(_) | Source::Accumulate(_)) {
        ui.label(current);
    } else {
        egui::ComboBox::from_id_salt(format!("{path}.kind")).selected_text(current).show_ui(ui, |ui| {
            for k in KINDS {
                if ui.selectable_label(k == current, k).clicked() && k != current {
                    *s = new_source(k, ed);
                    changed = true;
                }
            }
        });
    }
    match s {
        Source::Signal(name) => changed |= pick(ui, &format!("{path}.signal"), name, ed.signals),
        Source::Hits(voice) | Source::Pitch(voice) | Source::Note(voice) => changed |= pick(ui, &format!("{path}.voice"), voice, ed.voices),
        Source::Lfo { shape, period, phase } => {
            let before = *shape;
            egui::ComboBox::from_id_salt(format!("{path}.shape")).selected_text(format!("{shape:?}")).show_ui(ui, |ui| {
                for sh in [LfoShape::Sine, LfoShape::Tri, LfoShape::Saw, LfoShape::Square, LfoShape::Noise] {
                    ui.selectable_value(shape, sh, format!("{sh:?}"));
                }
            });
            changed |= *shape != before;
            changed |= ui.add(drag(period_mut(period), &format!("{path}.lfo.period"))).changed();
            changed |= period_unit_picker(ui, &format!("{path}.unit"), period);
            ui.small("phase");
            changed |= ui.add(drag(phase, &format!("{path}.lfo.phase"))).changed();
        }
        _ => {}
    }
    changed
}

pub(super) fn period_unit(p: &Period) -> &'static str {
    match p {
        Period::Seconds(_) => "s",
        Period::Beats(_) => "beats",
        Period::Bars(_) => "bars",
    }
}

pub(super) fn period_unit_picker(ui: &mut Ui, id: &str, p: &mut Period) -> bool {
    let mut changed = false;
    let x = *period_mut(p);
    egui::ComboBox::from_id_salt(id).selected_text(period_unit(p)).width(50.0).show_ui(ui, |ui| {
        for q in [Period::Seconds(x), Period::Beats(x), Period::Bars(x)] {
            if ui.selectable_label(period_unit(&q) == period_unit(p), period_unit(&q)).clicked() && q != *p {
                *p = q;
                changed = true;
            }
        }
    });
    changed
}

/// Dropdown of names. Returns true if a different one was picked.
pub(super) fn pick(ui: &mut Ui, id: &str, current: &mut String, options: &[String]) -> bool {
    let mut changed = false;
    // Friendly names ("Drums – loudness"), with the raw id on hover.
    egui::ComboBox::from_id_salt(id).selected_text(friendly(current)).show_ui(ui, |ui| {
        for o in options {
            if ui.selectable_label(current == o, friendly(o)).on_hover_text(o.as_str()).clicked() && current != o {
                *current = o.clone();
                changed = true;
            }
        }
    });
    changed
}

/// A number field with a drag speed that suits its size and a range that
/// suits its meaning.
pub(super) fn drag<'a>(x: &'a mut f32, path: &str) -> egui::DragValue<'a> {
    let key = path.rsplit('.').next().unwrap_or(path);
    let key = key.split('[').next().unwrap_or(key);
    // Degrees move in half-degree steps; other numbers by ~1% of their size.
    let speed = if matches!(key, "angle" | "elevation" | "fov" | "roll" | "spread") {
        0.5
    } else {
        (x.abs() * 0.01).clamp(0.001, 1.0)
    };
    let unit = ["sat", "value", "phase", "vignette"];
    let non_negative = [
        "smooth", "attack", "release", "rate", "size", "radius", "fog_density", "count", "drag", "period", "quantize",
        "intensity", "exposure", "bloom_intensity", "grain", "chromatic", "shake", "spread", "flow_scale", "life", "fov",
    ];
    // Only the value's own constant gets a meaning-based range; operator
    // arguments (e.g. `hue.range[1]`) may go anywhere.
    let range: RangeInclusive<f32> = if unit.contains(&key) {
        0.0..=1.0
    } else if non_negative.contains(&key) {
        0.0..=f32::INFINITY
    } else {
        f32::NEG_INFINITY..=f32::INFINITY
    };
    egui::DragValue::new(x).speed(speed).range(range).max_decimals(4)
}

/// A tiny line chart of recent values (auto-scaled).
pub(super) fn sparkline(ui: &mut Ui, samples: &[f32]) {
    let (resp, painter) = ui.allocate_painter(egui::vec2(60.0, 14.0), egui::Sense::hover());
    let finite: Vec<f32> = samples.iter().map(|x| if x.is_finite() { *x } else { 0.0 }).collect();
    if finite.len() < 2 {
        return;
    }
    let lo = finite.iter().copied().fold(f32::INFINITY, f32::min);
    let hi = finite.iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let span = (hi - lo).max(1e-6);
    let r = resp.rect;
    let points = finite
        .iter()
        .enumerate()
        .map(|(i, x)| egui::pos2(r.left() + r.width() * i as f32 / (HISTORY - 1) as f32, r.bottom() - r.height() * (x - lo) / span))
        .collect();
    painter.line(points, egui::Stroke::new(1.0, Color32::LIGHT_BLUE));
}
