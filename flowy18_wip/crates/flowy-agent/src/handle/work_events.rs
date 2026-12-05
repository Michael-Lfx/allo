//! Bounded, version-safe in-memory Work event inbox and priority-ordered
//! Router turn scheduler (`pending_router_followups` FIFO > `[WorkEventBatch]`).
//!
//! A batch stays owned by the inbox until its announcement turn settles: a
//! failed announcement (e.g. a transient model transport error) puts the
//! batch back and retries with backoff, and once the retries are used up the
//! host posts the Worker results into the conversation itself, so a finished
//! Worker's result is never dropped silently.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::sync::Arc;
use std::time::Duration;

use flowy_agent_core::{
    AcceptanceQueue, Engine, GoalPhase, GoalStep, Message, MessageSource,
    PendingCard, PendingRouterFollowup, QuestionResultRecord, Role,
    SessionRecord, SessionRole, TurnState, WorkAccessMode,
};

use super::observer::persist_index;
use super::{
    AgentRuntime, ChatLine, HostState, Ordering, ResumedSubmission, lock,
    now_ms,
};

/// Maximum coalesced terminal Worker events buffered per Router inbox.
pub(super) const MAX_ROUTER_INBOX_EVENTS: usize = 32;

/// Maximum durable FIFO user follow-ups accepted while a Router is streaming.
pub(super) const MAX_ROUTER_FOLLOWUPS: usize = 16;

/// Delays before re-announcing a batch whose announcement turn failed. Once
/// they are used up, the host posts the Worker results without a model turn.
#[cfg(not(test))]
const ANNOUNCEMENT_RETRY_DELAYS: [Duration; 3] = [
    Duration::from_secs(5),
    Duration::from_secs(30),
    Duration::from_secs(120),
];
#[cfg(test)]
const ANNOUNCEMENT_RETRY_DELAYS: [Duration; 3] = [Duration::from_millis(30); 3];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WorkEventKind {
    Completed,
    Failed,
    WaitingForUser,
    Cancelled,
}

impl WorkEventKind {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::WaitingForUser => "waiting_for_user",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct WorkEvent {
    pub(super) worker_id: String,
    pub(super) submission_id: Option<String>,
    pub(super) contract_revision: Option<u32>,
    pub(super) origin_message_id: Option<String>,
    pub(super) result_key: Option<String>,
    pub(super) kind: WorkEventKind,
    pub(super) observed_at_ms: u64,
}

/// Per-Router bounded memory inbox for coalescing asynchronous Worker events.
///
/// Lock ordering: always a leaf lock under `HostState::router_inboxes`. Never
/// acquire `dispatch`, `engine`, `index_write`, or `live` while holding it.
#[derive(Default)]
pub(super) struct RouterInbox {
    pub(super) events: VecDeque<WorkEvent>,
    pub(super) flush_scheduled: bool,
    pub(super) announcement_in_flight: bool,
    /// The batch the in-flight announcement turn is reporting. Kept until the
    /// turn settles so a failed announcement can put it back.
    pub(super) in_flight: Vec<WorkEvent>,
    /// Consecutive failed announcements of the current batch.
    pub(super) failed_attempts: usize,
    /// No batch is announced before this epoch ms (retry backoff); `0` = none.
    pub(super) retry_not_before_ms: u64,
}

impl RouterInbox {
    /// Puts `events` back at the front, skipping any that a newer event for
    /// the same `(worker_id, submission_id)` has replaced meanwhile.
    fn requeue(&mut self, events: Vec<WorkEvent>) {
        for event in events.into_iter().rev() {
            let superseded = self.events.iter().any(|item| {
                item.worker_id == event.worker_id
                    && item.submission_id == event.submission_id
            });
            if !superseded && self.events.len() < MAX_ROUTER_INBOX_EVENTS {
                self.events.push_front(event);
            }
        }
    }
}

/// Record one Worker terminal/waiting event into its parent Router's inbox,
/// coalescing strictly by `(worker_id, submission_id)` so distinct revisions on
/// the same Worker never overwrite each other.
pub(super) fn push_work_event(
    state: &HostState,
    router_id: &str,
    event: WorkEvent,
) {
    tracing::info!(
        target: "flowy.timeline",
        event = "work_event_enqueued",
        work_id = %event.worker_id,
        submission_id = event.submission_id.as_deref().unwrap_or(""),
        origin_message_id = event.origin_message_id.as_deref().unwrap_or(""),
        root_session_id = %router_id,
        kind = ?event.kind,
        result_key = event.result_key.as_deref().unwrap_or(""),
        "queued worker event into router inbox"
    );
    let mut inboxes = lock(&state.router_inboxes);
    let inbox = inboxes.entry(router_id.to_owned()).or_default();
    if let Some(existing) = inbox.events.iter_mut().find(|item| {
        item.worker_id == event.worker_id
            && item.submission_id == event.submission_id
    }) {
        *existing = event;
    } else {
        while inbox.events.len() >= MAX_ROUTER_INBOX_EVENTS {
            inbox.events.pop_front();
        }
        inbox.events.push_back(event);
    }
    drop(inboxes);
}

pub(super) fn clear_announcement_in_flight(state: &HostState, router_id: &str) {
    let mut inboxes = lock(&state.router_inboxes);
    if let Some(inbox) = inboxes.get_mut(router_id) {
        inbox.announcement_in_flight = false;
        inbox.in_flight.clear();
    }
    drop(inboxes);
}

enum Settled {
    Retry(Duration),
    GiveUp(Vec<WorkEvent>),
}

/// Settles the Router's announcement turn. A failed one puts its batch back
/// and retries after a backoff; once the retries are used up the host posts
/// the Worker results itself.
pub(super) fn settle_announcement(
    harness: &Arc<AgentRuntime>,
    router_id: &str,
    failed: bool,
    reply_submission: Option<&str>,
) {
    let settled = {
        let mut inboxes = lock(&harness.state.router_inboxes);
        let Some(inbox) = inboxes.get_mut(router_id) else {
            return;
        };
        inbox.announcement_in_flight = false;
        let batch = std::mem::take(&mut inbox.in_flight);
        let settled = if !failed || batch.is_empty() {
            inbox.failed_attempts = 0;
            drop(inboxes);
            let engine = lock(&harness.engine).clone();
            if !batch.is_empty()
                && let Some(engine) = engine
            {
                reconcile_successful_announcement(
                    harness,
                    &engine,
                    router_id,
                    &batch,
                    reply_submission,
                );
            }
            None
        } else {
            let deterministic_offline =
                engine_last_error_is_deterministic(harness, router_id);
            if !deterministic_offline
                && let Some(delay) = ANNOUNCEMENT_RETRY_DELAYS
                    .get(inbox.failed_attempts)
                    .copied()
            {
                inbox.failed_attempts += 1;
                inbox.requeue(batch);
                let delay_ms =
                    u64::try_from(delay.as_millis()).unwrap_or(u64::MAX);
                inbox.retry_not_before_ms = now_ms().saturating_add(delay_ms);
                drop(inboxes);
                Some(Settled::Retry(delay))
            } else {
                inbox.failed_attempts = 0;
                drop(inboxes);
                Some(Settled::GiveUp(batch))
            }
        };
        if !matches!(settled, Some(Settled::Retry(_))) {
            let mut inboxes = lock(&harness.state.router_inboxes);
            if let Some(inbox) = inboxes.get_mut(router_id) {
                inbox.retry_not_before_ms = 0;
            }
        }
        settled
    };
    match settled {
        Some(Settled::Retry(delay)) => {
            tracing::warn!(
                target: "flowy.router",
                router_id = %router_id,
                delay_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
                "work event announcement failed; retrying"
            );
            schedule_router_inbox_flush_after(harness, router_id, delay);
        }
        Some(Settled::GiveUp(batch)) => {
            tracing::warn!(
                target: "flowy.router",
                router_id = %router_id,
                events = batch.len(),
                "work event announcement retries exhausted; posting results directly"
            );
            post_announcement_fallback(harness, router_id, batch);
        }
        None => {}
    }
}

fn schedule_router_inbox_flush_after(
    harness: &Arc<AgentRuntime>,
    router_id: &str,
    delay: Duration,
) {
    let weak = Arc::downgrade(harness);
    let router_id = router_id.to_owned();
    harness.runtime.spawn(async move {
        tokio::time::sleep(delay).await;
        if let Some(harness) = weak.upgrade() {
            schedule_router_inbox_flush(&harness, &router_id);
        }
    });
}

fn post_announcement_fallback(
    harness: &Arc<AgentRuntime>,
    router_id: &str,
    batch: Vec<WorkEvent>,
) {
    let weak = Arc::downgrade(harness);
    let router_id = router_id.to_owned();
    harness.runtime.spawn_blocking(move || {
        let Some(harness) = weak.upgrade() else {
            return;
        };
        if let Err(err) = harness.post_work_results(&router_id, &batch) {
            tracing::warn!(
                target: "flowy.router",
                router_id = %router_id,
                err,
                "could not post work results after failed announcements"
            );
        }
    });
}

pub(super) fn last_assistant_text(lines: &[ChatLine]) -> Option<String> {
    lines.iter().rev().find_map(|line| match line {
        ChatLine::Assistant { text, .. } if !text.trim().is_empty() => {
            Some(text.clone())
        }
        _ => None,
    })
}

impl AgentRuntime {
    /// Commits settled Worker conclusions into durable Router question history
    /// (never blindly extending chat tail) and emits UI refresh for anchored
    /// projection without requiring a Router LLM turn.
    fn post_work_results(
        &self,
        router_id: &str,
        batch: &[WorkEvent],
    ) -> Result<(), &'static str> {
        let Some(engine) = lock(&self.engine).clone() else {
            return Err("ENGINE_UNAVAILABLE");
        };
        let works = self.child_works(router_id);
        let mut keys_to_mark = Vec::new();
        for event in batch {
            if !matches!(
                event.kind,
                WorkEventKind::Completed | WorkEventKind::Failed
            ) {
                continue;
            }
            let current = works.iter().find(|w| w.work_id == event.worker_id);
            if let Some(work) = current
                && matches!(
                    (event.contract_revision, work.contract_revision),
                    (Some(ev_rev), Some(cur_rev)) if ev_rev < cur_rev
                )
            {
                continue;
            }
            if let Some(existing_key) = event.result_key.as_ref()
                && let Some(deliverable) = engine
                    .with_session(router_id, |r| {
                        r.question_results
                            .iter()
                            .find(|item| &item.result_key == existing_key)
                            .map(|item| is_result_deliverable_to_chat(r, item))
                    })
                    .flatten()
            {
                if deliverable {
                    keys_to_mark.push(existing_key.clone());
                }
                continue;
            }
            let is_error = event.kind == WorkEventKind::Failed;
            let error_hint = is_error.then(|| {
                worker_failure_error_key(
                    &engine,
                    &event.worker_id,
                    event.submission_id.as_deref(),
                )
            });
            if let Some(outcome) = commit_worker_question_result(
                &engine,
                &self.state,
                CommitResultInput {
                    router_id,
                    worker_id: &event.worker_id,
                    receipt_id: None,
                    attempt_id: None,
                    submission_id: event.submission_id.as_deref(),
                    is_error,
                    error_body: error_hint,
                },
            )
            .map_err(|_| "notice.session_storage_failed")?
                && outcome.record.delivered_to_chat
            {
                keys_to_mark.push(outcome.record.result_key);
            }
        }
        if !keys_to_mark.is_empty() {
            engine
                .mark_question_results_delivered(
                    router_id,
                    &keys_to_mark,
                    false,
                    None,
                )
                .map_err(|_| "notice.session_storage_failed")?;
            let _ = persist_index(&self.state);
            self.state.stream_changed(router_id);
        }
        Ok(())
    }
}

pub(super) struct CommitResultInput<'a> {
    pub(super) router_id: &'a str,
    pub(super) worker_id: &'a str,
    pub(super) receipt_id: Option<&'a str>,
    pub(super) attempt_id: Option<&'a str>,
    pub(super) submission_id: Option<&'a str>,
    pub(super) is_error: bool,
    pub(super) error_body: Option<&'a str>,
}

pub(super) struct CommitResultOutcome {
    pub(super) record: QuestionResultRecord,
}

/// Whether `message` projects as a visible `ChatLine::User` row on disk/UI.
#[must_use]
pub(super) fn is_visible_user_prompt(message: &Message) -> bool {
    if message.role != Role::User
        || !matches!(message.source, MessageSource::User)
    {
        return false;
    }
    match message.display_text.as_deref() {
        Some(display) => !display.is_empty(),
        None => !message.text().is_empty(),
    }
}

/// Canonical list of user-question origins in display order on a Router session.
pub(super) fn visible_user_message_origins(
    record: &SessionRecord,
) -> Vec<String> {
    record
        .messages
        .iter()
        .filter(|m| is_visible_user_prompt(m))
        .map(|m| {
            record
                .submission_attributions
                .get(&m.id)
                .and_then(|a| a.origin_message_id.clone())
                .unwrap_or_else(|| m.id.clone())
        })
        .collect()
}

/// Whether `origin_message_id` resolves to an existing visible user turn on
/// `router_rec` (matching `attention::build_origin_turn_index`).
#[must_use]
pub(super) fn origin_resolves_to_visible_user_turn(
    router_rec: &SessionRecord,
    origin_message_id: Option<&str>,
) -> bool {
    let Some(origin) = origin_message_id.filter(|s| !s.is_empty()) else {
        return false;
    };
    router_rec.messages.iter().any(|msg| {
        is_visible_user_prompt(msg)
            && (msg.id == origin
                || router_rec
                    .submission_attributions
                    .get(&msg.id)
                    .and_then(|a| a.origin_message_id.as_deref())
                    == Some(origin))
    })
}

/// Whether a persisted [`QuestionResultRecord`] may be projected into chat or
/// marked `delivered_to_chat` on `router_rec`.
///
/// Persisted pre-S2 records (`legacy_fallback == true`) remain visible once at
/// session level; post-S2 records require an `origin_message_id` that resolves
/// to an existing visible user message on `router_rec`.
#[must_use]
pub(super) fn is_result_deliverable_to_chat(
    router_rec: &SessionRecord,
    record: &QuestionResultRecord,
) -> bool {
    record.legacy_fallback
        || origin_resolves_to_visible_user_turn(
            router_rec,
            record.origin_message_id.as_deref(),
        )
}

pub(super) fn has_later_visible_user(
    router_rec: &SessionRecord,
    origin: Option<&str>,
) -> bool {
    let Some(origin) = origin else {
        return false;
    };
    let origins = visible_user_message_origins(router_rec);
    origins
        .iter()
        .position(|id| id == origin)
        .is_some_and(|idx| idx + 1 < origins.len())
}

fn is_control_signal_text(trimmed: &str) -> bool {
    trimmed.starts_with("USER_CHOICE_REQUIRED:")
        || trimmed.starts_with("TOOL_APPROVAL_REQUIRED:")
}

fn submission_message_slice<'a>(
    messages: &'a [Message],
    submission_id: Option<&str>,
) -> &'a [Message] {
    match submission_id {
        Some(sub) => {
            if let Some(start) = messages
                .iter()
                .rposition(|m| m.role == Role::User && m.id == sub)
            {
                let end = messages[start + 1..]
                    .iter()
                    .position(|m| {
                        m.role == Role::User
                            && m.id.starts_with("submission-")
                            && m.id != sub
                    })
                    .map_or(messages.len(), |rel| start + 1 + rel);
                &messages[start..end]
            } else {
                &[][..]
            }
        }
        None => messages,
    }
}

fn confirmed_final_assistant_body(
    slice: &[Message],
    live_lines: Option<&[ChatLine]>,
    allow_live_fallback: bool,
) -> Option<String> {
    let last_tool_idx = slice.iter().rposition(|m| {
        matches!(m.source, MessageSource::Tool { .. })
            || m.content.iter().any(|b| {
                matches!(
                    b,
                    flowy_agent_core::ContentBlock::ToolCall { .. }
                        | flowy_agent_core::ContentBlock::ToolResult { .. }
                )
            })
    });
    let tail_slice = &slice[last_tool_idx.map_or(0, |idx| idx + 1)..];
    let mut body = tail_slice
        .iter()
        .rev()
        .filter(|m| {
            m.role == Role::Assistant
                && !m.content.iter().any(|b| {
                    matches!(b, flowy_agent_core::ContentBlock::ToolCall { .. })
                })
        })
        .map(flowy_agent_core::Message::text)
        .map(|t| t.trim().to_owned())
        .find(|t| !t.is_empty() && !is_control_signal_text(t));

    if body.is_none() && allow_live_fallback {
        body = live_lines.and_then(|lines| {
            let last_live_tool = lines.iter().rposition(|l| {
                matches!(
                    l,
                    ChatLine::ToolCall { .. }
                        | ChatLine::ToolResult { .. }
                        | ChatLine::Tool { .. }
                )
            });
            last_assistant_text(&lines[last_live_tool.map_or(0, |i| i + 1)..])
                .map(|t| t.trim().to_owned())
                .filter(|t| !t.is_empty() && !is_control_signal_text(t))
        });
    }
    body
}

#[derive(Clone, Debug, Default)]
pub(super) struct VerifiedDeliverables {
    pub(super) delivered_artifact_ids: Vec<String>,
    pub(super) matched_artifact_ids: Vec<String>,
    pub(super) missing_items: Vec<String>,
    pub(super) corrupt_or_unreadable_ids: Vec<String>,
}

fn deliverable_item_matches_artifact(
    req: &flowy_agent_core::RequiredDeliverable,
    filename: &str,
    delivery_key: &str,
) -> bool {
    fn base_of(s: &str) -> &str {
        std::path::Path::new(s)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(s)
    }
    if let Some(expected) = req.filename.as_deref() {
        let exp_base = base_of(expected);
        return filename.eq_ignore_ascii_case(expected)
            || base_of(filename).eq_ignore_ascii_case(exp_base)
            || delivery_key.eq_ignore_ascii_case(expected)
            || base_of(delivery_key).eq_ignore_ascii_case(exp_base);
    }
    let ext = req.extension.trim_start_matches('.');
    std::path::Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case(ext))
        || std::path::Path::new(delivery_key)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

/// Strictly verify committed deliverables scoped to `target_sub` (or active
/// revision when `target_sub` is omitted), checking store availability,
/// `PublicationState::Committed`, `!superseded`, payload digest readability,
/// scratch exclusion, and `WorkContract.required_items` matching.
pub(super) fn verify_submission_deliverables(
    worker_rec: &SessionRecord,
    store: Option<&crate::artifact_store::ArtifactStore>,
    target_sub: Option<&str>,
    target_rev: Option<u32>,
    scope_to_active_version: bool,
    verify_payload: bool,
) -> VerifiedDeliverables {
    verify_submission_deliverables_with_lookup(
        worker_rec,
        store.map(super::ArtifactLookup::Live),
        target_sub,
        target_rev,
        scope_to_active_version,
        verify_payload,
    )
}

pub(super) fn verify_submission_deliverables_with_lookup(
    worker_rec: &SessionRecord,
    artifacts: Option<super::ArtifactLookup<'_>>,
    target_sub: Option<&str>,
    target_rev: Option<u32>,
    scope_to_active_version: bool,
    verify_payload: bool,
) -> VerifiedDeliverables {
    let slice = submission_message_slice(&worker_rec.messages, target_sub);
    let sub_tool_call_ids: std::collections::BTreeSet<&str> = target_sub
        .map_or_default(|_| {
            slice
                .iter()
                .flat_map(|m| m.content.iter())
                .filter_map(|b| match b {
                    flowy_agent_core::ContentBlock::ToolCall { id, .. } => {
                        Some(id.as_str())
                    }
                    _ => None,
                })
                .collect()
        });

    let mut verified_entries: Vec<(String, String, String)> = Vec::new();
    let mut corrupt_or_unreadable_ids = Vec::new();
    let mut seen_ids = std::collections::BTreeSet::new();

    for commit in &worker_rec.delivery_commits {
        if !commit.completed_successfully {
            continue;
        }
        let matches_scope = if let Some(sub) = target_sub {
            commit.submission_id == sub
                || (!sub_tool_call_ids.is_empty()
                    && artifacts.is_some_and(|lookup| {
                        commit.artifact_ids.iter().any(|aid| {
                            lookup.get(aid).is_some_and(|rec| {
                                sub_tool_call_ids.contains(
                                    rec.manifest.receipt.tool_call_id.as_str(),
                                )
                            })
                        })
                    }))
        } else if scope_to_active_version && let Some(rev) = target_rev {
            worker_rec
                .submission_revisions
                .get(&commit.submission_id)
                .copied()
                == Some(rev)
                || (rev == 1 && worker_rec.submission_revisions.is_empty())
        } else {
            true
        };
        if !matches_scope {
            continue;
        }
        for aid in &commit.artifact_ids {
            if !seen_ids.insert(aid.clone()) {
                continue;
            }
            let Some(lookup) = artifacts else {
                verified_entries.push((
                    aid.clone(),
                    String::new(),
                    String::new(),
                ));
                continue;
            };
            let Some(rec) = lookup.get(aid) else {
                corrupt_or_unreadable_ids.push(aid.clone());
                continue;
            };
            if rec.manifest.receipt.session_id != worker_rec.id
                || !rec.available
                || rec.corrupt
                || !matches!(
                    rec.manifest.publication_state,
                    crate::artifact_store::PublicationState::Committed
                )
                || rec.manifest.superseded
                || rec.preference.trashed_at_ms.is_some()
                || (verify_payload && !lookup.payload_readable(aid))
            {
                corrupt_or_unreadable_ids.push(aid.clone());
                continue;
            }
            let fname = if rec.manifest.receipt.display_name.trim().is_empty() {
                rec.manifest.original_basename.clone()
            } else {
                rec.manifest.receipt.display_name.clone()
            };
            let dkey = rec.manifest.receipt.delivery_key.clone();
            if flowy_agent_core::is_scratch_deliverable_name(&fname, &dkey)
                || flowy_agent_core::is_scratch_deliverable_name(
                    &rec.manifest.source_relative_path,
                    "",
                )
            {
                continue;
            }
            verified_entries.push((aid.clone(), fname, dkey));
        }
    }

    let non_scratch_required: Vec<flowy_agent_core::RequiredDeliverable> =
        worker_rec
            .work_contract
            .as_ref()
            .map_or_else(Vec::new, |wc| {
                wc.required_items
                    .iter()
                    .filter(|item| {
                        !flowy_agent_core::is_scratch_deliverable_name(
                            item.filename.as_deref().unwrap_or(""),
                            "",
                        )
                    })
                    .cloned()
                    .collect()
            });

    if non_scratch_required.is_empty() {
        let matched: Vec<String> =
            verified_entries.into_iter().map(|(id, _, _)| id).collect();
        return VerifiedDeliverables {
            delivered_artifact_ids: matched.clone(),
            matched_artifact_ids: matched,
            missing_items: Vec::new(),
            corrupt_or_unreadable_ids,
        };
    }

    let mut matched_artifact_ids = Vec::new();
    let mut matched_pairs: Vec<(String, String)> = Vec::new();
    for (aid, fname, dkey) in verified_entries {
        if artifacts.is_none()
            || non_scratch_required.iter().any(|req| {
                deliverable_item_matches_artifact(req, &fname, &dkey)
            })
        {
            matched_artifact_ids.push(aid);
            if !fname.is_empty() || !dkey.is_empty() {
                matched_pairs.push((fname, dkey));
            }
        }
    }
    let pair_refs: Vec<(&str, &str)> = matched_pairs
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let contract_for_check = flowy_agent_core::WorkContract {
        required_items: non_scratch_required,
        ..flowy_agent_core::WorkContract::default()
    };
    let missing_items = contract_for_check.missing_deliverables(&pair_refs);
    VerifiedDeliverables {
        delivered_artifact_ids: matched_artifact_ids.clone(),
        matched_artifact_ids,
        missing_items,
        corrupt_or_unreadable_ids,
    }
}

/// Extract the settled Worker's output strictly scoped to `submission_id` so
/// earlier or later revisions on the same Worker never cross-contaminate.
pub(super) fn extract_worker_submission_output(
    worker_rec: &SessionRecord,
    live_lines: Option<&[ChatLine]>,
    submission_id: Option<&str>,
) -> Option<(String, Vec<String>)> {
    extract_worker_submission_output_verified(
        worker_rec,
        None,
        live_lines,
        submission_id,
    )
    .map(|(body, v)| (body, v.matched_artifact_ids))
}

fn extract_worker_submission_output_verified(
    worker_rec: &SessionRecord,
    store: Option<&crate::artifact_store::ArtifactStore>,
    live_lines: Option<&[ChatLine]>,
    submission_id: Option<&str>,
) -> Option<(String, VerifiedDeliverables)> {
    let slice = submission_message_slice(&worker_rec.messages, submission_id);
    let body = confirmed_final_assistant_body(
        slice,
        live_lines,
        submission_id.is_none(),
    );
    let verified = verify_submission_deliverables(
        worker_rec,
        store,
        submission_id,
        None,
        false,
        true,
    );
    let text = body.unwrap_or_default();
    if text.is_empty() && verified.matched_artifact_ids.is_empty() {
        None
    } else {
        Some((text, verified))
    }
}

/// Extract verifiable source URLs, timestamps, and explicit missing items.
pub(super) fn extract_result_evidence(
    body: &str,
) -> (Vec<String>, Option<String>, Vec<String>) {
    let mut sources = Vec::new();
    for raw in body.split_whitespace() {
        let mut candidate = raw.trim_matches(|ch: char| {
            matches!(
                ch,
                '(' | ')'
                    | '（'
                    | '）'
                    | '['
                    | ']'
                    | '。'
                    | '，'
                    | ','
                    | ';'
                    | '；'
                    | '"'
                    | '\''
            )
        });
        if let Some(pos) = candidate
            .find("http://")
            .or_else(|| candidate.find("https://"))
        {
            candidate = &candidate[pos..];
            let trimmed = candidate.trim_end_matches(|ch: char| {
                matches!(ch, ')' | '）' | '。' | '，' | ',' | '；' | ';')
            });
            if !trimmed.is_empty() && !sources.iter().any(|s| s == trimmed) {
                sources.push(trimmed.to_owned());
            }
        }
    }
    let data_timestamp = extract_tagged_value(
        body,
        &[
            "截至：",
            "截至:",
            "数据时点：",
            "数据时点:",
            "As of:",
            "Timestamp:",
        ],
    );
    let missing_raw = extract_tagged_value(
        body,
        &[
            "缺项：",
            "缺项:",
            "未获取到：",
            "未获取到:",
            "Missing:",
            "missing:",
        ],
    );
    let missing_items = missing_raw.map_or_default(|val| {
        val.split([',', '，', '、', ';', '；'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()
    });
    (sources, data_timestamp, missing_items)
}

fn extract_tagged_value(text: &str, tags: &[&str]) -> Option<String> {
    for tag in tags {
        if let Some(pos) = text.find(tag) {
            let after = text[pos + tag.len()..].trim_start();
            let value: String = after
                .chars()
                .take_while(|&ch| {
                    !matches!(ch, '\n' | '\r' | '）' | ')' | '；' | ';')
                })
                .collect();
            let stop_tags =
                ["来源：", "来源:", "截至：", "截至:", "缺项：", "缺项:"];
            let mut clipped = value.trim().to_owned();
            for st in stop_tags {
                if let Some(idx) = clipped.find(st) {
                    clipped = clipped[..idx].trim().to_owned();
                }
            }
            if !clipped.is_empty() {
                return Some(clipped);
            }
        }
    }
    None
}

fn is_generated_work_id(token: &str) -> bool {
    let Some(rest) = token.strip_prefix("w-") else {
        return false;
    };
    rest.len() >= 10 && rest.bytes().all(|b| b.is_ascii_digit())
}

fn trim_matched_empty_parens(
    out: &mut String,
    text: &str,
    mut idx: usize,
) -> usize {
    if out.ends_with('(') && text[idx..].starts_with(')') {
        out.pop();
        idx += 1;
    } else if out.ends_with('（') && text[idx..].starts_with('）') {
        out.pop();
        idx += '）'.len_utf8();
    }
    idx
}

fn strip_prefixed_token(
    text: &str,
    prefix: &str,
    min_tail_len: usize,
    is_tail: impl Fn(u8) -> bool,
) -> Option<usize> {
    if !text.starts_with(prefix) {
        return None;
    }
    let bytes = text.as_bytes();
    let mut end = prefix.len();
    while end < bytes.len() && is_tail(bytes[end]) {
        end += 1;
    }
    if end.saturating_sub(prefix.len()) >= min_tail_len
        && !bytes
            .get(end)
            .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
    {
        Some(end)
    } else {
        None
    }
}

fn match_sandbox_workspace_prefix(text: &str) -> Option<usize> {
    let lower = text.to_ascii_lowercase();
    let needle = if lower.contains("sessions/workspaces/") {
        "sessions/workspaces/"
    } else if lower.contains("sessions\\workspaces\\") {
        "sessions\\workspaces\\"
    } else {
        return None;
    };
    let bytes = text.as_bytes();
    let starts_abs = (bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/'))
        || bytes[0] == b'/';
    if !starts_abs {
        return None;
    }
    let marker = lower.find(needle)?;
    // Never cross whitespace, quotes, or URL delimiters before `sessions/...`.
    if lower[..marker].chars().any(|c| {
        c.is_whitespace()
            || matches!(c, '"' | '\'' | '`' | '(' | ')' | '（' | '）')
    }) {
        return None;
    }
    let after_root = marker + needle.len();
    let rest = &text[after_root..];
    let sep_pos = rest.find(['/', '\\'])?;
    if sep_pos == 0 || rest[..sep_pos].chars().any(char::is_whitespace) {
        return None;
    }
    Some(after_root + sep_pos + 1)
}

fn strip_generated_work_ids(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0_usize;
    while i < bytes.len() {
        if let Some(advance) = match_sandbox_workspace_prefix(&text[i..])
            && !out.as_bytes().last().is_some_and(|b| {
                b.is_ascii_alphanumeric() || *b == b':' || *b == b'_'
            })
        {
            i += advance;
            continue;
        }
        for kw in ["work_id", "receipt_id", "submission_id"] {
            if text[i..].starts_with(kw) {
                let mut cursor = i + kw.len();
                while cursor < bytes.len()
                    && matches!(bytes[cursor], b' ' | b':' | b'=')
                {
                    cursor += 1;
                }
                let matched_end =
                    strip_prefixed_token(&text[cursor..], "w-", 10, |b| {
                        b.is_ascii_digit()
                    })
                    .or_else(|| {
                        strip_prefixed_token(&text[cursor..], "rcpt-", 8, |b| {
                            b.is_ascii_hexdigit() || b == b'-'
                        })
                    })
                    .or_else(|| {
                        strip_prefixed_token(
                            &text[cursor..],
                            "submission-",
                            16,
                            |b| b.is_ascii_hexdigit(),
                        )
                    })
                    .map(|rel| cursor + rel);
                if let Some(end) = matched_end {
                    while out.ends_with(' ') {
                        out.pop();
                    }
                    i = trim_matched_empty_parens(&mut out, text, end);
                    cursor = usize::MAX;
                }
                if cursor == usize::MAX {
                    break;
                }
            }
        }
        if i >= bytes.len() {
            break;
        }
        let prev_is_word = out
            .as_bytes()
            .last()
            .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_');
        if !prev_is_word
            && let Some(rel_end) =
                strip_prefixed_token(&text[i..], "w-", 10, |b| {
                    b.is_ascii_digit()
                })
                .or_else(|| {
                    strip_prefixed_token(&text[i..], "rcpt-", 8, |b| {
                        b.is_ascii_hexdigit() || b == b'-'
                    })
                })
                .or_else(|| {
                    strip_prefixed_token(&text[i..], "submission-", 16, |b| {
                        b.is_ascii_hexdigit()
                    })
                })
        {
            while out.ends_with(' ') {
                out.pop();
            }
            i = trim_matched_empty_parens(&mut out, text, i + rel_end);
            continue;
        }
        if let Some(ch) = text[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn sanitize_prose_segment(segment: &str) -> String {
    let mut kept_lines = Vec::new();
    for raw_line in segment.lines() {
        let trimmed = raw_line.trim();
        if is_control_signal_text(trimmed) {
            continue;
        }
        let raw_line = trimmed
            .strip_prefix("TARGET_SCOPE_TOO_BROAD:")
            .map_or(raw_line, str::trim_start);
        let replaced = raw_line
            .replace("[WorkEventBatch]", "")
            .replace("[ChildWorksReadOnlySnapshot]", "")
            .replace("[WorkerCapabilities]", "")
            .replace("（`notice.target_scope_too_broad`）", "")
            .replace("(`notice.target_scope_too_broad`)", "")
            .replace("`notice.target_scope_too_broad`", "")
            .replace("notice.target_scope_too_broad", "")
            .replace("派个后台 Worker", "安排后台任务")
            .replace("派个后台Worker", "安排后台任务")
            .replace("派个 Worker", "安排任务")
            .replace("派个Worker", "安排任务")
            .replace("再派 Worker", "再安排")
            .replace("再派Worker", "再安排")
            .replace("后台 Worker", "后台任务")
            .replace("后台Worker", "后台任务")
            .replace("background Worker", "background task")
            .replace("background worker", "background task")
            .replace("Worker session", "background task");
        let stripped = strip_generated_work_ids(&replaced);
        let stripped = if stripped.contains("Worker")
            && !stripped.contains("Service Worker")
            && !stripped.contains("Web Worker")
        {
            stripped.replace("Worker", "后台任务")
        } else {
            stripped
        };
        let cleaned = if stripped == raw_line {
            raw_line.to_owned()
        } else {
            stripped.replace("  ", " ").trim_end().to_owned()
        };
        if !raw_line.trim().is_empty() && cleaned.trim().is_empty() {
            continue;
        }
        kept_lines.push(cleaned);
    }
    kept_lines.join("\n").trim().to_owned()
}

/// Remove leaked internal execution identifiers, role jargon, and control
/// tokens from user-facing assistant text while leaving fenced code blocks
/// and surrounding fence-separating newlines intact.
#[must_use]
pub fn sanitize_user_facing_text(text: &str) -> String {
    let mut out = String::new();
    let chunks: Vec<&str> = text.split("```").collect();
    let last_idx = chunks.len().saturating_sub(1);
    for (idx, chunk) in chunks.into_iter().enumerate() {
        if idx > 0 {
            out.push_str("```");
        }
        if idx % 2 == 1 {
            out.push_str(chunk);
        } else {
            let leading_nl_count = if idx > 0 {
                chunk
                    .chars()
                    .take_while(|c| matches!(*c, '\r' | '\n'))
                    .filter(|c| *c == '\n')
                    .count()
            } else {
                0
            };
            let trailing_nl_count = if idx < last_idx {
                chunk
                    .chars()
                    .rev()
                    .take_while(|c| matches!(*c, '\r' | '\n'))
                    .filter(|c| *c == '\n')
                    .count()
            } else {
                0
            };
            let cleaned = sanitize_prose_segment(chunk);
            if !cleaned.is_empty() {
                for _ in 0..leading_nl_count {
                    out.push('\n');
                }
                out.push_str(&cleaned);
            }
            for _ in 0..trailing_nl_count {
                out.push('\n');
            }
        }
    }
    out.trim().to_owned()
}

fn format_evidence_footer(
    body_text: &str,
    sources: &[String],
    data_timestamp: Option<&str>,
    missing_items: &[String],
    artifact_count: usize,
) -> Vec<String> {
    let mut extras = Vec::new();
    let missing_sources: Vec<String> = sources
        .iter()
        .map(|s| sanitize_user_facing_text(s.trim()))
        .filter(|s| !s.is_empty() && !body_text.contains(s.as_str()))
        .collect();
    if !missing_sources.is_empty() {
        extras.push(format!("来源：{}", missing_sources.join("、")));
    }
    if let Some(ts) = data_timestamp {
        let clean_ts = sanitize_user_facing_text(ts.trim());
        if !clean_ts.is_empty() && !body_text.contains(&clean_ts) {
            extras.push(format!("数据时点：{clean_ts}"));
        }
    }
    let unmentioned_missing: Vec<String> = missing_items
        .iter()
        .map(|m| sanitize_user_facing_text(m.trim()))
        .filter(|m| !m.is_empty() && !body_text.contains(m.as_str()))
        .collect();
    if !unmentioned_missing.is_empty() {
        extras.push(format!("缺项：{}", unmentioned_missing.join("、")));
    }
    if body_text.trim().is_empty() && artifact_count > 0 {
        extras.push(format!("已交付 {artifact_count} 份文件。"));
    }
    extras
}

#[must_use]
pub(super) fn render_question_result_text(
    rec: &QuestionResultRecord,
) -> String {
    if rec.result_key.starts_with("paste:") {
        return rec.body.replace("\r\n", "\n").trim().to_owned();
    }
    let body = sanitize_user_facing_text(rec.body.trim());
    let clean_title = sanitize_user_facing_text(rec.worker_title.trim());
    let title = clean_title.trim();
    let mut base = if title.is_empty()
        || is_generated_work_id(title)
        || body.starts_with(&format!("**{title}**"))
    {
        body
    } else if body.is_empty() {
        format!("**{title}**")
    } else {
        format!("**{title}**\n\n{body}")
    };
    let extras = format_evidence_footer(
        &base,
        &rec.sources,
        rec.data_timestamp.as_deref(),
        &rec.missing_items,
        rec.artifact_ids.len(),
    );
    if !extras.is_empty() {
        if !base.trim().is_empty() {
            base.push_str("\n\n");
        }
        base.push_str(&extras.join("\n"));
    }
    base
}

/// Render an authoritative synthesized summary anchored to a group of committed
/// `QuestionResultRecord` entries sharing one `origin_message_id`, preserving any
/// underlying sources, timestamps, missing items, or artifact counts omitted by
/// the summary prose.
#[must_use]
pub(super) fn render_origin_group_text(
    summary_body: &str,
    records: &[&QuestionResultRecord],
) -> String {
    let mut base = sanitize_user_facing_text(summary_body.trim());
    let mut all_sources = Vec::new();
    let mut latest_ts: Option<String> = None;
    let mut all_missing = Vec::new();
    let mut total_artifacts = 0_usize;
    for rec in records {
        for s in &rec.sources {
            if !all_sources.contains(s) {
                all_sources.push(s.clone());
            }
        }
        if let Some(ts) = &rec.data_timestamp {
            latest_ts = Some(ts.clone());
        }
        for m in &rec.missing_items {
            if !all_missing.contains(m) {
                all_missing.push(m.clone());
            }
        }
        total_artifacts += rec.artifact_ids.len();
    }
    let extras = format_evidence_footer(
        &base,
        &all_sources,
        latest_ts.as_deref(),
        &all_missing,
        total_artifacts,
    );
    if !extras.is_empty() {
        if !base.trim().is_empty() {
            base.push_str("\n\n");
        }
        base.push_str(&extras.join("\n"));
    }
    base
}

pub(super) fn commit_worker_question_result(
    engine: &Engine,
    state: &HostState,
    input: CommitResultInput<'_>,
) -> std::io::Result<Option<CommitResultOutcome>> {
    let (Some(worker_rec), Some(router_rec)) = (
        engine.session(input.worker_id),
        engine.session(input.router_id),
    ) else {
        return Ok(None);
    };
    if worker_rec.root_session_id.as_deref() != Some(input.router_id) {
        return Ok(None);
    }
    if worker_rec.status == TurnState::WaitingForUser
        || !worker_rec.pending_cards.is_empty()
        || lock(&state.live).get(input.worker_id).is_some_and(|s| {
            matches!(s.status, super::TurnStatus::DeliveryFailed)
        })
    {
        return Ok(None);
    }

    let live_lines = lock(&state.live)
        .get(input.worker_id)
        .map(|s| s.projection.lines.clone());
    let slice =
        submission_message_slice(&worker_rec.messages, input.submission_id);
    let verified = verify_submission_deliverables(
        &worker_rec,
        state.artifact_store.get(),
        input.submission_id,
        None,
        false,
        true,
    );
    let (extracted_body, artifact_ids, effective_is_error, contract_missing) =
        if input.is_error {
            let msg = input
                .error_body
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("chat.status_error");
            (msg.to_owned(), Vec::new(), true, Vec::new())
        } else {
            let final_body = confirmed_final_assistant_body(
                slice,
                live_lines.as_deref(),
                input.submission_id.is_none(),
            )
            .unwrap_or_default();
            let has_usable = !final_body.trim().is_empty()
                || !verified.matched_artifact_ids.is_empty();
            if has_usable {
                if !verified.missing_items.is_empty()
                    && let Some(sub) = input.submission_id
                {
                    let _ = engine.set_submission_outcome(
                        input.worker_id,
                        sub,
                        flowy_agent_core::SubmissionOutcome::Partial {
                            missing: verified.missing_items.clone(),
                        },
                    );
                }
                (
                    final_body,
                    verified.matched_artifact_ids,
                    false,
                    verified.missing_items,
                )
            } else {
                if let Some(sub) = input.submission_id {
                    let already_failed = matches!(
                        worker_rec.submission_outcomes.get(sub),
                        Some(
                            flowy_agent_core::SubmissionOutcome::Failed { .. }
                        )
                    );
                    if !already_failed {
                        let _ = engine.set_submission_outcome(
                            input.worker_id,
                            sub,
                            flowy_agent_core::SubmissionOutcome::Failed {
                                message: "MISSING_DELIVERABLE".to_owned(),
                            },
                        );
                    }
                }
                (
                    "chat.result_missing_deliverable".to_owned(),
                    Vec::new(),
                    true,
                    verified.missing_items,
                )
            }
        };
    if extracted_body.trim().is_empty() && artifact_ids.is_empty() {
        return Ok(None);
    }

    let effective_receipt_id = input
        .receipt_id
        .map(str::to_owned)
        .or_else(|| {
            input.submission_id.and_then(|sub| {
                worker_rec
                    .submission_attributions
                    .get(sub)
                    .and_then(|a| a.receipt_id.clone())
            })
        })
        .or_else(|| {
            lock(&state.live)
                .get(input.worker_id)
                .and_then(|s| s.active_dispatch_receipt_id.clone())
        });

    let contract_revision = input
        .submission_id
        .and_then(|sub| worker_rec.submission_revisions.get(sub).copied())
        .or_else(|| worker_rec.work_contract.as_ref().map(|c| c.revision))
        .unwrap_or(0);

    let queue = AcceptanceQueue::new(state.root.clone());
    let receipt_record = effective_receipt_id
        .as_deref()
        .and_then(|rid| queue.get(rid).ok().flatten());

    let origin_message_id = input
        .submission_id
        .and_then(|sub| {
            worker_rec
                .submission_attributions
                .get(sub)
                .and_then(|a| a.origin_message_id.clone())
        })
        .or_else(|| {
            effective_receipt_id.as_deref().and_then(|rid| {
                worker_rec
                    .receipt_attributions
                    .get(rid)
                    .and_then(|a| a.origin_message_id.clone())
            })
        })
        .or_else(|| {
            receipt_record
                .as_ref()
                .and_then(|r| r.origin_message_id.clone())
        })
        .or_else(|| {
            router_rec
                .dispatch_requests
                .values()
                .find(|d| {
                    d.worker_id == input.worker_id
                        && effective_receipt_id
                            .as_deref()
                            .is_none_or(|rid| d.receipt_id == rid)
                })
                .and_then(|d| d.origin_message_id.clone())
        });
    let origin_resolved = origin_resolves_to_visible_user_turn(
        &router_rec,
        origin_message_id.as_deref(),
    );
    let result_key = effective_receipt_id
        .as_ref()
        .map(|rid| format!("receipt:{rid}"))
        .or_else(|| input.submission_id.map(|sub| format!("sub:{sub}")))
        .unwrap_or_else(|| format!("worker:{}", input.worker_id));
    let _has_later =
        has_later_visible_user(&router_rec, origin_message_id.as_deref());
    let (sources, data_timestamp, mut missing_items) = if effective_is_error {
        (Vec::new(), None, contract_missing)
    } else {
        let (s, ts, mut items) = extract_result_evidence(&extracted_body);
        for m in contract_missing {
            if !items.contains(&m) {
                items.push(m);
            }
        }
        (s, ts, items)
    };
    for m in &mut missing_items {
        *m = m.trim().to_owned();
    }
    let worker_title = worker_rec.title.trim().to_owned();
    let record = QuestionResultRecord {
        result_key,
        origin_message_id,
        worker_id: input.worker_id.to_owned(),
        worker_title,
        receipt_id: effective_receipt_id,
        attempt_id: input.attempt_id.map(str::to_owned).or_else(|| {
            receipt_record.and_then(|r| r.lease.map(|l| l.attempt_id))
        }),
        submission_id: input.submission_id.map(str::to_owned),
        contract_revision,
        body: extracted_body,
        sources,
        data_timestamp,
        missing_items,
        artifact_ids,
        is_error: effective_is_error,
        updated_at_ms: now_ms(),
        // Post-S2 commits must never be tagged `legacy_fallback = true` when
        // attribution is missing or unresolvable.
        legacy_fallback: false,
        // S2: Only results whose `origin_message_id` resolves to an existing
        // visible user message in `router_rec` may project directly into chat;
        // unattributed results stay persisted for Worker/task inspection.
        delivered_to_chat: origin_resolved,
        delivered_via_router_message: false,
        delivered_router_message_id: None,
        summary_body: None,
        summary_contract_revision: None,
        summary_result_keys: Vec::new(),
    };
    if engine.record_question_result(input.router_id, record.clone())? {
        if !origin_resolved {
            tracing::warn!(
                target: "flowy.timeline",
                event = "worker_result_unattributed",
                work_id = %record.worker_id,
                root_session_id = %input.router_id,
                result_key = %record.result_key,
                submission_id = record.submission_id.as_deref().unwrap_or(""),
                origin_message_id = record.origin_message_id.as_deref().unwrap_or(""),
                "persisted worker question result without resolvable router user origin; withheld from chat projection"
            );
        }
        tracing::info!(
            target: "flowy.timeline",
            event = "worker_committed",
            work_id = %record.worker_id,
            submission_id = record.submission_id.as_deref().unwrap_or(""),
            origin_message_id = record.origin_message_id.as_deref().unwrap_or(""),
            root_session_id = %input.router_id,
            contract_revision = record.contract_revision,
            is_error = record.is_error,
            result_key = %record.result_key,
            delivered_to_chat = record.delivered_to_chat,
            "committed worker question result directly for origin"
        );
        if record.delivered_to_chat {
            state.stream_changed(input.router_id);
        }
        return Ok(Some(CommitResultOutcome { record }));
    }
    // A rejected stale revision is distinct from re-delivering the same saved result.
    let saved = engine
        .with_session(input.router_id, |session| {
            session
                .question_results
                .iter()
                .find(|saved| {
                    saved.result_key == record.result_key
                        && saved.worker_id == record.worker_id
                        && saved.submission_id == record.submission_id
                        && saved.contract_revision == record.contract_revision
                })
                .cloned()
        })
        .flatten();
    Ok(saved.map(|record| CommitResultOutcome { record }))
}

fn engine_last_error_is_deterministic(
    harness: &AgentRuntime,
    router_id: &str,
) -> bool {
    let Some(engine) = lock(&harness.engine).clone() else {
        return false;
    };
    engine
        .session(router_id)
        .is_some_and(|rec| match &rec.status {
            TurnState::Error { message } => {
                flowy_agent_core::classify_failure(message)
                    == flowy_agent_core::FailureClass::Deterministic
            }
            _ => false,
        })
}

/// Resolve the localized error i18n key for a failed Worker submission so
/// deterministic turn-cap truncations carry `chat.error_turn_limit_reached`
/// across both live delivery and fallback settlement.
pub(super) fn worker_failure_error_key(
    engine: &Engine,
    worker_id: &str,
    submission_id: Option<&str>,
) -> &'static str {
    let Some(rec) = engine.session(worker_id) else {
        return "chat.status_error";
    };
    let sub_err =
        submission_id.and_then(|sub| match rec.submission_outcomes.get(sub) {
            Some(flowy_agent_core::SubmissionOutcome::Failed { message }) => {
                Some(message.as_str())
            }
            _ => None,
        });
    let status_err = match &rec.status {
        TurnState::Error { message } => Some(message.as_str()),
        _ => None,
    };
    let raw = sub_err.or(status_err).unwrap_or("");
    if raw.to_ascii_lowercase().contains("max_tool_turns_reached") {
        "chat.error_turn_limit_reached"
    } else {
        "chat.status_error"
    }
}

fn reconcile_successful_announcement(
    harness: &AgentRuntime,
    engine: &Engine,
    router_id: &str,
    batch: &[WorkEvent],
    reply_submission: Option<&str>,
) {
    let Some(router_rec) = engine.session(router_id) else {
        return;
    };
    let batch_msgs: Vec<&Message> = reply_submission
        .and_then(|submission| {
            router_rec.messages.iter().position(|message| {
                message.id == submission
                    && matches!(
                        &message.source,
                        MessageSource::SystemEvent { event_kind }
                        if event_kind == "work_event_batch"
                    )
            })
        })
        .map_or_default(|start| {
            router_rec.messages[start + 1..]
                .iter()
                .take_while(|message| message.role != Role::User)
                .collect()
        });
    let wrong_tool_or_error = batch_msgs.iter().any(|message| {
        message.content.iter().any(|block| match block {
            flowy_agent_core::ContentBlock::ToolCall { name, .. } => {
                matches!(
                    name.as_str(),
                    "dispatch_work"
                        | "control_work"
                        | "ask_user_choice"
                        | "manage_work"
                )
            }
            flowy_agent_core::ContentBlock::ToolResult {
                is_error: Some(true),
                ..
            } => true,
            _ => false,
        })
    });
    let reply = if wrong_tool_or_error {
        None
    } else {
        batch_msgs.iter().copied().rfind(|message| {
            message.role == Role::Assistant
                && !message.content.iter().any(|block| {
                    matches!(
                        block,
                        flowy_agent_core::ContentBlock::ToolCall { .. }
                    )
                })
        })
    };
    let mut keys_for_slot = Vec::new();
    let mut grouped: Vec<(Option<String>, String, u32)> = Vec::new();
    for ev in batch {
        if !matches!(ev.kind, WorkEventKind::Completed | WorkEventKind::Failed)
        {
            continue;
        }
        let current_ver = engine.current_task_version(&ev.worker_id);
        if ev
            .contract_revision
            .is_some_and(|ev_ver| current_ver.is_some_and(|cur| ev_ver < cur))
        {
            continue;
        }
        let Some(rec) = result_for_event(&router_rec, ev) else {
            continue;
        };
        if current_ver.is_some_and(|cur| rec.contract_revision < cur) {
            continue;
        }
        if !is_result_deliverable_to_chat(&router_rec, rec) {
            continue;
        }
        keys_for_slot.push(rec.result_key.clone());
        if !rec.legacy_fallback {
            grouped.push((
                rec.origin_message_id.clone(),
                rec.result_key.clone(),
                rec.contract_revision,
            ));
        }
    }

    let summary_text = reply
        .map(|m| sanitize_user_facing_text(&m.text()))
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());

    let needs_synthesis = batch_needs_stage_synthesis(
        &harness.child_works(router_id),
        Some(&router_rec),
        batch,
    );
    let single_origin = grouped
        .first()
        .and_then(|(origin, _, _)| origin.clone())
        .filter(|first_origin| {
            origin_resolves_to_visible_user_turn(
                &router_rec,
                Some(first_origin.as_str()),
            ) && grouped
                .iter()
                .all(|(o, _, _)| o.as_deref() == Some(first_origin.as_str()))
        });
    let summary_grounded = summary_text
        .as_deref()
        .zip(single_origin.as_deref())
        .is_some_and(|(summary, origin_id)| {
            let group_recs: Vec<&QuestionResultRecord> = router_rec
                .question_results
                .iter()
                .filter(|r| {
                    r.origin_message_id.as_deref() == Some(origin_id)
                        && !r.legacy_fallback
                        && !r.is_error
                })
                .collect();
            if group_recs.is_empty() {
                return false;
            }
            let store = harness.state.artifact_store.get();
            let claimed_files =
                crate::verify::extract_explicit_filenames(summary);
            claimed_files.iter().all(|fname| {
                let low = fname.to_ascii_lowercase();
                group_recs.iter().any(|r| {
                    r.body.to_ascii_lowercase().contains(&low)
                        || r.sources
                            .iter()
                            .any(|s| s.to_ascii_lowercase().contains(&low))
                        || store.is_some_and(|s| {
                            r.artifact_ids.iter().any(|aid| {
                                s.get(aid).ok().flatten().is_some_and(|item| {
                                    item.manifest
                                        .original_basename
                                        .eq_ignore_ascii_case(fname)
                                        || item
                                            .manifest
                                            .receipt
                                            .display_name
                                            .eq_ignore_ascii_case(fname)
                                        || item
                                            .manifest
                                            .source_relative_path
                                            .to_ascii_lowercase()
                                            .ends_with(&low)
                                })
                            })
                        })
                })
            })
        });
    let mut summary_saved = false;
    if needs_synthesis
        && summary_grounded
        && let (Some(origin_id), Some(summary)) = (single_origin, summary_text)
    {
        let mut expected_revs: Vec<(String, u32)> = router_rec
            .question_results
            .iter()
            .filter(|r| {
                r.origin_message_id.as_deref() == Some(origin_id.as_str())
                    && !r.legacy_fallback
            })
            .filter_map(|r| {
                let cur = engine.current_task_version(&r.worker_id);
                cur.is_none_or(|c| r.contract_revision >= c)
                    .then(|| (r.result_key.clone(), r.contract_revision))
            })
            .collect();
        for (_, key, rev) in &grouped {
            if !expected_revs.iter().any(|(k, _)| k == key) {
                expected_revs.push((key.clone(), *rev));
            }
        }
        if !expected_revs.is_empty()
            && engine
                .record_question_summary(
                    router_id,
                    &origin_id,
                    &expected_revs,
                    summary,
                )
                .unwrap_or(false)
        {
            summary_saved = true;
            harness.state.stream_changed(router_id);
        }
    }
    if !keys_for_slot.is_empty() {
        let _ = engine.mark_question_results_delivered(
            router_id,
            &keys_for_slot,
            false,
            None,
        );
        harness.state.stream_changed(router_id);
    }
    tracing::info!(
        target: "flowy.timeline",
        event = "work_event_batch_reconciled",
        root_session_id = %router_id,
        summary_saved,
        delivered_to_slot = keys_for_slot.len(),
        "reconciled WorkEventBatch delivery"
    );
}

fn parse_submission_u128(submission_id: &str) -> Option<u128> {
    let hex = submission_id.strip_prefix("submission-")?;
    u128::from_str_radix(hex, 16).ok()
}

/// Count non-terminal `(active_running, waiting_user)` sibling Workers so
/// both `[WorkEventBatch]` metadata and Router prompts stay consistent.
pub(super) fn sibling_work_counts(
    works: &[super::router::ChildWorkSummary],
) -> (usize, usize) {
    use super::router::ChildWorkState;

    let mut active_running = 0_usize;
    let mut waiting_user = 0_usize;
    for work in works {
        if matches!(
            work.state,
            ChildWorkState::Running
                | ChildWorkState::Queued
                | ChildWorkState::Retrying
        ) {
            active_running += 1;
        }
        if work.state == ChildWorkState::AwaitingApproval
            || !work.pending_cards.is_empty()
        {
            waiting_user += 1;
        }
    }
    (active_running, waiting_user)
}

/// Returns `true` when settled `[WorkEventBatch]` events warrant invoking
/// structured stage-synthesis guidance rather than a single clean relay.
fn result_for_event<'a>(
    router: &'a SessionRecord,
    event: &WorkEvent,
) -> Option<&'a QuestionResultRecord> {
    router.question_results.iter().find(|saved| {
        saved.worker_id == event.worker_id
            && event
                .contract_revision
                .is_none_or(|revision| saved.contract_revision == revision)
            && event.result_key.as_ref().map_or_else(
                || saved.submission_id == event.submission_id,
                |key| saved.result_key == *key,
            )
    })
}

fn is_host_closed_terminal_error(rec: &QuestionResultRecord) -> bool {
    rec.is_error
        && matches!(
            rec.body.trim(),
            "chat.result_missing_deliverable" | "chat.error_turn_limit_reached"
        )
}

pub(super) fn worker_needs_optional_summary(
    engine: &Engine,
    router_id: &str,
    _worker_id: &str,
    origin_message_id: Option<&str>,
    kind: WorkEventKind,
    record: Option<&QuestionResultRecord>,
) -> bool {
    let Some(router_rec) = engine.session(router_id) else {
        return false;
    };
    if record.is_some_and(|rec| {
        !rec.legacy_fallback
            && !origin_resolves_to_visible_user_turn(
                &router_rec,
                rec.origin_message_id.as_deref(),
            )
    }) {
        return false;
    }
    let Some(origin) = origin_message_id
        .filter(|o| origin_resolves_to_visible_user_turn(&router_rec, Some(o)))
    else {
        return false;
    };
    if record.is_some_and(|rec| {
        !rec.is_error
            && rec.body.trim().is_empty()
            && !rec.artifact_ids.is_empty()
    }) {
        return true;
    }
    let children = engine.child_sessions(router_id);
    let matching_workers = children
        .iter()
        .filter(|child| {
            let child_origin = router_rec
                .dispatch_requests
                .values()
                .find(|d| d.worker_id == child.id)
                .and_then(|d| d.origin_message_id.clone())
                .or_else(|| super::attention::default_origin_message_id(child));
            child_origin.as_deref() == Some(origin)
                && child.status != TurnState::Stopped
        })
        .count();
    let matching_results = router_rec
        .question_results
        .iter()
        .filter(|q| {
            !q.legacy_fallback && q.origin_message_id.as_deref() == Some(origin)
        })
        .count();
    if matching_workers >= 2 || matching_results >= 2 {
        return true;
    }
    kind == WorkEventKind::Failed
        && record.is_none_or(|r| !is_host_closed_terminal_error(r))
}

fn event_has_visible_origin(router: &SessionRecord, event: &WorkEvent) -> bool {
    let origin = match result_for_event(router, event) {
        Some(record) if record.legacy_fallback => return false,
        Some(record) => record.origin_message_id.as_deref(),
        None => event.origin_message_id.as_deref(),
    };
    origin_resolves_to_visible_user_turn(router, origin)
}

pub(super) fn batch_needs_stage_synthesis(
    works: &[super::router::ChildWorkSummary],
    router_rec: Option<&SessionRecord>,
    events: &[WorkEvent],
) -> bool {
    let deliverable_event = |event: &WorkEvent| -> bool {
        let Some(router) = router_rec else {
            return true;
        };
        event_has_visible_origin(router, event)
    };
    if events.iter().any(|event| {
        deliverable_event(event)
            && event.kind == WorkEventKind::Failed
            && router_rec
                .and_then(|router| result_for_event(router, event))
                .is_none_or(|r| !is_host_closed_terminal_error(r))
    }) {
        return true;
    }
    let mut origin_counts: std::collections::HashMap<&str, usize> =
        std::collections::HashMap::new();
    for event in events {
        if !deliverable_event(event) {
            continue;
        }
        let rec_opt =
            router_rec.and_then(|router| result_for_event(router, event));
        if let Some(rec) = rec_opt
            && rec.body.trim().is_empty()
            && !rec.artifact_ids.is_empty()
        {
            return true;
        }
        let origin_opt = event
            .origin_message_id
            .as_deref()
            .or_else(|| rec_opt.and_then(|r| r.origin_message_id.as_deref()))
            .filter(|origin| {
                router_rec.is_none_or(|router| {
                    origin_resolves_to_visible_user_turn(router, Some(origin))
                })
            });
        if let Some(origin) = origin_opt {
            let count = origin_counts.entry(origin).or_insert(0);
            *count += 1;
            if *count >= 2 {
                return true;
            }
            if let Some(router) = router_rec {
                let dispatches_for_origin = router
                    .dispatch_requests
                    .values()
                    .filter(|d| d.origin_message_id.as_deref() == Some(origin))
                    .filter(|d| {
                        works
                            .iter()
                            .find(|w| w.work_id == d.worker_id)
                            .is_none_or(|w| {
                                w.state
                                    != super::router::ChildWorkState::Stopped
                            })
                    })
                    .count();
                let results_for_origin = router
                    .question_results
                    .iter()
                    .filter(|r| {
                        !r.legacy_fallback
                            && r.origin_message_id.as_deref() == Some(origin)
                    })
                    .count();
                if dispatches_for_origin >= 2 || results_for_origin >= 2 {
                    return true;
                }
            }
        }
    }
    false
}

/// Format `[WorkEventBatch]` ONLY after re-reading each Worker's authoritative
/// current state and `contract_revision`, ensuring delayed older-revision
/// events can never overwrite or misrepresent a newer revision.
fn format_work_event_batch(
    harness: &AgentRuntime,
    router_id: &str,
    events: &[WorkEvent],
) -> String {
    let works = harness.child_works(router_id);
    let router_rec = lock(&harness.engine)
        .clone()
        .and_then(|engine| engine.session(router_id));
    let complex =
        batch_needs_stage_synthesis(&works, router_rec.as_ref(), events);
    let mut out = String::from("[WorkEventBatch]\n");
    for event in events {
        let current = works.iter().find(|w| w.work_id == event.worker_id);
        let committed_rec = router_rec
            .as_ref()
            .and_then(|router| result_for_event(router, event));
        let sources_count = committed_rec.map_or(0, |qr| qr.sources.len());
        let timestamp_hint = committed_rec
            .and_then(|qr| qr.data_timestamp.as_deref())
            .unwrap_or("-");
        let has_result = committed_rec.is_some_and(|qr| {
            !qr.body.trim().is_empty() || !qr.artifact_ids.is_empty()
        });
        match current {
            Some(work) => {
                let stale = matches!(
                    (event.contract_revision, work.contract_revision),
                    (Some(ev_rev), Some(cur_rev)) if ev_rev < cur_rev
                );
                let rev_note = match (
                    event.contract_revision,
                    work.contract_revision,
                ) {
                    (Some(ev_rev), Some(cur_rev)) if ev_rev < cur_rev => {
                        format!(
                            "stale_event_superseded(event_rev=v{ev_rev},current_rev=v{cur_rev})"
                        )
                    }
                    (_, Some(cur_rev)) => format!("rev=v{cur_rev}"),
                    (Some(ev_rev), None) => format!("rev=v{ev_rev}"),
                    (None, None) => "rev=-".to_owned(),
                };
                let _ = writeln!(
                    out,
                    "- work_id={} event={} authoritative_state={} {} delivered={} missing=[{}] pending_cards={} stale={} result_committed={} sources={} timestamp={}",
                    work.work_id,
                    event.kind.as_str(),
                    work.state.as_str(),
                    rev_note,
                    work.delivered_artifact_ids.len(),
                    work.missing_items.join(","),
                    work.pending_cards.len(),
                    stale,
                    has_result,
                    sources_count,
                    timestamp_hint,
                );
            }
            None => {
                let _ = writeln!(
                    out,
                    "- work_id={} event={} authoritative_state=removed result_committed={} sources={} timestamp={}",
                    event.worker_id,
                    event.kind.as_str(),
                    has_result,
                    sources_count,
                    timestamp_hint,
                );
            }
        }
    }
    // Only the evidence for this batch enters the Router prompt.
    let per_result_chars = (12_000 / events.len().max(1)).min(4_000);
    for event in events {
        let stale = works
            .iter()
            .find(|work| work.work_id == event.worker_id)
            .is_some_and(|work| {
                matches!(
                    (event.contract_revision, work.contract_revision),
                    (Some(event_rev), Some(work_rev)) if event_rev < work_rev
                )
            });
        if !stale
            && let Some(rec) = router_rec
                .as_ref()
                .and_then(|router| result_for_event(router, event))
        {
            let cand_json: Vec<serde_json::Value> = lock(&harness.engine)
                .as_ref()
                .and_then(|eng| eng.session(&event.worker_id))
                .map_or_default(|w| {
                    w.target_candidates
                        .values()
                        .map(|c| {
                            serde_json::json!({
                                "object_id": c.candidate_id,
                                "rel_path": c.rel_path,
                            })
                        })
                        .collect()
                });
            let evidence = serde_json::json!({
                "work_id": rec.worker_id,
                "body": rec.body.chars().take(per_result_chars).collect::<String>(),
                "sources": rec.sources,
                "data_timestamp": rec.data_timestamp,
                "missing_items": rec.missing_items,
                "artifact_ids": rec.artifact_ids,
                "target_candidates": cand_json,
            });
            let _ = writeln!(out, "result_evidence={evidence}");
        }
    }
    let (active_running, waiting_user) = sibling_work_counts(&works);
    let _ = writeln!(
        out,
        "[SiblingWorks active_running={active_running} waiting_user={waiting_user}]"
    );
    let _ = writeln!(out, "[SynthesisMode complex={complex}]");
    out
}

struct ArmedContinuation {
    origin_message_id: String,
    work_id: String,
    previous_through: Option<String>,
    prompt: String,
}

fn later_user_message(record: &SessionRecord, origin_message_id: &str) -> bool {
    let Some(pos) = record
        .messages
        .iter()
        .position(|message| message.id == origin_message_id)
    else {
        return false;
    };
    record.messages[pos + 1..].iter().any(|message| {
        message.role == Role::User && message.source == MessageSource::User
    })
}

fn settled_failure_sig(
    state: super::router::ChildWorkState,
    missing: &[String],
) -> Option<String> {
    use super::router::ChildWorkState;

    match state {
        ChildWorkState::Completed | ChildWorkState::Delivered => {
            Some(String::new())
        }
        ChildWorkState::Stopped => Some("stopped".to_owned()),
        ChildWorkState::Failed | ChildWorkState::Partial => {
            let missing: String = missing.join(",").chars().take(180).collect();
            Some(format!("{}:{missing}", state.as_str()))
        }
        _ => None,
    }
}

fn refresh_goal_step(
    step: &mut GoalStep,
    works: &[super::router::ChildWorkSummary],
    settled_results: &[(String, String)],
) -> bool {
    let sig = works
        .iter()
        .find(|work| work.work_id == step.work_id)
        .and_then(|work| settled_failure_sig(work.state, &work.missing_items))
        .or_else(|| {
            settled_results
                .iter()
                .rev()
                .find(|(worker_id, _)| worker_id == &step.work_id)
                .map(|(_, sig)| sig.clone())
        });
    let Some(sig) = sig else {
        return false;
    };
    if step.failure_sig.as_deref() == Some(sig.as_str()) {
        return false;
    }
    step.failure_sig = Some(sig);
    true
}

fn clip_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

fn format_goal_continuation(
    record: &SessionRecord,
    goal: &flowy_agent_core::OpenGoal,
) -> String {
    let mut out = String::from(
        "[GoalContinuation]\nThe user's request is still open. Dispatch the next background step that advances it. Reuse constraints the user already gave; do not ask them to restate those constraints. Do not repeat a brief listed below. Set completes_request to false when the step is still only a prerequisite, and true only when that step finishes the request. If the request is already met, impossible, or you cannot proceed, say in one sentence where it stopped and do not dispatch.\n\nRequest:\n",
    );
    out.push_str(&clip_chars(&goal.objective, 1_200));
    out.push_str("\n\nSteps already dispatched:\n");
    for (index, step) in goal.steps.iter().enumerate() {
        let outcome = match step.failure_sig.as_deref() {
            Some("") => "completed",
            Some("stopped") => "stopped",
            Some(sig) => sig,
            None => "running",
        };
        let evidence = record
            .question_results
            .iter()
            .rev()
            .find(|result| result.worker_id == step.work_id)
            .map_or_default(|result| clip_chars(result.body.trim(), 240));
        let _ = writeln!(
            out,
            "{}. brief: {}\n   outcome: {outcome}\n   evidence: {evidence}",
            index + 1,
            clip_chars(&step.brief_preview, 180),
        );
    }
    clip_chars(&out, 3_500)
}

/// True when `worker_id` is the latest step of an active goal that has not
/// yet woken a continuation turn.
pub(super) fn worker_goal_needs_wake(
    engine: &Engine,
    router_id: &str,
    worker_id: &str,
) -> bool {
    engine.session(router_id).is_some_and(|record| {
        record.open_goals.iter().any(|goal| {
            goal.phase == GoalPhase::Active
                && goal.steps.last().is_some_and(|step| {
                    step.work_id == worker_id
                        && goal.continued_through_work_id.as_deref()
                            != Some(worker_id)
                })
        })
    })
}

fn schedule_goal_continuation(harness: &Arc<AgentRuntime>, router_id: &str) {
    if lock(&harness.state.router_inboxes)
        .get(router_id)
        .is_some_and(|inbox| {
            inbox.announcement_in_flight || !inbox.events.is_empty()
        })
        || harness.is_session_busy_or_active(router_id)
        || harness.is_blocking_waiting_for_user(router_id)
    {
        return;
    }
    let Some(engine) = lock(&harness.engine).clone() else {
        return;
    };
    let works = harness.child_works(router_id);
    let mut armed: Option<ArmedContinuation> = None;
    let saved = engine.update_open_goals(router_id, |record| {
        armed = None;
        let settled_results: Vec<(String, String)> = record
            .question_results
            .iter()
            .map(|result| {
                let sig = if result.is_error {
                    format!("failed:{}", clip_chars(result.body.trim(), 120))
                } else if result.missing_items.is_empty() {
                    String::new()
                } else {
                    format!(
                        "partial:{}",
                        clip_chars(&result.missing_items.join(","), 180)
                    )
                };
                (result.worker_id.clone(), sig)
            })
            .collect();
        let mut changed = false;
        for goal in &mut record.open_goals {
            for step in &mut goal.steps {
                changed |= refresh_goal_step(step, &works, &settled_results);
            }
        }
        for index in 0..record.open_goals.len() {
            if record.open_goals[index].phase != GoalPhase::Active {
                continue;
            }
            let origin = record.open_goals[index].origin_message_id.clone();
            let stopped = record.open_goals[index]
                .steps
                .iter()
                .any(|step| step.failure_sig.as_deref() == Some("stopped"));
            if later_user_message(record, &origin) || stopped {
                record.open_goals[index].phase = GoalPhase::Done;
                changed = true;
                continue;
            }
            let settled = !record.open_goals[index].steps.is_empty()
                && record.open_goals[index]
                    .steps
                    .iter()
                    .all(|step| step.failure_sig.is_some());
            if !settled || armed.is_some() {
                continue;
            }
            let latest = record.open_goals[index]
                .steps
                .last()
                .map_or_default(|step| step.work_id.clone());
            if latest.is_empty()
                || record.open_goals[index]
                    .continued_through_work_id
                    .as_deref()
                    == Some(latest.as_str())
            {
                continue;
            }
            let previous_through =
                record.open_goals[index].continued_through_work_id.clone();
            let prompt =
                format_goal_continuation(record, &record.open_goals[index]);
            record.open_goals[index].continued_through_work_id =
                Some(latest.clone());
            armed = Some(ArmedContinuation {
                origin_message_id: origin,
                work_id: latest,
                previous_through,
                prompt,
            });
            changed = true;
        }
        changed
    });
    if !matches!(saved, Ok(true)) {
        return;
    }
    let Some(armed) = armed else {
        return;
    };
    let mut bytes = [0_u8; 16];
    let submission = getrandom::fill(&mut bytes)
        .ok()
        .map(|()| u128::from_le_bytes(bytes));
    tracing::info!(
        target: "flowy.timeline",
        event = "goal_continuation_dispatched",
        root_session_id = %router_id,
        origin_message_id = %armed.origin_message_id,
        "dispatched goal continuation"
    );
    let res = harness.submit_message_targeted(
        Some(router_id),
        &armed.prompt,
        submission,
        None,
        None,
        Some(ResumedSubmission {
            skip_contract_evolve: true,
            model_prompt_override: Some(armed.prompt.clone()),
            display_text_override: Some(String::new()),
            skip_push_user_line: true,
            prompt_source: MessageSource::SystemEvent {
                event_kind: "goal_continuation".to_owned(),
            },
            is_router_announcement: false,
            bypass_busy_queue: true,
            origin_message_id: Some(armed.origin_message_id.clone()),
            ..ResumedSubmission::default()
        }),
    );
    if res.is_err() {
        let origin = armed.origin_message_id.clone();
        let work_id = armed.work_id.clone();
        let previous = armed.previous_through.clone();
        let _ = engine.update_open_goals(router_id, |record| {
            let Some(goal) = record
                .open_goals
                .iter_mut()
                .find(|goal| goal.origin_message_id == origin)
            else {
                return false;
            };
            if goal.continued_through_work_id.as_deref()
                != Some(work_id.as_str())
            {
                return false;
            }
            goal.continued_through_work_id = previous;
            true
        });
    }
}

/// Schedule an asynchronous flush for `router_id` enforcing strict priority:
/// 1. Never auto-run during shutdown, when Router is busy, or while Router is
///    parked in `WaitingForUser` awaiting a choice card.
/// 2. Durable FIFO `pending_router_followups` strictly preempts `WorkEventBatch`.
/// 3. Coalesced `WorkEventBatch` runs only when follow-ups are empty,
///    `autonomous_drain` is enabled, no announcement is already in flight,
///    and no retry backoff is pending.
pub(super) fn schedule_router_inbox_flush(
    harness: &Arc<AgentRuntime>,
    router_id: &str,
) {
    if harness.state.shutdown_requested.load(Ordering::Acquire)
        || harness.is_initializing()
    {
        return;
    }
    {
        let mut inboxes = lock(&harness.state.router_inboxes);
        let inbox = inboxes.entry(router_id.to_owned()).or_default();
        if inbox.flush_scheduled {
            return;
        }
        inbox.flush_scheduled = true;
        drop(inboxes);
    }
    let weak = Arc::downgrade(harness);
    let router_id = router_id.to_owned();
    harness.runtime.spawn(async move {
        let Some(harness) = weak.upgrade() else {
            return;
        };
        {
            let mut inboxes = lock(&harness.state.router_inboxes);
            if let Some(inbox) = inboxes.get_mut(&router_id) {
                inbox.flush_scheduled = false;
            }
            drop(inboxes);
        }
        if harness.state.shutdown_requested.load(Ordering::Acquire)
            || !harness.can_run_turns()
        {
            return;
        }
        if harness.session_role(&router_id) != SessionRole::Router {
            return;
        }
        if harness
            .state
            .artifact_store
            .get()
            .is_some_and(|store| store.has_active_deletion_plan(&router_id))
        {
            return;
        }
        if harness.is_session_busy_or_active(&router_id)
            || harness.is_blocking_waiting_for_user(&router_id)
        {
            return;
        }
        let has_staged_card_resume = lock(&harness.engine)
            .clone()
            .and_then(|eng| {
                eng.with_session(&router_id, |rec| {
                    rec.pending_card_resolution.is_some()
                        || !rec.pending_card_resolutions.is_empty()
                })
            })
            .unwrap_or(false);
        if has_staged_card_resume
            && harness.can_run_turns()
            && lock(&harness.config).uses_live()
        {
            harness.schedule_staged_card_resolution_for(&router_id);
            return;
        }

        // Priority 1: durable FIFO user follow-ups strictly preempt work-event announcements.
        let next_followup: Option<PendingRouterFollowup> = {
            let engine = lock(&harness.engine).clone();
            engine.and_then(|eng| eng.peek_router_followup(&router_id))
        };
        if let Some(followup) = next_followup {
            let submission = parse_submission_u128(&followup.submission_id);
            let res = harness.submit_message_targeted(
                Some(&router_id),
                &followup.text,
                submission,
                None,
                followup.reply_to_object_id.as_deref(),
                Some(ResumedSubmission {
                    skip_contract_evolve: true,
                    skip_push_user_line: false,
                    bypass_busy_queue: true,
                    expected_pending_followup_id: Some(
                        followup.submission_id.clone(),
                    ),
                    structured_submission: followup.submission.clone(),
                    ..ResumedSubmission::default()
                }),
            );
            if let Err(err) = res {
                tracing::debug!(
                    target: "flowy.router",
                    router_id = %router_id,
                    submission_id = %followup.submission_id,
                    err,
                    "deferred durable router follow-up remained queued"
                );
                if err == super::RECEIPT_SUPERSEDED_ERR {
                    // The peeked follow-up was cancelled/pulled-back before
                    // dispatch acquired the lock; immediately flush any next
                    // queued follow-up or pending work-event announcement.
                    schedule_router_inbox_flush(&harness, &router_id);
                }
            }
            return;
        }

        // Priority 2: coalesced WorkEventBatch announcement (only when autonomous_drain is on).
        if !harness.state.autonomous_drain.load(Ordering::Acquire) {
            return;
        }
        let now = now_ms();
        let maybe_drained: Option<Vec<WorkEvent>> =
            lock(&harness.state.router_inboxes)
                .get_mut(&router_id)
                .and_then(|inbox| {
                    (!inbox.announcement_in_flight
                        && !inbox.events.is_empty()
                        && now >= inbox.retry_not_before_ms)
                        .then(|| {
                            inbox.announcement_in_flight = true;
                            inbox.retry_not_before_ms = 0;
                            let drained: Vec<WorkEvent> =
                                inbox.events.drain(..).collect();
                            inbox.in_flight.clone_from(&drained);
                            drained
                        })
                });
        let Some(mut drained) = maybe_drained else {
            schedule_goal_continuation(&harness, &router_id);
            return;
        };
        park_readonly_file_disambiguations(&harness, &router_id, &mut drained);
        let engine_opt = lock(&harness.engine).clone();
        let router_rec_opt =
            engine_opt.as_ref().and_then(|eng| eng.session(&router_id));
        if let Some(router) = router_rec_opt.as_ref() {
            // Never dispatch Router announcement/summary turns for committed
            // non-legacy results that lack a resolvable visible user origin.
            drained.retain(|ev| event_has_visible_origin(router, ev));
        }
        let works_snapshot = harness.child_works(&router_id);
        let all_settled_current_simple = !drained.is_empty()
            && !batch_needs_stage_synthesis(
                &works_snapshot,
                router_rec_opt.as_ref(),
                &drained,
            )
            && router_rec_opt.as_ref().is_some_and(|router| {
                drained.iter().all(|ev| {
                    let current_ver = works_snapshot
                        .iter()
                        .find(|w| w.work_id == ev.worker_id)
                        .and_then(|w| w.contract_revision);
                    let not_stale = ev.contract_revision.is_none_or(|ev_ver| {
                        current_ver.is_none_or(|cur| ev_ver >= cur)
                    });
                    not_stale
                        && ((ev.kind == WorkEventKind::Completed
                            && result_for_event(router, ev)
                                .is_some_and(|rec| !rec.is_error))
                            || (ev.kind == WorkEventKind::Failed
                                && result_for_event(router, ev).is_some_and(
                                    |rec| {
                                        is_host_closed_terminal_error(rec)
                                            && rec.delivered_to_chat
                                    },
                                )))
                })
            });
        if all_settled_current_simple {
            if let (Some(eng), Some(router)) =
                (engine_opt.as_ref(), router_rec_opt.as_ref())
            {
                let keys: Vec<String> = drained
                    .iter()
                    .filter_map(|ev| result_for_event(router, ev))
                    .filter(|rec| {
                        !rec.delivered_to_chat
                            && is_result_deliverable_to_chat(router, rec)
                    })
                    .map(|rec| rec.result_key.clone())
                    .collect();
                if !keys.is_empty() {
                    let _ = eng.mark_question_results_delivered(
                        &router_id, &keys, false, None,
                    );
                }
            }
            drained.clear();
            harness.state.stream_changed(&router_id);
        }
        if let Some(inbox) =
            lock(&harness.state.router_inboxes).get_mut(&router_id)
        {
            inbox.in_flight.clone_from(&drained);
            if drained.is_empty() {
                inbox.announcement_in_flight = false;
            }
        }
        if drained.is_empty() {
            schedule_router_inbox_flush(&harness, &router_id);
            return;
        }
        let batch_text =
            format_work_event_batch(&harness, &router_id, &drained);
        let mut bytes = [0_u8; 16];
        let submission = getrandom::fill(&mut bytes)
            .ok()
            .map(|()| u128::from_le_bytes(bytes));
        tracing::info!(
            target: "flowy.timeline",
            event = "work_event_batch_dispatched",
            root_session_id = %router_id,
            events = drained.len(),
            "dispatched WorkEventBatch announcement"
        );
        let res = harness.submit_message_targeted(
            Some(&router_id),
            &batch_text,
            submission,
            None,
            None,
            Some(ResumedSubmission {
                skip_contract_evolve: true,
                model_prompt_override: Some(batch_text.clone()),
                display_text_override: Some(String::new()),
                skip_push_user_line: true,
                prompt_source: MessageSource::SystemEvent {
                    event_kind: "work_event_batch".to_owned(),
                },
                is_router_announcement: true,
                bypass_busy_queue: true,
                ..ResumedSubmission::default()
            }),
        );
        if let Err(err) = res {
            let still_live = lock(&harness.state.live)
                .get(&router_id)
                .is_some_and(|s| s.role == SessionRole::Router);
            if still_live && err != "notice.agent_busy" {
                settle_announcement(&harness, &router_id, true, None);
            } else {
                let mut inboxes = lock(&harness.state.router_inboxes);
                if still_live {
                    let inbox = inboxes.entry(router_id).or_default();
                    inbox.announcement_in_flight = false;
                    inbox.in_flight.clear();
                    inbox.requeue(drained);
                } else {
                    inboxes.remove(&router_id);
                }
            }
        }
    });
}

pub(super) fn try_park_readonly_disambiguation_for_worker(
    engine: &Engine,
    state: &HostState,
    router_id: &str,
    worker_id: &str,
    submission_id: Option<&str>,
    result_key: Option<&str>,
) -> bool {
    let Some(router) = engine.session(router_id) else {
        return false;
    };
    let Some(worker) = engine.session(worker_id) else {
        return false;
    };
    if worker.access_mode != WorkAccessMode::ReadOnly
        || worker.target_candidates.is_empty()
    {
        return false;
    }
    let origin_id = submission_id
        .and_then(|sub| worker.submission_attributions.get(sub))
        .and_then(|entry| entry.origin_message_id.clone())
        .or_else(|| {
            let mut origins = worker
                .target_candidates
                .values()
                .filter_map(|candidate| candidate.origin_message_id.as_ref());
            let first = origins.next()?;
            origins.all(|origin| origin == first).then(|| first.clone())
        });
    if let Some(ref oid) = origin_id
        && (router.resolved_target_locks.contains_key(oid)
            || router.pending_cards.iter().any(|card| {
                router.card_origins.get(card.card_id()).map(String::as_str)
                    == Some(oid.as_str())
            }))
    {
        return false;
    }
    let Some(origin) = origin_id.as_deref() else {
        return false;
    };
    let Some(prompt_message) = router.messages.iter().find(|message| {
        is_visible_user_prompt(message)
            && (message.id == origin
                || router
                    .submission_attributions
                    .get(&message.id)
                    .and_then(|entry| entry.origin_message_id.as_deref())
                    == Some(origin))
    }) else {
        return false;
    };
    let prompt_text = prompt_message.text();
    if prompt_text.trim().is_empty()
        || !super::target_scope::prompt_has_edit_intent(&prompt_text)
    {
        return false;
    }
    let cands: Vec<_> = worker
        .target_candidates
        .values()
        .filter(|candidate| {
            candidate.origin_message_id.as_deref() == Some(origin)
        })
        .cloned()
        .collect();
    let Some((_basename, group)) =
        super::target_scope::find_ambiguous_candidate_group(
            &cands,
            Some(&prompt_text),
        )
    else {
        return false;
    };
    let _ = engine.record_target_candidates(router_id, group.clone());
    let now = now_ms();
    let card_id = format!("choice-{now}-{}", super::next_stamp());
    let options = group
        .iter()
        .map(|c| flowy_agent_core::DisambiguationOption {
            object_id: c.candidate_id.clone(),
            label: c.rel_path.clone(),
            anchor_summary: c.rel_path.clone(),
            extension: std::path::Path::new(&c.rel_path)
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_owned(),
        })
        .collect();
    let card = PendingCard::Disambiguation {
        card_id,
        created_at_ms: now,
        prompt: prompt_text,
        impact_boundary: "仅修改你选中的这 1 个文件，其他同名文件保持原样"
            .to_owned(),
        options,
        allow_multi: false,
        dispatch_receipt_id: None,
        submission: None,
    };
    if engine
        .park_pending_card_with_origin(router_id, card, None, origin_id)
        .is_err()
    {
        return false;
    }
    if let Some(key) = result_key
        && router.question_results.iter().any(|rec| {
            rec.result_key == key && is_result_deliverable_to_chat(&router, rec)
        })
    {
        let _ = engine.mark_question_results_delivered(
            router_id,
            &[key.to_owned()],
            false,
            None,
        );
    }
    if let Some(live) = lock(&state.live).get_mut(router_id) {
        live.status = super::TurnStatus::WaitingForUser;
        live.updated_at = now;
        let already_waiting = matches!(
            live.projection.lines.last(),
            Some(ChatLine::Status { text })
                if text == super::TurnStatus::WaitingForUser.key()
        );
        if !already_waiting {
            live.projection.lines.push(ChatLine::Status {
                text: super::TurnStatus::WaitingForUser.key().into(),
            });
        }
    }
    let _ = persist_index(state);
    state.push_update(super::AgentUpdate::Session {
        id: router_id.to_owned(),
    });
    state.push_update(super::AgentUpdate::Sessions);
    true
}

/// If a settled `ReadOnly` Worker discovered `>= 2` same-basename regular
/// workspace files for an originating user prompt expressing modification
/// intent, park a [`PendingCard::Disambiguation`] directly on the Router
/// anchored to `origin_message_id` (0 premature writes, skips unnecessary
/// `[WorkEventBatch]` LLM turn).
fn park_readonly_file_disambiguations(
    harness: &Arc<AgentRuntime>,
    router_id: &str,
    drained: &mut Vec<WorkEvent>,
) {
    let Some(engine) = lock(&harness.engine).clone() else {
        return;
    };
    drained.retain(|event| {
        if event.kind != WorkEventKind::Completed {
            return true;
        }
        if event.contract_revision.is_some_and(|ev_ver| {
            engine
                .current_task_version(&event.worker_id)
                .is_some_and(|cur| ev_ver < cur)
        }) {
            return true;
        }
        !try_park_readonly_disambiguation_for_worker(
            &engine,
            &harness.state,
            router_id,
            &event.worker_id,
            event.submission_id.as_deref(),
            event.result_key.as_deref(),
        )
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::handle::router::{ChildWorkState, ChildWorkSummary};
    use crate::projection::TurnStatus;
    use flowy_agent_core::{
        AutomationResultMetadata, AutomationRunOutcome, ContentBlock,
        SessionOrigin, WorkAccessMode,
    };

    fn stub_work(id: &str, state: ChildWorkState) -> ChildWorkSummary {
        ChildWorkSummary {
            work_id: id.into(),
            root_session_id: "router-1".into(),
            title: id.into(),
            access_mode: WorkAccessMode::ReadWrite,
            origin: SessionOrigin::Home,
            workspace_root: None,
            state,
            turn_status: TurnStatus::Idle,
            contract_revision: None,
            heartbeat: None,
            pending_cards: Vec::new(),
            delivered_artifact_ids: Vec::new(),
            verified_passed: false,
            missing_items: Vec::new(),
            objects: Vec::new(),
            last_stop_handoff: None,
            updated_at: 0,
        }
    }

    #[test]
    fn sibling_work_counts_detects_awaiting_approval_even_without_cards() {
        let works = vec![
            stub_work("w-run", ChildWorkState::Running),
            stub_work("w-queue", ChildWorkState::Queued),
            stub_work("w-retry", ChildWorkState::Retrying),
            stub_work("w-wait", ChildWorkState::AwaitingApproval),
            stub_work("w-done", ChildWorkState::Completed),
        ];
        assert_eq!(sibling_work_counts(&works), (3, 1));
    }

    #[test]
    fn is_visible_user_prompt_excludes_automation_results_and_reminders() {
        let user_msg = Message {
            id: "u1".into(),
            role: Role::User,
            content: vec![ContentBlock::text("hello")],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        };
        assert!(is_visible_user_prompt(&user_msg));

        let auto_msg = Message {
            id: "a1".into(),
            role: Role::User,
            content: vec![ContentBlock::text("auto body")],
            source: MessageSource::AutomationResult(Box::new(
                AutomationResultMetadata {
                    automation_id: "auto-1".into(),
                    run_id: "run-1".into(),
                    title: "Daily".into(),
                    outcome: AutomationRunOutcome::Succeeded,
                    started_at_ms: None,
                    duration_secs: None,
                    prompt: String::new(),
                    full_body: None,
                },
            )),
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        };
        assert!(!is_visible_user_prompt(&auto_msg));

        let reminder_msg = Message {
            id: "r1".into(),
            role: Role::User,
            content: vec![ContentBlock::text("standup")],
            source: MessageSource::Reminder {
                automation_id: "auto-2".into(),
                run_id: "run-2".into(),
                title: "Standup".into(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        };
        assert!(!is_visible_user_prompt(&reminder_msg));
    }
}
