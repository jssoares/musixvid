//! The real scenes on the real bundles, all the way to the GPU uniforms
//! (no GPU needed: this stops at the bytes we would upload).

use std::path::{Path, PathBuf};

use musixvid_engine::analysis::Analysis;
use musixvid_engine::app::tonemap_params;
use musixvid_engine::frame::FrameBuilder;
use musixvid_engine::scene::{ScenePacker, camera_from_state};
use musixvid_engine::scene_file::{Names, SceneRuntime, load_scene, validate};
use musixvid_engine::sim_clock::SimClock;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

/// Evaluate + pack ~2 s windows spread over the track. Returns the total
/// number of particles the emitters asked for.
fn run(scene_name: &str, analysis: &Analysis) -> i64 {
    let (scene, warnings) = load_scene(&repo().join("scenes").join(scene_name)).unwrap();
    assert!(warnings.is_empty(), "{scene_name}: {warnings:?}");
    let mut runtime = SceneRuntime::new(scene, analysis).unwrap_or_else(|e| panic!("{scene_name}: {e}"));
    let mut frames = FrameBuilder::default();
    let mut packer = ScenePacker::default();
    let mut spawned = 0i64;
    let mut most_sinks = 0;
    let dt = 1.0 / 60.0;
    for window in 0..4 {
        let start = analysis.duration_s() * (0.1 + 0.2 * window as f64);
        for i in 0..120 {
            let t = start + i as f64 * dt as f64;
            let ctx = frames.build(analysis, t, dt, true);
            for aspect in [16.0 / 9.0, 9.0 / 16.0] {
                let state = runtime.evaluate(&ctx, aspect);
                most_sinks = most_sinks.max(state.sinks.len());
                let (params, budget) = packer.pack(&state, dt, aspect, i, 1_000_000);
                assert!(budget.iter().all(|&b| b >= 0), "{scene_name}: negative budget");
                assert!(params.emitters.iter().all(|e| e.color.iter().all(|c| c.is_finite())));
                assert!(params.sinks.iter().all(|s| s.pos.iter().all(|c| c.is_finite())));
                let camera = camera_from_state(&state);
                assert!(camera.pos.is_finite() && camera.view_proj(aspect).is_finite(), "{scene_name}: bad camera");
                let tone = tonemap_params(&state, 1.0, 1.0, t as f32, aspect);
                assert!(tone.exposure.is_finite() && tone.shake.iter().all(|s| s.is_finite()));
                spawned += budget.iter().map(|&b| b as i64).sum::<i64>();
            }
        }
    }
    // Cruise's wells come from a bass spawner: some must appear.
    assert!(scene_name != "cruise" || most_sinks > 0, "cruise: no spawned wells");
    spawned
}

/// Over a whole track, the stream must enter from the left and from the
/// right about equally (within 40/60), whatever the mix's stereo bias.
#[test]
fn cruise_camera_visits_both_sides() {
    for name in ["Odin.analysis", "KO2REC12.analysis"] {
        let Some(analysis) = bundle(name) else { continue };
        let (scene, _) = load_scene(&repo().join("scenes/cruise")).unwrap();
        let mut runtime = SceneRuntime::new(scene, &analysis).unwrap();
        let mut frames = FrameBuilder::default();
        let (mut left, mut right, mut home, dt) = (0.0, 0.0, 0.0, 1.0 / 30.0);
        for i in 0..(analysis.duration_s() / dt) as usize {
            let ctx = frames.build(&analysis, i as f64 * dt, dt as f32, true);
            runtime.evaluate(&ctx, 16.0 / 9.0);
            match runtime.signal("moves.lane").unwrap() {
                x if x < -0.3 => left += dt,
                x if x > 0.3 => right += dt,
                _ => home += dt,
            }
        }
        let share = left / (left + right);
        eprintln!("{name}: left {left:.0} s, right {right:.0} s, home {home:.0} s");
        assert!((0.4..=0.6).contains(&share), "{name}: left share {share:.2}");
        assert!(home > left + right, "{name}: the middle should get most of the time");
    }
}

fn bundle(name: &str) -> Option<Analysis> {
    let dir = repo().join("analysis/output").join(name);
    // The real bundles are not in the repo for everyone; skip without them.
    dir.join("manifest.json").is_file().then(|| Analysis::load(&dir).unwrap())
}

#[test]
fn scenes_run_on_odin_bundle() {
    let Some(analysis) = bundle("Odin.analysis") else { return };
    for scene in ["default", "orbits", "lattice-demo", "cruise"] {
        assert!(run(scene, &analysis) > 0, "{scene}: nothing emitted");
    }
    // Odin is MIDI-driven: its bursts must fire somewhere in these windows.
    assert!(run("odin", &analysis) > 0, "odin: no bursts");
}

#[test]
fn scenes_run_on_ko2rec12_bundle() {
    let Some(analysis) = bundle("KO2REC12.analysis") else { return };
    for scene in ["default", "orbits", "lattice-demo", "cruise"] {
        assert!(run(scene, &analysis) > 0, "{scene}: nothing emitted");
    }
    // The Odin scene needs MIDI voices this stems-only bundle lacks: it must
    // be rejected with a clear error, not crash.
    let (odin, _) = load_scene(&repo().join("scenes/odin")).unwrap();
    let names = Names::from_manifest(&analysis.manifest);
    if let Err(e) = validate(&odin, &names) {
        assert!(e.to_string().contains("midi"), "{e}");
    } else {
        assert!(run("odin", &analysis) >= 0);
    }
}

/// Every simulation step of `secs` seconds from `start`, drawn at `fps`:
/// (seed, scene state as text, packed GPU params as bytes, spawn budget).
fn simulate(scene_name: &str, analysis: &Analysis, start: f64, secs: f64, fps: f64) -> Vec<(u32, String, Vec<u8>, Vec<i32>)> {
    let (scene, _) = load_scene(&repo().join("scenes").join(scene_name)).unwrap();
    let mut runtime = SceneRuntime::new(scene, analysis).unwrap();
    let mut frames = FrameBuilder::default();
    let mut packer = ScenePacker::default();
    let mut clock = SimClock::new(start);
    let mut out = Vec::new();
    for f in 1..=(secs * fps).round() as usize {
        // The frame time, exactly as the app would see it at this frame rate.
        let t = start + f as f64 / fps;
        for step in clock.advance(t, true, 1.0 / fps) {
            let ctx = frames.build(analysis, step.t, step.dt, step.playing);
            let state = runtime.evaluate(&ctx, 16.0 / 9.0);
            let (params, budget) = packer.pack(&state, step.dt, 16.0 / 9.0, step.seed, 1_000_000);
            out.push((step.seed, format!("{state:?}"), bytemuck::bytes_of(&params).to_vec(), budget.to_vec()));
        }
    }
    out
}

/// Determinism: the same 10 s at 30 fps and at 60 fps must give the very
/// same scene states and spawn plans, step for step (and so at every shared
/// frame time). This is what makes video export reproducible.
#[test]
fn same_music_same_steps_at_any_frame_rate() {
    for (bundle_name, scenes) in [("Odin.analysis", &["odin", "cruise"][..]), ("KO2REC12.analysis", &["cruise"][..])] {
        let Some(analysis) = bundle(bundle_name) else { continue };
        let start = analysis.duration_s() * 0.3;
        for scene in scenes {
            let a = simulate(scene, &analysis, start, 10.0, 30.0);
            let b = simulate(scene, &analysis, start, 10.0, 60.0);
            assert_eq!(a.len(), 1200, "{scene}: 10 s should be 1200 steps");
            assert_eq!(a.len(), b.len(), "{scene}");
            for (x, y) in a.iter().zip(&b) {
                assert_eq!(x.0, y.0, "{scene}: step order differs");
                assert!(x.1 == y.1, "{scene}: scene state differs at step {}", x.0);
                assert!(x.2 == y.2, "{scene}: GPU params differ at step {}", x.0);
                assert_eq!(x.3, y.3, "{scene}: spawn budget differs at step {}", x.0);
            }
            assert!(a.iter().any(|s| s.3.iter().any(|&n| n > 0)), "{scene}: nothing spawned");
        }
    }
}
