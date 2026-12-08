//! Command line entry point.
//!
//! ```text
//! cargo run --release -- [<bundle-dir> | <audio-file> [<file.mid>]] [--audio <file>] [--preset 0-3] [--fullscreen] [--paused] [--deterministic] [--bench <secs>]
//!     [--size WxH | --portrait] [--scene <dir|file>]
//! cargo run --release -- <bundle-dir> --snapshot 30,1:45,end-10 [--out <dir>] [--size WxH] [--preset 0-3] [--scene <dir|file>]
//! cargo run --release -- <bundle-dir> --video <file.mp4> [--fps 60] [--audio <file>] [--size WxH] [--preset 0-3] [--scene <dir|file>]
//! ```
//!
//! `--snapshot` renders those song times to PNGs, `--video` the whole song
//! to a video with its audio (needs ffmpeg); both with no window, and exit.
//! `--out` defaults to `snapshots`, `--size` to 1920x1080, `--preset` to 2
//! (High), `--fps` to 60.
//!
//! `--scene` defaults to the repository's `scenes/default`.
//!
//! The live window needs no track: without one it shows the scene and waits
//! for an audio file to be dropped on it (or opened with "Open track…"). An
//! audio file given here is opened the same way: analysed in the background,
//! or straight away if it was analysed before.

use std::path::PathBuf;

use anyhow::{Result, bail};
use musixvid_engine::app::{App, Options, default_scene_dir};
use musixvid_engine::quality::PRESETS;
use musixvid_engine::snapshot::{self, Output, RenderOptions};
use winit::event_loop::EventLoop;

const USAGE: &str = "usage: musixvid-engine [<bundle-dir> | <audio-file> [<file.mid>]] [--audio <file>] [--preset 0-3] [--fullscreen] [--paused] [--deterministic] [--bench <secs-per-preset>] [--size WxH | --portrait] [--scene <dir|file>] [--snapshot <t,t,..> [--out <dir>] | --video <file.mp4> [--fps N]]";

enum Mode {
    Live(Options),
    Offline(RenderOptions),
}

fn parse_args() -> Result<Mode> {
    let mut args = std::env::args().skip(1);
    // Bundle folders and audio/MIDI files, in any order.
    let mut inputs: Vec<PathBuf> = Vec::new();
    let mut audio = None;
    let mut preset = None;
    let mut snapshot_times = None;
    let mut out = None;
    let mut video = None;
    let mut fps = None;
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
            "--video" => match args.next() {
                Some(path) => video = Some(PathBuf::from(path)),
                None => bail!("--video wants an output file, e.g. odin.mp4\n{USAGE}"),
            },
            "--fps" => fps = Some(args.next().and_then(|v| v.parse().ok()).unwrap_or(0)),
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
            _ if arg.starts_with("--") => bail!("unknown option '{arg}'\n{USAGE}"),
            _ => inputs.push(PathBuf::from(arg)),
        }
    }
    // A folder is a bundle; files are tracks to open (audio, maybe a .mid).
    let (mut bundles, open): (Vec<PathBuf>, Vec<PathBuf>) = inputs.into_iter().partition(|p| p.is_dir());
    if bundles.len() > 1 || (!bundles.is_empty() && !open.is_empty()) {
        bail!("give one bundle folder or one audio file, not several\n{USAGE}");
    }
    let bundle = bundles.pop();
    let scene = scene.unwrap_or_else(default_scene_dir);
    let output = match (snapshot_times, video) {
        (Some(_), Some(_)) => bail!("--snapshot or --video, not both\n{USAGE}"),
        (Some(times), None) => Some(Output::Snapshots { times, out: out.take().unwrap_or_else(|| PathBuf::from("snapshots")) }),
        (None, Some(file)) => Some(Output::Video { out: file, fps: fps.take().unwrap_or(60) }),
        (None, None) => None,
    };
    if out.is_some() || fps.is_some() {
        bail!("--out goes with --snapshot, --fps with --video\n{USAGE}");
    }
    if let Some(output) = output {
        let Some(bundle) = bundle else {
            bail!("--snapshot and --video need an analysis bundle folder (open the track in the window first to make one)\n{USAGE}")
        };
        return Ok(Mode::Offline(RenderOptions {
            bundle,
            scene,
            audio,
            size: output_size.unwrap_or((1920, 1080)),
            preset: preset.unwrap_or(2),
            output,
        }));
    }
    let preset = preset.unwrap_or(0);
    Ok(Mode::Live(Options { bundle, open, audio, preset, bench_secs, fullscreen, paused, deterministic, output_size, scene }))
}

/// "1080x1920" -> Some((1080, 1920)).
fn parse_size(text: &str) -> Option<(u32, u32)> {
    let (w, h) = text.split_once('x')?;
    let (w, h) = (w.trim().parse().ok()?, h.trim().parse().ok()?);
    (w >= 16 && h >= 16).then_some((w, h))
}

/// Builds the window system's event loop.
///
/// On Linux we prefer X11 (on Wayland desktops that means XWayland) because
/// winit 0.30 doesn't deliver dropped files on native Wayland, and dropping a
/// track on the window is how musicians open one. Set MUSIXVID_WAYLAND=1 to
/// use native Wayland anyway (dropping then won't work; "Open track…" still does).
fn make_event_loop() -> Result<EventLoop<()>> {
    #[cfg(target_os = "linux")]
    {
        use winit::platform::x11::EventLoopBuilderExtX11;
        let want_wayland = std::env::var_os("MUSIXVID_WAYLAND").is_some_and(|v| v != "0");
        let has_x11 = std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());
        if has_x11 && !want_wayland {
            return Ok(EventLoop::builder().with_x11().build()?);
        }
    }
    Ok(EventLoop::new()?)
}

fn main() -> Result<()> {
    let options = match parse_args()? {
        Mode::Offline(options) => return snapshot::run(&options),
        Mode::Live(options) => options,
    };
    let event_loop = make_event_loop()?;
    let mut app = App::new(options);
    event_loop.run_app(&mut app)?;
    match app.error {
        Some(e) => Err(e),
        None => Ok(()),
    }
}
