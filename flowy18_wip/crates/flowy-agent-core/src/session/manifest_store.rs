//! Session manifest anchor I/O, filename safety, and storage error mapping.

use std::fs;
use std::io;
use std::path::Path;
use std::sync::Mutex;

use flowy_agent_store::StoreError;
use flowy_core::persistence::{
    atomic_write_durable, ensure_no_symlink_components,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::jsonl_store::{CURRENT_HISTORY_SCHEMA_VERSION, SessionIndex};
use super::state_types::SessionRecord;

const fn default_manifest_schema_version() -> u32 {
    CURRENT_HISTORY_SCHEMA_VERSION
}

static MANIFEST_REPLACE_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct SessionManifest {
    #[serde(default = "default_manifest_schema_version")]
    pub(super) schema_version: u32,
    #[serde(default = "default_manifest_schema_version")]
    pub(super) min_reader_version: u32,
    #[serde(default)]
    pub(super) active: Option<String>,
    #[serde(default, skip_serializing)]
    pub(super) sessions: Vec<SessionRecord>,
}

pub(super) fn log_storage_error(
    operation: &'static str,
    path: &Path,
    error: &io::Error,
) {
    tracing::error!(
        target: "flowy.storage",
        operation,
        path = %path.display(),
        kind = ?error.kind(),
        error = %error,
        "storage operation failed"
    );
}

pub(super) fn map_store_error(err: StoreError) -> io::Error {
    match err {
        StoreError::Io(io_err) => io_err,
        StoreError::Json(serde_err) => {
            io::Error::new(io::ErrorKind::InvalidData, serde_err)
        }
        StoreError::CorruptedSessionLog { line, reason } => io::Error::new(
            io::ErrorKind::InvalidData,
            format!("corrupted session jsonl at line {line}: {reason}"),
        ),
        other => io::Error::other(other.to_string()),
    }
}

fn is_windows_reserved_device_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name);
    matches!(
        stem.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

pub(super) fn safe_session_filename(session_id: &str) -> String {
    let is_safe_literal = !session_id.is_empty()
        && session_id.len() <= 120
        && !session_id.starts_with('.')
        && !session_id.ends_with('.')
        && !session_id.contains("..")
        && session_id.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.')
        })
        && !is_windows_reserved_device_name(session_id);
    if is_safe_literal {
        format!("{session_id}.jsonl")
    } else {
        let digest = Sha256::digest(session_id.as_bytes());
        let mut hex = String::with_capacity(32);
        for byte in &digest[..16] {
            use std::fmt::Write as _;
            let _ = write!(&mut hex, "{byte:02x}");
        }
        format!("sid-{hex}.jsonl")
    }
}

pub(super) fn write_manifest_durable(
    path: &Path,
    schema_version: u32,
    min_reader_version: u32,
    active: Option<&str>,
) -> io::Result<()> {
    let manifest = SessionManifest {
        schema_version,
        min_reader_version,
        active: active.map(str::to_owned),
        sessions: Vec::new(),
    };
    let bytes = serde_json::to_vec(&manifest).map_err(io::Error::other)?;
    let _guard = MANIFEST_REPLACE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    atomic_write_durable(path, &bytes)
}

pub(super) fn ensure_anchor_healthy_or_init(
    root: &Path,
    active: Option<&str>,
) -> io::Result<()> {
    let manifest_path = SessionIndex::path(root);
    ensure_no_symlink_components(&manifest_path)?;
    match fs::symlink_metadata(&manifest_path) {
        Ok(meta) if meta.is_file() => Ok(()),
        Ok(_) => Err(io::Error::other(format!(
            "session manifest path '{}' is not a regular file",
            manifest_path.display()
        ))),
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            write_manifest_durable(
                &manifest_path,
                CURRENT_HISTORY_SCHEMA_VERSION,
                CURRENT_HISTORY_SCHEMA_VERSION,
                active,
            )
        }
        Err(err) => Err(err),
    }
}

pub(super) fn load_manifest(
    path: &Path,
) -> io::Result<Option<SessionManifest>> {
    ensure_no_symlink_components(path)?;
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(None);
        }
        Err(error) => {
            log_storage_error("load session manifest", path, &error);
            return Err(error);
        }
    };
    let parsed: SessionManifest =
        serde_json::from_slice(&bytes).map_err(|error| {
            let io_err = io::Error::new(io::ErrorKind::InvalidData, error);
            log_storage_error("parse session manifest", path, &io_err);
            io_err
        })?;
    if parsed.min_reader_version > CURRENT_HISTORY_SCHEMA_VERSION {
        let io_err = io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "structured history requires reader version {} (supported <= {})",
                parsed.min_reader_version, CURRENT_HISTORY_SCHEMA_VERSION
            ),
        );
        log_storage_error(
            "check structured history schema version",
            path,
            &io_err,
        );
        return Err(io_err);
    }
    Ok(Some(parsed))
}
