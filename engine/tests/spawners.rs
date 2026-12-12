//! Spawners (`spawners:`), against the synth fixture: bass events every
//! 0.5 s from 0 to 11.5 s, strength 0.6, except 0.9 from 4.0 to 7.5 s.

use std::path::Path;

use musixvid_engine::analysis::Analysis;
use musixvid_engine::frame::FrameContext;
use musixvid_engine::scene_file::*;

fn fixture() -> Analysis {
    Analysis::load(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/synth.analysis"))).unwrap()
}

/// A scene with one sink spawner; `extra` is added to the spawner's keys.
/// Each instance's sink strength is its age in seconds, its x its seed.
fn scene(extra: &str) -> String {
    format!(
        "spawners:
  - id: wells
    on: bass
    make: sink
{extra}
    template:
      pos: [{{ from: seed }}, {{ from: age }}, {{ from: strength }}]
      strength: {{ from: age_s }}
      body: {{ shape: blob, size: {{ from: strength, range: [0, 0.2] }} }}
"
    )
}

fn runtime(yaml: &str) -> SceneRuntime {
    let (scene, _) = parse_scene(yaml, "scene.yaml").unwrap_or_else(|e| panic!("{e}"));
    SceneRuntime::new(scene, &fixture()).unwrap_or_else(|e| panic!("{e}"))
}

fn at(rt: &mut SceneRuntime, t: f64) -> SceneState {
    rt.evaluate(&FrameContext { t, dt: 1.0 / 60.0, playing: true, ..Default::default() }, 1.0)
}

/// Ages (seconds) of the live instances, oldest first.
fn ages(state: &SceneState) -> Vec<f32> {
    state.sinks.iter().map(|s| (s.strength * 100.0).round() / 100.0).collect()
}

#[test]
fn parses_spawner_fields() {
    let (s, warnings) =
        parse_scene(&scene("    threshold: 0.3\n    cooldown: 1beat\n    max: 3\n    when_full: replace\n    life: 8bars"), "s.yaml")
            .unwrap_or_else(|e| panic!("{e}"));
    assert!(warnings.is_empty(), "{warnings:?}");
    let sp = &s.spawners[0];
    assert_eq!((sp.id.as_str(), sp.threshold, sp.max, sp.replace_oldest), ("wells", 0.3, 3, true));
    assert_eq!((sp.on.clone(), sp.cooldown, sp.life), (SpawnOn::Voice("bass".into()), Some(Period::Beats(1.0)), Period::Bars(8.0)));
    let Template::Sink(k) = &sp.template else { panic!("not a sink") };
    assert_eq!(k.id, "wells");
    assert!(k.body.is_some());
}

#[test]
fn bad_spawners_are_errors() {
    let err = |y: &str| match parse_scene(y, "scene.yaml") {
        Err(e) => e.to_string(),
        Ok((s, _)) => SceneRuntime::new(s, &fixture()).err().map(|e| e.to_string()).unwrap_or_default(),
    };
    assert!(err(&scene("    life: 2s").replace("on: bass", "on: nope")).contains("unknown voice \"nope\""));
    assert!(err(&scene("    life: 2s").replace("make: sink", "make: tree")).contains("expected sink, emitter or vortex"));
    assert!(err(&scene("")).contains("missing `life`"));
    assert!(err(&scene("    life: 2s\n    when_full: later")).contains("skip or replace"));
}

#[test]
fn instance_sources_only_inside_templates() {
    let yaml = "sinks:\n  - id: a\n    pos: [0, 0, 0]\n    strength: { from: age }\n";
    let e = runtime_err(yaml);
    assert!(e.contains("scene.yaml:4") && e.contains("sinks[0].strength") && e.contains("spawners[].template"), "{e}");
    let yaml = "signals:\n  s: { from: seed, scale: { from: strength } }\n";
    let e = runtime_err(yaml);
    assert!(e.contains("`seed`") && e.contains("`strength`"), "{e}");
}

fn runtime_err(yaml: &str) -> String {
    let (s, _) = parse_scene(yaml, "scene.yaml").unwrap_or_else(|e| panic!("{e}"));
    SceneRuntime::new(s, &fixture()).err().map(|e| e.to_string()).unwrap_or_default()
}

#[test]
fn threshold_and_cooldown() {
    // Only the 0.9 events (4.0..7.5 s) pass; at most one per second.
    let mut rt = runtime(&scene("    threshold: 0.7\n    cooldown: 2beats\n    max: 8\n    life: 2s"));
    assert!(at(&mut rt, 3.9).sinks.is_empty());
    assert_eq!(ages(&at(&mut rt, 4.0)), [0.0]);
    assert_eq!(ages(&at(&mut rt, 4.6)), [0.6]); // 4.5 was within the cooldown
    let s = at(&mut rt, 5.2);
    assert_eq!(ages(&s), [1.2, 0.2]);
    assert!((s.sinks[0].pos.z - 0.9).abs() < 1e-6, "strength is frozen per instance");
    // Expiry: the 4.0 instance dies at 6.0, when the next one is born.
    assert_eq!(ages(&at(&mut rt, 6.0)), [1.0, 0.0]);
    assert_eq!(ages(&at(&mut rt, 9.9)), Vec::<f32>::new());
    // Expired instances take their bodies with them.
    assert!(at(&mut rt, 9.9).bodies.is_empty());
}

#[test]
fn max_skips_or_replaces() {
    let mut skip = runtime(&scene("    max: 2\n    life: 10s"));
    assert_eq!(ages(&at(&mut skip, 1.6)), [1.6, 1.1]);
    let mut replace = runtime(&scene("    max: 2\n    when_full: replace\n    life: 10s"));
    assert_eq!(ages(&at(&mut replace, 1.6)), [0.6, 0.1]);
    let s = at(&mut replace, 1.75);
    assert!((s.sinks[0].pos.y - 0.075).abs() < 1e-4, "age is 0.75 s / 10 s");
    assert_eq!(s.bodies.len(), 2);
}

#[test]
fn gpu_caps_drop_and_count() {
    // 12 alive at 5.6 s, but only 8 sinks fit.
    let mut rt = runtime(&scene("    max: 12\n    life: 100s"));
    let s = at(&mut rt, 5.6);
    assert_eq!((s.sinks.len(), s.dropped, rt.dropped()), (8, 4, 4));
}

#[test]
fn deterministic_after_seek() {
    let yaml = scene("    threshold: 0.5\n    cooldown: 1beat\n    max: 4\n    life: 1bars");
    let snapshot = |s: &SceneState| s.sinks.iter().map(|k| (k.pos, k.strength)).collect::<Vec<_>>();
    // Play straight through to 9 s...
    let mut played = runtime(&yaml);
    let mut t = 0.0;
    while t < 9.0 {
        at(&mut played, t);
        t += 1.0 / 60.0;
    }
    let reference = snapshot(&at(&mut played, 9.0));
    assert!(!reference.is_empty());
    // ...then seek back and forth: same picture.
    at(&mut played, 2.0);
    assert_eq!(snapshot(&at(&mut played, 9.0)), reference);
    // A fresh runtime jumping straight to 9 s agrees too.
    let mut fresh = runtime(&yaml);
    assert_eq!(snapshot(&at(&mut fresh, 9.0)), reference);
    // Seeds differ between instances and stay in 0..1.
    let xs: Vec<f32> = reference.iter().map(|r| r.0.x).collect();
    assert!(xs.iter().all(|x| (0.0..1.0).contains(x)) && xs.windows(2).all(|w| w[0] != w[1]), "{xs:?}");
}

#[test]
fn beat_spawner_makes_emitters() {
    let yaml = "spawners:\n  - id: pops\n    on: beat\n    life: 1s\n    make: emitter\n    template:\n      pos: [{ from: seed2 }, 0, 0]\n      rate: { from: age, invert: true, range: [0, 100] }\n";
    let mut rt = runtime(yaml);
    let s = at(&mut rt, 2.25);
    // Beats every 0.5 s: spawned at 1.5 and 2.0 are alive.
    assert_eq!(s.emitters.len(), 2);
    assert!((s.emitters[1].rate - 75.0).abs() < 1e-3, "{}", s.emitters[1].rate);
}

/// A spawner with a `lead`: x = arrival, y = to_event, z = strength.
/// Only the 0.9 events pass, one per second: 4.0, 5.0, 6.0, 7.0 s.
fn lead_scene(lead: &str, life: &str) -> String {
    format!(
        "spawners:
  - id: wells
    on: bass
    threshold: 0.7
    cooldown: 2beats
    max: 8
    life: {life}
    lead: {lead}
    make: sink
    template:
      pos: [{{ from: arrival }}, {{ from: to_event }}, {{ from: strength }}]
      strength: {{ from: age_s }}
"
    )
}

/// (arrival, to_event) of each live instance, rounded.
fn arrivals(state: &SceneState) -> Vec<(f32, f32)> {
    let r = |v: f32| (v * 100.0).round() / 100.0;
    state.sinks.iter().map(|s| (r(s.pos.x), r(s.pos.y))).collect()
}

#[test]
fn lead_creates_instances_before_their_event() {
    let mut rt = runtime(&lead_scene("1s", "3s"));
    assert!(at(&mut rt, 2.9).sinks.is_empty());
    // Created at 4.0 - 1 s: arrival 0, the event is 1 s away.
    assert_eq!(arrivals(&at(&mut rt, 3.0)), [(0.0, 1.0)]);
    assert_eq!(arrivals(&at(&mut rt, 3.5)), [(0.5, 0.5)]);
    // Exactly on the hit: arrival 1, to_event 0, the event's strength.
    let s = at(&mut rt, 4.0);
    assert_eq!(arrivals(&s)[0], (1.0, 0.0));
    assert!((s.sinks[0].pos.z - 0.9).abs() < 1e-6);
    // After the hit arrival keeps rising and to_event goes negative.
    assert_eq!(arrivals(&at(&mut rt, 4.5))[0], (1.5, -0.5));
    // `life` counts from creation: the 4.0 one (born 3.0) dies at 6.0.
    assert_eq!(ages(&at(&mut rt, 5.9)).len(), 3);
    // At 6.0 it is gone; the oldest left is the 5.0 one, a second past its hit.
    let s = arrivals(&at(&mut rt, 6.0));
    assert_eq!((s.len(), s[0]), (3, (2.0, -1.0)));
}

#[test]
fn musical_lead_follows_the_beat_grid() {
    // 2 beats at 120 bpm = 1 s, so the same timing as `1s`.
    let mut rt = runtime(&lead_scene("2beats", "3s"));
    assert!(at(&mut rt, 2.95).sinks.is_empty());
    assert_eq!(arrivals(&at(&mut rt, 3.5)), [(0.5, 0.5)]);
    assert_eq!(arrivals(&at(&mut rt, 4.0)), [(1.0, 0.0), (0.0, 1.0)]);
}

#[test]
fn lead_longer_than_life_is_an_error() {
    let e = runtime_err(&lead_scene("4s", "2s"));
    assert!(e.contains("spawners.wells.lead") && e.contains("`lead` (4s) is longer than `life` (2s)"), "{e}");
    // Mixed units are compared at the song's tempo: 2 bars (8 beats) > 3 s (6 beats).
    assert!(runtime_err(&lead_scene("2bars", "3s")).contains("longer than `life`"));
    assert!(runtime_err(&lead_scene("1bar", "3s")).is_empty());
}

#[test]
fn seek_into_a_lead_window() {
    // Jumping straight to 3.5 s: the 4.0 event's instance already exists.
    let mut fresh = runtime(&lead_scene("1s", "3s"));
    assert_eq!(arrivals(&at(&mut fresh, 3.5)), [(0.5, 0.5)]);
    // Seeking backwards into the window from later gives the same.
    let mut rt = runtime(&lead_scene("1s", "3s"));
    at(&mut rt, 9.0);
    assert_eq!(arrivals(&at(&mut rt, 3.5)), [(0.5, 0.5)]);
    // Two events ahead at once: 4.0 and 5.0, created at 2.5 and 3.5.
    assert_eq!(arrivals(&at(&mut runtime(&lead_scene("1.5s", "3s")), 3.75)), [(0.83, 0.25), (0.17, 1.25)]);
}

#[test]
fn lead_is_deterministic_after_seek() {
    let yaml = lead_scene("1beat", "1bars");
    let snapshot = |s: &SceneState| s.sinks.iter().map(|k| (k.pos, k.strength)).collect::<Vec<_>>();
    let mut played = runtime(&yaml);
    let mut t = 0.0;
    while t < 6.6 {
        at(&mut played, t);
        t += 1.0 / 60.0;
    }
    let reference = snapshot(&at(&mut played, 6.6));
    assert!(!reference.is_empty());
    at(&mut played, 1.0);
    assert_eq!(snapshot(&at(&mut played, 6.6)), reference);
    assert_eq!(snapshot(&at(&mut runtime(&yaml), 6.6)), reference);
}
