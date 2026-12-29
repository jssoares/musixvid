//! "Open track": turn a dropped audio file into an analysis bundle the
//! engine can load, without ever blocking the picture.
//!
//! Everything slow happens on a background thread (`TrackJob`):
//! 1. hash the file (a long WAV takes a second or two),
//! 2. look in the bundle folder for a bundle made from the same audio (the
//!    manifest stores the source's sha256), and reuse it if there is one,
//! 3. otherwise run `musixvid-analyze` as a separate program and read its
//!    `PROGRESS <stage> <percent>` lines to drive the on-screen progress bar.
//!
//! The render loop only calls `TrackJob::poll` once per frame.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use serde::Deserialize;
use sha2::{Digest, Sha256};

/// File endings we hand to the analysis (it decodes them all with ffmpeg).
pub const AUDIO_EXTENSIONS: &[&str] =
    &["wav", "wave", "bwf", "rf64", "aif", "aiff", "aifc", "flac", "m4a", "alac", "aac", "mp4", "mp3", "ogg", "oga", "opus", "wma"];

/// The formats in words, for messages and the "Drop a track here" screen.
pub const FORMATS_IN_WORDS: &str = "WAV, AIFF, FLAC, ALAC, M4A/AAC, MP3, Ogg, Opus or WMA";

/// After Cancel, how long the analysis gets to tidy up before it is stopped hard.
const CANCEL_GRACE: Duration = Duration::from_secs(5);

fn extension(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

pub fn is_audio_file(path: &Path) -> bool {
    AUDIO_EXTENSIONS.contains(&extension(path).as_str())
}

pub fn is_midi_file(path: &Path) -> bool {
    matches!(extension(path).as_str(), "mid" | "midi")
}

/// An already made bundle (a `<name>.analysis` folder) can be opened as is.
pub fn is_bundle_dir(path: &Path) -> bool {
    path.is_dir() && path.join("manifest.json").is_file()
}

/// Where new bundles go and where we look for old ones: `analysis/output/`
/// in the repository, the same default as `musixvid-analyze -o`.
pub fn library_dir() -> PathBuf {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("analysis").join("output");
    // Tidy "engine/../analysis" for messages; it may not exist yet.
    dir.canonicalize().unwrap_or(dir)
}

/// What to analyse: one audio file, maybe with a MIDI file of the same song.
#[derive(Debug, Clone, PartialEq)]
pub struct TrackRequest {
    pub audio: PathBuf,
    pub midi: Option<PathBuf>,
}

impl TrackRequest {
    /// Sort dropped files into a request. Several files may be dropped at
    /// once (an audio file and its .mid). Returns a plain-words error if
    /// there is no audio among them.
    pub fn from_files(files: &[PathBuf]) -> Result<TrackRequest, String> {
        let audio = files.iter().find(|f| is_audio_file(f));
        let midi = files.iter().find(|f| is_midi_file(f)).cloned();
        match audio {
            Some(audio) => Ok(TrackRequest { audio: audio.clone(), midi }),
            None if midi.is_some() => {
                Err("A MIDI file needs its audio: drop the audio file and the .mid file together.".into())
            }
            None => Err(format!("That doesn't look like an audio file. Try {FORMATS_IN_WORDS}.")),
        }
    }

    /// The file name, for the progress panel.
    pub fn name(&self) -> String {
        self.audio.file_name().map_or_else(|| self.audio.display().to_string(), |n| n.to_string_lossy().into_owned())
    }
}

/// sha256 of a file as lowercase hex, the same as the analysis writes into
/// `source.sha256`.
pub fn sha256_file(path: &Path) -> Result<String> {
    let mut file = std::fs::File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0u8; 1 << 20];
    loop {
        let n = file.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    Ok(hasher.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Just the parts of a manifest we need to recognise a bundle. Every field is
/// optional, so very old bundles (no hash) are simply never matched.
#[derive(Deserialize)]
struct BundleId {
    #[serde(default)]
    source: Option<HashOf>,
    #[serde(default)]
    midi: Option<HashOf>,
}

#[derive(Deserialize)]
struct HashOf {
    #[serde(default)]
    sha256: Option<String>,
}

/// A bundle in `library` made from audio with hash `audio_sha` (and from MIDI
/// with hash `midi_sha`, or from no MIDI at all), if there is one.
pub fn find_bundle(library: &Path, audio_sha: &str, midi_sha: Option<&str>) -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(library)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|e| e == "analysis"))
        .collect();
    dirs.sort(); // the same answer every time if two would match
    dirs.into_iter().find(|dir| {
        let Ok(text) = std::fs::read_to_string(dir.join("manifest.json")) else { return false };
        // A bundle this engine can't read (an older format version, or a
        // broken file) doesn't count: the track is analysed again instead.
        if crate::analysis::parse_manifest(&text).is_err() {
            return false;
        }
        let Ok(id) = serde_json::from_str::<BundleId>(&text) else { return false };
        let audio = id.source.and_then(|s| s.sha256);
        let midi = id.midi.and_then(|m| m.sha256);
        audio.as_deref() == Some(audio_sha) && midi.as_deref() == midi_sha
    })
}

/// One `PROGRESS <stage> <percent>` line from `musixvid-analyze`.
#[derive(Debug, Clone, PartialEq)]
pub struct Progress {
    pub stage: String,
    pub percent: u8,
}

pub fn parse_progress(line: &str) -> Option<Progress> {
    let mut words = line.split_whitespace();
    if words.next()? != "PROGRESS" {
        return None;
    }
    let stage = words.next()?.to_string();
    let percent: f32 = words.next()?.parse().ok()?;
    if words.next().is_some() {
        return None;
    }
    Some(Progress { stage, percent: percent.clamp(0.0, 100.0).round() as u8 })
}

/// The `BUNDLE <folder>` line the analysis prints when it has finished.
pub fn parse_bundle_line(line: &str) -> Option<PathBuf> {
    let path = line.strip_prefix("BUNDLE ")?.trim();
    (!path.is_empty()).then(|| PathBuf::from(path))
}

/// A stage name from the analysis, in words a musician would use.
pub fn stage_words(stage: &str) -> &'static str {
    match stage {
        "checking" => "Looking for an earlier analysis of this track",
        "starting" => "Starting the analysis",
        "decode" => "Reading the audio",
        "stems" => "Separating the instruments (the slowest step)",
        "load_stems" => "Loading the separated instruments",
        "features" => "Measuring loudness and brightness",
        "midi" => "Reading the MIDI file",
        "rhythm" => "Finding the beats and bars",
        "structure" => "Finding the song's sections",
        "events" => "Finding hits and notes",
        "write" => "Saving the analysis",
        "done" => "Done",
        _ => "Working",
    }
}

/// Turn the end of the analysis' error output into one sentence.
pub fn plain_error(tail: &[String]) -> String {
    let all = tail.join("\n");
    let last = tail.iter().rev().find(|l| !l.trim().is_empty()).map(|l| l.trim()).unwrap_or("");
    if all.contains("no audio stream") || all.contains("no audio (channels") {
        "There's no sound in this file that we can read. Is it really an audio file?".into()
    } else if all.contains("ffmpeg not found") || all.contains("ffprobe not found") {
        "ffmpeg is needed to read audio files and isn't installed (sudo apt install ffmpeg).".into()
    } else if all.contains("No space left on device") {
        "The disk is full, so the analysis couldn't be saved.".into()
    } else if all.contains("MemoryError") || all.contains("out of memory") {
        "The computer ran out of memory during the analysis. Try closing other programs.".into()
    } else if last.is_empty() {
        "The analysis stopped without saying why.".into()
    } else {
        // An error we don't know: show its last line, which usually says it.
        format!("The analysis stopped with an error: {last}")
    }
}

/// How the analysis program is started: `musixvid-analyze` if it is
/// installed on the PATH, otherwise through uv from the repository's
/// `analysis/` folder (how it is run during development).
pub fn analyser_command() -> Command {
    let on_path = std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|dir| dir.join("musixvid-analyze").is_file()));
    if on_path {
        Command::new("musixvid-analyze")
    } else {
        let project = Path::new(env!("CARGO_MANIFEST_DIR")).join("..").join("analysis");
        let mut cmd = Command::new("uv");
        cmd.arg("run").arg("--project").arg(project).arg("musixvid-analyze");
        cmd
    }
}

/// How a job ended.
#[derive(Debug, Clone, PartialEq)]
pub enum Finished {
    /// The bundle to load; `reused` when no analysis had to run.
    Ready { bundle: PathBuf, reused: bool },
    Failed(String),
    Cancelled,
}

/// What the worker thread tells the render loop.
enum Message {
    Progress(Progress),
    Finished(Finished),
}

/// One track being prepared in the background.
pub struct TrackJob {
    pub request: TrackRequest,
    /// The latest progress line (stage and rough percentage).
    pub progress: Progress,
    messages: Receiver<Message>,
    cancel: Arc<AtomicBool>,
    /// Process id of the running analysis (0 when none), so Cancel can stop it.
    pid: Arc<AtomicU32>,
    cancelled_at: Option<Instant>,
    finished: bool,
}

impl TrackJob {
    /// Start preparing `request`; new bundles go into `library`.
    pub fn start(request: TrackRequest, library: PathBuf) -> TrackJob {
        let (tx, messages) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let pid = Arc::new(AtomicU32::new(0));
        let worker = Worker { request: request.clone(), audio_sha: String::new(), midi_sha: None, library, tx, cancel: cancel.clone(), pid: pid.clone() };
        std::thread::spawn(move || worker.run());
        TrackJob {
            request,
            progress: Progress { stage: "checking".into(), percent: 0 },
            messages,
            cancel,
            pid,
            cancelled_at: None,
            finished: false,
        }
    }

    /// Call once per frame: takes in new progress, and returns the result
    /// once the job is over.
    pub fn poll(&mut self) -> Option<Finished> {
        while let Ok(message) = self.messages.try_recv() {
            match message {
                Message::Progress(p) => self.progress = p,
                Message::Finished(f) => {
                    self.finished = true;
                    return Some(f);
                }
            }
        }
        // Cancel asked politely; if the analysis hasn't stopped by now, stop it hard.
        if self.cancelled_at.is_some_and(|t| t.elapsed() > CANCEL_GRACE) {
            stop_process(self.pid.load(Ordering::SeqCst), true);
        }
        None
    }

    /// Stop the analysis. `poll` reports `Cancelled` once it has stopped.
    pub fn cancel(&mut self) {
        if self.cancelled_at.is_none() {
            self.cancel.store(true, Ordering::SeqCst);
            stop_process(self.pid.load(Ordering::SeqCst), false);
            self.cancelled_at = Some(Instant::now());
        }
    }

    pub fn cancelling(&self) -> bool {
        self.cancelled_at.is_some()
    }
}

impl Drop for TrackJob {
    /// Closing the engine mid-analysis: don't leave the analysis running.
    fn drop(&mut self) {
        if !self.finished {
            self.cancel.store(true, Ordering::SeqCst);
            stop_process(self.pid.load(Ordering::SeqCst), true);
        }
    }
}

/// Stop the analysis and everything it started (uv starts Python, which may
/// start more): they share one process group, see `spawn_analysis`.
/// `hard = false` sends Ctrl+C (SIGINT), which lets Python delete its temp
/// files; `hard = true` sends SIGKILL.
fn stop_process(pid: u32, hard: bool) {
    if pid == 0 {
        return;
    }
    #[cfg(unix)]
    {
        let signal = if hard { "-KILL" } else { "-INT" };
        // A minus before the id means "the whole group".
        let _ = Command::new("kill").args([signal, "--", &format!("-{pid}")]).stderr(Stdio::null()).status();
    }
    #[cfg(not(unix))]
    {
        let _ = hard;
        let _ = Command::new("taskkill").args(["/T", "/F", "/PID", &pid.to_string()]).status();
    }
}

/// The background half of a `TrackJob`.
struct Worker {
    request: TrackRequest,
    /// Filled in once the file has been hashed.
    audio_sha: String,
    /// The MIDI file's hash, if there is one (filled in with `audio_sha`).
    midi_sha: Option<String>,
    library: PathBuf,
    tx: Sender<Message>,
    cancel: Arc<AtomicBool>,
    pid: Arc<AtomicU32>,
}

impl Worker {
    fn run(mut self) {
        let result = self.prepare();
        let _ = self.tx.send(Message::Finished(result));
    }

    fn progress(&self, stage: &str, percent: u8) {
        let _ = self.tx.send(Message::Progress(Progress { stage: stage.into(), percent }));
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    fn prepare(&mut self) -> Finished {
        self.progress("checking", 0);
        let audio_sha = match sha256_file(&self.request.audio) {
            Ok(sha) => sha,
            Err(e) => return Finished::Failed(format!("Couldn't read the file: {e:#}")),
        };
        let midi_sha = match &self.request.midi {
            Some(midi) => match sha256_file(midi) {
                Ok(sha) => Some(sha),
                Err(e) => return Finished::Failed(format!("Couldn't read the MIDI file: {e:#}")),
            },
            None => None,
        };
        if self.cancelled() {
            return Finished::Cancelled;
        }
        if let Some(bundle) = find_bundle(&self.library, &audio_sha, midi_sha.as_deref()) {
            return Finished::Ready { bundle, reused: true };
        }
        self.audio_sha = audio_sha;
        self.midi_sha = midi_sha;
        self.progress("starting", 0);
        self.analyse()
    }

    /// Run `musixvid-analyze` and follow its output until it ends.
    fn analyse(&self) -> Finished {
        let mut child = match self.spawn_analysis() {
            Ok(child) => child,
            Err(e) => {
                return Finished::Failed(format!(
                    "Couldn't start the analysis program ({e}). Is uv installed, or musixvid-analyze on the PATH?"
                ));
            }
        };
        self.pid.store(child.id(), Ordering::SeqCst);
        // Cancel may have come while it was starting.
        if self.cancelled() {
            stop_process(child.id(), false);
        }

        // Read error output on its own thread: if nobody reads it, its pipe
        // fills up and the analysis would hang.
        let errors = Arc::new(Mutex::new(Vec::<String>::new()));
        let stderr_reader = child.stderr.take().map(|stderr| {
            let errors = errors.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                    // Progress bars redraw with '\r': keep the last version.
                    let line = line.rsplit('\r').next().unwrap_or("").to_string();
                    let mut errors = errors.lock().unwrap();
                    errors.push(line);
                    let excess = errors.len().saturating_sub(40);
                    errors.drain(..excess);
                }
            })
        });

        let mut bundle = None;
        if let Some(stdout) = child.stdout.take() {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if let Some(p) = parse_progress(&line) {
                    let _ = self.tx.send(Message::Progress(p));
                } else if let Some(path) = parse_bundle_line(&line) {
                    bundle = Some(path);
                }
            }
        }
        let status = child.wait();
        self.pid.store(0, Ordering::SeqCst);
        if let Some(reader) = stderr_reader {
            let _ = reader.join();
        }

        if self.cancelled() {
            return Finished::Cancelled;
        }
        match (status, bundle) {
            (Ok(s), Some(bundle)) if s.success() => Finished::Ready { bundle, reused: false },
            (Ok(s), Some(_)) => Finished::Failed(format!("The analysis finished but its result didn't pass the check ({s}).")),
            (Ok(_), None) => Finished::Failed(plain_error(&errors.lock().unwrap())),
            (Err(e), _) => Finished::Failed(format!("Lost track of the analysis program: {e}")),
        }
    }

    fn spawn_analysis(&self) -> std::io::Result<Child> {
        let mut cmd = analyser_command();
        cmd.arg(&self.request.audio).arg("-o").arg(&self.library);
        // Another song may already own this name (every project has a
        // "Master.wav"): give this one its own folder rather than replace it.
        let stem = self.request.audio.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        // The MIDI file is part of the name too: the same audio with a
        // different MIDI file (or none) is a different analysis.
        if self.library.join(format!("{stem}.analysis")).exists() {
            let midi = self.midi_sha.as_deref().map_or("nomidi", |m| &m[..8]);
            cmd.arg("--name").arg(format!("{stem}-{}-{midi}", &self.audio_sha[..8]));
        }
        if let Some(midi) = &self.request.midi {
            cmd.arg("--midi").arg(midi);
        }
        // Python buffers its output when it isn't a terminal; we want each
        // progress line the moment it is printed.
        cmd.env("PYTHONUNBUFFERED", "1").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        // Its own process group, so Cancel can stop uv, Python and anything
        // they started, all at once (see `stop_process`).
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        cmd.spawn()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_lines_are_parsed() {
        assert_eq!(parse_progress("PROGRESS stems 42"), Some(Progress { stage: "stems".into(), percent: 42 }));
        assert_eq!(parse_progress("PROGRESS load_stems 63.6"), Some(Progress { stage: "load_stems".into(), percent: 64 }));
        assert_eq!(parse_progress("PROGRESS done 140").map(|p| p.percent), Some(100));
        assert_eq!(parse_progress("[stems] ..."), None);
        assert_eq!(parse_progress("PROGRESS stems"), None);
        assert_eq!(parse_progress("PROGRESS stems lots"), None);
        assert_eq!(parse_progress("PROGRESS stems 4 extra"), None);
        assert_eq!(parse_bundle_line("BUNDLE /a/b c.analysis"), Some(PathBuf::from("/a/b c.analysis")));
        assert_eq!(parse_bundle_line("Wrote /a"), None);
        assert_eq!(stage_words("rhythm"), "Finding the beats and bars");
        assert_eq!(stage_words("something new"), "Working");
    }

    #[test]
    fn dropped_files_are_sorted_into_audio_and_midi() {
        let files = [PathBuf::from("/x/song.MID"), PathBuf::from("/x/song.M4A"), PathBuf::from("/x/cover.jpg")];
        let request = TrackRequest::from_files(&files).unwrap();
        assert_eq!(request.audio, PathBuf::from("/x/song.M4A"));
        assert_eq!(request.midi, Some(PathBuf::from("/x/song.MID")));
        assert_eq!(request.name(), "song.M4A");
        for ext in ["wav", "aiff", "flac", "m4a", "mp3", "ogg", "opus", "wma"] {
            assert!(is_audio_file(Path::new(&format!("a.{ext}"))), "{ext}");
        }
        assert!(TrackRequest::from_files(&[PathBuf::from("a.mid")]).unwrap_err().contains("MIDI"));
        assert!(TrackRequest::from_files(&[PathBuf::from("a.txt")]).unwrap_err().contains("audio file"));
    }

    #[test]
    fn errors_are_said_in_plain_words() {
        let tail = |s: &str| s.lines().map(String::from).collect::<Vec<_>>();
        assert!(plain_error(&tail("Traceback\nRuntimeError: ffprobe found no audio stream in x.txt: ")).contains("no sound"));
        assert!(plain_error(&tail("RuntimeError: ffmpeg not found: install ffmpeg")).contains("ffmpeg is needed"));
        assert_eq!(plain_error(&tail("boom\nValueError: odd\n")), "The analysis stopped with an error: ValueError: odd");
        assert_eq!(plain_error(&[]), "The analysis stopped without saying why.");
    }

    /// A bundle folder holding just a manifest with these hashes.
    fn fake_bundle(library: &Path, name: &str, mut manifest: serde_json::Value) {
        // Fill in what every readable manifest needs, unless the test set it.
        let base = serde_json::json!({ "format": "musixvid-analysis", "version": crate::analysis::FORMAT_VERSION,
                                       "signal_rate_hz": 100, "frames": 0 });
        let m = manifest.as_object_mut().unwrap();
        for (k, v) in base.as_object().unwrap() {
            m.entry(k.clone()).or_insert(v.clone());
        }
        let source = m.entry("source").or_insert(serde_json::json!({}));
        source.as_object_mut().unwrap().entry("file").or_insert("song.wav".into());
        let dir = library.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("manifest.json"), manifest.to_string()).unwrap();
    }

    #[test]
    fn a_bundle_is_found_by_the_hash_of_its_audio() {
        let library = std::env::temp_dir().join(format!("musixvid-track-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&library);
        std::fs::create_dir_all(&library).unwrap();
        let audio = library.join("song.wav");
        std::fs::write(&audio, b"pretend audio").unwrap();
        let sha = sha256_file(&audio).unwrap();
        // A known answer, so we hash exactly like Python's hashlib.sha256.
        std::fs::write(library.join("abc.txt"), b"abc").unwrap();
        assert_eq!(
            sha256_file(&library.join("abc.txt")).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );

        // Nothing yet: analyse.
        assert_eq!(find_bundle(&library, &sha, None), None);
        // An old bundle without a hash, one of other audio, and a match under another name.
        fake_bundle(&library, "old.analysis", serde_json::json!({ "source": { "file": "song.wav" } }));
        fake_bundle(&library, "other.analysis", serde_json::json!({ "source": { "sha256": "beef" } }));
        fake_bundle(&library, "renamed.analysis", serde_json::json!({ "source": { "sha256": sha } }));
        assert_eq!(find_bundle(&library, &sha, None), Some(library.join("renamed.analysis")));
        // A matching bundle in a format this engine can't read is skipped
        // (sorted first, "a...", so it would otherwise win).
        fake_bundle(&library, "aaa-old-version.analysis", serde_json::json!({ "version": 999, "source": { "sha256": sha } }));
        assert_eq!(find_bundle(&library, &sha, None), Some(library.join("renamed.analysis")));
        // With a MIDI file, only a bundle made with that same MIDI file counts.
        assert_eq!(find_bundle(&library, &sha, Some("m1")), None);
        fake_bundle(&library, "with-midi.analysis", serde_json::json!({ "source": { "sha256": sha }, "midi": { "file": "song.mid", "sha256": "m1" } }));
        assert_eq!(find_bundle(&library, &sha, Some("m1")), Some(library.join("with-midi.analysis")));
        assert_eq!(find_bundle(&library, &sha, None), Some(library.join("renamed.analysis")));

        // The whole job takes the reuse path without starting any analysis.
        let mut job = TrackJob::start(TrackRequest { audio: audio.clone(), midi: None }, library.clone());
        let started = Instant::now();
        let finished = loop {
            if let Some(f) = job.poll() {
                break f;
            }
            assert!(started.elapsed() < Duration::from_secs(10), "job never finished");
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(finished, Finished::Ready { bundle: library.join("renamed.analysis"), reused: true });
        std::fs::remove_dir_all(&library).unwrap();
    }
}
