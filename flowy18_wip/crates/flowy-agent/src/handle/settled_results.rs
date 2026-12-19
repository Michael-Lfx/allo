//! Pure-domain extraction of settled (completed) root conversation results.
//!
//! Keeps notification/unread concepts completely out of `flowy-agent`: this
//! module only answers "which root sessions have a settled, unblocked completed
//! result after `since_ms`?" with a deterministic `settlement_key` that
//! coalesces Worker delivery and Router wrap-up for the same user prompt.

use std::collections::{BTreeSet, HashMap};

use flowy_agent_core::{
    MessageSource, Role, SessionRecord, SessionRole, SubmissionOutcome,
    TurnState,
};

use crate::artifact_store::{ArtifactStore, PublicationState};

use super::attention::clip_attention_summary;
use super::automation::is_non_interactive_worker_record;
use super::{AgentHandle, lock};

const SUMMARY_MAX_CHARS: usize = 96;

/// Pure-domain fact representing a settled completed result for a root session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettledSessionResult {
    pub root_session_id: String,
    /// Stable coalescing key within `root_session_id`. Prefers the originating
    /// user prompt `origin_message_id` when available so Worker delivery and
    /// Router wrap-up map to the exact same key; falls back to `submission_id`.
    pub settlement_key: String,
    pub title: String,
    pub summary: String,
    pub deliverable_count: usize,
    pub completed_at_ms: u64,
}

impl AgentHandle {
    /// Returns all settled, unblocked root session completions newer than
    /// `since_ms`, sorted newest first.
    #[must_use]
    pub fn settled_session_results_since(
        &self,
        since_ms: u64,
    ) -> Vec<SettledSessionResult> {
        let Some(engine) = lock(&self.inner.engine).clone() else {
            return Vec::new();
        };
        let sessions = engine.sessions();
        let pending_receipts = self.pending_receipt_session_ids();
        let attention_map = self.session_attention_map();
        let artifact_store = self.inner.state.artifact_store.get();
        let by_root = group_children_by_root(&sessions);

        let mut results = Vec::new();
        for rec in &sessions {
            if rec.root_session_id.is_some() || rec.role == SessionRole::Worker
            {
                continue;
            }
            if attention_map
                .get(&rec.id)
                .is_some_and(|list| !list.is_empty())
            {
                continue;
            }
            let all_children =
                by_root.get(&rec.id).map_or(&[][..], Vec::as_slice);
            let user_children: Vec<&SessionRecord> = all_children
                .iter()
                .copied()
                .filter(|child| !is_non_interactive_worker_record(child))
                .collect();
            let family_ids = build_family_ids(&rec.id, &user_children);
            if self.session_family_has_inflight_work(
                &engine,
                &rec.id,
                &family_ids,
                &pending_receipts,
            ) {
                continue;
            }
            let live_preview = self.session_preview(&rec.id);
            if let Some(settled) = settled_result_for_root(
                rec,
                &user_children,
                live_preview.as_deref(),
                artifact_store,
                since_ms,
            ) {
                results.push(settled);
            }
        }
        results.sort_by(|a, b| {
            b.completed_at_ms
                .cmp(&a.completed_at_ms)
                .then_with(|| a.root_session_id.cmp(&b.root_session_id))
        });
        results
    }

    /// Returns the latest settled, unblocked completed result for the root
    /// conversation owning `completed_session_id`, or `None` if the session is
    /// an automation run worker, still in flight, archived, blocked, or has no
    /// completed result yet.
    #[must_use]
    pub fn latest_settled_session_result(
        &self,
        completed_session_id: &str,
    ) -> Option<SettledSessionResult> {
        let root_id = self.root_session_id(completed_session_id);
        let engine = lock(&self.inner.engine).clone()?;
        let sessions = engine.sessions();
        let root = sessions.iter().find(|rec| rec.id == root_id)?;
        if completed_session_id != root_id
            && sessions
                .iter()
                .find(|rec| rec.id == completed_session_id)
                .is_some_and(is_non_interactive_worker_record)
        {
            return None;
        }
        if self.session_needs_attention(&root_id) {
            return None;
        }
        let user_children: Vec<&SessionRecord> = sessions
            .iter()
            .filter(|rec| {
                rec.root_session_id.as_deref() == Some(&root_id)
                    && !is_non_interactive_worker_record(rec)
            })
            .collect();
        let family_ids = build_family_ids(&root_id, &user_children);
        let pending_receipts = self.pending_receipt_session_ids();
        if self.session_family_has_inflight_work(
            &engine,
            &root_id,
            &family_ids,
            &pending_receipts,
        ) {
            return None;
        }
        let live_preview = self.session_preview(&root_id);
        let artifact_store = self.inner.state.artifact_store.get();
        settled_result_for_root(
            root,
            &user_children,
            live_preview.as_deref(),
            artifact_store,
            0,
        )
    }
}

fn build_family_ids(
    root_id: &str,
    children: &[&SessionRecord],
) -> BTreeSet<String> {
    std::iter::once(root_id.to_owned())
        .chain(children.iter().map(|child| child.id.clone()))
        .collect()
}

fn group_children_by_root<'a>(
    sessions: &'a [SessionRecord],
) -> HashMap<String, Vec<&'a SessionRecord>> {
    let mut map: HashMap<String, Vec<&'a SessionRecord>> = HashMap::new();
    for rec in sessions {
        if let Some(root_id) = &rec.root_session_id {
            map.entry(root_id.clone()).or_default().push(rec);
        }
    }
    map
}

pub(super) fn settled_result_for_root(
    root: &SessionRecord,
    children: &[&SessionRecord],
    live_preview: Option<&str>,
    artifact_store: Option<&ArtifactStore>,
    since_ms: u64,
) -> Option<SettledSessionResult> {
    if root.archived
        || root.status.is_busy()
        || matches!(root.status, TurnState::WaitingForUser)
        || !root.pending_cards.is_empty()
        || !root.pending_router_followups.is_empty()
    {
        return None;
    }
    let user_children: Vec<&SessionRecord> = children
        .iter()
        .copied()
        .filter(|child| !is_non_interactive_worker_record(child))
        .collect();
    if user_children.iter().any(|child| {
        child.status.is_busy()
            || matches!(child.status, TurnState::WaitingForUser)
            || !child.pending_cards.is_empty()
    }) {
        return None;
    }

    let (settlement_key, completed_at_ms, matched_summary) =
        resolve_latest_settlement(root, &user_children)?;
    if completed_at_ms <= since_ms {
        return None;
    }

    let deliverable_count = count_settled_deliverables(
        root,
        &user_children,
        &settlement_key,
        artifact_store,
    );
    let summary = matched_summary
        .or_else(|| latest_model_assistant_text(root))
        .or_else(|| live_preview.map(ToOwned::to_owned))
        .map_or_default(|text| {
            clip_attention_summary(&text, SUMMARY_MAX_CHARS)
        });

    Some(SettledSessionResult {
        root_session_id: root.id.clone(),
        settlement_key,
        title: root.title.trim().to_owned(),
        summary,
        deliverable_count,
        completed_at_ms,
    })
}

fn resolve_latest_settlement(
    root: &SessionRecord,
    children: &[&SessionRecord],
) -> Option<(String, u64, Option<String>)> {
    let latest_user_msg_id = root
        .messages
        .iter()
        .rev()
        .find(|msg| {
            msg.role == Role::User
                && matches!(
                    msg.source,
                    MessageSource::User | MessageSource::CardResume
                )
        })
        .map(|msg| msg.id.clone());

    let latest_qr = root
        .question_results
        .iter()
        .filter(|qr| !qr.is_error)
        .max_by_key(|qr| qr.updated_at_ms);

    let child_match = latest_completed_child_submission(
        children,
        latest_user_msg_id.as_deref(),
    );
    let completed_at_ms = compute_completed_at_ms(root, children);

    // A newer user prompt answered directly by the Router (with no matching
    // worker result or child submission for that prompt) must not be masked by
    // an older Worker result from an earlier turn.
    let newer_direct_user_turn =
        latest_user_msg_id.as_deref().is_some_and(|uid| {
            let qr_matches = latest_qr
                .is_some_and(|qr| qr.origin_message_id.as_deref() == Some(uid));
            let child_matches = child_match
                .as_ref()
                .is_some_and(|(key, _)| key.as_str() == uid);
            !qr_matches
                && !child_matches
                && matches!(
                    root.submission_outcomes.get(uid),
                    Some(SubmissionOutcome::Completed)
                )
        });

    if !newer_direct_user_turn {
        // 1. Prefer durable question-anchored Worker results when present
        //    (coalesces Worker completion and Router wrap-up under one key).
        if let Some(qr) = latest_qr {
            let key = qr
                .origin_message_id
                .clone()
                .filter(|id| !id.trim().is_empty())
                .or_else(|| {
                    qr.submission_id.clone().filter(|id| !id.trim().is_empty())
                })
                .unwrap_or_else(|| qr.result_key.clone());
            let summary = qr
                .summary_body
                .as_deref()
                .filter(|text| !text.trim().is_empty())
                .or_else(|| {
                    (!qr.body.trim().is_empty()).then_some(qr.body.as_str())
                })
                .map(ToOwned::to_owned);
            // If a newer child worker finished for `latest_user_msg_id` before
            // `question_results` caught up, prefer that child's key.
            let child_is_newer_turn = latest_user_msg_id
                .as_deref()
                .zip(child_match.as_ref())
                .is_some_and(|(uid, (ckey, _))| {
                    ckey.as_str() == uid
                        && qr.origin_message_id.as_deref() != Some(uid)
                });
            if !child_is_newer_turn {
                return Some((
                    key,
                    completed_at_ms.max(qr.updated_at_ms),
                    summary,
                ));
            }
        }

        // 2. Completed child Worker submissions (before `question_results` is
        //    written on the Router).
        if let Some((key, ts)) = child_match {
            return Some((key, completed_at_ms.max(ts), None));
        }
    }

    // 3. Direct Router turn completion: chronologically newest completed
    //    submission on the root session.
    if let Some(sub_id) = latest_completed_submission_id(root) {
        let key = root
            .submission_attributions
            .get(&sub_id)
            .and_then(|attr| attr.origin_message_id.clone())
            .filter(|id| !id.trim().is_empty())
            .or_else(|| {
                let is_system_turn = root.messages.iter().any(|msg| {
                    msg.id == sub_id
                        && matches!(
                            msg.source,
                            MessageSource::SystemEvent { .. }
                        )
                });
                is_system_turn.then(|| latest_user_msg_id.clone()).flatten()
            })
            .unwrap_or(sub_id);
        return Some((key, completed_at_ms, None));
    }

    // 4. Legacy fallback: completed root with at least one model reply.
    if root.status == TurnState::Completed
        && latest_model_assistant_text(root).is_some()
    {
        let key = latest_user_msg_id.unwrap_or_else(|| "completed".to_owned());
        return Some((key, completed_at_ms, None));
    }

    None
}

fn latest_completed_child_submission(
    children: &[&SessionRecord],
    preferred_origin: Option<&str>,
) -> Option<(String, u64)> {
    let mut best: Option<(String, u64, bool)> = None;
    for child in children {
        let Some(sub_id) = latest_completed_submission_id(child) else {
            continue;
        };
        let key = child
            .submission_attributions
            .get(&sub_id)
            .and_then(|attr| attr.origin_message_id.clone())
            .filter(|id| !id.trim().is_empty())
            .unwrap_or(sub_id);
        let ts = child.updated_at;
        let matches_latest =
            preferred_origin.is_some_and(|origin| key == origin);
        let better = match &best {
            None => true,
            Some((_, best_ts, best_matches)) => {
                (matches_latest && !best_matches)
                    || (matches_latest == *best_matches && ts > *best_ts)
            }
        };
        if better {
            best = Some((key, ts, matches_latest));
        }
    }
    best.map(|(key, ts, _)| (key, ts))
}

fn latest_completed_submission_id(rec: &SessionRecord) -> Option<String> {
    for msg in rec.messages.iter().rev() {
        if matches!(
            rec.submission_outcomes.get(&msg.id),
            Some(SubmissionOutcome::Completed)
        ) {
            return Some(msg.id.clone());
        }
    }
    rec.submission_outcomes
        .iter()
        .rev()
        .find_map(|(sub_id, outcome)| {
            matches!(outcome, SubmissionOutcome::Completed)
                .then(|| sub_id.clone())
        })
}

fn compute_completed_at_ms(
    root: &SessionRecord,
    children: &[&SessionRecord],
) -> u64 {
    // Automation result and reminder write-backs bump `root.updated_at`
    // without completing a user/model turn; do not let them resurrect
    // pre-baseline conversations.
    let automation_writeback_tail = root.messages.last().is_some_and(|msg| {
        matches!(
            &msg.source,
            MessageSource::AutomationResult(..)
                | MessageSource::Reminder { .. }
        ) || matches!(
            &msg.source,
            MessageSource::SystemEvent { event_kind }
                if event_kind == "automation_result"
        )
    });
    let mut ts = if automation_writeback_tail {
        0
    } else {
        root.updated_at
    };
    for qr in &root.question_results {
        if !qr.is_error {
            ts = ts.max(qr.updated_at_ms);
        }
    }
    for commit in &root.delivery_commits {
        if commit.completed_successfully {
            ts = ts.max(commit.committed_at_ms);
        }
    }
    for child in children {
        if child.status == TurnState::Completed {
            ts = ts.max(child.updated_at);
        }
        for commit in &child.delivery_commits {
            if commit.completed_successfully {
                ts = ts.max(commit.committed_at_ms);
            }
        }
    }
    ts
}

fn artifact_is_live(
    artifact_store: Option<&ArtifactStore>,
    art_id: &str,
) -> bool {
    !artifact_store
        .and_then(|store| store.get(art_id).ok())
        .flatten()
        .is_some_and(|item| {
            matches!(
                item.manifest.publication_state,
                PublicationState::Deleted | PublicationState::DeletePending
            )
        })
}

fn count_settled_deliverables(
    root: &SessionRecord,
    children: &[&SessionRecord],
    settlement_key: &str,
    artifact_store: Option<&ArtifactStore>,
) -> usize {
    let mut ids: BTreeSet<&str> = BTreeSet::new();
    for qr in &root.question_results {
        if !qr.is_error
            && (qr.origin_message_id.as_deref() == Some(settlement_key)
                || qr.submission_id.as_deref() == Some(settlement_key)
                || qr.result_key == settlement_key)
        {
            for art in &qr.artifact_ids {
                if !ids.contains(art.as_str())
                    && artifact_is_live(artifact_store, art)
                {
                    ids.insert(art.as_str());
                }
            }
        }
    }
    for rec in std::iter::once(root).chain(children.iter().copied()) {
        for commit in &rec.delivery_commits {
            if !commit.completed_successfully {
                continue;
            }
            let attr_origin = rec
                .submission_attributions
                .get(&commit.submission_id)
                .and_then(|attr| attr.origin_message_id.as_deref());
            if commit.submission_id == settlement_key
                || attr_origin == Some(settlement_key)
            {
                for art in &commit.artifact_ids {
                    if !ids.contains(art.as_str())
                        && artifact_is_live(artifact_store, art)
                    {
                        ids.insert(art.as_str());
                    }
                }
            }
        }
    }
    ids.len()
}

fn latest_model_assistant_text(root: &SessionRecord) -> Option<String> {
    root.messages.iter().rev().find_map(|msg| {
        if msg.role == Role::Assistant
            && matches!(msg.source, MessageSource::Model { .. })
        {
            let text = msg.text();
            let trimmed = text.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        } else {
            None
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use flowy_agent_core::{
        ContentBlock, DeliveryCommit, DispatchRecord, Message,
        QuestionResultRecord, SubmissionAttribution,
    };

    fn user_msg(id: &str, text: &str) -> Message {
        Message {
            id: id.to_owned(),
            role: Role::User,
            content: vec![ContentBlock::text(text)],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        }
    }

    fn model_msg(id: &str, text: &str) -> Message {
        Message {
            id: id.to_owned(),
            role: Role::Assistant,
            content: vec![ContentBlock::text(text)],
            source: MessageSource::Model {
                provider: "test".into(),
                model: "test".into(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        }
    }

    #[test]
    fn router_worker_coalesce_and_subsequent_direct_turn_not_masked() {
        let mut router = SessionRecord {
            id: "router-1".into(),
            title: "Q4 PPT".into(),
            updated_at: 2_000,
            status: TurnState::Completed,
            role: SessionRole::Router,
            messages: vec![
                user_msg("sub-user-1", "Build Q4 PPT"),
                model_msg("m-a1", "Dispatched worker"),
            ],
            ..SessionRecord::default()
        };
        router
            .submission_outcomes
            .insert("sub-user-1".into(), SubmissionOutcome::Completed);

        let mut worker = SessionRecord {
            id: "worker-1".into(),
            worker_provenance: flowy_agent_core::WorkerProvenance::Interactive,
            root_session_id: Some("router-1".into()),
            updated_at: 2_500,
            status: TurnState::Running,
            role: SessionRole::Worker,
            ..SessionRecord::default()
        };

        // Busy worker suppresses premature settlement.
        assert!(
            settled_result_for_root(&router, &[&worker], None, None, 1_000)
                .is_none()
        );

        // Worker completes -> coalesced key is originating user prompt id.
        worker.status = TurnState::Completed;
        worker
            .submission_outcomes
            .insert("sub-worker-1".into(), SubmissionOutcome::Completed);
        worker.submission_attributions.insert(
            "sub-worker-1".into(),
            SubmissionAttribution {
                router_session_id: Some("router-1".into()),
                origin_message_id: Some("sub-user-1".into()),
                ..SubmissionAttribution::default()
            },
        );
        worker.delivery_commits.push(DeliveryCommit {
            session_id: "worker-1".into(),
            submission_id: "sub-worker-1".into(),
            artifact_ids: vec!["art-1".into(), "art-2".into()],
            completed_successfully: true,
            committed_at_ms: 2_600,
            origin: flowy_agent_core::SessionOrigin::Home,
            origin_title_snapshot: "Q4 PPT".into(),
            dependency: None,
        });
        let worker_done =
            settled_result_for_root(&router, &[&worker], None, None, 1_000)
                .expect("settled after worker completes");
        assert_eq!(worker_done.settlement_key, "sub-user-1");
        assert_eq!(worker_done.deliverable_count, 2);

        // Router wrap-up records question_results with the exact same key.
        router.question_results.push(QuestionResultRecord {
            result_key: "receipt:r1".into(),
            origin_message_id: Some("sub-user-1".into()),
            worker_id: "worker-1".into(),
            body: "Generated Q4_Review.pptx".into(),
            artifact_ids: vec!["art-1".into(), "art-2".into()],
            updated_at_ms: 2_900,
            ..QuestionResultRecord::default()
        });
        let router_done =
            settled_result_for_root(&router, &[&worker], None, None, 1_000)
                .expect("settled after router wrap-up");
        assert_eq!(router_done.settlement_key, worker_done.settlement_key);
        assert_eq!(router_done.summary, "Generated Q4_Review.pptx");

        // Subsequent direct Router turn (`sub-user-2`) must NOT be masked by
        // the earlier completed Worker or old `question_results`.
        router
            .messages
            .push(user_msg("sub-user-2", "Quick question"));
        router.messages.push(model_msg("m-a2", "Direct answer."));
        router
            .submission_outcomes
            .insert("sub-user-2".into(), SubmissionOutcome::Completed);
        router.updated_at = 3_500;
        let direct_done =
            settled_result_for_root(&router, &[&worker], None, None, 1_000)
                .expect("direct turn after worker must settle");
        assert_eq!(direct_done.settlement_key, "sub-user-2");
        assert_eq!(direct_done.summary, "Direct answer.");
        assert_eq!(direct_done.deliverable_count, 0);
    }

    #[test]
    fn run_workers_and_automation_writebacks_never_duplicate_or_resurrect() {
        let mut router = SessionRecord {
            id: "router-auto".into(),
            title: "Pre-baseline thread".into(),
            updated_at: 1_000,
            status: TurnState::Completed,
            role: SessionRole::Router,
            messages: vec![user_msg("u-old", "Old"), model_msg("a-old", "Ok")],
            ..SessionRecord::default()
        };
        router
            .submission_outcomes
            .insert("u-old".into(), SubmissionOutcome::Completed);
        router.dispatch_requests.insert(
            "automation-run-42".into(),
            DispatchRecord {
                request_id: "automation-run-42".into(),
                fingerprint: "fp-42".into(),
                worker_id: "worker-auto-42".into(),
                receipt_id: "rcpt-42".into(),
                origin_message_id: None,
                dispatch_identity: None,
                created_at_ms: 2_000,
            },
        );
        let mut run_worker = SessionRecord {
            id: "worker-auto-42".into(),
            worker_provenance: flowy_agent_core::WorkerProvenance::Automation,
            root_session_id: Some("router-auto".into()),
            updated_at: 2_100,
            status: TurnState::Completed,
            role: SessionRole::Worker,
            ..SessionRecord::default()
        };
        run_worker
            .submission_outcomes
            .insert("sub-auto-42".into(), SubmissionOutcome::Completed);

        // Automation run worker must not synthesize a SessionCompleted above baseline 1_500.
        assert!(
            settled_result_for_root(&router, &[&run_worker], None, None, 1_500)
                .is_none()
        );

        // Write-back appending legacy SystemEvent, typed AutomationResult, or
        // Reminder bumps updated_at past baseline, yet must NOT resurrect the
        // pre-baseline session.
        let writeback_sources = [
            MessageSource::SystemEvent {
                event_kind: "automation_result".into(),
            },
            MessageSource::AutomationResult(Box::new(
                flowy_agent_core::AutomationResultMetadata {
                    automation_id: "auto-42".into(),
                    run_id: "run-42".into(),
                    title: "Nightly".into(),
                    outcome: flowy_agent_core::AutomationRunOutcome::Succeeded,
                    started_at_ms: Some(1_000),
                    duration_secs: Some(3),
                    prompt: "check".into(),
                    full_body: None,
                },
            )),
            MessageSource::Reminder {
                automation_id: "auto-43".into(),
                run_id: "run-43".into(),
                title: "Standup".into(),
            },
        ];
        for (ix, source) in writeback_sources.into_iter().enumerate() {
            let mut candidate = router.clone();
            candidate.messages.push(Message {
                id: format!("automation-run-{ix}"),
                role: Role::User,
                content: vec![ContentBlock::text(
                    "[Scheduled automation result]",
                )],
                source,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            });
            candidate.updated_at = 2_200;
            assert!(
                settled_result_for_root(
                    &candidate,
                    &[&run_worker],
                    None,
                    None,
                    1_500
                )
                .is_none(),
                "write-back tail {ix} must not trigger false SessionCompleted"
            );
        }
    }

    #[test]
    fn pending_followups_and_archived_or_pre_baseline_are_excluded() {
        let mut session = SessionRecord {
            id: "s-1".into(),
            title: "Task".into(),
            updated_at: 1_000,
            status: TurnState::Completed,
            messages: vec![user_msg("sub-1", "Hi"), model_msg("m-1", "Done.")],
            ..SessionRecord::default()
        };
        session
            .submission_outcomes
            .insert("sub-1".into(), SubmissionOutcome::Completed);

        assert!(
            settled_result_for_root(&session, &[], None, None, 1_000).is_none()
        );
        assert!(
            settled_result_for_root(&session, &[], None, None, 999).is_some()
        );

        // Pending router follow-ups suppress premature settlement.
        session.pending_router_followups.push(
            flowy_agent_core::PendingRouterFollowup {
                submission_id: "sub-2".into(),
                text: "Follow-up".into(),
                reply_to_object_id: None,
                created_at_ms: 1_000,
                submission: None,
                turn_scope: Some(flowy_agent_core::TurnScope::home()),
            },
        );
        assert!(
            settled_result_for_root(&session, &[], None, None, 0).is_none()
        );
        session.pending_router_followups.clear();

        session.archived = true;
        assert!(
            settled_result_for_root(&session, &[], None, None, 0).is_none()
        );
    }
}
