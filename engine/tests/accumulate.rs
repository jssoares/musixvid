//! The `accumulate:` source, against the synth fixture: bass events every
//! 0.5 s from 0 to 11.5 s, strength 0.6, except 0.9 from 4.0 to 7.5 s.

use std::path::Path;

use musixvid_engine::analysis::Analysis;
use musixvid_engine::frame::FrameContext;
use musixvid_engine::scene_file::*;

fn fixture() -> Analysis {
    Analysis::load(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/synth.analysis"))).unwrap()
}

/// One sink whose x is the value under test.
fn scene(value: &str) -> String {
    format!("sinks:\n  - id: s\n    pos: [{value}, 0]\n")
}

fn runtime(yaml: &str) -> SceneRuntime {
    let (scene, _) = parse_scene(yaml, "scene.yaml").unwrap_or_else(|e| panic!("{e}"));
    SceneRuntime::new(scene, &fixture()).unwrap_or_else(|e| panic!("{e}"))
}

fn at(rt: &mut SceneRuntime, t: f64) -> SceneState {
    rt.evaluate(&FrameContext { t, dt: 1.0 / 60.0, playing: true, ..Default::default() }, 1.0)
}

fn x_at(rt: &mut SceneRuntime, t: f64) -> f32 {
    at(rt, t).sinks[0].pos.x
}

#[test]
fn adds_up_per_second() {
    // A constant 1 per second: the total is the time.
    let mut rt = runtime(&scene("{ accumulate: 1 }"));
    for t in [0.0, 1.0, 3.5, 10.0] {
        assert!((x_at(&mut rt, t) - t as f32).abs() < 1e-3, "t = {t}");
    }
    // Operators after it apply as usual.
    let mut rt = runtime(&scene("{ accumulate: 1, scale: 0.1, clamp: [0, 0.5] }"));
    assert!((x_at(&mut rt, 2.0) - 0.2).abs() < 1e-3);
    assert_eq!(x_at(&mut rt, 9.0), 0.5);
}

#[test]
fn bare_hits_count_once_each() {
    // Hits at 0.5, 1.0, 1.5 (the one at exactly 0 is before the start).
    let mut rt = runtime(&scene("{ accumulate: { hits: bass } }"));
    assert!((x_at(&mut rt, 1.6) - 1.8).abs() < 1e-3);
    // 4.0 .. 7.5 are 0.9: by 4.1 that is 7 * 0.6 + 0.9.
    assert!((x_at(&mut rt, 4.1) - 5.1).abs() < 1e-3);
}

#[test]
fn decay_leaks_towards_a_balance() {
    // dy/dt = 1 - 0.5 y settles at 2.
    let mut rt = runtime(&scene("{ accumulate: 1, decay: 0.5 }"));
    let want = |t: f32| 2.0 * (1.0 - (-0.5 * t).exp());
    for t in [1.0, 4.0, 11.0] {
        assert!((x_at(&mut rt, t as f64) - want(t)).abs() < 0.01, "t = {t}");
    }
}

#[test]
fn seeking_either_way_gives_the_same_value() {
    let yaml = scene("{ accumulate: { from: bass.rms, smooth: 0.2 }, decay: 0.1 }");
    let mut played = runtime(&yaml);
    let mut t = 0.0;
    let mut on_the_way = Vec::new();
    while t < 9.0 {
        let x = x_at(&mut played, t);
        if (t * 60.0).round() as i64 % 120 == 0 {
            on_the_way.push((t, x));
        }
        t += 1.0 / 60.0;
    }
    assert!(on_the_way.last().unwrap().1 > 0.0, "bass.rms should add something");
    // Seek backwards on the same runtime (no rebuild), then a fresh one
    // that jumps straight in (what the app does on a seek).
    let mut jumped = runtime(&yaml);
    x_at(&mut jumped, 11.0);
    for &(t, x) in &on_the_way {
        assert_eq!(x_at(&mut played, t), x, "back to t = {t}");
        assert_eq!(x_at(&mut jumped, t), x, "fresh at t = {t}");
    }
}

#[test]
fn counts_from_birth_inside_a_template() {
    // Each instance adds 1 per second from its own spawn: x = its age_s.
    let yaml = "spawners:
  - id: grow
    on: bass
    make: sink
    life: 2s
    template:
      pos: [{ accumulate: 1 }, 0, 0]
      strength: { from: age_s }
";
    let mut rt = runtime(yaml);
    let s = at(&mut rt, 5.3);
    assert!(!s.sinks.is_empty());
    for k in &s.sinks {
        assert!((k.pos.x - k.strength).abs() < 2e-3, "x {} vs age {}", k.pos.x, k.strength);
    }
}

#[test]
fn inputs_it_cannot_precompute_are_errors() {
    let yaml = "signals:\n  e: { from: bass.rms }\n".to_string() + &scene("{ accumulate: { from: e } }");
    let (s, _) = parse_scene(&yaml, "scene.yaml").unwrap();
    let e = SceneRuntime::new(s, &fixture()).err().unwrap().to_string();
    assert!(e.contains("accumulate can't use \"e\""), "{e}");
    let e = parse_scene(&scene("{ accumulate: 1, decay: -1 }"), "scene.yaml").err().unwrap().to_string();
    assert!(e.contains("decay must be 0 or more"), "{e}");
}
