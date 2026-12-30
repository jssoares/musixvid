//! Save inspector edits back into the scene's YAML file, in place.
//!
//! WHY not just re-write the whole file: the scene file is hand-written, with
//! comments and a layout the musician chose. So we re-read the file with
//! character positions, and for every edited field compare the new value with
//! what is written there. Only the numbers/words that really changed are
//! replaced; if a field changed shape (e.g. a constant became a binding), that
//! one field's text is re-written in flow style (`{ from: x, range: [a, b] }`).

use saphyr::{LoadableYamlNode, MarkedYamlOwned, ScalarOwned, YamlDataOwned};

use std::collections::{HashMap, HashSet};
use std::path::Path;

use super::edit::EditOrigin;
use super::model::*;
use super::parse_value::{parse_hex, parse_period};

// Structural edits (add / copy / remove a whole thing) live in lists.rs.
mod lists;
pub use lists::{ListEdit, save_scene_text};
// Reset to the scene's original, as text.
mod restore;
pub use restore::restore_text;
pub(crate) use restore::split_item;

/// A new value, ready to be written as YAML text.
#[derive(Debug, Clone, PartialEq)]
pub enum Y {
    Num(f32),
    Str(String),
    Bool(bool),
    Seq(Vec<Y>),
    Map(Vec<(String, Y)>),
}

impl Y {
    /// Flow-style YAML text (fits on one line).
    pub fn to_flow(&self) -> String {
        match self {
            Y::Num(x) => num(*x),
            Y::Str(s) => quote(s),
            Y::Bool(b) => b.to_string(),
            Y::Seq(items) => format!("[{}]", items.iter().map(Y::to_flow).collect::<Vec<_>>().join(", ")),
            Y::Map(m) => {
                let parts: Vec<String> = m.iter().map(|(k, v)| format!("{k}: {}", v.to_flow())).collect();
                format!("{{ {} }}", parts.join(", "))
            }
        }
    }
}

/// A number in its shortest exact form ("0.14", "0.00004", "3").
/// WHY `{}` on the f32 itself: Rust prints the shortest text that reads back
/// as the very same f32, so nothing is rounded away and no "0.14000001" noise.
fn num(x: f32) -> String {
    if x == 0.0 {
        return "0".into(); // also turns -0 into 0
    }
    if !x.is_finite() {
        return if x.is_nan() { ".nan".into() } else if x > 0.0 { ".inf".into() } else { "-.inf".into() };
    }
    let s = format!("{x}");
    // `{}` has no trailing zeros already; trim just in case, but keep "10".
    if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s }
}

/// Plain words stay bare; anything YAML might misread gets quotes
/// (`true`, `no`, `null`, `~`, numbers, `0x10`, `.5`, ...).
fn quote(s: &str) -> String {
    let lower = s.to_ascii_lowercase();
    let special = ["true", "false", "yes", "no", "on", "off", "y", "n", "null", "~"].contains(&lower.as_str());
    let first = s.chars().next().unwrap_or(' ');
    let number_like = first.is_ascii_digit() || "+-.".contains(first) || s.parse::<f64>().is_ok();
    let plain = !s.is_empty() && !special && !number_like && s.chars().all(|c| c.is_alphanumeric() || "._-".contains(c));
    if plain { s.to_string() } else { format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")) }
}

// ---------------------------------------------------------------- reading

/// A YAML node with where its text starts and ends (character offsets).
#[derive(Debug)]
struct SNode {
    kind: SKind,
    start: usize,
    end: usize,
}

#[derive(Debug)]
enum SKind {
    Num(f64),
    Str(String),
    Bool(bool),
    Other,
    Seq(Vec<SNode>),
    Map(Vec<(String, SNode)>),
}

fn read(text: &str) -> Result<SNode, String> {
    let docs = MarkedYamlOwned::load_from_str(text).map_err(|e| e.to_string())?;
    let doc = docs.into_iter().next().ok_or("empty file")?;
    let chars: Vec<char> = text.chars().collect();
    Ok(convert(doc, &chars))
}

fn convert(y: MarkedYamlOwned, chars: &[char]) -> SNode {
    let start = y.span.start.index();
    let end = y.span.end.index();
    let kind = match y.data {
        YamlDataOwned::Value(s) => match s {
            ScalarOwned::Boolean(b) => SKind::Bool(b),
            ScalarOwned::Integer(i) => SKind::Num(i as f64),
            ScalarOwned::FloatingPoint(f) => SKind::Num(f.into_inner()),
            ScalarOwned::String(s) => SKind::Str(s),
            ScalarOwned::Null => SKind::Other,
        },
        YamlDataOwned::Representation(s, _, _) => SKind::Str(s),
        YamlDataOwned::Sequence(items) => SKind::Seq(items.into_iter().map(|n| convert(n, chars)).collect()),
        YamlDataOwned::Mapping(map) => SKind::Map(
            map.into_iter()
                .map(|(k, v)| {
                    let key = match convert(k, chars).kind {
                        SKind::Str(s) => s,
                        SKind::Num(n) => n.to_string(),
                        SKind::Bool(b) => b.to_string(),
                        _ => String::new(),
                    };
                    (key, convert(v, chars))
                })
                .collect(),
        ),
        YamlDataOwned::Tagged(_, inner) => return convert(*inner, chars),
        _ => SKind::Other,
    };
    let mut n = SNode { kind, start, end };
    n.end = collection_end(&n, chars);
    n
}

/// Where a collection's text really ends. We don't trust the parser's end
/// for collections: a block map ends after its last child; a flow one
/// (`{ ... }` / `[ ... ]`) at its closing bracket.
fn collection_end(n: &SNode, chars: &[char]) -> usize {
    let last_child_end = match &n.kind {
        SKind::Seq(items) => items.last().map(|c| c.end),
        SKind::Map(m) => m.last().map(|(_, c)| c.end),
        _ => return n.end,
    };
    let close = match chars.get(n.start) {
        Some('{') => '}',
        Some('[') => ']',
        // Block collection: ends with its last child.
        _ => return last_child_end.unwrap_or(n.end),
    };
    let from = last_child_end.unwrap_or(n.start + 1);
    (from..chars.len()).find(|&i| chars[i] == close).map_or(n.end, |i| i + 1)
}

/// Find the node at an index path like `emitters[0].body.size` or `lattice.size[1]`.
fn find<'a>(root: &'a SNode, path: &str) -> Option<&'a SNode> {
    let mut node = root;
    for part in path.split('.') {
        // `size[1]` -> key `size`, then index 1 (indices may repeat: `a[0][2]`).
        let mut pieces = part.split('[');
        let key = pieces.next()?;
        if !key.is_empty() {
            let SKind::Map(m) = &node.kind else { return None };
            node = &m.iter().find(|(k, _)| k == key)?.1;
        }
        for idx in pieces {
            let i: usize = idx.trim_end_matches(']').parse().ok()?;
            let SKind::Seq(items) = &node.kind else { return None };
            node = items.get(i)?;
        }
    }
    Some(node)
}

// ---------------------------------------------------------------- comparing

/// One text replacement: characters `start..end` become `text`.
type Patch = (usize, usize, String);

/// Compare what's written (`old`) with the new value; collect the smallest
/// replacements that make the file say the new value.
fn diff(old: &SNode, new: &Y, out: &mut Vec<Patch>) {
    match (&old.kind, new) {
        (SKind::Seq(a), Y::Seq(b)) if a.len() == b.len() => {
            for (o, n) in a.iter().zip(b) {
                diff(o, n, out);
            }
        }
        // Same keys (in any order): only look inside.
        (SKind::Map(a), Y::Map(b)) if a.len() == b.len() && b.iter().all(|(k, _)| a.iter().any(|(ak, _)| ak == k)) => {
            for (k, n) in b {
                let o = &a.iter().find(|(ak, _)| ak == k).expect("checked above").1;
                diff(o, n, out);
            }
        }
        // A colour written as [r, g, b] keeps that form.
        (SKind::Seq(a), Y::Str(s)) if a.len() == 3 && parse_hex(s).is_some() => {
            let c = parse_hex(s).expect("checked");
            diff(old, &Y::Seq(c.iter().map(|x| Y::Num(*x)).collect()), out);
        }
        _ if same(&old.kind, new) => {}
        _ => out.push((old.start, old.end, new.to_flow())),
    }
}

/// Is the written scalar already this value? (Tolerant: `1beat` == `1beats`,
/// `#FFAA00` == `#ffaa00`, 0.1 == 0.10000001.)
fn same(old: &SKind, new: &Y) -> bool {
    let period = |k: Option<f64>, s: Option<&str>| k.map(|n| Period::Seconds(n as f32)).or_else(|| s.and_then(parse_period));
    match (old, new) {
        // WHY relative only: a fixed tolerance would call 0.000004 "the same" as 0.
        (SKind::Num(a), Y::Num(b)) => (*a as f32 - b).abs() <= 1e-6 * b.abs().max((*a as f32).abs()),
        (SKind::Bool(a), Y::Bool(b)) => a == b,
        (SKind::Str(a), Y::Str(b)) => {
            a == b || a.eq_ignore_ascii_case(b) && a.starts_with('#') || period(None, Some(a)).is_some_and(|p| period(None, Some(b)) == Some(p))
        }
        (SKind::Num(a), Y::Str(b)) => period(Some(*a), None).is_some_and(|p| parse_period(b) == Some(p)),
        _ => false,
    }
}

// ---------------------------------------------------------------- new values

fn period_y(p: &Period) -> Y {
    match *p {
        Period::Seconds(x) => Y::Num(x),
        Period::Beats(x) => Y::Str(format!("{}{}", num(x), if x == 1.0 { "beat" } else { "beats" })),
        Period::Bars(x) => Y::Str(format!("{}{}", num(x), if x == 1.0 { "bar" } else { "bars" })),
    }
}

fn pair(a: f32, b: f32) -> Y {
    Y::Seq(vec![Y::Num(a), Y::Num(b)])
}

/// The YAML spelling of a source that is just a name (`time`, `beat.phase`, a signal).
pub fn source_name(s: &Source) -> Option<String> {
    Some(match s {
        Source::Signal(n) => n.clone(),
        Source::Time => "time".into(),
        Source::BeatPhase => "beat.phase".into(),
        Source::BarPhase => "bar.phase".into(),
        Source::SectionProgress => "section.progress".into(),
        Source::SectionIndex => "section.index".into(),
        Source::SectionLast => "section.last".into(),
        Source::SongProgress => "song.progress".into(),
        Source::Tempo => "tempo".into(),
        Source::Section => "section".into(),
        Source::Velocity => "velocity".into(),
        Source::Orientation => "orientation".into(),
        Source::Aspect => "aspect".into(),
        _ => return None,
    })
}

/// A `Value` as YAML, in the same shape the parser reads (docs/scene-format.md).
pub fn value_y(v: &Value) -> Y {
    if v.ops.is_empty() {
        if let Source::Const(c) = v.source {
            return Y::Num(c);
        }
        if let Some(name) = source_name(&v.source) {
            return Y::Str(name);
        }
    }
    let mut m: Vec<(String, Y)> = Vec::new();
    match &v.source {
        Source::Const(c) => m.push(("from".into(), Y::Num(*c))),
        Source::Hits(n) => m.push(("hits".into(), Y::Str(n.clone()))),
        Source::Mass(n) => m.push(("mass".into(), Y::Str(n.clone()))),
        Source::Pitch(n) => m.push(("pitch".into(), Y::Str(n.clone()))),
        Source::Note(n) => m.push(("note".into(), Y::Str(n.clone()))),
        Source::Lfo { shape, period, phase } => {
            m.push(("lfo".into(), Y::Str(format!("{shape:?}").to_lowercase())));
            m.push(("period".into(), period_y(period)));
            if *phase != 0.0 {
                m.push(("phase".into(), Y::Num(*phase)));
            }
        }
        Source::Combine(c, items) => m.push((super::edit::combine_name(*c).into(), Y::Seq(items.iter().map(value_y).collect()))),
        Source::Steps(st) => {
            m.push(("steps".into(), Y::Seq(st.values.iter().map(value_y).collect())));
            m.push(("on".into(), Y::Str(super::parse_value::on_to_word(&st.on).to_string())));
            if st.threshold != 0.0 {
                m.push(("threshold".into(), Y::Num(st.threshold)));
            }
            if st.every != 1 {
                m.push(("every".into(), Y::Num(st.every as f32)));
            }
            if st.glide != 0.0 {
                m.push(("glide".into(), Y::Num(st.glide)));
            }
        }
        Source::Accumulate(a) => {
            m.push(("accumulate".into(), value_y(&a.input)));
            if a.decay != 0.0 {
                m.push(("decay".into(), Y::Num(a.decay)));
            }
        }
        other => m.push(("from".into(), Y::Str(source_name(other).unwrap_or_default()))),
    }
    for op in &v.ops {
        let (k, y) = match op {
            Op::Envelope { attack, release } => ("envelope", pair(*attack, *release)),
            Op::Smooth(x) => ("smooth", Y::Num(*x)),
            Op::Curve(x) => ("curve", Y::Num(*x)),
            Op::Range(a, b) => ("range", pair(*a, *b)),
            Op::Notes(a, b) => ("notes", pair(*a, *b)),
            Op::Clamp(a, b) => ("clamp", pair(*a, *b)),
            Op::Scale(inner) => ("scale", value_y(inner)),
            Op::Offset(inner) => ("offset", value_y(inner)),
            Op::Quantize(p) => ("quantize", period_y(p)),
            Op::Invert => ("invert", Y::Bool(true)),
            Op::Below(x) => ("below", Y::Num(*x)),
            Op::Above(x) => ("above", Y::Num(*x)),
            Op::Map { keys, default } => {
                let mut mm: Vec<(String, Y)> = keys.iter().map(|(k, x)| (k.clone(), Y::Num(*x))).collect();
                if let Some(d) = default {
                    mm.push(("default".into(), Y::Num(*d)));
                }
                ("map", Y::Map(mm))
            }
        };
        m.push((k.into(), y));
    }
    Y::Map(m)
}

/// Linear RGB -> "#rrggbb" (sRGB, the inverse of `parse_hex`).
fn hex(rgb: &[f32; 3]) -> Y {
    let b = |x: f32| {
        let s = if x <= 0.003_130_8 { x * 12.92 } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 };
        (s.clamp(0.0, 1.0) * 255.0).round() as u8
    };
    Y::Str(format!("#{:02x}{:02x}{:02x}", b(rgb[0]), b(rgb[1]), b(rgb[2])))
}

/// `emitters[3].rest` -> ("emitters", 3, "rest").
fn split_entity(path: &str) -> Option<(&str, usize, &str)> {
    let (list, rest) = path.split_once('[')?;
    let (idx, rest) = rest.split_once(']')?;
    Some((list, idx.parse().ok()?, rest.trim_start_matches('.')))
}

/// Pairs of (`sinks[well]`, `sinks[0]`): the scene names list items by id,
/// the file by position.
fn id_prefixes(scene: &Scene) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut add = |list: &str, ids: Vec<&str>| {
        for (i, id) in ids.into_iter().enumerate() {
            out.push((format!("{list}[{id}]"), format!("{list}[{i}]")));
        }
    };
    for list in ["emitters", "sinks", "vortices", "spawners"] {
        add(list, super::kinds::ids(scene, list));
    }
    out
}

/// `sinks[well].radius` -> `sinks[0].radius` (other paths unchanged).
fn index_path(prefixes: &[(String, String)], p: &str) -> String {
    for (by_id, by_index) in prefixes {
        if let Some(rest) = p.strip_prefix(by_id.as_str())
            && (rest.is_empty() || rest.starts_with('.'))
        {
            return format!("{by_index}{rest}");
        }
    }
    p.to_string()
}

/// Every bindable number's new YAML, by index path.
/// WHY build it once: looking each path up by walking (and cloning) the
/// whole scene again was slow for big scenes (n paths x n values).
fn value_map(scene: &Scene) -> HashMap<String, Y> {
    let prefixes = id_prefixes(scene);
    let mut map = HashMap::new();
    let mut copy = scene.clone(); // for_each_value wants `&mut`
    super::edit::for_each_value(&mut copy, &mut |p, v| {
        map.entry(index_path(&prefixes, p)).or_insert_with(|| value_y(v));
        // Also by the path the file reader gave it (`lattice.pos[0]` for
        // `lattice.pos.x`), which is what card edits are recorded under.
        if !v.path.is_empty() && v.path != p {
            map.entry(index_path(&prefixes, &v.path)).or_insert_with(|| value_y(v));
        }
    });
    map
}

/// `camera.moves` fields that aren't `Value`s (the whole block for "camera.moves").
fn moves_y(m: &Moves, path: &str) -> Option<Y> {
    let words = |v: Vec<&str>| Y::Seq(v.into_iter().map(|w| Y::Str(w.into())).collect());
    let spin = |s: &Spin| {
        let mut on: Vec<&str> = s.voice.iter().map(String::as_str).collect();
        if s.on_sections {
            on.insert(0, "sections");
        }
        let keys = [("on", words(on)), ("threshold", Y::Num(s.threshold)), ("cooldown", period_y(&s.cooldown)), ("time", period_y(&s.time)), ("orbit", Y::Bool(s.orbit))];
        Y::Map(keys.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
    };
    let steer = Y::Str(match m.steer_by.as_deref() {
        None => "none".into(),
        Some("mix") => "stereo".into(),
        Some(v) => format!("{v} stereo"),
    });
    let field = |key: &str| -> Option<Y> {
        Some(match key {
            "steer_by" => steer.clone(),
            "sensitivity" => Y::Num(m.sensitivity),
            "compare_over" => Y::Num(m.compare_over),
            "every" => period_y(&m.every),
            "turn_time" => Y::Num(m.turn_time),
            "views" => words(super::moves::view_names(&m.views)),
            "calm_with" => Y::Str(if m.calm_with_energy { "energy" } else { "none" }.into()),
            "calmness" => Y::Num(m.calmness),
            "flat" => Y::Num(m.flat),
            "spin" => spin(m.spin.as_ref()?),
            "tilt" | "swing" | "roll" | "shift" => {
                let v = match key { "tilt" => &m.tilt, "swing" => &m.swing, "roll" => &m.roll, _ => &m.shift };
                value_y(v)
            }
            _ => return None,
        })
    };
    match path.strip_prefix("camera.moves") {
        Some("") => {
            let keys = ["steer_by", "views", "every", "turn_time", "tilt", "swing", "roll", "flat", "calmness", "spin"];
            Some(Y::Map(keys.iter().filter_map(|k| Some((k.to_string(), field(k)?))).collect()))
        }
        Some(rest) => {
            let rest = rest.strip_prefix('.')?;
            let (key, sub) = rest.split_once('.').unwrap_or((rest, ""));
            match (key, sub, field(key)?) {
                (_, "", y) => Some(y),
                ("spin", sub, Y::Map(m)) => m.into_iter().find(|(k, _)| k == sub).map(|(_, v)| v),
                _ => None,
            }
        }
        None => None,
    }
}

/// `lattice.terrain`'s colours, or the whole block (for "lattice.terrain",
/// when the card has just turned the land on).
fn terrain_y(t: &Terrain, values: &HashMap<String, Y>, path: &str) -> Option<Y> {
    let mut t = t.clone(); // `values_mut` / `color_mut` want `&mut`
    match path.strip_prefix("lattice.terrain")? {
        "" => {
            let numbers = t.values_mut().map(|(k, _)| k);
            let mut keys: Vec<(String, Y)> =
                numbers.iter().filter_map(|k| Some((k.to_string(), values.get(&format!("lattice.terrain.{k}"))?.clone()))).collect();
            for k in Terrain::COLORS {
                keys.push((k.to_string(), hex(t.color_mut(k)?)));
            }
            Some(Y::Map(keys))
        }
        rest => Some(hex(t.color_mut(rest.strip_prefix('.')?)?)),
    }
}

/// `container:` as a whole block: every bindable key, then the choices
/// (colours only when set; empty = from the palette).
fn container_y(c: &Container, values: &HashMap<String, Y>) -> Y {
    let mut keys: Vec<(String, Y)> =
        Container::VALUES.iter().filter_map(|k| Some((k.to_string(), values.get(&format!("container.{k}"))?.clone()))).collect();
    keys.push(("wrap".into(), Y::Str(c.wrap.name().into())));
    keys.push(("presence".into(), Y::Str(c.presence.name().into())));
    keys.push(("rainbow".into(), Y::Bool(c.rainbow)));
    if !c.colors.is_empty() {
        keys.push(("colors".into(), Y::Seq(c.colors.iter().map(hex).collect())));
    }
    Y::Map(keys)
}

/// Top-level blocks that are added whole when a key of theirs is saved
/// into a file that has none yet.
fn top_block(path: &str) -> Option<&'static str> {
    ["world", "container"].into_iter().find(|t| path.starts_with(&format!("{t}.")))
}

/// The new YAML for an edited field, looked up by its index path.
fn new_value(values: &HashMap<String, Y>, scene: &Scene, path: &str) -> Option<Y> {
    if let Some(y) = values.get(path) {
        return Some(y.clone());
    }
    // The few fields that aren't `Value`s.
    Some(match path {
        "camera.projection" => Y::Str(format!("{:?}", scene.camera.projection).to_lowercase()),
        "camera.up" => Y::Seq(scene.camera.up.iter().map(|&x| Y::Num(x)).collect()),
        "depth.size_attenuation" => Y::Bool(scene.depth.size_attenuation),
        "depth.fog_color" => hex(&scene.depth.fog_color),
        // The whole `world:` block, written when the file has none yet.
        "world" => Y::Map(["bend", "bend_radius", "bend_angle"].iter().filter_map(|k| Some((k.to_string(), values.get(&format!("world.{k}"))?.clone()))).collect()),
        // The whole `container:` block, written when the file has none yet
        // (or the card has just turned the haze on).
        "container" => container_y(&scene.container, values),
        "container.wrap" => Y::Str(scene.container.wrap.name().into()),
        "container.presence" => Y::Str(scene.container.presence.name().into()),
        "container.rainbow" => Y::Bool(scene.container.rainbow),
        "container.colors" => Y::Seq(scene.container.colors.iter().map(hex).collect()),
        "render.background" => hex(&scene.render.background),
        "lattice.color" => hex(&scene.lattice.as_ref()?.color),
        "lattice.core" => {
            let l = scene.lattice.as_ref()?;
            let mut m = vec![("size".to_string(), Y::Num(l.core_size)), ("ring".to_string(), Y::Num(l.core_ring))];
            // The glow keys only once used (older scenes save as before).
            if l.core_glow > 0.0 {
                m.push(("glow".to_string(), Y::Num(l.core_glow)));
                m.push(("lopsided".to_string(), Y::Num(l.core_lopsided)));
                m.push(("width".to_string(), Y::Num(l.core_width)));
            }
            if l.core_fade_grid > 0.0 {
                m.push(("fade_grid".to_string(), Y::Num(l.core_fade_grid)));
            }
            Y::Map(m)
        }
        "lattice.thin_even" => Y::Bool(scene.lattice.as_ref()?.thin_even),
        "lattice.hole_tint" => Y::Num(scene.lattice.as_ref()?.hole_tint),
        "lattice.well_color" => hex(&scene.lattice.as_ref()?.well_color),
        "lattice.spike_color" => hex(&scene.lattice.as_ref()?.spike_color),
        _ if path.starts_with("camera.moves") => moves_y(scene.camera.moves.as_ref()?, path)?,
        "lattice.feed.wide" => Y::Num(scene.lattice.as_ref()?.feed.as_ref()?.wide),
        "lattice.feed.relax" => Y::Num(scene.lattice.as_ref()?.feed.as_ref()?.relax),
        "lattice.feed.inflow" => Y::Num(scene.lattice.as_ref()?.feed.as_ref()?.inflow),
        "lattice.feed.letgo" => Y::Num(scene.lattice.as_ref()?.feed.as_ref()?.letgo),
        "lattice.feed.radiate" => Y::Num(scene.lattice.as_ref()?.feed.as_ref()?.radiate),
        "lattice.feed.give_back" => Y::Num(scene.lattice.as_ref()?.feed.as_ref()?.give_back),
        _ if path.starts_with("lattice.terrain") => terrain_y(scene.lattice.as_ref()?.terrain.as_ref()?, values, path)?,
        _ if path.starts_with("palette.") => {
            let (name, i, _) = split_entity(path.strip_prefix("palette.")?)?;
            hex(scene.palette.iter().find(|(n, _)| n == name)?.1.get(i)?)
        }
        _ => {
            let (list, i, rest) = split_entity(path)?;
            let body = |b: &Option<Body>| b.as_ref().map(|b| Y::Str(b.shape.name().into()));
            match (list, rest) {
                ("emitters", "shape") => Y::Str(scene.emitters.get(i)?.shape.name().into()),
                ("emitters", "bursts.on") => Y::Str(scene.emitters.get(i)?.bursts.as_ref()?.on.clone()),
                ("fractal", "kind") => Y::Str(scene.fractals.get(i)?.kind.name().into()),
                ("fractal", "blend") => Y::Str(scene.fractals.get(i)?.blend.name().into()),
                ("fractal", "smooth") => Y::Bool(scene.fractals.get(i)?.smooth),
                ("fractal", "colors") => Y::Seq(scene.fractals.get(i)?.colors.iter().map(hex).collect()),
                ("sinks", "absorb") => Y::Bool(scene.sinks.get(i)?.absorb),
                ("emitters", "grounded") => Y::Bool(scene.emitters.get(i)?.grounded),
                ("emitters", "body.shape") => body(&scene.emitters.get(i)?.body)?,
                ("sinks", "body.shape") => body(&scene.sinks.get(i)?.body)?,
                ("vortices", "body.shape") => body(&scene.vortices.get(i)?.body)?,
                ("spawners", "on") => Y::Str(match &scene.spawners.get(i)?.on {
                    SpawnOn::Voice(v) | SpawnOn::Signal(v) => v.clone(),
                    SpawnOn::Beat => "beat".into(),
                    SpawnOn::Bar => "bar".into(),
                    SpawnOn::Section => "section".into(),
                }),
                ("spawners", "threshold") => Y::Num(scene.spawners.get(i)?.threshold),
                ("spawners", "max") => Y::Num(scene.spawners.get(i)?.max as f32),
                ("spawners", "cooldown") => period_y(&scene.spawners.get(i)?.cooldown?),
                ("spawners", "life") => period_y(&scene.spawners.get(i)?.life),
                ("spawners", "lead") => period_y(&scene.spawners.get(i)?.lead),
                ("spawners", "store") => Y::Num(scene.spawners.get(i)?.store),
                ("spawners", "wander") => Y::Num(scene.spawners.get(i)?.wander),
                ("spawners", "reach") => Y::Num(scene.spawners.get(i)?.reach),
                ("spawners", "fade_out") => Y::Num(scene.spawners.get(i)?.fade_out),
                ("spawners", "ringdown") => Y::Num(scene.spawners.get(i)?.ringdown),
                ("spawners", "ring_freq") => Y::Num(scene.spawners.get(i)?.ring_freq),
                ("spawners", "swallow") => Y::Num(scene.spawners.get(i)?.swallow),
                ("spawners", "min_gap") => Y::Num(scene.spawners.get(i)?.min_gap),
                ("spawners", "formation.shapes") => Y::Seq(scene.spawners.get(i)?.formation.as_ref()?.shapes.iter().map(|s| Y::Str(s.clone())).collect()),
                ("spawners", "formation.edge") => Y::Num(scene.spawners.get(i)?.formation.as_ref()?.edge),
                ("spawners", "formation.fuzz") => Y::Num(scene.spawners.get(i)?.formation.as_ref()?.fuzz),
                ("spawners", "formation.hold") => Y::Num(scene.spawners.get(i)?.formation.as_ref()?.hold),
                ("spawners", "formation.size") => Y::Num(scene.spawners.get(i)?.formation.as_ref()?.size),
                ("spawners", "formation.count") => Y::Num(scene.spawners.get(i)?.formation.as_ref()?.count),
                ("spawners", "formation.faint") => Y::Num(scene.spawners.get(i)?.formation.as_ref()?.faint),
                ("spawners", "formation.off_centre") => Y::Num(scene.spawners.get(i)?.formation.as_ref()?.off_centre),
                ("spawners", "formation.speed") => Y::Num(scene.spawners.get(i)?.formation.as_ref()?.speed),
                ("spawners", "formation.scatter") => Y::Num(scene.spawners.get(i)?.formation.as_ref()?.scatter),
                ("spawners", "formation.charge") => Y::Num(scene.spawners.get(i)?.formation.as_ref()?.charge),
                ("spawners", "formation.leak") => Y::Num(scene.spawners.get(i)?.formation.as_ref()?.leak),
                ("spawners", "formation.release") => Y::Num(scene.spawners.get(i)?.formation.as_ref()?.release),
                ("spawners", "formation.spread") => Y::Num(scene.spawners.get(i)?.formation.as_ref()?.spread),
                _ => return None,
            }
        }
    })
}

/// Write the edited fields of `scene` into `text`. Returns the new text and a
/// note for every field that could not be written (e.g. it isn't in the file
/// yet because it uses its default). Each note starts with `path:`.
pub fn save_edits<'a>(text: &str, scene: &Scene, edits: impl Iterator<Item = &'a EditOrigin>) -> Result<(String, Vec<String>), String> {
    let root = read(text)?;
    let chars: Vec<char> = text.chars().collect();
    let values = value_map(scene);
    // (start, end, new text, which field it is for)
    let mut patches: Vec<(usize, usize, String, String)> = Vec::new();
    let mut skipped = Vec::new();
    let mut seen = HashSet::new();
    // Keys added as new lines, and the file's own values (parsed only if needed).
    let mut inserted = HashSet::new();
    let mut original: Option<Option<HashMap<String, Y>>> = None;
    let edits: Vec<&EditOrigin> = edits.collect();
    // A field inside a block that is itself being added (e.g. a terrain
    // slider moved right after "Turn on") is written with that block.
    let in_new_block = |path: &str| edits.iter().any(|e| !e.yaml_path.is_empty() && path.starts_with(&format!("{}.", e.yaml_path)));
    for e in edits.iter().copied() {
        if e.yaml_path.is_empty() || !seen.insert(e.yaml_path.clone()) {
            continue;
        }
        let Some(new) = new_value(&values, scene, &e.yaml_path) else {
            skipped.push(format!("{}: can't be saved yet", e.yaml_path));
            continue;
        };
        match find(&root, &e.yaml_path) {
            Some(old) => {
                let mut mine = Vec::new();
                diff(old, &new, &mut mine);
                patches.extend(mine.into_iter().map(|(s, e2, t)| (s, e2, t, e.yaml_path.clone())));
            }
            None => match insert_missing(&root, &chars, &values, scene, &e.yaml_path) {
                // Both halves of a pair (`scroll[0]`, `scroll[1]`) land here: add the key once.
                Some((at, new_line, key)) => {
                    // The file's own value for it (its default): unchanged
                    // means nothing to write.
                    let before = original.get_or_insert_with(|| super::parse::parse_scene(text, "scene.yaml").ok().map(|(s, _)| value_map(&s)));
                    // (Only numbers can be compared; a whole new block is always written.)
                    let unchanged = values.contains_key(&e.yaml_path) && before.as_ref().is_some_and(|m| m.get(&e.yaml_path) == values.get(&e.yaml_path));
                    if !unchanged && inserted.insert(key.clone()) {
                        patches.push((at, at, new_line, key));
                    }
                }
                None if in_new_block(&e.yaml_path) => {}
                // A `world:` key in a file with no `world:` block: add the block.
                // (Likewise a `container:` key with no `container:` block.)
                None if top_block(&e.yaml_path).is_some_and(|t| find(&root, t).is_none()) => {
                    let top = top_block(&e.yaml_path).unwrap_or("world");
                    // Still at the defaults: nothing to write.
                    let before = original.get_or_insert_with(|| super::parse::parse_scene(text, "scene.yaml").ok().map(|(s, _)| value_map(&s)));
                    let unchanged = before.as_ref().is_some_and(|m| m.get(&e.yaml_path) == values.get(&e.yaml_path));
                    if unchanged {
                        continue;
                    }
                    if let Some((at, new_line, key)) = insert_missing(&root, &chars, &values, scene, top)
                        && inserted.insert(key.clone())
                    {
                        patches.push((at, at, new_line, key));
                    }
                }
                None => skipped.push(format!("{}: not written in the file (uses its default) - add it by hand", e.yaml_path)),
            },
        }
    }
    // Apply from the end so earlier offsets stay valid. Two patches that
    // overlap (a field and a field inside it both edited) can't both be
    // applied: the inner one wins, and the outer one is REPORTED, never
    // silently dropped.
    patches.sort_by_key(|p| std::cmp::Reverse(p.0));
    let mut out = chars;
    let mut limit = usize::MAX;
    for (start, end, new, path) in patches {
        if end > limit {
            let note = format!("{path}: overlaps another edited field - save again");
            if !skipped.contains(&note) {
                skipped.push(note);
            }
            continue;
        }
        out.splice(start..end, new.chars());
        limit = start;
    }
    Ok((out.into_iter().collect(), skipped))
}

/// A field the file leaves out (it used its default): add it as a new
/// `key: value` line at the end of its parent block map, indented like the
/// parent's first key. For `key[i]` the whole list is written (`scroll:
/// [0.5, 0]`). Returns (where, text to insert, `parent.key`), or None if
/// the parent isn't a block map in the file (then it is reported instead).
fn insert_missing(root: &SNode, chars: &[char], values: &HashMap<String, Y>, scene: &Scene, path: &str) -> Option<(usize, String, String)> {
    let (parent_path, last) = match path.rsplit_once('.') {
        Some((p, l)) => (Some(p), l),
        None => (None, path),
    };
    let parent = match parent_path {
        Some(p) => find(root, p)?,
        None => root,
    };
    let SKind::Map(m) = &parent.kind else { return None };
    let (first_key, first) = m.first()?;
    if chars.get(parent.start) == Some(&'{') {
        return None; // flow map `{ ... }`: leave to the musician
    }
    let (key, indexed) = match last.split_once('[') {
        Some((k, _)) => (k, true),
        None => (last, false),
    };
    if m.iter().any(|(k, _)| k == key) {
        return None;
    }
    let full = |k: &str| parent_path.map_or(k.to_string(), |p| format!("{p}.{k}"));
    let new = if indexed {
        let items: Vec<Y> = (0..).map_while(|i| new_value(values, scene, &format!("{}[{i}]", full(key)))).collect();
        Y::Seq(items)
    } else {
        new_value(values, scene, path)?
    };
    // Column of the first key: scan back from its value to `first_key:`.
    let klen = first_key.chars().count();
    let key_at = (0..first.start.saturating_sub(klen) + 1)
        .rev()
        .find(|&i| chars[i..].starts_with(&first_key.chars().collect::<Vec<_>>()[..]) && chars.get(i + klen) == Some(&':'))?;
    let line_start = chars[..key_at].iter().rposition(|&c| c == '\n').map_or(0, |i| i + 1);
    let indent = " ".repeat(key_at - line_start);
    let line = format!("{indent}{key}: {}", new.to_flow());
    // After the line the parent ends on, so a trailing comment stays put.
    let end = collection_end(parent, chars);
    Some(match chars[end..].iter().position(|&c| c == '\n') {
        Some(nl) => (end + nl + 1, format!("{line}\n"), full(key)),
        None => (chars.len(), format!("\n{line}"), full(key)),
    })
}

/// Check that `text` still loads as a scene, then write it to `path`
/// atomically: first into a temp file next to it, then rename over it.
/// WHY: a crash or full disk mid-write must never leave half a file, and a
/// save that produced broken YAML must never reach the disk.
pub fn write_checked(path: &Path, text: &str) -> Result<(), String> {
    let name = path.file_name().map_or("scene.yaml".into(), |n| n.to_string_lossy().to_string());
    // The pristine copy Reset goes back to is never written by saving.
    if crate::scene_file::reset::is_original(path) {
        return Err(format!("{name} is the scene's original (what Reset goes back to); it is never saved over"));
    }
    super::parse::parse_scene(text, &name).map_err(|e| format!("not saved - the result would not load:\n{e}"))?;
    // Same directory, so the rename can't cross disks (that would not be atomic).
    let tmp = path.with_file_name(format!(".{name}.saving"));
    std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        e.to_string()
    })
}

/// What to do when the scene file changed on disk.
#[derive(Debug, PartialEq)]
pub enum DiskChange {
    /// Nothing unsaved: just load the new file.
    Reload,
    /// The panel has `n` unsaved edits: ask, never throw them away silently.
    Ask(usize),
}

pub fn on_disk_change(unsaved_edits: usize) -> DiskChange {
    if unsaved_edits == 0 { DiskChange::Reload } else { DiskChange::Ask(unsaved_edits) }
}

#[cfg(test)]
mod tests;
