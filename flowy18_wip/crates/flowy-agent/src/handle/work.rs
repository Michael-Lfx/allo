//! Work-level status reconciliation, UI-decoupled cancellation, card actions, and graceful shutdown.

use std::fmt::Write as _;
use std::sync::Arc;

use flowy_agent_core::{
    CorrectionStatus, DeliveryCommit, DeliveryCommitter, DependencyMode,
    DispatchOrigin, DispatchRecord, PromptSubmission, SessionRole,
    SubmissionAttribution, ToolProviderContext, ToolRegistry,
    TrackedObjectKind, WorkContract, WorkDependencySpec,
};

use super::guards::{
    PreStagedWorkerProviders, merge_staged_providers, normalize_cwd_key,
    stage_tool_providers,
};
use super::router::{
    ChildWorkSummary, DispatchWorkResult, RoutedPendingCard, StopWorkResult,
    dispatch_fingerprint, verify_child_ownership,
};
use super::{
    AcceptanceQueue, AcceptedMessage, AgentHandle, AgentRuntime, AgentUpdate,
    ApprovedToolGrant, ArtifactStore, BTreeSet, CancelOutcome, CardAction,
    CardActionOutcome, CardSelection, ChatLine, Engine, HostState,
    MessageSource, Ordering, PendingCard, ProviderApprovalBinding,
    ReceiptState, ResumedSubmission, Role, ScopedFileEditLock, SessionRecord,
    SubmissionOutcome, TaskTarget, TurnState, TurnStatus, WorkStatus,
    WorkspaceTargetCandidate, clear_live_heartbeat, lock, log_storage_io_error,
    now_ms, persist_index,
};
use crate::artifact_store::PublicationState;

type ReapTarget = (Arc<Engine>, String);

enum DenialRollback {
    Unchanged,
    Restore(Option<String>),
}

struct CardResumeSpec<'a> {
    engine: &'a Engine,
    session_id: &'a str,
    card_id: &'a str,
    removed_card: PendingCard,
    previous_contract: Option<WorkContract>,
    visible_prompt: &'a str,
    resumed: ResumedSubmission,
    approval_grant: Option<ApprovedToolGrant>,
    restored_pending_binding: Option<(String, String, ProviderApprovalBinding)>,
    denial_rollback: DenialRollback,
}

struct DisambigResumePlan {
    updated_contract: Option<WorkContract>,
    previous_contract: Option<WorkContract>,
    scoped_target_lock: Option<ScopedFileEditLock>,
    visible_prompt: String,
    resumed: ResumedSubmission,
}

fn find_workspace_candidate_root(
    engine: &Engine,
    record: &SessionRecord,
    candidate_id: &str,
    rel_path: &str,
) -> Option<std::path::PathBuf> {
    if let Some(ws) = record.workspace.as_ref()
        && super::target_scope::verify_workspace_regular_file(
            &ws.root, rel_path, None,
        )
        .is_ok()
    {
        return Some(ws.root.clone());
    }
    for child in engine.child_sessions(&record.id) {
        if child.target_candidates.contains_key(candidate_id)
            && let Some(ws) = child.workspace.as_ref()
        {
            return Some(ws.root.clone());
        }
    }
    record.workspace.as_ref().map(|ws| ws.root.clone())
}

fn build_disambig_resume_plan(
    engine: &Engine,
    record: &SessionRecord,
    card: &PendingCard,
    object_ids: &[String],
    origin_message_id: Option<String>,
    previous_contract_override: Option<&WorkContract>,
) -> Result<DisambigResumePlan, &'static str> {
    let PendingCard::Disambiguation {
        card_id,
        prompt,
        impact_boundary,
        options,
        allow_multi,
        dispatch_receipt_id,
        submission: card_submission,
        ..
    } = card
    else {
        return Err("notice.card_selection_invalid");
    };
    if object_ids.is_empty() {
        return Err("notice.card_selection_empty");
    }
    if !*allow_multi && object_ids.len() > 1 {
        return Err("notice.card_selection_invalid");
    }
    let valid = object_ids
        .iter()
        .all(|oid| options.iter().any(|opt| opt.object_id == *oid));
    if !valid {
        return Err("notice.card_selection_invalid");
    }
    let resume_identity = Some(format!("resume:{card_id}"));
    if record.role == SessionRole::Router {
        let candidate_ids: Vec<&String> = object_ids
            .iter()
            .filter(|oid| super::target_scope::is_candidate_id(oid))
            .collect();
        if !candidate_ids.is_empty() {
            if candidate_ids.len() != 1 || object_ids.len() != 1 {
                return Err("notice.card_selection_invalid");
            }
            let chosen_id = candidate_ids[0];
            let cand: WorkspaceTargetCandidate = record
                .target_candidates
                .get(chosen_id)
                .cloned()
                .ok_or("notice.target_changed_reselect")?;
            let ws_root = find_workspace_candidate_root(
                engine,
                record,
                chosen_id,
                &cand.rel_path,
            )
            .ok_or("notice.target_changed_reselect")?;
            let current = super::target_scope::verify_workspace_regular_file(
                &ws_root,
                &cand.rel_path,
                origin_message_id.as_deref(),
            )?;
            if !current.sha256.eq_ignore_ascii_case(&cand.sha256) {
                return Err("notice.target_changed_reselect");
            }
            let scoped_lock = ScopedFileEditLock {
                rel_path: cand.rel_path.clone(),
                expected_sha256: cand.sha256.clone(),
                workspace_root: ws_root,
                card_id: Some(card_id.clone()),
                origin_message_id: origin_message_id.clone(),
            };
            let resume_prompt = format!(
                "[CardChoiceConfirmed] 原问题：{prompt}\n用户已唯一确认工作区目标文件：`{}` (target_object_id={chosen_id})\n影响边界：{impact_boundary}\n请立即调用 `dispatch_work(mode=\"read_write\", target_object_ids=[\"{chosen_id}\"], brief=...)` 仅修改该选定文件，严禁修改同名或其它未选文件；若任务超出单文件文本修改范围，请停下来说明原因并提示用户重新确认。",
                cand.rel_path
            );
            return Ok(DisambigResumePlan {
                updated_contract: None,
                previous_contract: None,
                scoped_target_lock: Some(scoped_lock),
                visible_prompt: resume_prompt.clone(),
                resumed: ResumedSubmission {
                    skip_contract_evolve: true,
                    model_prompt_override: Some(resume_prompt),
                    display_text_override: Some(String::new()),
                    skip_push_user_line: true,
                    prompt_source: MessageSource::CardResume,
                    bypass_busy_queue: true,
                    origin_message_id,
                    dispatch_identity: resume_identity,
                    ..ResumedSubmission::default()
                },
            });
        }
        let mut details = Vec::with_capacity(object_ids.len());
        for oid in object_ids {
            let label = options
                .iter()
                .find(|opt| opt.object_id == *oid)
                .map_or_else(|| oid.clone(), |opt| opt.label.clone());
            if let Some((owner_id, obj, confirmed)) =
                engine.find_child_tracked_object(&record.id, oid)
            {
                let facts_str = if confirmed.is_empty() {
                    "none".to_owned()
                } else {
                    confirmed
                        .iter()
                        .map(|(k, v)| format!("{k}={v}"))
                        .collect::<Vec<_>>()
                        .join(",")
                };
                let kind = match obj.kind {
                    TrackedObjectKind::Deliverable => "deliverable",
                    TrackedObjectKind::Record => "record",
                };
                details.push(format!(
                    "object_id={oid} kind={kind} label={label} owner_work_id={owner_id} confirmed_facts=[{facts_str}]"
                ));
            } else {
                details.push(format!("object_id={oid} label={label}"));
            }
        }
        let resume_prompt = format!(
            "[CardChoiceConfirmed] 原问题：{prompt}\n用户已确认选择：{}\n影响边界：{impact_boundary}\n请严格按已确认目标继续执行，不得修改未选对象。",
            details.join("；")
        );
        return Ok(DisambigResumePlan {
            updated_contract: None,
            previous_contract: None,
            scoped_target_lock: None,
            visible_prompt: resume_prompt.clone(),
            resumed: ResumedSubmission {
                skip_contract_evolve: true,
                model_prompt_override: Some(resume_prompt),
                display_text_override: Some(String::new()),
                skip_push_user_line: true,
                prompt_source: MessageSource::CardResume,
                bypass_busy_queue: true,
                origin_message_id,
                dispatch_identity: resume_identity,
                ..ResumedSubmission::default()
            },
        });
    }
    let prev_contract = previous_contract_override
        .or(record.work_contract.as_ref())
        .ok_or("notice.card_selection_invalid")?;
    let updated_brief = crate::verify::apply_disambiguation_selection(
        prev_contract,
        prompt,
        object_ids,
        now_ms(),
    )?;
    let updated_wc = updated_brief.to_work_contract();
    let selected_labels: Vec<String> = options
        .iter()
        .filter(|opt| object_ids.contains(&opt.object_id))
        .map(|opt| opt.label.clone())
        .collect();
    let suffix = format!(
        "\n\n[已确认修改目标：{}；影响边界：{impact_boundary}]",
        selected_labels.join("、")
    );
    Ok(DisambigResumePlan {
        updated_contract: Some(updated_wc),
        previous_contract: Some(prev_contract.clone()),
        scoped_target_lock: None,
        visible_prompt: prompt.clone(),
        resumed: ResumedSubmission {
            contract: Some(updated_brief),
            model_prompt_suffix: Some(suffix),
            structured_submission: card_submission.clone().map(|sub| *sub),
            skip_push_user_line: true,
            // Preserve `MessageSource::User` on Worker/Standard disambiguation
            // resumes so `history.json` revision anchoring (`disambig_rcpt`)
            // matches pre-Stage-2 contract invariants.
            prompt_source: MessageSource::User,
            bypass_busy_queue: true,
            dispatch_receipt_id: dispatch_receipt_id.clone(),
            origin_message_id,
            dispatch_identity: resume_identity,
            ..ResumedSubmission::default()
        },
    })
}

pub(super) fn build_offline_work_contracts(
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
pub(super) fn compute_board_work_contracts_from_records(
    records: &[SessionRecord],
    record_by_id: &std::collections::HashMap<&str, &SessionRecord>,
    only_root_id: Option<&str>,
    visible_receipts: &[(AcceptedMessage, ReceiptState)],
    artifacts: Option<super::ArtifactLookup<'_>>,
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
                        .map(super::ArtifactLookup::Snapshot),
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

    /// Stop ONLY the Router's active reply without cancelling any child Workers.
    pub fn stop_router_reply(
        &self,
        router_id: &str,
    ) -> Result<StopWorkResult, &'static str> {
        if self.inner.session_role(router_id) != SessionRole::Router {
            return Err("notice.agent_failed");
        }
        let outcome = self
            .inner
            .cancel_task(TaskTarget::Session(router_id.to_owned()))?;
        let status = self.session_status(router_id).key().to_owned();
        let outcome_str = match outcome {
            CancelOutcome::Cancelled => {
                if self.session_status(router_id) == TurnStatus::Stopping {
                    "stopping"
                } else {
                    "cancelled"
                }
            }
            CancelOutcome::AlreadySettled => "already_settled",
            CancelOutcome::FinalizingNotCancellable => {
                "finalizing_not_cancellable"
            }
        }
        .to_owned();
        Ok(StopWorkResult {
            work_id: router_id.to_owned(),
            outcome: outcome_str,
            status,
            cancelled_receipt_ids: Vec::new(),
            committed_artifact_ids: Vec::new(),
        })
    }

    /// Cancel one owned child Worker across all states (Queued, Running,
    /// `WaitingForUser`, Finalizing, or terminal).
    pub fn cancel_work(
        &self,
        root_session_id: &str,
        worker_id: &str,
    ) -> Result<StopWorkResult, &'static str> {
        self.inner.cancel_work(root_session_id, worker_id)
    }

    /// Idempotently revise an owned child Worker: cancels queued/running work,
    /// waits for old turn settlement, preserves immutable environment/access
    /// mode, and enqueues strictly one new strict receipt.
    pub fn revise_work(
        &self,
        root_session_id: &str,
        worker_id: &str,
        revision_brief: &str,
        request_id: &str,
    ) -> Result<DispatchWorkResult, &'static str> {
        let req_id = request_id.trim();
        if req_id.is_empty() {
            return Err("INVALID_ARGS");
        }
        self.inner.revise_work(
            root_session_id,
            worker_id,
            revision_brief,
            Some(req_id),
        )
    }

    /// Strongly-typed task cancellation decoupled from whichever session the
    /// UI is currently viewing. Never reads `active`.
    pub fn cancel_task(
        &self,
        target: TaskTarget,
    ) -> Result<CancelOutcome, &'static str> {
        self.inner.cancel_task(target)
    }

    /// Snapshot of every active, queued, retrying, or approval-waiting stop
    /// target belonging to `root_session_id` (Router reply + child Workers + queued receipts).
    #[must_use]
    pub fn session_stop_targets(
        &self,
        root_session_id: &str,
    ) -> Vec<super::StopTarget> {
        let mut targets = Vec::new();
        let role = self.inner.session_role(root_session_id);
        let root_status = self.session_status(root_session_id);
        let title_map: std::collections::HashMap<String, String> = self
            .list_sessions()
            .into_iter()
            .map(|s| (s.id, s.title))
            .collect();
        if root_status.is_busy() {
            let label = title_map
                .get(root_session_id)
                .map(|s| s.trim())
                .filter(|s| !s.is_empty())
                .unwrap_or("")
                .to_owned();
            targets.push(super::StopTarget {
                target: TaskTarget::Session(root_session_id.to_owned()),
                label,
                status_key: root_status.key(),
                stopping: matches!(root_status, TurnStatus::Stopping),
                is_root: true,
            });
        }
        let mut covered_sessions = std::collections::BTreeSet::new();
        covered_sessions.insert(root_session_id.to_owned());
        if role == SessionRole::Router {
            for work in self.child_works(root_session_id) {
                covered_sessions.insert(work.work_id.clone());
                if matches!(
                    work.state,
                    super::router::ChildWorkState::Queued
                        | super::router::ChildWorkState::Retrying
                        | super::router::ChildWorkState::Running
                        | super::router::ChildWorkState::Verifying
                        | super::router::ChildWorkState::AwaitingApproval
                        | super::router::ChildWorkState::Stopping
                ) {
                    let status_key = match work.state {
                        super::router::ChildWorkState::Queued => {
                            "chat.bg_work_queued"
                        }
                        super::router::ChildWorkState::Retrying => {
                            "board.receipt_retrying"
                        }
                        super::router::ChildWorkState::AwaitingApproval => {
                            "board.state_needs_approval"
                        }
                        super::router::ChildWorkState::Stopping => {
                            "chat.status_stopping"
                        }
                        _ => "chat.bg_task_running",
                    };
                    let label = if work.title.trim().is_empty() {
                        work.work_id.clone()
                    } else {
                        work.title
                    };
                    targets.push(super::StopTarget {
                        target: TaskTarget::Session(work.work_id),
                        label,
                        status_key,
                        stopping: work.state
                            == super::router::ChildWorkState::Stopping,
                        is_root: false,
                    });
                }
            }
        }
        let active_receipts: std::collections::BTreeSet<String> =
            lock(&self.inner.state.active_claims)
                .keys()
                .cloned()
                .collect();
        let queue = AcceptanceQueue::new(self.inner.state.root.clone());
        if let Ok(visible) = queue.visible() {
            for (receipt, rstate) in visible {
                if !matches!(
                    rstate,
                    ReceiptState::Queued
                        | ReceiptState::Running
                        | ReceiptState::Retrying
                ) {
                    continue;
                }
                if active_receipts.contains(&receipt.id) {
                    continue;
                }
                let belongs_to_root = receipt.router_session_id.as_deref()
                    == Some(root_session_id)
                    || receipt
                        .target_session_id
                        .as_deref()
                        .or(receipt.session_hint.as_deref())
                        == Some(root_session_id);
                let bound_to_covered_worker = receipt
                    .target_session_id
                    .as_deref()
                    .or(receipt.session_hint.as_deref())
                    .is_some_and(|sid| {
                        sid != root_session_id && covered_sessions.contains(sid)
                    });
                if belongs_to_root && !bound_to_covered_worker {
                    let status_key = match rstate {
                        ReceiptState::Retrying => "board.receipt_retrying",
                        ReceiptState::Running => "chat.bg_task_running",
                        _ => "chat.bg_work_queued",
                    };
                    targets.push(super::StopTarget {
                        target: TaskTarget::Receipt(receipt.id),
                        label: receipt.text,
                        status_key,
                        stopping: false,
                        is_root: false,
                    });
                }
            }
        }
        targets
    }

    /// Explicitly stop every cancellable task in conversation `root_session_id`.
    pub fn stop_all_in_conversation(
        &self,
        root_session_id: &str,
    ) -> Result<usize, &'static str> {
        let targets = self.session_stop_targets(root_session_id);
        let mut count = 0_usize;
        for entry in targets {
            if entry.is_root
                && self.inner.session_role(root_session_id)
                    == SessionRole::Router
            {
                if self.stop_router_reply(root_session_id).is_ok() {
                    count += 1;
                }
            } else {
                match entry.target {
                    TaskTarget::Session(sid)
                        if self.inner.session_role(&sid)
                            == SessionRole::Worker =>
                    {
                        if self.cancel_work(root_session_id, &sid).is_ok() {
                            count += 1;
                        }
                    }
                    other => {
                        if self.cancel_task(other).is_ok() {
                            count += 1;
                        }
                    }
                }
            }
        }
        Ok(count)
    }

    /// Apply a structured card-level action inside the host kernel without
    /// coupling presentation widgets to storage or queue internals.
    pub fn apply_card_action(
        &self,
        action: CardAction,
    ) -> Result<CardActionOutcome, &'static str> {
        match action {
            CardAction::OverrideDeliver {
                session_id,
                report_id,
                artifact_path,
            } => {
                let artifact_id = self.override_deliver_artifact(
                    &session_id,
                    &report_id,
                    &artifact_path,
                )?;
                Ok(CardActionOutcome::ArtifactDelivered { artifact_id })
            }
            CardAction::RetryDelivery {
                session_id,
                submission_id,
            } => {
                self.retry_delivery_for_submission(
                    &session_id,
                    submission_id.as_deref(),
                )?;
                Ok(CardActionOutcome::DeliveryRetried)
            }
            CardAction::RetryDeadReceipt { receipt_id } => {
                let queue = AcceptanceQueue::new(self.inner.state.root.clone());
                let receipt = queue
                    .get(&receipt_id)
                    .map_err(|_| {
                        self.inner.state.report_storage_error();
                        "notice.session_storage_failed"
                    })?
                    .filter(|r| {
                        r.dead && !r.cancelled && r.completed_at_ms.is_none()
                    })
                    .ok_or("notice.receipt_gave_up")?;
                let target_sid = receipt
                    .target_session_id
                    .as_deref()
                    .or(receipt.session_hint.as_deref())
                    .map(str::to_owned);
                let engine = lock(&self.inner.engine).clone();
                let (engine_err, delivery_target) = target_sid
                    .as_deref()
                    .and_then(|sid| {
                        engine.as_ref().and_then(|eng| eng.session(sid))
                    })
                    .map_or((None, None), |rec| {
                        let err = match &rec.status {
                            flowy_agent_core::TurnState::Error { message } => {
                                Some(message.clone())
                            }
                            _ => None,
                        };
                        let has_commit = receipt
                            .submission_id
                            .as_deref()
                            .is_some_and(|sub| {
                                rec.delivery_commits
                                    .iter()
                                    .any(|c| c.submission_id == sub)
                            });
                        let deliv = has_commit.then(|| {
                            (rec.id.clone(), receipt.submission_id.clone())
                        });
                        (err, deliv)
                    });
                let effective_error = receipt
                    .last_error
                    .as_deref()
                    .map(str::to_owned)
                    .or(engine_err);
                let verifier =
                    lock(&self.inner.state.external_effect_verifier).clone();
                let decision = flowy_agent_core::evaluate_retry_safety(
                    effective_error.as_deref(),
                    delivery_target,
                    &receipt.pending_effects,
                    verifier.as_ref(),
                );
                match decision {
                    flowy_agent_core::RetrySafetyDecision::UseDeliveryRetry {
                        session_id,
                        submission_id,
                    } => {
                        {
                            let mut live = lock(&self.inner.state.live);
                            if let Some(sess) = live.get_mut(&session_id)
                                && !sess.status.is_busy()
                            {
                                sess.status = TurnStatus::DeliveryFailed;
                            }
                        }
                        self.retry_delivery_for_submission(
                            &session_id,
                            submission_id.as_deref(),
                        )?;
                        let _ = queue.resolve_dead_verified_complete(
                            &receipt_id,
                            now_ms(),
                        );
                        self.inner.state.push_update(AgentUpdate::Receipt {
                            id: receipt_id,
                            state: ReceiptState::Completed,
                        });
                        self.inner.kick_autonomous_drain();
                        Ok(CardActionOutcome::DeliveryRetried)
                    }
                    flowy_agent_core::RetrySafetyDecision::AlreadyAppliedSettled {
                        ..
                    } => {
                        let _ = queue.resolve_dead_verified_complete(
                            &receipt_id,
                            now_ms(),
                        );
                        if let Some(sid) = target_sid.as_deref() {
                            if let Some(eng) = &engine {
                                let _ = eng.clear_pending_cards(
                                    sid,
                                    flowy_agent_core::TurnState::Idle,
                                );
                                if let Some(sub) =
                                    receipt.submission_id.as_deref()
                                {
                                    let _ = eng.set_submission_outcome(
                                        sid,
                                        sub,
                                        flowy_agent_core::SubmissionOutcome::Completed,
                                    );
                                }
                            }
                            if let Some(sess) =
                                lock(&self.inner.state.live).get_mut(sid)
                            {
                                sess.status = TurnStatus::Completed;
                                sess.turn_started_at = None;
                                sess.updated_at = now_ms();
                            }
                            self.inner.state.push_update(
                                AgentUpdate::Session {
                                    id: sid.to_owned(),
                                },
                            );
                        }
                        self.inner.state.push_update(AgentUpdate::Receipt {
                            id: receipt_id,
                            state: ReceiptState::Completed,
                        });
                        self.inner.kick_autonomous_drain();
                        Ok(CardActionOutcome::DeliveryRetried)
                    }
                    flowy_agent_core::RetrySafetyDecision::NeedsVerification {
                        reason,
                        ..
                    } => {
                        let _ = queue.mark_needs_verification(
                            &receipt_id,
                            &reason,
                            now_ms(),
                        );
                        Err("notice.retry_needs_verification")
                    }
                    flowy_agent_core::RetrySafetyDecision::DeterministicBlocked {
                        ..
                    } => Err("notice.retry_deterministic_blocked"),
                    flowy_agent_core::RetrySafetyDecision::SafeRetry => {
                        let Some(requeued) =
                            queue.retry_dead(&receipt_id, now_ms()).map_err(
                                |_| {
                                    self.inner.state.report_storage_error();
                                    "notice.session_storage_failed"
                                },
                            )?
                        else {
                            return Err("notice.receipt_gave_up");
                        };
                        self.inner.state.push_update(AgentUpdate::Receipt {
                            id: receipt_id,
                            state: ReceiptState::Cancelled,
                        });
                        self.inner.state.push_update(AgentUpdate::Receipt {
                            id: requeued.id.clone(),
                            state: ReceiptState::Queued,
                        });
                        if self
                            .inner
                            .state
                            .autonomous_drain
                            .load(Ordering::Acquire)
                        {
                            self.inner.kick_autonomous_drain();
                        }
                        Ok(CardActionOutcome::ReceiptRequeued {
                            receipt_id: requeued.id,
                        })
                    }
                }
            }
            CardAction::ResolveCard {
                session_id,
                card_id,
                selection,
            } => self.resolve_card_action(&session_id, &card_id, selection),
            CardAction::DismissAttention {
                session_id,
                event_key,
            } => {
                let changed =
                    self.dismiss_attention(&session_id, &event_key)?;
                Ok(CardActionOutcome::AttentionDismissed { event_key, changed })
            }
        }
    }

    fn resolve_card_action(
        &self,
        session_id: &str,
        card_id: &str,
        selection: CardSelection,
    ) -> Result<CardActionOutcome, &'static str> {
        let mut pre_staged = matches!(
            selection,
            CardSelection::ApproveTool { .. }
                | CardSelection::Disambiguate { .. }
        )
        .then(|| self.inner.pre_stage_worker_providers(Some(session_id)))
        .flatten();
        let _dispatch = lock(&self.inner.state.dispatch);
        if self.is_initializing() {
            return Err("library.loading");
        }
        let engine = lock(&self.inner.engine)
            .clone()
            .ok_or("notice.agent_failed")?;
        let record = engine.session(session_id).ok_or("notice.agent_failed")?;
        if record.consumed_card_resolutions.contains(card_id) {
            return Err("notice.card_not_found");
        }
        let Some(card) = record
            .pending_cards
            .iter()
            .find(|item| item.card_id() == card_id)
            .cloned()
        else {
            return Err("notice.card_not_found");
        };
        if record.role != SessionRole::Router {
            self.inner.settle_finishing_fence(&engine, session_id);
            let awaiting_this_card = record.status
                == flowy_agent_core::TurnState::WaitingForUser
                && record
                    .pending_cards
                    .iter()
                    .any(|item| item.card_id() == card_id);
            if awaiting_this_card {
                // Engine already parked for this card; live may still show
                // Running while the fence is microseconds from release. Wait
                // for either live-busy lag or an active fence before deciding.
                let live_busy = lock(&self.inner.state.live)
                    .get(session_id)
                    .is_some_and(|session| session.status.is_busy());
                if live_busy || engine.is_active(session_id) {
                    let _ = engine.wait_until_idle(
                        session_id,
                        std::time::Duration::from_millis(200),
                    );
                }
                let fence_active = engine.is_active(session_id);
                let live_busy = lock(&self.inner.state.live)
                    .get(session_id)
                    .is_some_and(|session| session.status.is_busy());
                if fence_active {
                    tracing::warn!(
                        target: "flowy.agent.card",
                        session_id = %session_id,
                        card_id = %card_id,
                        status = ?record.status,
                        live_busy,
                        "resolve_card_action rejected: fence still active"
                    );
                    return Err("notice.agent_busy");
                }
                if live_busy {
                    // Prefer engine WaitingForUser over a lagging live Busy.
                    tracing::debug!(
                        target: "flowy.agent.card",
                        session_id = %session_id,
                        card_id = %card_id,
                        "resolve_card_action: ignoring live busy lag under WaitingForUser"
                    );
                }
            } else if self.inner.is_session_busy_or_active(session_id) {
                tracing::warn!(
                    target: "flowy.agent.card",
                    session_id = %session_id,
                    card_id = %card_id,
                    status = ?record.status,
                    "resolve_card_action rejected: session still busy"
                );
                return Err("notice.agent_busy");
            }
        }
        let card_origin = engine.card_origin_message_id(session_id, card_id);
        let resume_identity = Some(format!("resume:{card_id}"));
        match (card, selection) {
            (
                ref disambig_card @ PendingCard::Disambiguation { .. },
                CardSelection::Disambiguate { object_ids },
            ) => {
                let plan = build_disambig_resume_plan(
                    &engine,
                    &record,
                    disambig_card,
                    &object_ids,
                    card_origin,
                    None,
                )?;
                let removed_card = engine
                    .begin_card_resolution_with_lock(
                        session_id,
                        card_id,
                        TurnState::Idle,
                        plan.updated_contract,
                        object_ids,
                        plan.scoped_target_lock.clone(),
                    )
                    .map_err(|_| {
                        self.inner.state.report_storage_error();
                        "notice.session_storage_failed"
                    })?
                    .ok_or("notice.card_not_found")?;
                self.inner.resume_after_card_resolution(CardResumeSpec {
                    engine: &engine,
                    session_id,
                    card_id,
                    removed_card,
                    previous_contract: plan.previous_contract,
                    visible_prompt: &plan.visible_prompt,
                    resumed: plan.resumed,
                    approval_grant: None,
                    restored_pending_binding: None,
                    denial_rollback: DenialRollback::Unchanged,
                })
            }
            (
                PendingCard::ToolApproval {
                    tool_name,
                    args_hash: expected_hash,
                    command_preview,
                    ..
                },
                CardSelection::ApproveTool { args_hash },
            ) => {
                if args_hash != expected_hash {
                    return Err("notice.approval_hash_mismatch");
                }
                let is_provider_card =
                    !matches!(tool_name.as_str(), "bash" | "powershell");
                if !is_provider_card {
                    let removed_card = engine
                        .begin_card_resolution(
                            session_id,
                            card_id,
                            TurnState::Idle,
                            None,
                            Vec::new(),
                        )
                        .map_err(|_| {
                            self.inner.state.report_storage_error();
                            "notice.session_storage_failed"
                        })?
                        .ok_or("notice.card_not_found")?;
                    let grant = ApprovedToolGrant::host(
                        tool_name.clone(),
                        args_hash.clone(),
                    );
                    lock(&self.inner.state.approved_tool_calls)
                        .entry(session_id.to_owned())
                        .or_default()
                        .push(grant.clone());
                    let resume_prompt = format!(
                        "[ToolApproved] 用户已批准执行 `{tool_name}`（命令预览：`{command_preview}`）。请使用与上次完全一致的参数继续完成该操作。"
                    );
                    return self.inner.resume_after_card_resolution(
                        CardResumeSpec {
                            engine: &engine,
                            session_id,
                            card_id,
                            removed_card,
                            previous_contract: None,
                            visible_prompt: &resume_prompt,
                            resumed: ResumedSubmission {
                                skip_contract_evolve: true,
                                model_prompt_override: Some(
                                    resume_prompt.clone(),
                                ),
                                display_text_override: Some(String::new()),
                                skip_push_user_line: true,
                                preserve_tool_approval: true,
                                prompt_source: MessageSource::CardResume,
                                bypass_busy_queue: true,
                                origin_message_id: card_origin,
                                dispatch_identity: resume_identity,
                                pre_staged,
                                ..ResumedSubmission::default()
                            },
                            approval_grant: Some(grant),
                            restored_pending_binding: None,
                            denial_rollback: DenialRollback::Unchanged,
                        },
                    );
                }

                let binding_check = self.verify_provider_approval_binding(
                    session_id,
                    &record,
                    &tool_name,
                    &args_hash,
                    &mut pre_staged,
                );
                let removed_card = engine
                    .begin_card_resolution(
                        session_id,
                        card_id,
                        TurnState::Idle,
                        None,
                        Vec::new(),
                    )
                    .map_err(|_| {
                        self.inner.state.report_storage_error();
                        "notice.session_storage_failed"
                    })?
                    .ok_or("notice.card_not_found")?;
                let removed_pending =
                    lock(&self.inner.state.pending_provider_approvals)
                        .remove(&(session_id.to_owned(), args_hash.clone()));

                match binding_check {
                    Ok(binding) => {
                        let grant = ApprovedToolGrant::provider(
                            tool_name.clone(),
                            args_hash.clone(),
                            binding.clone(),
                        );
                        lock(&self.inner.state.approved_tool_calls)
                            .entry(session_id.to_owned())
                            .or_default()
                            .push(grant.clone());
                        let resume_prompt = format!(
                            "[ToolApproved] 用户已批准执行 `{tool_name}`（命令预览：`{command_preview}`）。请使用与上次完全一致的参数继续完成该操作。"
                        );
                        self.inner.resume_after_card_resolution(
                            CardResumeSpec {
                                engine: &engine,
                                session_id,
                                card_id,
                                removed_card,
                                previous_contract: None,
                                visible_prompt: &resume_prompt,
                                resumed: ResumedSubmission {
                                    skip_contract_evolve: true,
                                    model_prompt_override: Some(
                                        resume_prompt.clone(),
                                    ),
                                    display_text_override: Some(String::new()),
                                    skip_push_user_line: true,
                                    preserve_tool_approval: true,
                                    prompt_source: MessageSource::CardResume,
                                    bypass_busy_queue: true,
                                    origin_message_id: card_origin,
                                    dispatch_identity: resume_identity,
                                    pre_staged,
                                    ..ResumedSubmission::default()
                                },
                                approval_grant: Some(grant),
                                restored_pending_binding: Some((
                                    session_id.to_owned(),
                                    args_hash,
                                    binding,
                                )),
                                denial_rollback: DenialRollback::Unchanged,
                            },
                        )
                    }
                    Err(stale_reason) => {
                        let mut force_reconfirm_tools = BTreeSet::new();
                        force_reconfirm_tools.insert(tool_name.clone());
                        let resume_prompt = format!(
                            "[ApprovalInvalidated] 先前对扩展工具 `{tool_name}` 的批准已失效（{stale_reason}），本次未授予执行权限。严禁假设用户已批准；如仍需执行，请重新发现当前工具并发起调用以请求用户再次确认。"
                        );
                        let restored_pending_binding = removed_pending
                            .map(|b| (session_id.to_owned(), args_hash, b));
                        self.inner.resume_after_card_resolution(
                            CardResumeSpec {
                                engine: &engine,
                                session_id,
                                card_id,
                                removed_card,
                                previous_contract: None,
                                visible_prompt: &resume_prompt,
                                resumed: ResumedSubmission {
                                    skip_contract_evolve: true,
                                    model_prompt_override: Some(
                                        resume_prompt.clone(),
                                    ),
                                    display_text_override: Some(String::new()),
                                    skip_push_user_line: true,
                                    preserve_tool_approval: false,
                                    prompt_source: MessageSource::CardResume,
                                    bypass_busy_queue: true,
                                    origin_message_id: card_origin,
                                    dispatch_identity: resume_identity,
                                    force_reconfirm_tools,
                                    pre_staged,
                                    ..ResumedSubmission::default()
                                },
                                approval_grant: None,
                                restored_pending_binding,
                                denial_rollback: DenialRollback::Unchanged,
                            },
                        )
                    }
                }
            }
            (
                PendingCard::ToolApproval {
                    tool_name,
                    args_hash,
                    command_preview,
                    ..
                },
                CardSelection::DenyTool { reason },
            ) => {
                let deny_reason = reason
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("user denied tool execution")
                    .to_owned();
                let removed_card = engine
                    .begin_card_resolution(
                        session_id,
                        card_id,
                        TurnState::Idle,
                        None,
                        Vec::new(),
                    )
                    .map_err(|_| {
                        self.inner.state.report_storage_error();
                        "notice.session_storage_failed"
                    })?
                    .ok_or("notice.card_not_found")?;
                let removed_pending =
                    lock(&self.inner.state.pending_provider_approvals)
                        .remove(&(session_id.to_owned(), args_hash.clone()));
                let restored_pending_binding = removed_pending
                    .map(|b| (session_id.to_owned(), args_hash, b));
                let previous_denial = lock(&self.inner.state.denied_tool_turns)
                    .insert(session_id.to_owned(), deny_reason.clone());
                let deny_prompt = format!(
                    "[UserDenied] 用户已拒绝执行 `{tool_name}`（`{command_preview}`；原因：{deny_reason}）。严禁使用任何等价写命令或替代工具绕过此拒绝，请直接向用户确认已停止该操作。"
                );
                self.inner.resume_after_card_resolution(CardResumeSpec {
                    engine: &engine,
                    session_id,
                    card_id,
                    removed_card,
                    previous_contract: None,
                    visible_prompt: &deny_prompt,
                    resumed: ResumedSubmission {
                        skip_contract_evolve: true,
                        model_prompt_override: Some(deny_prompt.clone()),
                        display_text_override: Some(String::new()),
                        skip_push_user_line: true,
                        preserve_turn_denial: true,
                        prompt_source: MessageSource::CardResume,
                        bypass_busy_queue: true,
                        origin_message_id: card_origin,
                        dispatch_identity: resume_identity,
                        ..ResumedSubmission::default()
                    },
                    approval_grant: None,
                    restored_pending_binding,
                    denial_rollback: DenialRollback::Restore(previous_denial),
                })
            }
            (
                PendingCard::Disambiguation { .. },
                CardSelection::DenyTool { .. },
            ) => {
                engine
                    .dismiss_pending_card(
                        session_id,
                        card_id,
                        TurnState::Stopped,
                    )
                    .map_err(|_| {
                        self.inner.state.report_storage_error();
                        "notice.session_storage_failed"
                    })?
                    .ok_or("notice.card_not_found")?;
                let has_remaining = engine
                    .with_session(session_id, |rec| {
                        !rec.pending_cards.is_empty()
                    })
                    .unwrap_or(false);
                {
                    let mut live = lock(&self.inner.state.live);
                    if let Some(sess) = live.get_mut(session_id) {
                        if !has_remaining && !sess.status.is_busy() {
                            sess.status = TurnStatus::Stopped;
                            sess.turn_started_at = None;
                            sess.projection.lines.retain(|line| {
                                !matches!(
                                    line,
                                    ChatLine::Status { text }
                                        if text == TurnStatus::WaitingForUser.key()
                                )
                            });
                        }
                        sess.updated_at = now_ms();
                    }
                }
                if persist_index(&self.inner.state).is_err() {
                    self.inner.state.report_storage_error();
                }
                let root_id = self.root_session_id(session_id);
                self.inner
                    .state
                    .push_update(AgentUpdate::Session { id: root_id });
                self.inner.state.push_update(AgentUpdate::Sessions);
                Ok(CardActionOutcome::CardResolved {
                    card_id: card_id.to_owned(),
                    resumed: false,
                })
            }
            _ => Err("notice.card_selection_invalid"),
        }
    }

    fn verify_provider_approval_binding(
        &self,
        session_id: &str,
        record: &SessionRecord,
        tool_name: &str,
        args_hash: &str,
        pre_staged: &mut Option<PreStagedWorkerProviders>,
    ) -> Result<ProviderApprovalBinding, &'static str> {
        if record.role == SessionRole::Router
            || record.access_mode == flowy_agent_core::WorkAccessMode::ReadOnly
        {
            return Err("session no longer permits write providers");
        }
        let binding = lock(&self.inner.state.pending_provider_approvals)
            .get(&(session_id.to_owned(), args_hash.to_owned()))
            .cloned()
            .ok_or("provider approval missing or runtime restarted")?;
        let providers = self.inner.tool_providers();
        if !providers.iter().any(|entry| {
            entry.registration_id == binding.registration_id
                && entry.provider.id().trim() == binding.provider_id
        }) {
            return Err("provider instance was replaced or unregistered");
        }
        let current_cwd = self.inner.resolve_session_cwd(session_id, record);
        let current_cwd_key = normalize_cwd_key(&current_cwd);
        if binding.cwd_key != current_cwd_key {
            return Err("session working directory changed");
        }
        let staged = if let Some(existing) = pre_staged.as_ref().filter(|pre| {
            pre.matches(
                session_id,
                &current_cwd_key,
                &record.origin,
                record.access_mode,
                &providers,
            )
        }) {
            existing.staged.clone()
        } else {
            let ctx = ToolProviderContext {
                session_id,
                cwd: &current_cwd,
                origin: &record.origin,
                access_mode: record.access_mode,
            };
            let fresh = stage_tool_providers(&providers, &ctx);
            *pre_staged = Some(PreStagedWorkerProviders {
                session_id: session_id.to_owned(),
                cwd_key: current_cwd_key,
                origin: record.origin.clone(),
                access_mode: record.access_mode,
                provider_signatures: providers
                    .iter()
                    .map(|p| {
                        (p.provider.id().trim().to_owned(), p.registration_id)
                    })
                    .collect(),
                staged: fresh.clone(),
            });
            fresh
        };
        let mounted = merge_staged_providers(&ToolRegistry::new(), &staged);
        let Some(prov) = mounted.provenance.get(tool_name) else {
            return Err("tool is no longer mounted");
        };
        if prov.provider_id != binding.provider_id
            || prov.registration_id != binding.registration_id
            || prov.tool_fingerprint != binding.tool_fingerprint
        {
            return Err("tool definition, version, or provider changed");
        }
        Ok(binding)
    }
}

impl AgentRuntime {
    pub(super) fn schedule_pending_card_resolutions(self: &Arc<Self>) {
        if self.state.shutdown_requested.load(Ordering::Acquire)
            || !self.can_run_turns()
            || !lock(&self.config).uses_live()
        {
            return;
        }
        let engine = lock(&self.engine).clone();
        let Some(engine) = engine else {
            return;
        };
        let staged_sessions: Vec<String> = engine
            .sessions()
            .into_iter()
            .filter(|rec| {
                rec.pending_card_resolution.is_some()
                    || !rec.pending_card_resolutions.is_empty()
            })
            .map(|rec| rec.id)
            .collect();
        for session_id in staged_sessions {
            let weak = Arc::downgrade(self);
            self.runtime.spawn(async move {
                let Some(harness) = weak.upgrade() else {
                    return;
                };
                harness.resume_staged_card_resolution(&session_id);
            });
        }
    }

    pub(super) fn schedule_staged_card_resolution_for(
        self: &Arc<Self>,
        session_id: &str,
    ) {
        let weak = Arc::downgrade(self);
        let sid = session_id.to_owned();
        self.runtime.spawn(async move {
            let Some(harness) = weak.upgrade() else {
                return;
            };
            harness.resume_staged_card_resolution(&sid);
        });
    }

    fn resume_staged_card_resolution(self: &Arc<Self>, session_id: &str) {
        let _dispatch = lock(&self.state.dispatch);
        if self.state.shutdown_requested.load(Ordering::Acquire)
            || !self.can_run_turns()
            || !lock(&self.config).uses_live()
            || self.is_session_busy_or_active(session_id)
        {
            return;
        }
        let Some(engine) = lock(&self.engine).clone() else {
            return;
        };
        let Some(record) = engine.session(session_id) else {
            return;
        };
        let Some(staged) = record
            .pending_card_resolutions
            .first()
            .cloned()
            .or_else(|| record.pending_card_resolution.clone())
        else {
            return;
        };
        let restore_fallback = |harness: &Self, eng: &Engine, sid: &str| {
            let _ = eng.restore_pending_card_resolution(sid);
            if let Some(session) = lock(&harness.state.live).get_mut(sid) {
                session.status = TurnStatus::WaitingForUser;
                session.updated_at = now_ms();
            }
            let _ = persist_index(&harness.state);
            harness
                .state
                .push_update(AgentUpdate::Session { id: sid.to_owned() });
            harness.state.push_update(AgentUpdate::Sessions);
        };
        if let Some(ref target_lock) = staged.scoped_target_lock
            && super::target_scope::revalidate_target_lock(target_lock).is_err()
        {
            restore_fallback(self, &engine, session_id);
            return;
        }
        let Ok(plan) = build_disambig_resume_plan(
            &engine,
            &record,
            &staged.card,
            &staged.selected_object_ids,
            staged.origin_message_id.clone(),
            staged.previous_contract.as_ref(),
        ) else {
            restore_fallback(self, &engine, session_id);
            return;
        };
        let card_id = staged.card.card_id().to_owned();
        if self
            .resume_after_card_resolution(CardResumeSpec {
                engine: &engine,
                session_id,
                card_id: &card_id,
                removed_card: staged.card,
                previous_contract: plan.previous_contract,
                visible_prompt: &plan.visible_prompt,
                resumed: plan.resumed,
                approval_grant: None,
                restored_pending_binding: None,
                denial_rollback: DenialRollback::Unchanged,
            })
            .is_err()
        {
            restore_fallback(self, &engine, session_id);
        }
    }

    fn latest_worker_receipt(
        &self,
        worker_id: &str,
    ) -> Option<flowy_agent_core::AcceptedMessage> {
        AcceptanceQueue::new(self.state.root.clone())
            .all()
            .ok()?
            .into_iter()
            .rev()
            .find(|receipt| {
                !receipt.cancelled
                    && receipt
                        .target_session_id
                        .as_deref()
                        .or(receipt.session_hint.as_deref())
                        == Some(worker_id)
            })
    }

    pub(super) fn latest_worker_submission(
        &self,
        worker_id: &str,
    ) -> Option<PromptSubmission> {
        self.latest_worker_receipt(worker_id)
            .and_then(|receipt| receipt.submission)
    }

    fn resume_after_card_resolution(
        self: &Arc<Self>,
        spec: CardResumeSpec<'_>,
    ) -> Result<CardActionOutcome, &'static str> {
        let CardResumeSpec {
            engine,
            session_id,
            card_id,
            removed_card,
            previous_contract,
            visible_prompt,
            mut resumed,
            approval_grant,
            restored_pending_binding,
            denial_rollback,
        } = spec;
        let is_router = engine
            .with_session(session_id, |rec| rec.role == SessionRole::Router)
            .unwrap_or(false);
        if !is_router && resumed.structured_submission.is_none() {
            resumed.structured_submission =
                self.latest_worker_submission(session_id);
        }
        let has_remaining_cards = engine
            .with_session(session_id, |rec| !rec.pending_cards.is_empty())
            .unwrap_or(false);
        if !is_router && has_remaining_cards {
            if let Some(session) = lock(&self.state.live).get_mut(session_id) {
                session.status = TurnStatus::WaitingForUser;
                session.updated_at = now_ms();
            }
            if persist_index(&self.state).is_err() {
                self.state.report_storage_error();
            }
            self.state.push_update(AgentUpdate::Session {
                id: session_id.to_owned(),
            });
            self.state.push_update(AgentUpdate::Sessions);
            return Ok(CardActionOutcome::CardResolved {
                card_id: card_id.to_owned(),
                resumed: false,
            });
        }
        if is_router && self.is_session_busy_or_active(session_id) {
            if persist_index(&self.state).is_err() {
                self.state.report_storage_error();
            }
            self.state.push_update(AgentUpdate::Session {
                id: session_id.to_owned(),
            });
            self.state.push_update(AgentUpdate::Sessions);
            self.schedule_staged_card_resolution_for(session_id);
            return Ok(CardActionOutcome::CardResolved {
                card_id: card_id.to_owned(),
                resumed: true,
            });
        }
        {
            let mut live = lock(&self.state.live);
            if let Some(session) = live.get_mut(session_id) {
                session.status = TurnStatus::Idle;
                if !has_remaining_cards {
                    session.projection.lines.retain(|line| {
                        !matches!(
                            line,
                            ChatLine::Status { text }
                                if text == TurnStatus::WaitingForUser.key()
                        )
                    });
                }
            }
        }
        #[cfg(test)]
        {
            let hook = lock(&self.state.before_card_resume_submit_hook).clone();
            if let Some(hook) = hook
                && let Err(injected) = hook(session_id, card_id)
            {
                return Err(injected);
            }
        }
        let dispatch_result = (|| -> Result<(), &'static str> {
            let mut bytes = [0_u8; 16];
            getrandom::fill(&mut bytes).map_err(|_| "notice.agent_failed")?;
            let submission = u128::from_le_bytes(bytes);
            self.submit_message_targeted_locked(
                Some(session_id),
                visible_prompt,
                Some(submission),
                None,
                None,
                Some(resumed),
            )?;
            Ok(())
        })();
        if let Err(err) = dispatch_result {
            let _ = engine.abort_card_resolution(
                session_id,
                removed_card,
                previous_contract,
            );
            if let Some(grant) = approval_grant {
                let mut grants = lock(&self.state.approved_tool_calls);
                if let Some(list) = grants.get_mut(session_id) {
                    if let Some(pos) = list.iter().rposition(|g| *g == grant) {
                        list.remove(pos);
                    }
                    if list.is_empty() {
                        grants.remove(session_id);
                    }
                }
            }
            if let Some((sid, hash, binding)) = restored_pending_binding {
                lock(&self.state.pending_provider_approvals)
                    .insert((sid, hash), binding);
            }
            if let DenialRollback::Restore(prev) = denial_rollback {
                let mut denials = lock(&self.state.denied_tool_turns);
                if let Some(old) = prev {
                    denials.insert(session_id.to_owned(), old);
                } else {
                    denials.remove(session_id);
                }
            }
            {
                let mut live = lock(&self.state.live);
                if let Some(session) = live.get_mut(session_id) {
                    session.status = TurnStatus::WaitingForUser;
                    let already_waiting = matches!(
                        session.projection.lines.last(),
                        Some(ChatLine::Status { text })
                            if text == TurnStatus::WaitingForUser.key()
                    );
                    if !already_waiting {
                        session.projection.lines.push(ChatLine::Status {
                            text: TurnStatus::WaitingForUser.key().into(),
                        });
                    }
                }
            }
            let _ = persist_index(&self.state);
            self.state.push_update(AgentUpdate::Session {
                id: session_id.to_owned(),
            });
            self.state.push_update(AgentUpdate::Sessions);
            return Err(err);
        }
        let root_id = self.root_session_id_for(session_id);
        if root_id != session_id {
            self.state.push_update(AgentUpdate::Session { id: root_id });
        }
        Ok(CardActionOutcome::CardResolved {
            card_id: card_id.to_owned(),
            resumed: true,
        })
    }
}

impl AgentHandle {
    /// Optional graceful-close hint: pauses autonomous draining, cancels
    /// cancellable busy turns (preserving and waiting briefly for finalizing
    /// deliveries), flushes the UI index before and after reaping, and returns
    /// within the bounded timeout. Crash correctness never depends on calling
    /// this.
    pub fn prepare_shutdown(&self) {
        self.prepare_shutdown_with_timeout(std::time::Duration::from_secs(2));
    }

    /// Bounded variant of [`Self::prepare_shutdown`] so UI frameworks with
    /// strict quit deadlines can align the grace wait without losing the
    /// initial `persist_index` flush.
    pub fn prepare_shutdown_with_timeout(&self, timeout: std::time::Duration) {
        self.inner
            .state
            .shutdown_requested
            .store(true, Ordering::Release);
        self.inner
            .state
            .autonomous_drain
            .store(false, Ordering::Release);
        self.inner.state.drain_cancel.cancel();
        // Persist immediately so index updates survive even if the host exits
        // before child-process reaping completes.
        let _ = persist_index(&self.inner.state);
        let mut to_wait: BTreeSet<String> =
            self.busy_session_ids().into_iter().collect();
        let engine = lock(&self.inner.engine).clone();
        if let Some(engine) = &engine {
            for active_id in engine.active_session_ids() {
                to_wait.insert(active_id);
            }
        }
        let mut wait_list = Vec::new();
        for session_id in to_wait {
            if !self.inner.is_session_busy_or_active(&session_id)
                && self.inner.is_session_waiting_for_user(&session_id)
            {
                continue;
            }
            match self.cancel_task(TaskTarget::Session(session_id.clone())) {
                Ok(
                    CancelOutcome::Cancelled
                    | CancelOutcome::FinalizingNotCancellable,
                ) => {
                    // Wait for both cancelled turns reaping child processes AND
                    // finalizing deliveries finishing their atomic commit.
                    wait_list.push(session_id);
                }
                Ok(CancelOutcome::AlreadySettled) => {
                    // May still be reaping after an earlier cancel.
                    if engine
                        .as_ref()
                        .is_some_and(|eng| eng.is_active(&session_id))
                    {
                        wait_list.push(session_id);
                    }
                }
                Err(_) => {}
            }
        }
        if !wait_list.is_empty()
            && !timeout.is_zero()
            && let Some(engine) = engine
        {
            let deadline = std::time::Instant::now() + timeout;
            for session_id in wait_list {
                let remaining = deadline
                    .saturating_duration_since(std::time::Instant::now());
                if remaining.is_zero() {
                    break;
                }
                let _ = engine.wait_until_idle(&session_id, remaining);
            }
        }
        let _ = persist_index(&self.inner.state);
    }

    pub fn stop(&self) {
        let reap_wait = {
            let _dispatch = lock(&self.inner.state.dispatch);
            self.stop_locked()
        };
        self.inner.await_fast_cancel_settle(reap_wait);
    }

    pub fn stop_if_active(&self, expected: Option<&str>) {
        let reap_wait = {
            let _dispatch = lock(&self.inner.state.dispatch);
            if lock(&self.inner.state.active).as_deref() == expected {
                self.stop_locked()
            } else {
                None
            }
        };
        self.inner.await_fast_cancel_settle(reap_wait);
    }

    fn stop_locked(&self) -> Option<ReapTarget> {
        let id = lock(&self.inner.state.active).clone()?;
        self.inner
            .cancel_session_locked(&id)
            .ok()
            .and_then(|(_, wait)| wait)
    }
}

impl AgentRuntime {
    pub(super) fn cancel_task(
        &self,
        target: TaskTarget,
    ) -> Result<CancelOutcome, &'static str> {
        let (target_kind, target_id) = match &target {
            TaskTarget::Session(id) => ("session", id.clone()),
            TaskTarget::Receipt(id) => ("receipt", id.clone()),
        };
        let (outcome, reap_wait) = {
            let _dispatch = lock(&self.state.dispatch);
            match target {
                TaskTarget::Session(session_id) => {
                    self.cancel_session_locked(&session_id)?
                }
                TaskTarget::Receipt(receipt_id) => {
                    self.cancel_receipt_locked(&receipt_id)?
                }
            }
        };
        tracing::info!(
            target: "flowy.timeline",
            event = "cancelled",
            target_kind,
            target_id = %target_id,
            outcome = ?outcome,
            "task cancellation processed"
        );
        self.await_fast_cancel_settle(reap_wait);
        Ok(outcome)
    }

    pub(super) fn cancel_work(
        &self,
        root_session_id: &str,
        worker_id: &str,
    ) -> Result<StopWorkResult, &'static str> {
        let (result, reap_wait) = {
            let _dispatch = lock(&self.state.dispatch);
            let engine =
                lock(&self.engine).clone().ok_or("notice.agent_failed")?;
            let worker =
                verify_child_ownership(&engine, root_session_id, worker_id)?;
            let mut cancelled_receipt_ids =
                super::observer::cancel_receipts_for_sessions(
                    &self.state,
                    std::iter::once(worker_id),
                );
            let (session_outcome, reap_wait) =
                self.cancel_session_locked(worker_id)?;
            if session_outcome == CancelOutcome::FinalizingNotCancellable {
                let committed_artifact_ids: Vec<String> = engine
                    .session(worker_id)
                    .unwrap_or(worker)
                    .delivery_commits
                    .into_iter()
                    .filter(|c| c.completed_successfully)
                    .flat_map(|c| c.artifact_ids)
                    .collect();
                return Ok(StopWorkResult {
                    work_id: worker_id.to_owned(),
                    outcome: "finalizing_not_cancellable".to_owned(),
                    status: TurnStatus::SavingFiles.key().to_owned(),
                    cancelled_receipt_ids,
                    committed_artifact_ids,
                });
            }
            let cleared_waiting_or_backoff = if session_outcome
                == CancelOutcome::AlreadySettled
                && (!cancelled_receipt_ids.is_empty()
                    || !worker.pending_cards.is_empty()
                    || worker.status == TurnState::WaitingForUser
                    || lock(&self.state.live).get(worker_id).is_some_and(|s| {
                        s.status == TurnStatus::WaitingForUser
                    })) {
                let _ =
                    engine.clear_pending_cards(worker_id, TurnState::Stopped);
                if let Some(sub) = latest_session_submission_id(&worker)
                    && matches!(
                        worker.submission_outcomes.get(&sub),
                        None | Some(SubmissionOutcome::Failed { .. })
                    )
                {
                    let _ = engine.set_submission_outcome(
                        worker_id,
                        &sub,
                        SubmissionOutcome::Aborted,
                    );
                }
                if let Some(live) = lock(&self.state.live).get_mut(worker_id) {
                    live.status = TurnStatus::Stopped;
                    live.turn_started_at = None;
                    clear_live_heartbeat(live);
                    live.updated_at = now_ms();
                }
                let _ = persist_index(&self.state);
                true
            } else {
                false
            };
            cancelled_receipt_ids.sort();
            cancelled_receipt_ids.dedup();
            let live_status = lock(&self.state.live)
                .get(worker_id)
                .map_or(TurnStatus::Stopped, |s| s.status.clone());
            let outcome = if session_outcome == CancelOutcome::Cancelled {
                if matches!(live_status, TurnStatus::Stopping) {
                    "stopping"
                } else {
                    "cancelled"
                }
            } else if !cancelled_receipt_ids.is_empty()
                || cleared_waiting_or_backoff
            {
                "cancelled"
            } else {
                "already_settled"
            };
            self.state.push_update(AgentUpdate::Session {
                id: worker_id.to_owned(),
            });
            self.state.push_update(AgentUpdate::Session {
                id: root_session_id.to_owned(),
            });
            (
                StopWorkResult {
                    work_id: worker_id.to_owned(),
                    outcome: outcome.to_owned(),
                    status: live_status.key().to_owned(),
                    cancelled_receipt_ids,
                    committed_artifact_ids: Vec::new(),
                },
                reap_wait,
            )
        };
        self.await_fast_cancel_settle(reap_wait);
        let mut final_result = result;
        let latest_status = lock(&self.state.live)
            .get(worker_id)
            .map(|s| s.status.clone());
        if let Some(status) = latest_status {
            status.key().clone_into(&mut final_result.status);
            if final_result.outcome == "stopping"
                && !matches!(status, TurnStatus::Stopping)
            {
                "cancelled".clone_into(&mut final_result.outcome);
            }
        }
        tracing::info!(
            target: "flowy.timeline",
            event = "cancelled",
            work_id = %final_result.work_id,
            root_session_id = %root_session_id,
            outcome = %final_result.outcome,
            status = %final_result.status,
            cancelled_receipt_count = final_result.cancelled_receipt_ids.len(),
            "worker cancellation settled"
        );
        Ok(final_result)
    }

    pub(super) fn revise_work(
        self: &Arc<Self>,
        root_session_id: &str,
        worker_id: &str,
        revision_brief: &str,
        request_id: Option<&str>,
    ) -> Result<DispatchWorkResult, &'static str> {
        if self.state.shutdown_requested.load(Ordering::Acquire) {
            return Err("HOST_SHUTTING_DOWN");
        }
        let brief = revision_brief.trim();
        let req_id = request_id.map(str::trim).filter(|s| !s.is_empty());
        let dispatch_identity = req_id.map(|r| format!("req:{r}"));
        if brief.is_empty() {
            return Err("INVALID_ARGS");
        }
        let fingerprint =
            dispatch_fingerprint("revise", Some(worker_id), None, brief, &[]);
        let now = now_ms();
        let corr_id = req_id.map_or_else(
            || format!("corr-{now}-{}", super::next_stamp()),
            str::to_owned,
        );
        let (
            engine,
            worker_mode,
            reap_wait,
            target_version,
            origin_message_id,
            already_enqueued,
            latest_receipt_is_plain,
            prior_worker_submission,
        ) = {
            let _dispatch = lock(&self.state.dispatch);
            let engine =
                lock(&self.engine).clone().ok_or("notice.agent_failed")?;
            let worker =
                verify_child_ownership(&engine, root_session_id, worker_id)?;
            // Fail closed on missing/unsafe bound workspace directories BEFORE
            // registering a correction or destructively cancelling the active worker.
            self.validate_session_workspace_by_record(worker_id, &worker)?;
            if let Some(parent) = engine.session(root_session_id) {
                self.validate_session_workspace_by_record(
                    root_session_id,
                    &parent,
                )?;
            }
            if let Some(dedup) = self.lookup_idempotent_dispatch(
                &engine,
                root_session_id,
                req_id,
                dispatch_identity.as_deref(),
                &fingerprint,
                Some(worker.access_mode),
            )? {
                return Ok(dedup);
            }
            if let Some(req_id) = req_id
                && let Some(existing) = worker
                    .revision_ledger
                    .iter()
                    .find(|c| c.correction_id == req_id)
            {
                if existing.fingerprint != fingerprint {
                    return Err("IDEMPOTENCY_CONFLICT");
                }
                if let Some(ref rid) = existing.receipt_id {
                    let status = self
                        .child_works(root_session_id)
                        .into_iter()
                        .find(|w| w.work_id == worker_id)
                        .map_or_else(
                            || {
                                super::router::ChildWorkState::Queued
                                    .as_str()
                                    .to_owned()
                            },
                            |w| w.state.as_str().to_owned(),
                        );
                    return Ok(DispatchWorkResult {
                        work_id: worker_id.to_owned(),
                        receipt_id: rid.clone(),
                        status,
                        access_mode: worker.access_mode,
                        deduplicated: true,
                    });
                }
            }
            super::queue::ensure_work_effects_settled(
                &self.state.root,
                worker_id,
            )?;
            let origin_message_id = latest_session_submission_id(&worker)
                .and_then(|sub| {
                    worker
                        .submission_attributions
                        .get(&sub)
                        .and_then(|a| a.origin_message_id.clone())
                })
                .or_else(|| {
                    worker
                        .receipt_attributions
                        .values()
                        .rfind(|a| a.origin_message_id.is_some())
                        .and_then(|a| a.origin_message_id.clone())
                })
                .or_else(|| {
                    worker
                        .revision_ledger
                        .iter()
                        .rev()
                        .find_map(|c| c.origin_message_id.clone())
                });
            // Persist `CorrectionRecord` BEFORE cancelling prior receipts or active
            // turns, closing the cancel-to-enqueue crash window deterministically.
            let target_version = engine
                .register_work_correction(
                    worker_id,
                    &corr_id,
                    brief,
                    origin_message_id.clone(),
                    &fingerprint,
                    now,
                )
                .map_err(|_| {
                    self.state.report_storage_error();
                    "notice.session_storage_failed"
                })?;
            lock(&self.state.worker_task_versions)
                .insert(worker_id.to_owned(), target_version);
            // Capture the worker's latest active receipt submission BEFORE
            // `cancel_receipts_for_sessions` marks it cancelled so cold-restart
            // revisions preserve active turn scope while plain continuations
            // never resurrect an earlier turn's attachments or skills.
            let latest_receipt = self.latest_worker_receipt(worker_id);
            let latest_receipt_is_plain = latest_receipt
                .as_ref()
                .is_some_and(|receipt| receipt.submission.is_none());
            let prior_worker_submission = latest_receipt.and_then(|receipt| {
                let origin_matches = match (
                    origin_message_id.as_deref(),
                    receipt.origin_message_id.as_deref(),
                ) {
                    (Some(expected), Some(actual)) => expected == actual,
                    _ => true,
                };
                origin_matches.then_some(receipt.submission).flatten()
            });
            let _ = super::observer::cancel_receipts_for_sessions(
                &self.state,
                std::iter::once(worker_id),
            );
            let (_cancel_outcome, reap_wait) =
                self.cancel_session_locked(worker_id)?;
            self.state.push_update(AgentUpdate::Session {
                id: root_session_id.to_owned(),
            });
            self.state.push_update(AgentUpdate::Sessions);
            (
                engine,
                worker.access_mode,
                reap_wait,
                target_version,
                origin_message_id,
                false,
                latest_receipt_is_plain,
                prior_worker_submission,
            )
        };
        let _ = already_enqueued;

        // Allow fast async aborts to unwind briefly outside `_dispatch` without
        // blocking or aborting when an active step takes longer to reap (strict
        // `expected_task_version` receipts cleanly await idle claim in queue).
        self.await_fast_cancel_settle(reap_wait);

        let dispatched = {
            let _dispatch = lock(&self.state.dispatch);
            if self.state.shutdown_requested.load(Ordering::Acquire) {
                return Err("HOST_SHUTTING_DOWN");
            }
            let worker =
                verify_child_ownership(&engine, root_session_id, worker_id)?;
            // Re-validate bound workspace directories after cancel-settle
            // before enqueuing the revised receipt (closes TOCTOU window).
            self.validate_session_workspace_by_record(worker_id, &worker)?;
            if let Some(parent) = engine.session(root_session_id) {
                self.validate_session_workspace_by_record(
                    root_session_id,
                    &parent,
                )?;
            }
            if let Some(dedup) = self.lookup_idempotent_dispatch(
                &engine,
                root_session_id,
                req_id,
                dispatch_identity.as_deref(),
                &fingerprint,
                Some(worker.access_mode),
            )? {
                return Ok(dedup);
            }
            if worker.current_task_version() > target_version {
                return Ok(DispatchWorkResult {
                    work_id: worker_id.to_owned(),
                    receipt_id: worker
                        .revision_ledger
                        .iter()
                        .rfind(|c| {
                            c.status == CorrectionStatus::ReceiptEnqueued
                        })
                        .and_then(|c| c.receipt_id.clone())
                        .unwrap_or_default(),
                    status: "queued".to_owned(),
                    access_mode: worker_mode,
                    deduplicated: false,
                });
            }
            super::queue::ensure_work_effects_settled(
                &self.state.root,
                worker_id,
            )?;
            if !worker.pending_cards.is_empty()
                || worker.status == TurnState::WaitingForUser
            {
                let _ = engine.clear_pending_cards(worker_id, TurnState::Idle);
                if let Some(live) = lock(&self.state.live).get_mut(worker_id) {
                    live.status = TurnStatus::Idle;
                    live.updated_at = now_ms();
                }
                let _ = persist_index(&self.state);
            }
            #[cfg(test)]
            {
                let hook = lock(&self.state.before_revise_enqueue_hook).clone();
                if let Some(hook) = hook
                    && let Err(injected) = hook(worker_id, &corr_id)
                {
                    return Err(injected);
                }
            }
            let now = now_ms();
            let queue = AcceptanceQueue::new(self.state.root.clone());
            let dispatch_origin = DispatchOrigin {
                router_session_id: Some(root_session_id.to_owned()),
                origin_message_id: origin_message_id.clone(),
                dispatch_identity: dispatch_identity.clone(),
                dispatch_fingerprint: Some(fingerprint.clone()),
                expected_task_version: Some(target_version),
                expected_deliverables:
                    crate::verify::BriefContract::from_brief(brief)
                        .required_items,
                dependency: None,
            };
            let inherited_submission = if latest_receipt_is_plain {
                None
            } else {
                origin_message_id
                    .as_deref()
                    .map(|oid| {
                        self.router_turn_submission_with_fallback(
                            root_session_id,
                            oid,
                        )
                    })
                    .filter(|ctx| !ctx.is_empty())
                    .map(|ctx| PromptSubmission {
                        text: brief.to_owned(),
                        display_text: None,
                        skills: ctx.inherited_skills,
                        references: ctx.context_references,
                        attachments: ctx.authorized_attachments,
                        quote: None,
                    })
                    .or_else(|| {
                        prior_worker_submission.map(|mut sub| {
                            brief.clone_into(&mut sub.text);
                            sub.display_text = None;
                            sub
                        })
                    })
            };
            let receipt = match inherited_submission {
                Some(structured) => queue.accept_strict_with_submission(
                    worker_id,
                    structured,
                    req_id,
                    dispatch_origin,
                    now,
                ),
                None => queue.accept_strict_with_origin(
                    worker_id,
                    brief,
                    req_id,
                    dispatch_origin,
                    now,
                ),
            }
            .map_err(|_| {
                self.state.report_storage_error();
                "notice.session_storage_failed"
            })?;
            let _ = engine.mark_work_correction_enqueued(
                worker_id,
                &corr_id,
                &receipt.id,
            );
            if let Some(explicit_id) = req_id
                && engine
                    .record_dispatch_request(
                        root_session_id,
                        DispatchRecord {
                            request_id: explicit_id.to_owned(),
                            fingerprint,
                            worker_id: worker_id.to_owned(),
                            receipt_id: receipt.id.clone(),
                            origin_message_id: origin_message_id.clone(),
                            dispatch_identity: dispatch_identity.clone(),
                            created_at_ms: now,
                        },
                    )
                    .is_err()
            {
                let _ = queue.cancel(&receipt.id, now_ms());
                self.state.report_storage_error();
                return Err("notice.session_storage_failed");
            }
            let _ = engine.record_worker_receipt_attribution(
                worker_id,
                &receipt.id,
                SubmissionAttribution {
                    router_session_id: Some(root_session_id.to_owned()),
                    origin_message_id,
                    dispatch_identity,
                    receipt_id: Some(receipt.id.clone()),
                    attempt_id: None,
                },
            );
            self.state.push_update(AgentUpdate::Receipt {
                id: receipt.id.clone(),
                state: ReceiptState::Queued,
            });
            self.state.push_update(AgentUpdate::Session {
                id: root_session_id.to_owned(),
            });
            DispatchWorkResult {
                work_id: worker_id.to_owned(),
                receipt_id: receipt.id,
                status: "queued".to_owned(),
                access_mode: worker_mode,
                deduplicated: false,
            }
        };
        if self.state.autonomous_drain.load(Ordering::Acquire) {
            self.kick_autonomous_drain();
        }
        Ok(dispatched)
    }

    /// Fast stream aborts unwind within a few milliseconds; wait briefly
    /// OUTSIDE `_dispatch` so other sessions are never blocked while genuinely
    /// slow-reaping child tools remain honestly observable in `Stopping`.
    pub(super) fn await_fast_cancel_settle(&self, target: Option<ReapTarget>) {
        let Some((eng, id)) = target else {
            return;
        };
        if eng.wait_until_idle(&id, std::time::Duration::from_millis(50)) {
            let transitioned = {
                let mut live = lock(&self.state.live);
                if let Some(session) = live.get_mut(&id)
                    && matches!(session.status, TurnStatus::Stopping)
                {
                    session.status = TurnStatus::Stopped;
                    session.turn_started_at = None;
                    clear_live_heartbeat(session);
                    session.updated_at = now_ms();
                    let already_stopped = matches!(
                        session.projection.lines.last(),
                        Some(ChatLine::Status { text })
                            if text == TurnStatus::Stopped.key()
                    );
                    if !already_stopped {
                        session.projection.lines.push(ChatLine::Status {
                            text: TurnStatus::Stopped.key().into(),
                        });
                    }
                    true
                } else {
                    false
                }
            };
            if transitioned {
                if persist_index(&self.state).is_err() {
                    self.state.report_storage_error();
                }
                self.state.push_update(AgentUpdate::Session { id });
                self.state.push_update(AgentUpdate::Sessions);
            }
        }
    }

    pub(super) fn cancel_session_locked(
        &self,
        id: &str,
    ) -> Result<(CancelOutcome, Option<ReapTarget>), &'static str> {
        let engine = lock(&self.engine).clone();
        let (live_busy, live_stopping) =
            lock(&self.state.live)
                .get(id)
                .map_or((false, false), |session| {
                    (
                        session.status.is_busy(),
                        matches!(session.status, TurnStatus::Stopping),
                    )
                });
        let engine_cancelling =
            engine.as_ref().is_some_and(|eng| eng.is_cancelling(id));
        if live_stopping || engine_cancelling {
            return Ok((CancelOutcome::AlreadySettled, None));
        }
        let engine_busy = engine.as_ref().is_some_and(|eng| {
            eng.session(id).is_some_and(|rec| rec.status.is_busy())
                || eng.is_active(id)
        });
        if !live_busy && !engine_busy {
            return Ok((CancelOutcome::AlreadySettled, None));
        }
        let mut storage_err: Option<&'static str> = None;
        if let Some(eng) = &engine {
            match eng.request_cancel(id) {
                Ok(false) => {
                    return Ok((CancelOutcome::FinalizingNotCancellable, None));
                }
                Ok(true) => {}
                Err(error) => {
                    log_storage_io_error(
                        "cancel agent turn",
                        &flowy_agent_core::SessionIndex::path(&self.state.root),
                        &error,
                    );
                    self.state.report_storage_error();
                    storage_err = Some("notice.session_storage_failed");
                }
            }
        }
        let still_reaping =
            engine.as_ref().is_some_and(|eng| eng.is_active(id));
        {
            let mut live = lock(&self.state.live);
            if let Some(session) = live.get_mut(id) {
                session.title_signal.cancel();
                session.projection.flush();
                if session.status.is_busy() {
                    if still_reaping {
                        session.status = TurnStatus::Stopping;
                        let hb = session
                            .heartbeat
                            .get_or_insert_with(Default::default);
                        "stopping".clone_into(&mut hb.current_action);
                        hb.next_check_hint = Some(
                            "reaping active tools and writing stop handoff"
                                .to_owned(),
                        );
                        hb.awaiting_evidence = true;
                    } else {
                        session.status = TurnStatus::Stopped;
                        session.projection.lines.push(ChatLine::Status {
                            text: session.status.key().into(),
                        });
                        session.turn_started_at = None;
                    }
                }
                session.updated_at = now_ms();
            }
        }
        let matching_claims =
            super::take_session_claims(&self.state.active_claims, id);
        for claim in matching_claims {
            claim.heartbeat_cancel.cancel();
            let queue = AcceptanceQueue::new(self.state.root.clone());
            if queue.cancel(&claim.receipt_id, now_ms()).unwrap_or(false) {
                self.state.push_update(AgentUpdate::Receipt {
                    id: claim.receipt_id,
                    state: ReceiptState::Cancelled,
                });
            }
        }
        if persist_index(&self.state).is_err() {
            self.state.report_storage_error();
        }
        self.state
            .push_update(AgentUpdate::Session { id: id.to_owned() });
        self.state.push_update(AgentUpdate::Sessions);
        if let Some(err) = storage_err {
            return Err(err);
        }
        let reap_wait = if still_reaping {
            engine.map(|eng| (eng, id.to_owned()))
        } else {
            None
        };
        Ok((CancelOutcome::Cancelled, reap_wait))
    }

    fn cancel_receipt_locked(
        &self,
        receipt_id: &str,
    ) -> Result<(CancelOutcome, Option<ReapTarget>), &'static str> {
        let active_session = lock(&self.state.active_claims)
            .get(receipt_id)
            .map(|claim| claim.session_id.clone());
        if let Some(session_id) = active_session {
            return self.cancel_session_locked(&session_id);
        }
        let queue = AcceptanceQueue::new(self.state.root.clone());
        match queue.cancel(receipt_id, now_ms()) {
            Ok(true) => {
                self.state.push_update(AgentUpdate::Receipt {
                    id: receipt_id.to_owned(),
                    state: ReceiptState::Cancelled,
                });
                Ok((CancelOutcome::Cancelled, None))
            }
            Ok(false) => Ok((CancelOutcome::AlreadySettled, None)),
            Err(_) => {
                self.state.report_storage_error();
                Err("notice.session_storage_failed")
            }
        }
    }
}

pub(super) fn latest_session_submission_id(
    record: &SessionRecord,
) -> Option<String> {
    record
        .messages
        .iter()
        .rev()
        .find(|msg| {
            msg.role == Role::User
                && !matches!(
                    msg.source,
                    MessageSource::SystemEvent { .. }
                        | MessageSource::AutomationResult(..)
                        | MessageSource::Reminder { .. }
                )
                && (msg.id.starts_with("submission-")
                    || record.submission_outcomes.contains_key(&msg.id)
                    || record.submission_revisions.contains_key(&msg.id))
        })
        .map(|msg| msg.id.clone())
        .or_else(|| {
            record
                .delivery_commits
                .iter()
                .rev()
                .find(|commit| {
                    !commit.submission_id.starts_with("submission-override-")
                })
                .or_else(|| record.delivery_commits.last())
                .map(|commit| commit.submission_id.clone())
        })
        .or_else(|| {
            record
                .submission_revisions
                .iter()
                .max_by_key(|(_, rev)| **rev)
                .map(|(sub, _)| sub.clone())
        })
        .or_else(|| record.submission_outcomes.keys().next_back().cloned())
}

/// Returns `true` when `submission_id` has crossed its durable LLM commit point.
///
/// Matches `SubmissionOutcome::Completed | Partial` or a successful
/// `DeliveryCommit` in `history.json`. Even if the Library marker still needs
/// `retry_delivery`, the LLM turn must never be re-executed on restart. Never
/// mistakes an `Error`, `Aborted`, or pre-run `User`-only prompt for committed.
pub(super) fn submission_committed_in_session(
    record: &SessionRecord,
    submission_id: &str,
) -> bool {
    if let Some(outcome) = record.submission_outcomes.get(submission_id) {
        return matches!(
            outcome,
            SubmissionOutcome::Completed | SubmissionOutcome::Partial { .. }
        );
    }
    if let Some(commit) = record
        .delivery_commits
        .iter()
        .find(|commit| commit.submission_id == submission_id)
    {
        return commit.completed_successfully;
    }
    // Legacy fallback for sessions written before `submission_outcomes`
    // existed: only an explicitly Completed session with post-prompt output
    // qualifies; Error / Stopped / Running never reconcile as Completed.
    if record.status != TurnState::Completed {
        return false;
    }
    let Some(user_idx) = record
        .messages
        .iter()
        .position(|msg| msg.id == submission_id && msg.role == Role::User)
    else {
        return false;
    };
    record.messages[user_idx + 1..]
        .iter()
        .take_while(|msg| {
            !matches!(
                msg.source,
                MessageSource::User | MessageSource::CardResume
            )
        })
        .any(|msg| {
            msg.role == Role::Assistant
                || matches!(msg.source, MessageSource::Tool { .. })
        })
}

/// Re-evaluate `Partial` submissions for `target_revision` after an override.
///
/// `extra_delivered` passes a single reused snapshot's `(display_name,
/// delivery_key)` without mutating a prior turn's `submission_revisions`.
pub(super) fn reconcile_partial_work_after_override(
    engine: &Engine,
    store: &ArtifactStore,
    session_id: &str,
    target_revision: Option<u32>,
    extra_delivered: Option<(&str, &str)>,
) {
    reconcile_partial_work_inner(
        engine,
        store,
        session_id,
        target_revision,
        extra_delivered,
    );
}

pub(super) fn reconcile_partial_work_for_revision(
    engine: &Engine,
    store: &ArtifactStore,
    session_id: &str,
    target_revision: Option<u32>,
) {
    reconcile_partial_work_inner(
        engine,
        store,
        session_id,
        target_revision,
        None,
    );
}

fn missing_item_satisfied(
    missing_label: &str,
    delivered: &[(&str, &str)],
) -> bool {
    let label = missing_label.trim();
    if label.is_empty() {
        return false;
    }
    let lower = label.to_ascii_lowercase();
    delivered.iter().any(|(name, key)| {
        let name_lower = name.to_ascii_lowercase();
        let key_lower = key.to_ascii_lowercase();
        if let Some(ext) = lower.strip_prefix("*.") {
            let suffix = format!(".{ext}");
            name_lower.ends_with(&suffix) || key_lower.ends_with(&suffix)
        } else if lower.contains('.') {
            name_lower == lower || key_lower == lower
        } else {
            let suffix = format!(".{lower}");
            name_lower.ends_with(&suffix) || key_lower.ends_with(&suffix)
        }
    })
}

fn reconcile_partial_work_inner(
    engine: &Engine,
    store: &ArtifactStore,
    session_id: &str,
    target_revision: Option<u32>,
    extra_delivered: Option<(&str, &str)>,
) {
    let Some(record) = engine.session(session_id) else {
        return;
    };
    let Some(contract) = record.work_contract.as_ref() else {
        return;
    };
    if contract.required_items.is_empty() {
        return;
    }
    let active_rev = target_revision.unwrap_or(contract.revision);
    let Ok(committed_ids) = store.committed_ids() else {
        return;
    };
    let mut delivered: Vec<(String, String)> = Vec::new();
    for commit in &record.delivery_commits {
        let commit_rev = record
            .submission_revisions
            .get(&commit.submission_id)
            .copied();
        if commit_rev != Some(active_rev) {
            continue;
        }
        for artifact_id in &commit.artifact_ids {
            if committed_ids.contains(artifact_id)
                && let Ok(Some(item)) = store.get(artifact_id)
                && !matches!(
                    item.manifest.publication_state,
                    PublicationState::Deleted | PublicationState::DeletePending
                )
            {
                delivered.push((
                    item.manifest.receipt.display_name,
                    item.manifest.receipt.delivery_key,
                ));
            }
        }
    }
    if let Some((name, key)) = extra_delivered {
        delivered.push((name.to_owned(), key.to_owned()));
    }
    let pairs: Vec<(&str, &str)> = delivered
        .iter()
        .map(|(n, k)| (n.as_str(), k.as_str()))
        .collect();
    let legacy_untagged = record.submission_revisions.is_empty()
        && active_rev == contract.revision;
    let partial_subs: Vec<(String, Vec<String>)> = record
        .submission_outcomes
        .iter()
        .filter_map(|(sub_id, outcome)| {
            let SubmissionOutcome::Partial { missing } = outcome else {
                return None;
            };
            let matches_rev = match record.submission_revisions.get(sub_id) {
                Some(&rev) => rev == active_rev,
                None => legacy_untagged,
            };
            matches_rev.then(|| (sub_id.clone(), missing.clone()))
        })
        .collect();
    if partial_subs.is_empty() {
        return;
    }
    let current_rev_missing = (active_rev == contract.revision)
        .then(|| contract.missing_deliverables(&pairs));
    for (sub_id, old_missing) in partial_subs {
        let missing = if let Some(computed) = &current_rev_missing {
            computed.clone()
        } else {
            // Older revision after `record.work_contract` evolved: narrow the
            // recorded `Partial { missing }` list against `active_rev`'s
            // delivered items rather than injecting newer-revision items.
            old_missing
                .into_iter()
                .filter(|item| !missing_item_satisfied(item, &pairs))
                .collect()
        };
        let next = if missing.is_empty() {
            SubmissionOutcome::Completed
        } else {
            SubmissionOutcome::Partial { missing }
        };
        let _ = engine.set_submission_outcome(session_id, &sub_id, next);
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DependencyDeliverable {
    pub(super) artifact_id: String,
    pub(super) display_name: String,
    pub(super) delivery_key: String,
    pub(super) sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct DependencyContext {
    pub(super) spec: WorkDependencySpec,
    pub(super) bound_version: u32,
    pub(super) deliverables: Vec<DependencyDeliverable>,
    pub(super) summary_excerpt: Option<String>,
}

impl DependencyContext {
    pub(super) fn prompt_block(&self) -> String {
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
pub(super) enum PredecessorReadiness {
    Waiting,
    Ready(DependencyContext),
    Invalid(String),
}

pub(super) fn effective_receipt_dependency(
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
            super::work_events::extract_worker_submission_output(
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
            super::work_events::extract_worker_submission_output(
                rec, None, None,
            )
        && !text.trim().is_empty()
    {
        summary_excerpt = Some(flowy_agent_core::log_preview(text.trim(), 600));
    }
    (deliverables, had_commit_for_ver, summary_excerpt)
}

pub(super) fn evaluate_predecessor(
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
            super::TurnStatus::Running
                | super::TurnStatus::Stopping
                | super::TurnStatus::WaitingForUser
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
pub(super) fn recover_session_deliveries(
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

pub(super) struct DependencyValidatingCommitter {
    store: ArtifactStore,
    engine: Arc<Engine>,
    state: Arc<super::HostState>,
    dependency: flowy_agent_core::DeliveryDependency,
}

impl DependencyValidatingCommitter {
    pub(super) fn new(
        store: ArtifactStore,
        engine: Arc<Engine>,
        state: Arc<super::HostState>,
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
