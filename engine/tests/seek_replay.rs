//! Seeking replays the song's history on the CPU (`replay.rs`): spawned
//! wells that swallowed each other before the seek time must not come back.
//! Against the synth fixture: bass events every 0.5 s from 0 to 11.5 s.

use std::path::Path;

use musixvid_engine::analysis::Analysis;
use musixvid_engine::frame::FrameBuilder;
use musixvid_engine::replay::{Checkpoints, CpuSim};
use musixvid_engine::scene_file::*;
use musixvid_engine::sim_clock::{SUBSTEP, grid_index};

fn fixture() -> Analysis {
    Analysis::load(Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/synth.analysis"))).unwrap()
}

/// Wells packed close together that pull on each other and swallow on
/// touch; a smoother on the strength so operator state matters too.
const SCENE: &str = "spawners:
  - id: wells
    on: bass
    max: 8
    life: 6s
    swallow: 0.5
    make: sink
    template:
      pos: [{ from: seed, range: [-0.4, 0.4] }, { from: seed, range: [-0.2, 0.2] }, 0]
      strength: { from: age_s, scale: 0.5, offset: 0.5, smooth: 0.3 }
      attract: 0.3
      merge: true
      body: { size: 0.15 }
";

const ASPECT: f32 = 1.0;

fn runtime(analysis: &Analysis) -> SceneRuntime {
    let (scene, _) = parse_scene(SCENE, "scene.yaml").unwrap_or_else(|e| panic!("{e}"));
    SceneRuntime::new(scene, analysis).unwrap_or_else(|e| panic!("{e}"))
}

/// What we compare: every live well's key, position and strength.
fn wells(state: &SceneState) -> Vec<(String, [f32; 3], f32)> {
    state.sinks.iter().map(|s| (s.key.clone(), s.pos.to_array(), s.strength)).collect()
}

#[test]
fn seek_matches_playing_straight_through() {
    let analysis = fixture();
    let to = grid_index(11.0);

    // Reference: play from 0 to 11 s step by step, the way offline
    // rendering does, counting the merges on the way.
    let mut rt = runtime(&analysis);
    let mut frames = FrameBuilder::default();
    let mut merges = 0;
    let mut straight = None;
    for n in 1..=to {
        let ctx = frames.build(&analysis, n as f64 * SUBSTEP, SUBSTEP as f32, true);
        let state = rt.evaluate(&ctx, ASPECT);
        merges += state.merges.len();
        straight = Some(state);
    }
    let straight = wells(&straight.unwrap());
    assert!(merges > 0, "the test scene should make wells swallow each other");

    // The old seek (a new runtime evaluated straight at 11 s) gets it
    // wrong: swallowed wells come back and nobody has drifted.
    let mut cold = runtime(&analysis);
    let state = cold.evaluate(&FrameBuilder::default().build(&analysis, to as f64 * SUBSTEP, SUBSTEP as f32, true), ASPECT);
    assert_ne!(wells(&state), straight);

    // Seek: a runtime that played to 4 s (its smoothers are warm), then
    // jumps to 11 s the way the app does: a fresh copy replayed up to there.
    let mut played = CpuSim::fresh(&runtime(&analysis), &analysis).unwrap();
    played.run_to(&analysis, grid_index(4.0), ASPECT, None);
    let mut checkpoints = Checkpoints::default();
    let mut seek = CpuSim::fresh(&played.runtime, &analysis).unwrap();
    let (_, state) = seek.run_to(&analysis, to, ASPECT, Some(&mut checkpoints)).unwrap();
    assert_eq!(wells(&state), straight);

    // Seek again, now from the checkpoint at 10 s.
    let mut again = checkpoints.before(to).expect("a checkpoint at 10 s");
    assert_eq!(again.step, grid_index(10.0));
    let (_, state) = again.run_to(&analysis, to, ASPECT, None).unwrap();
    assert_eq!(wells(&state), straight);
}
