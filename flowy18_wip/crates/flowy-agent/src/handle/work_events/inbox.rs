//! Bounded per-Router Work event inbox, announcement backoff, and priority turn scheduler.

use std::collections::{HashMap, VecDeque};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use flowy_agent_core::{
    Engine, MessageSource, OutboundContextScope, PendingRouterFollowup,
    QuestionResultRecord, SessionOrigin, SessionRecord, SessionRole, TurnScope,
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

#[cfg(not(test))]
const BUSY_BACKOFF_BASE: Duration = Duration::from_millis(100);
#[cfg(test)]
const BUSY_BACKOFF_BASE: Duration = Duration::from_millis(10);
#[cfg(not(test))]
const BUSY_BACKOFF_MAX: Duration = Duration::from_secs(5);
#[cfg(test)]
const BUSY_BACKOFF_MAX: Duration = Duration::from_millis(200);
#[cfg(not(test))]
const FALLBACK_BACKOFF_BASE: Duration = Duration::from_millis(250);
#[cfg(test)]
const FALLBACK_BACKOFF_BASE: Duration = Duration::from_millis(10);
#[cfg(not(test))]
const FALLBACK_BACKOFF_MAX: Duration = Duration::from_secs(5);
#[cfg(test)]
const FALLBACK_BACKOFF_MAX: Duration = Duration::from_millis(100);

fn bounded_backoff(base: Duration, max: Duration, attempt: usize) -> Duration {
    let shift = u32::try_from(attempt.min(16)).unwrap_or(0);
    base.checked_mul(1_u32 << shift).unwrap_or(max).min(max)
}

fn busy_backoff(attempt: usize) -> Duration {
    bounded_backoff(BUSY_BACKOFF_BASE, BUSY_BACKOFF_MAX, attempt)
}

fn fallback_backoff(attempt: usize) -> Duration {
    bounded_backoff(FALLBACK_BACKOFF_BASE, FALLBACK_BACKOFF_MAX, attempt)
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct EventKey {
    worker_id: String,
    result_key: Option<String>,
    submission_id: Option<String>,
}

impl EventKey {
    fn from_event(event: &WorkEvent) -> Self {
        Self {
            worker_id: event.worker_id.clone(),
            result_key: event.result_key.clone(),
            submission_id: event
                .result_key
                .is_none()
                .then(|| event.submission_id.clone())
                .flatten(),
        }
    }
}

/// Attribution frozen when the event enters the inbox. It never consults the
/// current Router window, a later worker mutation, or ambient process state.
#[derive(Clone, Debug, PartialEq, Eq)]
struct FrozenScope {
    outbound: OutboundContextScope,
    turn_scope: Option<TurnScope>,
}

impl FrozenScope {
    fn from_turn_scope(scope: Option<TurnScope>) -> Self {
        let Some(scope) = scope else {
            return Self {
                outbound: OutboundContextScope::UnknownFailClosed,
                turn_scope: None,
            };
        };
        let workspace_root = match scope.origin {
            SessionOrigin::Home => None,
            _ => scope.workspace.as_ref().map(|ws| ws.root.clone()),
        };
        let outbound = space_state::outbound_scope_for_origin(
            &scope.origin,
            workspace_root.as_deref(),
        );
        Self {
            outbound,
            turn_scope: Some(scope),
        }
    }
}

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
    /// The same scoped records that were rendered for this announcement.
    in_flight_evidence: Vec<QuestionResultRecord>,
    /// Consecutive failed announcements of the current batch.
    pub(in crate::handle) failed_attempts: usize,
    /// No batch is announced before this epoch ms (retry backoff); `0` = none.
    pub(in crate::handle) retry_not_before_ms: u64,
    /// Frozen scope per accepted event key. Entries stay owned by the inbox
    /// until the event is settled or superseded by a freshly scoped event.
    scopes: HashMap<EventKey, FrozenScope>,
    /// Bounded retry counter for a busy/waiting Router that is not an
    /// announcement failure and must not consume `failed_attempts`.
    busy_attempts: usize,
    /// Direct-post fallback keeps ownership of `in_flight` until it succeeds.
    fallback_attempts: usize,
    fallback_generation: u64,
}

impl RouterInbox {
    /// Puts `events` back at the front, skipping any that a newer event for
    /// the same `(worker_id, submission_id)` has replaced meanwhile.
    fn requeue(&mut self, events: Vec<WorkEvent>) {
        for event in events.into_iter().rev() {
            let superseded = self.events.iter().any(|item| {
                EventKey::from_event(item) == EventKey::from_event(&event)
            });
            if !superseded {
                self.events.push_front(event);
            }
        }
    }

    fn remove_scopes_for(&mut self, events: &[WorkEvent]) {
        for event in events {
            let key = EventKey::from_event(event);
            let still_queued = self.events.iter().any(|item| {
                EventKey::from_event(item) == EventKey::from_event(event)
            });
            if !still_queued {
                self.scopes.remove(&key);
            }
        }
    }
}

/// Record one Worker terminal/waiting event into its parent Router's inbox,
/// coalescing strictly by `(worker_id, submission_id)` so distinct revisions on
/// the same Worker never overwrite each other.
#[cfg(test)]
pub(in crate::handle) fn push_work_event(
    state: &HostState,
    router_id: &str,
    event: WorkEvent,
) {
    push_work_event_with_scope(state, router_id, event, None);
}

/// Captures the Worker's durable turn scope before enqueueing. The event keeps
/// this attribution even if the Worker is later removed or its Router window
/// switches to another project.
pub(in crate::handle) fn capture_worker_turn_scope(
    root: &Path,
    engine: &Engine,
    router_id: &str,
    worker_id: &str,
    submission_id: Option<&str>,
    origin_message_id: Option<&str>,
) -> Option<TurnScope> {
    let worker = engine.session(worker_id);
    if let Some(worker) = worker.as_ref() {
        let recorded = submission_id
            .and_then(|sub| worker.submission_scopes.get(sub))
            .or_else(|| {
                origin_message_id
                    .and_then(|id| worker.submission_scopes.get(id))
            });
        if let Some(scope) = recorded {
            return Some(scope.clone());
        }
        match &worker.origin {
            SessionOrigin::Home => return Some(TurnScope::home()),
            SessionOrigin::Project { project_id } => {
                if let Some(ws) = worker.workspace.as_ref() {
                    return Some(TurnScope::project(
                        project_id.clone(),
                        ws.root.clone(),
                    ));
                }
            }
            SessionOrigin::Unknown => {}
        }
    }
    let router = engine.session(router_id)?;
    let durable = space_state::lookup_turn_workspace_scope_with_record(
        root,
        &router,
        submission_id,
        origin_message_id,
    )?;
    match durable.origin {
        SessionOrigin::Home => Some(TurnScope::home()),
        SessionOrigin::Project { project_id } => Some(TurnScope::project(
            project_id,
            durable.workspace.map(|ws| ws.root)?,
        )),
        SessionOrigin::Unknown => None,
    }
}

pub(in crate::handle) fn push_worker_work_event(
    state: &HostState,
    router_id: &str,
    event: WorkEvent,
    engine: Option<&Engine>,
) {
    let scope = engine.and_then(|engine| {
        capture_worker_turn_scope(
            &state.root,
            engine,
            router_id,
            &event.worker_id,
            event.submission_id.as_deref(),
            event.origin_message_id.as_deref(),
        )
    });
    push_work_event_with_scope(
        state,
        router_id,
        event,
        scope.map(|scope| FrozenScope::from_turn_scope(Some(scope))),
    );
}

fn push_work_event_with_scope(
    state: &HostState,
    router_id: &str,
    event: WorkEvent,
    frozen_scope: Option<FrozenScope>,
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
    let key = EventKey::from_event(&event);
    if event.result_key.is_some()
        && event.submission_id.is_some()
        && inbox.scopes.get(&key) == frozen_scope.as_ref()
        && inbox.in_flight.iter().any(|sent| {
            sent.worker_id == event.worker_id
                && sent.submission_id == event.submission_id
                && sent.contract_revision == event.contract_revision
                && sent.origin_message_id == event.origin_message_id
                && sent.result_key == event.result_key
                && sent.kind == event.kind
        })
    {
        return;
    }
    if let Some(existing) = inbox
        .events
        .iter_mut()
        .find(|item| EventKey::from_event(item) == EventKey::from_event(&event))
    {
        *existing = event;
        // A worker revision update must not re-attribute an already accepted
        // event. Only a previously unscoped legacy event may be upgraded.
        if !inbox.scopes.contains_key(&key)
            && let Some(scope) = frozen_scope
        {
            inbox.scopes.insert(key, scope);
        }
    } else {
        if inbox.events.len() >= MAX_ROUTER_INBOX_EVENTS {
            tracing::warn!(
                target: "flowy.router",
                router_id = %router_id,
                soft_limit = MAX_ROUTER_INBOX_EVENTS,
                "router inbox exceeded soft capacity; preserving all accepted events"
            );
        }
        if let Some(scope) = frozen_scope {
            inbox.scopes.entry(key).or_insert(scope);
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
        let batch = std::mem::take(&mut inbox.in_flight);
        inbox.in_flight_evidence.clear();
        inbox.fallback_generation = inbox.fallback_generation.wrapping_add(1);
        inbox.announcement_in_flight = false;
        inbox.failed_attempts = 0;
        inbox.fallback_attempts = 0;
        inbox.retry_not_before_ms = 0;
        inbox.requeue(batch);
    }
    drop(inboxes);
}

enum Settled {
    Retry(Duration),
    GiveUp {
        batch: Vec<WorkEvent>,
        generation: u64,
    },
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
    // Engine is an outer lock; never inspect it while holding router_inboxes.
    let deterministic_offline =
        failed && engine_last_error_is_deterministic(harness, router_id);
    let settled = {
        let mut inboxes = lock(&harness.state.router_inboxes);
        let Some(inbox) = inboxes.get_mut(router_id) else {
            return;
        };
        let batch = std::mem::take(&mut inbox.in_flight);
        let evidence = std::mem::take(&mut inbox.in_flight_evidence);
        if !failed || batch.is_empty() {
            inbox.announcement_in_flight = false;
            inbox.failed_attempts = 0;
            inbox.fallback_attempts = 0;
            inbox.retry_not_before_ms = 0;
            inbox.remove_scopes_for(&batch);
            drop(inboxes);
            let engine = lock(&harness.engine).clone();
            if !batch.is_empty()
                && let Some(engine) = engine
                && batch.iter().all(|ev| {
                    crate::handle::router_tasks::settlement::current_update(
                        &harness.state,
                        &engine,
                        &ev.worker_id,
                        ev.submission_id.as_deref(),
                        ev.result_key.as_deref(),
                    )
                })
            {
                reconcile_successful_announcement(
                    harness,
                    &engine,
                    router_id,
                    &batch,
                    &evidence,
                    reply_submission,
                );
            }
            None
        } else if !deterministic_offline
            && let Some(delay) = ANNOUNCEMENT_RETRY_DELAYS
                .get(inbox.failed_attempts)
                .copied()
        {
            inbox.announcement_in_flight = false;
            inbox.failed_attempts += 1;
            let delay_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX);
            inbox.retry_not_before_ms = now_ms().saturating_add(delay_ms);
            inbox.requeue(batch);
            Some(Settled::Retry(delay))
        } else {
            // Keep the batch in `in_flight` and keep the inbox owned until
            // the direct-post fallback succeeds. A transient failure must not
            // clear this ownership and let another flush settle it twice.
            inbox.failed_attempts = 0;
            inbox.fallback_attempts = 0;
            inbox.retry_not_before_ms = 0;
            inbox.fallback_generation =
                inbox.fallback_generation.wrapping_add(1);
            let generation = inbox.fallback_generation;
            inbox.in_flight.clone_from(&batch);
            Some(Settled::GiveUp { batch, generation })
        }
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
        Some(Settled::GiveUp { batch, generation }) => {
            tracing::warn!(
                target: "flowy.router",
                router_id = %router_id,
                events = batch.len(),
                "work event announcement retries exhausted; posting results directly"
            );
            post_announcement_fallback(harness, router_id, batch, generation);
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
    generation: u64,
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
        let result = harness.post_work_results(&router_id, &batch);
        finish_announcement_fallback(&harness, &router_id, generation, result);
    });
}

fn finish_announcement_fallback(
    harness: &Arc<AgentRuntime>,
    router_id: &str,
    generation: u64,
    result: Result<(), &'static str>,
) {
    let next = {
        let mut inboxes = lock(&harness.state.router_inboxes);
        let Some(inbox) = inboxes.get_mut(router_id) else {
            return;
        };
        if !inbox.announcement_in_flight
            || inbox.fallback_generation != generation
        {
            return;
        }
        let outcome = match result {
            Ok(()) => {
                let batch = std::mem::take(&mut inbox.in_flight);
                inbox.announcement_in_flight = false;
                inbox.failed_attempts = 0;
                inbox.fallback_attempts = 0;
                inbox.busy_attempts = 0;
                inbox.retry_not_before_ms = 0;
                inbox.remove_scopes_for(&batch);
                Some(None)
            }
            Err(err) => {
                let attempt = inbox.fallback_attempts;
                inbox.fallback_attempts += 1;
                let delay = fallback_backoff(attempt);
                let delay_ms =
                    u64::try_from(delay.as_millis()).unwrap_or(u64::MAX);
                inbox.retry_not_before_ms = now_ms().saturating_add(delay_ms);
                tracing::warn!(
                    target: "flowy.router",
                    router_id = %router_id,
                    err,
                    attempt = inbox.fallback_attempts,
                    delay_ms,
                    "direct work-result fallback failed; retained inbox ownership for retry"
                );
                Some(Some(delay))
            }
        };
        drop(inboxes);
        outcome
    };
    match next {
        Some(None) => schedule_router_inbox_flush(harness, router_id),
        Some(Some(delay)) => {
            schedule_fallback_retry(harness, router_id, generation, delay);
        }
        None => {}
    }
}

fn schedule_fallback_retry(
    harness: &Arc<AgentRuntime>,
    router_id: &str,
    generation: u64,
    delay: Duration,
) {
    let expected_epoch = harness.service_epoch();
    let weak = Arc::downgrade(harness);
    let router_id = router_id.to_owned();
    harness.runtime.spawn(async move {
        tokio::time::sleep(delay).await;
        let Some(harness) = weak.upgrade() else {
            return;
        };
        if harness.service_epoch() != expected_epoch {
            return;
        }
        let batch = {
            let mut inboxes = lock(&harness.state.router_inboxes);
            let Some(inbox) = inboxes.get_mut(&router_id) else {
                return;
            };
            if !inbox.announcement_in_flight
                || inbox.fallback_generation != generation
                || inbox.fallback_attempts == 0
            {
                return;
            }
            let batch = inbox.in_flight.clone();
            drop(inboxes);
            batch
        };
        if batch.is_empty() {
            return;
        }
        post_announcement_fallback(&harness, &router_id, batch, generation);
    });
}

fn arm_busy_retry(harness: &Arc<AgentRuntime>, router_id: &str) {
    let delay = {
        let mut inboxes = lock(&harness.state.router_inboxes);
        let inbox = inboxes.entry(router_id.to_owned()).or_default();
        let attempt = inbox.busy_attempts;
        inbox.busy_attempts = inbox.busy_attempts.saturating_add(1);
        let delay = busy_backoff(attempt);
        drop(inboxes);
        delay
    };
    schedule_router_inbox_flush_after(harness, router_id, delay);
}

fn arm_retry_not_before(harness: &Arc<AgentRuntime>, router_id: &str) {
    let delay = {
        let inboxes = lock(&harness.state.router_inboxes);
        let Some(inbox) = inboxes.get(router_id) else {
            return;
        };
        let delay = inbox.retry_not_before_ms.saturating_sub(now_ms()).max(1);
        drop(inboxes);
        delay
    };
    schedule_router_inbox_flush_after(
        harness,
        router_id,
        Duration::from_millis(delay),
    );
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
        #[cfg(test)]
        {
            self.state.fallback_calls.fetch_add(1, Ordering::SeqCst);
            if self
                .state
                .fallback_failures_remaining
                .swap(0, Ordering::SeqCst)
                > 0
            {
                return Err("INJECTED_FALLBACK_FAILURE");
            }
        }
        let Some(engine) = lock(&self.engine).clone() else {
            return Err("ENGINE_UNAVAILABLE");
        };
        let works = self.child_works(router_id);
        let mut keys_to_mark = Vec::new();
        for event in batch {
            if !crate::handle::router_tasks::settlement::current_update(
                &self.state,
                &engine,
                &event.worker_id,
                event.submission_id.as_deref(),
                event.result_key.as_deref(),
            ) {
                continue;
            }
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
            if let Some(existing_key) = event.result_key.as_ref() {
                if engine
                    .with_session(router_id, |r| {
                        result_for_event(r, event).is_some_and(|item| {
                            is_result_deliverable_to_chat(r, item)
                        })
                    })
                    .unwrap_or(false)
                {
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
        || !harness.can_execute_router(router_id)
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
            arm_busy_retry(&harness, &router_id);
            return;
        }
        if let Some(inbox) =
            lock(&harness.state.router_inboxes).get_mut(&router_id)
        {
            inbox.busy_attempts = 0;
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
            arm_busy_retry(&harness, &router_id);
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
                    } else if err == "notice.agent_busy" {
                        arm_busy_retry(&harness, &router_id);
                        return;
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
            let retry_pending = lock(&harness.state.router_inboxes)
                .get(&router_id)
                .is_some_and(|inbox| {
                    !inbox.announcement_in_flight
                        && !inbox.events.is_empty()
                        && inbox.retry_not_before_ms > now_ms()
                });
            if retry_pending {
                arm_retry_not_before(&harness, &router_id);
                return;
            }
            schedule_goal_continuation(&harness, &router_id);
            return;
        };
        let frozen_scopes: HashMap<EventKey, FrozenScope> = {
            let inboxes = lock(&harness.state.router_inboxes);
            let Some(inbox) = inboxes.get(&router_id) else {
                return;
            };
            let scopes: HashMap<EventKey, FrozenScope> = drained
                .iter()
                .filter_map(|event| {
                    inbox
                        .scopes
                        .get(&EventKey::from_event(event))
                        .cloned()
                        .map(|scope| (EventKey::from_event(event), scope))
                })
                .collect();
            drop(inboxes);
            scopes
        };
        park_readonly_file_disambiguations(&harness, &router_id, &mut drained);
        let engine_opt = lock(&harness.engine).clone();
        let router_rec_opt =
            engine_opt.as_ref().and_then(|eng| eng.session(&router_id));
        let before_visibility = drained.clone();
        if let Some(router) = router_rec_opt.as_ref() {
            // Never dispatch Router announcement/summary turns for committed
            // non-legacy results that lack a resolvable visible user origin.
            drained.retain(|ev| {
                if let Some(engine)=engine_opt.as_ref()
                   && !crate::handle::router_tasks::settlement::current_update(&harness.state,engine,&ev.worker_id,ev.submission_id.as_deref(),ev.result_key.as_deref()){
                    return false
                }
                if ev.submission_id.is_none() && ev.result_key.is_some() {
                    if let Some(engine) = engine_opt.as_ref()
                        && let Some(scope) = frozen_scopes.get(&EventKey::from_event(ev))
                        && let Some(key) = stored_reply_for_display(router, ev, scope, engine)
                        && engine.mark_question_results_delivered(
                            &router_id, std::slice::from_ref(key), false, None,
                        ).is_ok()
                    {
                        harness.state.stream_changed(&router_id);
                    }
                    return false;
                }
                if !event_has_visible_origin(router, ev) {
                    return false;
                }
                let Some(record) = result_for_event(router, ev) else {
                    return true;
                };
                // Direct visibility alone does not mean synthesis succeeded.
                let group: Vec<_> = router.question_results.iter().filter(|r|
                    !r.legacy_fallback && r.origin_message_id == record.origin_message_id
                ).collect();
                crate::handle::chat_projection::valid_summary(&group).is_none()
            });
        }
        let invisible_consumed: Vec<WorkEvent> = before_visibility
            .into_iter()
            .filter(|old| {
                !drained.iter().any(|kept| {
                    EventKey::from_event(kept)==EventKey::from_event(old)
                })
            })
            .collect();
        if !invisible_consumed.is_empty()
            && let Some(inbox) =
                lock(&harness.state.router_inboxes).get_mut(&router_id)
        {
            inbox.remove_scopes_for(&invisible_consumed);
        }
        let mut batch_scope = OutboundContextScope::UnknownFailClosed;
        let mut batch_turn_scope: Option<TurnScope> = None;
        if let Some(first) = drained.first() {
            let first_frozen = resolve_frozen_event_scope(
                engine_opt.as_deref(),
                router_rec_opt.as_ref(),
                first,
                &frozen_scopes,
            );
            let first_worker_id = first.worker_id.clone();
            let first_origin = first.origin_message_id.clone();
            batch_scope = first_frozen.outbound;
            batch_turn_scope = first_frozen.turn_scope;
            let mut same_scope = Vec::with_capacity(drained.len());
            let mut deferred_other_scope = Vec::new();
            for ev in drained {
                let ev_frozen = resolve_frozen_event_scope(
                    engine_opt.as_deref(),
                    router_rec_opt.as_ref(),
                    &ev,
                    &frozen_scopes,
                );
                let matches_batch = match (&batch_scope, &ev_frozen.outbound) {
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
                // A single reply can be attributed to only one question.
                if matches_batch && ev.origin_message_id == first_origin {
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
        // Check the full original submission scope before including even
        // metadata in an outbound request. The group shares one origin.
        let scope_conflict = drained.first()
            .and_then(|ev| ev.origin_message_id.as_deref())
            .zip(router_rec_opt.as_ref())
            .is_some_and(|(id, router)| !super::result_settlement::recorded_scope_matches(router, id, &batch_scope));
        if !drained.is_empty()
            && (matches!(batch_scope, OutboundContextScope::UnknownFailClosed)
                || batch_turn_scope.is_none() || scope_conflict)
        {
            // An unattributed legacy/removed Worker has no model-visible
            // owner. Keep it out of every Router prompt and result evidence;
            // diagnose host-side and release inbox ownership for later scopes.
            {
                let mut inboxes = lock(&harness.state.router_inboxes);
                if let Some(inbox) = inboxes.get_mut(&router_id) {
                    inbox.announcement_in_flight = false;
                    inbox.in_flight.clear();
                    inbox.failed_attempts = 0;
                    inbox.fallback_attempts = 0;
                    inbox.retry_not_before_ms = 0;
                    inbox.remove_scopes_for(&drained);
                }
            }
            tracing::warn!(
                target: "flowy.router",
                router_id = %router_id,
                events = drained.len(),
                "refused to submit unattributed WorkEventBatch to the model"
            );
            schedule_router_inbox_flush(&harness, &router_id);
            return;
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
            let settled = std::mem::take(&mut drained);
            if let Some(inbox) =
                lock(&harness.state.router_inboxes).get_mut(&router_id)
            {
                inbox.remove_scopes_for(&settled);
            }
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
        let (batch_text, evidence) = format_work_event_batch(
            &harness,
            &router_id,
            &drained,
            &batch_scope,
        );
        if let Some(inbox) = lock(&harness.state.router_inboxes).get_mut(&router_id) {
            inbox.in_flight_evidence = evidence;
        }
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
                turn_scope: batch_turn_scope,
                ..ResumedSubmission::default()
            }),
        );
        if res.is_ok()
            && let Some(inbox) =
                lock(&harness.state.router_inboxes).get_mut(&router_id)
        {
            inbox.busy_attempts = 0;
        }
        if let Err(err) = res {
            let still_live = lock(&harness.state.live)
                .get(&router_id)
                .is_some_and(|s| s.role == SessionRole::Router);
            if still_live && err != "notice.agent_busy" {
                settle_announcement(&harness, &router_id, true, None);
            } else {
                {
                    let mut inboxes = lock(&harness.state.router_inboxes);
                    if still_live {
                        let inbox =
                            inboxes.entry(router_id.clone()).or_default();
                        inbox.announcement_in_flight = false;
                        inbox.in_flight.clear();
                        inbox.in_flight_evidence.clear();
                        inbox.requeue(drained);
                    } else {
                        inboxes.remove(&router_id);
                    }
                }
                if still_live && err == "notice.agent_busy" {
                    arm_busy_retry(&harness, &router_id);
                }
            }
        }
    });
}

// Older saved replies can have no submission on either side. Restore only
// their original visibility. They never qualify as evidence for synthesis.
fn stored_reply_for_display<'a>(
    router: &'a SessionRecord,
    event: &WorkEvent,
    scope: &FrozenScope,
    engine: &Engine,
) -> Option<&'a String> {
    let key = event.result_key.as_ref()?;
    let origin = event.origin_message_id.as_deref()?;
    if event.kind != WorkEventKind::Completed
        || event.submission_id.is_some()
        || !key.starts_with("sub:")
        || scope.turn_scope.is_none()
        || matches!(scope.outbound, OutboundContextScope::UnknownFailClosed)
        || !super::result_settlement::recorded_scope_matches(
            router,
            origin,
            &scope.outbound,
        )
    {
        return None;
    }
    let mut matches = router
        .question_results
        .iter()
        .filter(|r| &r.result_key == key);
    let saved = matches.next()?;
    (matches.next().is_none()
        && saved.worker_id == event.worker_id
        && saved.origin_message_id == event.origin_message_id
        && saved.contract_revision > 0
        && Some(saved.contract_revision) == event.contract_revision
        && saved.submission_id.is_none()
        && saved.attempt_id.is_none()
        && saved.receipt_id.is_none()
        && !saved.legacy_fallback
        && !saved.is_error
        && !saved.delivered_to_chat
        && !saved.delivered_via_router_message
        && is_result_deliverable_to_chat(router, saved)
        && engine.with_session(&event.worker_id, |worker| {
            let version = worker.current_task_version();
            worker.root_session_id.as_ref() == Some(&router.id)
                && (version == 0 || version == saved.contract_revision)
        }) == Some(true))
    .then_some(&saved.result_key)
}

fn resolve_frozen_event_scope(
    engine: Option<&Engine>,
    router: Option<&SessionRecord>,
    event: &WorkEvent,
    frozen: &HashMap<EventKey, FrozenScope>,
) -> FrozenScope {
    if let Some(scope) = frozen.get(&EventKey::from_event(event)) {
        return scope.clone();
    }
    legacy_resolve_work_event_scope(engine, router, event)
}

/// Compatibility path for synthetic events constructed without a captured
/// scope. Production producers always go through `push_worker_work_event`.
fn legacy_resolve_work_event_scope(
    engine: Option<&Engine>,
    router: Option<&SessionRecord>,
    event: &WorkEvent,
) -> FrozenScope {
    if let Some(worker) = engine.and_then(|eng| eng.session(&event.worker_id)) {
        let turn_scope = match &worker.origin {
            SessionOrigin::Home => Some(TurnScope::home()),
            SessionOrigin::Project { project_id } => {
                worker.workspace.as_ref().map(|ws| {
                    TurnScope::project(project_id.clone(), ws.root.clone())
                })
            }
            SessionOrigin::Unknown => None,
        };
        let frozen = FrozenScope::from_turn_scope(turn_scope);
        if !matches!(frozen.outbound, OutboundContextScope::UnknownFailClosed) {
            return frozen;
        }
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
                return FrozenScope {
                    outbound: OutboundContextScope::Scoped(key.to_owned()),
                    turn_scope: None,
                };
            }
        }
    }
    FrozenScope::from_turn_scope(None)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Instant;

    use super::*;
    use crate::{AgentHandle, LlmConfig};

    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

    fn temp_root(tag: &str) -> PathBuf {
        let seq = NEXT_TEMP.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir()
            .join(format!("flowy-inbox-{tag}-{}-{seq}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn event(worker_id: &str) -> WorkEvent {
        WorkEvent {
            worker_id: worker_id.to_owned(),
            submission_id: None,
            contract_revision: None,
            origin_message_id: None,
            result_key: None,
            kind: WorkEventKind::WaitingForUser,
            observed_at_ms: 1,
        }
    }

    #[test]
    fn accepted_events_preserve_capacity_and_frozen_scope_without_worker() {
        let root = temp_root("capacity");
        let state = HostState::new(root.clone(), None);
        let project = TurnScope::project(Some("alpha".into()), root.clone());
        let expected = space_state::outbound_scope_for_origin(
            &project.origin,
            Some(root.as_path()),
        );
        for index in 0..(MAX_ROUTER_INBOX_EVENTS + 8) {
            push_work_event_with_scope(
                &state,
                "router",
                event(&format!("w-{index}")),
                Some(FrozenScope::from_turn_scope(Some(project.clone()))),
            );
        }
        let inboxes = lock(&state.router_inboxes);
        let inbox = inboxes.get("router").unwrap();
        assert_eq!(inbox.events.len(), MAX_ROUTER_INBOX_EVENTS + 8);
        for item in &inbox.events {
            let resolved =
                resolve_frozen_event_scope(None, None, item, &inbox.scopes);
            assert_eq!(resolved.outbound, expected);
            assert_eq!(resolved.turn_scope.as_ref(), Some(&project));
        }
        drop(inboxes);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn clear_in_flight_requeues_ordered_batch_and_keeps_scope_ownership() {
        let root = temp_root("clear-inflight");
        let state = HostState::new(root.clone(), None);
        let scope = FrozenScope::from_turn_scope(Some(TurnScope::home()));
        for index in 0..3 {
            push_work_event_with_scope(
                &state,
                "router",
                event(&format!("w-{index}")),
                Some(scope.clone()),
            );
        }
        {
            let mut inboxes = lock(&state.router_inboxes);
            let inbox = inboxes.get_mut("router").unwrap();
            inbox.in_flight = inbox.events.drain(..).collect();
            inbox.announcement_in_flight = true;
            drop(inboxes);
        }
        clear_announcement_in_flight(&state, "router");
        let inboxes = lock(&state.router_inboxes);
        let inbox = inboxes.get("router").unwrap();
        assert_eq!(
            inbox
                .events
                .iter()
                .map(|item| item.worker_id.as_str())
                .collect::<Vec<_>>(),
            ["w-0", "w-1", "w-2"]
        );
        assert_eq!(inbox.in_flight.len(), 0);
        assert!(!inbox.announcement_in_flight);
        assert_eq!(inbox.scopes.len(), 3);
        drop(inboxes);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn fallback_failure_retains_ownership_and_retries_without_duplicate_post() {
        let root = temp_root("fallback-fault");
        let handle = AgentHandle::with_config(
            root.clone(),
            LlmConfig {
                api_key: None,
                base_url: String::new(),
                model: String::new(),
                provider: String::new(),
                ..LlmConfig::default()
            },
        );
        let harness = Arc::clone(&handle.inner);
        let router_id = handle.create_router_session().unwrap();
        let scope = FrozenScope::from_turn_scope(Some(TurnScope::home()));
        push_work_event_with_scope(
            &harness.state,
            &router_id,
            event("w-fallback"),
            Some(scope),
        );
        {
            let mut inboxes = lock(&harness.state.router_inboxes);
            let inbox = inboxes.get_mut(&router_id).unwrap();
            inbox.in_flight = inbox.events.drain(..).collect();
            inbox.announcement_in_flight = true;
            inbox.failed_attempts = ANNOUNCEMENT_RETRY_DELAYS.len();
            drop(inboxes);
        }
        harness
            .state
            .fallback_failures_remaining
            .store(1, Ordering::SeqCst);
        settle_announcement(&harness, &router_id, true, None);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let done = {
                let inboxes = lock(&harness.state.router_inboxes);
                inboxes.get(&router_id).is_none_or(|inbox| {
                    harness.state.fallback_calls.load(Ordering::SeqCst) >= 2
                        && !inbox.announcement_in_flight
                })
            };
            if done {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "fallback did not retry to completion"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(harness.state.fallback_calls.load(Ordering::SeqCst), 2);
        let inboxes = lock(&harness.state.router_inboxes);
        let inbox = inboxes.get(&router_id).unwrap();
        assert!(!inbox.announcement_in_flight);
        assert_eq!(inbox.in_flight.len(), 0);
        assert_eq!(inbox.events.len(), 0);
        assert_eq!(inbox.fallback_attempts, 0);
        assert!(inbox.fallback_generation >= 1);
        assert_eq!(inbox.scopes.len(), 0);
        drop(inboxes);
        drop(handle);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn busy_and_fallback_backoff_are_bounded() {
        let mut previous = Duration::ZERO;
        for attempt in 0..24 {
            let busy = busy_backoff(attempt);
            assert!(busy >= previous);
            assert!(busy <= BUSY_BACKOFF_MAX);
            previous = busy;
            let fallback = fallback_backoff(attempt);
            assert!(fallback <= FALLBACK_BACKOFF_MAX);
        }
        assert_eq!(busy_backoff(24), BUSY_BACKOFF_MAX);
        assert_eq!(fallback_backoff(24), FALLBACK_BACKOFF_MAX);
    }

    #[test]
    fn consumed_scope_cleanup_preserves_deferred_and_same_key_requeued_events()
    {
        let mut inbox = RouterInbox::default();
        let root = Path::new("C:/flowy-scope-cleanup-fixture");
        let scope_a = FrozenScope::from_turn_scope(Some(TurnScope::project(
            Some("alpha".into()),
            root.join("a"),
        )));
        let scope_b = FrozenScope::from_turn_scope(Some(TurnScope::project(
            Some("beta".into()),
            root.join("b"),
        )));
        let old_a = event("w-a");
        let b = event("w-b");
        inbox.events.push_back(old_a.clone());
        inbox.events.push_back(b.clone());
        inbox
            .scopes
            .insert(EventKey::from_event(&old_a), scope_a.clone());
        inbox
            .scopes
            .insert(EventKey::from_event(&b), scope_b.clone());
        let processing = inbox.events.pop_front().unwrap();
        // A newer event with the same key arrives while the old one is being
        // processed: it is queued but must keep the original frozen owner.
        let newer_a = WorkEvent {
            observed_at_ms: 2,
            ..old_a.clone()
        };
        inbox.events.push_back(newer_a.clone());
        let fallback_scope =
            FrozenScope::from_turn_scope(Some(TurnScope::home()));
        inbox
            .scopes
            .entry(EventKey::from_event(&newer_a))
            .or_insert(fallback_scope);
        inbox.remove_scopes_for(std::slice::from_ref(&processing));
        assert_eq!(
            inbox
                .scopes
                .get(&EventKey::from_event(&old_a))
                .unwrap()
                .outbound,
            scope_a.outbound
        );
        assert_eq!(
            inbox
                .scopes
                .get(&EventKey::from_event(&b))
                .unwrap()
                .outbound,
            scope_b.outbound
        );
        let remaining = inbox.events.drain(..).collect::<Vec<_>>();
        inbox.remove_scopes_for(&remaining);
        assert_eq!(inbox.scopes.len(), 0);
    }

    #[test]
    fn r10_route_replay_keeps_two_receipts_and_coalesces_the_same_receipt() {
        let mut inbox = RouterInbox::default();
        let first = WorkEvent {
            result_key: Some("receipt:one".into()),
            submission_id: None,
            ..event("worker")
        };
        let second = WorkEvent {
            result_key: Some("receipt:two".into()),
            ..first.clone()
        };
        let replay = WorkEvent {
            submission_id: Some("sub".into()),
            ..first.clone()
        };
        inbox.requeue(vec![first, second.clone()]);
        inbox.requeue(vec![replay]);
        assert_eq!(inbox.events.len(), 2);
        assert_eq!(inbox.events.back(), Some(&second));
    }

    #[test]
    fn real_flush_releases_scope_of_invisible_event_after_filtering() {
        let root = temp_root("invisible-scope-cleanup");
        let handle = AgentHandle::with_config(
            root.clone(),
            LlmConfig {
                api_key: None,
                base_url: String::new(),
                model: String::new(),
                provider: String::new(),
                ..LlmConfig::default()
            },
        );
        let harness = Arc::clone(&handle.inner);
        let router_id = handle.create_router_session().unwrap();
        harness.state.autonomous_drain.store(true, Ordering::SeqCst);
        push_work_event_with_scope(
            &harness.state,
            &router_id,
            event("w-invisible"),
            Some(FrozenScope::from_turn_scope(Some(TurnScope::home()))),
        );
        {
            let inboxes = lock(&harness.state.router_inboxes);
            let inbox = inboxes.get(&router_id).unwrap();
            assert_eq!(inbox.events.len(), 1, "event must actually be queued");
            assert_eq!(
                inbox.scopes.len(),
                1,
                "scope must be frozen at enqueue"
            );
            assert!(!inbox.announcement_in_flight);
            drop(inboxes);
        }
        schedule_router_inbox_flush(&harness, &router_id);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let consumed = {
                let inboxes = lock(&harness.state.router_inboxes);
                inboxes.get(&router_id).is_none_or(|inbox| {
                    inbox.events.is_empty()
                        && inbox.in_flight.is_empty()
                        && !inbox.announcement_in_flight
                })
            };
            if consumed {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "invisible event was not filtered by the real flush"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
        let inboxes = lock(&harness.state.router_inboxes);
        let inbox = inboxes.get(&router_id).unwrap();
        assert_eq!(inbox.events.len(), 0);
        assert_eq!(inbox.in_flight.len(), 0);
        assert_eq!(
            inbox.scopes.len(),
            0,
            "scope key with no queued or in-flight owner leaked"
        );
        drop(inboxes);
        drop(handle);
        let _ = std::fs::remove_dir_all(root);
    }
}

#[cfg(test)]
mod continuation_tests;
#[cfg(test)]
mod replay_tests;
