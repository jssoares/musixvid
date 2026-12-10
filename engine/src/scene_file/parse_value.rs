//! Parsing values (bindings), periods and colours from YAML nodes.

use super::error::SceneError;
use super::model::*;
use super::yaml::{Kind, Node};

/// Collects errors and warnings while walking the tree.
pub struct Parser {
    pub file: String,
    pub errors: Vec<SceneError>,
    pub warnings: Vec<SceneError>,
}

/// Keys that choose a value's source (everything else in the map is an operator).
const SOURCE_KEYS: [&str; 12] = ["from", "hits", "pitch", "note", "mass", "lfo", "steps", "accumulate", "sum", "mul", "max", "min"];

/// Settings read beside `steps:` (not operators).
const STEPS_KEYS: [&str; 4] = ["on", "threshold", "every", "glide"];

impl Parser {
    pub fn error(&mut self, node: &Node, path: &str, msg: impl Into<String>) {
        self.errors.push(SceneError::new(&self.file, node.line, path, msg));
    }
    pub fn warn(&mut self, node: &Node, path: &str, msg: impl Into<String>) {
        self.warnings.push(SceneError::new(&self.file, node.line, path, msg));
    }

    /// A map's entries, or an error (and an empty list) if `node` is not a map.
    pub fn entries<'a>(&mut self, node: &'a Node, path: &str) -> &'a [(String, Node)] {
        match &node.kind {
            Kind::Map(m) => m,
            _ => {
                self.error(node, path, format!("expected a map, found {}", node.type_name()));
                &[]
            }
        }
    }

    /// Warn about every key of a map that is not in `known`.
    pub fn check_keys(&mut self, node: &Node, path: &str, known: &[&str]) {
        if let Kind::Map(m) = &node.kind {
            for (k, v) in m {
                if !known.contains(&k.as_str()) {
                    self.warn(v, &join(path, k), "unknown field (ignored)");
                }
            }
        }
    }

    pub fn number(&mut self, node: &Node, path: &str) -> f32 {
        node.as_f32().unwrap_or_else(|| {
            self.error(node, path, format!("expected a number, found {}", node.type_name()));
            0.0
        })
    }

    /// `[a, b]` of plain numbers.
    pub fn pair(&mut self, node: &Node, path: &str) -> (f32, f32) {
        match &node.kind {
            Kind::Seq(s) if s.len() == 2 => (self.number(&s[0], path), self.number(&s[1], path)),
            _ => {
                self.error(node, path, "expected [a, b]");
                (0.0, 0.0)
            }
        }
    }

    pub fn boolean(&mut self, node: &Node, path: &str) -> bool {
        match node.kind {
            Kind::Bool(b) => b,
            _ => {
                self.error(node, path, format!("expected true/false, found {}", node.type_name()));
                false
            }
        }
    }

    /// `2`, `"2s"`, `"1beat"`, `"4bars"`.
    pub fn period(&mut self, node: &Node, path: &str) -> Period {
        let parsed = match &node.kind {
            Kind::Num(n) => Some(Period::Seconds(*n as f32)),
            Kind::Str(s) => parse_period(s),
            _ => None,
        };
        match parsed {
            Some(p) => p,
            None => {
                self.error(node, path, "expected a period like 2, 2s, 1beat or 4bars");
                Period::Seconds(1.0)
            }
        }
    }

    /// A colour: `"#rrggbb"` (sRGB, converted to linear) or `[r, g, b]` linear.
    pub fn color(&mut self, node: &Node, path: &str) -> [f32; 3] {
        if let Some(s) = node.as_str()
            && let Some(c) = parse_hex(s)
        {
            return c;
        }
        if let Kind::Seq(s) = &node.kind
            && s.len() == 3
        {
            return [self.number(&s[0], path), self.number(&s[1], path), self.number(&s[2], path)];
        }
        self.error(node, path, "expected a colour \"#rrggbb\" or [r, g, b]");
        [0.0; 3]
    }

    /// Parse a value: a number, a signal name, or a source map with operators.
    pub fn value(&mut self, node: &Node, path: &str) -> Value {
        let (source, ops) = match &node.kind {
            Kind::Num(n) => (Source::Const(*n as f32), Vec::new()),
            Kind::Str(s) => (named_source(s), Vec::new()),
            Kind::Map(m) => self.value_map(node, m, path),
            _ => {
                self.error(node, path, format!("expected a number, signal or map, found {}", node.type_name()));
                (Source::Const(0.0), Vec::new())
            }
        };
        let state = vec![OpState::default(); ops.len()];
        Value { source, ops, state, line: node.line, path: path.to_string(), last: 0.0 }
    }

    fn value_map(&mut self, node: &Node, m: &[(String, Node)], path: &str) -> (Source, Vec<Op>) {
        let Some((key, src)) = m.iter().find(|(k, _)| SOURCE_KEYS.contains(&k.as_str())) else {
            self.error(node, path, "missing a source (from, hits, pitch, note, lfo, steps, accumulate, sum, mul, max or min)");
            return (Source::Const(0.0), Vec::new());
        };
        let spath = join(path, key);
        let source = match key.as_str() {
            "from" => match src.as_str() {
                Some(s) => named_source(s),
                None => Source::Const(self.number(src, &spath)),
            },
            "hits" | "pitch" | "note" => {
                let voice = self.text(src, &spath);
                match key.as_str() {
                    "hits" => Source::Hits(voice),
                    "pitch" => Source::Pitch(voice),
                    _ => Source::Note(voice),
                }
            }
            "mass" => Source::Mass(self.text(src, &spath)),
            "lfo" => self.lfo(node, src, m, path),
            "steps" => self.steps(node, src, m, path),
            "accumulate" => {
                let input = self.value(src, &spath);
                let decay = match m.iter().find(|(k, _)| k == "decay") {
                    Some((_, n)) => self.number(n, &join(path, "decay")),
                    None => 0.0,
                };
                if decay < 0.0 {
                    self.error(node, &join(path, "decay"), "decay must be 0 or more");
                }
                Source::Accumulate(Box::new(Accumulate { input, decay: decay.max(0.0), table: Vec::new(), built_from: None }))
            }
            _ => {
                let op = match key.as_str() {
                    "sum" => Combine::Sum,
                    "mul" => Combine::Mul,
                    "max" => Combine::Max,
                    _ => Combine::Min,
                };
                let items = match &src.kind {
                    Kind::Seq(s) => s.iter().enumerate().map(|(i, n)| self.value(n, &format!("{spath}[{i}]"))).collect(),
                    _ => {
                        self.error(src, &spath, "expected a list of values");
                        Vec::new()
                    }
                };
                Source::Combine(op, items)
            }
        };
        let is_lfo = matches!(source, Source::Lfo { .. });
        let is_steps = matches!(source, Source::Steps(_));
        let is_acc = matches!(source, Source::Accumulate(_));
        let mut ops = Vec::new();
        for (k, v) in m {
            let opath = join(path, k);
            if k == key || (is_lfo && (k == "period" || k == "phase")) || (is_steps && STEPS_KEYS.contains(&k.as_str())) || (is_acc && k == "decay") {
                continue;
            }
            if SOURCE_KEYS.contains(&k.as_str()) {
                self.error(v, &opath, "a value has only one source");
                continue;
            }
            if let Some(op) = self.op(k, v, &opath) {
                ops.push(op);
            }
        }
        (source, ops)
    }

    /// `steps: [..]` with its `on`, `threshold`, `every` and `glide`.
    fn steps(&mut self, node: &Node, list: &Node, m: &[(String, Node)], path: &str) -> Source {
        let spath = join(path, "steps");
        let values: Vec<Value> = match &list.kind {
            Kind::Seq(s) => s.iter().enumerate().map(|(i, n)| self.value(n, &format!("{spath}[{i}]"))).collect(),
            _ => {
                self.error(list, &spath, "expected a list of values");
                Vec::new()
            }
        };
        if values.is_empty() {
            self.error(list, &spath, "steps needs at least one value");
        }
        let get = |name: &str| m.iter().find(|(k, _)| k == name).map(|(_, v)| v);
        let on = match get("on").map(|n| self.text(n, &join(path, "on"))) {
            Some(s) => on_from_word(&s),
            None => {
                self.error(node, path, "steps needs `on` (a voice, beat, bar or section)");
                SpawnOn::Beat
            }
        };
        let threshold = get("threshold").map_or(0.0, |n| self.number(n, &join(path, "threshold")));
        let every = get("every").map_or(1.0, |n| self.number(n, &join(path, "every")));
        if every < 1.0 {
            self.error(list, &join(path, "every"), "every must be 1 or more");
        }
        let glide = get("glide").map_or(0.0, |n| self.number(n, &join(path, "glide"))).max(0.0);
        Source::Steps(Box::new(Steps { values, on, threshold, every: every.max(1.0).round() as u32, glide, times: Vec::new() }))
    }

    fn lfo(&mut self, node: &Node, shape: &Node, m: &[(String, Node)], path: &str) -> Source {
        let shape = match shape.as_str() {
            Some("sine") => LfoShape::Sine,
            Some("tri") => LfoShape::Tri,
            Some("saw") => LfoShape::Saw,
            Some("square") => LfoShape::Square,
            Some("noise") => LfoShape::Noise,
            _ => {
                self.error(shape, &join(path, "lfo"), "expected sine, tri, saw, square or noise");
                LfoShape::Sine
            }
        };
        let get = |name: &str| m.iter().find(|(k, _)| k == name).map(|(_, v)| v);
        let period = match get("period") {
            Some(p) => self.period(p, &join(path, "period")),
            None => {
                self.error(node, path, "lfo needs a period");
                Period::Seconds(1.0)
            }
        };
        let phase = get("phase").map(|p| self.number(p, &join(path, "phase"))).unwrap_or(0.0);
        Source::Lfo { shape, period, phase }
    }

    fn op(&mut self, key: &str, v: &Node, path: &str) -> Option<Op> {
        Some(match key {
            "envelope" => {
                let (attack, release) = self.pair(v, path);
                Op::Envelope { attack, release }
            }
            "smooth" => Op::Smooth(self.number(v, path)),
            "curve" => Op::Curve(self.number(v, path)),
            "range" => {
                let (lo, hi) = self.pair(v, path);
                Op::Range(lo, hi)
            }
            "notes" => {
                let (lo, hi) = self.pair(v, path);
                Op::Notes(lo, hi)
            }
            "clamp" => {
                let (lo, hi) = self.pair(v, path);
                Op::Clamp(lo, hi)
            }
            "scale" => Op::Scale(Box::new(self.value(v, path))),
            "offset" => Op::Offset(Box::new(self.value(v, path))),
            "quantize" => Op::Quantize(self.period(v, path)),
            "below" => Op::Below(self.number(v, path)),
            "above" => Op::Above(self.number(v, path)),
            // `invert` is a flag; `invert: false` means "no-op".
            "invert" => match v.kind {
                Kind::Bool(false) => return None,
                _ => Op::Invert,
            },
            "map" => {
                let mut keys = Vec::new();
                let mut default = None;
                for (k, n) in self.entries(v, path).to_vec() {
                    let x = self.number(&n, &join(path, &k));
                    if k == "default" { default = Some(x) } else { keys.push((k, x)) }
                }
                Op::Map { keys, default }
            }
            _ => {
                self.warn(v, path, "unknown operator (ignored)");
                return None;
            }
        })
    }

    pub fn text(&mut self, node: &Node, path: &str) -> String {
        match node.as_str() {
            Some(s) => s.to_string(),
            None => {
                self.error(node, path, format!("expected text, found {}", node.type_name()));
                String::new()
            }
        }
    }
}

/// A bare name: a built-in source or a signal.
fn named_source(s: &str) -> Source {
    match s {
        "time" => Source::Time,
        "beat.phase" => Source::BeatPhase,
        "bar.phase" => Source::BarPhase,
        "section.progress" => Source::SectionProgress,
        "section.index" => Source::SectionIndex,
        "section.last" => Source::SectionLast,
        "song.progress" => Source::SongProgress,
        "tempo" => Source::Tempo,
        "section" => Source::Section,
        "velocity" => Source::Velocity,
        "orientation" => Source::Orientation,
        "aspect" => Source::Aspect,
        _ => Source::Signal(s.to_string()),
    }
}

pub fn join(path: &str, key: &str) -> String {
    if path.is_empty() { key.to_string() } else { format!("{path}.{key}") }
}

pub fn parse_period(s: &str) -> Option<Period> {
    let s = s.trim();
    let split = s.find(|c: char| c.is_ascii_alphabetic()).unwrap_or(s.len());
    let n: f32 = s[..split].trim().parse().ok()?;
    match &s[split..] {
        "" | "s" => Some(Period::Seconds(n)),
        "beat" | "beats" => Some(Period::Beats(n)),
        "bar" | "bars" => Some(Period::Bars(n)),
        _ => None,
    }
}

/// `#rrggbb` (sRGB) -> linear RGB.
pub fn parse_hex(s: &str) -> Option<[f32; 3]> {
    let h = s.strip_prefix('#')?;
    if h.len() != 6 {
        return None;
    }
    let mut out = [0.0; 3];
    for (i, c) in out.iter_mut().enumerate() {
        let byte = u8::from_str_radix(&h[i * 2..i * 2 + 2], 16).ok()?;
        let x = byte as f32 / 255.0;
        // Standard sRGB -> linear transfer function.
        *c = if x <= 0.04045 { x / 12.92 } else { ((x + 0.055) / 1.055).powf(2.4) };
    }
    Some(out)
}

/// `beat`, `bar`, `section` or else a voice name (spawner `on:` and `steps`).
pub fn on_from_word(s: &str) -> SpawnOn {
    match s {
        "beat" => SpawnOn::Beat,
        "bar" => SpawnOn::Bar,
        "section" => SpawnOn::Section,
        // Voices have no dots; analysis signals do (`mix.band.high`).
        v if v.contains('.') => SpawnOn::Signal(v.to_string()),
        v => SpawnOn::Voice(v.to_string()),
    }
}

/// The word `on_from_word` reads back.
pub fn on_to_word(on: &SpawnOn) -> &str {
    match on {
        SpawnOn::Voice(v) | SpawnOn::Signal(v) => v,
        SpawnOn::Beat => "beat",
        SpawnOn::Bar => "bar",
        SpawnOn::Section => "section",
    }
}
