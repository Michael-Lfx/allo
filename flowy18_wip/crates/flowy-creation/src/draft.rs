//! Autosave journal for one manuscript buffer.
//!
//! The journal is app data, never a `.flowy` sidecar inside the opus folder.
//! A failed chapter save leaves this copy so the next launch can restore it.

use std::io;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::opus_path::is_forbidden_opus_sidecar;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
    pub text: String,
    pub base_hash: String,
}

pub fn write_draft(path: &Path, text: &str, base_hash: &str) -> io::Result<()> {
    if is_forbidden_opus_sidecar(path) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "a draft journal cannot live under .flowy",
        ));
    }
    let mut bytes = serde_json::to_vec(&Draft {
        text: text.to_string(),
        base_hash: base_hash.to_string(),
    })
    .map_err(|error| {
        io::Error::new(io::ErrorKind::InvalidData, error.to_string())
    })?;
    bytes.push(b'\n');
    flowy_core::persistence::atomic_write_durable(path, &bytes)
}

pub fn load_draft(path: &Path) -> io::Result<Option<Draft>> {
    match flowy_core::fs::read(path) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).map(Some).map_err(|error| {
                io::Error::new(io::ErrorKind::InvalidData, error.to_string())
            })
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub fn clear_draft(path: &Path) -> io::Result<()> {
    match flowy_core::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}
