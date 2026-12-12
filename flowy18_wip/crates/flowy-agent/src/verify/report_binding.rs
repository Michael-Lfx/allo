//! 核验报告与 WAL 提交指纹强绑定，以及 `.flowy/reports/<task_id>/` 保留槽落盘。

use std::ffi::OsStr;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use flowy_agent_core::safe_file::open_pinned_absolute;
use flowy_agent_store::{
    ContentDigest, ReportStaleReason, RunId, RuntimeStore, StoreError, TaskId,
    VerifyReportRecord, WalIntentState, WalSeq,
};
use flowy_core::persistence::{
    atomic_write_durable, ensure_no_symlink_components,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::four_state_engine::has_unsafe_reparse_ancestor;
use crate::local_path::{is_lexical_unsafe_path, strip_verbatim_prefix};

/// Schema version for `.flowy/reports/<task_id>/<run_id>.json` snapshots.
pub const BOUND_REPORT_SCHEMA_VERSION: u32 = 1;
/// Minimum reader version required to interpret persisted bound report files.
pub const BOUND_REPORT_MIN_READER_VERSION: u32 = 1;

/// Durable JSON envelope written into the reserved `.flowy/reports/<task_id>/` slot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedBoundReport {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default = "default_min_reader_version")]
    pub min_reader_version: u32,
    pub artifact_path: String,
    pub report: VerifyReportRecord,
    pub recorded_at_ms: i64,
}

const fn default_schema_version() -> u32 {
    BOUND_REPORT_SCHEMA_VERSION
}

const fn default_min_reader_version() -> u32 {
    BOUND_REPORT_MIN_READER_VERSION
}

/// Errors returned while binding, persisting, or re-verifying a WAL-bound report.
#[derive(Debug, thiserror::Error)]
pub enum ReportBindingError {
    #[error("unsafe verification path: {reason}")]
    UnsafePath { reason: String },
    #[error("no committed mutation WAL entry exists for task '{task_id}'")]
    NoCommittedWalEntry { task_id: String },
    #[error(
        "committed WAL entry seq {wal_seq} for task '{task_id}' lacks after_sha256"
    )]
    MissingCommittedDigest { task_id: String, wal_seq: WalSeq },
    #[error(
        "artifact digest {observed} does not match WAL last_committed after_sha256 {expected}"
    )]
    WalDigestMismatch {
        expected: ContentDigest,
        observed: ContentDigest,
    },
    #[error(
        "report wal_seq {report_seq} does not match WAL last_committed seq {committed_seq}"
    )]
    WalSequenceMismatch {
        committed_seq: WalSeq,
        report_seq: WalSeq,
    },
    #[error(
        "artifact path '{observed}' does not match WAL last_committed target_path '{expected}'"
    )]
    WalTargetPathMismatch { expected: String, observed: String },
    #[error("verification report '{run_id}' was not found")]
    ReportNotFound { run_id: String },
    #[error("store error: {0}")]
    Store(#[from] StoreError),
    #[error("I/O error: {0}")]
    Io(#[from] io::Error),
    #[error("serialization error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Result of re-verifying a persisted [`VerifyReportRecord`] against live disk
/// bytes and the task's current mutation WAL sequence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FreshnessVerdict {
    /// Report is fresh (exact byte digest and WAL match) and every check passed.
    FreshPassed(VerifyReportRecord),
    /// Report is fresh, but failed, unknown, skipped, or empty.
    FreshNotPassed(VerifyReportRecord),
    /// Report was invalidated (even a 1-byte artifact edit or newer WAL write).
    Stale {
        report: VerifyReportRecord,
        reason: ReportStaleReason,
    },
}

fn validate_safe_slot_segment(
    label: &str,
    raw: &str,
) -> Result<(), ReportBindingError> {
    let bad_char = raw.chars().any(|ch| {
        ch.is_control()
            || matches!(
                ch,
                '/' | '\\' | '\0' | ':' | '<' | '>' | '"' | '|' | '?' | '*'
            )
    });
    let mut comps = Path::new(raw).components();
    let is_single_normal = matches!(
        (comps.next(), comps.next()),
        (Some(Component::Normal(seg)), None) if seg == OsStr::new(raw)
    );
    if raw.is_empty()
        || raw == "."
        || raw == ".."
        || bad_char
        || raw.ends_with(['.', ' '])
        || !is_single_normal
        || flowy_agent_core::tools::has_reserved_device_component(Path::new(
            raw,
        ))
    {
        return Err(ReportBindingError::UnsafePath {
            reason: format!("invalid {label} segment '{raw}'"),
        });
    }
    Ok(())
}

/// Returns `true` strictly when `a` and `b` are lexically safe, reparse-safe
/// existing files that canonicalize to the same target path.
#[must_use]
pub fn paths_match_normalized(a: &Path, b: &Path) -> bool {
    let normalize = |path: &Path| -> Option<PathBuf> {
        let abs = if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::path::absolute(path).ok()?
        };
        if is_lexical_unsafe_path(&abs) || has_unsafe_reparse_ancestor(&abs) {
            return None;
        }
        let canon = flowy_core::fs::canonicalize(&abs).ok()?;
        let stripped = strip_verbatim_prefix(&canon);
        if has_unsafe_reparse_ancestor(&stripped) {
            return None;
        }
        Some(stripped)
    };
    let (Some(na), Some(nb)) = (normalize(a), normalize(b)) else {
        return false;
    };
    #[cfg(windows)]
    {
        na.to_string_lossy().to_lowercase()
            == nb.to_string_lossy().to_lowercase()
    }
    #[cfg(not(windows))]
    {
        na == nb
    }
}

/// Best-effort sync of the `.flowy/reports/<task_id>/<run_id>.json` mirror
/// whenever a bound report is observed or marked stale.
pub fn sync_stale_report_mirror(
    report_root: Option<&Path>,
    artifact_path: &Path,
    record: &VerifyReportRecord,
) {
    let Some(root) = report_root else {
        return;
    };
    let Ok(slot_path) =
        reserved_report_slot_path(root, &record.task_id, &record.run_id)
    else {
        return;
    };
    let envelope = PersistedBoundReport {
        schema_version: BOUND_REPORT_SCHEMA_VERSION,
        min_reader_version: BOUND_REPORT_MIN_READER_VERSION,
        artifact_path: artifact_path.display().to_string(),
        report: record.clone(),
        recorded_at_ms: i64::try_from(crate::handle::now_ms())
            .unwrap_or(i64::MAX),
    };
    if let Ok(encoded) = serde_json::to_vec_pretty(&envelope) {
        let _ = atomic_write_durable(&slot_path, &encoded);
    }
}

/// Computes the reserved `.flowy/reports/<task_id>/<run_id>.json` slot path.
pub fn reserved_report_slot_path(
    workspace_or_store_root: &Path,
    task_id: &TaskId,
    run_id: &RunId,
) -> Result<PathBuf, ReportBindingError> {
    validate_safe_slot_segment("task_id", task_id.as_str())?;
    validate_safe_slot_segment("run_id", run_id.as_str())?;
    let slot = workspace_or_store_root
        .join(".flowy")
        .join("reports")
        .join(task_id.as_str())
        .join(format!("{}.json", run_id.as_str()));
    ensure_no_symlink_components(&slot)?;
    Ok(slot)
}

fn open_host_verified_file(
    artifact_path: &Path,
) -> Result<flowy_agent_core::safe_file::PinnedFile, ReportBindingError> {
    let abs = if artifact_path.is_absolute() {
        artifact_path.to_path_buf()
    } else {
        std::path::absolute(artifact_path)?
    };
    if is_lexical_unsafe_path(&abs) {
        return Err(ReportBindingError::UnsafePath {
            reason: format!(
                "refusing unsafe path '{}'",
                artifact_path.display()
            ),
        });
    }
    ensure_no_symlink_components(&abs)?;
    let canon = flowy_core::fs::canonicalize(&abs)?;
    ensure_no_symlink_components(&canon)?;
    open_pinned_absolute(&canon).map_err(ReportBindingError::Io)
}

/// Reads an artifact's bytes via an independent host read-only verification
/// handle (non-following pinned handle, capped at [`crate::MAX_ARTIFACT_BYTES`]),
/// completely decoupled from Router fast-lane I/O.
pub fn read_host_verified_bytes(
    artifact_path: &Path,
    max_bytes: u64,
) -> Result<Vec<u8>, ReportBindingError> {
    let pinned = open_host_verified_file(artifact_path)?;
    let meta = pinned.file.metadata()?;
    if meta.len() > max_bytes {
        return Err(ReportBindingError::Io(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("file exceeds maximum size limit ({max_bytes} bytes)"),
        )));
    }
    let mut buf = Vec::with_capacity(
        usize::try_from(meta.len().min(max_bytes)).unwrap_or(0),
    );
    pinned
        .file
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)?;
    if buf.len() as u64 > max_bytes {
        return Err(ReportBindingError::Io(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("file exceeds maximum size limit ({max_bytes} bytes)"),
        )));
    }
    Ok(buf)
}

/// Computes an artifact's `SHA-256` [`ContentDigest`] streaming through an
/// independent host read-only pinned handle.
pub fn compute_host_verified_digest(
    artifact_path: &Path,
) -> Result<ContentDigest, ReportBindingError> {
    let mut pinned = open_host_verified_file(artifact_path)?;
    let meta = pinned.file.metadata()?;
    if meta.len() > crate::MAX_ARTIFACT_BYTES {
        return Err(ReportBindingError::Io(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "file exceeds maximum size limit ({} bytes)",
                crate::MAX_ARTIFACT_BYTES
            ),
        )));
    }
    let mut hasher = Sha256::new();
    let mut buf = vec![0_u8; 64 * 1024];
    let mut total = 0_u64;
    loop {
        let n = pinned.file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > crate::MAX_ARTIFACT_BYTES {
            return Err(ReportBindingError::Io(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "file exceeds maximum size limit ({} bytes)",
                    crate::MAX_ARTIFACT_BYTES
                ),
            )));
        }
        hasher.update(&buf[..n]);
    }
    let digest = hasher.finalize();
    Ok(ContentDigest::from_hex(&format!("{digest:x}"))?)
}

/// Binds `report` strictly to `WAL.last_committed.after_sha256` and live disk
/// bytes, persists it into `RuntimeStore` via `with_short_write_tx`, and writes
/// the durable JSON envelope to `.flowy/reports/<task_id>/<run_id>.json`.
pub fn bind_and_persist_report(
    store: &RuntimeStore,
    report_root: &Path,
    artifact_path: &Path,
    report: &VerifyReportRecord,
    now_ms: i64,
) -> Result<(VerifyReportRecord, PathBuf), ReportBindingError> {
    let wal_entries = store.list_mutation_wal(&report.task_id)?;
    let last_committed = wal_entries
        .iter()
        .rev()
        .find(|entry| {
            entry.intent_state == WalIntentState::Committed
                && paths_match_normalized(
                    Path::new(&entry.target_path),
                    artifact_path,
                )
        })
        .or_else(|| {
            wal_entries
                .iter()
                .rev()
                .find(|entry| entry.intent_state == WalIntentState::Committed)
        })
        .ok_or_else(|| ReportBindingError::NoCommittedWalEntry {
            task_id: report.task_id.as_str().to_owned(),
        })?;
    let committed_digest = last_committed.after_sha256.ok_or_else(|| {
        ReportBindingError::MissingCommittedDigest {
            task_id: report.task_id.as_str().to_owned(),
            wal_seq: last_committed.wal_seq,
        }
    })?;
    if report.wal_seq != last_committed.wal_seq {
        return Err(ReportBindingError::WalSequenceMismatch {
            committed_seq: last_committed.wal_seq,
            report_seq: report.wal_seq,
        });
    }
    if !paths_match_normalized(
        Path::new(&last_committed.target_path),
        artifact_path,
    ) {
        return Err(ReportBindingError::WalTargetPathMismatch {
            expected: last_committed.target_path.clone(),
            observed: artifact_path.display().to_string(),
        });
    }
    if report.artifact_sha256 != committed_digest {
        return Err(ReportBindingError::WalDigestMismatch {
            expected: committed_digest,
            observed: report.artifact_sha256,
        });
    }
    let live_digest = compute_host_verified_digest(artifact_path)?;
    if live_digest != committed_digest {
        return Err(ReportBindingError::WalDigestMismatch {
            expected: committed_digest,
            observed: live_digest,
        });
    }

    let artifact_path_str = artifact_path.to_string_lossy();
    let persisted = store.with_short_write_tx(|tx| {
        tx.save_verify_report_for_path(
            report,
            Some(artifact_path_str.as_ref()),
            now_ms,
        )
    })?;
    let slot_path = reserved_report_slot_path(
        report_root,
        &persisted.task_id,
        &persisted.run_id,
    )?;
    let envelope = PersistedBoundReport {
        schema_version: BOUND_REPORT_SCHEMA_VERSION,
        min_reader_version: BOUND_REPORT_MIN_READER_VERSION,
        artifact_path: artifact_path.display().to_string(),
        report: persisted.clone(),
        recorded_at_ms: now_ms,
    };
    let encoded = serde_json::to_vec_pretty(&envelope)?;
    atomic_write_durable(&slot_path, &encoded)?;
    Ok((persisted, slot_path))
}

/// Persists a live four-state [`VerifyReportRecord`] into both `RuntimeStore`
/// and `.flowy/reports/<task_id>/<run_id>.json`.
///
/// When `mutation_wal` holds a matching committed write for `artifact_path`,
/// delegates strictly to [`bind_and_persist_report`]. When verifying a
/// pre-existing or non-WAL file (zero matching committed WAL entries), binds to
/// the live host-verified SHA-256 digest and current WAL sequence so any
/// subsequent 1-byte disk edit or WAL write still flips the report `Stale`.
pub fn persist_live_verify_report(
    store: &RuntimeStore,
    report_root: &Path,
    artifact_path: &Path,
    run_id: &RunId,
    task_id: &TaskId,
    outcomes: Vec<flowy_agent_store::NamedCheckOutcome>,
    now_ms: i64,
) -> Result<(VerifyReportRecord, PathBuf), ReportBindingError> {
    let live_digest = compute_host_verified_digest(artifact_path)?;
    let wal_entries = store.list_mutation_wal(task_id)?;
    let last_committed = wal_entries.iter().rev().find(|entry| {
        entry.intent_state == WalIntentState::Committed
            && paths_match_normalized(
                Path::new(&entry.target_path),
                artifact_path,
            )
    });
    if let Some(committed) = last_committed
        && committed.after_sha256 == Some(live_digest)
    {
        let record = VerifyReportRecord {
            run_id: run_id.clone(),
            task_id: task_id.clone(),
            artifact_sha256: live_digest,
            wal_seq: committed.wal_seq,
            outcomes,
            stale_reason: None,
        };
        return bind_and_persist_report(
            store,
            report_root,
            artifact_path,
            &record,
            now_ms,
        );
    }

    // Non-WAL / externally updated artifact fallback: bind ONLY to the latest
    // active (`Committed`/`Prepared`) WAL sequence targeting `artifact_path`
    // itself, or `WalSeq::ZERO` when `artifact_path` has no WAL entry. NEVER
    // bind to an unrelated sibling file's `wal_seq`.
    let own_wal_seq = wal_entries
        .iter()
        .rev()
        .find(|entry| {
            matches!(
                entry.intent_state,
                WalIntentState::Committed | WalIntentState::Prepared
            ) && paths_match_normalized(
                Path::new(&entry.target_path),
                artifact_path,
            )
        })
        .map_or(WalSeq::ZERO, |entry| entry.wal_seq);
    let record = VerifyReportRecord {
        run_id: run_id.clone(),
        task_id: task_id.clone(),
        artifact_sha256: live_digest,
        wal_seq: own_wal_seq,
        outcomes,
        stale_reason: None,
    };
    let artifact_path_str = artifact_path.to_string_lossy();
    let persisted = store.with_short_write_tx(|tx| {
        tx.save_verify_report_for_path(
            &record,
            Some(artifact_path_str.as_ref()),
            now_ms,
        )
    })?;
    let slot_path = reserved_report_slot_path(
        report_root,
        &persisted.task_id,
        &persisted.run_id,
    )?;
    let envelope = PersistedBoundReport {
        schema_version: BOUND_REPORT_SCHEMA_VERSION,
        min_reader_version: BOUND_REPORT_MIN_READER_VERSION,
        artifact_path: artifact_path.display().to_string(),
        report: persisted.clone(),
        recorded_at_ms: now_ms,
    };
    let encoded = serde_json::to_vec_pretty(&envelope)?;
    atomic_write_durable(&slot_path, &encoded)?;
    Ok((persisted, slot_path))
}

/// Re-verifies a persisted report against the live artifact file (independent
/// host read-only handle) and the latest WAL sequence.
///
/// Even a 1-byte modification marks the entire report stale both in memory and
/// durably inside `RuntimeStore` (and `.flowy/reports/` if `report_root` is supplied).
pub fn verify_report_freshness(
    store: &RuntimeStore,
    report_root: Option<&Path>,
    run_id: &RunId,
    artifact_path: &Path,
) -> Result<FreshnessVerdict, ReportBindingError> {
    let mut record = store.get_verify_report(run_id)?.ok_or_else(|| {
        ReportBindingError::ReportNotFound {
            run_id: run_id.as_str().to_owned(),
        }
    })?;
    if let Some(reason) = record.stale_reason.clone() {
        sync_stale_report_mirror(report_root, artifact_path, &record);
        return Ok(FreshnessVerdict::Stale {
            report: record,
            reason,
        });
    }

    let wal_entries = store.list_mutation_wal(&record.task_id)?;
    let current_wal_seq = wal_entries
        .iter()
        .rev()
        .find(|entry| {
            matches!(
                entry.intent_state,
                WalIntentState::Prepared | WalIntentState::Committed
            ) && paths_match_normalized(
                Path::new(&entry.target_path),
                artifact_path,
            )
        })
        .map_or(WalSeq::ZERO, |entry| entry.wal_seq);
    let observed_digest = compute_host_verified_digest(artifact_path)?;
    let mut became_stale =
        record.invalidate_if_mutated(&observed_digest, current_wal_seq);
    if !became_stale
        && record.wal_seq > WalSeq::ZERO
        && wal_entries.iter().any(|entry| {
            entry.wal_seq == record.wal_seq
                && entry.intent_state == WalIntentState::RolledBack
                && paths_match_normalized(
                    Path::new(&entry.target_path),
                    artifact_path,
                )
        })
    {
        record.stale_reason =
            Some(ReportStaleReason::ArtifactModifiedAfterVerify {
                expected: record.artifact_sha256,
                observed: observed_digest,
            });
        became_stale = true;
    }

    if became_stale && let Some(reason) = record.stale_reason.clone() {
        store.with_short_write_tx(|tx| {
            tx.mark_verify_report_stale(run_id, &reason)
        })?;
        sync_stale_report_mirror(report_root, artifact_path, &record);
        return Ok(FreshnessVerdict::Stale {
            report: record,
            reason,
        });
    }

    if record.is_fully_passed() {
        Ok(FreshnessVerdict::FreshPassed(record))
    } else {
        Ok(FreshnessVerdict::FreshNotPassed(record))
    }
}
