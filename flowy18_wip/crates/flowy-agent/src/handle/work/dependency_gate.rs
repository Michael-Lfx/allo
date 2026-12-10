//! Predecessor work dependency evaluation, evidence collection, and delivery commit validation.

use std::fmt::Write as _;
use std::sync::Arc;

use flowy_agent_core::{
    CorrectionStatus, DeliveryCommit, DeliveryCommitter, DependencyMode,
    SessionRole, WorkDependencySpec,
};

use crate::artifact_store::PublicationState;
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

pub(in crate::handle) fn effective_receipt_dependency(
    engine: &Engine,
    receipt: &AcceptedMessage,
) -> Option<WorkDependencySpec> {
    if let Some(dep) = receipt.dependency.clone() {
        return Some(dep);
    }
    let target = receipt
        .target_session_id
        .as_deref()
        .or(receipt.session_hint.as_deref())?;
    engine.session(target).and_then(|rec| rec.dependency)
}

fn collect_predecessor_version_evidence(
    rec: &SessionRecord,
    store: Option<&ArtifactStore>,
    version: u32,
) -> (Vec<DependencyDeliverable>, bool, Option<String>) {
    let mut matching_subs: Vec<String> = Vec::new();
    for (sub_id, rev) in &rec.submission_revisions {
        if *rev == version && !matching_subs.contains(sub_id) {
            matching_subs.push(sub_id.clone());
        }
    }
    let legacy_v1 = version == 1 && rec.submission_revisions.is_empty();
    let mut had_commit_for_ver = false;
    let mut artifact_ids_for_ver: Vec<String> = Vec::new();
    for commit in &rec.delivery_commits {
        let belongs = matching_subs.iter().any(|s| s == &commit.submission_id)
            || (legacy_v1
                && !rec
                    .submission_revisions
                    .contains_key(&commit.submission_id));
        if belongs {
            had_commit_for_ver = true;
            if !matching_subs.contains(&commit.submission_id) {
                matching_subs.push(commit.submission_id.clone());
            }
            for aid in &commit.artifact_ids {
                if !artifact_ids_for_ver.contains(aid) {
                    artifact_ids_for_ver.push(aid.clone());
                }
            }
        }
    }
    let mut deliverables = Vec::new();
    if let Some(store) = store
        && !artifact_ids_for_ver.is_empty()
        && let Ok(records) = store.list()
    {
        for artifact_id in &artifact_ids_for_ver {
            if let Some(art) = records.iter().find(|r| {
                r.manifest.receipt.artifact_id == *artifact_id
                    && r.manifest.publication_state
                        == PublicationState::Committed
                    && !r.manifest.superseded
            }) {
                deliverables.push(DependencyDeliverable {
                    artifact_id: art.manifest.receipt.artifact_id.clone(),
                    display_name: art.manifest.receipt.display_name.clone(),
                    delivery_key: art.manifest.receipt.delivery_key.clone(),
                    sha256: art.manifest.receipt.sha256.clone(),
                });
            }
        }
    }
    let mut summary_excerpt: Option<String> = None;
    for sub_id in matching_subs.iter().rev() {
        if let Some((text, _)) =
            crate::handle::work_events::extract_worker_submission_output(
                rec,
                None,
                Some(sub_id.as_str()),
            )
            && !text.trim().is_empty()
        {
            summary_excerpt =
                Some(flowy_agent_core::log_preview(text.trim(), 600));
            break;
        }
    }
    if summary_excerpt.is_none()
        && matching_subs.is_empty()
        && let Some((text, _)) =
            crate::handle::work_events::extract_worker_submission_output(
                rec, None, None,
            )
        && !text.trim().is_empty()
    {
        summary_excerpt = Some(flowy_agent_core::log_preview(text.trim(), 600));
    }
    (deliverables, had_commit_for_ver, summary_excerpt)
}

pub(in crate::handle) fn evaluate_predecessor(
    engine: &Engine,
    state: &HostState,
    queue: &AcceptanceQueue,
    store: Option<&ArtifactStore>,
    spec: &WorkDependencySpec,
    expected_bound_version: Option<u32>,
) -> PredecessorReadiness {
    let Some(pred) = engine.session(&spec.depends_on_work_id) else {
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
    let pred_receipts: Vec<AcceptedMessage> = queue
        .all()
        .unwrap_or_default()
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
            flowy_agent_core::TurnState::Running
                | flowy_agent_core::TurnState::Stopping
                | flowy_agent_core::TurnState::WaitingForUser
        );

    match spec.mode {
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
            let (deliverables, had_commit, summary_excerpt) =
                collect_predecessor_version_evidence(
                    &pred,
                    store,
                    pred_current_version,
                );
            let latest_receipt_failed_or_cancelled = pred_receipts
                .iter()
                .rev()
                .find(|r| {
                    r.expected_task_version
                        .is_none_or(|v| v == pred_current_version)
                })
                .is_some_and(|r| r.dead || r.cancelled);
            let has_completed_outcome =
                pred.submission_revisions.iter().any(|(sub_id, ver)| {
                    *ver == pred_current_version
                        && matches!(
                            pred.submission_outcomes.get(sub_id),
                            Some(
                                flowy_agent_core::SubmissionOutcome::Completed
                            )
                        )
                }) || (pred_current_version == 1
                    && pred.submission_revisions.is_empty()
                    && pred.status == flowy_agent_core::TurnState::Completed);

            if had_commit && deliverables.is_empty() {
                return PredecessorReadiness::Invalid(
                    "DEPENDENCY_DELIVERABLES_MISSING: predecessor artifacts were deleted"
                        .to_owned(),
                );
            }
            if matches!(
                pred.status,
                flowy_agent_core::TurnState::Error { .. }
                    | flowy_agent_core::TurnState::Stopped
            ) || (latest_receipt_failed_or_cancelled
                && deliverables.is_empty())
            {
                return PredecessorReadiness::Invalid(
                    "DEPENDENCY_PREDECESSOR_FAILED_OR_CANCELLED".to_owned(),
                );
            }
            if deliverables.is_empty()
                && !has_completed_outcome
                && pred.status == flowy_agent_core::TurnState::Idle
            {
                return PredecessorReadiness::Waiting;
            }
            PredecessorReadiness::Ready(DependencyContext {
                spec: spec.clone(),
                bound_version: pred_current_version,
                deliverables,
                summary_excerpt,
            })
        }
        DependencyMode::PinnedVersion => {
            let target_ver = spec.pinned_version.unwrap_or(1).max(1);
            if pred_current_version < target_ver
                || (pred_current_version == target_ver && pred_is_busy)
            {
                return if pred_is_busy {
                    PredecessorReadiness::Waiting
                } else {
                    PredecessorReadiness::Invalid(format!(
                        "DEPENDENCY_PINNED_VERSION_NOT_FOUND: {} has no v{target_ver}",
                        pred.id
                    ))
                };
            }
            let (deliverables, had_commit, summary_excerpt) =
                collect_predecessor_version_evidence(&pred, store, target_ver);
            if had_commit && deliverables.is_empty() {
                return PredecessorReadiness::Invalid(format!(
                    "DEPENDENCY_PINNED_ARTIFACTS_DELETED: {} v{target_ver} artifacts were deleted",
                    pred.id
                ));
            }
            let has_completed_outcome =
                pred.submission_revisions.iter().any(|(sub_id, ver)| {
                    *ver == target_ver
                        && matches!(
                            pred.submission_outcomes.get(sub_id),
                            Some(
                                flowy_agent_core::SubmissionOutcome::Completed
                            )
                        )
                }) || (!had_commit && summary_excerpt.is_some());
            if deliverables.is_empty() && !has_completed_outcome {
                return PredecessorReadiness::Invalid(format!(
                    "DEPENDENCY_PINNED_VERSION_UNAVAILABLE: {} v{target_ver} produced no deliverable",
                    pred.id
                ));
            }
            PredecessorReadiness::Ready(DependencyContext {
                spec: spec.clone(),
                bound_version: target_ver,
                deliverables,
                summary_excerpt,
            })
        }
    }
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
            return Err(std::io::Error::other(
                "dependency binding unavailable for an uncommitted delivery",
            ));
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
