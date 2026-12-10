//! Delivery audit log queries, report recording, override indexing, and intent lifecycle.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;
use std::sync::PoisonError;

use serde::Serialize;

use super::journal_cache::store_lock;
use super::jsonl_journal::{
    append_json, append_json_locked, latest_report_locked,
    read_events_from_locked,
};
use super::{
    AuditEvent, DeliveryStore, InDoubtDelivery, Issue, Report, artifact_key,
    hash_bytes, next_id, read_regular_file_bounded,
};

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

impl DeliveryStore {
    pub(super) fn append_json<T: Serialize>(
        path: &Path,
        value: &T,
    ) -> io::Result<()> {
        append_json(path, value)
    }

    pub(super) fn read_events(&self) -> io::Result<Vec<AuditEvent>> {
        let path = self.events_path();
        let lock = store_lock(&path);
        let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
        read_events_from_locked(&path)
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
        latest_report_locked(&path, &key)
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
    /// an explicit user override.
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
        let events = read_events_from_locked(&path)?;
        if events.iter().any(|event| {
            matches!(event, AuditEvent::Deliver { delivery_id: existing, .. } if existing == delivery_id)
        }) {
            return Ok(false);
        }
        append_json_locked(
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
        let events = read_events_from_locked(&path)?;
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
        append_json_locked(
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
        for event in read_events_from_locked(&path)? {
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
            append_json_locked(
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
}
