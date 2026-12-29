//! Scene-file loader and evaluator tests, against the synth fixture
//! (beats every 0.5 s, bars every 2 s, sections A 0-4 s, B 4-8 s, A 8-12 s).

use std::collections::HashMap;
use std::path::Path;

use glam::Vec3;
use musixvid_engine::analysis::{Analysis, Manifest};
use musixvid_engine::frame::{FiredEvent, FrameBuilder, FrameContext};
use musixvid_engine::scene_file::*;

fn fixture() -> Analysis {
    Analysis::load(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/synth.analysis"))).unwrap()
}

fn runtime(yaml: &str) -> SceneRuntime {
    let (scene, _) = parse_scene(yaml, "scene.yaml").unwrap_or_else(|e| panic!("{e}"));
    SceneRuntime::new(scene, &fixture()).unwrap_or_else(|e| panic!("{e}"))
}

fn frame(t: f64, dt: f32) -> FrameContext {
    FrameContext { t, dt, playing: true, ..Default::default() }
}

fn signal(state: &SceneState, name: &str) -> f32 {
    state.signals.iter().find(|(n, _)| n == name).unwrap().1
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-3
}

/// Errors from loading + validating, as display strings.
fn errors(yaml: &str) -> String {
    match parse_scene(yaml, "scene.yaml") {
        Err(e) => e.to_string(),
        Ok((scene, _)) => match SceneRuntime::new(scene, &fixture()) {
            Err(e) => e.to_string(),
            Ok(_) => String::new(),
        },
    }
}

#[test]
fn stateless_operators() {
    let mut rt = runtime(
        "signals:
  curve:  { from: time, curve: 2 }
  range:  { from: time, range: [10, 20] }
  clamp:  { from: time, clamp: [0, 0.25] }
  scale:  { from: time, scale: { from: time } }
  offset: { from: time, offset: 1 }
  invert: { from: time, invert: true }
  nearest: { from: time, map: { 0: 5, 1: 7, default: 0 } }
  below:  { from: time, below: 0.6 }
  above:  { from: time, above: 0.6 }
  order:  { from: time, scale: 2, range: [0, 10] }
",
    );
    let s = rt.evaluate(&frame(0.5, 0.0), 1.0);
    assert!(close(signal(&s, "curve"), 0.25));
    assert!(close(signal(&s, "range"), 15.0));
    assert!(close(signal(&s, "clamp"), 0.25));
    assert!(close(signal(&s, "scale"), 0.25));
    assert!(close(signal(&s, "offset"), 1.5));
    assert!(close(signal(&s, "invert"), 0.5));
    assert!(close(signal(&s, "nearest"), 5.0)); // 0.5 ties -> first key
    assert!(close(signal(&s, "below"), 1.0));
    assert!(close(signal(&s, "above"), 0.0));
    // Operators apply in written order: (0.5 * 2) -> range -> 10.
    assert!(close(signal(&s, "order"), 10.0));
}

#[test]
fn smooth_envelope_and_quantize_keep_state() {
    let mut rt = runtime(
        "signals:
  sm:  { from: time, smooth: 1.0 }
  env: { from: time, envelope: [0, 10] }
  q:   { from: time, quantize: 1beat }
",
    );
    rt.evaluate(&frame(0.0, 0.0), 1.0);
    let s = rt.evaluate(&frame(0.1, 1.0), 1.0);
    // One-pole: 0 + (0.1 - 0) * (1 - e^-1).
    assert!(close(signal(&s, "sm"), 0.1 * (1.0 - (-1.0f32).exp())));
    assert!(close(signal(&s, "env"), 0.1)); // attack 0 = instant
    assert!(close(signal(&s, "q"), 0.0)); // held since beat 0
    let s = rt.evaluate(&frame(0.2, 1.0), 1.0);
    assert!(close(signal(&s, "q"), 0.0));
    let s = rt.evaluate(&frame(0.6, 1.0), 1.0); // beat 1 starts at 0.5 s
    assert!(close(signal(&s, "q"), 0.6));
    let s = rt.evaluate(&frame(0.0, 1.0), 1.0); // falling: slow release
    assert!(signal(&s, "env") > 0.5);
}

#[test]
fn hits_envelope_and_bursts() {
    let mut rt = runtime(
        "signals:
  kick: { hits: drums, envelope: [0, 0.1] }
emitters:
  - id: e
    bursts: { on: drums, count: { from: velocity, range: [0, 1000] } }
",
    );
    let mut f = frame(1.0, 0.016);
    for s in [0.5, 0.25] {
        f.events.push(FiredEvent { voice: "drums".into(), time_s: 1.0, strength: s, pitch_hz: Some(440.0) });
    }
    let s = rt.evaluate(&f, 1.0);
    assert!(close(signal(&s, "kick"), 0.75)); // sum of strengths
    assert_eq!(s.bursts.len(), 2);
    assert_eq!(s.bursts[0].count, 500);
    assert_eq!(s.bursts[1].count, 250);
    assert!(close(s.bursts[0].pitch.unwrap(), 9.0 / 12.0)); // A
    let s = rt.evaluate(&frame(1.1, 0.1), 1.0);
    assert!(s.bursts.is_empty());
    assert!(signal(&s, "kick") < 0.75 && signal(&s, "kick") > 0.0);
}

#[test]
fn note_and_pitch_hold_between_events() {
    let mut rt = runtime(
        "signals:
  n:    { note: drums }
  pc:   { pitch: drums }
  wide: { note: drums, notes: [36, 84], range: [-1.6, 1.6] }
  low:  { note: drums, notes: [70, 80] }
",
    );
    // Before any event: middle C (60), pitch class 0.
    let s = rt.evaluate(&frame(0.0, 0.016), 1.0);
    assert!(close(signal(&s, "n"), 60.0));
    assert!(close(signal(&s, "pc"), 0.0));
    // A3 = 220 Hz = MIDI 57.
    let mut f = frame(1.0, 0.016);
    f.events.push(FiredEvent { voice: "drums".into(), time_s: 1.0, strength: 1.0, pitch_hz: Some(220.0) });
    let s = rt.evaluate(&f, 1.0);
    assert!(close(signal(&s, "n"), 57.0));
    assert!(close(signal(&s, "pc"), 9.0 / 12.0)); // A, octave dropped
    // (57 - 36) / 48 = 0.4375 -> -1.6 + 3.2 * 0.4375 = -0.2
    assert!(close(signal(&s, "wide"), -0.2));
    assert!(close(signal(&s, "low"), 0.0)); // below the range: clamped
    // Holds with no events, and an unpitched event keeps the old note.
    let mut f = frame(1.5, 0.016);
    f.events.push(FiredEvent { voice: "drums".into(), time_s: 1.5, strength: 1.0, pitch_hz: None });
    let s = rt.evaluate(&f, 1.0);
    assert!(close(signal(&s, "n"), 57.0));
    // A5 = 880 Hz = 81: above `low`'s range -> 1.
    let mut f = frame(2.0, 0.016);
    f.events.push(FiredEvent { voice: "drums".into(), time_s: 2.0, strength: 1.0, pitch_hz: Some(880.0) });
    let s = rt.evaluate(&f, 1.0);
    assert!(close(signal(&s, "n"), 81.0));
    assert!(close(signal(&s, "low"), 1.0));
}

#[test]
fn beat_locked_sources_and_section_map() {
    let mut rt = runtime(
        "signals:
  beat: { lfo: saw, period: 1beat }
  bars: { lfo: saw, period: 2bars, phase: 0.5 }
  secs: { lfo: square, period: 2s }
  bp: bar.phase
  prog: section.progress
  idx: section.index
  look: { from: section, map: { A: 0.3, B: 1.0, default: 0.5 } }
  wide: { from: orientation, map: { portrait: 1, landscape: 2 } }
  asp: aspect
",
    );
    let mut f = frame(5.0, 0.0);
    f.section_label = "B".into();
    let s = rt.evaluate(&f, 0.5);
    assert!(close(signal(&s, "beat"), 0.0)); // 5.0 s is on a beat
    assert!(close(signal(&s, "bars"), 0.75)); // bar 2.5 of 2-bar cycle = .25, +.5
    assert!(close(signal(&s, "secs"), 0.0)); // 2nd half of the 2 s cycle
    assert!(close(signal(&s, "bp"), 0.5));
    assert!(close(signal(&s, "prog"), 0.25));
    assert!(close(signal(&s, "idx"), 1.0));
    assert!(close(signal(&s, "look"), 1.0));
    assert!(close(signal(&s, "wide"), 1.0));
    assert!(close(signal(&s, "asp"), 0.5));
    let s = rt.evaluate(&frame(5.25, 0.0), 1.78);
    assert!(close(signal(&s, "beat"), 0.5));
    assert!(close(signal(&s, "look"), 0.5)); // empty label -> default
    assert!(close(signal(&s, "wide"), 2.0));
}

#[test]
fn position_forms_and_around_chains() {
    let mut rt = runtime(
        "sinks:
  - { id: flat, pos: [0.5, -0.5] }
  - { id: deep, pos: [1, 2, { from: time, scale: -1 }] }
  - { id: map, pos: { x: 0.1, y: { from: time } } }
  - { id: orbit, pos: { around: [1, 0], radius: 1, angle: 90 } }
  - { id: up, pos: { around: [0, 0, 0], radius: 2, angle: 0, elevation: 90 } }
  - { id: tilted, pos: { around: [0, 0], radius: 1, angle: 90, axis: [1, 0, 0] } }
  # Declared before its target: order comes from dependencies.
  - { id: moon, pos: { around: planet, radius: 0.5, angle: 0 } }
  - { id: planet, pos: { around: orbit, radius: 1, angle: 180 } }
",
    );
    let s = rt.evaluate(&frame(2.0, 0.0), 1.0);
    let p: HashMap<&str, Vec3> = s.sinks.iter().map(|k| (k.id.as_str(), k.pos)).collect();
    let near = |a: Vec3, b: Vec3| a.distance(b) < 1e-4;
    assert!(near(p["flat"], Vec3::new(0.5, -0.5, 0.0)));
    assert!(near(p["deep"], Vec3::new(1.0, 2.0, -2.0)));
    assert!(near(p["map"], Vec3::new(0.1, 2.0, 0.0)));
    assert!(near(p["orbit"], Vec3::new(1.0, 1.0, 0.0)));
    assert!(near(p["up"], Vec3::new(0.0, 0.0, 2.0)));
    // Orbit plane is the y-z plane; 90 degrees lands on y or z (not x).
    assert!(p["tilted"].x.abs() < 1e-4 && close(p["tilted"].length(), 1.0));
    assert!(near(p["planet"], Vec3::new(0.0, 1.0, 0.0)));
    assert!(near(p["moon"], Vec3::new(0.5, 1.0, 0.0)));
}

#[test]
fn release_fires_on_rising_edge() {
    let mut rt = runtime(
        "sinks:
  - id: core
    release: { when: { from: time, below: 1 }, force: 3 }
",
    );
    assert!(rt.evaluate(&frame(2.0, 0.0), 1.0).releases.is_empty());
    let s = rt.evaluate(&frame(0.5, 0.0), 1.0);
    assert_eq!(s.releases.len(), 1);
    assert!(close(s.releases[0].force, 3.0));
    assert!(rt.evaluate(&frame(0.6, 0.0), 1.0).releases.is_empty()); // still on: no repeat
}

/// A `sphere` body gives its well a solid ball (its size); a plain body
/// only a rim, so nothing is hidden behind it.
#[test]
fn sphere_body_gives_the_well_a_ball() {
    let mut rt = runtime(
        "sinks:
  - id: hole
    body: { shape: blob, size: 0.2, sphere: true }
  - id: ring
    body: { size: 0.3 }
",
    );
    let s = rt.evaluate(&frame(1.0, 0.0), 1.0);
    let (hole, ring) = (&s.sinks[0], &s.sinks[1]);
    assert!(close(hole.rim, 0.2) && close(hole.ball, 0.2));
    assert!(close(ring.rim, 0.3) && ring.ball == 0.0);
    assert!(s.bodies[0].sphere && !s.bodies[1].sphere);
}

#[test]
fn cycles_are_errors() {
    let e = errors("signals:\n  a: { from: b }\n  b: { from: a, scale: 2 }\n");
    assert!(e.contains("cycle: a -> b -> a"), "{e}");
    let e = errors(
        "sinks:\n  - { id: x, pos: { around: y, radius: 1 } }\n  - { id: y, pos: { around: x, radius: 1 } }\n",
    );
    assert!(e.contains("cycle"), "{e}");
}

#[test]
fn errors_name_file_line_and_field() {
    let yaml = "# comment\nsinks:\n  - id: core\n    pos: [0, 0]\n    strength: { from: bas.rms, range: [0, 1] }\n";
    assert_eq!(errors(yaml), "scene.yaml:5 sinks[0].strength: unknown signal \"bas.rms\"");
    let e = errors("emitters:\n  - id: e\n    size: [1, 2]\n");
    assert!(e.starts_with("scene.yaml:3 emitters[0].size: expected a number"), "{e}");
    let e = errors("signals:\n  s: { hits: nobody }\n");
    assert!(e.contains("unknown voice \"nobody\""), "{e}");
    let e = errors("emitters:\n  - { id: e, direction: { towards: nowhere } }\n");
    assert!(e.contains("unknown entity \"nowhere\""), "{e}");
    let e = errors("signals:\n  s: { range: [0, 1] }\n");
    assert!(e.contains("missing a source"), "{e}");
    let e = errors("signals:\n  s: section\n");
    assert!(e.contains("follow with `map`"), "{e}");
    let e = errors("signals:\n  s: { from: [1\n");
    assert!(e.starts_with("scene.yaml:"), "{e}");
}

#[test]
fn unknown_fields_are_warnings() {
    let (_, warnings) = parse_scene("sinks:\n  - id: a\n    strenght: 1\nfuture: {}\n", "scene.yaml").unwrap();
    let w: Vec<String> = warnings.iter().map(|w| w.to_string()).collect();
    assert_eq!(w, ["scene.yaml:3 sinks[0].strenght: unknown field (ignored)", "scene.yaml:4 future: unknown field (ignored)"]);
}

fn example(name: &str) -> Scene {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../scenes").join(name);
    let (scene, warnings) = load_scene(&path).unwrap_or_else(|e| panic!("{e}"));
    assert!(warnings.is_empty(), "{name}: {warnings:?}");
    scene
}

/// Run a scene over the fixture, a few seconds at 60 fps.
fn run(scene: Scene, names: &Names) {
    let analysis = fixture();
    let mut rt = SceneRuntime::with_names(scene, &analysis, names).unwrap_or_else(|e| panic!("{e}"));
    let mut fb = FrameBuilder::default();
    for i in 0..300 {
        let f = fb.build(&analysis, i as f64 / 60.0, 1.0 / 60.0, true);
        let s = rt.evaluate(&f, 16.0 / 9.0);
        assert!(s.camera.pos.is_finite() && s.sinks.iter().all(|k| k.pos.is_finite()));
    }
}

#[test]
fn example_scenes_validate_and_run() {
    let names = Names::from_manifest(&fixture().manifest);
    run(example("default"), &names);
    run(example("orbits"), &names);
    run(example("lattice-demo"), &names);

    // The fixture has midi.ch0/ch1, Odin uses ch1..ch4: allow the missing ones
    // (they evaluate as silent).
    let mut odin_names = names.clone();
    for ch in 1..=4 {
        odin_names.voices.insert(format!("midi.ch{ch}"));
        odin_names.signals.insert(format!("midi.ch{ch}.gate"));
    }
    assert!(validate(&example("odin"), &names).is_err());
    run(example("odin"), &odin_names);
}

/// Before a track is opened, every example scene must still load and run
/// (on silence), whatever sounds it listens for.
#[test]
fn every_example_scene_runs_with_no_track() {
    let silent = Analysis::no_track();
    assert!(!silent.has_track());
    let names = Names::from_manifest(&silent.manifest);
    assert!(names.any_name && names.sounds.iter().any(|(id, _)| id == "drums"));
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../scenes");
    for entry in std::fs::read_dir(dir).unwrap() {
        let name = entry.unwrap().file_name().to_string_lossy().into_owned();
        let (scene, _) = load_scene(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../scenes").join(&name))
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        let mut rt = SceneRuntime::new(scene, &silent).unwrap_or_else(|e| panic!("{name}: {e}"));
        let mut fb = FrameBuilder::default();
        for i in 0..60 {
            let f = fb.build(&silent, i as f64 / 60.0, 1.0 / 60.0, true);
            assert!(rt.evaluate(&f, 16.0 / 9.0).camera.pos.is_finite(), "{name}");
        }
    }
    // A real bundle never accepts unknown names.
    assert!(!Names::from_manifest(&fixture().manifest).any_name);
}

#[test]
fn odin_scene_matches_real_bundle() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../analysis/output/Odin.analysis/manifest.json");
    // The real bundle is not in the repo for everyone; skip quietly without it.
    let Ok(text) = std::fs::read_to_string(manifest) else { return };
    let manifest: Manifest = serde_json::from_str(&text).unwrap();
    validate(&example("odin"), &Names::from_manifest(&manifest)).unwrap_or_else(|e| panic!("{e}"));
}

#[test]
fn lattice_is_optional_and_has_defaults() {
    let mut rt = runtime("sinks:\n  - { id: a, pos: [0, 0] }\n");
    assert!(rt.evaluate(&frame(0.0, 0.0), 1.0).lattice.is_none());

    let mut rt = runtime("lattice: {}\n");
    let l = rt.evaluate(&frame(0.0, 0.0), 1.0).lattice.unwrap();
    assert!(close(l.spacing, 0.2) && close(l.wave_amplitude, 0.0) && close(l.wave_speed, 1.5));
    assert!(close(l.wavelength, 8.0) && close(l.wells, 0.0));
    assert_eq!((l.pos, l.size), (Vec3::ZERO, [0.0, 0.0]));
    // Colour arrives pre-multiplied by the default intensity (0.3).
    assert!(close(l.color[2], 0.8 * 0.3), "{:?}", l.color);
}

#[test]
fn lattice_fields_parse_and_bind() {
    let mut rt = runtime(
        "lattice:
  spacing: 0.1
  color: \"#ffffff\"
  intensity: { from: time, scale: 2 }
  pos: [0.5, 0, -1]
  size: [3, 2]
  wave: { amplitude: { from: time, range: [0, 0.04] }, speed: 3, wavelength: 4 }
  wells: 0.5
",
    );
    let l = rt.evaluate(&frame(0.5, 0.0), 1.0).lattice.unwrap();
    assert!(close(l.spacing, 0.1) && close(l.wave_amplitude, 0.02) && close(l.wave_speed, 3.0));
    assert!(close(l.wavelength, 4.0) && close(l.wells, 0.5));
    assert_eq!((l.pos, l.size), (Vec3::new(0.5, 0.0, -1.0), [3.0, 2.0]));
    assert!(close(l.color[0], 1.0), "intensity 1 at t = 0.5: {:?}", l.color);
}

#[test]
fn lattice_errors_name_file_line_and_field() {
    let e = errors("lattice:\n  spacing: 0\n");
    assert_eq!(e, "scene.yaml:2 lattice.spacing: must be greater than 0");
    let e = errors("lattice:\n  wave:\n    speed: { from: nope.rms }\n");
    assert_eq!(e, "scene.yaml:3 lattice.wave.speed: unknown signal \"nope.rms\"");
    let e = errors("lattice:\n  pos: 3\n");
    assert!(e.starts_with("scene.yaml:2 lattice.pos: expected [x, y]"), "{e}");
    let (_, warnings) = parse_scene("lattice:\n  spacng: 0.1\n", "scene.yaml").unwrap();
    assert_eq!(warnings[0].to_string(), "scene.yaml:2 lattice.spacng: unknown field (ignored)");
}

#[test]
fn bodies_are_optional_and_have_defaults() {
    let mut rt = runtime("sinks:\n  - { id: a, pos: [0, 0] }\n");
    assert!(rt.evaluate(&frame(0.0, 0.0), 1.0).bodies.is_empty());

    let mut rt = runtime("sinks:\n  - { id: a, pos: [0.5, 0], body: {} }\n");
    let b = &rt.evaluate(&frame(0.0, 0.0), 1.0).bodies[0];
    assert_eq!((b.shape, b.pos), (Shape::Circle, Vec3::new(0.5, 0.0, 0.0)));
    assert!(close(b.size, 0.05) && close(b.sides, 6.0) && close(b.line_width, 0.1));
    assert!(close(b.fill, 0.0) && close(b.shade, 0.0) && close(b.wobble, 0.0) && close(b.wobble_speed, 0.3));
    assert_eq!(b.color, [1.0, 1.0, 1.0], "white at intensity 1");

    // A blob wobbles by default; a star has 5 points.
    let mut rt = runtime("vortices:\n  - { id: v, body: { shape: blob } }\nemitters:\n  - { id: e, body: { shape: star } }\n");
    let bodies = rt.evaluate(&frame(0.0, 0.0), 1.0).bodies;
    assert_eq!((bodies[0].shape, bodies[1].shape), (Shape::Star, Shape::Blob), "emitters come first");
    assert!(close(bodies[0].sides, 5.0) && close(bodies[1].wobble, 0.15));
}

#[test]
fn plants_parse_with_their_own_sides() {
    // Cactus `sides` counts arms (default 2, and 0 or 1 are fine); a tree
    // defaults to a round crown (6).
    let mut rt = runtime(
        "emitters:\n  - { id: a, body: { shape: cactus } }\n  - { id: b, body: { shape: cactus, sides: 0 } }\n  - { id: c, body: { shape: tree } }\n",
    );
    let bodies = rt.evaluate(&frame(0.0, 0.0), 1.0).bodies;
    assert_eq!((bodies[0].shape, bodies[2].shape), (Shape::Cactus, Shape::Tree));
    assert!(close(bodies[0].sides, 2.0) && close(bodies[1].sides, 0.0) && close(bodies[2].sides, 6.0));
}

#[test]
fn plant_variant_morph_and_trunk_default_to_the_old_look() {
    // No new fields: variant from `sides` (tree below 5 = pine), no morph,
    // and the trunk the same colour as the rest.
    let mut rt = runtime(
        "emitters:\n  - { id: a, body: { shape: tree, color: { hue: 0.3, sat: 1 } } }\n  - { id: b, body: { shape: tree, sides: 3 } }\n  - { id: c, body: { shape: cactus } }\n",
    );
    let bodies = rt.evaluate(&frame(0.0, 0.0), 1.0).bodies;
    assert_eq!([bodies[0].variant, bodies[1].variant, bodies[2].variant], [0, 1, 0]);
    assert_eq!(bodies[0].trunk_color, bodies[0].color);
    assert!(bodies.iter().all(|b| b.morph == 0.0));
    // The morph target defaults to the same number: pine -> barrel.
    assert_eq!([bodies[0].morph_variant, bodies[1].morph_variant, bodies[2].morph_variant], [0, 1, 0]);
}

#[test]
fn plant_variant_morph_and_trunk_parse_and_bind() {
    let mut rt = runtime(
        "emitters:
  - id: e
    body:
      shape: tree
      variant: 5
      morph: { from: time, scale: 0.5 }
      morph_variant: 2
      trunk_color: { hue: 0, sat: 1, value: 1, intensity: 2 }
  - id: f
    body: { shape: cactus, variant: 7.5, morph: 3 }
",
    );
    let bodies = rt.evaluate(&frame(1.0, 0.0), 1.0).bodies;
    let (t, c) = (&bodies[0], &bodies[1]);
    assert_eq!((t.variant, t.morph_variant), (5, 2));
    assert!(close(t.morph, 0.5));
    assert!(close(t.trunk_color[0], 2.0) && close(t.trunk_color[1], 0.0), "red x2: {:?}", t.trunk_color);
    assert_eq!(t.color, [1.0, 1.0, 1.0], "the crown keeps `color`");
    // Cactus has 4 variants: 7.5 -> 7 -> 3; the morph target (a tree) is 7 -> 1.
    assert_eq!((c.variant, c.morph_variant), (3, 1));
    assert!(close(c.morph, 1.0), "morph is clamped to 0..1");
}

#[test]
fn variant_numbers_round_down_and_wrap() {
    assert_eq!(Shape::Tree.variant_index(2.0), 2);
    assert_eq!(Shape::Tree.variant_index(2.99), 2);
    assert_eq!(Shape::Tree.variant_index(6.0), 0);
    assert_eq!(Shape::Tree.variant_index(-1.0), 5);
    assert_eq!(Shape::Cactus.variant_index(5.0), 1);
    // `{ from: seed, scale: 6 }`: seed 0..1 covers every tree variant.
    let picked: Vec<u32> = (0..60).map(|i| Shape::Tree.variant_index(i as f32 / 60.0 * 6.0)).collect();
    assert!((0..6).all(|v| picked.contains(&v)));
}

#[test]
fn plant_fields_on_other_shapes_are_errors() {
    let e = errors("sinks:\n  - id: a\n    body: { shape: circle, morph: 0.5 }\n");
    assert_eq!(e, "scene.yaml:3 sinks[0].body.morph: only for plants (shape: tree or cactus)");
    let e = errors("emitters:\n  - id: a\n    body: { shape: tree, variant: { from: nope.rms } }\n");
    assert!(e.contains("nope.rms"), "{e}");
}

#[test]
fn cloud_parses_with_a_variant_but_no_plant_fields() {
    // A cloud picks its puff layout with `variant` (4 layouts, wrapped);
    // without one it is the classic cumulus (0).
    let mut rt = runtime(
        "sinks:\n  - { id: a, body: { shape: cloud, variant: 6, wobble: 0.2 } }\n  - { id: b, body: { shape: cloud } }\n",
    );
    let bodies = rt.evaluate(&frame(0.0, 0.0), 1.0).bodies;
    assert_eq!((bodies[0].shape, bodies[0].variant, bodies[1].variant), (Shape::Cloud, 2, 0));
    assert!(close(bodies[0].wobble, 0.2) && !bodies[0].sphere);
    // Plant-only fields are still refused on a cloud, and `variant` on a circle.
    let e = errors("sinks:\n  - id: a\n    body: { shape: cloud, morph: 0.5 }\n");
    assert_eq!(e, "scene.yaml:3 sinks[0].body.morph: only for plants (shape: tree or cactus)");
    let e = errors("sinks:\n  - id: a\n    body: { shape: circle, variant: 1 }\n");
    assert_eq!(e, "scene.yaml:3 sinks[0].body.variant: only for plants and clouds (shape: tree, cactus or cloud)");
}

#[test]
fn background_and_fog_take_a_plain_colour_or_a_mix() {
    // Plain hex still works.
    let mut rt = runtime("render: { background: \"#ffffff\" }\ndepth: { fog: { color: [0.5, 0, 0] } }\n");
    let s = rt.evaluate(&frame(0.0, 0.0), 1.0);
    assert_eq!((s.render.background, s.depth.fog_color), ([1.0, 1.0, 1.0], [0.5, 0.0, 0.0]));

    // A mix fades from the first colour to the second as `by` goes 0 -> 1.
    let mut rt = runtime(
        "render:\n  background: { mix: [[0, 0, 0], [1, 0.5, 0]], by: { from: time, scale: 0.25 } }\ndepth:\n  fog: { color: { mix: [[0, 0, 1], [1, 0, 0]], by: 2 } }\n",
    );
    let s = rt.evaluate(&frame(2.0, 0.0), 1.0);
    assert!(close(s.render.background[0], 0.5) && close(s.render.background[1], 0.25), "{:?}", s.render.background);
    assert_eq!(s.depth.fog_color, [1.0, 0.0, 0.0], "by is clamped to 1");

    let e = errors("render:\n  background: { mix: [\"#000000\"], by: 0 }\n");
    assert_eq!(e, "scene.yaml:2 render.background: expected mix: [colour, colour] and by: <value>");
    assert!(errors("render:\n  background: { mix: [[0, 0, 0], [1, 1, 1]], by: nope.rms }\n").contains("nope.rms"));
}

#[test]
fn body_fields_parse_and_bind() {
    let mut rt = runtime(
        "emitters:
  - id: e
    pos: [0, 1, 2]
    body:
      shape: polygon
      sides: 3
      size: { from: time, scale: 0.2 }
      rotation: 45
      color: { hue: 0, sat: 1, value: 1, intensity: 2 }
      fill: 0.5
      shade: 0.9
      line_width: 0.2
      wobble: 0.1
      wobble_speed: 2
",
    );
    let b = &rt.evaluate(&frame(0.5, 0.0), 1.0).bodies[0];
    assert_eq!((b.shape, b.pos), (Shape::Polygon, Vec3::new(0.0, 1.0, 2.0)));
    assert!(close(b.sides, 3.0) && close(b.size, 0.1) && close(b.rotation, 45.0));
    assert!(close(b.fill, 0.5) && close(b.shade, 0.9) && close(b.line_width, 0.2));
    assert!(close(b.wobble, 0.1) && close(b.wobble_speed, 2.0));
    assert!(close(b.color[0], 2.0) && close(b.color[1], 0.0), "red x2: {:?}", b.color);
}

#[test]
fn body_errors_name_file_line_and_field() {
    let e = errors("sinks:\n  - id: a\n    body:\n      shape: hexagon\n");
    assert_eq!(e, "scene.yaml:4 sinks[0].body.shape: expected circle, polygon, star, blob, tree, cactus or cloud");
    let e = errors("sinks:\n  - id: a\n    body: { shape: polygon, sides: 2 }\n");
    assert_eq!(e, "scene.yaml:3 sinks[0].body.sides: must be at least 3");
    let e = errors("emitters:\n  - id: a\n    body:\n      size: { from: nope.rms }\n");
    assert_eq!(e, "scene.yaml:4 emitters[0].body.size: unknown signal \"nope.rms\"");
    let e = errors("vortices:\n  - id: a\n    body: 3\n");
    assert!(e.starts_with("scene.yaml:3 vortices[0].body: expected a map"), "{e}");
    let (_, warnings) = parse_scene("sinks:\n  - id: a\n    body: { sise: 1 }\n", "scene.yaml").unwrap();
    assert_eq!(warnings[0].to_string(), "scene.yaml:3 sinks[0].body.sise: unknown field (ignored)");
}

#[test]
fn emitter_shape_defaults_to_dot_and_parses() {
    let (scene, _) = parse_scene(
        "emitters:\n  - id: a\n  - id: b\n    shape: chevron\n  - id: c\n    shape: drop\n",
        "scene.yaml",
    )
    .unwrap();
    let shapes: Vec<_> = scene.emitters.iter().map(|e| e.shape).collect();
    assert_eq!(shapes, [ParticleShape::Dot, ParticleShape::Chevron, ParticleShape::Drop]);
    // The shape reaches the per-frame state the GPU upload reads.
    let mut rt = runtime("emitters:\n  - id: a\n    shape: ring\n");
    let s = rt.evaluate(&frame(0.5, 0.0), 1.0);
    assert_eq!(s.emitters[0].shape, ParticleShape::Ring);
}

#[test]
fn emitter_shape_errors_name_file_line_and_field() {
    let e = errors("emitters:\n  - id: a\n    rate: 5\n    shape: hexagon\n");
    assert_eq!(
        e,
        "scene.yaml:4 emitters[0].shape: expected dot, chevron, square, triangle, ring, streak or drop"
    );
}

/// The shader picks outlines by number; those numbers must match the Rust ids.
#[test]
fn particle_shape_ids_match_shader() {
    let wgsl = include_str!("../shaders/particles.wgsl");
    for s in ParticleShape::ALL {
        let line = format!("const SHAPE_{} = {}u;", s.name().to_uppercase(), s.gpu_id());
        assert!(wgsl.contains(&line), "particles.wgsl is missing `{line}`");
    }
}

/// `attract` pulls authored wells together on top of their `pos`; with
/// `merge` their rims (body sizes) never overlap: authored wells are pushed
/// apart, never deleted. `disc` parses into the sink state.
#[test]
fn wells_attract_and_never_overlap() {
    let mut rt = runtime(
        "sinks:
  - id: a
    pos: [-0.5, 0, 0]
    strength: 2
    attract: 0.05
    merge: true
    disc: { radius: 2, spin: 0.25, anti: 0.1 }
    body: { size: 0.1 }
  - id: b
    pos: [0.5, 0, 0]
    strength: 2
    attract: 0.05
    merge: true
    body: { size: 0.1 }
",
    );
    let s0 = rt.evaluate(&frame(0.0, 1.0 / 60.0), 1.0);
    let gap0 = s0.sinks[1].pos.x - s0.sinks[0].pos.x;
    let d = s0.sinks[0].disc.unwrap();
    assert!(close(d.radius, 2.0) && close(d.spin, 0.25) && close(d.anti, 0.1));
    let mut last = s0;
    for i in 1..600 {
        last = rt.evaluate(&frame(i as f64 / 60.0, 1.0 / 60.0), 1.0);
        let gap = last.sinks[1].pos.x - last.sinks[0].pos.x;
        assert!(gap >= 0.2 - 1e-4, "rims overlap at frame {i}: gap {gap}");
    }
    assert_eq!(last.sinks.len(), 2);
    assert!(last.sinks[1].pos.x - last.sinks[0].pos.x < gap0);
    // Bodies travel with their wells.
    assert!(close(last.bodies[0].pos.x, last.sinks[0].pos.x));
    assert!(last.merges.is_empty());
}

/// `valley:` / `ground:` put an emitter on the land, the camera sits on the
/// valley floor, and the land has scrolled by speed * spacing * beats.
#[test]
fn things_sit_on_the_land_and_the_camera_in_the_valley() {
    let mut rt = runtime(
        "camera: { projection: perspective, pos: [0, -2, 0.5], target: [0, 2, 0.2] }
lattice:
  spacing: 0.125
  scroll: [0, -2]
  terrain: { height: 1.5, wind: 1.2 }
emitters:
  - { id: e, pos: { valley: 2, y: 3, ground: 0.1 }, rate: 0 }
",
    );
    let s = rt.evaluate(&frame(1.0, 0.0), 1.0); // beat 2 (120 bpm)
    let t = s.lattice.as_ref().unwrap().terrain.as_ref().unwrap();
    let land = t.land;
    assert!(close(land.offset[1], -0.5), "{:?}", land.offset);
    let e = s.emitters[0].pos;
    assert!(close(e.x, land.valley_x(3.0) + 2.0));
    assert!(close(e.z, land.ground(e.x, 3.0) + 0.1) && e.z > 0.2, "{e}");
    assert!(close(s.camera.pos.x, land.valley_x(-2.0)));
}

#[test]
fn too_many_wells_is_an_error() {
    // The limit is checked in validate, so things added in the app count too.
    let mut yaml = String::from("sinks:\n");
    for i in 0..9 {
        yaml.push_str(&format!("  - {{ id: w{i}, pos: [{i}, 0] }}\n"));
    }
    let e = errors(&yaml);
    assert!(e.contains("sinks: at most 8 allowed in v1, found 9"), "{e}");
    assert!(e.contains("scene.yaml:10"), "points at the 9th well: {e}");
}
