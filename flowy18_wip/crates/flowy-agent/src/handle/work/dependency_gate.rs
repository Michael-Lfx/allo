//! Predecessor work dependency evaluation, evidence collection, and delivery commit validation.

use std::fmt::Write as _;
use std::sync::Arc;

use flowy_agent_core::{
    CorrectionStatus, DeliveryCommit, DeliveryCommitter, DependencyMode,
    SessionRole, SubmissionOutcome, TurnState, WorkDependencySpec,
};

use crate::handle::{
    AcceptanceQueue, AcceptedMessage, ArtifactStore, Engine, HostState,
    SessionRecord, lock,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::handle) struct DependencyDeliverable {
    pub(in crate::handle) artifact_id: String,
    pub(in crate::handle) display_name: String,
    pub(in crate::handle) delivery_key: String,
    pub(in crate::handle) sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::handle) struct DependencyContext {
    pub(in crate::handle) spec: WorkDependencySpec,
    pub(in crate::handle) bound_version: u32,
    pub(in crate::handle) deliverables: Vec<DependencyDeliverable>,
    pub(in crate::handle) summary_excerpt: Option<String>,
}

impl DependencyContext {
    pub(in crate::handle) fn prompt_block(&self) -> String {
        let mut out = String::from("\n\n[DependencyContext]");
        let mode_str = match self.spec.mode {
            DependencyMode::CurrentValid => "current_valid",
            DependencyMode::PinnedVersion => "pinned_version",
        };
        let _ = write!(
            out,
            "\ndepends_on_work_id: {}\nmode: {mode_str}\nbound_version: v{}",
            self.spec.depends_on_work_id, self.bound_version
        );
        if self.deliverables.is_empty() {
            out.push_str("\npredecessor_deliverables: (none)");
        } else {
            out.push_str("\npredecessor_deliverables:");
            for item in &self.deliverables {
                let _ = write!(
                    out,
                    "\n- {} (delivery_key={}, artifact_id={}, sha256={})",
                    item.display_name,
                    item.delivery_key,
                    item.artifact_id,
                    item.sha256
                );
            }
        }
        if let Some(summary) = self
            .summary_excerpt
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            out.push_str("\npredecessor_summary: ");
            out.push_str(summary);
        }
        out
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::handle) enum PredecessorReadiness {
    Waiting,
    Ready(DependencyContext),
    Invalid(String),
}

fn is_dispatch_snapshot(receipt: &AcceptedMessage) -> bool {
    receipt.strict_target
        && receipt.dispatch_fingerprint.is_some()
        && receipt.expected_task_version.is_none_or(|v| v == 1)
}

pub(in crate::handle) fn effective_receipt_dependency(
    engine: &Engine,
    receipt: &AcceptedMessage,
) -> Option<WorkDependencySpec> {
    if let Some(dep) = &receipt.dependency {
        return Some(dep.clone());
    }
    // A fingerprinted dispatch owns its optional dependency, even when
    // the journal omitted None. Older revisions may lack a snapshot.
    if is_dispatch_snapshot(receipt) {
        return None;
    }
    let target = receipt
        .target_session_id
        .as_deref()
        .or(receipt.session_hint.as_deref())?;
    let worker = engine.session(target)?;
    if receipt.dispatch_fingerprint.is_none() {
        return worker.dependency;
    }
    let revision = worker.revision_ledger.iter().find(|rev| {
        rev.receipt_id.as_ref() == Some(&receipt.id)
            && Some(rev.target_version) == receipt.expected_task_version
    })?;
    let queue = AcceptanceQueue::new(engine.root());
    let receipts = if let Some(root_id) = worker.root_session_id.as_deref() {
        let roots = [root_id, worker.id.as_str()];
        let mut receipt_ids: Vec<&str> = worker
            .receipt_attributions
            .keys()
            .map(String::as_str)
            .collect();
        if let Some(id) = revision.receipt_id.as_deref() {
            receipt_ids.push(id);
        }
        queue.receipts_for_roots(&roots, &receipt_ids).ok()?
    } else {
        queue.all().ok()?
    };
    revision_source_dependency(&worker, revision, &receipts)
}

/// An interrupted or pre-snapshot revision may only inherit the binding
/// proven for the version it replaced. The latest Work may already differ.
pub(in crate::handle) fn revision_source_dependency(
    worker: &SessionRecord,
    revision: &flowy_agent_core::CorrectionRecord,
    receipts: &[AcceptedMessage],
) -> Option<WorkDependencySpec> {
    let previous = revision.target_version.checked_sub(1)?;
    // A gap in the Work's journal can hide a later, independent dispatch.
    let retained = receipts
        .iter()
        .filter(|r| worker.receipt_attributions.contains_key(&r.id))
        .count();
    if retained < worker.receipt_attributions.len() {
        return None;
    }
    // Replay preserves acceptance order, including receipts cancelled by
    // this revision. Choose the last source before checking its binding.
    let end = match &revision.receipt_id {
        Some(id) => receipts.iter().position(|r| &r.id == id)?,
        None => receipts.len(),
    };
    let source = receipts[..end].iter().rfind(|r| {
        r.target_session_id.as_ref() == Some(&worker.id)
            && r.created_at_ms <= revision.created_at_ms
    })?;
    let version = source.expected_task_version.or_else(|| {
        worker
            .submission_revisions
            .get(source.submission_id.as_ref()?)
            .copied()
    });
    // Recovery may enqueue the revision after a new continuation. A tied
    // timestamp alone cannot place that continuation before registration.
    if source.created_at_ms == revision.created_at_ms
        && version.is_none()
        && !source.cancelled
    {
        return None;
    }
    if !source.strict_target
        || source.router_session_id != worker.root_session_id
        || version.is_some_and(|v| v != previous)
    {
        return None;
    }
    source.dependency.clone()
}

pub(in crate::handle) fn receipt_matches_submission(
    worker: &SessionRecord,
    sub: &str,
    receipt: &AcceptedMessage,
) -> bool {
    fn compatible<T: PartialEq>(a: Option<T>, b: Option<T>) -> bool {
        a.zip(b).is_none_or(|(a, b)| a == b)
    }

    receipt.target_session_id.as_ref() == Some(&worker.id)
        && receipt.submission_id.as_deref() == Some(sub)
        && compatible(receipt.session_hint.as_ref(), Some(&worker.id))
        && compatible(
            receipt.router_session_id.as_ref(),
            worker.root_session_id.as_ref(),
        )
        && compatible(
            receipt.expected_task_version.as_ref(),
            worker.submission_revisions.get(sub),
        )
        && worker.submission_attributions.get(sub).is_none_or(|a| {
            compatible(a.receipt_id.as_ref(), Some(&receipt.id))
                && compatible(
                    a.attempt_id.as_ref(),
                    receipt.last_attempt_id.as_ref(),
                )
                && compatible(
                    a.origin_message_id.as_ref(),
                    receipt.origin_message_id.as_ref(),
                )
                && compatible(
                    a.router_session_id.as_ref(),
                    receipt.router_session_id.as_ref(),
                )
                && compatible(
                    a.dispatch_identity.as_ref(),
                    receipt.dispatch_identity.as_ref(),
                )
        })
}

pub(in crate::handle) fn deliverable_from_label(
    label: &str,
) -> Option<flowy_agent_core::RequiredDeliverable> {
    // The parser accepts bare words as extensions. Only accept labels that
    // round-trip through the same format used for settled file gaps.
    let spec = label
        .strip_prefix("*.")
        .map_or_else(|| label.to_owned(), |extension| format!(".{extension}"));
    crate::verify::parse_deliverable_specs(&[spec])
        .into_iter()
        .find(|item| item.label() == label)
}

fn collect_predecessor_version_evidence(
    rec: &mut SessionRecord,
    store: Option<&ArtifactStore>,
    version: u32,
    receipts: &[AcceptedMessage],
) -> (Vec<DependencyDeliverable>, bool, Option<String>) {
    let legacy_v1 = version == 1
        && rec.current_task_version() <= 1
        && rec.submission_revisions.is_empty();
    let same_version = |id: &str| {
        legacy_v1 || rec.submission_revisions.get(id) == Some(&version)
    };
    // Only change this session snapshot. The active contract may have added
    // or removed files since the pinned submission was accepted.
    let reconstruct_contract = rec
        .work_contract
        .as_ref()
        .is_none_or(|wc| wc.revision != version);
    if reconstruct_contract {
        let required_items = receipts
            .iter()
            .filter(|receipt| {
                receipt.submission_id.as_deref().is_some_and(|sub| {
                    same_version(sub)
                        && receipt_matches_submission(rec, sub, receipt)
                })
            })
            .flat_map(|receipt| receipt.expected_deliverables.iter().cloned())
            .collect();
        rec.work_contract = Some(flowy_agent_core::WorkContract {
            revision: version,
            required_items,
            ..Default::default()
        });
    }
    rec.delivery_commits.retain(|commit| {
        commit.completed_successfully
            && commit.session_id == rec.id
            && same_version(&commit.submission_id)
            && !matches!(
                rec.submission_outcomes.get(&commit.submission_id),
                Some(
                    SubmissionOutcome::Failed { .. }
                        | SubmissionOutcome::Aborted
                )
            )
    });
    let had_commit = !rec.delivery_commits.is_empty();
    // A retained dispatch can describe only part of the historical contract.
    // Its list cannot clear settled file gaps, even after journal compaction.
    if reconstruct_contract
        && rec.submission_outcomes.iter().any(|(sub, outcome)| {
            let SubmissionOutcome::Partial { missing } = outcome else {
                return false;
            };
            same_version(sub)
                && missing
                    .iter()
                    .any(|label| deliverable_from_label(label).is_some())
        })
    {
        return (Vec::new(), had_commit, None);
    }
    // A newer publication at the same source path can hide an old id from
    // list() even though the store can still read its historical bytes.
    let mut visible = std::collections::BTreeMap::new();
    if had_commit
        && let Some(store) = store
        && let Ok(records) = store.list()
    {
        for record in records {
            let receipt = record.manifest.receipt;
            if receipt.session_id == rec.id {
                visible.insert(receipt.artifact_id.clone(), receipt);
            }
        }
    }
    for commit in &mut rec.delivery_commits {
        commit.artifact_ids.retain(|id| {
            visible.get(id).is_some_and(|receipt| {
                receipt.submission_id == commit.submission_id
            })
        });
    }
    let verified = crate::handle::work_events::verify_submission_deliverables(
        rec,
        store,
        None,
        Some(version),
        true,
        true,
    );
    if !verified.missing_items.is_empty() {
        return (Vec::new(), had_commit, None);
    }
    let deliverables = verified
        .matched_artifact_ids
        .into_iter()
        .filter_map(|id| visible.remove(&id))
        .map(|receipt| DependencyDeliverable {
            artifact_id: receipt.artifact_id,
            display_name: receipt.display_name,
            delivery_key: receipt.delivery_key,
            sha256: receipt.sha256,
        })
        .collect();
    // Submission ids are random. Read in message order and always slice at
    // the exact user prompt, including the unversioned text-only case.
    let summary_excerpt = rec.messages.iter().rev().find_map(|message| {
        if message.role != flowy_agent_core::Role::User
            || !same_version(&message.id)
        {
            return None;
        }
        let settled = match rec.submission_outcomes.get(&message.id) {
            Some(
                SubmissionOutcome::Completed
                | SubmissionOutcome::Partial { .. },
            ) => true,
            None => {
                legacy_v1
                    && rec.status == TurnState::Completed
                    && rec.submission_outcomes.is_empty()
            }
            _ => false,
        };
        if !settled {
            return None;
        }
        let (text, _) =
            crate::handle::work_events::extract_worker_submission_output(
                rec,
                None,
                Some(&message.id),
            )?;
        (!text.trim().is_empty())
            .then(|| flowy_agent_core::log_preview(text.trim(), 600))
    });
    (deliverables, had_commit, summary_excerpt)
}

pub(in crate::handle) fn evaluate_predecessor(
    engine: &Engine,
    state: &HostState,
    queue: &AcceptanceQueue,
    store: Option<&ArtifactStore>,
    spec: &WorkDependencySpec,
    expected_bound_version: Option<u32>,
) -> PredecessorReadiness {
    let Some(mut pred) = engine.session(&spec.depends_on_work_id) else {
        return PredecessorReadiness::Invalid(
            "DEPENDENCY_SUPERSEDED: predecessor work no longer exists"
                .to_owned(),
        );
    };
    if pred.role != SessionRole::Worker {
        return PredecessorReadiness::Invalid(
            "DEPENDENCY_INVALID_TARGET: predecessor is not a background work"
                .to_owned(),
        );
    }
    let pred_current_version = pred.current_task_version().max(1);
    let pred_live_busy = lock(&state.live).get(&pred.id).is_some_and(|l| {
        matches!(
            l.status,
            crate::handle::TurnStatus::Running
                | crate::handle::TurnStatus::Stopping
                | crate::handle::TurnStatus::WaitingForUser
        )
    });
    let pred_registered_corr = pred
        .revision_ledger
        .iter()
        .any(|c| matches!(c.status, CorrectionStatus::Registered));
    let receipts_res = if let Some(root_id) = pred.root_session_id.as_deref() {
        let roots = [root_id, pred.id.as_str()];
        let receipt_ids: Vec<&str> = pred
            .receipt_attributions
            .keys()
            .map(String::as_str)
            .chain(
                pred.submission_attributions
                    .values()
                    .filter_map(|attr| attr.receipt_id.as_deref()),
            )
            .collect();
        queue.receipts_for_roots(&roots, &receipt_ids)
    } else {
        queue.all()
    };
    let Ok(receipts) = receipts_res else {
        return PredecessorReadiness::Invalid(
            "DEPENDENCY_RECEIPTS_UNAVAILABLE: cannot verify predecessor"
                .to_owned(),
        );
    };
    let pred_receipts: Vec<_> = receipts
        .into_iter()
        .filter(|r| {
            r.target_session_id.as_deref().or(r.session_hint.as_deref())
                == Some(pred.id.as_str())
        })
        .collect();
    let pred_has_live_receipt = pred_receipts
        .iter()
        .any(|r| !r.cancelled && !r.dead && r.completed_at_ms.is_none());
    let pred_is_busy = pred_live_busy
        || pred_registered_corr
        || pred_has_live_receipt
        || !pred.pending_cards.is_empty()
        || matches!(
            pred.status,
            TurnState::Running
                | TurnState::Stopping
                | TurnState::WaitingForUser
        );

    let version = match spec.mode {
        DependencyMode::CurrentValid => {
            if let Some(expected) = expected_bound_version
                && pred_current_version != expected
            {
                return PredecessorReadiness::Invalid(format!(
                    "DEPENDENCY_SUPERSEDED: predecessor {} moved from v{expected} to v{pred_current_version}",
                    pred.id
                ));
            }
            if pred_is_busy {
                return if expected_bound_version.is_some() {
                    PredecessorReadiness::Invalid(format!(
                        "DEPENDENCY_SUPERSEDED: predecessor {} is actively updating",
                        pred.id
                    ))
                } else {
                    PredecessorReadiness::Waiting
                };
            }
            if matches!(
                pred.status,
                TurnState::Error { .. } | TurnState::Stopped
            ) || pred_receipts
                .iter()
                .rev()
                .find(|r| {
                    r.expected_task_version
                        .is_none_or(|v| v == pred_current_version)
                })
                .is_some_and(|r| r.dead || r.cancelled)
            {
                return PredecessorReadiness::Invalid(
                    "DEPENDENCY_PREDECESSOR_FAILED_OR_CANCELLED".to_owned(),
                );
            }
            pred_current_version
        }
        DependencyMode::PinnedVersion => {
            let target = spec.pinned_version.unwrap_or(0);
            if target == 0
                || target > pred_current_version
                || expected_bound_version.is_some_and(|bound| bound != target)
            {
                return PredecessorReadiness::Invalid(format!(
                    "DEPENDENCY_PINNED_VERSION_NOT_FOUND: {} has no v{target}",
                    pred.id
                ));
            }
            if target == pred_current_version && pred_is_busy {
                return PredecessorReadiness::Waiting;
            }
            target
        }
    };
    let (deliverables, had_commit, summary_excerpt) =
        collect_predecessor_version_evidence(
            &mut pred,
            store,
            version,
            &pred_receipts,
        );
    if spec.mode == DependencyMode::CurrentValid
        && pred.status == TurnState::Idle
        && !had_commit
        && summary_excerpt.is_none()
        && pred.submission_revisions.values().all(|&v| v != version)
        && !pred.revision_ledger.iter().any(|revision| {
            revision.target_version == version
                && revision.status == CorrectionStatus::Superseded
        })
    {
        return PredecessorReadiness::Waiting;
    }
    if deliverables.is_empty() && (had_commit || summary_excerpt.is_none()) {
        let reason = match (spec.mode, had_commit) {
            (DependencyMode::PinnedVersion, true) => {
                "DEPENDENCY_PINNED_ARTIFACTS_DELETED"
            }
            (DependencyMode::PinnedVersion, false) => {
                "DEPENDENCY_PINNED_VERSION_UNAVAILABLE"
            }
            (DependencyMode::CurrentValid, _) => {
                "DEPENDENCY_DELIVERABLES_MISSING"
            }
        };
        return PredecessorReadiness::Invalid(format!(
            "{reason}: {} v{version} has no usable output",
            pred.id
        ));
    }
    PredecessorReadiness::Ready(DependencyContext {
        spec: spec.clone(),
        bound_version: version,
        deliverables,
        summary_excerpt,
    })
}

/// Recover prepared deliveries under the dispatch lock, or before startup publishes the engine.
pub(in crate::handle) fn recover_session_deliveries(
    engine: &Engine,
    state: &HostState,
    store: &ArtifactStore,
    record: &flowy_agent_core::SessionRecord,
    submission_id: Option<&str>,
) -> std::io::Result<()> {
    for commit in &record.delivery_commits {
        if !commit.completed_successfully
            || submission_id.is_some_and(|id| commit.submission_id != id)
        {
            continue;
        }
        if commit.dependency.is_none()
            && record.dependency.is_some()
            && !store.has_delivery_marker(
                &commit.session_id,
                &commit.submission_id,
            )?
        {
            let queue = AcceptanceQueue::new(engine.root());
            let receipts =
                if let Some(root_id) = record.root_session_id.as_deref() {
                    let roots = [root_id, record.id.as_str()];
                    let receipt_ids: Vec<&str> = record
                        .submission_attributions
                        .get(&commit.submission_id)
                        .and_then(|attr| attr.receipt_id.as_deref())
                        .into_iter()
                        .collect();
                    queue.receipts_for_roots(&roots, &receipt_ids)?
                } else {
                    queue.all()?
                };
            let mut bound = receipts.iter().filter(|receipt| {
                receipt_matches_submission(
                    record,
                    &commit.submission_id,
                    receipt,
                )
            });
            if commit.session_id != record.id
                || !bound.next().is_some_and(|receipt| {
                    is_dispatch_snapshot(receipt)
                        && receipt.dependency.is_none()
                        && !receipt.dead
                        && !receipt.cancelled
                        && !receipt.quarantined
                })
                || bound.next().is_some()
            {
                return Err(std::io::Error::other(
                    "dependency binding unavailable for an uncommitted delivery",
                ));
            }
        }
        commit_with_current_dependency(engine, state, store, commit)?;
    }
    Ok(())
}

fn commit_with_current_dependency(
    engine: &Engine,
    state: &HostState,
    store: &ArtifactStore,
    commit: &DeliveryCommit,
) -> std::io::Result<()> {
    if let Some(dependency) = &commit.dependency
        && !store
            .has_delivery_marker(&commit.session_id, &commit.submission_id)?
    {
        let queue = AcceptanceQueue::new(state.root.clone());
        match evaluate_predecessor(
            engine,
            state,
            &queue,
            Some(store),
            &dependency.spec,
            Some(dependency.version),
        ) {
            PredecessorReadiness::Ready(_) => {}
            PredecessorReadiness::Waiting => {
                let reason = if dependency.spec.mode
                    == DependencyMode::CurrentValid
                {
                    "DEPENDENCY_SUPERSEDED: predecessor is still running"
                } else {
                    "DEPENDENCY_WAITING: pinned predecessor version is still running"
                };
                return Err(std::io::Error::other(reason));
            }
            PredecessorReadiness::Invalid(reason) => {
                return Err(std::io::Error::other(reason));
            }
        }
    }
    store.commit_prepared(commit)
}

pub(in crate::handle) struct DependencyValidatingCommitter {
    store: ArtifactStore,
    engine: Arc<Engine>,
    state: Arc<HostState>,
    dependency: flowy_agent_core::DeliveryDependency,
}

impl DependencyValidatingCommitter {
    pub(in crate::handle) fn new(
        store: ArtifactStore,
        engine: Arc<Engine>,
        state: Arc<HostState>,
        context: &DependencyContext,
    ) -> Self {
        Self {
            store,
            engine,
            state,
            dependency: flowy_agent_core::DeliveryDependency {
                spec: context.spec.clone(),
                version: context.bound_version,
            },
        }
    }
}

#[async_trait::async_trait]
impl DeliveryCommitter for DependencyValidatingCommitter {
    fn dependency(&self) -> Option<flowy_agent_core::DeliveryDependency> {
        Some(self.dependency.clone())
    }

    async fn commit(&self, commit: &DeliveryCommit) -> Result<(), String> {
        let store = self.store.clone();
        let engine = Arc::clone(&self.engine);
        let state = Arc::clone(&self.state);
        let commit = commit.clone();
        tokio::task::spawn_blocking(move || {
            // Revision registration uses the same lock. Keep it through the
            // actual marker write, with no await between validation and commit.
            let _dispatch = lock(&state.dispatch);
            commit_with_current_dependency(&engine, &state, &store, &commit)
        })
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod material_tests;

#[cfg(test)]
mod receipt_tests;
