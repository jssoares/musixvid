//! The `steps:` source, against the synth fixture: bass events every 0.5 s
//! from 0 to 11.5 s, strength 0.6, except 0.9 from 4.0 to 7.5 s.

use std::path::Path;

use musixvid_engine::analysis::Analysis;
use musixvid_engine::cards::{StepsCard, read_steps, steps_summary, steps_value};
use musixvid_engine::frame::FrameContext;
use musixvid_engine::inspector_words::summary;
use musixvid_engine::scene_file::*;

fn fixture() -> Analysis {
    Analysis::load(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/synth.analysis"))).unwrap()
}

/// One sink whose x is the steps value under test.
fn scene(steps: &str) -> String {
    format!("sinks:\n  - id: s\n    pos: [{steps}, 0]\n")
}

fn runtime(yaml: &str) -> SceneRuntime {
    let (scene, _) = parse_scene(yaml, "scene.yaml").unwrap_or_else(|e| panic!("{e}"));
    SceneRuntime::new(scene, &fixture()).unwrap_or_else(|e| panic!("{e}"))
}

fn x_at(rt: &mut SceneRuntime, t: f64) -> f32 {
    rt.evaluate(&FrameContext { t, dt: 1.0 / 60.0, playing: true, ..Default::default() }, 1.0).sinks[0].pos.x
}

#[test]
fn counts_strong_events_every_nth() {
    // Only the 0.9 hits (4.0 .. 7.5, eight of them) count; move on every 2nd.
    let mut rt = runtime(&scene("{ steps: [0, 1, 2, 3], on: bass, threshold: 0.8, every: 2 }"));
    for (t, want) in [(3.9, 0.0), (4.1, 0.0), (4.6, 1.0), (5.6, 2.0), (6.6, 3.0), (7.6, 0.0), (11.0, 0.0)] {
        assert_eq!(x_at(&mut rt, t), want, "t = {t}");
    }
}

#[test]
fn glides_from_the_last_step() {
    let mut rt = runtime(&scene("{ steps: [0, 1], on: bass, threshold: 0.8, glide: 0.4 }"));
    assert_eq!(x_at(&mut rt, 3.9), 0.0);
    // Halfway through the glide after the 4.0 hit: smoothstep(0.5) = 0.5.
    assert!((x_at(&mut rt, 4.2) - 0.5).abs() < 1e-4);
    assert!((x_at(&mut rt, 4.45) - 1.0).abs() < 1e-4);
}

#[test]
fn seeking_gives_the_same_value() {
    let yaml = scene("{ steps: [-0.8, 0, 0.8, 0], on: bass, threshold: 0.5, glide: 0.3, scale: 2 }");
    let mut played = runtime(&yaml);
    let mut t = 0.0;
    while t < 9.0 {
        x_at(&mut played, t);
        t += 1.0 / 60.0;
    }
    let mut jumped = runtime(&yaml);
    x_at(&mut jumped, 11.0);
    for probe in [6.1, 2.05, 9.0] {
        assert_eq!(x_at(&mut played, probe), x_at(&mut jumped, probe), "t = {probe}");
    }
}

#[test]
fn beats_bars_and_sections_parse_and_run() {
    for on in ["beat", "bar", "section"] {
        let mut rt = runtime(&scene(&format!("{{ steps: [0, 1], on: {on} }}")));
        let x = x_at(&mut rt, 5.0);
        assert!(x == 0.0 || x == 1.0);
    }
}

#[test]
fn bad_steps_are_errors() {
    let e = parse_scene(&scene("{ steps: [], on: bass }"), "scene.yaml").err().unwrap().to_string();
    assert!(e.contains("scene.yaml:3") && e.contains("at least one value"), "{e}");
    let e = parse_scene(&scene("{ steps: [0, 1] }"), "scene.yaml").err().unwrap().to_string();
    assert!(e.contains("needs `on`"), "{e}");
    let (s, _) = parse_scene(&scene("{ steps: [0, 1], on: tuba }"), "scene.yaml").unwrap();
    let e = SceneRuntime::new(s, &fixture()).err().unwrap().to_string();
    assert!(e.contains("unknown voice \"tuba\""), "{e}");
}

#[test]
fn card_steps_build_read_and_summarise() {
    let st = StepsCard { values: vec![-0.8, 0.0, 0.8, 0.0], on: SpawnOn::Voice("bass".into()), threshold: 0.6, every: 1, glide: 0.25 };
    let v = steps_value(&st);
    assert_eq!(read_steps(&v), Some(st.clone()));
    assert_eq!(steps_summary(&st), "steps −0.8 → 0 → 0.8 → 0 · on strong bass hits · glide 0.25 s");
    assert_eq!(summary(&v), steps_summary(&st));
    // Not a card binding once an operator is added.
    let mut other = v.clone();
    other.ops.push(Op::Invert);
    other.state.push(Default::default());
    assert_eq!(read_steps(&other), None);
}

#[test]
fn saves_in_place_and_reloads() {
    let text = scene("{ steps: [0, 1], on: bass }");
    let (mut sc, _) = parse_scene(&text, "scene.yaml").unwrap();
    let st = StepsCard { values: vec![-0.5, 0.5, 0.0], on: SpawnOn::Bar, threshold: 0.0, every: 2, glide: 0.3 };
    let path = with_value(&mut sc, "sinks[s].pos.x", |v| {
        *v = Value { path: v.path.clone(), line: v.line, ..steps_value(&st) };
        v.path.clone()
    })
    .expect("path");
    let (out, skipped) = save_edits(&text, &sc, [EditOrigin { yaml_path: path.clone(), line: 0 }].iter()).unwrap();
    assert!(skipped.is_empty(), "{skipped:?}");
    assert!(out.contains("steps: [-0.5, 0.5, 0]"), "{out}");
    let (mut again, _) = parse_scene(&out, "scene.yaml").unwrap();
    let back = with_value(&mut again, "sinks[s].pos.x", |v| read_steps(v)).unwrap_or_else(|| panic!("{path}\n{out}"));
    assert_eq!(back, Some(st));
}
