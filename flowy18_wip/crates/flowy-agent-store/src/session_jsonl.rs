//! Per-session append-only `.jsonl` storage with truncated-tail recovery and archive GC.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;

use flowy_core::persistence::{
    atomic_write_durable, ensure_no_symlink_components, windows_extended_path,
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
            fs::create_dir_all(windows_extended_path(parent))?;
        }

        let mut encoded = serde_json::to_vec(record)?;
        encoded.push(b'\n');

        let mut options = OpenOptions::new();
        options.create(true).append(true);
        #[cfg(unix)]
        {
            options.mode(0o600);
        }

        let mut file = options.open(windows_extended_path(&self.path))?;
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
        let bytes = match fs::read(windows_extended_path(&self.path)) {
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
        let entries = match fs::read_dir(windows_extended_path(archive_dir)) {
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
            let os_path = windows_extended_path(&path);
            let meta = match fs::symlink_metadata(&os_path) {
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
                match fs::remove_file(&os_path) {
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

#[cfg(test)]
mod deep_path_tests {
    use super::*;
    use crate::{BootId, HostImmutableConfig, RuntimeStore};

    #[test]
    fn session_jsonl_and_runtime_store_support_windows_extended_deep_paths() {
        let base = std::env::temp_dir()
            .join(format!("flowy-store-deep-{}", std::process::id()));
        let mut dir = base.clone();
        while dir.to_string_lossy().len() < 268 {
            dir.push("store_deep_segment_1234567890_abcdef");
        }
        let log_path = dir.join("sessions").join("s-deep.jsonl");
        let db_path = dir.join("runtime.sqlite");
        assert!(log_path.to_string_lossy().len() > 265);
        assert!(db_path.to_string_lossy().len() > 265);

        let log = SessionJsonlLog::new(&log_path);
        log.append_record(&serde_json::json!({"seq": 1}))
            .expect("append deep jsonl");
        let recovered = log
            .read_all_recovering_tail::<serde_json::Value>()
            .expect("read deep jsonl");
        assert_eq!(recovered.records.len(), 1);
        assert_eq!(recovered.truncated_tail_bytes, 0);

        let store = RuntimeStore::open(
            &db_path,
            BootId::new("boot-deep-1").expect("boot id"),
            HostImmutableConfig::default(),
        )
        .expect("open deep runtime sqlite");
        let ckpt = store
            .checkpoint_passive_if_needed(1)
            .expect("checkpoint deep wal");
        assert!(!ckpt.busy);
        drop(store);

        let _ = fs::remove_dir_all(windows_extended_path(&base));
    }
}
