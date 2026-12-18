//! Bounded per-Router Work event inbox, announcement backoff, and priority turn scheduler.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use flowy_agent_core::{
    Engine, MessageSource, OutboundContextScope, PendingRouterFollowup,
    SessionOrigin, SessionRecord, SessionRole,
};

use crate::handle::observer::persist_index;
use crate::handle::router::space_state;
use crate::handle::{
    AgentRuntime, ChatLine, HostState, Ordering, ResumedSubmission, lock,
    now_ms,
};

use super::batch_synthesis::{
    batch_needs_stage_synthesis, event_has_visible_origin,
    format_work_event_batch, is_host_closed_terminal_error, result_for_event,
};
use super::deliverable_verification::is_result_deliverable_to_chat;
use super::goal_continuation::{
    park_readonly_file_disambiguations, schedule_goal_continuation,
};
use super::result_settlement::{
    CommitResultInput, commit_worker_question_result,
    engine_last_error_is_deterministic, reconcile_successful_announcement,
    worker_failure_error_key,
};

/// Maximum coalesced terminal Worker events buffered per Router inbox.
const MAX_ROUTER_INBOX_EVENTS: usize = 32;

/// Maximum durable FIFO user follow-ups accepted while a Router is streaming.
pub(in crate::handle) const MAX_ROUTER_FOLLOWUPS: usize = 16;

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
pub(in crate::handle) enum WorkEventKind {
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
pub(in crate::handle) struct WorkEvent {
    pub(in crate::handle) worker_id: String,
    pub(in crate::handle) submission_id: Option<String>,
    pub(in crate::handle) contract_revision: Option<u32>,
    pub(in crate::handle) origin_message_id: Option<String>,
    pub(in crate::handle) result_key: Option<String>,
    pub(in crate::handle) kind: WorkEventKind,
    pub(in crate::handle) observed_at_ms: u64,
}

/// Per-Router bounded memory inbox for coalescing asynchronous Worker events.
///
/// Lock ordering: always a leaf lock under `HostState::router_inboxes`. Never
/// acquire `dispatch`, `engine`, `index_write`, or `live` while holding it.
#[derive(Default)]
pub(in crate::handle) struct RouterInbox {
    pub(in crate::handle) events: VecDeque<WorkEvent>,
    pub(in crate::handle) flush_scheduled: bool,
    pub(in crate::handle) announcement_in_flight: bool,
    /// The batch the in-flight announcement turn is reporting. Kept until the
    /// turn settles so a failed announcement can put it back.
    pub(in crate::handle) in_flight: Vec<WorkEvent>,
    /// Consecutive failed announcements of the current batch.
    pub(in crate::handle) failed_attempts: usize,
    /// No batch is announced before this epoch ms (retry backoff); `0` = none.
    pub(in crate::handle) retry_not_before_ms: u64,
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
pub(in crate::handle) fn push_work_event(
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

pub(in crate::handle) fn clear_announcement_in_flight(
    state: &HostState,
    router_id: &str,
) {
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
pub(in crate::handle) fn settle_announcement(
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
    let expected_epoch = harness.service_epoch();
    let weak = Arc::downgrade(harness);
    let router_id = router_id.to_owned();
    harness.runtime.spawn(async move {
        tokio::time::sleep(delay).await;
        if let Some(harness) = weak.upgrade()
            && harness.service_epoch() == expected_epoch
        {
            schedule_router_inbox_flush(&harness, &router_id);
        }
    });
}

fn post_announcement_fallback(
    harness: &Arc<AgentRuntime>,
    router_id: &str,
    batch: Vec<WorkEvent>,
) {
    let expected_epoch = harness.service_epoch();
    let weak = Arc::downgrade(harness);
    let router_id = router_id.to_owned();
    harness.runtime.spawn_blocking(move || {
        let Some(harness) = weak.upgrade() else {
            return;
        };
        if harness.service_epoch() != expected_epoch {
            return;
        }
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

fn parse_submission_u128(submission_id: &str) -> Option<u128> {
    let hex = submission_id.strip_prefix("submission-")?;
    u128::from_str_radix(hex, 16).ok()
}

/// Schedule an asynchronous flush for `router_id` enforcing strict priority:
/// 1. Never auto-run during shutdown, when Router is busy, or while Router is
///    parked in `WaitingForUser` awaiting a choice card.
/// 2. Durable FIFO `pending_router_followups` strictly preempts `WorkEventBatch`.
/// 3. Coalesced `WorkEventBatch` runs only when follow-ups are empty,
///    `autonomous_drain` is enabled, no announcement is already in flight,
///    and no retry backoff is pending.
pub(in crate::handle) fn schedule_router_inbox_flush(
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
    let expected_epoch = harness.service_epoch();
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
            || harness.service_epoch() != expected_epoch
            || !harness.can_run_turns()
            || !harness.is_session_route_allowed(&router_id)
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
            if let Ok(verified_scope) =
                crate::handle::sessions::verify_followup_turn_scope(&followup)
            {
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
                        turn_scope: Some(verified_scope),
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
                    if err == crate::handle::RECEIPT_SUPERSEDED_ERR {
                        // The peeked follow-up was cancelled/pulled-back before
                        // dispatch acquired the lock; immediately flush any next
                        // queued follow-up or pending work-event announcement.
                        schedule_router_inbox_flush(&harness, &router_id);
                        return;
                    }
                    if err == "project.folder_unavailable" {
                        harness.state.push_update(
                            crate::handle::AgentUpdate::Session {
                                id: router_id.clone(),
                            },
                        );
                        // Fall through to Priority 2 so running Workers'
                        // announcements are not blocked while awaiting reconfirm.
                    } else {
                        return;
                    }
                } else {
                    return;
                }
            } else {
                tracing::warn!(
                    target: "flowy.router",
                    event = "followup_scope_reconfirmation_required",
                    router_id = %router_id,
                    submission_id = %followup.submission_id,
                    "kept queued router follow-up pending explicit scope reconfirmation"
                );
                harness.state.push_update(
                    crate::handle::AgentUpdate::Session {
                        id: router_id.clone(),
                    },
                );
            }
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
        let mut batch_scope = OutboundContextScope::UnknownFailClosed;
        let mut batch_ws_root: Option<PathBuf> = None;
        if let Some(first) = drained.first() {
            let (first_scope, first_ws) = resolve_work_event_scope(
                engine_opt.as_deref(),
                router_rec_opt.as_ref(),
                first,
            );
            let first_worker_id = first.worker_id.clone();
            batch_scope = first_scope;
            batch_ws_root = first_ws;
            let mut same_scope = Vec::with_capacity(drained.len());
            let mut deferred_other_scope = Vec::new();
            for ev in drained {
                let (ev_scope, _) = resolve_work_event_scope(
                    engine_opt.as_deref(),
                    router_rec_opt.as_ref(),
                    &ev,
                );
                let matches_batch = match (&batch_scope, &ev_scope) {
                    (
                        OutboundContextScope::Scoped(a),
                        OutboundContextScope::Scoped(b),
                    ) => a == b,
                    (
                        OutboundContextScope::UnknownFailClosed,
                        OutboundContextScope::UnknownFailClosed,
                    ) => ev.worker_id == first_worker_id,
                    _ => false,
                };
                if matches_batch {
                    same_scope.push(ev);
                } else {
                    deferred_other_scope.push(ev);
                }
            }
            drained = same_scope;
            if !deferred_other_scope.is_empty()
                && let Some(inbox) =
                    lock(&harness.state.router_inboxes).get_mut(&router_id)
            {
                inbox.requeue(deferred_other_scope);
                inbox.in_flight.clone_from(&drained);
            }
        }
        let mut works_snapshot = harness.child_works(&router_id);
        works_snapshot
            .retain(|w| space_state::child_work_matches_scope(w, &batch_scope));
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
        let batch_text = format_work_event_batch(
            &harness,
            &router_id,
            &drained,
            &batch_scope,
        );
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
                context_scope_override: Some(batch_scope),
                turn_workspace_root_override: batch_ws_root,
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

fn resolve_work_event_scope(
    engine: Option<&Engine>,
    router: Option<&SessionRecord>,
    event: &WorkEvent,
) -> (OutboundContextScope, Option<PathBuf>) {
    if let Some(worker) = engine.and_then(|eng| eng.session(&event.worker_id)) {
        let ws_root = (worker.origin != SessionOrigin::Home)
            .then(|| worker.workspace.as_ref().map(|ws| ws.root.clone()))
            .flatten();
        let scope = space_state::outbound_scope_for_origin(
            &worker.origin,
            ws_root.as_deref(),
        );
        return (scope, ws_root);
    }
    if let Some(router) = router {
        let origin_id = event.origin_message_id.as_deref().or_else(|| {
            router
                .dispatch_requests
                .values()
                .find(|d| d.worker_id == event.worker_id)
                .and_then(|d| d.origin_message_id.as_deref())
        });
        if let Some(origin_id) =
            origin_id.map(str::trim).filter(|id| !id.is_empty())
        {
            let recorded = router
                .messages
                .iter()
                .find(|msg| msg.id == origin_id)
                .and_then(|msg| {
                    msg.turn_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|id| !id.is_empty())
                        .and_then(|tid| router.turn_context_scopes.get(tid))
                })
                .or_else(|| router.turn_context_scopes.get(origin_id))
                .map(String::as_str)
                .map(str::trim)
                .filter(|scope| !scope.is_empty());
            if let Some(key) = recorded {
                return (OutboundContextScope::Scoped(key.to_owned()), None);
            }
        }
    }
    (OutboundContextScope::UnknownFailClosed, None)
}
