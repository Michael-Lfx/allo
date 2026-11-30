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
    AcceptanceQueue, Engine, Message, MessageSource, PendingCard,
    PendingRouterFollowup, QuestionResultRecord, Role, SessionRecord,
    SessionRole, TurnState, WorkAccessMode,
};

use super::observer::persist_index;
use super::{
    ChatLine, Harness, Ordering, ResumedSubmission, UiState, lock, now_ms,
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
/// Lock ordering: always a leaf lock under `UiState::router_inboxes`. Never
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
    state: &UiState,
    router_id: &str,
    event: WorkEvent,
) {
    tracing::info!(
        target: "flowy.timeline",
        event = "worker_committed",
        work_id = %event.worker_id,
        submission_id = event.submission_id.as_deref().unwrap_or(""),
        origin_message_id = event.origin_message_id.as_deref().unwrap_or(""),
        root_session_id = %router_id,
        kind = ?event.kind,
        result_key = event.result_key.as_deref().unwrap_or(""),
        "worker committed event into router inbox"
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

pub(super) fn clear_announcement_in_flight(state: &UiState, router_id: &str) {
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
    harness: &Arc<Harness>,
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
            if !batch.is_empty()
                && let Some(engine) = lock(&harness.engine).clone()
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
    harness: &Arc<Harness>,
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
    harness: &Arc<Harness>,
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
        ChatLine::Assistant { text } if !text.trim().is_empty() => {
            Some(text.clone())
        }
        _ => None,
    })
}

impl Harness {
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
                && engine
                    .with_session(router_id, |r| {
                        r.question_results
                            .iter()
                            .any(|item| &item.result_key == existing_key)
                    })
                    .unwrap_or(false)
            {
                keys_to_mark.push(existing_key.clone());
                continue;
            }
            let is_error = event.kind == WorkEventKind::Failed;
            let error_hint = is_error.then_some("chat.status_error");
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
        || matches!(
            message.source,
            MessageSource::CardResume
                | MessageSource::SystemEvent { .. }
                | MessageSource::Tool { .. }
        )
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

/// Extract the settled Worker's output strictly scoped to `submission_id` so
/// earlier or later revisions on the same Worker never cross-contaminate.
pub(super) fn extract_worker_submission_output(
    worker_rec: &SessionRecord,
    live_lines: Option<&[ChatLine]>,
    submission_id: Option<&str>,
) -> Option<(String, Vec<String>)> {
    let messages = &worker_rec.messages;
    let slice = match submission_id {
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
        None => messages.as_slice(),
    };
    let mut body = slice
        .iter()
        .rev()
        .filter(|m| m.role == Role::Assistant)
        .map(flowy_agent_core::Message::text)
        .map(|t| t.trim().to_owned())
        .find(|t| !t.is_empty() && !is_control_signal_text(t));

    if body.is_none() && submission_id.is_none() {
        body = live_lines
            .and_then(last_assistant_text)
            .map(|t| t.trim().to_owned())
            .filter(|t| !t.is_empty() && !is_control_signal_text(t));
    }

    let mut artifact_ids = Vec::new();
    for commit in &worker_rec.delivery_commits {
        let matches_sub =
            submission_id.is_none_or(|sub| commit.submission_id == sub);
        if matches_sub && commit.completed_successfully {
            for aid in &commit.artifact_ids {
                if !artifact_ids.contains(aid) {
                    artifact_ids.push(aid.clone());
                }
            }
        }
    }

    let text = body.unwrap_or_default();
    if text.is_empty() && artifact_ids.is_empty() {
        None
    } else {
        Some((text, artifact_ids))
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

fn strip_generated_work_ids(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0_usize;
    while i < bytes.len() {
        if text[i..].starts_with("work_id") {
            let after_kw = i + "work_id".len();
            let mut cursor = after_kw;
            while cursor < bytes.len()
                && matches!(bytes[cursor], b' ' | b':' | b'=')
            {
                cursor += 1;
            }
            if cursor < bytes.len() && text[cursor..].starts_with("w-") {
                let mut end = cursor + 2;
                while end < bytes.len() && bytes[end].is_ascii_digit() {
                    end += 1;
                }
                if end.saturating_sub(cursor + 2) >= 10
                    && !bytes.get(end).is_some_and(|b| {
                        b.is_ascii_alphanumeric() || *b == b'_'
                    })
                {
                    while out.ends_with(' ') {
                        out.pop();
                    }
                    i = trim_matched_empty_parens(&mut out, text, end);
                    continue;
                }
            }
        }
        if text[i..].starts_with("w-")
            && !out
                .as_bytes()
                .last()
                .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
        {
            let mut end = i + 2;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            if end.saturating_sub(i + 2) >= 10
                && !bytes
                    .get(end)
                    .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
            {
                while out.ends_with(' ') {
                    out.pop();
                }
                i = trim_matched_empty_parens(&mut out, text, end);
                continue;
            }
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
        let cleaned = stripped.replace("  ", " ").trim_end().to_owned();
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

#[must_use]
pub(super) fn render_question_result_text(
    rec: &QuestionResultRecord,
) -> String {
    let body = sanitize_user_facing_text(rec.body.trim());
    let clean_title = sanitize_user_facing_text(rec.worker_title.trim());
    let title = clean_title.trim();
    if title.is_empty()
        || is_generated_work_id(title)
        || body.starts_with(&format!("**{title}**"))
    {
        body
    } else if body.is_empty() {
        format!("**{title}**")
    } else {
        format!("**{title}**\n\n{body}")
    }
}

pub(super) fn commit_worker_question_result(
    engine: &Engine,
    state: &UiState,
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
    let (extracted_body, artifact_ids) = if input.is_error {
        let msg = input
            .error_body
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("chat.status_error");
        (msg.to_owned(), Vec::new())
    } else {
        let Some(output) = extract_worker_submission_output(
            &worker_rec,
            live_lines.as_deref(),
            input.submission_id,
        ) else {
            return Ok(None);
        };
        output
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
    let legacy_fallback = origin_message_id.is_none();
    let result_key = effective_receipt_id
        .as_ref()
        .map(|rid| format!("receipt:{rid}"))
        .or_else(|| input.submission_id.map(|sub| format!("sub:{sub}")))
        .unwrap_or_else(|| format!("worker:{}", input.worker_id));
    let has_later =
        has_later_visible_user(&router_rec, origin_message_id.as_deref());
    let (sources, data_timestamp, missing_items) = if input.is_error {
        (Vec::new(), None, Vec::new())
    } else {
        extract_result_evidence(&extracted_body)
    };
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
        is_error: input.is_error,
        updated_at_ms: now_ms(),
        legacy_fallback,
        delivered_to_chat: has_later,
        delivered_via_router_message: false,
        delivered_router_message_id: None,
    };
    if engine.record_question_result(input.router_id, record.clone())? {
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
    harness: &Harness,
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

fn reconcile_successful_announcement(
    harness: &Harness,
    engine: &Engine,
    router_id: &str,
    batch: &[WorkEvent],
    reply_submission: Option<&str>,
) {
    let Some(router_rec) = engine.session(router_id) else {
        return;
    };
    let reply = reply_submission
        .and_then(|submission| router_rec.messages.iter().position(|message| {
            message.id == submission
                && matches!(&message.source, MessageSource::SystemEvent { event_kind }
                    if event_kind == "work_event_batch")
        }))
        .and_then(|start| {
            router_rec.messages[start + 1..].iter()
                .take_while(|message| message.role != Role::User)
                .filter(|message| message.role == Role::Assistant)
                .last()
        });
    let mut keys_via_router = Vec::new();
    let mut keys_for_slot = Vec::new();
    for ev in batch {
        if !matches!(ev.kind, WorkEventKind::Completed | WorkEventKind::Failed)
        {
            continue;
        }
        if ev.contract_revision.is_some_and(|ev_ver| {
            engine
                .current_task_version(&ev.worker_id)
                .is_some_and(|cur| ev_ver < cur)
        }) {
            continue;
        }
        let matching = result_for_event(&router_rec, ev);
        let Some(rec) = matching else {
            continue;
        };
        let is_earlier = has_later_visible_user(
            &router_rec,
            rec.origin_message_id.as_deref(),
        );
        let reply_carries_result = reply.is_some_and(|message| {
            let text = message.text();
            let body = sanitize_user_facing_text(rec.body.trim());
            !body.trim().is_empty()
                && sanitize_user_facing_text(&text).contains(body.trim())
                && rec.sources.iter().all(|source| text.contains(source))
        });
        if is_earlier || !reply_carries_result {
            keys_for_slot.push(rec.result_key.clone());
        } else {
            keys_via_router.push(rec.result_key.clone());
        }
    }
    if !keys_via_router.is_empty() {
        let _ = engine.mark_question_results_delivered(
            router_id,
            &keys_via_router,
            true,
            reply.map(|message| message.id.as_str()),
        );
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
        delivered_via_router = keys_via_router.len(),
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
    let mut active_running = 0_usize;
    let mut waiting_user = 0_usize;
    for work in works {
        if matches!(work.state.as_str(), "running" | "queued" | "retrying") {
            active_running += 1;
        }
        if work.state == "waiting_for_user" || !work.pending_cards.is_empty() {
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

pub(super) fn batch_needs_stage_synthesis(
    works: &[super::router::ChildWorkSummary],
    router_rec: Option<&SessionRecord>,
    events: &[WorkEvent],
) -> bool {
    let (active_running, waiting_user) = sibling_work_counts(works);
    if events.len() > 1
        || active_running > 0
        || waiting_user > 0
        || events
            .iter()
            .any(|event| event.kind == WorkEventKind::Failed)
    {
        return true;
    }
    for event in events {
        if let Some(work) = works.iter().find(|w| w.work_id == event.worker_id)
            && (!work.delivered_artifact_ids.is_empty()
                || !work.missing_items.is_empty())
        {
            return true;
        }
        if let Some(rec) =
            router_rec.and_then(|router| result_for_event(router, event))
            && (!rec.artifact_ids.is_empty()
                || !rec.missing_items.is_empty()
                || rec.body.trim().is_empty())
        {
            return true;
        }
    }
    false
}

/// Format `[WorkEventBatch]` ONLY after re-reading each Worker's authoritative
/// current state and `contract_revision`, ensuring delayed older-revision
/// events can never overwrite or misrepresent a newer revision.
fn format_work_event_batch(
    harness: &Harness,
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
                    work.state,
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

/// Schedule an asynchronous flush for `router_id` enforcing strict priority:
/// 1. Never auto-run during shutdown, when Router is busy, or while Router is
///    parked in `WaitingForUser` awaiting a choice card.
/// 2. Durable FIFO `pending_router_followups` strictly preempts `WorkEventBatch`.
/// 3. Coalesced `WorkEventBatch` runs only when follow-ups are empty,
///    `autonomous_drain` is enabled, no announcement is already in flight,
///    and no retry backoff is pending.
pub(super) fn schedule_router_inbox_flush(
    harness: &Arc<Harness>,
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
                None,
                followup.reply_to_object_id.as_deref(),
                Some(ResumedSubmission {
                    skip_contract_evolve: true,
                    skip_push_user_line: false,
                    bypass_busy_queue: true,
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
            return;
        };
        park_readonly_file_disambiguations(&harness, &router_id, &mut drained);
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

/// If a settled `ReadOnly` Worker discovered `>= 2` same-basename regular
/// workspace files for an originating user prompt expressing modification
/// intent, park a [`PendingCard::Disambiguation`] directly on the Router
/// anchored to `origin_message_id` (0 premature writes, skips unnecessary
/// `[WorkEventBatch]` LLM turn).
fn park_readonly_file_disambiguations(
    harness: &Arc<Harness>,
    router_id: &str,
    drained: &mut Vec<WorkEvent>,
) {
    let Some(engine) = lock(&harness.engine).clone() else {
        return;
    };
    let mut parked_any = false;
    let mut keys_to_mark: Vec<String> = Vec::new();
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
        let Some(router) = engine.session(router_id) else {
            return true;
        };
        let Some(worker) = engine.session(&event.worker_id) else {
            return true;
        };
        if worker.access_mode != WorkAccessMode::ReadOnly
            || worker.target_candidates.is_empty()
        {
            return true;
        }
        let origin_id = worker
            .target_candidates
            .values()
            .find_map(|c| c.origin_message_id.clone())
            .or_else(|| {
                event
                    .submission_id
                    .as_deref()
                    .and_then(|sub| worker.submission_attributions.get(sub))
                    .and_then(|a| a.origin_message_id.clone())
            });
        if let Some(ref oid) = origin_id
            && (router.resolved_target_locks.contains_key(oid)
                || router.pending_cards.iter().any(|card| {
                    router.card_origins.get(card.card_id()).map(String::as_str)
                        == Some(oid.as_str())
                }))
        {
            return true;
        }
        let prompt_text = origin_id
            .as_deref()
            .and_then(|oid| router.messages.iter().find(|m| m.id == oid))
            .map(Message::text)
            .or_else(|| {
                router
                    .messages
                    .iter()
                    .rev()
                    .find(|m| {
                        m.role == Role::User
                            && matches!(m.source, MessageSource::User)
                    })
                    .map(Message::text)
            })
            .unwrap_or_default();
        if prompt_text.trim().is_empty()
            || !super::target_scope::prompt_has_edit_intent(&prompt_text)
        {
            return true;
        }
        let cands: Vec<_> =
            worker.target_candidates.values().cloned().collect();
        let Some((_basename, group)) =
            super::target_scope::find_ambiguous_candidate_group(
                &cands,
                Some(&prompt_text),
            )
        else {
            return true;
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
        };
        if engine
            .park_pending_card_with_origin(router_id, card, None, origin_id)
            .is_err()
        {
            return true;
        }
        if let Some(key) = event.result_key.clone() {
            keys_to_mark.push(key);
        }
        parked_any = true;
        false
    });
    if !parked_any {
        return;
    }
    let now = now_ms();
    if !keys_to_mark.is_empty() {
        let _ = engine.mark_question_results_delivered(
            router_id,
            &keys_to_mark,
            false,
            None,
        );
    }
    if let Some(live) = lock(&harness.state.live).get_mut(router_id) {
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
    let _ = persist_index(&harness.state);
    harness.state.push_update(super::AgentUpdate::Session {
        id: router_id.to_owned(),
    });
    harness.state.push_update(super::AgentUpdate::Sessions);
}
