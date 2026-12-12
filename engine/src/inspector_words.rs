//! Plain-language words for the inspector: friendly signal names, one-line
//! binding summaries, hover hints and slider ranges per field.
//!
//! WHY a separate file: these are tables of words, not widget code; keeping
//! them here makes them easy to read and reword.

use std::ops::RangeInclusive;

use crate::scene_file::*;

/// `drums.rms` -> "Drums – loudness"; `beat.phase` -> "Beat position".
/// Unknown ids (e.g. scene links like `level`) come back unchanged.
pub fn friendly(id: &str) -> String {
    match id {
        "time" => return "Time (seconds)".into(),
        "beat.phase" => return "Beat position".into(),
        "bar.phase" => return "Bar position".into(),
        "section.progress" => return "Section progress".into(),
        "section.index" => return "Section number".into(),
        "section.last" => return "In the last section".into(),
        "song.progress" => return "Song progress".into(),
        "tempo" => return "Tempo (beats per second)".into(),
        "section" => return "Section name".into(),
        "velocity" => return "Hit strength".into(),
        "orientation" => return "Screen orientation".into(),
        "aspect" => return "Screen shape (width ÷ height)".into(),
        _ => {}
    }
    let Some((stem, feature)) = id.split_once('.') else { return id.to_string() };
    let stem = match stem {
        "mix" => "Whole mix".to_string(),
        "midi" => "MIDI".to_string(),
        s => capitalise(s),
    };
    let feature = match feature {
        "rms" => "loudness",
        "centroid" => "brightness",
        "onset" => "attacks",
        "flux" => "change",
        "pan" => "left/right",
        "gate" => "on/off",
        "low" => "lows",
        "mid" => "mids",
        "high" => "highs",
        f => f,
    };
    format!("{stem} – {feature}")
}

/// A voice's name for the cards: "Whole mix", "Bass", or for MIDI the
/// track name and channel, e.g. "Hausbass NUC (MIDI 1)".
pub fn voice_label(v: &crate::analysis::Voice) -> String {
    match (v.is_midi(), &v.name, v.channel) {
        (true, Some(name), Some(ch)) => format!("{name} (MIDI {ch})"),
        (true, None, Some(ch)) => format!("MIDI {ch}"),
        (true, Some(name), None) => format!("{name} (MIDI)"),
        _ if v.id == "mix" => "Whole mix".into(),
        _ => capitalise(&v.id),
    }
}

fn capitalise(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().collect::<String>() + c.as_str()).unwrap_or_default()
}

/// Lower-case friendly name, for use inside a sentence.
fn lower(id: &str) -> String {
    friendly(id).replace(" – ", " ").to_lowercase()
}

/// A number short enough for a header ("0.4", "60").
pub fn short(x: f32) -> String {
    let r = (x as f64 * 100.0).round() / 100.0;
    if r == 0.0 { "0".into() } else { format!("{r}") }
}

pub fn period_text(p: &Period) -> String {
    match *p {
        Period::Seconds(x) => format!("{} s", short(x)),
        Period::Beats(x) => format!("{} beat{}", short(x), if x == 1.0 { "" } else { "s" }),
        Period::Bars(x) => format!("{} bar{}", short(x), if x == 1.0 { "" } else { "s" }),
    }
}

/// One readable line for a binding, e.g.
/// "follows bass loudness · smoothed 0.4 s · 0.09 → 0.14".
pub fn summary(v: &Value) -> String {
    // A card's "oscillate" binding reads as one sentence, not its parts.
    if let Some((o, _)) = crate::cards::read_oscillate(v) {
        return crate::cards::oscillate_summary(&o);
    }
    if let Some(st) = crate::cards::read_steps(v) {
        return crate::cards::steps_summary(&st);
    }
    let mut parts = vec![match &v.source {
        Source::Const(c) => format!("fixed at {}", short(*c)),
        Source::Signal(n) => format!("follows {}", lower(n)),
        Source::Hits(voice) => format!("pulses on {voice} hits"),
        Source::Pitch(voice) => format!("follows {voice} pitch"),
        Source::Note(voice) => format!("follows {voice} notes"),
        Source::Lfo { shape, period, .. } => format!("{} wave every {}", format!("{shape:?}").to_lowercase(), period_text(period)),
        Source::Combine(c, items) => format!("{} of {} values", combine_name(*c), items.len()),
        Source::Steps(st) => format!("steps through {} values", st.values.len()),
        other => format!("follows {}", lower(&source_name(other).unwrap_or_default())),
    }];
    for op in &v.ops {
        parts.push(match op {
            Op::Envelope { attack, release } if *attack < 0.02 => format!("fades {} s", short(*release)),
            Op::Envelope { attack, release } => format!("rises {} s, fades {} s", short(*attack), short(*release)),
            Op::Smooth(x) => format!("smoothed {} s", short(*x)),
            Op::Curve(x) => format!("curve {}", short(*x)),
            Op::Range(a, b) => format!("{} → {}", short(*a), short(*b)),
            Op::Notes(a, b) => format!("notes {}–{}", short(*a), short(*b)),
            Op::Clamp(a, b) => format!("kept within {}–{}", short(*a), short(*b)),
            Op::Scale(_) => "scaled".into(),
            Op::Offset(_) => "shifted".into(),
            Op::Map { keys, .. } => format!("{} set values", keys.len()),
            Op::Quantize(p) => format!("steps every {}", period_text(p)),
            Op::Invert => "flipped".into(),
            Op::Below(k) => format!("on when below {}", short(*k)),
            Op::Above(k) => format!("on when above {}", short(*k)),
        });
    }
    parts.join(" · ")
}

/// The last word of a path: `emitters[bass].body.size` -> "size".
pub fn key(path: &str) -> &str {
    let k = path.rsplit('.').next().unwrap_or(path);
    k.split('[').next().unwrap_or(k)
}

/// What a field does on screen (hover text).
pub fn hint(path: &str) -> &'static str {
    match key(path) {
        "fov" => "How wide the camera sees, in degrees. Bigger = more in view, smaller = zoomed in.",
        "roll" => "Tilts the whole picture, in degrees.",
        "radius" if path.contains("pos") => "Distance from the centre point it circles around.",
        "radius" => "How far its pull or swirl reaches.",
        "angle" => "Where on its circle it sits, in degrees (0–360 is one full turn).",
        "elevation" => "How high above the circle's plane it sits, in degrees.",
        "x" | "y" | "z" => "Position along this axis (scene units).",
        "fog_density" => "How quickly far things fade into the fog colour.",
        "rate" => "Particles born per second.",
        "count" => "Particles thrown out by each burst.",
        "speed" => "How fast things move.",
        "spread" => "How wide the spray is, in degrees.",
        "life" => "How long each particle lives, in seconds.",
        "strength" => "How hard it pulls (well) or spins (swirl) particles.",
        "sides" => "Corners of a polygon, points of a star, arms of a cactus (0-2); a tree below 5 is a pine.",
        "size" => "How big it is on screen.",
        "rotation" => "Turns the shape, in degrees.",
        "hue" => "Colour around the colour wheel (0 and 1 are both red).",
        "sat" => "How colourful: 0 = grey, 1 = full colour.",
        "value" => "Brightness of the colour before glow.",
        "intensity" => "How strongly it glows (above 1 blooms).",
        "fill" => "0 = outline only, 1 = solid.",
        "shade" => "How much the shape is shaded like a 3D object.",
        "line_width" => "Thickness of the outline.",
        "wobble" => "How much the outline wobbles.",
        "wobble_speed" => "How fast the outline wobbles.",
        "variant" => "Which plant: tree 0 round, 1 pine, 2 palm, 3 bush, 4 willow, 5 poplar; cactus 0 saguaro, 1 barrel, 2 prickly pear, 3 organ pipe; cloud 0 cumulus, 1 towering, 2 flat, 3 twin heaps.",
        "morph" => "0 = this plant, 1 = turned into the other plant (tree <-> cactus).",
        "morph_variant" => "Which of the other plants the morph turns into.",
        "flow_scale" => "Size of the swirling currents that push particles.",
        "flow_speed" => "How quickly the currents change.",
        "flow_strength" => "How hard the currents push.",
        "drag" => "Air resistance: higher stops particles sooner.",
        "exposure" => "Overall brightness of the picture.",
        "bloom_intensity" => "How much bright things glow.",
        "bloom_threshold" => "How bright something must be before it glows.",
        "vignette" => "Darkens the corners of the picture.",
        "chromatic" => "Colour fringes towards the edges (lens effect).",
        "grain" => "Film-grain noise over the picture.",
        "shake" => "Camera shake.",
        "spacing" => "Distance between grid lines.",
        "amplitude" => "How high the grid's waves are.",
        "wavelength" => "Distance between wave crests.",
        "wells" => "How much wells and swirls bend the grid.",
        "when" => "The sink lets its particles go while this is 1.",
        "force" => "How hard released particles are thrown out.",
        _ => "",
    }
}

/// A slider range that suits the field; None = plain number field.
pub fn range(path: &str) -> Option<RangeInclusive<f32>> {
    Some(match key(path) {
        "angle" | "rotation" => 0.0..=360.0,
        "elevation" => -90.0..=90.0,
        "roll" => -180.0..=180.0,
        "fov" => 10.0..=120.0,
        "spread" => 0.0..=180.0,
        "hue" | "sat" | "value" | "fill" | "shade" | "vignette" | "chromatic" | "grain" | "shake" | "fog_density" => 0.0..=1.0,
        "intensity" => 0.0..=5.0,
        "exposure" | "bloom_intensity" | "bloom_threshold" => 0.0..=4.0,
        "size" => 0.0..=0.5,
        "line_width" | "wobble" => 0.0..=0.5,
        "wobble_speed" | "flow_speed" | "speed" => 0.0..=10.0,
        "rate" => 0.0..=500.0,
        "count" => 0.0..=5000.0,
        "radius" | "strength" | "flow_strength" | "drag" | "spacing" | "wavelength" | "life" => 0.0..=10.0,
        "flow_scale" => 0.0..=5.0,
        "amplitude" => 0.0..=0.2,
        "sides" => 0.0..=12.0, // 0..2 matter for a cactus
        "morph" => 0.0..=1.0,
        "variant" | "morph_variant" => 0.0..=5.0,
        _ => return None,
    })
}

/// "emitter · chevrons" style label words for an entity kind.
pub fn emitter_kind(e: &Emitter) -> String {
    let shape = e.shape.name();
    let plural = if shape.ends_with('s') { shape.to_string() } else { format!("{shape}s") };
    let how = if e.bursts.is_some() { "bursts" } else { "emitter" };
    format!("{how} · {plural}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn friendly_names() {
        assert_eq!(friendly("drums.rms"), "Drums – loudness");
        assert_eq!(friendly("mix.centroid"), "Whole mix – brightness");
        assert_eq!(friendly("beat.phase"), "Beat position");
        assert_eq!(friendly("level"), "level");
    }

    #[test]
    fn binding_summary() {
        let v = Value {
            source: Source::Signal("bass.rms".into()),
            ops: vec![Op::Smooth(0.4), Op::Range(0.09, 0.14)],
            ..Value::constant(0.0)
        };
        assert_eq!(summary(&v), "follows bass loudness · smoothed 0.4 s · 0.09 → 0.14");
        let h = Value { source: Source::Hits("drums".into()), ops: vec![Op::Envelope { attack: 0.005, release: 0.2 }], ..Value::constant(0.0) };
        assert_eq!(summary(&h), "pulses on drums hits · fades 0.2 s");
    }
}
