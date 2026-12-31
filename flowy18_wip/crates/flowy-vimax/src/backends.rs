//! Chat / image / video backends. The host supplies Flowy implementations.

use std::path::Path;

use crate::error::VimaxResult;

pub trait VimaxChat: Send + Sync {
    fn complete_text(&self, system: &str, user: &str) -> VimaxResult<String>;

    fn complete_vision(
        &self,
        system: &str,
        user_text: &str,
        image_paths: &[&Path],
    ) -> VimaxResult<String>;
}

pub trait VimaxImage: Send + Sync {
    fn generate(
        &self,
        prompt: &str,
        ref_image_paths: &[&Path],
        out_path: &Path,
    ) -> VimaxResult<()>;
}

pub trait VimaxVideo: Send + Sync {
    fn generate(
        &self,
        prompt: &str,
        first_frame: Option<&Path>,
        ref_images: &[&Path],
        duration_secs: u32,
        out_path: &Path,
    ) -> VimaxResult<()>;

    fn credits_consumed(&self) -> i64 {
        0
    }
}

pub struct PipelineBackends<'a> {
    pub chat: &'a dyn VimaxChat,
    pub image: &'a dyn VimaxImage,
    pub video: &'a dyn VimaxVideo,
}

impl std::fmt::Debug for PipelineBackends<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PipelineBackends").finish_non_exhaustive()
    }
}

/// Deterministic backends for unit tests. They write tiny local files and
/// never call the network.
#[derive(Debug)]
pub struct MockBackends;

impl VimaxChat for MockBackends {
    fn complete_text(&self, system: &str, user: &str) -> VimaxResult<String> {
        if user.contains("<NOVEL_TEXT_START>")
            || user.contains("Extract **all** sequential events")
        {
            return Ok(
                r#"{"events":[{"index":0,"is_last":true,"description":"Lead waits for the last bus","characters":["Lead"]}]}"#
                    .into(),
            );
        }
        if user.contains("<EVENT_DESCRIPTION_START>") {
            return Ok(
                r#"{"index":0,"is_last":true,"script":"INT. BUS STOP - NIGHT\nLead waits for the last bus.","characters":["Lead"]}"#
                    .into(),
            );
        }
        if system.contains("world assets")
            || system.contains("visual world")
            || user.contains("environments")
        {
            return Ok(
                r#"{"environments":["bus stop at night"],"props":["bus ticket"]}"#
                    .into(),
            );
        }
        if system.contains("voice director") || system.contains("voice_profile")
        {
            return Ok(
                r#"{"characters":[{"identifier_in_scene":"Lead","name":"Lead","description":"the courier","voice_profile":"calm"}]}"#
                    .into(),
            );
        }
        if system.contains("character fusion")
            || user.contains("<SCENE_0_START>")
            || user.contains("<EXISTING_CHARACTERS_START>")
        {
            return Ok(
                r#"{"characters":[{"identifier_in_scene":"Lead","name":"Lead","description":"the courier"}]}"#
                    .into(),
            );
        }
        if user.contains("<CHUNK_0_START>") {
            return Ok(user.to_string());
        }
        if system.contains("dramatic engine") || system.contains("dramaturg") {
            return Ok(
                r#"{"protagonist":"Lead","want":"catch the last bus","obstacle":"the street is blocked","stakes":"miss the night shift","status_start":"late courier","status_end":"arrives on time","reversal":"the driver waits","visual_motif":"bus ticket","beats":[{"role":"hook","action":"Lead sprints to the stop and slaps the pole","advance":"clock starts"},{"role":"escalate","action":"Lead cuts through the alley and jumps a crate","advance":"shortcut fails"},{"role":"turn","action":"Lead waves both arms at the driver","advance":"driver sees him"},{"role":"payoff","action":"Lead boards the bus and grips the rail","advance":"shift is saved"}]}"#
                    .into(),
            );
        }
        if user.contains("<CHARACTERS>") && user.contains("<USER_REQUIREMENT>")
        {
            return Ok(
                r#"[{"idx":1,"title":"Open","visual_desc":"wide street at dusk","cam_idx":0,"duration_secs":8},{"idx":2,"title":"Turn","visual_desc":"close-up of the lead","cam_idx":1,"duration_secs":8}]"#
                    .into(),
            );
        }
        if user.contains("<SCRIPT>") && !user.contains("<CHARACTERS>") {
            return Ok(
                r#"{"characters":[{"identifier_in_scene":"Lead","name":"Lead","description":"the courier"}]}"#
                    .into(),
            );
        }
        if user.contains("<CHARACTERS>") {
            return Ok(
                r#"{"characters":[{"identifier_in_scene":"Lead","name":"Lead","description":"the courier","voice_profile":"calm"}]}"#
                    .into(),
            );
        }
        Ok(format!("SCRIPT\n{user}"))
    }

    fn complete_vision(
        &self,
        system: &str,
        user_text: &str,
        _image_paths: &[&Path],
    ) -> VimaxResult<String> {
        self.complete_text(system, user_text)
    }
}

impl VimaxImage for MockBackends {
    fn generate(
        &self,
        _prompt: &str,
        _ref_image_paths: &[&Path],
        out_path: &Path,
    ) -> VimaxResult<()> {
        if let Some(parent) = out_path.parent() {
            flowy_core::fs::create_dir_all(parent)?;
        }
        // 1x1 JPEG
        const JPEG: &[u8] = &[
            0xFF, 0xD8, 0xFF, 0xDB, 0x00, 0x43, 0x00, 0x08, 0x06, 0x06, 0x07,
            0x06, 0x05, 0x08, 0x07, 0x07, 0x07, 0x09, 0x09, 0x08, 0x0A, 0x0C,
            0x14, 0x0D, 0x0C, 0x0B, 0x0B, 0x0C, 0x19, 0x12, 0x13, 0x0F, 0x14,
            0x1D, 0x1A, 0x1F, 0x1E, 0x1D, 0x1A, 0x1C, 0x1C, 0x20, 0x24, 0x2E,
            0x27, 0x20, 0x22, 0x2C, 0x23, 0x1C, 0x1C, 0x28, 0x37, 0x29, 0x2C,
            0x30, 0x31, 0x34, 0x34, 0x34, 0x1F, 0x27, 0x39, 0x3D, 0x38, 0x32,
            0x3C, 0x2E, 0x33, 0x34, 0x32, 0xFF, 0xC0, 0x00, 0x0B, 0x08, 0x00,
            0x01, 0x00, 0x01, 0x01, 0x01, 0x11, 0x00, 0xFF, 0xC4, 0x00, 0x14,
            0x00, 0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0xFF, 0xDA, 0x00, 0x08,
            0x01, 0x01, 0x00, 0x00, 0x3F, 0x00, 0x7F, 0xFF, 0xD9,
        ];
        flowy_core::fs::write(out_path, JPEG)?;
        Ok(())
    }
}

impl VimaxVideo for MockBackends {
    fn generate(
        &self,
        _prompt: &str,
        _first_frame: Option<&Path>,
        _ref_images: &[&Path],
        _duration_secs: u32,
        out_path: &Path,
    ) -> VimaxResult<()> {
        if let Some(parent) = out_path.parent() {
            flowy_core::fs::create_dir_all(parent)?;
        }
        if write_mock_clip(out_path).is_err() {
            flowy_core::fs::write(out_path, b"mock-mp4")?;
        }
        Ok(())
    }
}

fn write_mock_clip(out_path: &Path) -> VimaxResult<()> {
    let Some(ffmpeg) = locate_ffmpeg() else {
        return Err(crate::error::VimaxError::msg("ffmpeg missing"));
    };
    let status = std::process::Command::new(ffmpeg)
        .args([
            "-y",
            "-f",
            "lavfi",
            "-i",
            "color=c=black:s=64x64:d=1",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(out_path)
        .status()
        .map_err(|error| crate::error::VimaxError::msg(error.to_string()))?;
    if status.success() {
        Ok(())
    } else {
        Err(crate::error::VimaxError::msg("mock clip failed"))
    }
}

fn locate_ffmpeg() -> Option<std::path::PathBuf> {
    if let Some(configured) = std::env::var_os("FLOWY_FFMPEG") {
        let path = std::path::PathBuf::from(configured);
        if flowy_core::fs::is_file(&path) {
            return Some(path);
        }
    }
    let name = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    if let Some(paths) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&paths) {
            let candidate = dir.join(name);
            if flowy_core::fs::is_file(&candidate) {
                return Some(candidate);
            }
        }
    }
    None
}
