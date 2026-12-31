//! Local-file player. Frames come from ffmpeg; audio is a decoded WAV.
//! When ffmpeg is missing the player reports a silent fallback.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

use rodio::{Decoder, OutputStream, Sink};

#[derive(Debug, Clone)]
pub struct PlayerSnapshot {
    pub path: PathBuf,
    pub playing: bool,
    pub muted: bool,
    pub volume: f32,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub poster: Option<PathBuf>,
    pub frame: Option<PathBuf>,
    pub silent_fallback: bool,
    pub missing_ffmpeg: bool,
}

pub struct VideoPlayer {
    ffmpeg: Option<PathBuf>,
    scratch: PathBuf,
    path: Option<PathBuf>,
    playing: bool,
    muted: bool,
    volume: f32,
    position_ms: u64,
    duration_ms: u64,
    silent_fallback: bool,
    audio: Mutex<Option<AudioHandle>>,
}

impl std::fmt::Debug for VideoPlayer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VideoPlayer")
            .field("ffmpeg", &self.ffmpeg)
            .field("scratch", &self.scratch)
            .field("path", &self.path)
            .field("playing", &self.playing)
            .finish_non_exhaustive()
    }
}

struct AudioHandle {
    _stream: OutputStream,
    sink: Sink,
}

impl VideoPlayer {
    #[must_use]
    pub const fn new(ffmpeg: Option<PathBuf>, scratch: PathBuf) -> Self {
        Self {
            ffmpeg,
            scratch,
            path: None,
            playing: false,
            muted: false,
            volume: 1.0,
            position_ms: 0,
            duration_ms: 0,
            silent_fallback: false,
            audio: Mutex::new(None),
        }
    }

    pub fn open(&mut self, path: &Path) -> Result<PlayerSnapshot, String> {
        if !flowy_core::fs::is_file(path) {
            return Err("video file missing".into());
        }
        flowy_core::fs::create_dir_all(&self.scratch)
            .map_err(|error| error.to_string())?;
        self.path = Some(path.to_path_buf());
        self.playing = false;
        self.position_ms = 0;
        self.duration_ms =
            probe_duration(self.ffmpeg.as_deref(), path).unwrap_or(0);
        self.silent_fallback = self.ffmpeg.is_none();
        let _ = self.extract_poster();
        let _ = self.prepare_audio();
        Ok(self.snapshot())
    }

    pub fn play(&mut self) -> PlayerSnapshot {
        self.playing = true;
        if let Ok(guard) = self.audio.lock()
            && let Some(handle) = guard.as_ref()
        {
            handle.sink.play();
        }
        self.snapshot()
    }

    pub fn pause(&mut self) -> PlayerSnapshot {
        self.playing = false;
        if let Ok(guard) = self.audio.lock()
            && let Some(handle) = guard.as_ref()
        {
            handle.sink.pause();
        }
        self.snapshot()
    }

    pub fn seek(&mut self, position_ms: u64) -> PlayerSnapshot {
        self.position_ms = if self.duration_ms == 0 {
            position_ms
        } else {
            position_ms.min(self.duration_ms)
        };
        if let Ok(guard) = self.audio.lock()
            && let Some(handle) = guard.as_ref()
        {
            let _ = handle
                .sink
                .try_seek(std::time::Duration::from_millis(self.position_ms));
        }
        let _ = self.extract_frame();
        self.snapshot()
    }

    pub fn advance(&mut self, delta_ms: u64) -> PlayerSnapshot {
        if self.playing {
            self.position_ms = self.position_ms.saturating_add(delta_ms);
            if self.duration_ms > 0 && self.position_ms >= self.duration_ms {
                self.position_ms = self.duration_ms;
                self.playing = false;
                if let Ok(guard) = self.audio.lock()
                    && let Some(handle) = guard.as_ref()
                {
                    handle.sink.pause();
                }
            }
        }
        self.snapshot()
    }

    pub fn tick(&mut self, delta_ms: u64) -> PlayerSnapshot {
        let snap = self.advance(delta_ms);
        if snap.playing || snap.position_ms > 0 {
            let _ = self.extract_frame();
        }
        self.snapshot()
    }

    #[must_use]
    pub fn frame_job(&self) -> Option<(PathBuf, PathBuf, PathBuf, u64)> {
        Some((
            self.ffmpeg.clone()?,
            self.path.clone()?,
            self.frame_path()?,
            self.position_ms,
        ))
    }

    pub fn extract_current_frame(&self) -> Result<(), String> {
        self.extract_frame()
    }

    pub fn set_volume(&mut self, volume: f32) -> PlayerSnapshot {
        self.volume = volume.clamp(0.0, 1.0);
        if let Ok(guard) = self.audio.lock()
            && let Some(handle) = guard.as_ref()
        {
            handle
                .sink
                .set_volume(if self.muted { 0.0 } else { self.volume });
        }
        self.snapshot()
    }

    pub fn set_muted(&mut self, muted: bool) -> PlayerSnapshot {
        self.muted = muted;
        self.set_volume(self.volume)
    }

    #[must_use]
    pub fn snapshot(&self) -> PlayerSnapshot {
        PlayerSnapshot {
            path: self.path.clone().unwrap_or_default(),
            playing: self.playing,
            muted: self.muted,
            volume: self.volume,
            position_ms: self.position_ms,
            duration_ms: self.duration_ms,
            poster: self
                .poster_path()
                .filter(|path| flowy_core::fs::is_file(path)),
            frame: self
                .frame_path()
                .filter(|path| flowy_core::fs::is_file(path)),
            silent_fallback: self.silent_fallback,
            missing_ffmpeg: self.ffmpeg.is_none(),
        }
    }

    fn poster_path(&self) -> Option<PathBuf> {
        self.path.as_ref().map(|_| self.scratch.join("poster.jpg"))
    }

    fn frame_path(&self) -> Option<PathBuf> {
        self.path.as_ref().map(|_| {
            self.scratch.join(format!("frame-{}.jpg", self.position_ms))
        })
    }

    fn extract_poster(&self) -> Result<(), String> {
        self.extract_at(0, &self.scratch.join("poster.jpg"))
    }

    fn extract_frame(&self) -> Result<(), String> {
        let dest = self.frame_path().ok_or_else(|| "no media".to_string())?;
        self.extract_at(self.position_ms, &dest)
    }

    fn extract_at(&self, position_ms: u64, dest: &Path) -> Result<(), String> {
        let Some(ffmpeg) = self.ffmpeg.as_deref() else {
            return Err("ffmpeg missing".into());
        };
        let Some(source) = self.path.as_deref() else {
            return Err("no media".into());
        };
        extract_frame_at(ffmpeg, source, dest, position_ms)
    }

    fn prepare_audio(&mut self) -> Result<(), String> {
        let Some(ffmpeg) = self.ffmpeg.as_deref() else {
            self.silent_fallback = true;
            return Ok(());
        };
        let Some(source) = self.path.as_deref() else {
            return Ok(());
        };
        let wav = self.scratch.join("audio.wav");
        let status = hidden(ffmpeg)
            .args(["-y", "-i"])
            .arg(source)
            .args(["-vn", "-acodec", "pcm_s16le", "-ac", "2", "-ar", "44100"])
            .arg(&wav)
            .status()
            .map_err(|error| error.to_string())?;
        if !status.success() || !flowy_core::fs::is_file(&wav) {
            self.silent_fallback = true;
            return Ok(());
        }
        let file =
            flowy_core::fs::open(&wav).map_err(|error| error.to_string())?;
        let decoder = Decoder::new(file).map_err(|error| error.to_string())?;
        let (stream, handle) =
            OutputStream::try_default().map_err(|error| error.to_string())?;
        let sink = Sink::try_new(&handle).map_err(|error| error.to_string())?;
        sink.set_volume(self.volume);
        sink.append(decoder);
        sink.pause();
        if let Ok(mut slot) = self.audio.lock() {
            *slot = Some(AudioHandle {
                _stream: stream,
                sink,
            });
        }
        self.silent_fallback = false;
        Ok(())
    }
}

pub fn extract_frame_at(
    ffmpeg: &Path,
    source: &Path,
    dest: &Path,
    position_ms: u64,
) -> Result<(), String> {
    flowy_media_compose::resolve_ffmpeg(ffmpeg)
        .map_err(|_| "ffmpeg missing".to_string())?;
    let seconds = format!("{:.3}", position_ms as f64 / 1000.0);
    let status = hidden(ffmpeg)
        .args(["-y", "-ss", &seconds, "-i"])
        .arg(source)
        .args(["-frames:v", "1"])
        .arg(dest)
        .status()
        .map_err(|error| error.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err("frame extract failed".into())
    }
}

fn probe_duration(ffmpeg: Option<&Path>, path: &Path) -> Option<u64> {
    let ffmpeg = ffmpeg?;
    let output = hidden(ffmpeg).args(["-i"]).arg(path).output().ok()?;
    let text = String::from_utf8_lossy(&output.stderr);
    let marker = "Duration: ";
    let start = text.find(marker)? + marker.len();
    let stamp = text.get(start..start + 11)?;
    parse_stamp(stamp)
}

fn parse_stamp(stamp: &str) -> Option<u64> {
    let mut parts = stamp.split(':');
    let hours: u64 = parts.next()?.parse().ok()?;
    let minutes: u64 = parts.next()?.parse().ok()?;
    let seconds: f64 = parts.next()?.parse().ok()?;
    let millis = seconds * 1000.0;
    Some(hours * 3_600_000 + minutes * 60_000 + millis as u64)
}

fn hidden(binary: &Path) -> Command {
    let mut command = Command::new(binary);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_file_is_an_error() {
        let dir = tempfile::tempdir().expect("temp");
        let mut player = VideoPlayer::new(None, dir.path().join("scratch"));
        let err = player
            .open(&dir.path().join("missing.mp4"))
            .expect_err("missing");
        assert!(err.contains("missing"));
    }

    #[test]
    fn stamp_parses_to_millis() {
        assert_eq!(parse_stamp("00:01:02.50"), Some(62_500));
    }
}
