//! Card widgets: sliders, the hue picker, the ♪ "follow the music" toggle, periods,
//! and the spawner card. `Ed` records which fields a widget changed.

// `use super::*` pulls in what cards/mod.rs imports and defines (Thing,
// Scene, Inspector, ...), so this file need not repeat the list.
use super::*;
use crate::inspector_words::friendly;
/// A card slider's "follow the music" settings (the ♪ toggle).
#[derive(Debug, Clone, PartialEq)]
pub struct Follow {
    /// The signal it follows: `bass.rms`, `mix.pan`, `beat.phase`, `focus.x`...
    pub signal: String,
    /// 0..1: how far the value moves, as a share of half the slider's width.
    pub amount: f32,
    /// Seconds of smoothing (0 = jumpy, ~0.5 = lazy).
    pub smooth: f32,
}

/// Signals centred on 0 (stereo pan -1..1, a position like `focus.x`):
/// they swing the value both ways around the slider instead of only up.
fn centred(signal: &str) -> bool {
    signal.ends_with(".pan") || signal.starts_with("focus.")
}

/// Build the value for "follows `f.signal`" around the slider value `base`.
/// `width` is half the slider's range, so "how much" = 1 means a swing as
/// big as half the slider, whatever its units.
pub fn follow_value(base: f32, f: &Follow, width: f32) -> Value {
    let k = f.amount * width;
    let (source, ops) = match f.signal.as_str() {
        // A pulse: 1 right on the beat (bar), fading to 0 until the next.
        "beat.phase" => (Source::BeatPhase, vec![Op::Invert, Op::Range(base, base + k)]),
        "bar.phase" => (Source::BarPhase, vec![Op::Invert, Op::Range(base, base + k)]),
        // value = base + k * signal (`range` would clip the negative half).
        s if centred(s) => (
            Source::Signal(s.to_string()),
            vec![Op::Smooth(f.smooth), Op::Scale(Box::new(Value::constant(k))), Op::Offset(Box::new(Value::constant(base)))],
        ),
        // Loudness, brightness (0..1): rests at `base`, rises with the sound.
        s => (Source::Signal(s.to_string()), vec![Op::Smooth(f.smooth), Op::Range(base, base + k)]),
    };
    let state = vec![OpState::default(); ops.len()];
    Value { source, ops, state, line: 0, path: String::new(), last: base }
}

/// A plain number inside an op (`scale: 0.5`), if it is one.
fn const_of(v: &Value) -> Option<f32> {
    match v.source {
        Source::Const(c) if v.ops.is_empty() => Some(c),
        _ => None,
    }
}

/// Read a value back as the card's follow settings. None for a constant,
/// or for a binding the cards didn't make (shown as "custom").
pub fn read_follow(v: &Value, width: f32) -> Option<Follow> {
    let width = width.max(1e-6);
    let signal = match &v.source {
        Source::BeatPhase => "beat.phase".to_string(),
        Source::BarPhase => "bar.phase".to_string(),
        Source::Signal(s) => s.clone(),
        _ => return None,
    };
    let (smooth, amount) = match v.ops.as_slice() {
        [Op::Invert, Op::Range(lo, hi)] => (0.15, (hi - lo) / width),
        [Op::Smooth(t), Op::Range(lo, hi)] => (*t, (hi - lo) / width),
        [Op::Smooth(t), Op::Scale(k), Op::Offset(b)] if const_of(b).is_some() => (*t, const_of(k)? / width),
        _ => return None,
    };
    Some(Follow { signal, amount, smooth })
}

/// The ♪ toggle: a constant becomes "follows `default_signal`" around its
/// number; a binding becomes its resting number again. Keeps the value's
/// place in the file (`path`, `line`) so saving rewrites that one field.
pub fn toggle_follow(v: &Value, default_signal: &str, width: f32) -> Value {
    let mut new = match v.source {
        Source::Const(c) => follow_value(c, &Follow { signal: default_signal.to_string(), amount: 0.5, smooth: 0.15 }, width),
        _ => Value::constant(resting(v)),
    };
    new.path = v.path.clone();
    new.line = v.line;
    new
}

/// What the ♪ menu calls oscillating (a sentinel, never a real signal).
pub const OSCILLATE: &str = "~oscillate";

/// A card slider's "oscillate" settings: the value swings around the
/// slider's number in time with the music.
#[derive(Debug, Clone, PartialEq)]
pub struct Oscillate {
    pub shape: LfoShape,
    /// One full swing, in beats or bars (locked to the beat grid).
    pub period: Period,
    /// 0..1: where in the swing it starts.
    pub phase: f32,
    /// How far it swings each way, in the slider's own units.
    pub amount: f32,
    /// A loudness signal (`mix.rms`) that widens the swing, or None.
    pub louder: Option<String>,
}

impl Oscillate {
    /// What the ♪ menu starts with: a gentle sine over 8 bars.
    pub fn default_for(width: f32) -> Oscillate {
        Oscillate { shape: LfoShape::Sine, period: Period::Bars(8.0), phase: 0.0, amount: width * 0.25, louder: None }
    }
}

/// Friendly names for the wave shapes, in menu order.
pub const SHAPES: [(LfoShape, &str); 5] = [
    (LfoShape::Sine, "smooth (sine)"),
    (LfoShape::Tri, "triangle"),
    (LfoShape::Saw, "ramp (saw)"),
    (LfoShape::Square, "back and forth (square)"),
    (LfoShape::Noise, "random-smooth"),
];

/// A finished value from a source and ops (one state slot per op).
fn make(source: Source, ops: Vec<Op>, last: f32) -> Value {
    let state = vec![OpState::default(); ops.len()];
    Value { source, ops, state, line: 0, path: String::new(), last }
}

/// Build "oscillate around `base`":
/// `{ lfo, period, phase, range: [-1, 1], scale: <how far>, offset: base }`.
/// WHY not sum/mul: base + lfo * amount says the same thing with plain ops,
/// and it keeps the binding one flat map in the YAML.
/// With `louder`, "how far" becomes `{ from: <sound>, smooth: 0.3, range: [0, amount] }`,
/// i.e. amount times the sound's smoothed loudness.
pub fn oscillate_value(base: f32, o: &Oscillate) -> Value {
    let how_far = match &o.louder {
        None => Value::constant(o.amount),
        Some(s) => make(Source::Signal(s.clone()), vec![Op::Smooth(0.3), Op::Range(0.0, o.amount)], 0.0),
    };
    let lfo = Source::Lfo { shape: o.shape, period: o.period, phase: o.phase };
    let ops = vec![Op::Range(-1.0, 1.0), Op::Scale(Box::new(how_far)), Op::Offset(Box::new(Value::constant(base)))];
    make(lfo, ops, base)
}

/// Read a value back as oscillate settings (None if the cards didn't make it).
/// Returns the settings and the resting number.
pub fn read_oscillate(v: &Value) -> Option<(Oscillate, f32)> {
    let Source::Lfo { shape, period, phase } = v.source else { return None };
    let [Op::Range(lo, hi), Op::Scale(k), Op::Offset(b)] = v.ops.as_slice() else { return None };
    if (*lo, *hi) != (-1.0, 1.0) {
        return None;
    }
    let base = const_of(b)?;
    let (amount, louder) = match (const_of(k), &k.source, k.ops.as_slice()) {
        (Some(a), _, _) => (a, None),
        (None, Source::Signal(s), [Op::Smooth(_), Op::Range(z, a)]) if *z == 0.0 => (*a, Some(s.clone())),
        _ => return None,
    };
    Some((Oscillate { shape, period, phase, amount, louder }, base))
}

/// One readable line for an oscillation, e.g.
/// "swings every 8 bars · ±0.25 · wider when Whole mix is loud".
pub fn oscillate_summary(o: &Oscillate) -> String {
    let mut s = format!("swings every {} · ±{}", crate::inspector_words::period_text(&o.period), crate::inspector_words::short(o.amount));
    if let Some(sig) = &o.louder {
        // `mix.rms` -> "Whole mix – loudness" -> "Whole mix": just the sound's name.
        let name = friendly(sig);
        s += &format!(" · wider when {} is loud", name.split(" – ").next().unwrap_or(&name));
    }
    s
}

/// What "follows" offers: label and signal. Built from the loaded bundle,
/// so a voice is listed only with the signals it really has.
pub fn follow_choices(sounds: &[(String, String)], signals: &[String]) -> Vec<(String, String)> {
    let mut list = Vec::new();
    for (id, label) in sounds {
        for (suffix, what) in [("rms", ""), ("pan", " (stereo)"), ("centroid", " (brightness)")] {
            let sig = format!("{id}.{suffix}");
            if signals.contains(&sig) {
                list.push((format!("{label}{what}"), sig));
            }
        }
    }
    list.push(("Beat".into(), "beat.phase".into()));
    list.push(("Bar".into(), "bar.phase".into()));
    list
}

/// Extra, meaningful choices for the grid's drift (axis 0 = sideways, 1 =
/// forwards), listed before the voices.
pub fn drift_presets(axis: usize, signals: &[String]) -> Vec<(String, String)> {
    let mut list = Vec::new();
    if axis == 0 && signals.iter().any(|s| s == "mix.pan") {
        list.push(("stereo balance".to_string(), "mix.pan".to_string()));
    }
    // `focus.*` comes from the camera follow (scene_file/focus.rs) and is
    // always there.
    list.push(("towards the action".to_string(), if axis == 0 { "focus.x" } else { "focus.y" }.to_string()));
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
    // An oscillation's `range: [-1, 1]` is the wave, not the slider: its
    // resting number is the `offset`.
    if let Some((_, base)) = read_oscillate(v) {
        return base;
    }
    // Steps: the slider shows (and moves) the first position.
    if let Some(st) = read_steps(v) {
        return st.values.first().copied().unwrap_or(0.0);
    }
    match v.source {
        Source::Const(c) => c,
        _ => v
            .ops
            .iter()
            .find_map(|o| match o {
                Op::Range(lo, _) => Some(*lo),
                Op::Offset(b) => const_of(b),
                _ => None,
            })
            .unwrap_or(v.last),
    }
}

/// Move a value's resting number to `x`, keeping how much it reacts.
pub(super) fn set_resting(v: &mut Value, x: f32) {
    if let Source::Const(c) = &mut v.source {
        *c = x;
        return;
    }
    if let Some((o, _)) = read_oscillate(v) {
        *v = Value { path: v.path.clone(), line: v.line, ..oscillate_value(x, &o) };
        return;
    }
    // Steps: shift every position by the same amount, keeping their shape.
    if let Some(mut st) = read_steps(v) {
        let d = x - st.values.first().copied().unwrap_or(0.0);
        st.values.iter_mut().for_each(|p| *p += d);
        *v = Value { path: v.path.clone(), line: v.line, ..steps_value(&st) };
        return;
    }
    for op in &mut v.ops {
        if let Op::Range(lo, hi) = op {
            *hi = x + (*hi - *lo);
            *lo = x;
            return;
        }
        if let Op::Offset(b) = op
            && const_of(b).is_some()
        {
            b.source = Source::Const(x);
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
    /// What a ♪ "follows" menu offers (see `follow_choices`).
    pub(super) choices: Vec<(String, String)>,
    /// (voice id, label) of every sound, for "move on [sound ▾]".
    pub(super) sounds: Vec<(String, String)>,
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

/// A row of choices that marks its field (`path` in the file) for saving.
pub(super) fn choice<T: Copy + PartialEq>(ui: &mut Ui, ed: &mut Ed, label: &str, path: String, v: &mut T, options: &[(T, &str, &str)]) {
    ui.horizontal(|ui| {
        ui.label(label);
        for &(o, name, hover) in options {
            if ui.selectable_label(*v == o, name).on_hover_text(hover).clicked() && *v != o {
                *v = o;
                ed.mark_field(path.clone());
            }
        }
    });
}

/// A big slider for a value's resting number, with its ♪ toggle.
pub(super) fn number(ui: &mut Ui, ed: &mut Ed, label: &str, v: &mut Value, range: std::ops::RangeInclusive<f32>) {
    number_with(ui, ed, label, v, range, &[]);
}

/// `number`, with `presets` listed first in its "follows" menu.
/// WHY one function for every slider: each card field gets the same ♪
/// "follow the music" controls without per-field code.
pub(super) fn number_with(
    ui: &mut Ui,
    ed: &mut Ed,
    label: &str,
    v: &mut Value,
    range: std::ops::RangeInclusive<f32>,
    presets: &[(String, String)],
) {
    let width = (range.end() - range.start()) * 0.5;
    let mut x = resting(v);
    let following = !matches!(v.source, Source::Const(_));
    let mut toggle = false;
    ui.horizontal(|ui| {
        if ui.add(egui::Slider::new(&mut x, range.clone()).text(label)).changed() {
            set_resting(v, x);
            ed.mark_value(v);
        }
        toggle = ui.selectable_label(following, "♪").on_hover_text("follow the music").clicked();
    });
    let choices: Vec<(String, String)> = presets.iter().chain(&ed.choices).cloned().collect();
    if toggle {
        let default = choices.first().map_or("beat.phase", |c| c.1.as_str());
        *v = toggle_follow(v, default, width);
        ed.mark_value(v);
        return;
    }
    if !following {
        return;
    }
    if let Some((o, base)) = read_oscillate(v) {
        oscillate_controls(ui, ed, label, v, &choices, o, base, width);
        return;
    }
    if let Some(st) = read_steps(v) {
        steps_controls(ui, ed, label, v, &choices, st, range.clone());
        return;
    }
    let Some(mut f) = read_follow(v, width) else {
        ui.small(format!("custom: {} (edit in Advanced)", summary(v)));
        return;
    };
    let before = f.clone();
    ui.push_id(label, |ui| {
        ui.horizontal(|ui| {
            ui.label("   follows");
            let text = choices.iter().find(|(_, s)| *s == f.signal).map_or_else(|| friendly(&f.signal), |(l, _)| l.clone());
            egui::ComboBox::from_id_salt("follows").selected_text(text).show_ui(ui, |ui| {
                for (l, sig) in &choices {
                    ui.selectable_value(&mut f.signal, sig.clone(), l);
                }
                ui.selectable_value(&mut f.signal, OSCILLATE.to_string(), "Oscillate");
                ui.selectable_value(&mut f.signal, STEPS.to_string(), "Steps");
            });
        });
        ui.add(egui::Slider::new(&mut f.amount, -1.0..=1.0).text("how much"));
        ui.add(egui::Slider::new(&mut f.smooth, 0.0..=1.0).text("smooth (s)"));
    });
    if f.signal == OSCILLATE {
        // Switch to oscillating around the same resting number.
        *v = Value { path: v.path.clone(), line: v.line, ..oscillate_value(resting(v), &Oscillate::default_for(width)) };
        ed.mark_value(v);
        return;
    }
    if f.signal == STEPS {
        let st = StepsCard::default_for(resting(v), width);
        *v = Value { path: v.path.clone(), line: v.line, ..steps_value(&st) };
        ed.mark_value(v);
        return;
    }
    if f != before {
        let mut new = follow_value(resting(v), &f, width);
        new.path = v.path.clone();
        new.line = v.line;
        *v = new;
        ed.mark_value(v);
    }
    ui.small(summary(v));
}

/// The ♪ controls of an oscillating slider: shape, every, how far, phase,
/// and "wider when [sound] is loud". Picking a sound in "follows" switches
/// back to following it.
#[allow(clippy::too_many_arguments)]
fn oscillate_controls(
    ui: &mut Ui,
    ed: &mut Ed,
    label: &str,
    v: &mut Value,
    choices: &[(String, String)],
    mut o: Oscillate,
    base: f32,
    width: f32,
) {
    let before = o.clone();
    let mut mode = OSCILLATE.to_string();
    // Only loudness signals make sense for "wider when ... is loud".
    let loud: Vec<&(String, String)> = choices.iter().filter(|(_, s)| s.ends_with(".rms")).collect();
    ui.push_id(label, |ui| {
        ui.horizontal(|ui| {
            ui.label("   follows");
            egui::ComboBox::from_id_salt("follows").selected_text("Oscillate").show_ui(ui, |ui| {
                for (l, sig) in choices {
                    ui.selectable_value(&mut mode, sig.clone(), l);
                }
                ui.selectable_value(&mut mode, OSCILLATE.to_string(), "Oscillate");
                ui.selectable_value(&mut mode, STEPS.to_string(), "Steps");
            });
        });
        ui.horizontal(|ui| {
            ui.label("   shape");
            let name = SHAPES.iter().find(|(s, _)| *s == o.shape).map_or("?", |(_, n)| n);
            egui::ComboBox::from_id_salt("shape").selected_text(name).show_ui(ui, |ui| {
                for (s, n) in SHAPES {
                    ui.selectable_value(&mut o.shape, s, n);
                }
            });
        });
        ui.horizontal(|ui| {
            ui.label("   every");
            // WHY split: the number and the unit are edited separately.
            let (mut n, mut bars) = match o.period {
                Period::Bars(n) => (n, true),
                Period::Beats(n) | Period::Seconds(n) => (n, false),
            };
            let (n0, bars0) = (n, bars);
            ui.add(egui::DragValue::new(&mut n).range(0.25..=256.0).speed(0.25));
            egui::ComboBox::from_id_salt("unit").selected_text(if bars { "bars" } else { "beats" }).show_ui(ui, |ui| {
                ui.selectable_value(&mut bars, false, "beats");
                ui.selectable_value(&mut bars, true, "bars");
            });
            // Only rewrite when touched, so a hand-written seconds period survives.
            if (n, bars) != (n0, bars0) {
                o.period = if bars { Period::Bars(n) } else { Period::Beats(n) };
            }
        });
        ui.add(egui::Slider::new(&mut o.amount, 0.0..=width.max(1e-3)).text("how far (±)"));
        ui.add(egui::Slider::new(&mut o.phase, 0.0..=1.0).text("phase"));
        ui.horizontal(|ui| {
            ui.label("   wider when");
            let text = o.louder.as_ref().map_or("none".to_string(), |s| loud.iter().find(|(_, x)| x == s).map_or_else(|| friendly(s), |(l, _)| l.clone()));
            egui::ComboBox::from_id_salt("louder").selected_text(text).show_ui(ui, |ui| {
                ui.selectable_value(&mut o.louder, None, "none");
                for (l, sig) in &loud {
                    ui.selectable_value(&mut o.louder, Some(sig.clone()), l);
                }
            });
            ui.label("is loud");
        });
    });
    if mode == STEPS {
        let st = StepsCard::default_for(base, width);
        *v = Value { path: v.path.clone(), line: v.line, ..steps_value(&st) };
        ed.mark_value(v);
        return;
    }
    if mode != OSCILLATE {
        // Back to following a sound, around the same resting number.
        let f = Follow { signal: mode, amount: 0.5, smooth: 0.15 };
        *v = Value { path: v.path.clone(), line: v.line, ..follow_value(base, &f, width) };
        ed.mark_value(v);
        return;
    }
    if o != before {
        *v = Value { path: v.path.clone(), line: v.line, ..oscillate_value(base, &o) };
        ed.mark_value(v);
    }
    ui.small(summary(v));
}

/// What the ♪ menu calls stepping (a sentinel, never a real signal).
pub const STEPS: &str = "~steps";

/// A card slider's "steps" settings: the value hops through a list of
/// positions, one hop per musical event (the `steps:` source).
#[derive(Debug, Clone, PartialEq)]
pub struct StepsCard {
    /// The positions, in the slider's own units.
    pub values: Vec<f32>,
    pub on: SpawnOn,
    /// Voice events weaker than this don't count.
    pub threshold: f32,
    /// Move on every n-th event.
    pub every: u32,
    /// Seconds to ease between positions (0 = jump).
    pub glide: f32,
}

impl StepsCard {
    /// What the ♪ menu starts with: low, middle, high, middle around `base`,
    /// moving on every bar.
    pub fn default_for(base: f32, width: f32) -> StepsCard {
        let d = width * 0.5;
        StepsCard { values: vec![base - d, base, base + d, base], on: SpawnOn::Bar, threshold: 0.0, every: 1, glide: 0.25 }
    }
}

/// Build `{ steps: [..], on, threshold, every, glide }` (plain numbers, no ops).
pub fn steps_value(st: &StepsCard) -> Value {
    let values = st.values.iter().map(|&x| Value::constant(x)).collect();
    let src = Steps { values, on: st.on.clone(), threshold: st.threshold, every: st.every.max(1), glide: st.glide, times: Vec::new() };
    make(Source::Steps(Box::new(src)), Vec::new(), st.values.first().copied().unwrap_or(0.0))
}

/// Read a value back as card steps (None unless it is a list of plain numbers).
pub fn read_steps(v: &Value) -> Option<StepsCard> {
    let Source::Steps(st) = &v.source else { return None };
    if !v.ops.is_empty() {
        return None;
    }
    let values = st.values.iter().map(const_of).collect::<Option<Vec<f32>>>()?;
    Some(StepsCard { values, on: st.on.clone(), threshold: st.threshold, every: st.every, glide: st.glide })
}

/// One readable line, e.g. "steps −0.8 → 0 → 0.8 → 0 · on strong bass hits · glide 0.25 s".
pub fn steps_summary(st: &StepsCard) -> String {
    use crate::inspector_words::short;
    // A real minus sign reads better than a hyphen.
    let list: Vec<String> = st.values.iter().map(|&x| short(x).replace('-', "−")).collect();
    let mut on = match &st.on {
        SpawnOn::Voice(v) if st.threshold > 0.0 => format!("on strong {v} hits"),
        SpawnOn::Voice(v) => format!("on {v} hits"),
        SpawnOn::Beat => "on beats".into(),
        SpawnOn::Bar => "on bars".into(),
        SpawnOn::Section => "on section changes".into(),
        SpawnOn::Signal(s) => format!("while {s} is high"),
    };
    if st.every > 1 {
        on += &format!(" (every {})", st.every);
    }
    let mut s = format!("steps {} · {on}", list.join(" → "));
    if st.glide > 0.0 {
        s += &format!(" · glide {} s", short(st.glide));
    }
    s
}

/// The ♪ controls of a stepping slider: the positions (+ / − / ↑ / ↓),
/// "move on", "only hits stronger than", "every" and "glide".
fn steps_controls(
    ui: &mut Ui,
    ed: &mut Ed,
    label: &str,
    v: &mut Value,
    choices: &[(String, String)],
    mut st: StepsCard,
    range: std::ops::RangeInclusive<f32>,
) {
    let before = st.clone();
    let mut mode = STEPS.to_string();
    let base = st.values.first().copied().unwrap_or(0.0);
    let width = (range.end() - range.start()) * 0.5;
    ui.push_id(label, |ui| {
        ui.horizontal(|ui| {
            ui.label("   follows");
            egui::ComboBox::from_id_salt("follows").selected_text("Steps").show_ui(ui, |ui| {
                for (l, sig) in choices {
                    ui.selectable_value(&mut mode, sig.clone(), l);
                }
                ui.selectable_value(&mut mode, OSCILLATE.to_string(), "Oscillate");
                ui.selectable_value(&mut mode, STEPS.to_string(), "Steps");
            });
        });
        // WHY collect the click first: we can't change the list while looping over it.
        let mut action: Option<(usize, i32)> = None; // (index, -1 up / +1 down / 0 remove)
        let n = st.values.len();
        for (i, x) in st.values.iter_mut().enumerate() {
            ui.horizontal(|ui| {
                ui.add(egui::Slider::new(x, range.clone()).text(format!("position {}", i + 1)));
                if ui.small_button("↑").clicked() && i > 0 {
                    action = Some((i, -1));
                }
                if ui.small_button("↓").clicked() && i + 1 < n {
                    action = Some((i, 1));
                }
                if ui.small_button("−").clicked() && n > 1 {
                    action = Some((i, 0));
                }
            });
        }
        match action {
            Some((i, 0)) => _ = st.values.remove(i),
            Some((i, d)) => st.values.swap(i, (i as i32 + d) as usize),
            None => {}
        }
        if ui.small_button("+ position").clicked() {
            st.values.push(st.values.last().copied().unwrap_or(0.0));
        }
        ui.horizontal(|ui| {
            ui.label("   move on");
            let mut word = on_to_word(&st.on).to_string();
            let list = appears_choices(&ed.sounds);
            let list: Vec<(String, String)> =
                list.into_iter().map(|(l, w)| if w == "section" { ("Section change".into(), w) } else { (l, w) }).collect();
            let text = list.iter().find(|(_, w)| *w == word).map_or(word.clone(), |(l, _)| l.clone());
            egui::ComboBox::from_id_salt("steps_on").selected_text(text).show_ui(ui, |ui| {
                for (l, w) in &list {
                    ui.selectable_value(&mut word, w.clone(), l);
                }
            });
            st.on = on_from_word(&word);
        });
        if matches!(st.on, SpawnOn::Voice(_)) {
            ui.add(egui::Slider::new(&mut st.threshold, 0.0..=1.0).text("only hits stronger than"));
        }
        let mut every = st.every as f32;
        if ui.add(egui::Slider::new(&mut every, 1.0..=16.0).step_by(1.0).text("every N")).changed() {
            st.every = every as u32;
        }
        ui.add(egui::Slider::new(&mut st.glide, 0.0..=2.0).text("glide (s)"));
    });
    if mode == OSCILLATE {
        *v = Value { path: v.path.clone(), line: v.line, ..oscillate_value(base, &Oscillate::default_for(width)) };
        ed.mark_value(v);
        return;
    }
    if mode != STEPS {
        let f = Follow { signal: mode, amount: 0.5, smooth: 0.15 };
        *v = Value { path: v.path.clone(), line: v.line, ..follow_value(base, &f, width) };
        ed.mark_value(v);
        return;
    }
    if st != before {
        *v = Value { path: v.path.clone(), line: v.line, ..steps_value(&st) };
        ed.mark_value(v);
    }
    ui.small(summary(v));
}

/// Hue slider (with its ♪ toggle) beside a swatch of the colour it makes.
pub(super) fn hue(ui: &mut Ui, ed: &mut Ed, c: &mut Color) {
    ui.horizontal(|ui| {
        let (sat, val) = (resting(&c.sat), resting(&c.value));
        let h = resting(&c.hue);
        let swatch: Color32 = egui::ecolor::Hsva::new(h.rem_euclid(1.0), sat.clamp(0.0, 1.0), val.clamp(0.0, 1.0), 1.0).into();
        let (rect, _) = ui.allocate_exact_size(egui::vec2(28.0, 28.0), egui::Sense::hover());
        ui.painter().rect_filled(rect, 6.0, swatch);
        ui.vertical(|ui| number(ui, ed, "colour", &mut c.hue, 0.0..=1.0));
    });
}

pub(super) fn on_word(on: &SpawnOn) -> &str {
    match on {
        SpawnOn::Voice(v) | SpawnOn::Signal(v) => v,
        SpawnOn::Beat => "beat",
        SpawnOn::Bar => "bar",
        SpawnOn::Section => "section",
    }
}

/// A period as (amount, unit index into `UNITS`).
pub(super) const UNITS: [&str; 3] = ["seconds", "beats", "bars"];

/// "label [amount] [seconds/beats/bars ▾]" for a spawner period.
pub(super) fn period(ui: &mut Ui, ed: &mut Ed, label: &str, path: String, p: &mut Period, units: &[usize]) {
    period_min(ui, ed, label, path, p, units, 0.25);
}

/// `period` with its own smallest value (`lead` must be able to reach 0).
pub(super) fn period_min(ui: &mut Ui, ed: &mut Ed, label: &str, path: String, p: &mut Period, units: &[usize], min: f32) {
    let (mut x, mut u) = match *p {
        Period::Seconds(x) => (x, 0),
        Period::Beats(x) => (x, 1),
        Period::Bars(x) => (x, 2),
    };
    let before = (x, u);
    ui.horizontal(|ui| {
        ui.add(egui::Slider::new(&mut x, min..=16.0).step_by(0.25).text(label));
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
pub(super) fn spawner_card(ui: &mut Ui, ed: &mut Ed, sounds: &[(String, String)], i: usize, sp: &mut Spawner) {
    let p = format!("spawners[{i}]");
    ui.small("Edits apply to the next ones that appear.");
    let current = on_word(&sp.on).to_string();
    let mut choice = current.clone();
    // White holes (a store that empties) say what opens them, and can also
    // follow a signal: the bright high end of the mix.
    let white = sp.store > 0.0;
    ui.horizontal(|ui| {
        ui.label(if white { "What music opens a white hole" } else { "Appears on" });
        let mut choices = appears_choices(sounds);
        if white || matches!(sp.on, SpawnOn::Signal(_)) {
            choices.insert(0, ("The high end of the mix (bright)".into(), "mix.band.high".into()));
        }
        if let Some(c) = choices.iter_mut().find(|c| c.1 == "bar") {
            c.0 = "Bar (a timer)".into();
        }
        let text = choices.iter().find(|(_, w)| *w == current).map_or(current.as_str(), |(l, _)| l.as_str());
        egui::ComboBox::from_id_salt("appears").selected_text(text).show_ui(ui, |ui| {
            for (label, word) in &choices {
                ui.selectable_value(&mut choice, word.clone(), label);
            }
        });
    });
    if choice != current {
        sp.on = crate::scene_file::on_from_word(&choice);
        ed.mark_field(format!("{p}.on"));
    }
    let gate = if matches!(sp.on, SpawnOn::Signal(_)) { "only while (2 s average) above" } else { "only hits stronger than" };
    if ui.add(egui::Slider::new(&mut sp.threshold, 0.0..=1.0).text(gate)).changed() {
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
    // WHY: things created early can travel in and land exactly on the hit.
    period_min(ui, ed, "arrives early by", format!("{p}.lead"), &mut sp.lead, &[0, 1, 2], 0.0);
    // White holes: a store that empties (then it closes) and a wandering path.
    for (key, label, v, max) in [
        ("store", "How much matter it holds (0 = off)", &mut sp.store, 60.0),
        ("wander", "How fast it wanders", &mut sp.wander, 0.5),
        ("reach", "How far it wanders", &mut sp.reach, 4.0),
        // Black holes dying away (sink spawners).
        ("fade_out", "How long a black hole takes to die away", &mut sp.fade_out, 10.0),
        ("ringdown", "How much it wobbles as it dies", &mut sp.ringdown, 1.0),
        ("ring_freq", "How fast it wobbles", &mut sp.ring_freq, 4.0),
        // Black holes swallowing smaller ones they touch (0 = off).
        ("swallow", "How long a black hole takes to swallow a smaller one it touches (0 = never)", &mut sp.swallow, 5.0),
        // Room between holes, so matter has space to orbit (0 = off).
        ("min_gap", "How much room holes keep between them (0 = none)", &mut sp.min_gap, 4.0),
    ] {
        if ui.add(egui::Slider::new(v, 0.0..=max).text(label)).changed() {
            ed.mark_field(format!("{p}.{key}"));
        }
    }
    // `formation:` figures the improbability drive throws out on each hit.
    if let Some(f) = &mut sp.formation {
        for (key, label, v, lo, hi) in [
            ("hold", "How long a shape holds together (beats)", &mut f.hold, 0.0, 4.0),
            ("size", "How big shapes are on screen", &mut f.size, 0.05, 1.5),
            ("count", "How many specks make a shape", &mut f.count, 50.0, 3000.0),
            ("faint", "How faint the shapes are", &mut f.faint, 0.0, 1.0),
            ("off_centre", "How far off-centre shapes leave", &mut f.off_centre, 0.0, 1.0),
            ("speed", "How fast shapes fly away", &mut f.speed, 0.0, 4.0),
            ("scatter", "How fast shapes melt into dust", &mut f.scatter, 0.0, 0.5),
            ("charge", "How much each synth hit builds up (0 = every hit makes a shape)", &mut f.charge, 0.0, 2.0),
            ("release", "How much synth builds up before the drive releases a shape", &mut f.release, 0.1, 20.0),
            ("leak", "How fast the build-up leaks away (per second)", &mut f.leak, 0.0, 2.0),
            ("spread", "How widely shapes scatter in direction (degrees)", &mut f.spread, 0.0, 80.0),
            ("edge", "How much of each shape sits on its outline (1 = all, less = a soft fill inside)", &mut f.edge, 0.0, 1.0),
            ("fuzz", "How soft the outline is (0 = a clean line)", &mut f.fuzz, 0.0, 1.0),
        ] {
            if ui.add(egui::Slider::new(v, lo..=hi).text(label)).changed() {
                ed.mark_field(format!("{p}.formation.{key}"));
            }
        }
        if shape_choice(ui, &mut f.shapes) {
            ed.mark_field(format!("{p}.formation.shapes"));
        }
    }
    ui.separator();
    match &mut sp.template {
        Template::Sink(s) => {
            sliders(ui, ed, s, Sink::DESC.card);
            if let Some(b) = &mut s.body {
                hue(ui, ed, &mut b.color);
            }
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

/// Tick boxes for which shapes the improbability drive may make: one per
/// group, and one per shape (folded away). Returns true when changed.
fn shape_choice(ui: &mut Ui, list: &mut Vec<String>) -> bool {
    use crate::formation::{expand, tidy, GROUPS, SHAPES};
    let mut chosen = expand(list);
    let mut changed = false;
    ui.label("Shapes the drive may make:");
    ui.horizontal_wrapped(|ui| {
        for (group, members) in GROUPS {
            let mut on = members.iter().all(|m| chosen.contains(m));
            if ui.checkbox(&mut on, *group).changed() {
                chosen.retain(|s| !members.contains(s));
                if on {
                    chosen.extend(members.iter());
                }
                changed = true;
            }
        }
    });
    ui.collapsing("Single shapes", |ui| {
        ui.horizontal_wrapped(|ui| {
            for s in SHAPES {
                let mut on = chosen.contains(s);
                if ui.checkbox(&mut on, *s).changed() {
                    chosen.retain(|c| c != s);
                    if on {
                        chosen.push(s);
                    }
                    changed = true;
                }
            }
        });
    });
    // Nothing ticked would fall back to the old eight: keep the old list.
    if changed && !chosen.is_empty() {
        *list = tidy(&chosen);
        return true;
    }
    false
}
