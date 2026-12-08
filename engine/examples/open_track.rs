//! Get a track ready the way the window's "Open track" does, without a
//! window: reuse an earlier analysis of the same audio, or run the analysis
//! and print its progress. Prints the bundle folder at the end.
//!
//! ```text
//! cargo run --release --example open_track -- <audio-file> [<file.mid>] [--cancel-after <secs>]
//! ```
//!
//! `--cancel-after` presses Cancel after that many seconds (to try it out).

use std::path::PathBuf;
use std::time::{Duration, Instant};

use musixvid_engine::track::{Finished, TrackJob, TrackRequest, library_dir, stage_words};

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut cancel_after = None;
    if let Some(i) = args.iter().position(|a| a == "--cancel-after") {
        cancel_after = args.get(i + 1).and_then(|s| s.parse::<f32>().ok());
        args.drain(i..(i + 2).min(args.len()));
    }
    let files: Vec<PathBuf> = args.into_iter().map(PathBuf::from).collect();
    let request = TrackRequest::from_files(&files).unwrap_or_else(|e| {
        eprintln!("{e}\nusage: open_track <audio-file> [<file.mid>]");
        std::process::exit(2)
    });
    let started = Instant::now();
    let mut job = TrackJob::start(request, library_dir());
    let mut last = None;
    let finished = loop {
        if let Some(finished) = job.poll() {
            break finished;
        }
        if cancel_after.is_some_and(|secs| started.elapsed().as_secs_f32() > secs) && !job.cancelling() {
            println!("pressing Cancel");
            job.cancel();
        }
        let now = (job.progress.stage.clone(), job.progress.percent);
        if last.as_ref() != Some(&now) {
            println!("{:5.1}s  {:3}%  {}", started.elapsed().as_secs_f32(), now.1, stage_words(&now.0));
            last = Some(now);
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    match finished {
        Finished::Ready { bundle, reused } => {
            let how = if reused { "reused an earlier analysis" } else { "analysed" };
            println!("{how} in {:.1}s: {}", started.elapsed().as_secs_f32(), bundle.display());
        }
        Finished::Failed(e) => {
            eprintln!("failed: {e}");
            std::process::exit(1);
        }
        Finished::Cancelled => println!("cancelled"),
    }
}
