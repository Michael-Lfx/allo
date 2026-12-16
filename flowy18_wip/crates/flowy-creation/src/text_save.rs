//! Compare-and-save for one manuscript file.
//!
//! The caller passes the hash of the text it loaded. A different file is
//! returned whole so the host can keep it. This function does not merge lines.

use std::io;
use std::path::Path;

use crate::content_hash::content_hash;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextSave {
    Stored { hash: String },
    Stale { latest: String, latest_hash: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveMode {
    Compare,
    Overwrite,
}

pub fn commit_text(
    path: &Path,
    next: &str,
    expected_hash: &str,
    mode: SaveMode,
) -> io::Result<TextSave> {
    match mode {
        SaveMode::Overwrite => {
            flowy_core::persistence::atomic_write_durable(
                path,
                next.as_bytes(),
            )?;
            Ok(TextSave::Stored {
                hash: content_hash(next),
            })
        }
        SaveMode::Compare => save_text(path, next, expected_hash),
    }
}

pub fn save_text(
    path: &Path,
    next: &str,
    expected_hash: &str,
) -> io::Result<TextSave> {
    let current = match flowy_core::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error),
    };
    let current_hash = content_hash(&current);
    if current_hash != expected_hash {
        return Ok(TextSave::Stale {
            latest: current,
            latest_hash: current_hash,
        });
    }
    flowy_core::persistence::atomic_write_durable(path, next.as_bytes())?;
    Ok(TextSave::Stored {
        hash: content_hash(next),
    })
}
