//! Command line entry point.
//!
//! ```text
//! cargo run --release -- <bundle-dir> [--audio <file>] [--preset 0-3] [--fullscreen] [--paused] [--deterministic] [--bench <secs>]
//!     [--size WxH | --portrait] [--scene <dir|file>]
//! cargo run --release -- <bundle-dir> --snapshot 30,1:45,end-10 [--out <dir>] [--size WxH] [--preset 0-3] [--scene <dir|file>]
//! ```
//!
//! `--snapshot` renders those song times to PNGs (no window, no audio) and
//! exits; `--out` defaults to `snapshots`, `--size` to 1920x1080 and
//! `--preset` to 2 (High).
//!
//! `--scene` defaults to the repository's `scenes/default`.

use std::path::PathBuf;

use anyhow::{Result, bail};
use musixvid_engine::app::{App, Options, default_scene_dir};
use musixvid_engine::quality::PRESETS;
use musixvid_engine::snapshot::{self, SnapshotOptions};
use winit::event_loop::EventLoop;

const USAGE: &str = "usage: musixvid-engine <bundle-dir> [--audio <file>] [--preset 0-3] [--fullscreen] [--paused] [--deterministic] [--bench <secs-per-preset>] [--size WxH | --portrait] [--scene <dir|file>] [--snapshot <t,t,..> [--out <dir>]]";

enum Mode {
    Live(Options),
    Snapshot(SnapshotOptions),
}

fn parse_args() -> Result<Mode> {
    let mut args = std::env::args().skip(1);
    let mut bundle = None;
    let mut audio = None;
    let mut preset = None;
    let mut snapshot_times = None;
    let mut out = None;
    let mut bench_secs = None;
    let mut fullscreen = false;
    let mut paused = false;
    let mut deterministic = false;
    let mut output_size = None;
    let mut scene = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--audio" => audio = args.next().map(PathBuf::from),
            "--preset" => {
                let p = args.next().and_then(|v| v.parse().ok()).unwrap_or(99);
                if p >= PRESETS.len() {
                    bail!("--preset must be 0..{}\n{USAGE}", PRESETS.len() - 1);
                }
                preset = Some(p);
            }
            "--snapshot" => match args.next() {
                Some(list) => snapshot_times = Some(list.split(',').map(str::to_string).collect::<Vec<_>>()),
                None => bail!("--snapshot wants song times, e.g. 30,1:45,end-10\n{USAGE}"),
            },
            "--out" => match args.next() {
                Some(path) => out = Some(PathBuf::from(path)),
                None => bail!("--out wants a directory\n{USAGE}"),
            },
            "--bench" => bench_secs = Some(args.next().and_then(|v| v.parse().ok()).unwrap_or(5.0)),
            "--fullscreen" => fullscreen = true,
            "--paused" => paused = true,
            "--deterministic" => deterministic = true,
            "--size" => {
                let value = args.next().unwrap_or_default();
                let Some(size) = parse_size(&value) else { bail!("--size wants WxH, e.g. 1080x1920\n{USAGE}") };
                output_size = Some(size);
            }
            // Vertical video (phones): 9:16.
            "--portrait" => output_size = Some((1080, 1920)),
            "--scene" => match args.next() {
                Some(path) => scene = Some(PathBuf::from(path)),
                None => bail!("--scene wants a scene directory or file\n{USAGE}"),
            },
            "-h" | "--help" => bail!("{USAGE}"),
            _ if bundle.is_none() => bundle = Some(PathBuf::from(arg)),
            _ => bail!("unexpected argument '{arg}'\n{USAGE}"),
        }
    }
    let Some(bundle) = bundle else { bail!("{USAGE}") };
    let scene = scene.unwrap_or_else(default_scene_dir);
    if let Some(times) = snapshot_times {
        return Ok(Mode::Snapshot(SnapshotOptions {
            bundle,
            scene,
            times,
            out: out.unwrap_or_else(|| PathBuf::from("snapshots")),
            size: output_size.unwrap_or((1920, 1080)),
            preset: preset.unwrap_or(2),
        }));
    }
    if out.is_some() {
        bail!("--out only goes with --snapshot\n{USAGE}");
    }
    let preset = preset.unwrap_or(0);
    Ok(Mode::Live(Options { bundle, audio, preset, bench_secs, fullscreen, paused, deterministic, output_size, scene }))
}

/// "1080x1920" -> Some((1080, 1920)).
fn parse_size(text: &str) -> Option<(u32, u32)> {
    let (w, h) = text.split_once('x')?;
    let (w, h) = (w.trim().parse().ok()?, h.trim().parse().ok()?);
    (w >= 16 && h >= 16).then_some((w, h))
}

fn main() -> Result<()> {
    let options = match parse_args()? {
        Mode::Snapshot(options) => return snapshot::run(&options),
        Mode::Live(options) => options,
    };
    let event_loop = EventLoop::new()?;
    let mut app = App::new(options);
    event_loop.run_app(&mut app)?;
    match app.error {
        Some(e) => Err(e),
        None => Ok(()),
    }
}
