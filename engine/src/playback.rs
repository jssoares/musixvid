//! Audio playback with kira. The audio position is the master clock.
//!
//! kira reports its position in steps (one audio buffer at a time), which
//! would make visuals stutter. So we advance our own time with the wall clock
//! every frame and gently pull it towards the audio position.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use kira::sound::FromFileError;
use kira::sound::streaming::{StreamingSoundData, StreamingSoundHandle};
use kira::sound::PlaybackState;
use kira::{AudioManager, AudioManagerSettings, DefaultBackend, Tween};

pub struct Playback {
    // The manager must stay alive for as long as sound should play.
    manager: Option<AudioManager<DefaultBackend>>,
    handle: Option<StreamingSoundHandle<FromFileError>>,
    /// Kept so a finished (Stopped) track can be started again.
    path: Option<PathBuf>,
    time: f64,
    playing: bool,
    duration: f64,
}

impl Playback {
    /// Start paused. With `audio = None` we run a silent wall clock instead,
    /// which is handy for working on visuals without the track.
    pub fn new(audio: Option<&Path>, duration: f64) -> Result<Playback> {
        let (manager, handle) = match audio {
            Some(path) => {
                let mut manager = AudioManager::<DefaultBackend>::new(AudioManagerSettings::default())
                    .context("opening audio device")?;
                let handle = start(&mut manager, path)?;
                (Some(manager), Some(handle))
            }
            None => (None, None),
        };
        let path = audio.map(Path::to_path_buf);
        Ok(Playback { manager, handle, path, time: 0.0, playing: false, duration })
    }

    pub fn duration(&self) -> f64 {
        self.duration
    }

    /// Jump to `t` seconds (clamped to the track). Keeps playing or paused as
    /// it was. If the track had finished, kira has dropped it, so we start a
    /// fresh stream first.
    pub fn seek(&mut self, t: f64) -> Result<()> {
        let t = t.clamp(0.0, self.duration.max(0.0));
        self.time = t;
        if let (Some(manager), Some(path), Some(h)) = (&mut self.manager, &self.path, &mut self.handle) {
            if h.state() == PlaybackState::Stopped {
                *h = start(manager, path)?;
            }
            h.seek_to(t);
            if self.playing {
                h.resume(instant());
            }
        }
        Ok(())
    }

    /// True once a track with audio has played to its end.
    pub fn finished(&self) -> bool {
        !self.playing && self.time >= self.duration - 0.05
    }

    pub fn has_audio(&self) -> bool {
        self.handle.is_some()
    }

    pub fn time(&self) -> f64 {
        self.time
    }

    pub fn is_playing(&self) -> bool {
        self.playing
    }

    pub fn toggle(&mut self) {
        self.playing = !self.playing;
        if let Some(h) = &mut self.handle {
            // An instant tween: we want the beat to stop exactly when asked.
            if self.playing { h.resume(instant()) } else { h.pause(instant()) }
        }
    }

    /// Advance the clock by `wall_dt` seconds and resync to the audio.
    pub fn update(&mut self, wall_dt: f64) {
        if !self.playing {
            return;
        }
        self.time += wall_dt;
        if let Some(h) = &self.handle {
            if h.state() == PlaybackState::Stopped {
                // At the end: park the clock there, so `finished` is true and
                // Space can restart from the top.
                self.playing = false;
                self.time = self.duration;
                return;
            }
            let audio_t = h.position();
            let error = audio_t - self.time;
            if error.abs() > 0.1 {
                self.time = audio_t; // way off (seek, hiccup): jump
            } else {
                self.time += error * 0.1; // small drift: ease towards audio
            }
        } else if self.time >= self.duration {
            self.time = 0.0; // silent mode loops
        }
    }
}

/// Open the track and start it paused.
fn start(manager: &mut AudioManager<DefaultBackend>, path: &Path) -> Result<StreamingSoundHandle<FromFileError>> {
    // Streaming decodes from disk as it plays, so a 12-minute track doesn't
    // need ~300 MB of decoded samples in memory.
    let data =
        StreamingSoundData::from_file(path).with_context(|| format!("opening audio {}", path.display()))?;
    let mut handle = manager.play(data).context("starting playback")?;
    handle.pause(instant());
    Ok(handle)
}

/// An instant tween: we want the beat to stop (or jump) exactly when asked.
fn instant() -> Tween {
    Tween { duration: std::time::Duration::ZERO, ..Default::default() }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Silent mode (no audio device needed): seeks clamp to the track.
    #[test]
    fn seek_clamps_and_finishes() {
        let mut p = Playback::new(None, 100.0).unwrap();
        p.seek(42.0).unwrap();
        assert_eq!(p.time(), 42.0);
        p.seek(-5.0).unwrap();
        assert_eq!(p.time(), 0.0);
        assert!(!p.finished());
        p.seek(500.0).unwrap();
        assert_eq!(p.time(), 100.0);
        assert!(p.finished(), "at the end, Space should restart");
    }
}
