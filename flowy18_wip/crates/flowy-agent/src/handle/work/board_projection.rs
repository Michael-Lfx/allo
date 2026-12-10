//! Work status queries and single-pass Work Board contract projections.

use super::revision_reconcile::latest_session_submission_id;
use crate::artifact_store::PublicationState;
use crate::handle::router::{ChildWorkSummary, RoutedPendingCard};
use crate::handle::{
    AcceptanceQueue, AcceptedMessage, AgentHandle, BTreeSet, ReceiptState,
    SessionRecord, SubmissionOutcome, WorkStatus, lock, now_ms,
};

pub(in crate::handle) fn build_offline_work_contracts(
    visible_receipts: &[(AcceptedMessage, ReceiptState)],
    only_root_id: Option<&str>,
) -> std::collections::HashMap<String, WorkStatus> {
    let mut by_work = std::collections::HashMap::new();
    for (receipt, state) in visible_receipts {
        if let Some(target_root) = only_root_id
            && receipt.target_session_id.as_deref() != Some(target_root)
            && receipt.session_hint.as_deref() != Some(target_root)
            && receipt.router_session_id.as_deref() != Some(target_root)
        {
            continue;
        }
        let status = WorkStatus {
            work_id: receipt.id.clone(),
            session_id: receipt.target_session_id.clone(),
            submission_id: receipt.submission_id.clone(),
            contract_revision: None,
            receipt_state: Some(*state),
            outcome: None,
            required_items: Vec::new(),
            delivered_artifact_ids: Vec::new(),
            missing_items: Vec::new(),
        };
        by_work.insert(receipt.id.clone(), status);
    }
    by_work
}

/// Pure single-pass projection of session and work contracts from borrowed
/// pre-indexed `Engine` records (zero mutex acquisitions, zero disk I/O when
/// backed by [`ArtifactLookup::Snapshot`]).
pub(in crate::handle) fn compute_board_work_contracts_from_records(
    records: &[SessionRecord],
    record_by_id: &std::collections::HashMap<&str, &SessionRecord>,
    only_root_id: Option<&str>,
    visible_receipts: &[(AcceptedMessage, ReceiptState)],
    artifacts: Option<crate::handle::ArtifactLookup<'_>>,
    committed_ids: &BTreeSet<String>,
) -> (
    std::collections::HashMap<String, WorkStatus>,
    std::collections::HashMap<String, WorkStatus>,
) {
    use std::collections::{HashMap, HashSet};
    let scoped_ids: Option<HashSet<&str>> = only_root_id.map(|target_root| {
        let mut ids = HashSet::new();
        ids.insert(target_root);
        for rec in records {
            if rec.root_session_id.as_deref() == Some(target_root) {
                ids.insert(rec.id.as_str());
            }
        }
        ids
    });

    let mut artifact_cache: HashMap<
        String,
        Option<(PublicationState, String, String)>,
    > = HashMap::new();
    let mut lookup_artifact = |id: &str| {
        artifact_cache
            .entry(id.to_owned())
            .or_insert_with(|| {
                artifacts.and_then(|lookup| lookup.get(id)).map(|item| {
                    (
                        item.manifest.publication_state,
                        item.manifest.receipt.display_name,
                        item.manifest.receipt.delivery_key,
                    )
                })
            })
            .clone()
    };

    let mut by_session: HashMap<String, WorkStatus> = HashMap::new();
    let mut by_work: HashMap<String, WorkStatus> = HashMap::new();

    for rec in records {
        if let Some(scope) = &scoped_ids
            && !scope.contains(rec.id.as_str())
        {
            continue;
        }
        let submission_id = latest_session_submission_id(rec);
        if submission_id.is_none()
            && rec.work_contract.is_none()
            && rec.delivery_commits.is_empty()
        {
            continue;
        }
        let matched_receipt = visible_receipts
            .iter()
            .filter(|(receipt, _)| {
                receipt.target_session_id.as_deref() == Some(rec.id.as_str())
                    && match submission_id.as_deref() {
                        Some(sub) => {
                            receipt.submission_id.as_deref() == Some(sub)
                        }
                        None => true,
                    }
            })
            .max_by_key(|(receipt, _)| receipt.created_at_ms);
        let work_id = matched_receipt
            .map(|(r, _)| r.id.clone())
            .or_else(|| submission_id.clone())
            .unwrap_or_else(|| rec.id.clone());
        let status = build_work_status_borrowed(
            &work_id,
            matched_receipt.map(|(_, st)| *st),
            Some(rec),
            Some(rec.id.clone()),
            submission_id,
            committed_ids,
            &mut lookup_artifact,
        );
        by_session.insert(rec.id.clone(), status);
    }

    for (receipt, state) in visible_receipts {
        let session_id = receipt.target_session_id.clone();
        let submission_id = receipt.submission_id.clone();
        let rec = session_id
            .as_deref()
            .and_then(|sid| record_by_id.get(sid).copied())
            .or_else(|| {
                submission_id.as_deref().and_then(|sub| {
                    records.iter().find(|r| {
                        r.submission_outcomes.contains_key(sub)
                            || r.submission_revisions.contains_key(sub)
                            || r.delivery_commits
                                .iter()
                                .any(|c| c.submission_id == sub)
                    })
                })
            });
        let resolved_sid = session_id.or_else(|| rec.map(|r| r.id.clone()));
        if let Some(scope) = &scoped_ids {
            let in_scope = resolved_sid
                .as_deref()
                .is_some_and(|sid| scope.contains(sid))
                || receipt
                    .session_hint
                    .as_deref()
                    .is_some_and(|sid| scope.contains(sid))
                || receipt
                    .router_session_id
                    .as_deref()
                    .is_some_and(|sid| scope.contains(sid));
            if !in_scope {
                continue;
            }
        }
        let status = build_work_status_borrowed(
            &receipt.id,
            Some(*state),
            rec,
            resolved_sid,
            submission_id,
            committed_ids,
            &mut lookup_artifact,
        );
        by_work.insert(receipt.id.clone(), status);
    }

    (by_session, by_work)
}

impl AgentHandle {
    /// Unified host view of a work item identified by either its `receipt_id`
    /// or its `submission_id`, combining persisted contract revision, terminal
    /// outcome, missing deliverables, and currently visible committed files.
    #[must_use]
    pub fn work_status(&self, work_id: &str) -> Option<WorkStatus> {
        let receipt = self.receipt_by_id(work_id).or_else(|| {
            AcceptanceQueue::new(self.inner.state.root.clone())
                .all()
                .ok()
                .and_then(|receipts| {
                    receipts
                        .into_iter()
                        .filter(|item| {
                            item.submission_id.as_deref() == Some(work_id)
                        })
                        .max_by_key(|item| item.created_at_ms)
                })
        });
        let mut session_id = receipt
            .as_ref()
            .and_then(|item| item.target_session_id.clone());
        let mut submission_id =
            receipt.as_ref().and_then(|item| item.submission_id.clone());
        let engine = lock(&self.inner.engine).clone();
        let record = engine.as_ref().and_then(|engine| {
            if let Some(sid) = session_id.as_deref() {
                engine.session(sid)
            } else {
                engine.sessions().into_iter().find(|rec| {
                    rec.submission_outcomes.contains_key(work_id)
                        || rec.submission_revisions.contains_key(work_id)
                        || rec
                            .delivery_commits
                            .iter()
                            .any(|c| c.submission_id == work_id)
                        || rec.messages.iter().any(|m| m.id == work_id)
                })
            }
        });
        if receipt.is_none() && record.is_none() {
            return None;
        }
        if let Some(rec) = &record {
            if session_id.is_none() {
                session_id = Some(rec.id.clone());
            }
            if submission_id.is_none() && receipt.is_none() {
                submission_id = Some(work_id.to_owned());
            }
        }
        Some(self.build_work_status(
            work_id,
            receipt,
            record,
            session_id,
            submission_id,
        ))
    }

    /// Unified host view of the latest work item in `session_id` (covering
    /// both queued receipts and direct `submit_chat` / `send` turns), without
    /// requiring callers to construct internal `submission-*` IDs.
    #[must_use]
    pub fn session_work_status(&self, session_id: &str) -> Option<WorkStatus> {
        let record = lock(&self.inner.engine)
            .as_ref()
            .and_then(|engine| engine.session(session_id))?;
        let submission_id = latest_session_submission_id(&record);
        if submission_id.is_none()
            && record.work_contract.is_none()
            && record.delivery_commits.is_empty()
        {
            return None;
        }
        let matched_receipt =
            AcceptanceQueue::new(self.inner.state.root.clone())
                .all()
                .ok()
                .and_then(|receipts| {
                    receipts
                        .into_iter()
                        .filter(|receipt| {
                            receipt.target_session_id.as_deref()
                                == Some(session_id)
                                && match submission_id.as_deref() {
                                    Some(sub) => {
                                        receipt.submission_id.as_deref()
                                            == Some(sub)
                                    }
                                    None => true,
                                }
                        })
                        .max_by_key(|receipt| receipt.created_at_ms)
                });
        let work_id = matched_receipt
            .as_ref()
            .map(|receipt| receipt.id.clone())
            .or_else(|| submission_id.clone())
            .unwrap_or_else(|| session_id.to_owned());
        Some(self.build_work_status(
            &work_id,
            matched_receipt,
            Some(record),
            Some(session_id.to_owned()),
            submission_id,
        ))
    }

    /// Single-pass batch projection of work contracts for the Work Board:
    /// avoids `O(S + R)` replays of `acceptance/journal.jsonl`, `committed_ids`,
    /// and full `SessionRecord` clones on the UI thread.
    ///
    /// Returns `(by_session_id, by_work_id)`.
    #[must_use]
    pub fn board_work_contracts(
        &self,
        visible_receipts: &[(AcceptedMessage, ReceiptState)],
    ) -> (
        std::collections::HashMap<String, WorkStatus>,
        std::collections::HashMap<String, WorkStatus>,
    ) {
        let engine = lock(&self.inner.engine).clone();
        if let Some(engine) = &engine {
            let (committed_ids, artifact_snapshot) =
                self.inner.state.artifact_store.get().map_or_else(
                    || (BTreeSet::new(), None),
                    |store| match store.snapshot_committed_records_for(None) {
                        Ok((ids, records)) => (ids, Some(records)),
                        Err(_) => (
                            BTreeSet::new(),
                            Some(std::collections::HashMap::new()),
                        ),
                    },
                );
            engine.with_sessions(|records| {
                let record_by_id: std::collections::HashMap<
                    &str,
                    &SessionRecord,
                > = records.iter().map(|r| (r.id.as_str(), r)).collect();
                compute_board_work_contracts_from_records(
                    records,
                    &record_by_id,
                    None,
                    visible_receipts,
                    artifact_snapshot
                        .as_ref()
                        .map(crate::handle::ArtifactLookup::Snapshot),
                    &committed_ids,
                )
            })
        } else {
            (
                std::collections::HashMap::new(),
                build_offline_work_contracts(visible_receipts, None),
            )
        }
    }

    fn build_work_status(
        &self,
        work_id: &str,
        receipt: Option<AcceptedMessage>,
        record: Option<SessionRecord>,
        session_id: Option<String>,
        submission_id: Option<String>,
    ) -> WorkStatus {
        let receipt_state =
            receipt.as_ref().map(|item| item.state_at(now_ms()));
        let store = self.inner.state.artifact_store.get();
        let committed_ids = store
            .and_then(|s| s.committed_ids().ok())
            .unwrap_or_default();
        let mut lookup_artifact = |id: &str| {
            store.and_then(|s| s.get(id).ok()).flatten().map(|item| {
                (
                    item.manifest.publication_state,
                    item.manifest.receipt.display_name,
                    item.manifest.receipt.delivery_key,
                )
            })
        };
        build_work_status_borrowed(
            work_id,
            receipt_state,
            record.as_ref(),
            session_id,
            submission_id,
            &committed_ids,
            &mut lookup_artifact,
        )
    }

    /// Authoritative host summaries of all child Workers owned by `root_session_id`.
    #[must_use]
    pub fn child_works(&self, root_session_id: &str) -> Vec<ChildWorkSummary> {
        self.inner.child_works(root_session_id)
    }

    /// All pending interactive cards routed to `root_session_id` (both Router
    /// choice cards and child Worker approval/disambiguation cards).
    #[must_use]
    pub fn root_pending_cards(
        &self,
        root_session_id: &str,
    ) -> Vec<RoutedPendingCard> {
        self.inner.root_pending_cards(root_session_id)
    }
}

fn build_work_status_borrowed<F>(
    work_id: &str,
    receipt_state: Option<ReceiptState>,
    record: Option<&SessionRecord>,
    session_id: Option<String>,
    submission_id: Option<String>,
    committed_ids: &BTreeSet<String>,
    lookup_artifact: &mut F,
) -> WorkStatus
where
    F: FnMut(&str) -> Option<(PublicationState, String, String)>,
{
    let mut delivered_artifact_ids = Vec::new();
    let mut contract_revision = None;
    let mut required_items = Vec::new();
    let mut outcome = None;
    let mut missing_items = Vec::new();
    if let Some(rec) = record {
        contract_revision = [
            rec.active_task_version,
            submission_id
                .as_deref()
                .and_then(|sub| rec.submission_revisions.get(sub).copied()),
            rec.work_contract.as_ref().map(|c| c.revision),
        ]
        .into_iter()
        .flatten()
        .max();
        required_items = rec
            .work_contract
            .as_ref()
            .map_or_default(|c| c.required_items.clone());
        outcome = submission_id
            .as_deref()
            .and_then(|sub| rec.submission_outcomes.get(sub).cloned());
        for commit in &rec.delivery_commits {
            let belongs = match submission_id.as_deref() {
                Some(sub) => {
                    commit.submission_id == sub
                        || contract_revision.is_some_and(|rev| {
                            rec.submission_revisions
                                .get(&commit.submission_id)
                                .copied()
                                == Some(rev)
                        })
                }
                None => true,
            };
            if belongs {
                for artifact_id in &commit.artifact_ids {
                    if committed_ids.contains(artifact_id)
                        && !delivered_artifact_ids.contains(artifact_id)
                        && lookup_artifact(artifact_id).is_none_or(
                            |(pub_state, _, _)| {
                                !matches!(
                                    pub_state,
                                    PublicationState::Deleted
                                        | PublicationState::DeletePending
                                )
                            },
                        )
                    {
                        delivered_artifact_ids.push(artifact_id.clone());
                    }
                }
            }
        }
        if let Some(SubmissionOutcome::Partial { missing }) = &outcome {
            missing_items.clone_from(missing);
        } else if !matches!(outcome, Some(SubmissionOutcome::Completed))
            && let Some(contract) = &rec.work_contract
            && !contract.required_items.is_empty()
        {
            let delivered_meta: Vec<(String, String)> = delivered_artifact_ids
                .iter()
                .filter_map(|id| {
                    lookup_artifact(id).map(|(_, name, key)| (name, key))
                })
                .collect();
            let pairs: Vec<(&str, &str)> = delivered_meta
                .iter()
                .map(|(n, k)| (n.as_str(), k.as_str()))
                .collect();
            missing_items = contract.missing_deliverables(&pairs);
        }
    }
    WorkStatus {
        work_id: work_id.to_owned(),
        session_id,
        submission_id,
        contract_revision,
        receipt_state,
        outcome,
        required_items,
        delivered_artifact_ids,
        missing_items,
    }
}
