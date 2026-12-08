//! Live-edit tests: changing the scene model by path, through the runtime,
//! without losing operator state.

use std::path::Path;

use musixvid_engine::analysis::Analysis;
use musixvid_engine::frame::FrameContext;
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

const SCENE: &str = "signals:
  sm: { from: time, smooth: 1.0 }
emitters:
  - id: bass
    rate: 10
    size: { from: time, range: [0, 10] }
render:
  exposure: 1.5
";

#[test]
fn set_constant_by_path() {
    let mut rt = runtime(SCENE);
    rt.edit(|s| set_number(s, "emitters[bass].rate", 20.0).unwrap()).unwrap();
    let st = rt.evaluate(&frame(0.5, 0.0), 1.0);
    assert!(close(st.emitters[0].rate, 20.0));
}

#[test]
fn set_operator_argument_by_path() {
    let mut rt = runtime(SCENE);
    rt.edit(|s| set_number(s, "emitters[bass].size.range[1]", 100.0).unwrap()).unwrap();
    let st = rt.evaluate(&frame(0.5, 0.0), 1.0);
    assert!(close(st.emitters[0].size, 50.0), "{}", st.emitters[0].size);
    assert!(close(rt.scene().emitters[0].size.last, 50.0));
}

#[test]
fn bad_paths_are_errors() {
    let (mut scene, _) = parse_scene(SCENE, "scene.yaml").unwrap();
    assert!(set_number(&mut scene, "emitters[nope].rate", 1.0).is_err());
    // A binding has no constant to set...
    assert!(set_number(&mut scene, "emitters[bass].size", 1.0).is_err());
    // ...and a constant has no operators.
    assert!(set_number(&mut scene, "emitters[bass].rate.range[0]", 1.0).is_err());
}

#[test]
fn switch_constant_and_binding() {
    let mut rt = runtime(SCENE);
    // Constant -> binding keeps the number via `range: [c, c]`.
    rt.edit(|s| with_value(s, "render.exposure", |v| to_binding(v, "mix.rms")).unwrap()).unwrap();
    let v = &rt.scene().render.exposure;
    assert_eq!(v.source, Source::Signal("mix.rms".into()));
    assert_eq!(v.ops, vec![Op::Range(1.5, 1.5)]);
    assert_eq!(v.state.len(), 1);
    let st = rt.evaluate(&frame(1.0, 0.0), 1.0);
    assert!(close(st.render.exposure, 1.5));

    // Binding -> constant freezes the last evaluated number.
    rt.evaluate(&frame(0.25, 0.0), 1.0);
    rt.edit(|s| with_value(s, "emitters[bass].size", to_constant).unwrap()).unwrap();
    assert_eq!(rt.scene().emitters[0].size.source, Source::Const(2.5));
    assert!(rt.scene().emitters[0].size.ops.is_empty());
    let st = rt.evaluate(&frame(0.9, 0.0), 1.0);
    assert!(close(st.emitters[0].size, 2.5));
}

#[test]
fn invalid_edit_is_rejected() {
    let mut rt = runtime(SCENE);
    let before = rt.scene().clone();
    let err = rt
        .edit(|s| with_value(s, "render.exposure", |v| to_binding(v, "no.such.signal")).unwrap())
        .unwrap_err();
    assert!(err.to_string().contains("no.such.signal"), "{err}");
    assert_eq!(rt.scene(), &before);
    // A cycle between scene signals is refused too.
    let err = rt.edit(|s| with_value(s, "signals.sm", |v| v.source = Source::Signal("sm".into())).unwrap());
    assert!(err.is_err());
    assert_eq!(rt.scene(), &before);
}

#[test]
fn edits_keep_operator_state() {
    // Two identical runtimes; one gets edited mid-run.
    let mut a = runtime(SCENE);
    let mut b = runtime(SCENE);
    for t in [0.0, 0.1, 0.2] {
        a.evaluate(&frame(t, 1.0), 1.0);
        b.evaluate(&frame(t, 1.0), 1.0);
    }
    // An unrelated edit, and a change to the smoother's own time constant.
    a.edit(|s| set_number(s, "render.exposure", 3.0).unwrap()).unwrap();
    a.edit(|s| set_number(s, "signals.sm.smooth", 1.0).unwrap()).unwrap();
    let sa = a.evaluate(&frame(0.3, 1.0), 1.0);
    let sb = b.evaluate(&frame(0.3, 1.0), 1.0);
    // A reset smoother would restart from 0.3 (its first input).
    assert!(close(signal(&sa, "sm"), signal(&sb, "sm")));
    assert!(signal(&sa, "sm") < 0.25);
    assert!(close(sa.render.exposure, 3.0));
}

#[test]
fn every_value_has_a_unique_path() {
    let (mut scene, _) = parse_scene(SCENE, "scene.yaml").unwrap();
    let mut paths = Vec::new();
    for_each_value(&mut scene, &mut |p, v| paths.push((p.to_string(), v.path.clone())));
    let n = paths.len();
    paths.sort();
    paths.dedup_by(|x, y| x.0 == y.0);
    assert_eq!(paths.len(), n);
    // Id-based inspector path next to the parser's index path (for save-back).
    assert!(paths.contains(&("emitters[bass].rate".to_string(), "emitters[0].rate".to_string())));
}

#[test]
fn lattice_values_are_editable_by_path() {
    let (mut scene, _) = parse_scene("lattice: { wave: { speed: 2 } }\n", "scene.yaml").unwrap();
    set_number(&mut scene, "lattice.wave.speed", 4.0).unwrap();
    set_number(&mut scene, "lattice.pos.z", -1.0).unwrap();
    set_number(&mut scene, "lattice.wells", 0.5).unwrap();
    let l = scene.lattice.as_ref().unwrap();
    assert_eq!(l.wave_speed.source, Source::Const(4.0));
    assert_eq!(l.pos[2].source, Source::Const(-1.0));
    assert_eq!(l.wells.source, Source::Const(0.5));
}

#[test]
fn body_values_are_editable_by_path() {
    let (mut scene, _) = parse_scene("sinks:\n  - { id: well, body: { shape: blob } }\n", "scene.yaml").unwrap();
    set_number(&mut scene, "sinks[well].body.size", 0.3).unwrap();
    set_number(&mut scene, "sinks[well].body.color.intensity", 4.0).unwrap();
    set_number(&mut scene, "sinks[well].body.wobble_speed", 1.0).unwrap();
    let b = scene.sinks[0].body.as_ref().unwrap();
    assert_eq!(b.size.source, Source::Const(0.3));
    assert_eq!(b.color.intensity.source, Source::Const(4.0));
    assert_eq!(b.wobble_speed.source, Source::Const(1.0));
    // An entity without a body has no body paths.
    let (mut scene, _) = parse_scene("sinks:\n  - { id: well }\n", "scene.yaml").unwrap();
    assert!(set_number(&mut scene, "sinks[well].body.size", 0.3).is_err());
}
