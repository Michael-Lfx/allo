//! Delivery gate facade: the only way an artifact leaves the host.
//!
//! The gate re-reads its own verification report, recomputes the artifact
//! hash from the bytes it is about to send, and writes an append-only audit
//! trail (`verify` / `deliver_blocked` / `deliver_override` / `deliver`).
//! A blocked delivery never calls the sender.

mod audit_log;
mod bound_verdict_gate;
mod exemption_policy;
mod host_done_gate;
mod journal_cache;
mod jsonl_journal;
mod override_gate;
mod receipt_gate;

#[cfg(test)]
use std::io::Write;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::sync::PoisonError;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub use self::audit_log::OverrideIndex;
pub use self::bound_verdict_gate::{
    BoundDeliveryGateVerdict, BoundReportBinding, DELIVERY_REPORT_STALE,
};
pub use self::exemption_policy::{
    EXEMPT_NO_VERIFIER_V0, EXEMPT_NO_VERIFIER_V0_EXTENSIONS,
    exemption_code_for_path,
};
pub use self::host_done_gate::{HostDoneGateRequest, HostDoneVerdict};
#[cfg(test)]
use self::journal_cache::{
    CachedKind, JournalBoundaryDigest, JsonlCacheEntry, MAX_CACHE_ENTRIES,
    ReplayStats, cache_get, cache_insert, cache_invalidate, cache_registry,
    take_replay_stats,
};

/// One verification finding, as reported by `verify_deck` / `verify_artifact`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Issue {
    pub code: String,
    pub field: String,
}

/// A persisted verification report. Keyed by artifact path; the hash inside
/// is what the gate re-checks before delivering.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub id: String,
    pub artifact_path: String,
    pub artifact_hash: String,
    pub ok: bool,
    pub issues: Vec<Issue>,
    pub at_ms: u64,
    /// Work-contract revision verified by this report, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contract_revision: Option<u32>,
    /// Cached canonical lookup key for `artifact_path`, avoiding repeated
    /// filesystem canonicalization when scanning `reports.jsonl`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub artifact_key: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockReason {
    MissingReport,
    VerificationFailed,
    HashMismatch,
    ContractRevisionMismatch,
}

impl BlockReason {
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::MissingReport => "DELIVERY_NOT_VERIFIED",
            Self::VerificationFailed => "DELIVERY_VERIFICATION_FAILED",
            Self::HashMismatch => "DELIVERY_ARTIFACT_CHANGED",
            Self::ContractRevisionMismatch => {
                "DELIVERY_CONTRACT_REVISION_MISMATCH"
            }
        }
    }
}

/// One unresolved `deliver_intent` record found in `delivery/events.jsonl`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct InDoubtDelivery {
    pub delivery_id: String,
    pub artifact_path: String,
    pub artifact_hash: String,
    pub at_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeliveryOutcome {
    pub delivery_id: String,
    pub delivered: bool,
    pub blocked: Option<BlockReason>,
    pub report_id: Option<String>,
    pub override_used: bool,
    pub exemption_code: Option<&'static str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeliveryResult<T> {
    pub outcome: DeliveryOutcome,
    pub value: Option<T>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum AuditEvent {
    Verify {
        delivery_id: String,
        report_id: String,
        artifact_path: String,
        artifact_hash: String,
        ok: bool,
        issues: Vec<Issue>,
        at_ms: u64,
    },
    DeliverBlocked {
        delivery_id: String,
        artifact_path: String,
        artifact_hash: String,
        code: String,
        issues: Vec<Issue>,
        at_ms: u64,
    },
    DeliverExempt {
        delivery_id: String,
        artifact_path: String,
        artifact_hash: String,
        exemption_code: String,
        at_ms: u64,
    },
    DeliverOverride {
        delivery_id: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        report_id: String,
        artifact_path: String,
        artifact_hash: String,
        code: String,
        at_ms: u64,
    },
    DeliverIntent {
        delivery_id: String,
        artifact_path: String,
        artifact_hash: String,
        at_ms: u64,
    },
    DeliverAborted {
        delivery_id: String,
        artifact_path: String,
        artifact_hash: String,
        reason: String,
        at_ms: u64,
    },
    Deliver {
        delivery_id: String,
        artifact_path: String,
        artifact_hash: String,
        at_ms: u64,
    },
}

/// Append-only store for reports and delivery events, rooted at the store
/// directory (typically `<store>/delivery`).
#[derive(Clone, Debug)]
pub struct DeliveryStore {
    root: PathBuf,
}

impl DeliveryStore {
    /// Check a stored event before rewriting it during data migration.
    #[must_use]
    pub fn is_valid_audit_event(bytes: &[u8]) -> bool {
        serde_json::from_slice::<AuditEvent>(bytes).is_ok()
    }

    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    fn reports_path(&self) -> PathBuf {
        self.root.join("reports.jsonl")
    }

    fn events_path(&self) -> PathBuf {
        self.root.join("events.jsonl")
    }
}

/// Read a regular file into memory with strict safety bounds:
/// - rejects Windows reserved device names (`CON`, `NUL`, `AUX`, `COM1`..`LPT9`),
/// - rejects non-regular files (directories, Unix FIFOs, device nodes, symlinks/reparse points),
/// - caps bytes read at `max_bytes` (checked both via metadata and `Read::take`).
pub(crate) fn read_regular_file_bounded(
    path: &Path,
    max_bytes: u64,
) -> io::Result<Vec<u8>> {
    if crate::handle::has_reserved_device_component(path) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "reserved device path refused",
        ));
    }
    let os_path = flowy_core::persistence::windows_extended_path(path);
    let meta = std::fs::symlink_metadata(&os_path)?;
    if !meta.is_file()
        || meta.file_type().is_symlink()
        || flowy_agent_core::tools::is_windows_reparse_point(&meta)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path is not a regular file",
        ));
    }
    if meta.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("file exceeds maximum size limit ({max_bytes} bytes)"),
        ));
    }
    let file = std::fs::File::open(&os_path)?;
    let mut buf = Vec::with_capacity(
        usize::try_from(meta.len().min(max_bytes)).unwrap_or(0),
    );
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut buf)?;
    if buf.len() as u64 > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("file exceeds maximum size limit ({max_bytes} bytes)"),
        ));
    }
    Ok(buf)
}

/// Verify that `path` points to a non-reserved regular file without loading its
/// bytes into memory.
pub(crate) fn verify_regular_file_exists(path: &Path) -> io::Result<()> {
    if crate::handle::has_reserved_device_component(path) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "reserved device path refused",
        ));
    }
    let os_path = flowy_core::persistence::windows_extended_path(path);
    let meta = std::fs::symlink_metadata(&os_path)?;
    if !meta.is_file()
        || meta.file_type().is_symlink()
        || flowy_agent_core::tools::is_windows_reparse_point(&meta)
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path is not a regular file",
        ));
    }
    Ok(())
}

/// Stream-hash a regular file in fixed 64 KiB chunks with strict size and
/// cancellation bounds, rejecting symlinks, reparse points, and device names.
pub(crate) fn hash_regular_file_streaming(
    path: &Path,
    max_bytes: u64,
    signal: Option<&flowy_agent_core::CancelToken>,
) -> io::Result<String> {
    verify_regular_file_exists(path)?;
    let os_path = flowy_core::persistence::windows_extended_path(path);
    let meta = std::fs::symlink_metadata(&os_path)?;
    if meta.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("file exceeds maximum size limit ({max_bytes} bytes)"),
        ));
    }
    let mut file = std::fs::File::open(&os_path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "path is not a regular file",
        ));
    }
    let mut hasher = Sha256::new();
    let mut buf = vec![0_u8; 64 * 1024];
    let mut total = 0_u64;
    loop {
        if signal.is_some_and(flowy_agent_core::CancelToken::is_cancelled) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "hashing cancelled",
            ));
        }
        let read = file.read(&mut buf)?;
        if read == 0 {
            break;
        }
        total = total.saturating_add(read as u64);
        if total > max_bytes {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("file exceeds maximum size limit ({max_bytes} bytes)"),
            ));
        }
        hasher.update(&buf[..read]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

#[allow(clippy::redundant_pub_crate)]
pub(crate) fn artifact_key(path: &Path) -> String {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    let resolved = std::fs::canonicalize(
        flowy_core::persistence::windows_extended_path(&normalized),
    )
    .unwrap_or_else(|_| {
        if let (Some(parent), Some(name)) =
            (normalized.parent(), normalized.file_name())
            && let Ok(canon_parent) = std::fs::canonicalize(
                flowy_core::persistence::windows_extended_path(parent),
            )
        {
            canon_parent.join(name)
        } else {
            normalized
        }
    });
    let slash = resolved.to_string_lossy().replace('\\', "/");
    #[cfg(windows)]
    {
        slash.to_lowercase()
    }
    #[cfg(not(windows))]
    {
        slash
    }
}

#[allow(clippy::redundant_pub_crate)]
pub(crate) fn hash_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    format!("{:x}", hasher.finalize())
}

fn next_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

#[cfg(test)]
mod bound_verdict_tests;

#[cfg(test)]
#[path = "delivery_tests.rs"]
mod tests;
