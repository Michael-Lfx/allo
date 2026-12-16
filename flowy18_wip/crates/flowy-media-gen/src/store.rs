//! Durable production file beside the creation catalog.
//!
//! Opening the file reconciles `submitting` into `submit_unknown`. It does not
//! submit anything again.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::phase::{ImagePhase, VideoPhase, reconcile_image, reconcile_video};
use crate::wake::ProductionWake;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductionFile {
    pub schema_version: u32,
    pub images: Vec<StoredImage>,
    pub videos: Vec<StoredVideo>,
    pub outbox: Vec<ProductionWake>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredImage {
    pub request_id: String,
    pub phase: ImagePhase,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredVideo {
    pub request_id: String,
    pub gateway_task_id: Option<String>,
    pub phase: VideoPhase,
}

impl ProductionFile {
    #[must_use]
    pub const fn empty() -> Self {
        Self {
            schema_version: 1,
            images: Vec::new(),
            videos: Vec::new(),
            outbox: Vec::new(),
        }
    }

    pub fn reconcile(&mut self) {
        for image in &mut self.images {
            image.phase = reconcile_image(image.phase);
        }
        for video in &mut self.videos {
            video.phase = reconcile_video(video.phase);
        }
    }
}

pub fn load_production(path: &Path) -> std::io::Result<ProductionFile> {
    let file = match flowy_core::fs::read(path) {
        Ok(bytes) => {
            let mut file: ProductionFile = serde_json::from_slice(&bytes)
                .map_err(|error| {
                    std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        error.to_string(),
                    )
                })?;
            file.reconcile();
            file
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            ProductionFile::empty()
        }
        Err(error) => return Err(error),
    };
    Ok(file)
}

pub fn save_production(
    path: &Path,
    file: &ProductionFile,
) -> std::io::Result<()> {
    let mut bytes = serde_json::to_vec_pretty(file).map_err(|error| {
        std::io::Error::new(std::io::ErrorKind::InvalidData, error.to_string())
    })?;
    bytes.push(b'\n');
    flowy_core::persistence::atomic_write_durable(path, &bytes)
}
