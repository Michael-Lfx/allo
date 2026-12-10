//! Per-session append-only `.jsonl` storage with truncated-tail recovery and archive GC.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;

use flowy_core::persistence::{
    atomic_write_durable, ensure_no_symlink_components,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tracing::warn;

use crate::store_error::{StoreError, StoreResult};

/// Recovery outcome returned by [`SessionJsonlLog::read_all_recovering_tail`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsonlRecoveryReport<T> {
    pub records: Vec<T>,
    pub truncated_tail_bytes: u64,
}

/// Append-only per-session `.jsonl` log backed by symlink-safe I/O.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionJsonlLog {
    path: PathBuf,
}

impl SessionJsonlLog {
    /// Creates a handle targeting `path` (does not touch disk until read or append).
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    /// Returns the underlying `.jsonl` file path.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Appends one JSON record followed by LF (`\n`), flushes to disk, and closes the handle.
    pub fn append_record<T: Serialize>(&self, record: &T) -> StoreResult<()> {
        ensure_no_symlink_components(&self.path)?;
        if let Some(parent) = self.path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)?;
        }

        let mut encoded = serde_json::to_vec(record)?;
        encoded.push(b'\n');

        let mut options = OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        {
            options.mode(0o600);
        }

        let mut file = options.open(&self.path)?;
        file.write_all(&encoded)?;
        file.sync_all()?;
        drop(file);
        Ok(())
    }

    /// Reads all JSONL records, safely truncating ONLY an incomplete final line after a crash.
    ///
    /// Corruption anywhere before the final line fails closed with [`StoreError::CorruptedSessionLog`].
    pub fn read_all_recovering_tail<T: DeserializeOwned>(
        &self,
    ) -> StoreResult<JsonlRecoveryReport<T>> {
        ensure_no_symlink_components(&self.path)?;
        let bytes = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(err) if err.kind() == io::ErrorKind::NotFound => {
                return Ok(JsonlRecoveryReport {
                    records: Vec::new(),
                    truncated_tail_bytes: 0,
                });
            }
            Err(err) => return Err(StoreError::Io(err)),
        };
        if bytes.is_empty() {
            return Ok(JsonlRecoveryReport {
                records: Vec::new(),
                truncated_tail_bytes: 0,
            });
        }

        let mut records = Vec::new();
        let mut cursor = 0_usize;
        let mut line_no = 0_usize;
        let total_len = bytes.len();

        while cursor < total_len {
            line_no += 1;
            let rel_newline =
                bytes[cursor..].iter().position(|&byte| byte == b'\n');
            let (line_end, next_cursor, is_last_line) = match rel_newline {
                Some(offset) => {
                    let end = cursor + offset;
                    let next = end + 1;
                    (end, next, next == total_len)
                }
                None => (total_len, total_len, true),
            };

            let raw_line = trim_cr(&bytes[cursor..line_end]);
            if raw_line.is_empty() {
                cursor = next_cursor;
                continue;
            }

            match serde_json::from_slice::<T>(raw_line) {
                Ok(parsed) => {
                    records.push(parsed);
                    cursor = next_cursor;
                }
                Err(err) if is_last_line => {
                    let truncated_tail_bytes = (total_len - cursor) as u64;
                    warn!(
                        path = %self.path.display(),
                        line = line_no,
                        truncated_tail_bytes,
                        error = %err,
                        "truncating corrupted trailing line in session jsonl"
                    );
                    atomic_write_durable(&self.path, &bytes[..cursor])?;
                    return Ok(JsonlRecoveryReport {
                        records,
                        truncated_tail_bytes,
                    });
                }
                Err(err) => {
                    return Err(StoreError::CorruptedSessionLog {
                        line: line_no,
                        reason: err.to_string(),
                    });
                }
            }
        }

        Ok(JsonlRecoveryReport {
            records,
            truncated_tail_bytes: 0,
        })
    }

    /// Deletes archived `.jsonl` files inside `archive_dir` older than `max_age` relative to `now`.
    ///
    /// Symlinks and non-`.jsonl` entries are never deleted.
    pub fn prune_archived_older_than(
        archive_dir: &Path,
        max_age: Duration,
        now: SystemTime,
    ) -> StoreResult<usize> {
        ensure_no_symlink_components(archive_dir)?;
        let entries = match fs::read_dir(archive_dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(0),
            Err(err) => return Err(StoreError::Io(err)),
        };

        let Some(cutoff) = now.checked_sub(max_age) else {
            return Ok(0);
        };

        let mut removed = 0_usize;
        for entry in entries {
            let entry = entry?;
            let path = entry.path();
            let meta = match fs::symlink_metadata(&path) {
                Ok(meta) => meta,
                Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
                Err(err) => return Err(StoreError::Io(err)),
            };
            if meta.file_type().is_symlink() || !meta.is_file() {
                continue;
            }
            if path.extension().and_then(|ext| ext.to_str()) != Some("jsonl") {
                continue;
            }
            let modified = meta.modified()?;
            if modified < cutoff {
                match fs::remove_file(&path) {
                    Ok(()) => removed += 1,
                    Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                    Err(err) => return Err(StoreError::Io(err)),
                }
            }
        }

        Ok(removed)
    }
}

fn trim_cr(line: &[u8]) -> &[u8] {
    line.strip_suffix(b"\r").unwrap_or(line)
}
