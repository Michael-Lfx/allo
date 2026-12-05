//! Delivery gate: the only way an artifact leaves the host.
//!
//! The gate re-reads its own verification report, recomputes the artifact
//! hash from the bytes it is about to send, and writes an append-only audit
//! trail (`verify` / `deliver_blocked` / `deliver_override` / `deliver`).
//! A blocked delivery never calls the sender.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::SystemTime;

const BOUNDARY_SLICE_BYTES: usize = 4096;
const MAX_CACHE_ENTRIES: usize = 64;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Explicit V0 exemption code for known non-deck formats whose dedicated
/// structural verifiers have not been wired yet (`BLOCKED.md` §4).
pub const EXEMPT_NO_VERIFIER_V0: &str = "EXEMPT_NO_VERIFIER_V0";

/// One verification finding, as reported by `verify_deck`.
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

/// Check whether a persisted report's `contract_revision` is stale relative to
/// the turn's `expected_revision`.
///
/// Any explicitly tagged report whose revision differs from `expected` is
/// blocked. Legacy/untagged reports (`None`) remain compatible with initial
/// `rev = 1` turns, but are blocked as soon as the contract evolves (`>= 2`).
const fn contract_revision_mismatched(
    report_revision: Option<u32>,
    expected_revision: Option<u32>,
) -> bool {
    let Some(expected) = expected_revision else {
        return false;
    };
    match report_revision {
        Some(actual) => actual != expected,
        None => expected > 1,
    }
}

/// Read a regular file into memory with strict safety bounds:
/// - rejects Windows reserved device names (`CON`, `NUL`, `AUX`, `COM1`..`LPT9`),
/// - rejects non-regular files (directories, Unix FIFOs, device nodes),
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
    let meta = std::fs::symlink_metadata(path)?;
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
    let file = std::fs::File::open(path)?;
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
    let meta = std::fs::symlink_metadata(path)?;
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
    let meta = std::fs::symlink_metadata(path)?;
    if meta.len() > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("file exceeds maximum size limit ({max_bytes} bytes)"),
        ));
    }
    let mut file = std::fs::File::open(path)?;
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

/// Known formats that explicitly pass under [`EXEMPT_NO_VERIFIER_V0`] when no
/// verification report exists yet. `.pptx` and unknown extensions return `None`.
#[must_use]
pub fn exemption_code_for_path(artifact: &Path) -> Option<&'static str> {
    let ext = artifact
        .extension()
        .and_then(|ext| ext.to_str())?
        .to_ascii_lowercase();
    match ext.as_str() {
        "csv" | "pdf" | "md" | "txt" | "json" | "html" => {
            Some(EXEMPT_NO_VERIFIER_V0)
        }
        _ => None,
    }
}

fn overridden_hashes_from_events(events: &[AuditEvent]) -> BTreeSet<String> {
    let mut overridden_ids = BTreeSet::new();
    for event in events {
        if let AuditEvent::DeliverOverride { delivery_id, .. } = event {
            overridden_ids.insert(delivery_id.as_str());
        }
    }
    if overridden_ids.is_empty() {
        return BTreeSet::new();
    }
    events
        .iter()
        .filter_map(|event| match event {
            AuditEvent::Deliver {
                delivery_id,
                artifact_hash,
                ..
            } if overridden_ids.contains(delivery_id.as_str()) => {
                Some(artifact_hash.clone())
            }
            _ => None,
        })
        .collect()
}

fn override_index_from_events(events: &[AuditEvent]) -> OverrideIndex {
    let delivered_ids: BTreeSet<&str> = events
        .iter()
        .filter_map(|event| match event {
            AuditEvent::Deliver { delivery_id, .. } => {
                Some(delivery_id.as_str())
            }
            _ => None,
        })
        .collect();
    if delivered_ids.is_empty() {
        return OverrideIndex::default();
    }
    let mut by_report_id = BTreeSet::new();
    let mut legacy_by_key_hash = BTreeSet::new();
    let mut legacy_hashes = BTreeSet::new();
    for event in events {
        if let AuditEvent::DeliverOverride {
            delivery_id,
            report_id,
            artifact_path,
            artifact_hash,
            ..
        } = event
            && delivered_ids.contains(delivery_id.as_str())
        {
            if report_id.is_empty() {
                if !artifact_path.is_empty() && !artifact_hash.is_empty() {
                    legacy_by_key_hash.insert((
                        artifact_key(Path::new(artifact_path)),
                        artifact_hash.clone(),
                    ));
                }
                if !artifact_hash.is_empty() {
                    legacy_hashes.insert(artifact_hash.clone());
                }
            } else {
                by_report_id.insert(report_id.clone());
            }
        }
    }
    OverrideIndex {
        by_report_id,
        legacy_by_key_hash,
        legacy_hashes,
    }
}

/// Pre-indexed snapshot of completed override deliveries loaded in one pass
/// over `events.jsonl`.
#[derive(Clone, Debug, Default)]
pub struct OverrideIndex {
    by_report_id: BTreeSet<String>,
    legacy_by_key_hash: BTreeSet<(String, String)>,
    legacy_hashes: BTreeSet<String>,
}

impl OverrideIndex {
    #[must_use]
    pub fn report_was_overridden(
        &self,
        report_id: &str,
        artifact_path: &str,
        artifact_hash: &str,
    ) -> bool {
        if !report_id.is_empty() && self.by_report_id.contains(report_id) {
            return true;
        }
        if !artifact_path.is_empty() && !artifact_hash.is_empty() {
            let key = artifact_key(Path::new(artifact_path));
            if self
                .legacy_by_key_hash
                .contains(&(key, artifact_hash.to_owned()))
            {
                return true;
            }
        }
        report_id.is_empty()
            && artifact_path.is_empty()
            && !artifact_hash.is_empty()
            && self.legacy_hashes.contains(artifact_hash)
    }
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

    fn append_json<T: Serialize>(path: &Path, value: &T) -> io::Result<()> {
        let lock = store_lock(path);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        Self::append_json_locked(path, value)
    }

    fn append_json_locked<T: Serialize>(
        path: &Path,
        value: &T,
    ) -> io::Result<()> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let cache_key = normalize_cache_path(path);
        ensure_trailing_newline(path, &cache_key)?;
        let line = serde_json::to_string(value)
            .map_err(|error| io::Error::other(error.to_string()))?;
        let res = (|| {
            let mut file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)?;
            writeln!(file, "{line}")?;
            file.flush()?;
            file.sync_all()
        })();
        cache_invalidate(&cache_key);
        res
    }

    /// Persist a verification report for already-parsed `bytes`, binding the
    /// recorded SHA-256 directly to the bytes that were verified (no re-open).
    pub fn record_report_bytes(
        &self,
        artifact: &Path,
        bytes: &[u8],
        issues: Vec<Issue>,
        now_ms: u64,
    ) -> io::Result<Report> {
        self.record_report_bytes_with_revision(
            artifact, bytes, issues, None, now_ms,
        )
    }

    /// Persist a verification report for already-parsed `bytes`, optionally
    /// tagged with the host `WorkContract` revision it was verified against.
    pub fn record_report_bytes_with_revision(
        &self,
        artifact: &Path,
        bytes: &[u8],
        issues: Vec<Issue>,
        contract_revision: Option<u32>,
        now_ms: u64,
    ) -> io::Result<Report> {
        let artifact_hash = hash_bytes(bytes);
        let report_id = format!("report-{}-{}", now_ms, next_id());
        let report = Report {
            id: report_id.clone(),
            artifact_path: artifact.display().to_string(),
            artifact_hash: artifact_hash.clone(),
            ok: issues.is_empty(),
            issues,
            at_ms: now_ms,
            contract_revision,
            artifact_key: artifact_key(artifact),
        };
        Self::append_json(&self.reports_path(), &report)?;
        Self::append_json(
            &self.events_path(),
            &AuditEvent::Verify {
                delivery_id: String::new(),
                report_id,
                artifact_path: report.artifact_path.clone(),
                artifact_hash,
                ok: report.ok,
                issues: report.issues.clone(),
                at_ms: now_ms,
            },
        )?;
        Ok(report)
    }

    /// Persist a verification report and its `verify` event.
    pub fn record_report(
        &self,
        artifact: &Path,
        issues: Vec<Issue>,
        now_ms: u64,
    ) -> io::Result<Report> {
        let bytes =
            read_regular_file_bounded(artifact, crate::MAX_ARTIFACT_BYTES)?;
        self.record_report_bytes(artifact, &bytes, issues, now_ms)
    }

    /// Latest persisted report for `artifact`, if any.
    ///
    /// A truncated final line is tolerated, while an unparseable **interior**
    /// line invalidates any earlier report for `artifact` so corrupted failure
    /// records can never fall back to a prior passing report (fail-closed).
    pub fn latest_report(&self, artifact: &Path) -> io::Result<Option<Report>> {
        let key = artifact_key(artifact);
        let path = self.reports_path();
        let lock = store_lock(&path);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        Self::latest_report_locked(&path, &key)
    }

    fn latest_report_locked(
        path: &Path,
        key: &str,
    ) -> io::Result<Option<Report>> {
        let cache_key = normalize_cache_path(path);
        let mut file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                cache_invalidate(&cache_key);
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        let meta = file.metadata()?;
        let file_len = meta.len();
        let file_modified = meta.modified().ok();

        if let Some(mut entry) = cache_get(&cache_key)
            && let CachedKind::Reports { latest_by_key } = &mut entry.kind
            && file_len >= entry.meta.parsed_len
            && verify_boundary_slices(
                &mut file,
                entry.meta.parsed_len,
                &entry.meta.head,
                &entry.meta.tail,
            )?
        {
            if file_len == entry.meta.parsed_len {
                if file_modified.is_some()
                    && file_modified == entry.meta.modified
                {
                    #[cfg(test)]
                    record_replay_stat(ReplayStatKind::CacheHit);
                    return Ok(latest_by_key.get(key).cloned());
                }
            } else if !entry.meta.has_unparseable {
                file.seek(SeekFrom::Start(entry.meta.parsed_len))?;
                let mut tail_bytes = Vec::new();
                file.read_to_end(&mut tail_bytes)?;
                if !tail_bytes.is_empty() {
                    let complete_len = tail_bytes
                        .iter()
                        .rposition(|&b| b == b'\n')
                        .map_or(0, |idx| idx + 1);
                    let complete_slice = &tail_bytes[..complete_len];
                    let trailing_fragment = &tail_bytes[complete_len..];
                    let complete_text = String::from_utf8_lossy(complete_slice);
                    let mut parsed_reports = Vec::new();
                    let mut all_valid = true;
                    for line in complete_text
                        .lines()
                        .map(str::trim)
                        .filter(|line| !line.is_empty())
                    {
                        if let Ok(report) = serde_json::from_str::<Report>(line)
                        {
                            parsed_reports.push(report);
                        } else {
                            all_valid = false;
                            break;
                        }
                    }
                    if all_valid {
                        #[cfg(test)]
                        record_replay_stat(ReplayStatKind::TailParse);
                        let mut found = latest_by_key.get(key).cloned();
                        if complete_len > 0 {
                            for report in parsed_reports {
                                latest_by_key
                                    .insert(report_lookup_key(&report), report);
                            }
                            found = latest_by_key.get(key).cloned();
                            entry.meta.parsed_len = entry
                                .meta
                                .parsed_len
                                .saturating_add(complete_len as u64);
                            advance_boundary_slices(
                                &mut entry.meta.head,
                                &mut entry.meta.tail,
                                complete_slice,
                            );
                            entry.meta.modified =
                                if trailing_fragment.is_empty() {
                                    file.metadata()
                                        .ok()
                                        .filter(|m| {
                                            m.len() == entry.meta.parsed_len
                                        })
                                        .and_then(|m| m.modified().ok())
                                } else {
                                    None
                                };
                            cache_insert(cache_key, entry);
                        }
                        if !trailing_fragment.is_empty() {
                            let trailing_text =
                                String::from_utf8_lossy(trailing_fragment);
                            let trimmed = trailing_text.trim();
                            if !trimmed.is_empty()
                                && let Ok(report) =
                                    serde_json::from_str::<Report>(trimmed)
                                && report_lookup_key(&report) == key
                            {
                                found = Some(report);
                            }
                        }
                        return Ok(found);
                    }
                }
            }
        }

        // Fail-closed fallback: invalidate cache and replay from offset 0.
        #[cfg(test)]
        record_replay_stat(ReplayStatKind::FullReplay);
        cache_invalidate(&cache_key);
        file.seek(SeekFrom::Start(0))?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        let after_modified = file
            .metadata()
            .ok()
            .filter(|m| m.len() == bytes.len() as u64)
            .and_then(|m| m.modified().ok());
        let committed_len = bytes
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |idx| idx + 1);
        let trailing_fragment = &bytes[committed_len..];
        let trailing_non_empty =
            !String::from_utf8_lossy(trailing_fragment).trim().is_empty();

        let (latest_by_key, has_unparseable) =
            replay_reports_bytes(path, &bytes[..committed_len]);
        if trailing_non_empty && has_unparseable {
            let (full_map, _) = replay_reports_bytes(path, &bytes);
            return Ok(full_map.get(key).cloned());
        }
        let (head, tail) = compute_boundary_slices(&bytes[..committed_len]);
        cache_insert(
            cache_key,
            JsonlCacheEntry {
                meta: JournalBoundaryDigest {
                    parsed_len: committed_len as u64,
                    head,
                    tail,
                    modified: if trailing_non_empty
                        || committed_len != bytes.len()
                    {
                        None
                    } else {
                        after_modified
                    },
                    has_unparseable,
                },
                kind: CachedKind::Reports {
                    latest_by_key: latest_by_key.clone(),
                },
                last_used_seq: 0,
            },
        );
        let mut found = latest_by_key.get(key).cloned();
        if trailing_non_empty {
            let trailing_text = String::from_utf8_lossy(trailing_fragment);
            let trimmed = trailing_text.trim();
            if let Ok(report) = serde_json::from_str::<Report>(trimmed)
                && report_lookup_key(&report) == key
            {
                found = Some(report);
            }
        }
        Ok(found)
    }

    fn read_events(&self) -> io::Result<Vec<AuditEvent>> {
        Self::read_events_from(&self.events_path())
    }

    fn read_events_from(path: &Path) -> io::Result<Vec<AuditEvent>> {
        let lock = store_lock(path);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        Self::read_events_from_locked(path)
    }

    fn read_events_from_locked(path: &Path) -> io::Result<Vec<AuditEvent>> {
        let cache_key = normalize_cache_path(path);
        let mut file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                cache_invalidate(&cache_key);
                return Ok(Vec::new());
            }
            Err(error) => return Err(error),
        };
        let meta = file.metadata()?;
        let file_len = meta.len();
        let file_modified = meta.modified().ok();

        if let Some(mut entry) = cache_get(&cache_key)
            && let CachedKind::Events { events } = &mut entry.kind
            && file_len >= entry.meta.parsed_len
            && verify_boundary_slices(
                &mut file,
                entry.meta.parsed_len,
                &entry.meta.head,
                &entry.meta.tail,
            )?
        {
            if file_len == entry.meta.parsed_len {
                if file_modified.is_some()
                    && file_modified == entry.meta.modified
                {
                    #[cfg(test)]
                    record_replay_stat(ReplayStatKind::CacheHit);
                    return Ok(events.clone());
                }
            } else if !entry.meta.has_unparseable {
                file.seek(SeekFrom::Start(entry.meta.parsed_len))?;
                let mut tail_bytes = Vec::new();
                file.read_to_end(&mut tail_bytes)?;
                if !tail_bytes.is_empty() {
                    let complete_len = tail_bytes
                        .iter()
                        .rposition(|&b| b == b'\n')
                        .map_or(0, |idx| idx + 1);
                    let complete_slice = &tail_bytes[..complete_len];
                    let trailing_fragment = &tail_bytes[complete_len..];
                    let complete_text = String::from_utf8_lossy(complete_slice);
                    let mut parsed_events = Vec::new();
                    let mut all_valid = true;
                    for line in complete_text
                        .lines()
                        .map(str::trim)
                        .filter(|line| !line.is_empty())
                    {
                        if let Ok(event) =
                            serde_json::from_str::<AuditEvent>(line)
                        {
                            parsed_events.push(event);
                        } else {
                            all_valid = false;
                            break;
                        }
                    }
                    if all_valid {
                        #[cfg(test)]
                        record_replay_stat(ReplayStatKind::TailParse);
                        let mut out = if complete_len > 0 {
                            events.extend(parsed_events);
                            let cloned = events.clone();
                            entry.meta.parsed_len = entry
                                .meta
                                .parsed_len
                                .saturating_add(complete_len as u64);
                            advance_boundary_slices(
                                &mut entry.meta.head,
                                &mut entry.meta.tail,
                                complete_slice,
                            );
                            entry.meta.modified =
                                if trailing_fragment.is_empty() {
                                    file.metadata()
                                        .ok()
                                        .filter(|m| {
                                            m.len() == entry.meta.parsed_len
                                        })
                                        .and_then(|m| m.modified().ok())
                                } else {
                                    None
                                };
                            cache_insert(cache_key, entry);
                            cloned
                        } else {
                            events.clone()
                        };
                        if !trailing_fragment.is_empty() {
                            let trailing_text =
                                String::from_utf8_lossy(trailing_fragment);
                            let trimmed = trailing_text.trim();
                            if !trimmed.is_empty()
                                && let Ok(event) =
                                    serde_json::from_str::<AuditEvent>(trimmed)
                            {
                                out.push(event);
                            }
                        }
                        return Ok(out);
                    }
                }
            }
        }

        // Fail-closed fallback: invalidate cache and replay from offset 0.
        #[cfg(test)]
        record_replay_stat(ReplayStatKind::FullReplay);
        cache_invalidate(&cache_key);
        file.seek(SeekFrom::Start(0))?;
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        let after_modified = file
            .metadata()
            .ok()
            .filter(|m| m.len() == bytes.len() as u64)
            .and_then(|m| m.modified().ok());
        let committed_len = bytes
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |idx| idx + 1);
        let trailing_fragment = &bytes[committed_len..];
        let trailing_non_empty =
            !String::from_utf8_lossy(trailing_fragment).trim().is_empty();

        let (mut events, has_unparseable) =
            replay_events_bytes(&bytes[..committed_len]);
        let (head, tail) = compute_boundary_slices(&bytes[..committed_len]);
        cache_insert(
            cache_key,
            JsonlCacheEntry {
                meta: JournalBoundaryDigest {
                    parsed_len: committed_len as u64,
                    head,
                    tail,
                    modified: if trailing_non_empty
                        || committed_len != bytes.len()
                    {
                        None
                    } else {
                        after_modified
                    },
                    has_unparseable,
                },
                kind: CachedKind::Events {
                    events: events.clone(),
                },
                last_used_seq: 0,
            },
        );
        if trailing_non_empty {
            let trailing_text = String::from_utf8_lossy(trailing_fragment);
            let trimmed = trailing_text.trim();
            if let Ok(event) = serde_json::from_str::<AuditEvent>(trimmed) {
                events.push(event);
            }
        }
        Ok(events)
    }

    /// Return all deliveries currently stuck in doubt (`deliver_intent`
    /// persisted with no subsequent `deliver`), ordered chronologically.
    pub fn in_doubt_deliveries(&self) -> io::Result<Vec<InDoubtDelivery>> {
        let mut pending: BTreeMap<String, InDoubtDelivery> = BTreeMap::new();
        for event in self.read_events()? {
            match event {
                AuditEvent::DeliverIntent {
                    delivery_id,
                    artifact_path,
                    artifact_hash,
                    at_ms,
                } => {
                    pending.insert(
                        delivery_id.clone(),
                        InDoubtDelivery {
                            delivery_id,
                            artifact_path,
                            artifact_hash,
                            at_ms,
                        },
                    );
                }
                AuditEvent::Deliver { delivery_id, .. }
                | AuditEvent::DeliverAborted { delivery_id, .. } => {
                    pending.remove(&delivery_id);
                }
                _ => {}
            }
        }
        let mut list: Vec<InDoubtDelivery> = pending.into_values().collect();
        list.sort_by_key(|item| item.at_ms);
        Ok(list)
    }

    /// All content hashes delivered through an explicit user override
    /// (`deliver_override` + `deliver`), read in a single pass over the audit log.
    pub fn overridden_artifact_hashes(&self) -> io::Result<BTreeSet<String>> {
        let events = self.read_events()?;
        Ok(overridden_hashes_from_events(&events))
    }

    /// Pre-indexed snapshot of completed override deliveries loaded in a single
    /// pass over `events.jsonl`, avoiding N+1 audit log reads across cards.
    pub fn override_index(&self) -> io::Result<OverrideIndex> {
        let events = self.read_events()?;
        Ok(override_index_from_events(&events))
    }

    /// Loads both overridden artifact hashes and [`OverrideIndex`] from one
    /// `events.jsonl` read for batched board snapshots.
    pub(crate) fn overridden_hashes_and_index(
        &self,
    ) -> io::Result<(BTreeSet<String>, OverrideIndex)> {
        let events = self.read_events()?;
        Ok((
            overridden_hashes_from_events(&events),
            override_index_from_events(&events),
        ))
    }

    /// Whether a specific verification report (or, for legacy events lacking
    /// `report_id`, the same `(artifact_key, artifact_hash)`) was delivered via
    /// an explicit user override — preventing cross-session hash collisions
    /// from prematurely marking another session's failed card as overridden.
    pub fn report_was_overridden(
        &self,
        report_id: &str,
        artifact_path: &str,
        artifact_hash: &str,
    ) -> io::Result<bool> {
        Ok(self.override_index()?.report_was_overridden(
            report_id,
            artifact_path,
            artifact_hash,
        ))
    }

    /// Whether any completed delivery for `artifact_hash` bypassed verification
    /// through an explicit user override (`deliver_override` + `deliver`).
    pub fn artifact_was_overridden(
        &self,
        artifact_hash: &str,
    ) -> io::Result<bool> {
        Ok(self.overridden_artifact_hashes()?.contains(artifact_hash))
    }

    /// Confirm a previously staged `deliver_intent` once the artifact has a
    /// visible Library marker. Idempotent per `delivery_id`.
    pub fn confirm_delivered(
        &self,
        delivery_id: &str,
        artifact_path: &str,
        artifact_hash: &str,
        now_ms: u64,
    ) -> io::Result<bool> {
        let path = self.events_path();
        let lock = store_lock(&path);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let events = Self::read_events_from_locked(&path)?;
        if events.iter().any(|event| {
            matches!(event, AuditEvent::Deliver { delivery_id: existing, .. } if existing == delivery_id)
        }) {
            return Ok(false);
        }
        Self::append_json_locked(
            &path,
            &AuditEvent::Deliver {
                delivery_id: delivery_id.to_owned(),
                artifact_path: artifact_path.to_owned(),
                artifact_hash: artifact_hash.to_owned(),
                at_ms: now_ms,
            },
        )?;
        Ok(true)
    }

    /// Explicitly close an unresolved local `deliver_intent` when staging or
    /// pre-commit persistence fails/cancels before any durable Library commit.
    /// Idempotent per `delivery_id` and never overrides a committed `Deliver`.
    pub fn abort_intent(
        &self,
        delivery_id: &str,
        artifact_path: &str,
        artifact_hash: &str,
        reason: &str,
        now_ms: u64,
    ) -> io::Result<bool> {
        if delivery_id.is_empty() {
            return Ok(false);
        }
        let path = self.events_path();
        let lock = store_lock(&path);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let events = Self::read_events_from_locked(&path)?;
        if events.iter().any(|event| {
            matches!(
                event,
                AuditEvent::Deliver { delivery_id: existing, .. }
                    | AuditEvent::DeliverAborted { delivery_id: existing, .. }
                    if existing == delivery_id
            )
        }) {
            return Ok(false);
        }
        Self::append_json_locked(
            &path,
            &AuditEvent::DeliverAborted {
                delivery_id: delivery_id.to_owned(),
                artifact_path: artifact_path.to_owned(),
                artifact_hash: artifact_hash.to_owned(),
                reason: reason.to_owned(),
                at_ms: now_ms,
            },
        )?;
        Ok(true)
    }

    /// Confirm every unresolved `deliver_intent` matching `artifact_hash` once
    /// the corresponding Library marker is durable. Idempotent across restarts.
    pub fn confirm_delivered_by_hash(
        &self,
        artifact_hash: &str,
        now_ms: u64,
    ) -> io::Result<usize> {
        if artifact_hash.is_empty() {
            return Ok(0);
        }
        let path = self.events_path();
        let lock = store_lock(&path);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let mut pending: BTreeMap<String, InDoubtDelivery> = BTreeMap::new();
        for event in Self::read_events_from_locked(&path)? {
            match event {
                AuditEvent::DeliverIntent {
                    delivery_id,
                    artifact_path,
                    artifact_hash: hash,
                    at_ms,
                } => {
                    pending.insert(
                        delivery_id.clone(),
                        InDoubtDelivery {
                            delivery_id,
                            artifact_path,
                            artifact_hash: hash,
                            at_ms,
                        },
                    );
                }
                AuditEvent::Deliver { delivery_id, .. }
                | AuditEvent::DeliverAborted { delivery_id, .. } => {
                    pending.remove(&delivery_id);
                }
                _ => {}
            }
        }
        let mut matching: Vec<InDoubtDelivery> = pending
            .into_values()
            .filter(|item| item.artifact_hash == artifact_hash)
            .collect();
        matching.sort_by_key(|item| item.at_ms);
        let mut confirmed = 0_usize;
        for item in matching {
            Self::append_json_locked(
                &path,
                &AuditEvent::Deliver {
                    delivery_id: item.delivery_id,
                    artifact_path: item.artifact_path,
                    artifact_hash: item.artifact_hash,
                    at_ms: now_ms,
                },
            )?;
            confirmed = confirmed.saturating_add(1);
        }
        Ok(confirmed)
    }

    /// Check a report without sending anything. `None` means the artifact is
    /// clear to leave; `Some(reason)` must block it.
    pub fn check(&self, artifact: &Path) -> io::Result<Option<BlockReason>> {
        self.check_for_revision(artifact, None)
    }

    /// Check a report against both artifact bytes and an optional expected
    /// `WorkContract` revision. A passing report recorded under an older
    /// contract revision is blocked with [`BlockReason::ContractRevisionMismatch`].
    pub fn check_for_revision(
        &self,
        artifact: &Path,
        expected_revision: Option<u32>,
    ) -> io::Result<Option<BlockReason>> {
        let bytes =
            read_regular_file_bounded(artifact, crate::MAX_ARTIFACT_BYTES)?;
        let artifact_hash = hash_bytes(&bytes);
        Ok(match self.latest_report(artifact)? {
            None if exemption_code_for_path(artifact).is_some() => None,
            None => Some(BlockReason::MissingReport),
            Some(report) if !report.ok => Some(BlockReason::VerificationFailed),
            Some(report) if report.artifact_hash != artifact_hash => {
                Some(BlockReason::HashMismatch)
            }
            Some(report)
                if contract_revision_mismatched(
                    report.contract_revision,
                    expected_revision,
                ) =>
            {
                Some(BlockReason::ContractRevisionMismatch)
            }
            Some(_) => None,
        })
    }

    /// Phase-1 staging gate: verify report/hash/exemption, persist
    /// `deliver_intent` before calling `stage`, and leave `deliver` unconfirmed
    /// until the Library delivery marker is durably written.
    pub fn stage_with<T, F>(
        &self,
        artifact: &Path,
        allow_override: bool,
        now_ms: u64,
        stage: F,
    ) -> io::Result<DeliveryResult<T>>
    where
        F: FnOnce(&[u8]) -> io::Result<T>,
    {
        self.stage_with_revision(artifact, allow_override, None, now_ms, stage)
    }

    /// Phase-1 staging gate enforcing `expected_contract_revision` when set.
    pub fn stage_with_revision<T, F>(
        &self,
        artifact: &Path,
        allow_override: bool,
        expected_contract_revision: Option<u32>,
        now_ms: u64,
        stage: F,
    ) -> io::Result<DeliveryResult<T>>
    where
        F: FnOnce(&[u8]) -> io::Result<T>,
    {
        Ok(self
            .stage_with_hash(
                artifact,
                allow_override,
                expected_contract_revision,
                now_ms,
                true,
                stage,
            )?
            .0)
    }

    fn stage_with_hash<T, F>(
        &self,
        artifact: &Path,
        allow_override: bool,
        expected_contract_revision: Option<u32>,
        now_ms: u64,
        abort_on_stage_error: bool,
        stage: F,
    ) -> io::Result<(DeliveryResult<T>, String)>
    where
        F: FnOnce(&[u8]) -> io::Result<T>,
    {
        let delivery_id = format!("delivery-{}-{}", now_ms, next_id());
        let bytes =
            read_regular_file_bounded(artifact, crate::MAX_ARTIFACT_BYTES)?;
        let artifact_hash = hash_bytes(&bytes);
        let report = self.latest_report(artifact)?;
        let exemption = if report.is_none() {
            exemption_code_for_path(artifact)
        } else {
            None
        };
        let blocked = match &report {
            None if exemption.is_some() => None,
            None => Some(BlockReason::MissingReport),
            Some(report) if !report.ok => Some(BlockReason::VerificationFailed),
            Some(report) if report.artifact_hash != artifact_hash => {
                Some(BlockReason::HashMismatch)
            }
            Some(report)
                if contract_revision_mismatched(
                    report.contract_revision,
                    expected_contract_revision,
                ) =>
            {
                Some(BlockReason::ContractRevisionMismatch)
            }
            Some(_) => None,
        };
        let issues = report
            .as_ref()
            .map_or_else(Vec::new, |report| report.issues.clone());
        let report_id = report.as_ref().map(|report| report.id.clone());
        let path_display = artifact.display().to_string();
        if let Some(reason) = blocked {
            Self::append_json(
                &self.events_path(),
                &AuditEvent::DeliverBlocked {
                    delivery_id: delivery_id.clone(),
                    artifact_path: path_display.clone(),
                    artifact_hash: artifact_hash.clone(),
                    code: reason.code().to_owned(),
                    issues,
                    at_ms: now_ms,
                },
            )?;
            if !allow_override {
                tracing::info!(
                    target: "flowy.delivery",
                    delivery_id = %delivery_id,
                    artifact_hash = %artifact_hash,
                    outcome = "blocked",
                    code = reason.code(),
                    "delivery blocked"
                );
                return Ok((
                    DeliveryResult {
                        outcome: DeliveryOutcome {
                            delivery_id,
                            delivered: false,
                            blocked: Some(reason),
                            report_id,
                            override_used: false,
                            exemption_code: None,
                        },
                        value: None,
                    },
                    artifact_hash,
                ));
            }
            Self::append_json(
                &self.events_path(),
                &AuditEvent::DeliverOverride {
                    delivery_id: delivery_id.clone(),
                    report_id: report_id.clone().unwrap_or_default(),
                    artifact_path: path_display.clone(),
                    artifact_hash: artifact_hash.clone(),
                    code: reason.code().to_owned(),
                    at_ms: now_ms,
                },
            )?;
        } else if let Some(exemption_code) = exemption {
            Self::append_json(
                &self.events_path(),
                &AuditEvent::DeliverExempt {
                    delivery_id: delivery_id.clone(),
                    artifact_path: path_display.clone(),
                    artifact_hash: artifact_hash.clone(),
                    exemption_code: exemption_code.to_owned(),
                    at_ms: now_ms,
                },
            )?;
        }
        Self::append_json(
            &self.events_path(),
            &AuditEvent::DeliverIntent {
                delivery_id: delivery_id.clone(),
                artifact_path: path_display.clone(),
                artifact_hash: artifact_hash.clone(),
                at_ms: now_ms,
            },
        )?;
        let value = match stage(&bytes) {
            Ok(value) => value,
            Err(error) => {
                if abort_on_stage_error {
                    let _ = Self::append_json(
                        &self.events_path(),
                        &AuditEvent::DeliverAborted {
                            delivery_id,
                            artifact_path: path_display,
                            artifact_hash,
                            reason: error.to_string(),
                            at_ms: now_ms,
                        },
                    );
                }
                return Err(error);
            }
        };
        Ok((
            DeliveryResult {
                outcome: DeliveryOutcome {
                    delivery_id,
                    delivered: false,
                    blocked,
                    report_id,
                    override_used: blocked.is_some(),
                    exemption_code: exemption,
                },
                value: Some(value),
            },
            artifact_hash,
        ))
    }

    /// Deliver `artifact` through `send`, after checking the report, hash, or
    /// explicit exemption table, recording `deliver_intent` before `send` and
    /// `deliver` after `send` succeeds.
    pub fn deliver_with<T, F>(
        &self,
        artifact: &Path,
        allow_override: bool,
        now_ms: u64,
        send: F,
    ) -> io::Result<DeliveryResult<T>>
    where
        F: FnOnce(&[u8]) -> io::Result<T>,
    {
        let (mut result, artifact_hash) = self.stage_with_hash(
            artifact,
            allow_override,
            None,
            now_ms,
            false,
            send,
        )?;
        if result.value.is_some() {
            let path_display = artifact.display().to_string();
            self.confirm_delivered(
                &result.outcome.delivery_id,
                &path_display,
                &artifact_hash,
                now_ms,
            )?;
            result.outcome.delivered = true;
            tracing::info!(
                target: "flowy.delivery",
                delivery_id = %result.outcome.delivery_id,
                artifact_hash = %artifact_hash,
                outcome = "delivered",
                override_used = result.outcome.override_used,
                exemption_code = result.outcome.exemption_code.unwrap_or(""),
                "delivery sent"
            );
        }
        Ok(result)
    }

    /// Phase-1 staging gate for an explicit user override bound to one verified
    /// report and its exact file hash. Refuses empty or stale
    /// `expected_report_id`, missing reports, and modified files, and leaves
    /// `deliver` unconfirmed until the Library marker is durably written.
    pub fn stage_override_for_report<T, F>(
        &self,
        artifact: &Path,
        expected_report_id: &str,
        now_ms: u64,
        stage: F,
    ) -> io::Result<DeliveryResult<T>>
    where
        F: FnOnce(&[u8]) -> io::Result<T>,
    {
        self.stage_override_for_report_with_revision(
            artifact,
            expected_report_id,
            None,
            now_ms,
            stage,
        )
    }

    /// Revision-aware variant of [`Self::stage_override_for_report`] ensuring
    /// a stale `ok == true` report from an older `WorkContract` revision is
    /// audited with `DeliverBlocked` + `DeliverOverride` (`override_used = true`)
    /// rather than bypassing silently.
    pub fn stage_override_for_report_with_revision<T, F>(
        &self,
        artifact: &Path,
        expected_report_id: &str,
        expected_contract_revision: Option<u32>,
        now_ms: u64,
        stage: F,
    ) -> io::Result<DeliveryResult<T>>
    where
        F: FnOnce(&[u8]) -> io::Result<T>,
    {
        Ok(self
            .stage_override_for_report_with_hash(
                artifact,
                expected_report_id,
                expected_contract_revision,
                now_ms,
                true,
                stage,
            )?
            .0)
    }

    fn stage_override_for_report_with_hash<T, F>(
        &self,
        artifact: &Path,
        expected_report_id: &str,
        expected_contract_revision: Option<u32>,
        now_ms: u64,
        abort_on_stage_error: bool,
        stage: F,
    ) -> io::Result<(DeliveryResult<T>, String)>
    where
        F: FnOnce(&[u8]) -> io::Result<T>,
    {
        let delivery_id = format!("delivery-{}-{}", now_ms, next_id());
        let bytes =
            read_regular_file_bounded(artifact, crate::MAX_ARTIFACT_BYTES)?;
        let artifact_hash = hash_bytes(&bytes);
        let path_display = artifact.display().to_string();
        let report = self.latest_report(artifact)?;
        let hard_block = match &report {
            None => Some(BlockReason::MissingReport),
            Some(report)
                if expected_report_id.trim().is_empty()
                    || report.id != expected_report_id
                    || report.artifact_hash != artifact_hash =>
            {
                Some(BlockReason::HashMismatch)
            }
            Some(_) => None,
        };
        let issues = report
            .as_ref()
            .map_or_else(Vec::new, |report| report.issues.clone());
        let report_id = report.as_ref().map(|report| report.id.clone());
        if let Some(reason) = hard_block {
            Self::append_json(
                &self.events_path(),
                &AuditEvent::DeliverBlocked {
                    delivery_id: delivery_id.clone(),
                    artifact_path: path_display,
                    artifact_hash: artifact_hash.clone(),
                    code: reason.code().to_owned(),
                    issues,
                    at_ms: now_ms,
                },
            )?;
            tracing::info!(
                target: "flowy.delivery",
                delivery_id = %delivery_id,
                artifact_hash = %artifact_hash,
                outcome = "blocked",
                code = reason.code(),
                "override delivery rejected: report missing, empty, or artifact changed"
            );
            return Ok((
                DeliveryResult {
                    outcome: DeliveryOutcome {
                        delivery_id,
                        delivered: false,
                        blocked: Some(reason),
                        report_id,
                        override_used: false,
                        exemption_code: None,
                    },
                    value: None,
                },
                artifact_hash,
            ));
        }
        let report = report.expect("report checked above");
        let revision_mismatched = contract_revision_mismatched(
            report.contract_revision,
            expected_contract_revision,
        );
        let blocked = if !report.ok {
            Some(BlockReason::VerificationFailed)
        } else if revision_mismatched {
            Some(BlockReason::ContractRevisionMismatch)
        } else {
            None
        };
        let override_used = blocked.is_some();
        if let Some(reason) = blocked {
            Self::append_json(
                &self.events_path(),
                &AuditEvent::DeliverBlocked {
                    delivery_id: delivery_id.clone(),
                    artifact_path: path_display.clone(),
                    artifact_hash: artifact_hash.clone(),
                    code: reason.code().to_owned(),
                    issues,
                    at_ms: now_ms,
                },
            )?;
            Self::append_json(
                &self.events_path(),
                &AuditEvent::DeliverOverride {
                    delivery_id: delivery_id.clone(),
                    report_id: report_id.clone().unwrap_or_default(),
                    artifact_path: path_display.clone(),
                    artifact_hash: artifact_hash.clone(),
                    code: reason.code().to_owned(),
                    at_ms: now_ms,
                },
            )?;
        }
        Self::append_json(
            &self.events_path(),
            &AuditEvent::DeliverIntent {
                delivery_id: delivery_id.clone(),
                artifact_path: path_display.clone(),
                artifact_hash: artifact_hash.clone(),
                at_ms: now_ms,
            },
        )?;
        let value = match stage(&bytes) {
            Ok(value) => value,
            Err(error) => {
                if abort_on_stage_error {
                    let _ = Self::append_json(
                        &self.events_path(),
                        &AuditEvent::DeliverAborted {
                            delivery_id,
                            artifact_path: path_display,
                            artifact_hash,
                            reason: error.to_string(),
                            at_ms: now_ms,
                        },
                    );
                }
                return Err(error);
            }
        };
        Ok((
            DeliveryResult {
                outcome: DeliveryOutcome {
                    delivery_id,
                    delivered: false,
                    blocked,
                    report_id,
                    override_used,
                    exemption_code: None,
                },
                value: Some(value),
            },
            artifact_hash,
        ))
    }

    /// Explicit user override bound to one verified report and its exact file
    /// hash (§8.3). Refuses missing reports, empty or stale
    /// `expected_report_id`, and any file whose bytes changed since the report
    /// was recorded.
    pub fn deliver_override_for_report<T, F>(
        &self,
        artifact: &Path,
        expected_report_id: &str,
        now_ms: u64,
        send: F,
    ) -> io::Result<DeliveryResult<T>>
    where
        F: FnOnce(&[u8]) -> io::Result<T>,
    {
        let (mut result, artifact_hash) = self
            .stage_override_for_report_with_hash(
                artifact,
                expected_report_id,
                None,
                now_ms,
                false,
                send,
            )?;
        if result.value.is_some() {
            let path_display = artifact.display().to_string();
            self.confirm_delivered(
                &result.outcome.delivery_id,
                &path_display,
                &artifact_hash,
                now_ms,
            )?;
            result.outcome.delivered = true;
            tracing::info!(
                target: "flowy.delivery",
                delivery_id = %result.outcome.delivery_id,
                artifact_hash = %artifact_hash,
                outcome = "delivered",
                override_used = result.outcome.override_used,
                exemption_code = "",
                "delivery sent"
            );
        }
        Ok(result)
    }
}

#[derive(Clone)]
struct JournalBoundaryDigest {
    parsed_len: u64,
    head: Vec<u8>,
    tail: Vec<u8>,
    modified: Option<SystemTime>,
    has_unparseable: bool,
}

#[derive(Clone)]
enum CachedKind {
    Reports {
        latest_by_key: HashMap<String, Report>,
    },
    Events {
        events: Vec<AuditEvent>,
    },
}

#[derive(Clone)]
struct JsonlCacheEntry {
    meta: JournalBoundaryDigest,
    kind: CachedKind,
    last_used_seq: u64,
}

fn cache_registry() -> &'static Mutex<HashMap<PathBuf, JsonlCacheEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, JsonlCacheEntry>>> =
        OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn next_cache_seq() -> u64 {
    static CACHE_LRU_SEQ: AtomicU64 = AtomicU64::new(1);
    CACHE_LRU_SEQ.fetch_add(1, Ordering::Relaxed)
}

fn cache_get(key: &Path) -> Option<JsonlCacheEntry> {
    let mut map = cache_registry()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let cloned = if let Some(entry) = map.get_mut(key) {
        entry.last_used_seq = next_cache_seq();
        Some(entry.clone())
    } else {
        None
    };
    drop(map);
    cloned
}

fn cache_insert(key: PathBuf, mut entry: JsonlCacheEntry) {
    let mut map = cache_registry()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    if !map.contains_key(&key)
        && map.len() >= MAX_CACHE_ENTRIES
        && let Some(evict_key) = map
            .iter()
            .min_by_key(|(_, val)| val.last_used_seq)
            .map(|(k, _)| k.clone())
    {
        map.remove(&evict_key);
    }
    entry.last_used_seq = next_cache_seq();
    map.insert(key, entry);
}

fn cache_invalidate(key: &Path) {
    cache_registry()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(key);
}

fn normalize_cache_path(path: &Path) -> PathBuf {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut clean = PathBuf::new();
    for component in abs.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                clean.pop();
            }
            other => clean.push(other.as_os_str()),
        }
    }
    let mut tail = Vec::new();
    let mut probe = clean.as_path();
    loop {
        if let Ok(canon) = std::fs::canonicalize(probe) {
            let mut out = canon;
            for seg in tail.into_iter().rev() {
                out.push(seg);
            }
            return out;
        }
        match (probe.parent(), probe.file_name()) {
            (Some(parent), Some(name)) => {
                tail.push(name.to_os_string());
                probe = parent;
            }
            _ => return clean,
        }
    }
}

fn compute_boundary_slices(bytes: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let head_len = bytes.len().min(BOUNDARY_SLICE_BYTES);
    let tail_start = bytes.len().saturating_sub(BOUNDARY_SLICE_BYTES);
    (bytes[..head_len].to_vec(), bytes[tail_start..].to_vec())
}

fn advance_boundary_slices(
    head: &mut Vec<u8>,
    tail: &mut Vec<u8>,
    appended: &[u8],
) {
    if head.len() < BOUNDARY_SLICE_BYTES {
        let need = BOUNDARY_SLICE_BYTES - head.len();
        head.extend_from_slice(&appended[..appended.len().min(need)]);
    }
    if appended.len() >= BOUNDARY_SLICE_BYTES {
        *tail = appended[appended.len() - BOUNDARY_SLICE_BYTES..].to_vec();
    } else {
        let mut combined = Vec::with_capacity(
            (tail.len() + appended.len()).min(BOUNDARY_SLICE_BYTES * 2),
        );
        combined.extend_from_slice(tail);
        combined.extend_from_slice(appended);
        let start = combined.len().saturating_sub(BOUNDARY_SLICE_BYTES);
        *tail = combined[start..].to_vec();
    }
}

fn verify_boundary_slices(
    file: &mut std::fs::File,
    parsed_len: u64,
    expected_head: &[u8],
    expected_tail: &[u8],
) -> io::Result<bool> {
    if parsed_len == 0 {
        return Ok(expected_head.is_empty() && expected_tail.is_empty());
    }
    let head_len = usize::try_from(parsed_len.min(BOUNDARY_SLICE_BYTES as u64))
        .unwrap_or(BOUNDARY_SLICE_BYTES);
    if expected_head.len() != head_len {
        return Ok(false);
    }
    let mut head_buf = vec![0_u8; head_len];
    file.seek(SeekFrom::Start(0))?;
    file.read_exact(&mut head_buf)?;
    if head_buf != expected_head {
        return Ok(false);
    }
    if parsed_len <= BOUNDARY_SLICE_BYTES as u64 {
        return Ok(head_buf == expected_tail);
    }
    if expected_tail.len() != BOUNDARY_SLICE_BYTES {
        return Ok(false);
    }
    let tail_start = parsed_len - BOUNDARY_SLICE_BYTES as u64;
    let mut tail_buf = vec![0_u8; BOUNDARY_SLICE_BYTES];
    file.seek(SeekFrom::Start(tail_start))?;
    file.read_exact(&mut tail_buf)?;
    Ok(tail_buf == expected_tail)
}

fn report_lookup_key(report: &Report) -> String {
    if report.artifact_key.is_empty() {
        artifact_key(Path::new(&report.artifact_path))
    } else {
        report.artifact_key.clone()
    }
}

fn replay_reports_bytes(
    path: &Path,
    bytes: &[u8],
) -> (HashMap<String, Report>, bool) {
    let text = String::from_utf8_lossy(bytes);
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    let mut latest_by_key = HashMap::new();
    let mut has_unparseable = false;
    for (idx, line) in lines.iter().enumerate() {
        let Ok(report) = serde_json::from_str::<Report>(line) else {
            has_unparseable = true;
            if idx + 1 < lines.len() {
                tracing::error!(
                    target: "flowy.delivery",
                    path = %path.display(),
                    line = idx + 1,
                    "interior corruption in reports.jsonl; invalidating prior reports"
                );
                latest_by_key.clear();
            }
            continue;
        };
        latest_by_key.insert(report_lookup_key(&report), report);
    }
    (latest_by_key, has_unparseable)
}

fn replay_events_bytes(bytes: &[u8]) -> (Vec<AuditEvent>, bool) {
    let text = String::from_utf8_lossy(bytes);
    let mut events = Vec::new();
    let mut has_unparseable = false;
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Ok(event) = serde_json::from_str::<AuditEvent>(line) {
            events.push(event);
        } else {
            has_unparseable = true;
        }
    }
    (events, has_unparseable)
}

fn store_lock(path: &Path) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> =
        OnceLock::new();
    let registry = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let key = normalize_cache_path(path);
    registry
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(key)
        .or_default()
        .clone()
}

fn ensure_trailing_newline(path: &Path, cache_key: &Path) -> io::Result<()> {
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };
    if metadata.len() == 0 {
        return Ok(());
    }
    let mut file = std::fs::File::open(path)?;
    file.seek(SeekFrom::End(-1))?;
    let mut last = [0_u8; 1];
    file.read_exact(&mut last)?;
    if last[0] == b'\n' {
        return Ok(());
    }
    drop(file);
    let mut handle = std::fs::OpenOptions::new().append(true).open(path)?;
    handle.write_all(b"\n")?;
    handle.flush()?;
    handle.sync_all()?;
    cache_invalidate(cache_key);
    Ok(())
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
    let resolved = std::fs::canonicalize(&normalized).unwrap_or_else(|_| {
        if let (Some(parent), Some(name)) =
            (normalized.parent(), normalized.file_name())
            && let Ok(canon_parent) = std::fs::canonicalize(parent)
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
#[derive(Clone, Copy)]
enum ReplayStatKind {
    CacheHit,
    TailParse,
    FullReplay,
}

#[cfg(test)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
struct ReplayStats {
    cache_hits: usize,
    tail_parses: usize,
    full_replays: usize,
}

#[cfg(test)]
std::thread_local! {
    static TEST_REPLAY_STATS: std::cell::Cell<ReplayStats> =
        const { std::cell::Cell::new(ReplayStats { cache_hits: 0, tail_parses: 0, full_replays: 0 }) };
}

#[cfg(test)]
fn record_replay_stat(kind: ReplayStatKind) {
    TEST_REPLAY_STATS.with(|cell| {
        let mut stats = cell.get();
        match kind {
            ReplayStatKind::CacheHit => stats.cache_hits += 1,
            ReplayStatKind::TailParse => stats.tail_parses += 1,
            ReplayStatKind::FullReplay => stats.full_replays += 1,
        }
        cell.set(stats);
    });
}

#[cfg(test)]
fn take_replay_stats() -> ReplayStats {
    TEST_REPLAY_STATS.with(|cell| cell.replace(ReplayStats::default()))
}

#[cfg(test)]
#[path = "delivery_tests.rs"]
mod tests;
