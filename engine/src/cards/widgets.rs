//! Card widgets: sliders, the hue picker, "reacts to a sound", periods,
//! and the spawner card. `Ed` records which fields a widget changed.

// `use super::*` pulls in what cards/mod.rs imports and defines (Thing,
// Scene, Inspector, ...), so this file need not repeat the list.
use super::*;
use crate::inspector_words::friendly;
/// How far "how much" = 1 pushes the value above its resting number.
/// WHY relative: pull, spin and amount have very different units, so we
/// scale by the value itself (or a small step if it is 0).
pub(super) fn span(base: f32) -> f32 {
    if base.abs() > 1e-4 { 2.0 * base } else { 0.05 }
}

/// Build the value for "Reacts to `sound`, by `amount` (0..1)": it rests at
/// `base` when the sound is quiet and rises with its loudness, gently smoothed.
pub fn reacts_to(base: f32, sound: Option<&str>, amount: f32) -> Value {
    let Some(sound) = sound else { return Value::constant(base) };
    let hi = base + amount * span(base);
    let (source, ops) = match sound {
        // A pulse: 1 right on the beat (bar), fading to 0 until the next.
        "beat.phase" => (Source::BeatPhase, vec![Op::Invert, Op::Range(base, hi)]),
        "bar.phase" => (Source::BarPhase, vec![Op::Invert, Op::Range(base, hi)]),
        s => (Source::Signal(s.to_string()), vec![Op::Smooth(0.15), Op::Range(base, hi)]),
    };
    let state = vec![OpState::default(); ops.len()];
    Value { source, ops, state, line: 0, path: String::new(), last: base }
}

/// Read a value back as (signal it reacts to, resting number, amount).
/// The signal is "" for no reaction and None for a binding the cards didn't
/// make ("custom").
pub fn read_reaction(v: &Value) -> (Option<&str>, f32, f32) {
    let base = resting(v);
    let amount = v
        .ops
        .iter()
        .find_map(|o| if let Op::Range(lo, hi) = o { Some(((hi - lo) / span(*lo)).clamp(0.0, 1.0)) } else { None })
        .unwrap_or(0.5);
    let name = match &v.source {
        Source::Const(_) => return (Some(""), base, 0.5),
        Source::BeatPhase => Some("beat.phase"),
        Source::BarPhase => Some("bar.phase"),
        // The cards only ever write a voice's loudness.
        Source::Signal(s) if s.ends_with(".rms") => Some(s.as_str()),
        _ => None,
    };
    (name, base, amount)
}

/// What "Reacts to" offers: label and signal ("" = none). Built from the
/// loaded bundle, so only voices that have a loudness signal are listed.
pub fn reacts_choices(sounds: &[(String, String)], signals: &[String]) -> Vec<(String, String)> {
    let mut list = vec![("None".to_string(), String::new())];
    for (id, label) in sounds {
        let sig = format!("{id}.rms");
        if signals.contains(&sig) {
            list.push((label.clone(), sig));
        }
    }
    list.push(("Beat".into(), "beat.phase".into()));
    list.push(("Bar".into(), "bar.phase".into()));
    list
}

/// What "Appears on" offers: label and the `on:` word it writes. Every
/// voice of the bundle (stems, MIDI channels...) plus beat, bar, section.
pub fn appears_choices(sounds: &[(String, String)]) -> Vec<(String, String)> {
    let mut list: Vec<(String, String)> = sounds.iter().map(|(id, label)| (label.clone(), id.clone())).collect();
    for (label, word) in [("Beat", "beat"), ("Bar", "bar"), ("Section", "section")] {
        list.push((label.into(), word.into()));
    }
    list
}

/// The number a value sits at when the music is quiet.
pub(super) fn resting(v: &Value) -> f32 {
    match v.source {
        Source::Const(c) => c,
        _ => v.ops.iter().find_map(|o| if let Op::Range(lo, _) = o { Some(*lo) } else { None }).unwrap_or(v.last),
    }
}

/// Move a value's resting number to `x`, keeping how much it reacts.
pub(super) fn set_resting(v: &mut Value, x: f32) {
    if let Source::Const(c) = &mut v.source {
        *c = x;
        return;
    }
    for op in &mut v.ops {
        if let Op::Range(lo, hi) = op {
            *hi = x + (*hi - *lo);
            *lo = x;
            return;
        }
    }
    // A binding without a range: a slider can't say what it should mean, so
    // it becomes a plain number.
    *v = Value { path: v.path.clone(), line: v.line, ..Value::constant(x) };
}

/// Shared bits for the card widgets.
pub(super) struct Ed<'a> {
    pub(super) insp: &'a mut Inspector,
    pub(super) changed: bool,
}

impl Ed<'_> {
    pub(super) fn mark_value(&mut self, v: &Value) {
        self.changed = true;
        if !v.path.is_empty() {
            self.insp.mark(&v.path, EditOrigin { yaml_path: v.path.clone(), line: v.line });
        }
    }

    pub(super) fn mark_field(&mut self, yaml_path: String) {
        self.changed = true;
        self.insp.mark(&yaml_path.clone(), EditOrigin { yaml_path, line: 0 });
    }
}

/// A big slider for a value's resting number.
pub(super) fn number(ui: &mut Ui, ed: &mut Ed, label: &str, v: &mut Value, range: std::ops::RangeInclusive<f32>) {
    let mut x = resting(v);
    if ui.add(egui::Slider::new(&mut x, range).text(label)).changed() {
        set_resting(v, x);
        ed.mark_value(v);
    }
}

/// Hue slider with a swatch of the colour it makes.
pub(super) fn hue(ui: &mut Ui, ed: &mut Ed, c: &mut Color) {
    ui.horizontal(|ui| {
        let (sat, val) = (resting(&c.sat), resting(&c.value));
        let mut h = resting(&c.hue);
        let swatch: Color32 = egui::ecolor::Hsva::new(h.rem_euclid(1.0), sat.clamp(0.0, 1.0), val.clamp(0.0, 1.0), 1.0).into();
        let (rect, _) = ui.allocate_exact_size(egui::vec2(28.0, 28.0), egui::Sense::hover());
        ui.painter().rect_filled(rect, 6.0, swatch);
        if ui.add(egui::Slider::new(&mut h, 0.0..=1.0).text("colour")).changed() {
            set_resting(&mut c.hue, h);
            ed.mark_value(&c.hue);
        }
    });
}

/// The "Reacts to [sound] / how much" pair, driving `v` (the card's main control).
pub(super) fn reacts(ui: &mut Ui, ed: &mut Ed, sounds: &[(String, String)], signals: &[String], v: &mut Value) {
    let choices = reacts_choices(sounds, signals);
    let (current, base, mut amount) = read_reaction(v);
    let current = current.map(str::to_string);
    let mut choice = current.clone();
    ui.horizontal(|ui| {
        ui.label("Reacts to");
        let text = match &current {
            None => "custom".to_string(),
            Some(sig) => choices.iter().find(|(_, s)| s == sig).map_or_else(|| friendly(sig), |(l, _)| l.clone()),
        };
        egui::ComboBox::from_id_salt("reacts").selected_text(text).show_ui(ui, |ui| {
            for (label, sig) in &choices {
                ui.selectable_value(&mut choice, Some(sig.clone()), label);
            }
        });
    });
    let reacting = choice.as_ref().is_some_and(|s| !s.is_empty());
    let how = ui.add_enabled(reacting, egui::Slider::new(&mut amount, 0.0..=1.0).text("how much"));
    if (choice != current || how.changed())
        && let Some(sig) = &choice
    {
        let sound = (!sig.is_empty()).then_some(sig.as_str());
        let mut new = reacts_to(base, sound, amount);
        new.path = v.path.clone();
        new.line = v.line;
        *v = new;
        ed.mark_value(v);
    }
    ui.small(summary(v));
}

pub(super) fn on_word(on: &SpawnOn) -> &str {
    match on {
        SpawnOn::Voice(v) => v,
        SpawnOn::Beat => "beat",
        SpawnOn::Bar => "bar",
        SpawnOn::Section => "section",
    }
}

/// A period as (amount, unit index into `UNITS`).
pub(super) const UNITS: [&str; 3] = ["seconds", "beats", "bars"];

/// "label [amount] [seconds/beats/bars ▾]" for a spawner period.
pub(super) fn period(ui: &mut Ui, ed: &mut Ed, label: &str, path: String, p: &mut Period, units: &[usize]) {
    let (mut x, mut u) = match *p {
        Period::Seconds(x) => (x, 0),
        Period::Beats(x) => (x, 1),
        Period::Bars(x) => (x, 2),
    };
    let before = (x, u);
    ui.horizontal(|ui| {
        ui.add(egui::Slider::new(&mut x, 0.25..=16.0).step_by(0.25).text(label));
        egui::ComboBox::from_id_salt(label).selected_text(UNITS[u]).width(80.0).show_ui(ui, |ui| {
            for &i in units {
                ui.selectable_value(&mut u, i, UNITS[i]);
            }
        });
    });
    if (x, u) != before {
        *p = [Period::Seconds(x), Period::Beats(x), Period::Bars(x)][u];
        ed.mark_field(path);
    }
}

/// The spawner card: when things appear, how many, how long they live, and
/// the template's main look. Edits apply to the next things it makes.
pub(super) fn spawner_card(ui: &mut Ui, ed: &mut Ed, sounds: &[(String, String)], signals: &[String], i: usize, sp: &mut Spawner) {
    let p = format!("spawners[{i}]");
    ui.small("Edits apply to the next ones that appear.");
    let current = on_word(&sp.on).to_string();
    let mut choice = current.clone();
    ui.horizontal(|ui| {
        ui.label("Appears on");
        let choices = appears_choices(sounds);
        let text = choices.iter().find(|(_, w)| *w == current).map_or(current.as_str(), |(l, _)| l.as_str());
        egui::ComboBox::from_id_salt("appears").selected_text(text).show_ui(ui, |ui| {
            for (label, word) in &choices {
                ui.selectable_value(&mut choice, word.clone(), label);
            }
        });
    });
    if choice != current {
        sp.on = match choice.as_str() {
            "beat" => SpawnOn::Beat,
            "bar" => SpawnOn::Bar,
            "section" => SpawnOn::Section,
            v => SpawnOn::Voice(v.to_string()),
        };
        ed.mark_field(format!("{p}.on"));
    }
    if ui.add(egui::Slider::new(&mut sp.threshold, 0.0..=1.0).text("only hits stronger than")).changed() {
        ed.mark_field(format!("{p}.threshold"));
    }
    let mut cd = sp.cooldown.unwrap_or(Period::Beats(1.0));
    period(ui, ed, "at most one every", format!("{p}.cooldown"), &mut cd, &[1, 2]);
    if sp.cooldown.is_some() || cd != Period::Beats(1.0) {
        sp.cooldown = Some(cd);
    }
    let mut max = sp.max as f32;
    if ui.add(egui::Slider::new(&mut max, 1.0..=32.0).step_by(1.0).text("how many at once")).changed() {
        sp.max = max as usize;
        ed.mark_field(format!("{p}.max"));
    }
    period(ui, ed, "lives for", format!("{p}.life"), &mut sp.life, &[0, 1, 2]);
    ui.separator();
    match &mut sp.template {
        Template::Sink(s) => {
            sliders(ui, ed, s, Sink::DESC.card);
            if let Some(b) = &mut s.body {
                hue(ui, ed, &mut b.color);
            }
            reacts(ui, ed, sounds, signals, &mut s.strength);
        }
        Template::Emitter(e) => {
            // The colour goes after the first slider ("amount").
            let (first, rest) = Emitter::DESC.card.split_at(1);
            sliders(ui, ed, e, first);
            hue(ui, ed, &mut e.color);
            sliders(ui, ed, e, rest);
        }
        Template::Vortex(v) => {
            sliders(ui, ed, v, Vortex::DESC.card);
            reacts(ui, ed, sounds, signals, &mut v.strength);
        }
    }
}

/// One slider per entry of `card` (from the kind's descriptor, kinds.rs).
pub(super) fn sliders<E: Entity>(ui: &mut Ui, ed: &mut Ed, e: &mut E, card: &[CardSlider]) {
    for s in card {
        let v = e.number_mut(s.key).expect("card slider names a field number_mut() doesn't know");
        number(ui, ed, s.label, v, s.min..=s.max);
    }
}
