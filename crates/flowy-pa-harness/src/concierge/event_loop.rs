//! Per-session Main listen event loop backed by `TaskEventBatcher`.
//!
//! Uses `tokio::time::Instant` relative milliseconds and `tokio::select!` with
//! zero locks held across `.await` and no secondary scheduler.

use super::{
    Effects, Inner, Message, Turn, cards,
    events::{
        BatchId, RowOutcome, TaskChange, TaskEventBatcher, TaskEventRow,
        TaskVersion,
    },
    finish_report, report, respond,
};
use crate::{
    chat::{Store, dialogue::ApprovalNoticeOutcome},
    live,
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::mpsc::{UnboundedReceiver, error::TryRecvError},
    time::Instant,
};
use tokio_util::sync::CancellationToken;

const MAX_SLEEP_MS: u64 = 86_400_000;
const EXPIRED_RECHECK_MS: u64 = 1_000;

const STORE_RETRY_MS: u64 = 1_000;

#[derive(Clone, Debug)]
pub(super) struct BatchProgress {
    pub task_id: String,
    pub version: TaskVersion,
    pub changes: Vec<String>,
}

struct ReportTarget {
    task_id: String,
    version: TaskVersion,
}

struct ActiveReview {
    task_id: String,
    revision: u64,
    attempt: u64,
    stale: bool,
    carried_progress: Vec<BatchProgress>,
    cancel: CancellationToken,
    cancel_requested: bool,
    next_check_after_ms: u64,
    decision_outcome: Option<RowOutcome>,
    decision_preserves_progress: bool,
    exited: bool,
}

struct ActiveBatch {
    batch_id: BatchId,
    remaining_reports: VecDeque<ReportTarget>,
    current_report: Option<ActiveReview>,
    pending_progress: Vec<BatchProgress>,
}

#[derive(Clone)]
struct WaitNotice {
    version: TaskVersion,
    wait_id: String,
    approval: bool,
}

struct LoopState {
    origin: Instant,
    batcher: TaskEventBatcher,
    active_batch: Option<ActiveBatch>,
    progress_context: HashMap<String, BatchProgress>,
    waits: HashMap<String, WaitNotice>,
    store_retry_at_ms: Option<u64>,
}

impl LoopState {
    fn new() -> Self {
        Self {
            origin: Instant::now(),
            batcher: TaskEventBatcher::new(),
            active_batch: None,
            progress_context: HashMap::new(),
            waits: HashMap::new(),
            store_retry_at_ms: None,
        }
    }

    fn defer_store_retry(&mut self) {
        self.store_retry_at_ms =
            Some(self.now_ms().saturating_add(STORE_RETRY_MS));
    }

    fn clear_wait(&mut self, task_id: &str, version: TaskVersion) {
        if self
            .waits
            .get(task_id)
            .is_some_and(|w| w.version <= version)
        {
            self.waits.remove(task_id);
        }
    }

    fn clear_matching_wait(
        &mut self,
        task_id: &str,
        version: TaskVersion,
        wait_id: &str,
    ) {
        if self
            .waits
            .get(task_id)
            .is_some_and(|w| w.version == version && w.wait_id == wait_id)
        {
            self.waits.remove(task_id);
        }
    }

    fn finish_wait_row(
        &mut self,
        task_id: &str,
        version: TaskVersion,
        notice: Option<WaitNotice>,
        outcome: RowOutcome,
    ) {
        if outcome == RowOutcome::FailedNotApplied {
            if let Some(n) = notice
                && self
                    .waits
                    .get(task_id)
                    .is_none_or(|w| n.version >= w.version)
            {
                self.waits.insert(task_id.to_owned(), n);
            }
        } else if let Some(n) = notice {
            self.clear_matching_wait(task_id, version, &n.wait_id);
        }
    }

    fn now_ms(&self) -> u64 {
        u64::try_from(self.origin.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    fn record_main_progress(&mut self, item: BatchProgress) {
        if let Some(existing) = self.progress_context.get_mut(&item.task_id) {
            if item.version < existing.version {
                return;
            }
            if item.version > existing.version {
                existing.version = item.version;
                existing.changes = item.changes;
                return;
            }
            for change in item.changes {
                if !existing.changes.contains(&change) {
                    existing.changes.push(change);
                }
            }
            return;
        }
        self.progress_context.insert(item.task_id.clone(), item);
    }

    fn progress_snapshot(&self) -> Vec<BatchProgress> {
        let mut items: Vec<BatchProgress> =
            self.progress_context.values().cloned().collect();
        items.sort_by(|a, b| a.task_id.cmp(&b.task_id));
        items
    }

    fn prune_progress_context(&mut self, db: &Store) {
        self.progress_context.retain(|task_id, item| {
            is_live_progress_task(db, task_id, item.version)
        });
    }

    fn reset_eviction_recheck(&mut self) {
        if let Some(active) = self.active_batch.as_mut()
            && let Some(review) = active.current_report.as_mut()
        {
            review.next_check_after_ms = 0;
        }
    }
}

fn is_review_current(
    db: &Store,
    task_id: &str,
    revision: u64,
    attempt: u64,
) -> bool {
    db.task(task_id).is_ok_and(|current| {
        !current.archived
            && !current.is_application()
            && current.status == "pending_report"
            && current.revision == revision
            && current.review_attempt == attempt
    })
}

fn next_eviction_deadline_ms(state: &LoopState) -> Option<u64> {
    let active = state.active_batch.as_ref()?;
    let review = active.current_report.as_ref()?;
    if review.cancel_requested
        || review.exited
        || review.decision_outcome.is_some()
    {
        return None;
    }
    let queued_ms = state.batcher.next_queued_batch_ms();
    let remaining_ms = (!active.remaining_reports.is_empty())
        .then(|| state.batcher.min_next_batch_ms());
    let ready_ms = match (queued_ms, remaining_ms) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (Some(a), None) | (None, Some(a)) => Some(a),
        (None, None) => None,
    }?;
    Some(ready_ms.max(review.next_check_after_ms))
}

fn next_timer_ms(state: &LoopState) -> Option<u64> {
    if let Some(retry_ms) = state.store_retry_at_ms {
        return Some(retry_ms);
    }
    if state.active_batch.is_some() {
        next_eviction_deadline_ms(state)
    } else {
        state.batcher.next_deadline_ms()
    }
}

fn on_timer(inner: &Weak<Inner>, state: &mut LoopState) -> bool {
    state.store_retry_at_ms = None;
    if state.active_batch.is_some() {
        let no_review = state
            .active_batch
            .as_ref()
            .is_none_or(|b| b.current_report.is_none());
        if no_review {
            let now = state.now_ms();
            return advance_batch(inner, state, now);
        }
        let now = state.now_ms();
        maybe_cancel_expired_review_at(inner, state, now)
    } else {
        maybe_start_batch(inner, state)
    }
}

fn maybe_cancel_expired_review_at(
    inner: &Weak<Inner>,
    state: &mut LoopState,
    now: u64,
) -> bool {
    let Ok(host) = live(inner) else { return false };
    let now_ms = state.now_ms();
    let now = if now == 0 { now_ms } else { now };
    let Some(active) = state.active_batch.as_mut() else {
        return true;
    };
    let Some(review) = active.current_report.as_mut() else {
        return true;
    };
    if review.cancel_requested
        || review.exited
        || review.decision_outcome.is_some()
    {
        return true;
    }
    let (still_current, target_ready) = {
        let Ok(db) = host.store() else {
            review.next_check_after_ms = now.saturating_add(EXPIRED_RECHECK_MS);
            state.store_retry_at_ms = Some(now.saturating_add(STORE_RETRY_MS));
            return true;
        };
        let current = is_review_current(
            &db,
            &review.task_id,
            review.revision,
            review.attempt,
        );
        let ready = if current {
            false
        } else {
            let min_gap = state.batcher.min_next_batch_ms();
            let remaining_ready =
                !active.remaining_reports.is_empty() && now >= min_gap;
            let queued_user = db.queued_input().unwrap_or(false);
            let pending_ready =
                state.batcher.has_ready_pending(now, |task_id| {
                    queued_user
                        || db
                            .active
                            .get(task_id)
                            .is_some_and(|token| !token.is_cancelled())
                });
            remaining_ready || pending_ready
        };
        (current, ready)
    };
    if still_current || !target_ready {
        review.next_check_after_ms = now.saturating_add(EXPIRED_RECHECK_MS);
        return true;
    }
    review.cancel_requested = true;
    review.cancel.cancel();
    true
}

fn is_live_progress_task(
    db: &Store,
    task_id: &str,
    version: TaskVersion,
) -> bool {
    db.task(task_id).is_ok_and(|task| {
        !task.archived
            && !task.is_application()
            && task.revision == version.revision
            && task.review_attempt == version.review_attempt
            && matches!(
                task.status.as_str(),
                "running" | "queued" | "waiting" | "pending_report"
            )
    })
}

/// Re-read live DB identity/version/status and project progress entries as
/// untrusted data only. Never includes `private_note`, `report`, or `staged`.
pub(super) fn live_progress_entries(
    db: &Store,
    items: &[BatchProgress],
    exclude_task: Option<&str>,
    chat: &str,
) -> Vec<Value> {
    let mut entries = Vec::new();
    for item in items {
        if exclude_task == Some(item.task_id.as_str())
            || item.changes.is_empty()
        {
            continue;
        }
        let Ok(task) = db.task(&item.task_id) else {
            continue;
        };
        if task.archived
            || task.origin_chat.as_deref().unwrap_or("main") != chat
            || task.is_application()
            || task.revision != item.version.revision
            || task.review_attempt != item.version.review_attempt
            || !matches!(
                task.status.as_str(),
                "running" | "queued" | "waiting" | "pending_report"
            )
        {
            continue;
        }
        let mut entry = json!({
            "task": task.id,
            "title": task.title,
            "version": {
                "revision": item.version.revision,
                "review_attempt": item.version.review_attempt,
            },
            "status": task.status,
            "changes": item.changes,
            "delivered": false,
        });
        if task.scheduled_run().is_some_and(|run| {
            run.report == crate::chat::schedule::ReportPolicy::WhenItMatters
        }) {
            entry["report"] = json!(
                crate::chat::schedule::ReportPolicy::WhenItMatters.as_str()
            );
        }
        entries.push(entry);
    }
    entries
}

pub(super) async fn listen(
    inner: Weak<Inner>,
    mut rx: UnboundedReceiver<Turn>,
) {
    let mut state = LoopState::new();
    loop {
        let turn = match next_timer_ms(&state) {
            Some(target_ms) => {
                let wait_ms = target_ms.saturating_sub(state.now_ms());
                if wait_ms == 0 {
                    match rx.try_recv() {
                        Ok(turn) => Some(turn),
                        Err(TryRecvError::Empty) => {
                            if !on_timer(&inner, &mut state) {
                                return;
                            }
                            continue;
                        }
                        Err(TryRecvError::Disconnected) => break,
                    }
                } else {
                    let delay =
                        Duration::from_millis(wait_ms.min(MAX_SLEEP_MS));
                    tokio::select! {
                        biased;
                        maybe_turn = rx.recv() => maybe_turn,
                        () = tokio::time::sleep(delay) => {
                            if !on_timer(&inner, &mut state) {
                                return;
                            }
                            continue;
                        }
                    }
                }
            }
            None => rx.recv().await,
        };
        let Some(turn) = turn else {
            break;
        };
        match turn {
            Turn::Wake(key) => {
                let _ = super::recheck(&inner, &key).await;
                if let Ok(host) = crate::live(&inner)
                    && let Ok(mut db) = host.store()
                {
                    db.watches.finish(&key);
                }
            }
            Turn::User(message) => {
                if !handle_user(&inner, &mut state, *message).await {
                    return;
                }
            }
            Turn::Report {
                at,
                task,
                revision,
                attempt,
            } => {
                crate::wake::observe(
                    &inner,
                    "task.report",
                    &task,
                    revision,
                    attempt,
                    at,
                );
                let now = state.now_ms();
                state.batcher.push(
                    task,
                    TaskVersion::new(revision, attempt),
                    TaskChange::Report,
                    now,
                );
                state.reset_eviction_recheck();
            }
            Turn::Progress {
                at,
                task,
                revision,
                attempt,
                text,
            } => {
                crate::wake::observe(
                    &inner,
                    "task.progress",
                    &task,
                    revision,
                    attempt,
                    at,
                );
                let now = state.now_ms();
                state.batcher.push(
                    task,
                    TaskVersion::new(revision, attempt),
                    TaskChange::Progress(text),
                    now,
                );
                state.reset_eviction_recheck();
            }
            Turn::Archived { task } => {
                let now = state.now_ms();
                state.batcher.silence([task.as_str()], now);
                state.waits.remove(&task);
            }
            Turn::Waiting {
                at,
                task,
                revision,
                attempt,
                wait_id,
                approval,
            } => {
                crate::wake::observe(
                    &inner,
                    "task.waiting",
                    &task,
                    revision,
                    attempt,
                    at,
                );
                let now = state.now_ms();
                let version = TaskVersion::new(revision, attempt);
                let change = if approval {
                    TaskChange::WaitingApproval
                } else {
                    TaskChange::WaitingQuestion
                };
                state.batcher.push(task.clone(), version, change, now);
                if state.waits.get(&task).is_none_or(|w| version >= w.version) {
                    state.waits.insert(
                        task,
                        WaitNotice {
                            version,
                            wait_id,
                            approval,
                        },
                    );
                }
                state.reset_eviction_recheck();
            }
            Turn::Decision {
                batch_id,
                task,
                revision,
                attempt,
                action,
                args,
            } => {
                if !handle_decision(
                    &inner,
                    &mut state,
                    batch_id,
                    (task, revision, attempt),
                    action,
                    args,
                ) {
                    return;
                }
            }
            Turn::ReviewExited {
                batch_id,
                task,
                revision,
                attempt,
            } => {
                if !handle_review_exited(
                    &inner,
                    &mut state,
                    batch_id,
                    (task, revision, attempt),
                ) {
                    return;
                }
            }
        }
    }
}

fn handle_approval_wait_row(
    host: &Inner,
    row: &TaskEventRow,
    wait_id: &str,
) -> RowOutcome {
    // Approvals are handled only in the original task; Main gets a safe hint.
    // Never holds the Store lock while `notify_approval_wait` checks grants.
    use ApprovalNoticeOutcome as Out;
    match Store::notify_approval_wait(
        host,
        &row.task_id,
        row.version.revision,
        row.version.review_attempt,
        wait_id,
    ) {
        Out::Notified => RowOutcome::Succeeded,
        Out::Ineligible => RowOutcome::Stopped,
        Out::NotApplied => RowOutcome::FailedNotApplied,
        Out::Unconfirmed => RowOutcome::UncertainOutbound,
    }
}

fn handle_wait_row(
    db: &mut Store,
    waits: &HashMap<String, WaitNotice>,
    row: &TaskEventRow,
) -> RowOutcome {
    let Some(w) = waits
        .get(&row.task_id)
        .filter(|w| w.version == row.version && !w.approval)
    else {
        return RowOutcome::Stopped;
    };
    let Ok(task) = db.task(&row.task_id) else {
        return RowOutcome::Stopped;
    };
    if task.status == "unknown" {
        return RowOutcome::UncertainOutbound;
    }
    let valid = !task.archived
        && !task.is_application()
        && task.is_origin_here()
        && db.is_main_owned(&task).unwrap_or(false)
        && task.status == "waiting"
        && task.revision == row.version.revision
        && task.review_attempt == row.version.review_attempt
        && task.active_put_off().is_none()
        && task.private_action.is_none()
        && task
            .forwardable_wait()
            .is_some_and(|fw| fw.wait_id == w.wait_id);
    if !valid {
        return RowOutcome::Stopped;
    }
    match cards::auto_forward(db, &task, &w.wait_id) {
        Ok(Some(())) => RowOutcome::Succeeded,
        Ok(None) => RowOutcome::Stopped,
        // Generic card_forward errors can include an unconfirmed commit.
        Err(_) => RowOutcome::UncertainOutbound,
    }
}

fn maybe_start_batch(inner: &Weak<Inner>, state: &mut LoopState) -> bool {
    if state.active_batch.is_some() {
        return true;
    }
    let Ok(host) = live(inner) else { return false };
    let now = state.now_ms();
    let snapshot = {
        let Ok(db) = host.store() else {
            state.defer_store_retry();
            return true;
        };
        let queued_user = db.queued_input().unwrap_or(false);
        state.batcher.try_take(now, |task_id| {
            queued_user
                || db
                    .active
                    .get(task_id)
                    .is_some_and(|token| !token.is_cancelled())
        })
    };
    let Some(snapshot) = snapshot else {
        return true;
    };

    let mut immediate_settlements = Vec::new();
    let mut report_targets = VecDeque::new();
    let mut progress_items = Vec::new();
    let mut approval_waits = Vec::new();

    {
        let Ok(mut db) = host.store() else {
            for row in snapshot.rows {
                let _ = state.batcher.settle(
                    snapshot.batch_id,
                    &row.task_id,
                    RowOutcome::NotStarted,
                    now,
                );
            }
            state.defer_store_retry();
            return true;
        };
        for row in snapshot.rows {
            let has_report = row
                .changes
                .iter()
                .any(|change| matches!(change, TaskChange::Report));
            let want_approval = row
                .changes
                .iter()
                .any(|change| matches!(change, TaskChange::WaitingApproval));
            let has_wait = want_approval
                || row.changes.iter().any(|change| {
                    matches!(change, TaskChange::WaitingQuestion)
                });
            let Ok(task) = db.task(&row.task_id) else {
                state.clear_wait(&row.task_id, row.version);
                immediate_settlements.push((row.task_id, RowOutcome::Stopped));
                continue;
            };
            if task.archived {
                state.batcher.silence([row.task_id.as_str()], now);
            }
            if task.archived || task.is_application() {
                state.clear_wait(&row.task_id, row.version);
                immediate_settlements.push((row.task_id, RowOutcome::Stopped));
                continue;
            }
            if task.status == "unknown" {
                state.clear_wait(&row.task_id, row.version);
                immediate_settlements
                    .push((row.task_id, RowOutcome::UncertainOutbound));
                continue;
            }
            if has_report {
                state.clear_wait(&row.task_id, row.version);
                if task.status == "pending_report"
                    && task.revision == row.version.revision
                    && task.review_attempt == row.version.review_attempt
                {
                    report_targets.push_back(ReportTarget {
                        task_id: row.task_id,
                        version: row.version,
                    });
                } else {
                    immediate_settlements
                        .push((row.task_id, RowOutcome::Stopped));
                }
                continue;
            }
            let changes: Vec<String> = row
                .changes
                .iter()
                .filter_map(|change| match change {
                    TaskChange::Progress(text) => Some(text.clone()),
                    _ => None,
                })
                .collect();
            if has_wait {
                if want_approval {
                    // Defer past the Store lock: approval hint checks call the
                    // external read-only authorization callback. Keep identity
                    // in `state.waits` until outcome is known.
                    let notice = state
                        .waits
                        .get(&row.task_id)
                        .filter(|w| w.version == row.version && w.approval)
                        .cloned();
                    let wait_id = notice.as_ref().map(|w| w.wait_id.clone());
                    approval_waits.push((row, notice, wait_id, changes));
                    continue;
                }
                let notice = state
                    .waits
                    .get(&row.task_id)
                    .filter(|w| w.version == row.version && !w.approval)
                    .cloned();
                let outcome = handle_wait_row(&mut db, &state.waits, &row);
                state.finish_wait_row(
                    &row.task_id,
                    row.version,
                    notice,
                    outcome,
                );
                if matches!(
                    outcome,
                    RowOutcome::FailedNotApplied
                        | RowOutcome::UncertainOutbound
                ) {
                    immediate_settlements.push((row.task_id, outcome));
                    continue;
                }
                if changes.is_empty() {
                    immediate_settlements
                        .push((row.task_id, RowOutcome::Succeeded));
                    continue;
                }
            }
            if !changes.is_empty()
                && task.revision == row.version.revision
                && task.review_attempt == row.version.review_attempt
                && matches!(
                    task.status.as_str(),
                    "running" | "queued" | "waiting" | "pending_report"
                )
            {
                progress_items.push(BatchProgress {
                    task_id: row.task_id,
                    version: row.version,
                    changes,
                });
            } else {
                immediate_settlements.push((row.task_id, RowOutcome::Stopped));
            }
        }
        state.waits.retain(|id, w| {
            db.task(id).is_ok_and(|t| {
                !t.archived
                    && t.status == "waiting"
                    && t.revision == w.version.revision
                    && t.review_attempt == w.version.review_attempt
            })
        });
    }

    for (row, notice, wait_id, changes) in approval_waits {
        let outcome = match wait_id {
            Some(wait_id) => handle_approval_wait_row(&host, &row, &wait_id),
            None => RowOutcome::Stopped,
        };
        state.finish_wait_row(&row.task_id, row.version, notice, outcome);
        if matches!(
            outcome,
            RowOutcome::FailedNotApplied | RowOutcome::UncertainOutbound
        ) {
            immediate_settlements.push((row.task_id, outcome));
            continue;
        }
        if changes.is_empty() {
            immediate_settlements.push((row.task_id, RowOutcome::Succeeded));
            continue;
        }
        let current =
            host.store().ok().and_then(|db| db.task(&row.task_id).ok());
        if current.is_some_and(|task| {
            task.revision == row.version.revision
                && task.review_attempt == row.version.review_attempt
                && matches!(
                    task.status.as_str(),
                    "running" | "queued" | "waiting" | "pending_report"
                )
        }) {
            progress_items.push(BatchProgress {
                task_id: row.task_id,
                version: row.version,
                changes,
            });
        } else {
            immediate_settlements.push((row.task_id, RowOutcome::Stopped));
        }
    }

    for (task_id, outcome) in immediate_settlements {
        let _ = state
            .batcher
            .settle(snapshot.batch_id, &task_id, outcome, now);
    }

    if report_targets.is_empty() {
        // Standalone progress without a final report enters Main-visible
        // progress context only — never triggers an unauthorized model call
        // or fabricates a public delivery.
        for item in progress_items {
            let task_id = item.task_id.clone();
            state.record_main_progress(item);
            let _ = state.batcher.settle(
                snapshot.batch_id,
                &task_id,
                RowOutcome::Succeeded,
                now,
            );
        }
        return true;
    }

    state.active_batch = Some(ActiveBatch {
        batch_id: snapshot.batch_id,
        remaining_reports: report_targets,
        current_report: None,
        pending_progress: progress_items,
    });
    advance_batch(inner, state, now)
}

fn advance_batch(inner: &Weak<Inner>, state: &mut LoopState, now: u64) -> bool {
    let Ok(host) = live(inner) else { return false };
    loop {
        let Some(active) = state.active_batch.as_mut() else {
            return true;
        };
        if active.current_report.is_some() {
            return true;
        }
        let batch_id = active.batch_id;
        let Some(target) = active.remaining_reports.pop_front() else {
            let leftover = std::mem::take(&mut active.pending_progress);
            for item in leftover {
                let task_id = item.task_id.clone();
                state.record_main_progress(item);
                let _ = state.batcher.settle(
                    batch_id,
                    &task_id,
                    RowOutcome::Succeeded,
                    now,
                );
            }
            state.active_batch = None;
            return true;
        };

        let (eligible, invalid_outcome, live_progress, stale_progress_ids) = {
            let Ok(db) = host.store() else {
                state.defer_store_retry();
                return true;
            };
            match db.task(&target.task_id) {
                Ok(task)
                    if !task.archived
                        && !task.is_application()
                        && task.status == "pending_report"
                        && task.revision == target.version.revision
                        && task.review_attempt
                            == target.version.review_attempt =>
                {
                    let raw = std::mem::take(&mut active.pending_progress);
                    let mut live_items = Vec::new();
                    let mut stale_ids = Vec::new();
                    for item in raw {
                        if item.task_id != target.task_id
                            && is_live_progress_task(
                                &db,
                                &item.task_id,
                                item.version,
                            )
                        {
                            live_items.push(item);
                        } else {
                            stale_ids.push(item.task_id);
                        }
                    }
                    (true, RowOutcome::Stopped, live_items, stale_ids)
                }
                Ok(task) if task.status == "unknown" => {
                    (false, RowOutcome::UncertainOutbound, vec![], vec![])
                }
                _ => (false, RowOutcome::Stopped, vec![], vec![]),
            }
        };

        for stale_id in stale_progress_ids {
            let _ = state.batcher.settle(
                batch_id,
                &stale_id,
                RowOutcome::Stopped,
                now,
            );
        }

        if !eligible {
            let completed = state.batcher.settle(
                batch_id,
                &target.task_id,
                invalid_outcome,
                now,
            );
            if completed {
                state.active_batch = None;
                return true;
            }
            continue;
        }

        let review_cancel = host.cancel.child_token();
        active.current_report = Some(ActiveReview {
            task_id: target.task_id.clone(),
            revision: target.version.revision,
            attempt: target.version.review_attempt,
            stale: false,
            carried_progress: live_progress.clone(),
            cancel: review_cancel.clone(),
            cancel_requested: false,
            next_check_after_ms: 0,
            decision_outcome: None,
            decision_preserves_progress: false,
            exited: false,
        });

        let weak = inner.clone();
        let task_id = target.task_id;
        let revision = target.version.revision;
        let attempt = target.version.review_attempt;
        tokio::spawn(async move {
            let decided = Arc::new(AtomicBool::new(false));
            let mut exit = ReviewExitGuard {
                weak: weak.clone(),
                batch_id,
                task_id: task_id.clone(),
                revision,
                attempt,
                decided: decided.clone(),
                cancel: review_cancel.clone(),
                fallback_action: "interrupted",
            };
            let result = report(
                &weak,
                batch_id,
                (&task_id, revision, attempt),
                live_progress,
                &decided,
                review_cancel,
            )
            .await;
            if result.is_ok() {
                exit.fallback_action = "unreported";
            }
        });
        return true;
    }
}

struct ReviewExitGuard {
    weak: Weak<Inner>,
    batch_id: BatchId,
    task_id: String,
    revision: u64,
    attempt: u64,
    decided: Arc<AtomicBool>,
    cancel: CancellationToken,
    fallback_action: &'static str,
}

impl Drop for ReviewExitGuard {
    fn drop(&mut self) {
        let Ok(host) = live(&self.weak) else {
            return;
        };
        if !self.decided.load(Ordering::Acquire) {
            let action = if self.cancel.is_cancelled() {
                "cancelled"
            } else {
                self.fallback_action
            };
            let _ = host.incoming.send(Turn::Decision {
                batch_id: self.batch_id,
                task: self.task_id.clone(),
                revision: self.revision,
                attempt: self.attempt,
                action,
                args: Value::Null,
            });
        }
        let _ = host.incoming.send(Turn::ReviewExited {
            batch_id: self.batch_id,
            task: self.task_id.clone(),
            revision: self.revision,
            attempt: self.attempt,
        });
    }
}

fn finalize_review(
    inner: &Weak<Inner>,
    state: &mut LoopState,
    batch_id: BatchId,
    review: ActiveReview,
    now: u64,
) -> bool {
    let outcome = review
        .decision_outcome
        .expect("finalize_review requires a settled decision");
    let mut batch_done =
        state
            .batcher
            .settle(batch_id, &review.task_id, outcome, now);
    for item in review.carried_progress {
        let pid = item.task_id.clone();
        if review.decision_preserves_progress {
            state.record_main_progress(item);
        }
        if state
            .batcher
            .settle(batch_id, &pid, RowOutcome::Succeeded, now)
        {
            batch_done = true;
        }
    }
    if batch_done {
        state.active_batch = None;
        return true;
    }
    advance_batch(inner, state, now)
}

fn finish_or_wait_exit(
    inner: &Weak<Inner>,
    state: &mut LoopState,
    batch_id: BatchId,
    review: ActiveReview,
    now: u64,
) -> bool {
    if review.exited {
        return finalize_review(inner, state, batch_id, review, now);
    }
    if let Some(active) = state.active_batch.as_mut() {
        active.current_report = Some(review);
    }
    true
}

fn handle_review_exited(
    inner: &Weak<Inner>,
    state: &mut LoopState,
    batch_id: BatchId,
    target: (String, u64, u64),
) -> bool {
    let now = state.now_ms();
    handle_review_exited_at(inner, state, batch_id, target, now)
}

fn handle_review_exited_at(
    inner: &Weak<Inner>,
    state: &mut LoopState,
    batch_id: BatchId,
    target: (String, u64, u64),
    now: u64,
) -> bool {
    let (task, revision, attempt) = target;
    if live(inner).is_err() {
        return false;
    }
    let mut review = {
        let Some(active) = state.active_batch.as_mut() else {
            return true;
        };
        if active.batch_id != batch_id {
            return true;
        }
        let matches_current = active.current_report.as_ref().is_some_and(|r| {
            r.task_id == task && r.revision == revision && r.attempt == attempt
        });
        if !matches_current {
            return true;
        }
        active.current_report.take().unwrap()
    };
    review.exited = true;
    if review.decision_outcome.is_some() {
        return finalize_review(inner, state, batch_id, review, now);
    }
    if let Some(active) = state.active_batch.as_mut() {
        active.current_report = Some(review);
    }
    true
}

fn handle_decision(
    inner: &Weak<Inner>,
    state: &mut LoopState,
    batch_id: BatchId,
    target: (String, u64, u64),
    action: &'static str,
    args: Value,
) -> bool {
    let now = state.now_ms();
    handle_decision_at(inner, state, batch_id, target, action, args, now)
}

fn handle_decision_at(
    inner: &Weak<Inner>,
    state: &mut LoopState,
    batch_id: BatchId,
    target: (String, u64, u64),
    action: &'static str,
    args: Value,
    now: u64,
) -> bool {
    let (task, revision, attempt) = target;
    let Ok(host) = live(inner) else { return false };
    let mut review = {
        let Some(active) = state.active_batch.as_mut() else {
            return true;
        };
        if active.batch_id != batch_id {
            return true;
        }
        let matches_current = active.current_report.as_ref().is_some_and(|r| {
            r.decision_outcome.is_none()
                && r.task_id == task
                && r.revision == revision
                && r.attempt == attempt
        });
        if !matches_current {
            return true;
        }
        active.current_report.take().unwrap()
    };

    // Only the main FIFO starts another review of the same bytes.
    // Reject stale failures as well as stale public replies, while still
    // settling the batch so subsequent versions/events are never blocked.
    let db_task = host.store().and_then(|db| db.task(&task));
    let still_current = db_task.as_ref().is_ok_and(|current| {
        !current.archived
            && !current.is_application()
            && current.status == "pending_report"
            && current.revision == revision
            && current.review_attempt == attempt
    });
    if !still_current {
        review.decision_outcome =
            Some(if db_task.is_ok_and(|t| t.status == "unknown") {
                RowOutcome::UncertainOutbound
            } else {
                RowOutcome::Stopped
            });
        review.decision_preserves_progress = true;
        return finish_or_wait_exit(inner, state, batch_id, review, now);
    }

    if action == "cancelled" {
        review.decision_outcome = Some(RowOutcome::Stopped);
        review.decision_preserves_progress = true;
        return finish_or_wait_exit(inner, state, batch_id, review, now);
    }

    if review.stale
        && host
            .store()
            .and_then(|db| db.queued_input())
            .unwrap_or(false)
    {
        if let Some(active) = state.active_batch.as_mut() {
            active.current_report = Some(review);
        }
        let _ = host.incoming.send(Turn::Decision {
            batch_id,
            task,
            revision,
            attempt,
            action,
            args,
        });
        return true;
    }

    if review.stale && matches!(action, "say" | "chat_send" | "silence") {
        // A public response is not proof of a particular task effect.
        // Reconsider the result via Superseded re-check, never rerun Work.
        review.decision_outcome = Some(RowOutcome::Superseded);
        review.decision_preserves_progress = true;
        return finish_or_wait_exit(inner, state, batch_id, review, now);
    }

    let result = match action {
        "unreported" => Ok(Some(())),
        "interrupted" => Err("review interrupted".into()),
        _ => finish_report(
            &host,
            batch_id,
            (&task, revision, attempt),
            action,
            &args,
        ),
    };
    if matches!(result, Ok(None)) {
        // Still ours until it commits or a subsequent turn invalidates it.
        review.stale = false;
        if let Some(active) = state.active_batch.as_mut() {
            active.current_report = Some(review);
        }
        return true;
    }

    let row_outcome = if result.is_ok() && action != "unreported" {
        RowOutcome::Succeeded
    } else {
        if let Ok(db) = host.store()
            && let Ok(mut current) = db.task(&task)
            && !current.archived
            && current.status == "pending_report"
            && current.revision == revision
            && current.review_attempt == attempt
        {
            current.status = if result.is_err() {
                "interrupted"
            } else {
                "unreported"
            }
            .into();
            let _ = db.save(&current);
        }
        if result.is_err() {
            RowOutcome::UncertainOutbound
        } else {
            RowOutcome::Succeeded
        }
    };

    review.decision_outcome = Some(row_outcome);
    review.decision_preserves_progress =
        !matches!(row_outcome, RowOutcome::Succeeded);
    finish_or_wait_exit(inner, state, batch_id, review, now)
}

async fn handle_user(
    inner: &Weak<Inner>,
    state: &mut LoopState,
    mut message: Message,
) -> bool {
    let effects = Arc::new(Effects::default());
    let progress_notes = state.progress_snapshot();
    let result = respond(inner, &mut message, &effects, &progress_notes).await;
    let Ok(host) = live(inner) else { return false };
    let Ok(db) = host.store() else { return false };
    let handled = result.is_ok()
        && effects.responded()
        && !effects.lookup_failed.load(Ordering::Acquire);
    if let Some(active) = state.active_batch.as_mut()
        && let Some(review) = active.current_report.as_mut()
        && review.decision_outcome.is_none()
    {
        review.next_check_after_ms = 0;
        // An older review did not see this input. Preserve its file. A
        // report still to be started gets the original input instead.
        let Ok(changed) = effects.changed.lock() else {
            return false;
        };
        if !changed.contains(&review.task_id) {
            if handled {
                // A request for information can end with a direct answer.
                // An acknowledgement never substitutes for a task action.
                review.stale |= !effects.direct_answer.load(Ordering::Acquire);
            } else if let Ok(mut t) = db.task(&review.task_id)
                && !t.archived
                && t.revision == review.revision
                && t.review_attempt == review.attempt
                && t.status == "pending_report"
            {
                t.pending_input = Some(message.id.clone());
                t.status = "interrupted".into();
                if db.save(&t).is_err() {
                    return false;
                }
            }
        }
    }
    state.prune_progress_context(&db);
    message.status = if handled { "done" } else { "interrupted" }.into();
    db.settle(&message).is_ok()
}

#[cfg(test)]
mod tests {
    use super::RowOutcome;
    use crate::{Harness, Snapshot};
    use rpi_agent::stream_fn;
    use rpi_ai::{
        Api, AssistantMessage, AssistantMessageEvent, Content, Context,
        DoneReason, Message, Model, UserContent,
        event_stream::create_assistant_message_event_stream,
    };
    use serde_json::{Value, json};
    use std::{
        sync::{
            Arc, Mutex,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };
    use tokio::sync::Notify;

    const START_A: &str = "整理项目 A 调研文档。";
    const START_B: &str = "整理项目 B 通知文档。";
    const EDIT_B: &str = "把项目 B 通知改为 3 月 1 日版本。";
    const A_PROGRESS_MARKER: &str = "H3_UNIQUE_PROGRESS_A_895";
    const A_PRIVATE_NOTE: &str = "PRIVATE_NOTE_NEVER_LEAK_895";
    const B_V1_BODY: &str = "B 第一版：2月16日。";
    const B_V2_BODY: &str = "B 第二版：3月1日。";

    fn prompt_text(ctx: &Context) -> String {
        ctx.messages
            .iter()
            .rev()
            .find_map(|m| {
                let Message::User(user) = m else { return None };
                Some(match &user.content {
                    UserContent::Text(s) => s.clone(),
                    UserContent::Blocks(b) => Content::text_only(b, ""),
                })
            })
            .unwrap()
    }

    fn last_tool(ctx: &Context) -> Option<(&str, String)> {
        match ctx.messages.last() {
            Some(Message::ToolResult(r)) => {
                assert!(!r.is_error, "unexpected tool error: {r:?}");
                Some((r.tool_name.as_str(), Content::text_only(&r.content, "")))
            }
            _ => None,
        }
    }

    fn local_model() -> Model {
        let mut model = Model::new(
            "controlled",
            "Controlled",
            Api::Other("local".into()),
            "local",
            "",
        );
        model.context_window = 64_000;
        model.max_tokens = 4096;
        model
    }

    async fn wait_until(
        h: &Harness,
        timeout: Duration,
        label: &str,
        pred: impl Fn(&Snapshot) -> bool,
    ) -> Snapshot {
        tokio::time::timeout(timeout, async {
            loop {
                let snap = h.snapshot().unwrap();
                if pred(&snap) {
                    return snap;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!("timeout waiting for {label}: {:?}", h.snapshot())
        })
    }

    #[derive(Clone, Debug)]
    struct CapturedReport {
        session: String,
        system: String,
        input: String,
    }

    async fn run_b1_held_b2_and_a_progress_case(fail_late_b1: bool) {
        let dir = tempfile::tempdir().unwrap();
        let b1_entered = Arc::new(Notify::new());
        let release_b1 = Arc::new(Notify::new());
        let allow_a_progress = Arc::new(Notify::new());
        let release_a_work = Arc::new(Notify::new());
        let b2_reviews = Arc::new(AtomicUsize::new(0));
        let captured = Arc::new(Mutex::new(Vec::<CapturedReport>::new()));
        let task_ids = Arc::new(Mutex::new((None::<String>, None::<String>)));

        let stream = {
            let b1_entered = Arc::clone(&b1_entered);
            let release_b1 = Arc::clone(&release_b1);
            let allow_a_progress = Arc::clone(&allow_a_progress);
            let release_a_work = Arc::clone(&release_a_work);
            let b2_reviews = Arc::clone(&b2_reviews);
            let captured = Arc::clone(&captured);
            let task_ids = Arc::clone(&task_ids);
            stream_fn(move |model, ctx, opts| {
                let session = opts.session_id.clone().expect("session_id");
                let input = prompt_text(ctx);
                let last = last_tool(ctx);
                let role = session.split('/').next().unwrap_or("");
                let (mut tx, rx) = create_assistant_message_event_stream();

                let emit = |content: Content| {
                    let reason = if matches!(content, Content::ToolCall(_)) {
                        DoneReason::ToolUse
                    } else {
                        DoneReason::Stop
                    };
                    let mut msg = AssistantMessage::empty(
                        model.api.clone(),
                        model.provider.clone(),
                        model.id.clone(),
                        0,
                    );
                    msg.stop_reason = reason.into();
                    msg.content.push(content);
                    (reason, msg)
                };

                match role {
                    "chat" => {
                        let content = match (input.as_str(), last) {
                            (START_A, None) => Content::tool_call(
                                "start-a",
                                "chat_start",
                                json!({"title":"任务A","brief":START_A}),
                            ),
                            (START_A, Some(("chat_start", raw))) => {
                                let v: Value =
                                    serde_json::from_str(&raw).unwrap();
                                let id = v["id"].as_str().unwrap().to_owned();
                                task_ids.lock().unwrap().0 = Some(id.clone());
                                Content::tool_call(
                                    "note-a",
                                    "chat_update",
                                    json!({"chatId":id,"note":A_PRIVATE_NOTE}),
                                )
                            }
                            (START_A, Some(("chat_update", _))) => {
                                Content::tool_call(
                                    "ack-a",
                                    "say",
                                    json!({"text":"已记下任务A。","kind":"acknowledgement"}),
                                )
                            }
                            (START_B, None) => Content::tool_call(
                                "start-b",
                                "chat_start",
                                json!({"title":"任务B","brief":START_B}),
                            ),
                            (START_B, Some(("chat_start", raw))) => {
                                let v: Value =
                                    serde_json::from_str(&raw).unwrap();
                                let id = v["id"].as_str().unwrap().to_owned();
                                task_ids.lock().unwrap().1 = Some(id);
                                Content::tool_call(
                                    "ack-b",
                                    "say",
                                    json!({"text":"已记下任务B。","kind":"acknowledgement"}),
                                )
                            }
                            (EDIT_B, None) => Content::tool_call(
                                "list-b",
                                "chat_list",
                                json!({}),
                            ),
                            (EDIT_B, Some(("chat_list", raw))) => {
                                let rows: Vec<Value> =
                                    serde_json::from_str(&raw).unwrap();
                                let b = rows
                                    .iter()
                                    .find(|r| r["title"] == "任务B")
                                    .unwrap();
                                Content::tool_call(
                                    "send-b",
                                    "chat_send",
                                    json!({"chatId":b["id"],"text":EDIT_B}),
                                )
                            }
                            (EDIT_B, Some(("chat_send", _))) => {
                                Content::tool_call(
                                    "ack-edit-b",
                                    "say",
                                    json!({"text":"已记下任务B改稿。","kind":"acknowledgement"}),
                                )
                            }
                            (_, Some(("say", _))) => Content::text("done"),
                            (other_in, other_last) => panic!(
                                "unexpected main step: {other_in} / {other_last:?}"
                            ),
                        };
                        let (reason, msg) = emit(content);
                        tokio::spawn(async move {
                            let _ = tx
                                .push(AssistantMessageEvent::Done {
                                    reason,
                                    message: msg,
                                })
                                .await;
                        });
                        rx
                    }
                    "work" => {
                        let a_id = task_ids.lock().unwrap().0.clone();
                        let is_a = a_id.as_deref().is_some_and(|id| {
                            session == format!("work/{id}/1")
                        });
                        if is_a {
                            let allow_a_progress =
                                Arc::clone(&allow_a_progress);
                            let release_a_work = Arc::clone(&release_a_work);
                            let signal = opts.signal.clone();
                            let step = last.map(|(n, _)| n.to_owned());
                            let (reason, msg) = match step.as_deref() {
                                None => emit(Content::tool_call(
                                    "prog-a",
                                    "progress_report",
                                    json!({"kind":"plan_set","text":A_PROGRESS_MARKER}),
                                )),
                                Some("progress_report") => {
                                    emit(Content::text("A 完成。"))
                                }
                                other => {
                                    panic!("unexpected work A step: {other:?}")
                                }
                            };
                            tokio::spawn(async move {
                                if step.is_none() {
                                    tokio::select! {
                                        () = allow_a_progress.notified() => {}
                                        () = signal.cancelled() => return,
                                    }
                                } else {
                                    tokio::select! {
                                        () = release_a_work.notified() => {}
                                        () = signal.cancelled() => return,
                                    }
                                }
                                let _ = tx
                                    .push(AssistantMessageEvent::Done {
                                        reason,
                                        message: msg,
                                    })
                                    .await;
                            });
                            return rx;
                        }
                        let is_v2 = session.ends_with("/2");
                        let content = match last.map(|(n, _)| n) {
                            None => Content::tool_call(
                                "write-b",
                                "write",
                                json!({
                                    "name": "b.md",
                                    "content": if is_v2 { B_V2_BODY } else { B_V1_BODY }
                                }),
                            ),
                            Some("write") => Content::tool_call(
                                "show-b",
                                "execute_action",
                                json!({"action_name":"core:show_file","json_args":{"path":"b.md"}}),
                            ),
                            Some("execute_action") => Content::text(if is_v2 {
                                "B v2 已写好。"
                            } else {
                                "B v1 已写好。"
                            }),
                            other => {
                                panic!("unexpected work B step: {other:?}")
                            }
                        };
                        let (reason, msg) = emit(content);
                        tokio::spawn(async move {
                            let _ = tx
                                .push(AssistantMessageEvent::Done {
                                    reason,
                                    message: msg,
                                })
                                .await;
                        });
                        rx
                    }
                    "report" => {
                        let system =
                            ctx.system_prompt.clone().unwrap_or_default();
                        captured.lock().unwrap().push(CapturedReport {
                            session: session.clone(),
                            system,
                            input: input.clone(),
                        });
                        if session.ends_with("/1") {
                            let b1_entered = Arc::clone(&b1_entered);
                            let release_b1 = Arc::clone(&release_b1);
                            let (reason, msg) = emit(Content::tool_call(
                                "say-b1",
                                "say",
                                json!({"text":"旧 B1 通知。","complete":true}),
                            ));
                            tokio::spawn(async move {
                                b1_entered.notify_one();
                                release_b1.notified().await;
                                if fail_late_b1 {
                                    drop(tx);
                                } else {
                                    let _ = tx
                                        .push(AssistantMessageEvent::Done {
                                            reason,
                                            message: msg,
                                        })
                                        .await;
                                }
                            });
                            return rx;
                        }
                        if session.ends_with("/2") {
                            b2_reviews.fetch_add(1, Ordering::SeqCst);
                            let (reason, msg) = emit(Content::tool_call(
                                "say-b2",
                                "say",
                                json!({"text":"新 B2 通知已交付。","complete":true}),
                            ));
                            tokio::spawn(async move {
                                let _ = tx
                                    .push(AssistantMessageEvent::Done {
                                        reason,
                                        message: msg,
                                    })
                                    .await;
                            });
                            return rx;
                        }
                        panic!("unexpected report session: {session}");
                    }
                    other => panic!("unexpected role {other}: {session}"),
                }
            })
        };

        let h = Harness::open(dir.path(), "h3-a2b-test", local_model(), stream)
            .unwrap();
        let a_msg = h.submit(START_A).unwrap();
        let snap_a =
            wait_until(&h, Duration::from_secs(10), "task A running", |s| {
                s.messages
                    .iter()
                    .any(|m| m.id == a_msg && m.status == "done")
                    && s.tasks.iter().any(|t| {
                        t.title == "任务A"
                            && t.status == "running"
                            && t.received == 1
                    })
            })
            .await;
        let a_id = snap_a
            .tasks
            .iter()
            .find(|t| t.title == "任务A")
            .unwrap()
            .id
            .clone();

        let b_msg = h.submit(START_B).unwrap();
        tokio::time::timeout(Duration::from_secs(10), b1_entered.notified())
            .await
            .expect("B v1 review must start");
        let snap_b1 = wait_until(
            &h,
            Duration::from_secs(10),
            "B v1 pending_report",
            |s| {
                s.tasks.iter().any(|t| {
                    t.title == "任务B"
                        && t.revision == 1
                        && t.status == "pending_report"
                })
            },
        )
        .await;
        let b_task_v1 = snap_b1
            .tasks
            .iter()
            .find(|t| t.title == "任务B")
            .unwrap()
            .clone();
        let b_id = b_task_v1.id.clone();
        let b1_asset_id = b_task_v1.staged[0].id.clone();

        // While B v1 review is suspended, user edits B -> Main replies promptly and B v2 reaches pending_report.
        let edit_msg = h.submit(EDIT_B).unwrap();
        wait_until(
            &h,
            Duration::from_secs(3),
            "user edit handled promptly",
            |s| {
                s.messages
                    .iter()
                    .any(|m| m.id == edit_msg && m.status == "done")
            },
        )
        .await;
        wait_until(
            &h,
            Duration::from_secs(10),
            "B v2 received and pending_report",
            |s| {
                s.tasks.iter().any(|t| {
                    t.id == b_id
                        && t.revision == 2
                        && t.received == 2
                        && t.status == "pending_report"
                })
            },
        )
        .await;

        // Task A sends an ordinary progress_report while B v1 review is still suspended.
        allow_a_progress.notify_one();
        wait_until(&h, Duration::from_secs(5), "A progress persisted", |s| {
            s.tasks.iter().any(|t| {
                t.id == a_id
                    && t.progress.as_deref()
                        == Some(&format!("plan_set: {A_PROGRESS_MARKER}"))
            })
        })
        .await;

        // B v2 review MUST NOT start while B v1 review is still suspended (> 2s short delay).
        tokio::time::sleep(Duration::from_millis(2_500)).await;
        assert_eq!(
            b2_reviews.load(Ordering::SeqCst),
            0,
            "B v2 review must not start before suspended B v1 review finishes"
        );
        assert!(
            h.snapshot()
                .unwrap()
                .messages
                .iter()
                .all(|m| m.origin != "report"),
            "no report may publish before B v1 finishes"
        );

        // Release suspended B v1 review -> old B1 must be discarded, and next B2 review
        // must carry A's progress marker exactly once and publish B2 exactly once.
        release_b1.notify_one();
        let done_snap =
            wait_until(&h, Duration::from_secs(20), "B v2 published", |s| {
                s.tasks.iter().any(|t| {
                    t.id == b_id && t.revision == 2 && t.status == "done"
                })
            })
            .await;
        tokio::time::sleep(Duration::from_millis(300)).await;

        assert_eq!(b2_reviews.load(Ordering::SeqCst), 1, "B2 reviewed once");
        let reports: Vec<_> = done_snap
            .messages
            .iter()
            .filter(|m| m.origin == "report")
            .collect();
        assert_eq!(reports.len(), 1, "B2 must publish exactly once");
        assert_eq!(reports[0].reply_to.as_deref(), Some(edit_msg.as_str()));
        assert_eq!(reports[0].text, "新 B2 通知已交付。");
        assert_eq!(reports[0].assets.len(), 1);
        assert_eq!(reports[0].assets[0].revision, 2);
        assert_eq!(
            h.open_asset(&edit_msg, &reports[0].assets[0].id).unwrap(),
            B_V2_BODY.as_bytes()
        );
        assert!(
            h.open_asset(&b_msg, &b1_asset_id).is_err(),
            "old B1 draft must never be published"
        );
        assert_eq!(
            done_snap
                .tasks
                .iter()
                .find(|t| t.id == a_id)
                .unwrap()
                .status,
            "running",
            "A progress must never complete or deliver A"
        );

        let logs = captured.lock().unwrap().clone();
        assert_eq!(logs.len(), 2, "expected exactly B1 and B2 report turns");
        assert_eq!(logs[0].session, format!("report/{b_id}/1"));
        assert_eq!(logs[1].session, format!("report/{b_id}/2"));

        let marker_hits: usize = logs
            .iter()
            .map(|r| r.input.matches(A_PROGRESS_MARKER).count())
            .sum();
        assert_eq!(
            marker_hits, 1,
            "A progress marker must appear in B2 <task_events> exactly once: {logs:?}"
        );
        for log in &logs {
            assert!(
                !log.input.contains(A_PRIVATE_NOTE)
                    && !log.system.contains(A_PRIVATE_NOTE),
                "private note must never leak into report prompt"
            );
        }

        let b2_raw = logs[1]
            .input
            .strip_prefix("<task_events>")
            .and_then(|s| s.strip_suffix("</task_events>"))
            .expect("B2 <task_events> envelope")
            .trim();
        let b2_json: Value = serde_json::from_str(b2_raw).unwrap();
        assert_eq!(b2_json["task"], json!(b_id));
        assert_eq!(b2_json["answer"], json!("B v2 已写好。"));
        assert_eq!(b2_json["files"][0]["revision"], json!(2));
        let other = b2_json["other_task_progress"]
            .as_array()
            .expect("B2 <task_events> must include other_task_progress array");
        assert_eq!(other.len(), 1);
        assert_eq!(other[0]["task"], json!(a_id));
        assert_eq!(other[0]["version"]["revision"], json!(1));
        assert_eq!(other[0]["version"]["review_attempt"], json!(0));
        assert_eq!(other[0]["delivered"], json!(false));
        assert_eq!(
            other[0]["changes"],
            json!([format!("plan_set: {A_PROGRESS_MARKER}")])
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn b1_suspended_holds_b2_until_settled_then_delivers_a_progress_once()
    {
        run_b1_held_b2_and_a_progress_case(false).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn late_failed_b1_decision_also_settles_batch_and_releases_b2_with_a_progress()
     {
        run_b1_held_b2_and_a_progress_case(true).await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn standalone_progress_enters_main_context_without_unauthorized_model_call()
     {
        const LINK_PROGRESS: &str =
            "阶段完成，预览链接 https://example.com/preview-895";
        const FOLLOW_UP: &str = "刚才进度怎样？";

        let dir = tempfile::tempdir().unwrap();
        let report_calls = Arc::new(AtomicUsize::new(0));
        let main_systems = Arc::new(Mutex::new(Vec::<String>::new()));
        let release_a = Arc::new(Notify::new());

        let stream = {
            let report_calls = Arc::clone(&report_calls);
            let main_systems = Arc::clone(&main_systems);
            let release_a = Arc::clone(&release_a);
            stream_fn(move |model, ctx, opts| {
                let session = opts.session_id.clone().expect("session_id");
                let input = prompt_text(ctx);
                let last = last_tool(ctx);
                let role = session.split('/').next().unwrap_or("");
                let (mut tx, rx) = create_assistant_message_event_stream();

                let emit = |content: Content| {
                    let reason = if matches!(content, Content::ToolCall(_)) {
                        DoneReason::ToolUse
                    } else {
                        DoneReason::Stop
                    };
                    let mut msg = AssistantMessage::empty(
                        model.api.clone(),
                        model.provider.clone(),
                        model.id.clone(),
                        0,
                    );
                    msg.stop_reason = reason.into();
                    msg.content.push(content);
                    (reason, msg)
                };

                match role {
                    "chat" => {
                        if last.is_none() {
                            main_systems.lock().unwrap().push(
                                ctx.system_prompt.clone().unwrap_or_default(),
                            );
                        }
                        let content = match (input.as_str(), last) {
                            (START_A, None) => Content::tool_call(
                                "start-a",
                                "chat_start",
                                json!({"title":"任务A","brief":START_A}),
                            ),
                            (START_A, Some(("chat_start", raw))) => {
                                let v: Value =
                                    serde_json::from_str(&raw).unwrap();
                                Content::tool_call(
                                    "note-a",
                                    "chat_update",
                                    json!({"chatId":v["id"],"note":A_PRIVATE_NOTE}),
                                )
                            }
                            (START_A, Some(("chat_update", _))) => {
                                Content::tool_call(
                                    "ack-a",
                                    "say",
                                    json!({"text":"已记下任务A。","kind":"acknowledgement"}),
                                )
                            }
                            (FOLLOW_UP, None) => Content::tool_call(
                                "ans",
                                "say",
                                json!({"text":"任务A仍在推进。","kind":"answer"}),
                            ),
                            (_, Some(("say", _))) => Content::text("done"),
                            other => panic!("unexpected main step: {other:?}"),
                        };
                        let (reason, msg) = emit(content);
                        tokio::spawn(async move {
                            let _ = tx
                                .push(AssistantMessageEvent::Done {
                                    reason,
                                    message: msg,
                                })
                                .await;
                        });
                        rx
                    }
                    "work" => {
                        let release_a = Arc::clone(&release_a);
                        let signal = opts.signal.clone();
                        let step = last.map(|(n, _)| n.to_owned());
                        let (reason, msg) = match step.as_deref() {
                            None => emit(Content::tool_call(
                                "prog-link",
                                "progress_report",
                                json!({"kind":"phase_done","text":LINK_PROGRESS}),
                            )),
                            Some("progress_report") => {
                                emit(Content::text("A 完成。"))
                            }
                            other => panic!("unexpected work step: {other:?}"),
                        };
                        tokio::spawn(async move {
                            if step.is_some() {
                                tokio::select! {
                                    () = release_a.notified() => {}
                                    () = signal.cancelled() => return,
                                }
                            }
                            let _ = tx
                                .push(AssistantMessageEvent::Done {
                                    reason,
                                    message: msg,
                                })
                                .await;
                        });
                        rx
                    }
                    "report" => {
                        report_calls.fetch_add(1, Ordering::SeqCst);
                        panic!(
                            "standalone progress must never trigger report model call"
                        );
                    }
                    other => panic!("unexpected role {other}: {session}"),
                }
            })
        };

        let h = Harness::open(
            dir.path(),
            "h3-standalone-progress",
            local_model(),
            stream,
        )
        .unwrap();
        let a_msg = h.submit(START_A).unwrap();
        let snap_prog = wait_until(
            &h,
            Duration::from_secs(10),
            "progress persisted",
            |s| {
                s.messages
                    .iter()
                    .any(|m| m.id == a_msg && m.status == "done")
                    && s.tasks.iter().any(|t| {
                        t.title == "任务A"
                            && t.progress.as_deref()
                                == Some(&format!("phase_done: {LINK_PROGRESS}"))
                    })
            },
        )
        .await;
        let a_id = snap_prog.tasks[0].id.clone();

        // Wait past 2s link-hint delay so the progress batch expires alone with no report.
        tokio::time::sleep(Duration::from_millis(2_400)).await;
        assert_eq!(
            report_calls.load(Ordering::SeqCst),
            0,
            "standalone progress must not make unauthorized model calls"
        );
        let mid = h.snapshot().unwrap();
        assert!(
            mid.messages.iter().all(|m| m.origin != "report"),
            "standalone progress must never fabricate a public delivery"
        );
        assert_eq!(mid.tasks[0].status, "running");

        // Next user turn sees the progress inside Main-visible context as untrusted data.
        let follow = h.submit(FOLLOW_UP).unwrap();
        wait_until(&h, Duration::from_secs(5), "follow-up settled", |s| {
            s.messages
                .iter()
                .any(|m| m.id == follow && m.status == "done")
        })
        .await;

        let systems = main_systems.lock().unwrap().clone();
        assert_eq!(systems.len(), 2);
        assert!(
            !systems[0].contains("Recent task progress updates"),
            "first Main turn has no progress context"
        );
        assert!(
            systems[1].contains("Recent task progress updates")
                && systems[1].contains(&a_id)
                && systems[1].contains(LINK_PROGRESS)
                && systems[1].contains("\"delivered\":false"),
            "second Main turn must see standalone progress context: {}",
            systems[1]
        );
        assert!(
            !systems[1].contains(A_PRIVATE_NOTE),
            "Main progress context must never leak private_note"
        );
        assert_eq!(report_calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn superseded_review_rechecks_after_non_direct_user_turn_and_delivers()
     {
        const CHECK_PROGRESS: &str = "任务 B 现在怎样？";

        let dir = tempfile::tempdir().unwrap();
        let b1_entered = Arc::new(Notify::new());
        let release_b1 = Arc::new(Notify::new());
        let review_calls = Arc::new(AtomicUsize::new(0));

        let stream = {
            let b1_entered = Arc::clone(&b1_entered);
            let release_b1 = Arc::clone(&release_b1);
            let review_calls = Arc::clone(&review_calls);
            stream_fn(move |model, ctx, opts| {
                let session = opts.session_id.clone().expect("session_id");
                let input = prompt_text(ctx);
                let last = last_tool(ctx);
                let role = session.split('/').next().unwrap_or("");
                let (mut tx, rx) = create_assistant_message_event_stream();
                let emit = |content: Content| {
                    let reason = if matches!(content, Content::ToolCall(_)) {
                        DoneReason::ToolUse
                    } else {
                        DoneReason::Stop
                    };
                    let mut msg = AssistantMessage::empty(
                        model.api.clone(),
                        model.provider.clone(),
                        model.id.clone(),
                        0,
                    );
                    msg.stop_reason = reason.into();
                    msg.content.push(content);
                    (reason, msg)
                };
                match role {
                    "chat" => {
                        let content = match (input.as_str(), last) {
                            (START_B, None) => Content::tool_call(
                                "sb",
                                "chat_start",
                                json!({"title":"任务B","brief":START_B}),
                            ),
                            (START_B, Some(("chat_start", _))) => {
                                Content::tool_call(
                                    "ab",
                                    "say",
                                    json!({"text":"已记下。","kind":"acknowledgement"}),
                                )
                            }
                            (CHECK_PROGRESS, None) => Content::tool_call(
                                "cp",
                                "say",
                                json!({"text":"正在核对中。"}),
                            ),
                            (_, Some(("say", _))) => Content::text("done"),
                            other => panic!("unexpected main step: {other:?}"),
                        };
                        let (reason, msg) = emit(content);
                        tokio::spawn(async move {
                            let _ = tx
                                .push(AssistantMessageEvent::Done {
                                    reason,
                                    message: msg,
                                })
                                .await;
                        });
                        rx
                    }
                    "work" => {
                        let content = match last.map(|(n, _)| n) {
                            None => Content::tool_call(
                                "wb",
                                "write",
                                json!({"name":"b.md","content":B_V1_BODY}),
                            ),
                            Some("write") => Content::tool_call(
                                "sh",
                                "execute_action",
                                json!({"action_name":"core:show_file","json_args":{"path":"b.md"}}),
                            ),
                            Some("execute_action") => {
                                Content::text("B v1 已写好。")
                            }
                            other => panic!("unexpected work step: {other:?}"),
                        };
                        let (reason, msg) = emit(content);
                        tokio::spawn(async move {
                            let _ = tx
                                .push(AssistantMessageEvent::Done {
                                    reason,
                                    message: msg,
                                })
                                .await;
                        });
                        rx
                    }
                    "report" => {
                        let n = review_calls.fetch_add(1, Ordering::SeqCst);
                        let (reason, msg) = emit(Content::tool_call(
                            "rb",
                            "say",
                            json!({"text":"复核通过已交付。","complete":true}),
                        ));
                        let b1_entered = Arc::clone(&b1_entered);
                        let release_b1 = Arc::clone(&release_b1);
                        tokio::spawn(async move {
                            if n == 0 {
                                b1_entered.notify_one();
                                release_b1.notified().await;
                            }
                            let _ = tx
                                .push(AssistantMessageEvent::Done {
                                    reason,
                                    message: msg,
                                })
                                .await;
                        });
                        rx
                    }
                    other => panic!("unexpected role {other}: {session}"),
                }
            })
        };

        let h =
            Harness::open(dir.path(), "h3-superseded", local_model(), stream)
                .unwrap();
        let start = h.submit(START_B).unwrap();
        tokio::time::timeout(Duration::from_secs(10), b1_entered.notified())
            .await
            .expect("initial review must start");

        // Non-direct-answer user turn marks the in-flight review stale (superseded).
        let check = h.submit(CHECK_PROGRESS).unwrap();
        wait_until(&h, Duration::from_secs(5), "progress turn done", |s| {
            s.messages
                .iter()
                .any(|m| m.id == check && m.status == "done")
        })
        .await;

        release_b1.notify_one();
        // Re-check happens after 2s superseded delay and delivers exactly once without rerunning Work.
        let done = wait_until(
            &h,
            Duration::from_secs(10),
            "superseded re-review",
            |s| s.tasks.iter().any(|t| t.status == "done"),
        )
        .await;
        assert_eq!(review_calls.load(Ordering::SeqCst), 2);
        assert_eq!(done.tasks[0].revision, 1);
        let reports: Vec<_> = done
            .messages
            .iter()
            .filter(|m| m.origin == "report")
            .collect();
        assert_eq!(reports.len(), 1);
        assert_eq!(
            h.open_asset(&start, &reports[0].assets[0].id).unwrap(),
            B_V1_BODY.as_bytes()
        );
    }

    #[tokio::test]
    async fn stale_batch_decision_isolated_and_valid_review_never_cancelled() {
        use super::super::events::{
            MIN_BATCH_GAP_MS, SHORT_DELAY_MS, TaskChange, TaskVersion,
        };
        use super::{
            ActiveBatch, ActiveReview, EXPIRED_RECHECK_MS, LoopState,
            handle_decision_at, handle_review_exited_at,
            maybe_cancel_expired_review_at, next_eviction_deadline_ms,
        };
        use crate::Task;
        use std::collections::VecDeque;

        let dir = tempfile::tempdir().unwrap();
        let h = Harness::open(
            dir.path(),
            "h3-cancel-unit",
            local_model(),
            stream_fn(|_, _, _| panic!("unexpected model call")),
        )
        .unwrap();
        let weak = Arc::downgrade(&h.inner);
        let m1 = h.submit(START_B).unwrap();
        let m2 = h.submit(START_A).unwrap();
        let mut t1 = Task::first(&m1, "任务B", START_B);
        t1.status = "pending_report".into();
        t1.received = 1;
        t1.report = Some("旧B草稿".into());
        let mut t2 = Task::first(&m2, "任务A", START_A);
        t2.status = "pending_report".into();
        t2.received = 1;
        t2.report = Some("任务A草稿".into());
        {
            let db = h.inner.store().unwrap();
            db.save(&t1).unwrap();
            db.save(&t2).unwrap();
        }

        let mut state = LoopState::new();
        state.batcher.push(
            t1.id.clone(),
            TaskVersion::new(1, 0),
            TaskChange::Report,
            0,
        );
        let b1 = state
            .batcher
            .try_take(SHORT_DELAY_MS, |_| false)
            .expect("first batch");
        let review1_cancel = h.inner.cancel.child_token();
        let work_signal = h.inner.cancel.child_token();
        state.active_batch = Some(ActiveBatch {
            batch_id: b1.batch_id,
            remaining_reports: VecDeque::new(),
            current_report: Some(ActiveReview {
                task_id: t1.id.clone(),
                revision: 1,
                attempt: 0,
                stale: false,
                carried_progress: vec![],
                cancel: review1_cancel.clone(),
                cancel_requested: false,
                next_check_after_ms: 0,
                decision_outcome: None,
                decision_preserves_progress: false,
                exited: false,
            }),
            pending_progress: vec![],
        });
        state.batcher.push(
            t2.id.clone(),
            TaskVersion::new(1, 0),
            TaskChange::Report,
            2_100,
        );
        let next_window = SHORT_DELAY_MS + MIN_BATCH_GAP_MS;
        assert_eq!(next_eviction_deadline_ms(&state), Some(next_window));

        // Still-valid review must never be cancelled even when another task is ready.
        assert!(maybe_cancel_expired_review_at(
            &weak,
            &mut state,
            next_window
        ));
        assert!(!review1_cancel.is_cancelled());
        assert_eq!(
            next_eviction_deadline_ms(&state),
            Some(next_window + EXPIRED_RECHECK_MS)
        );

        // Expire t1 by upgrading review_attempt (same revision resend).
        t1.review_attempt = 1;
        h.inner.store().unwrap().save(&t1).unwrap();
        state.batcher.push(
            t1.id.clone(),
            TaskVersion::new(1, 1),
            TaskChange::Report,
            2_200,
        );
        state.reset_eviction_recheck();

        // Must stay alive before the next allowed batch window.
        assert!(maybe_cancel_expired_review_at(
            &weak,
            &mut state,
            next_window - 1
        ));
        assert!(!review1_cancel.is_cancelled());

        // At the next allowed batch window, only this expired review is cancelled.
        assert!(maybe_cancel_expired_review_at(
            &weak,
            &mut state,
            next_window
        ));
        assert!(review1_cancel.is_cancelled());
        assert!(!h.inner.cancel.is_cancelled());
        assert!(!work_signal.is_cancelled());
        assert!(state.active_batch.is_some());

        // Cancellation decision records settlement without mutating DB, and waits for exit.
        assert!(handle_decision_at(
            &weak,
            &mut state,
            b1.batch_id,
            (t1.id.clone(), 1, 0),
            "cancelled",
            Value::Null,
            next_window,
        ));
        assert!(state.active_batch.is_some());
        assert_eq!(
            h.inner.store().unwrap().task(&t1.id).unwrap().status,
            "pending_report"
        );
        // Duplicate late say on the old batch is ignored.
        assert!(handle_decision_at(
            &weak,
            &mut state,
            b1.batch_id,
            (t1.id.clone(), 1, 0),
            "say",
            json!({"text":"旧回复","complete":true}),
            next_window,
        ));
        assert!(state.active_batch.is_some());

        // Exit of old review finishes batch 1 and unlocks batch 2.
        assert!(handle_review_exited_at(
            &weak,
            &mut state,
            b1.batch_id,
            (t1.id.clone(), 1, 0),
            next_window,
        ));
        assert!(state.active_batch.is_none());
        assert_eq!(state.batcher.next_deadline_ms(), Some(next_window));

        // Start batch 2 and verify a late Decision carrying old batch_id cannot settle it.
        let b2 = state
            .batcher
            .try_take(next_window, |_| false)
            .expect("second batch");
        assert_ne!(b2.batch_id, b1.batch_id);
        let review2_cancel = h.inner.cancel.child_token();
        state.active_batch = Some(ActiveBatch {
            batch_id: b2.batch_id,
            remaining_reports: VecDeque::new(),
            current_report: Some(ActiveReview {
                task_id: t1.id.clone(),
                revision: 1,
                attempt: 1,
                stale: false,
                carried_progress: vec![],
                cancel: review2_cancel,
                cancel_requested: false,
                next_check_after_ms: 0,
                decision_outcome: None,
                decision_preserves_progress: false,
                exited: true,
            }),
            pending_progress: vec![],
        });
        assert!(handle_decision_at(
            &weak,
            &mut state,
            b1.batch_id,
            (t1.id.clone(), 1, 1),
            "say",
            json!({"text":"旧批次晚到决策","complete":true}),
            next_window + 1,
        ));
        assert!(state.active_batch.as_ref().is_some_and(|b| {
            b.batch_id == b2.batch_id
                && b.current_report
                    .as_ref()
                    .is_some_and(|r| r.decision_outcome.is_none())
        }));
        assert!(
            h.snapshot()
                .unwrap()
                .messages
                .iter()
                .all(|m| m.origin != "report")
        );
        assert_eq!(
            h.inner.store().unwrap().task(&t1.id).unwrap().status,
            "pending_report"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn hung_stopped_review_cancels_at_next_window_and_unblocks_other_task()
     {
        use std::sync::atomic::AtomicBool;
        use tokio_util::sync::CancellationToken;

        const STOP_B: &str = "停止任务B，不要发旧稿。";
        const FOLLOW_UP: &str = "会话还正常吗？";
        const A_BODY: &str = "任务A独立成果。";

        let dir = tempfile::tempdir().unwrap();
        let b_review_entered = Arc::new(Notify::new());
        let b_provider_exited = Arc::new(Notify::new());
        let release_a_work = Arc::new(Notify::new());
        let b_signal_slot = Arc::new(Mutex::new(None::<CancellationToken>));
        let b_cancelled_before_a = Arc::new(AtomicBool::new(false));

        let stream = {
            let b_review_entered = Arc::clone(&b_review_entered);
            let b_provider_exited = Arc::clone(&b_provider_exited);
            let release_a_work = Arc::clone(&release_a_work);
            let b_signal_slot = Arc::clone(&b_signal_slot);
            let b_cancelled_before_a = Arc::clone(&b_cancelled_before_a);
            stream_fn(move |model, ctx, opts| {
                let session = opts.session_id.clone().expect("session_id");
                let input = prompt_text(ctx);
                let last = last_tool(ctx);
                let role = session.split('/').next().unwrap_or("");
                let (mut tx, rx) = create_assistant_message_event_stream();
                let emit = |content: Content| {
                    let reason = if matches!(content, Content::ToolCall(_)) {
                        DoneReason::ToolUse
                    } else {
                        DoneReason::Stop
                    };
                    let mut msg = AssistantMessage::empty(
                        model.api.clone(),
                        model.provider.clone(),
                        model.id.clone(),
                        0,
                    );
                    msg.stop_reason = reason.into();
                    msg.content.push(content);
                    (reason, msg)
                };
                match role {
                    "chat" => {
                        let content = match (input.as_str(), last) {
                            (START_A, None) => Content::tool_call(
                                "sa",
                                "chat_start",
                                json!({"title":"任务A","brief":START_A}),
                            ),
                            (START_B, None) => Content::tool_call(
                                "sb",
                                "chat_start",
                                json!({"title":"任务B","brief":START_B}),
                            ),
                            (_, Some(("chat_start", _))) => Content::tool_call(
                                "ack-start",
                                "say",
                                json!({"text":"已记下。","kind":"acknowledgement"}),
                            ),
                            (STOP_B, None) => {
                                Content::tool_call("ls", "chat_list", json!({}))
                            }
                            (STOP_B, Some(("chat_list", raw))) => {
                                let rows: Vec<Value> =
                                    serde_json::from_str(&raw).unwrap();
                                let b = rows
                                    .iter()
                                    .find(|r| r["title"] == "任务B")
                                    .unwrap();
                                Content::tool_call(
                                    "stop-b",
                                    "chat_stop",
                                    json!({"chatId":b["id"]}),
                                )
                            }
                            (STOP_B, Some(("chat_stop", _))) => {
                                Content::tool_call(
                                    "ack-stop",
                                    "say",
                                    json!({"text":"已停止B。","kind":"acknowledgement"}),
                                )
                            }
                            (FOLLOW_UP, None) => Content::tool_call(
                                "fu",
                                "say",
                                json!({"text":"会话正常。","kind":"answer"}),
                            ),
                            (_, Some(("say", _))) => Content::text("done"),
                            other => panic!("unexpected main step: {other:?}"),
                        };
                        let (reason, msg) = emit(content);
                        tokio::spawn(async move {
                            let _ = tx
                                .push(AssistantMessageEvent::Done {
                                    reason,
                                    message: msg,
                                })
                                .await;
                        });
                        rx
                    }
                    "work" => {
                        let is_a = input.contains(START_A);
                        let (name, body, summary) = if is_a {
                            ("a.md", A_BODY, "A 已写好。")
                        } else {
                            ("b.md", B_V1_BODY, "B 已写好。")
                        };
                        let step = last.map(|(n, _)| n.to_owned());
                        let content = match step.as_deref() {
                            None => Content::tool_call(
                                "w",
                                "write",
                                json!({"name":name,"content":body}),
                            ),
                            Some("write") => Content::tool_call(
                                "sh",
                                "execute_action",
                                json!({"action_name":"core:show_file","json_args":{"path":name}}),
                            ),
                            Some("execute_action") => Content::text(summary),
                            other => panic!("unexpected work step: {other:?}"),
                        };
                        let (reason, msg) = emit(content);
                        let release_a_work = Arc::clone(&release_a_work);
                        let signal = opts.signal.clone();
                        tokio::spawn(async move {
                            if is_a && step.is_none() {
                                tokio::select! {
                                    () = release_a_work.notified() => {}
                                    () = signal.cancelled() => return,
                                }
                            }
                            let _ = tx
                                .push(AssistantMessageEvent::Done {
                                    reason,
                                    message: msg,
                                })
                                .await;
                        });
                        rx
                    }
                    "report" => {
                        if input.contains("任务B") {
                            let signal = opts.signal.clone();
                            *b_signal_slot.lock().unwrap() =
                                Some(signal.clone());
                            let entered = Arc::clone(&b_review_entered);
                            let exited = Arc::clone(&b_provider_exited);
                            tokio::spawn(async move {
                                entered.notify_one();
                                signal.cancelled().await;
                                drop(tx);
                                exited.notify_one();
                            });
                            return rx;
                        }
                        if b_signal_slot
                            .lock()
                            .unwrap()
                            .as_ref()
                            .is_some_and(CancellationToken::is_cancelled)
                        {
                            b_cancelled_before_a.store(true, Ordering::SeqCst);
                        }
                        let (reason, msg) = emit(Content::tool_call(
                            "ra",
                            "say",
                            json!({"text":"任务A已交付。","complete":true}),
                        ));
                        tokio::spawn(async move {
                            let _ = tx
                                .push(AssistantMessageEvent::Done {
                                    reason,
                                    message: msg,
                                })
                                .await;
                        });
                        rx
                    }
                    other => panic!("unexpected role {other}: {session}"),
                }
            })
        };

        let h = Harness::open(
            dir.path(),
            "h3-hung-stopped-review",
            local_model(),
            stream,
        )
        .unwrap();
        let a_msg = h.submit(START_A).unwrap();
        let b_msg = h.submit(START_B).unwrap();
        tokio::time::timeout(
            Duration::from_secs(10),
            b_review_entered.notified(),
        )
        .await
        .expect("B review entered");
        let pending_b = wait_until(
            &h,
            Duration::from_secs(5),
            "B pending_report and A running",
            |s| {
                s.tasks.len() == 2
                    && s.tasks.iter().any(|t| {
                        t.title == "任务B" && t.status == "pending_report"
                    })
                    && s.tasks
                        .iter()
                        .any(|t| t.title == "任务A" && t.status == "running")
            },
        )
        .await;
        let b_staged_id = pending_b
            .tasks
            .iter()
            .find(|t| t.title == "任务B")
            .unwrap()
            .staged[0]
            .id
            .clone();

        // Stop B while its review provider is permanently hung, then finish A.
        let stop = h.submit(STOP_B).unwrap();
        wait_until(&h, Duration::from_secs(3), "B stopped promptly", |s| {
            s.messages
                .iter()
                .any(|m| m.id == stop && m.status == "done")
                && s.tasks
                    .iter()
                    .any(|t| t.title == "任务B" && t.status == "stopped")
        })
        .await;
        release_a_work.notify_one();

        // At the next allowed batch window, hung expired B review is cancelled and A delivers.
        let done = wait_until(
            &h,
            Duration::from_secs(20),
            "A delivered after expired B review cancelled",
            |s| {
                s.tasks
                    .iter()
                    .any(|t| t.title == "任务A" && t.status == "done")
            },
        )
        .await;
        tokio::time::timeout(
            Duration::from_secs(2),
            b_provider_exited.notified(),
        )
        .await
        .expect("old B provider observed cancellation");
        assert!(
            b_cancelled_before_a.load(Ordering::SeqCst),
            "expired B review must receive cancellation before A review starts"
        );
        assert_eq!(
            done.tasks
                .iter()
                .find(|t| t.title == "任务B")
                .unwrap()
                .status,
            "stopped"
        );
        assert!(h.open_asset(&b_msg, &b_staged_id).is_err());
        let reports: Vec<_> = done
            .messages
            .iter()
            .filter(|m| m.origin == "report")
            .collect();
        assert_eq!(reports.len(), 1);
        assert_eq!(reports[0].reply_to.as_deref(), Some(a_msg.as_str()));
        assert_eq!(
            h.open_asset(&a_msg, &reports[0].assets[0].id).unwrap(),
            A_BODY.as_bytes()
        );

        // Session stays alive after single-review cancellation.
        let follow = h.submit(FOLLOW_UP).unwrap();
        wait_until(&h, Duration::from_secs(3), "session still alive", |s| {
            s.messages
                .iter()
                .any(|m| m.id == follow && m.status == "done")
        })
        .await;
    }

    #[test]
    fn wait_identity_kept_only_for_failed_not_applied_and_newer_survives() {
        use super::{LoopState, WaitNotice};
        use crate::concierge::events::{
            SHORT_DELAY_MS, TaskChange, TaskVersion,
        };

        let v1 = TaskVersion::new(1, 0);
        let v2 = TaskVersion::new(2, 0);
        let n1 = || WaitNotice {
            version: v1,
            wait_id: "w-old".into(),
            approval: true,
        };
        let mut state = LoopState::new();

        // Batch settles FailedNotApplied -> retry row stays, identity must stay.
        state
            .batcher
            .push("task-1", v1, TaskChange::WaitingApproval, 0);
        state.waits.insert("task-1".into(), n1());
        let snap = state
            .batcher
            .try_take(SHORT_DELAY_MS, |_| false)
            .expect("batch due");
        state.batcher.settle(
            snap.batch_id,
            "task-1",
            RowOutcome::FailedNotApplied,
            SHORT_DELAY_MS,
        );
        state.finish_wait_row(
            "task-1",
            v1,
            Some(n1()),
            RowOutcome::FailedNotApplied,
        );
        assert_eq!(
            state.waits.get("task-1").map(|w| w.wait_id.as_str()),
            Some("w-old")
        );
        assert!(state.batcher.next_deadline_ms().is_some());

        // Newer version in map is never overwritten or eaten by old row.
        let n2 = WaitNotice {
            version: v2,
            wait_id: "w-new".into(),
            approval: false,
        };
        state.waits.insert("task-1".into(), n2);
        state.finish_wait_row(
            "task-1",
            v1,
            Some(n1()),
            RowOutcome::FailedNotApplied,
        );
        state.finish_wait_row("task-1", v1, Some(n1()), RowOutcome::Stopped);
        state.clear_wait("task-1", v1);
        assert_eq!(
            state.waits.get("task-1").map(|w| w.wait_id.as_str()),
            Some("w-new")
        );

        // Success / stop / uncertain all clean matching identity.
        for outcome in [
            RowOutcome::Succeeded,
            RowOutcome::Stopped,
            RowOutcome::UncertainOutbound,
        ] {
            state.waits.insert(
                "task-1".into(),
                WaitNotice {
                    version: v2,
                    wait_id: "w-new".into(),
                    approval: false,
                },
            );
            let current = state.waits.get("task-1").cloned();
            state.finish_wait_row("task-1", v2, current, outcome);
            assert!(!state.waits.contains_key("task-1"));
        }

        // Unavailable store defers timer into the future (no zero-wait spin).
        let mut retry_state = LoopState::new();
        retry_state.defer_store_retry();
        let deadline = super::next_timer_ms(&retry_state)
            .expect("retry deadline scheduled");
        assert!(deadline > retry_state.now_ms());
    }

    #[tokio::test]
    async fn question_forward_generic_err_is_uncertain_and_cleans_wait() {
        use super::{LoopState, WaitNotice, handle_wait_row};
        use crate::concierge::events::{TaskChange, TaskEventRow, TaskVersion};
        use crate::{Task, Waiting};

        let dir = tempfile::tempdir().unwrap();
        let h = Harness::open(
            dir.path(),
            "h3-wait-err",
            local_model(),
            stream_fn(|_, _, _| panic!("unexpected model call")),
        )
        .unwrap();
        let version = TaskVersion::new(1, 0);
        let mut task = Task::first("missing-source", "预算核对", "核对预算");
        task.status = "waiting".into();
        task.waiting = Some(Waiting {
            wait_id: "wq-1".into(),
            kind: "information".into(),
            prompt: "请确认预算上限是多少？".into(),
        });
        h.inner.store().unwrap().save(&task).unwrap();

        let mut state = LoopState::new();
        state.waits.insert(
            task.id.clone(),
            WaitNotice {
                version,
                wait_id: "wq-1".into(),
                approval: false,
            },
        );
        let row = TaskEventRow {
            task_id: task.id.clone(),
            version,
            since_ms: 0,
            changes: vec![TaskChange::WaitingQuestion],
        };
        let outcome = {
            let mut db = h.inner.store().unwrap();
            handle_wait_row(&mut db, &state.waits, &row)
        };
        assert_eq!(outcome, RowOutcome::UncertainOutbound);
        let notice = state.waits.get(&task.id).cloned();
        state.finish_wait_row(&task.id, version, notice, outcome);
        assert!(!state.waits.contains_key(&task.id));
        assert!(state.batcher.next_deadline_ms().is_none());
        let snap = h.snapshot().unwrap();
        assert!(snap.messages.iter().all(|m| m.origin != "forward"));
        assert!(
            snap.tasks
                .iter()
                .any(|t| t.id == task.id && t.status == "waiting")
        );
    }

    #[tokio::test]
    async fn question_forward_stopped_row_is_stopped_and_cleans_wait() {
        use super::{LoopState, WaitNotice, handle_wait_row};
        use crate::concierge::events::{TaskChange, TaskEventRow, TaskVersion};
        use crate::{Task, Waiting};

        let dir = tempfile::tempdir().unwrap();
        let h = Harness::open(
            dir.path(),
            "h3-wait-stale",
            local_model(),
            stream_fn(|_, _, _| panic!("unexpected model call")),
        )
        .unwrap();
        let version = TaskVersion::new(1, 0);
        let mut task = Task::first("src-waiting", "预算核对", "核对预算");
        task.status = "waiting".into();
        task.waiting = Some(Waiting {
            wait_id: "wq-old".into(),
            kind: "information".into(),
            prompt: "旧问题".into(),
        });
        task.status = "stopped".into();
        let mut state = LoopState::new();
        state.waits.insert(
            task.id.clone(),
            WaitNotice {
                version,
                wait_id: "wq-old".into(),
                approval: false,
            },
        );
        let row = TaskEventRow {
            task_id: task.id.clone(),
            version,
            since_ms: 0,
            changes: vec![TaskChange::WaitingQuestion],
        };
        let outcome = {
            let mut db = h.inner.store().unwrap();
            db.save(&task).unwrap();
            handle_wait_row(&mut db, &state.waits, &row)
        };
        assert_eq!(outcome, RowOutcome::Stopped);
        let notice = state.waits.get(&task.id).cloned();
        state.finish_wait_row(&task.id, version, notice, outcome);
        assert!(!state.waits.contains_key(&task.id));
    }
}
