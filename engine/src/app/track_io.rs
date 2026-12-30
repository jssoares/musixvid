//! "Open track" in the running engine: files dropped on the window or picked
//! with the "Open track…" button are prepared in the background (see
//! track.rs) and then swapped in with the current scene, no restart.

// `use super::*` pulls in everything app/mod.rs imports, so each file
// here can name Engine, Gpu, SceneState, ... without repeating the list.
use super::*;

use std::sync::mpsc::{Receiver, channel};

use crate::cards::track::TrackPanel;
use super::setup::find_audio;
use crate::track::{Finished, TrackJob, TrackRequest, is_bundle_dir, library_dir, stage_words};

/// What the Open track feature is doing right now.
#[derive(Default)]
pub(super) struct OpenTrack {
    /// The track being prepared, if any.
    job: Option<TrackJob>,
    /// Files dropped since the last frame. WHY collect them: dropping an
    /// audio file together with its .mid arrives as one event per file.
    dropped: Vec<PathBuf>,
    /// The file chooser window, while it is open (it runs on its own thread).
    chooser: Option<Receiver<Result<Vec<PathBuf>, String>>>,
    /// The last problem, in plain words, until the user closes it.
    error: Option<String>,
    /// A file is being dragged over the window.
    pub(super) hovering: bool,
}

impl OpenTrack {
    pub(super) fn drop_file(&mut self, path: PathBuf) {
        self.hovering = false;
        self.dropped.push(path);
    }
}

impl Engine {
    /// Once per frame: start jobs for dropped or chosen files, and load a
    /// track whose analysis has just finished.
    pub(super) fn poll_open_track(&mut self) {
        let dropped = std::mem::take(&mut self.open_track.dropped);
        if !dropped.is_empty() {
            self.open_files(&dropped);
        }
        if let Some(chooser) = &self.open_track.chooser
            && let Ok(result) = chooser.try_recv()
        {
            self.open_track.chooser = None;
            match result {
                Ok(files) if files.is_empty() => {} // closed without choosing
                Ok(files) => self.open_files(&files),
                Err(e) => self.open_track.error = Some(e),
            }
        }
        let finished = self.open_track.job.as_mut().and_then(TrackJob::poll);
        match finished {
            None => {}
            Some(Finished::Ready { bundle, reused }) => {
                self.open_track.job = None;
                if reused {
                    println!("track: reusing the analysis in {}", bundle.display());
                }
                if let Err(e) = self.load_track(&bundle) {
                    self.open_track.error = Some(e);
                }
            }
            Some(Finished::Failed(e)) => {
                self.open_track.job = None;
                eprintln!("track: {e}");
                self.open_track.error = Some(e);
            }
            Some(Finished::Cancelled) => self.open_track.job = None,
        }
    }

    /// Open dropped or chosen files: a bundle folder loads straight away;
    /// audio (maybe with a .mid) is analysed first, or reused if it was
    /// analysed before.
    pub(super) fn open_files(&mut self, files: &[PathBuf]) {
        self.open_track.error = None;
        if let Some(bundle) = files.iter().find(|f| is_bundle_dir(f)) {
            if let Err(e) = self.load_track(bundle) {
                self.open_track.error = Some(e);
            }
            return;
        }
        match TrackRequest::from_files(files) {
            Ok(request) => {
                // A new track replaces one still being prepared.
                if let Some(mut old) = self.open_track.job.take() {
                    old.cancel();
                }
                println!("track: preparing {}", request.audio.display());
                self.open_track.job = Some(TrackJob::start(request, library_dir()));
            }
            Err(e) => self.open_track.error = Some(e),
        }
    }

    /// Swap in the bundle at `dir` and its audio, keeping the current scene
    /// (with any unsaved changes). Nothing changes if anything fails.
    pub(super) fn load_track(&mut self, dir: &Path) -> Result<(), String> {
        let analysis = Analysis::load(dir).map_err(|e| format!("Couldn't open the analysis in {}: {e:#}", dir.display()))?;
        // Check the scene against the new track before touching anything.
        SceneRuntime::new(self.runtime.scene().clone(), &analysis).map_err(|e| {
            format!("This scene listens for sounds the track doesn't have, so it can't play it.\n{e}")
        })?;
        let audio = find_audio(&analysis, None);
        let playback = Playback::new(audio.as_deref(), analysis.duration_s())
            .map_err(|e| format!("Couldn't play the track's audio: {e:#}"))?;

        println!("track: {} ({:.1} s)", analysis.dir.display(), analysis.duration_s());
        self.watcher.set_names(Names::from_manifest(&analysis.manifest));
        self.analysis = analysis;
        self.playback = playback;
        self.insp_cache = None;
        // Saved copies belong to the old track.
        self.checkpoints.clear();
        // The timeline strip (sections, bars, length) belongs to the track,
        // so build it again for the new one. Keep the "show marks" choice.
        let show_marks = self.overlay.timeline.show_marks;
        self.overlay.timeline = crate::timeline::Timeline::new(&self.analysis);
        self.overlay.timeline.show_marks = show_marks;
        self.reset_simulation();
        self.playback.toggle(); // start playing
        self.outputs[0].window.set_title(&window_title(&self.analysis));
        Ok(())
    }

    /// Show the system's file chooser without freezing the picture.
    fn choose_file(&mut self) {
        if self.open_track.chooser.is_some() {
            return;
        }
        let (tx, rx) = channel();
        std::thread::spawn(move || {
            let _ = tx.send(run_file_chooser());
        });
        self.open_track.chooser = Some(rx);
    }

    /// What the Open track panel shows this frame.
    pub(super) fn track_panel(&self) -> TrackPanel {
        let o = &self.open_track;
        TrackPanel {
            track_name: self.analysis.has_track().then(|| track_name(&self.analysis)),
            busy: o.job.as_ref().map(|job| crate::cards::track::Busy {
                file: job.request.name(),
                with_midi: job.request.midi.is_some(),
                stage: stage_words(&job.progress.stage).to_string(),
                percent: job.progress.percent,
                cancelling: job.cancelling(),
            }),
            error: o.error.clone(),
            hovering: o.hovering,
            chooser_open: o.chooser.is_some(),
            ..TrackPanel::default()
        }
    }

    /// Act on the panel's buttons.
    pub(super) fn apply_track_panel(&mut self, panel: &TrackPanel) {
        if panel.dismiss_error {
            self.open_track.error = None;
        }
        if panel.cancel
            && let Some(job) = &mut self.open_track.job
        {
            job.cancel();
        }
        if panel.open {
            self.choose_file();
        }
    }
}

/// The track's name for the title bar and the panel: the source file name.
pub(super) fn track_name(analysis: &Analysis) -> String {
    let file = &analysis.manifest.source.file;
    if file.is_empty() { analysis.dir.display().to_string() } else { file.clone() }
}

pub(super) fn window_title(analysis: &Analysis) -> String {
    if analysis.has_track() { format!("musixvid · {}", track_name(analysis)) } else { "musixvid".into() }
}

/// Ask zenity (GNOME and most desktops) or kdialog (KDE) for files. Returns
/// an empty list if the user closed it without choosing.
fn run_file_chooser() -> Result<Vec<PathBuf>, String> {
    use std::process::Command;
    let mut globs: Vec<String> = crate::track::AUDIO_EXTENSIONS.iter().chain(&["mid", "midi"]).map(|e| format!("*.{e}")).collect();
    // The chooser's filter is case-sensitive; files from recorders are often "TAKE1.WAV".
    globs.extend(globs.clone().iter().map(|g| g.to_uppercase()));
    let globs = globs.join(" ");
    // `or_else`: kdialog is only tried when zenity isn't installed.
    let output = Command::new("zenity")
        .args(["--file-selection", "--multiple", "--separator=\n", "--title=Open a track (add its .mid file too if you have one)"])
        .arg(format!("--file-filter=Audio and MIDI | {globs}"))
        .output()
        .or_else(|_| {
            Command::new("kdialog")
                .args(["--title", "Open a track", "--getopenfilename", ".", &format!("{globs}|Audio and MIDI"), "--multiple", "--separate-output"])
                .output()
        });
    if let Ok(output) = output {
        let text = String::from_utf8_lossy(&output.stdout);
        return Ok(text.lines().filter(|l| !l.trim().is_empty()).map(PathBuf::from).collect());
    }
    Err("No file chooser is installed (zenity or kdialog). Drag the track onto the window instead.".into())
}
