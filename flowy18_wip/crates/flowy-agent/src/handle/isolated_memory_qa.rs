//! Isolated one-shot memory Q&A execution, budget checks, and synchronous
//! pre-dispatch delivery gate (PR-6, `DM-18..21` & `DM-22f`).
//!
//! Never enters `Engine`, `AcceptanceQueue`, session JSONL, `index.json`,
//! auto-title, compaction, `PromptSubmission`, or Worker sessions.

use std::collections::{HashSet, VecDeque};
use std::fmt::{self, Write as _};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use flowy_agent_core::transport::send_isolated_oneshot_with_post_gate_hook;
use flowy_agent_core::{
    AcceptanceQueue, IsolatedOneShotError, IsolatedOneShotRequest,
    MESSAGE_OVERHEAD, ModelRoute, ReceiptState, SessionRole, TurnState,
    estimate_text_tokens, generate_turn_id, output_reserve_tokens,
    types::CancelToken,
};
use flowy_memory::{
    ConfirmedMemoryRef, DialogueScope, MAX_DIALOGUE_PREVIEW_ITEMS, MemoryError,
    MemoryItem, MemoryService, MemoryUsageOutcome, ReserveUsageInput,
    SettleUsageInput,
};

use crate::config::LlmConfig;

use super::{
    AgentHandle, AgentRuntime, BASE_BEHAVIOR_PROMPT, lock, model_route,
};

/// Hard Unicode-scalar ceiling for the rendered `<user_memory_reference>` block
/// including opening/closing tags and separators. Never truncates.
pub const MAX_ISOLATED_QA_MEMORY_CHARS: usize = 3_000;

/// Maximum number of confirmed items per isolated one-shot memory Q&A call.
pub const MAX_ISOLATED_QA_ITEMS: usize = MAX_DIALOGUE_PREVIEW_ITEMS;

/// Default wall-clock timeout for one isolated Q&A HTTP round-trip.
pub const DEFAULT_ISOLATED_QA_TIMEOUT: Duration = Duration::from_secs(90);

const MAX_CONSUMED_OPERATION_IDS: usize = 1_024;
const MAX_OPERATION_ID_CHARS: usize = 128;

/// Snapshot of the destination provider/endpoint/model shown in the
/// confirmation dialog. Must still match live `LlmConfig` at the final gate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IsolatedQaDestination {
    pub provider: String,
    pub base_url: String,
    pub model: String,
    pub context_window: u64,
    pub max_tokens: u64,
}

impl IsolatedQaDestination {
    #[must_use]
    pub fn from_config(config: &LlmConfig) -> Self {
        Self {
            provider: config.provider.clone(),
            base_url: config.base_url.clone(),
            model: config.model.clone(),
            context_window: config.context_window,
            max_tokens: config.max_tokens,
        }
    }

    #[must_use]
    fn matches_config(&self, config: &LlmConfig) -> bool {
        self.provider == config.provider
            && self.base_url == config.base_url
            && self.model == config.model
            && self.context_window == config.context_window
            && self.max_tokens == config.max_tokens
    }

    /// Safe human-facing host + model summary (never embeds credentials).
    #[must_use]
    pub fn display_summary(&self) -> String {
        let trimmed = self.base_url.trim();
        let host = trimmed.split_once("://").map_or(trimmed, |(_, rest)| {
            let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
            auth.rsplit_once('@').map_or(auth, |(_, h)| h)
        });
        if self.model.trim().is_empty() {
            format!("{} ({host})", self.provider)
        } else {
            format!("{} / {} ({host})", self.provider, self.model)
        }
    }
}

/// Caller-confirmed request for one isolated memory Q&A round-trip.
///
/// Intentionally does NOT implement `Serialize` or `Deserialize`, and redacts
/// the question text from `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub struct IsolatedMemoryQaRequest {
    pub operation_id: String,
    pub session_id: String,
    pub expected_matter_id: Option<String>,
    pub scope: DialogueScope,
    pub expected_service_epoch: u64,
    pub expected_route_revision: u64,
    pub expected_destination: IsolatedQaDestination,
    pub question: String,
    pub items: Vec<ConfirmedMemoryRef>,
    pub timeout: Duration,
}

impl fmt::Debug for IsolatedMemoryQaRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IsolatedMemoryQaRequest")
            .field("operation_id", &self.operation_id)
            .field("session_id", &self.session_id)
            .field("expected_matter_id", &self.expected_matter_id)
            .field("scope", &self.scope)
            .field("expected_service_epoch", &self.expected_service_epoch)
            .field("expected_route_revision", &self.expected_route_revision)
            .field("question_len", &self.question.len())
            .field("item_count", &self.items.len())
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

/// Completed ephemeral isolated answer (never persisted to history/drafts/logs).
#[derive(Clone, PartialEq, Eq)]
pub struct IsolatedMemoryQaOutcome {
    pub turn_id: String,
    pub answer: String,
    pub usage_settled: bool,
}

impl fmt::Debug for IsolatedMemoryQaOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IsolatedMemoryQaOutcome")
            .field("turn_id", &self.turn_id)
            .field("answer_len", &self.answer.len())
            .field("usage_settled", &self.usage_settled)
            .finish()
    }
}

/// Token budget diagnostics when the complete isolated request exceeds the
/// destination model's declared `context_window`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IsolatedQaTokenBudget {
    pub estimated_tokens: usize,
    pub output_reserve: usize,
    pub total_tokens: usize,
    pub context_window: usize,
}

/// Honest outcome error distinguishing guaranteed-0-POST rejections from
/// post-dispatch states (`ProviderRejected`, `DeliveryUnknown`,
/// `CancelledAfterDispatch`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IsolatedQaError {
    /// Rejected before the irreversible gate — guaranteed 0 POST sent.
    NotSent {
        notice_key: &'static str,
        reason: &'static str,
    },
    /// Same `operation_id` was already accepted (e.g. double-click) — 0 POST.
    DuplicateOperation,
    /// Another isolated Q&A attempt is already in flight — 0 POST.
    AlreadyInFlight,
    /// Rendered memory reference block exceeds `MAX_ISOLATED_QA_MEMORY_CHARS` — 0 POST.
    MemoryBudgetExceeded { chars: usize, limit: usize },
    /// Complete request + output reserve exceeds model `context_window` — 0 POST.
    ContextWindowExceeded(IsolatedQaTokenBudget),
    /// Confirmed items, revisions, scope, or displayed content changed — 0 POST.
    SelectionChanged,
    /// Usage reservation in `MemoryService` failed before delivery — 0 POST.
    ReservationFailed(&'static str),
    /// Destination returned an explicit non-200 HTTP status (`3xx`/`4xx`/`5xx`).
    ProviderRejected { turn_id: String, status: u16 },
    /// Post-dispatch disconnect, timeout, or invalid/incomplete body.
    /// `memory_usage` remains `unknown` — never retried, never reported as success or unsent.
    DeliveryUnknown {
        turn_id: String,
        reason: &'static str,
    },
    /// Cancelled after passing the final gate. At most 1 POST may have reached
    /// the peer; `memory_usage` remains `unknown` and retraction is NEVER claimed.
    CancelledAfterDispatch { turn_id: String },
}

impl IsolatedQaError {
    #[must_use]
    pub const fn notice_key(&self) -> &'static str {
        match self {
            Self::NotSent { notice_key, .. } => notice_key,
            Self::DuplicateOperation | Self::AlreadyInFlight => {
                "memory.qa_already_running"
            }
            Self::MemoryBudgetExceeded { .. } => "memory.qa_budget_exceeded",
            Self::ContextWindowExceeded(_) => "memory.qa_context_exceeded",
            Self::SelectionChanged => "memory.qa_selection_changed",
            Self::ReservationFailed(_) => "memory.qa_reserve_failed",
            Self::ProviderRejected { .. } => "memory.qa_provider_rejected",
            Self::DeliveryUnknown { .. } => "memory.qa_delivery_unknown",
            Self::CancelledAfterDispatch { .. } => {
                "memory.qa_cancelled_after_send"
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PermitState {
    Armed,
    Dispatched,
    Cancelled,
}

struct ActiveAttempt {
    operation_id: String,
    session_id: String,
    cancel: CancelToken,
    permit: PermitState,
}

#[derive(Default)]
struct IsolatedQaGateInner {
    consumed_ops: HashSet<String>,
    consumed_order: VecDeque<String>,
    active: Option<ActiveAttempt>,
}

/// Strict leaf lock coordinating single-use `operation_id` deduplication,
/// single in-flight isolated Q&A exclusivity, and `Armed -> Dispatched | Cancelled`
/// permit transitions.
#[derive(Default)]
pub(super) struct IsolatedQaGate {
    inner: Mutex<IsolatedQaGateInner>,
}

impl IsolatedQaGate {
    fn arm(
        &self,
        operation_id: &str,
        session_id: &str,
    ) -> Result<CancelToken, IsolatedQaError> {
        let mut guard = lock(&self.inner);
        if guard.consumed_ops.contains(operation_id) {
            return Err(IsolatedQaError::DuplicateOperation);
        }
        if guard.active.is_some() {
            return Err(IsolatedQaError::AlreadyInFlight);
        }
        guard.consumed_ops.insert(operation_id.to_owned());
        guard.consumed_order.push_back(operation_id.to_owned());
        while guard.consumed_ops.len() > MAX_CONSUMED_OPERATION_IDS {
            if let Some(oldest) = guard.consumed_order.pop_front() {
                guard.consumed_ops.remove(&oldest);
            } else {
                break;
            }
        }
        let cancel = CancelToken::new();
        guard.active = Some(ActiveAttempt {
            operation_id: operation_id.to_owned(),
            session_id: session_id.to_owned(),
            cancel: cancel.clone(),
            permit: PermitState::Armed,
        });
        drop(guard);
        Ok(cancel)
    }

    fn consume_permit(&self, operation_id: &str) -> Result<(), &'static str> {
        let mut guard = lock(&self.inner);
        let Some(active) = guard.active.as_mut() else {
            return Err("no_active_attempt");
        };
        if active.operation_id != operation_id {
            return Err("operation_mismatch");
        }
        if active.permit != PermitState::Armed || active.cancel.is_cancelled() {
            active.permit = PermitState::Cancelled;
            return Err("cancelled");
        }
        active.permit = PermitState::Dispatched;
        drop(guard);
        Ok(())
    }

    pub(super) fn cancel_all(&self) -> bool {
        let mut guard = lock(&self.inner);
        if let Some(active) = guard.active.as_mut() {
            if active.permit == PermitState::Armed {
                active.permit = PermitState::Cancelled;
            }
            active.cancel.cancel();
            true
        } else {
            false
        }
    }

    pub(super) fn cancel_for_session(&self, session_id: &str) -> bool {
        let mut guard = lock(&self.inner);
        if let Some(active) = guard.active.as_mut()
            && active.session_id == session_id
        {
            if active.permit == PermitState::Armed {
                active.permit = PermitState::Cancelled;
            }
            active.cancel.cancel();
            true
        } else {
            false
        }
    }

    fn release(&self, operation_id: &str) {
        let mut guard = lock(&self.inner);
        if guard
            .active
            .as_ref()
            .is_some_and(|a| a.operation_id == operation_id)
            && let Some(active) = guard.active.take()
        {
            active.cancel.cancel();
        }
    }
}

struct ActiveAttemptGuard {
    runtime: Arc<AgentRuntime>,
    operation_id: String,
}

impl Drop for ActiveAttemptGuard {
    fn drop(&mut self) {
        self.runtime.state.isolated_qa.release(&self.operation_id);
    }
}

fn format_memory_reference_block(items: &[MemoryItem]) -> String {
    let mut out = String::from("<user_memory_reference authority=\"none\">\n");
    for (idx, item) in items.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        let _ = writeln!(
            out,
            "[{}] [{}] {}",
            idx + 1,
            item.category.as_str(),
            item.title
        );
        out.push_str(&item.body);
        out.push('\n');
    }
    out.push_str("</user_memory_reference>");
    out
}

/// Exact Unicode-scalar length of the rendered dynamic-tail memory block
/// (including tags and separators) used by both confirmation UI and delivery gate.
#[must_use]
pub fn count_isolated_qa_memory_chars(items: &[MemoryItem]) -> usize {
    if items.is_empty() {
        return 0;
    }
    format_memory_reference_block(items).chars().count()
}

/// Renders the verified, ordered `1..=5` memory items into the non-authoritative
/// dynamic tail block (`title`, `category`, `body` ONLY — never `source_excerpt`).
///
/// Rejects without truncation when the rendered block exceeds
/// [`MAX_ISOLATED_QA_MEMORY_CHARS`] (`3000` Unicode scalars).
pub fn render_isolated_qa_memory_block(
    items: &[MemoryItem],
) -> Result<String, IsolatedQaError> {
    if items.is_empty() || items.len() > MAX_ISOLATED_QA_ITEMS {
        return Err(IsolatedQaError::NotSent {
            notice_key: "memory.qa_invalid_selection",
            reason: "item_count_out_of_range",
        });
    }
    let rendered = format_memory_reference_block(items);
    let chars = rendered.chars().count();
    if chars > MAX_ISOLATED_QA_MEMORY_CHARS {
        return Err(IsolatedQaError::MemoryBudgetExceeded {
            chars,
            limit: MAX_ISOLATED_QA_MEMORY_CHARS,
        });
    }
    Ok(rendered)
}

/// Builds the full user-turn payload (`question` + dynamic-tail memory block)
/// and returns the static system prefix (`BASE_BEHAVIOR_PROMPT`).
#[must_use]
pub fn compose_isolated_qa_prompts(
    question: &str,
    memory_block: &str,
) -> (&'static str, String) {
    (
        BASE_BEHAVIOR_PROMPT,
        format!("{question}\n\n{memory_block}"),
    )
}

/// Convenience wrapper checking complete isolated-request tokens against an
/// [`IsolatedQaDestination`] without requiring callers to import `ModelRoute`.
pub fn check_isolated_qa_destination_budget(
    system_prompt: &str,
    user_prompt: &str,
    dest: &IsolatedQaDestination,
) -> Result<IsolatedQaTokenBudget, IsolatedQaError> {
    let route = ModelRoute {
        provider: dest.provider.clone(),
        model: dest.model.clone(),
        base_url: dest.base_url.clone(),
        context_window: dest.context_window,
        max_tokens: dest.max_tokens,
        ..ModelRoute::default()
    };
    check_isolated_qa_token_budget(system_prompt, user_prompt, &route)
}

/// Estimates complete isolated-request tokens + output reserve and checks
/// against `route.context_window` (when `> 0`), reusing `flowy-agent-core`'s
/// CJK-aware budget helpers.
pub fn check_isolated_qa_token_budget(
    system_prompt: &str,
    user_prompt: &str,
    route: &ModelRoute,
) -> Result<IsolatedQaTokenBudget, IsolatedQaError> {
    let estimated_tokens = estimate_text_tokens(system_prompt)
        .saturating_add(MESSAGE_OVERHEAD)
        .saturating_add(estimate_text_tokens(user_prompt))
        .saturating_add(MESSAGE_OVERHEAD);
    let output_reserve =
        output_reserve_tokens(route.context_window, route.max_tokens);
    let total_tokens = estimated_tokens.saturating_add(output_reserve);
    let context_window =
        usize::try_from(route.context_window).unwrap_or(usize::MAX);
    let budget = IsolatedQaTokenBudget {
        estimated_tokens,
        output_reserve,
        total_tokens,
        context_window,
    };
    if route.context_window > 0 && total_tokens > context_window {
        return Err(IsolatedQaError::ContextWindowExceeded(budget));
    }
    Ok(budget)
}

fn validate_request_shape(
    req: &IsolatedMemoryQaRequest,
) -> Result<(), IsolatedQaError> {
    if req.operation_id.trim().is_empty()
        || req.operation_id.chars().count() > MAX_OPERATION_ID_CHARS
        || req.operation_id.contains('\0')
    {
        return Err(IsolatedQaError::NotSent {
            notice_key: "memory.qa_invalid_request",
            reason: "invalid_operation_id",
        });
    }
    if req.session_id.trim().is_empty() || req.session_id.contains('\0') {
        return Err(IsolatedQaError::NotSent {
            notice_key: "memory.qa_invalid_request",
            reason: "invalid_session_id",
        });
    }
    if req.question.trim().is_empty() || req.question.contains('\0') {
        return Err(IsolatedQaError::NotSent {
            notice_key: "notice.prompt_empty",
            reason: "empty_question",
        });
    }
    if req.items.is_empty() || req.items.len() > MAX_ISOLATED_QA_ITEMS {
        return Err(IsolatedQaError::NotSent {
            notice_key: "memory.qa_invalid_selection",
            reason: "item_count_out_of_range",
        });
    }
    let mut seen = HashSet::with_capacity(req.items.len());
    for item in &req.items {
        if item.item_id.trim().is_empty() || !seen.insert(item.item_id.as_str())
        {
            return Err(IsolatedQaError::NotSent {
                notice_key: "memory.qa_invalid_selection",
                reason: "duplicate_or_empty_item_id",
            });
        }
    }
    match &req.scope {
        DialogueScope::Global => {}
        DialogueScope::Matter { matter_id }
        | DialogueScope::MatterAndGlobal { matter_id } => {
            if req.expected_matter_id.as_deref() != Some(matter_id.as_str()) {
                return Err(IsolatedQaError::NotSent {
                    notice_key: "memory.qa_context_changed",
                    reason: "scope_matter_mismatch",
                });
            }
        }
    }
    Ok(())
}

/// Synchronous single-use permit acquired before spawning onto Tokio so any
/// cancellation or navigation before the first poll still hits `IsolatedQaGate`.
pub struct ArmedIsolatedQaPermit {
    guard: ActiveAttemptGuard,
    cancel: CancelToken,
    session_id: String,
}

impl fmt::Debug for ArmedIsolatedQaPermit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ArmedIsolatedQaPermit")
            .field("operation_id", &self.guard.operation_id)
            .field("session_id", &self.session_id)
            .field("cancelled", &self.cancel.is_cancelled())
            .finish()
    }
}

/// Snapshots child session IDs without holding `state.dispatch` or `memory.gate`.
fn snapshot_child_session_ids(
    runtime: &AgentRuntime,
    root_session_id: &str,
) -> HashSet<String> {
    let engine = lock(&runtime.engine).clone();
    engine.map_or_else(HashSet::new, |engine| {
        engine
            .child_sessions(root_session_id)
            .into_iter()
            .map(|child| child.id)
            .collect()
    })
}

/// Fail-closed check for active/queued `AcceptanceQueue` receipts belonging to
/// `root_session_id` or its children. Must be called outside `state.dispatch`
/// and `memory.gate` so disk I/O never runs under host dispatch locks.
fn ensure_no_queued_acceptance_receipt(
    runtime: &AgentRuntime,
    root_session_id: &str,
) -> Result<(), IsolatedQaError> {
    let child_ids = snapshot_child_session_ids(runtime, root_session_id);
    let visible = AcceptanceQueue::new(runtime.state.root.clone())
        .visible()
        .map_err(|_| IsolatedQaError::NotSent {
            notice_key: "memory.qa_session_not_idle",
            reason: "acceptance_queue_unreadable",
        })?;
    for (receipt, rstate) in visible {
        if !matches!(
            rstate,
            ReceiptState::Queued
                | ReceiptState::Running
                | ReceiptState::Retrying
        ) {
            continue;
        }
        let target = receipt
            .target_session_id
            .as_deref()
            .or(receipt.session_hint.as_deref());
        let belongs = receipt.router_session_id.as_deref()
            == Some(root_session_id)
            || target == Some(root_session_id)
            || target.is_some_and(|id| child_ids.contains(id));
        if belongs {
            return Err(IsolatedQaError::NotSent {
                notice_key: "memory.qa_session_not_idle",
                reason: "queued_acceptance_receipt",
            });
        }
    }
    Ok(())
}

/// Checks host eligibility strictly inside `state.dispatch` (caller holds lock).
fn validate_host_eligibility_locked(
    runtime: &AgentRuntime,
    req: &IsolatedMemoryQaRequest,
) -> Result<LlmConfig, IsolatedQaError> {
    if runtime.state.shutdown_requested.load(Ordering::Acquire) {
        return Err(IsolatedQaError::NotSent {
            notice_key: "memory.qa_context_changed",
            reason: "shutdown_requested",
        });
    }
    if runtime.service_epoch() != req.expected_service_epoch
        || runtime.route_revision() != req.expected_route_revision
    {
        return Err(IsolatedQaError::NotSent {
            notice_key: "memory.qa_context_changed",
            reason: "epoch_or_route_changed",
        });
    }
    let config = lock(&runtime.config).clone();
    if !req.expected_destination.matches_config(&config) {
        return Err(IsolatedQaError::NotSent {
            notice_key: "memory.qa_context_changed",
            reason: "destination_changed",
        });
    }
    if !config.uses_live() {
        return Err(IsolatedQaError::NotSent {
            notice_key: "notice.route_identity_unverified",
            reason: "no_live_credential",
        });
    }
    let Some(engine) = lock(&runtime.engine).clone() else {
        return Err(IsolatedQaError::NotSent {
            notice_key: "notice.agent_failed",
            reason: "engine_unavailable",
        });
    };
    if let Err(notice_key) =
        runtime.ensure_session_route_allowed(&req.session_id)
    {
        return Err(IsolatedQaError::NotSent {
            notice_key,
            reason: "route_not_allowed",
        });
    }
    let Some(session_check) = engine.with_session(&req.session_id, |rec| {
        if rec.role != SessionRole::Router || rec.root_session_id.is_some() {
            return Err("not_router_root");
        }
        if rec.archived {
            return Err("session_archived");
        }
        if matches!(rec.status, TurnState::Running | TurnState::WaitingForUser)
        {
            return Err("session_busy_state");
        }
        if !rec.pending_cards.is_empty()
            || rec.pending_card_resolution.is_some()
            || !rec.pending_card_resolutions.is_empty()
        {
            return Err("pending_cards");
        }
        if !rec.pending_router_followups.is_empty() {
            return Err("pending_followups");
        }
        if rec.matter_id != req.expected_matter_id {
            return Err("matter_changed");
        }
        Ok(())
    }) else {
        return Err(IsolatedQaError::NotSent {
            notice_key: "memory.qa_context_changed",
            reason: "session_missing",
        });
    };
    if let Err(reason) = session_check {
        let notice_key = match reason {
            "not_router_root" | "session_archived" | "matter_changed" => {
                "memory.qa_context_changed"
            }
            _ => "memory.qa_session_not_idle",
        };
        return Err(IsolatedQaError::NotSent { notice_key, reason });
    }
    if engine.is_active(&req.session_id) {
        return Err(IsolatedQaError::NotSent {
            notice_key: "memory.qa_session_not_idle",
            reason: "engine_active",
        });
    }
    let mut child_ids = HashSet::new();
    for child in engine.child_sessions(&req.session_id) {
        if engine.is_active(&child.id)
            || matches!(
                child.status,
                TurnState::Running | TurnState::WaitingForUser
            )
        {
            return Err(IsolatedQaError::NotSent {
                notice_key: "memory.qa_session_not_idle",
                reason: "active_child_worker",
            });
        }
        if !child.pending_cards.is_empty()
            || child.pending_card_resolution.is_some()
            || !child.pending_card_resolutions.is_empty()
        {
            return Err(IsolatedQaError::NotSent {
                notice_key: "memory.qa_session_not_idle",
                reason: "pending_child_cards",
            });
        }
        child_ids.insert(child.id);
    }
    {
        let live = lock(&runtime.state.live);
        let Some(entry) = live.get(&req.session_id) else {
            return Err(IsolatedQaError::NotSent {
                notice_key: "memory.qa_context_changed",
                reason: "live_session_missing",
            });
        };
        if entry.role != SessionRole::Router
            || entry.archived
            || entry.matter_id != req.expected_matter_id
        {
            return Err(IsolatedQaError::NotSent {
                notice_key: "memory.qa_context_changed",
                reason: "live_session_changed",
            });
        }
        if entry.status.is_busy() {
            return Err(IsolatedQaError::NotSent {
                notice_key: "memory.qa_session_not_idle",
                reason: "live_session_busy",
            });
        }
        for (sid, live_child) in live.iter() {
            if (child_ids.contains(sid)
                || live_child.root_session_id.as_deref()
                    == Some(req.session_id.as_str()))
                && live_child.status.is_busy()
            {
                return Err(IsolatedQaError::NotSent {
                    notice_key: "memory.qa_session_not_idle",
                    reason: "active_child_worker",
                });
            }
        }
    }
    if lock(&runtime.state.active).as_deref() != Some(req.session_id.as_str()) {
        return Err(IsolatedQaError::NotSent {
            notice_key: "memory.qa_context_changed",
            reason: "active_session_changed",
        });
    }
    let has_claim = lock(&runtime.state.active_claims).values().any(|claim| {
        claim.session_id == req.session_id
            || child_ids.contains(&claim.session_id)
    });
    if has_claim {
        return Err(IsolatedQaError::NotSent {
            notice_key: "memory.qa_session_not_idle",
            reason: "active_acceptance_claim",
        });
    }
    Ok(config)
}

#[cfg(test)]
#[derive(Clone, Default)]
pub(super) struct IsolatedQaTestHooks {
    pub(super) before_reserve: Option<Arc<dyn Fn() + Send + Sync>>,
    pub(super) after_reserve: Option<Arc<dyn Fn() + Send + Sync>>,
    pub(super) before_gate: Option<Arc<dyn Fn() + Send + Sync>>,
    pub(super) after_gate: Option<Arc<dyn Fn() + Send + Sync>>,
}

async fn settle_best_effort(
    memory: &MemoryService,
    item_ids: Vec<String>,
    turn_id: &str,
    session_id: &str,
    outcome: MemoryUsageOutcome,
) -> bool {
    memory
        .settle_memory_usage(SettleUsageInput {
            item_ids,
            turn_id: turn_id.to_owned(),
            session_id: session_id.to_owned(),
            outcome,
        })
        .await
        .is_ok()
}

fn map_reserve_error(err: MemoryError) -> IsolatedQaError {
    match err {
        MemoryError::Conflict { .. } | MemoryError::NotFound => {
            IsolatedQaError::SelectionChanged
        }
        MemoryError::Validation { .. } | MemoryError::InvalidScope { .. } => {
            IsolatedQaError::NotSent {
                notice_key: "memory.qa_invalid_selection",
                reason: "invalid_reserve_input",
            }
        }
        _ => IsolatedQaError::ReservationFailed("memory_store_error"),
    }
}

impl AgentHandle {
    /// Returns the live destination snapshot for displaying in the confirmation
    /// dialog prior to [`Self::run_isolated_memory_qa`].
    #[must_use]
    pub fn isolated_qa_destination(&self) -> IsolatedQaDestination {
        IsolatedQaDestination::from_config(&self.current_config())
    }

    /// Cancels any active isolated one-shot memory Q&A attempt. If cancelled
    /// before the final gate, guaranteed 0 POST; if after, at most 1 POST and
    /// `memory_usage` stays `unknown`.
    pub fn cancel_isolated_memory_qa(&self) -> bool {
        self.inner.state.isolated_qa.cancel_all()
    }

    /// Synchronously arms the single-flight, single-use permit for
    /// `(operation_id, session_id)` prior to spawning onto Tokio.
    pub fn arm_isolated_memory_qa(
        &self,
        operation_id: &str,
        session_id: &str,
    ) -> Result<ArmedIsolatedQaPermit, IsolatedQaError> {
        if operation_id.trim().is_empty()
            || operation_id.chars().count() > MAX_OPERATION_ID_CHARS
            || operation_id.contains('\0')
            || session_id.trim().is_empty()
            || session_id.contains('\0')
        {
            return Err(IsolatedQaError::NotSent {
                notice_key: "memory.qa_invalid_request",
                reason: "invalid_arm_id",
            });
        }
        let cancel =
            self.inner.state.isolated_qa.arm(operation_id, session_id)?;
        Ok(ArmedIsolatedQaPermit {
            guard: ActiveAttemptGuard {
                runtime: Arc::clone(&self.inner),
                operation_id: operation_id.to_owned(),
            },
            cancel,
            session_id: session_id.to_owned(),
        })
    }

    /// Executes one user-confirmed isolated memory Q&A round-trip using a
    /// permit previously obtained from [`Self::arm_isolated_memory_qa`].
    pub async fn run_isolated_memory_qa_armed(
        &self,
        permit: ArmedIsolatedQaPermit,
        memory: &MemoryService,
        req: IsolatedMemoryQaRequest,
    ) -> Result<IsolatedMemoryQaOutcome, IsolatedQaError> {
        #[cfg(test)]
        {
            run_isolated_memory_qa_inner_armed(
                &self.inner,
                permit,
                memory,
                req,
                IsolatedQaTestHooks::default(),
            )
            .await
        }
        #[cfg(not(test))]
        {
            run_isolated_memory_qa_inner_armed(&self.inner, permit, memory, req)
                .await
        }
    }

    /// Executes one user-confirmed isolated memory Q&A round-trip.
    pub async fn run_isolated_memory_qa(
        &self,
        memory: &MemoryService,
        req: IsolatedMemoryQaRequest,
    ) -> Result<IsolatedMemoryQaOutcome, IsolatedQaError> {
        #[cfg(test)]
        {
            self.run_isolated_memory_qa_with_hooks(
                memory,
                req,
                IsolatedQaTestHooks::default(),
            )
            .await
        }
        #[cfg(not(test))]
        {
            run_isolated_memory_qa_inner(&self.inner, memory, req).await
        }
    }

    #[cfg(test)]
    pub(super) async fn run_isolated_memory_qa_with_hooks(
        &self,
        memory: &MemoryService,
        req: IsolatedMemoryQaRequest,
        hooks: IsolatedQaTestHooks,
    ) -> Result<IsolatedMemoryQaOutcome, IsolatedQaError> {
        run_isolated_memory_qa_inner(&self.inner, memory, req, hooks).await
    }
}

async fn run_isolated_memory_qa_inner(
    runtime: &Arc<AgentRuntime>,
    memory: &MemoryService,
    req: IsolatedMemoryQaRequest,
    #[cfg(test)] hooks: IsolatedQaTestHooks,
) -> Result<IsolatedMemoryQaOutcome, IsolatedQaError> {
    validate_request_shape(&req)?;

    // Reject duplicate operation_id or concurrent in-flight attempt first.
    let cancel = runtime
        .state
        .isolated_qa
        .arm(&req.operation_id, &req.session_id)?;
    let permit = ArmedIsolatedQaPermit {
        guard: ActiveAttemptGuard {
            runtime: Arc::clone(runtime),
            operation_id: req.operation_id.clone(),
        },
        cancel,
        session_id: req.session_id.clone(),
    };
    #[cfg(test)]
    {
        run_isolated_memory_qa_inner_armed(runtime, permit, memory, req, hooks)
            .await
    }
    #[cfg(not(test))]
    {
        run_isolated_memory_qa_inner_armed(runtime, permit, memory, req).await
    }
}

async fn run_isolated_memory_qa_inner_armed(
    runtime: &Arc<AgentRuntime>,
    permit: ArmedIsolatedQaPermit,
    memory: &MemoryService,
    req: IsolatedMemoryQaRequest,
    #[cfg(test)] hooks: IsolatedQaTestHooks,
) -> Result<IsolatedMemoryQaOutcome, IsolatedQaError> {
    let ArmedIsolatedQaPermit {
        guard: attempt_guard,
        cancel,
        session_id: armed_session_id,
    } = permit;
    if cancel.is_cancelled() {
        return Err(IsolatedQaError::NotSent {
            notice_key: "memory.qa_cancelled_before_send",
            reason: "cancelled_before_start",
        });
    }
    if attempt_guard.operation_id != req.operation_id
        || armed_session_id != req.session_id
    {
        return Err(IsolatedQaError::NotSent {
            notice_key: "memory.qa_invalid_request",
            reason: "permit_mismatch",
        });
    }
    validate_request_shape(&req)?;

    // Preflight host eligibility before touching memory.sqlite.
    // Disk-backed receipt check runs outside `state.dispatch`.
    ensure_no_queued_acceptance_receipt(runtime, &req.session_id)?;
    let config = {
        let _dispatch = lock(&runtime.state.dispatch);
        validate_host_eligibility_locked(runtime, &req)?
    };
    let initial_api_key = config.api_key.clone();
    if cancel.is_cancelled() {
        return Err(IsolatedQaError::NotSent {
            notice_key: "memory.qa_cancelled_before_send",
            reason: "cancelled_before_reserve",
        });
    }

    #[cfg(test)]
    if let Some(ref hook) = hooks.before_reserve {
        hook();
    }

    if cancel.is_cancelled() {
        return Err(IsolatedQaError::NotSent {
            notice_key: "memory.qa_cancelled_before_send",
            reason: "cancelled_before_reserve",
        });
    }

    let turn_id = generate_turn_id();
    let batch = memory
        .reserve_memory_usage(ReserveUsageInput {
            scope: req.scope.clone(),
            turn_id: turn_id.clone(),
            session_id: req.session_id.clone(),
            items: req.items.clone(),
        })
        .await
        .map_err(map_reserve_error)?;

    let item_ids: Vec<String> =
        batch.items.iter().map(|item| item.id.clone()).collect();

    #[cfg(test)]
    if let Some(ref hook) = hooks.after_reserve {
        hook();
    }

    let memory_block = match render_isolated_qa_memory_block(&batch.items) {
        Ok(block) => block,
        Err(err) => {
            let _ = settle_best_effort(
                memory,
                item_ids,
                &turn_id,
                &req.session_id,
                MemoryUsageOutcome::NotSent,
            )
            .await;
            return Err(err);
        }
    };
    let (system_prompt, user_prompt) =
        compose_isolated_qa_prompts(&req.question, &memory_block);

    let mut route = model_route(&config);
    route.turn_id = Some(turn_id.clone());
    route.session_id = Some(req.session_id.clone());

    if let Err(err) =
        check_isolated_qa_token_budget(system_prompt, &user_prompt, &route)
    {
        let _ = settle_best_effort(
            memory,
            item_ids,
            &turn_id,
            &req.session_id,
            MemoryUsageOutcome::NotSent,
        )
        .await;
        return Err(err);
    }

    let timeout = if req.timeout.is_zero() {
        DEFAULT_ISOLATED_QA_TIMEOUT
    } else {
        req.timeout
    };
    let oneshot_req = IsolatedOneShotRequest {
        route,
        api_key: config.api_key.clone(),
        system_prompt: system_prompt.to_owned(),
        user_prompt,
        max_tokens: (config.max_tokens > 0).then_some(config.max_tokens),
        timeout,
    };

    let gate_runtime = Arc::clone(runtime);
    let gate_memory = memory.clone();
    let gate_req = req.clone();
    let expected_mutation_epoch = batch.mutation_epoch;

    #[cfg(test)]
    let before_gate_hook = hooks.before_gate.clone();
    #[cfg(test)]
    let after_gate_hook = hooks.after_gate.clone();

    let commit_gate = move || -> Result<(), IsolatedQaError> {
        #[cfg(test)]
        if let Some(ref hook) = before_gate_hook {
            hook();
        }
        // Disk-backed receipt check runs outside `state.dispatch` and `memory.gate`.
        ensure_no_queued_acceptance_receipt(
            &gate_runtime,
            &gate_req.session_id,
        )?;
        // Global lock order: state.dispatch -> memory.gate -> engine -> live -> isolated_qa.
        let _dispatch = lock(&gate_runtime.state.dispatch);
        match gate_memory.with_delivery_gate(expected_mutation_epoch, || {
            let config_now =
                validate_host_eligibility_locked(&gate_runtime, &gate_req)?;
            if config_now.api_key != initial_api_key {
                return Err(IsolatedQaError::NotSent {
                    notice_key: "memory.qa_context_changed",
                    reason: "credential_changed",
                });
            }
            gate_runtime
                .state
                .isolated_qa
                .consume_permit(&gate_req.operation_id)
                .map_err(|reason| IsolatedQaError::NotSent {
                    notice_key: "memory.qa_cancelled_before_send",
                    reason,
                })
        }) {
            Ok(inner) => inner,
            Err(_) => Err(IsolatedQaError::SelectionChanged),
        }
    };

    let after_gate = move || {
        #[cfg(test)]
        if let Some(ref hook) = after_gate_hook {
            hook();
        }
    };

    let send_res = send_isolated_oneshot_with_post_gate_hook(
        &oneshot_req,
        &cancel,
        commit_gate,
        after_gate,
    )
    .await;

    match send_res {
        Ok(reply) => {
            let usage_settled = settle_best_effort(
                memory,
                item_ids,
                &turn_id,
                &req.session_id,
                MemoryUsageOutcome::Answered,
            )
            .await;
            Ok(IsolatedMemoryQaOutcome {
                turn_id,
                answer: reply.content,
                usage_settled,
            })
        }
        Err(IsolatedOneShotError::GateRejected(err)) => {
            let _ = settle_best_effort(
                memory,
                item_ids,
                &turn_id,
                &req.session_id,
                MemoryUsageOutcome::NotSent,
            )
            .await;
            Err(err)
        }
        Err(IsolatedOneShotError::CancelledBeforeGate) => {
            let _ = settle_best_effort(
                memory,
                item_ids,
                &turn_id,
                &req.session_id,
                MemoryUsageOutcome::NotSent,
            )
            .await;
            Err(IsolatedQaError::NotSent {
                notice_key: "memory.qa_cancelled_before_send",
                reason: "cancelled_before_gate",
            })
        }
        Err(IsolatedOneShotError::BuildFailed(reason)) => {
            let _ = settle_best_effort(
                memory,
                item_ids,
                &turn_id,
                &req.session_id,
                MemoryUsageOutcome::NotSent,
            )
            .await;
            Err(IsolatedQaError::NotSent {
                notice_key: "memory.qa_build_failed",
                reason,
            })
        }
        Err(IsolatedOneShotError::Rejected { status }) => {
            let _ = settle_best_effort(
                memory,
                item_ids,
                &turn_id,
                &req.session_id,
                MemoryUsageOutcome::Rejected,
            )
            .await;
            Err(IsolatedQaError::ProviderRejected { turn_id, status })
        }
        Err(IsolatedOneShotError::Uncertain(reason)) => {
            // Post-dispatch uncertain state stays `unknown` in memory_usage.
            Err(IsolatedQaError::DeliveryUnknown { turn_id, reason })
        }
        Err(IsolatedOneShotError::CancelledAfterDispatch) => {
            // Post-dispatch cancel stays `unknown`; never claim retraction.
            Err(IsolatedQaError::CancelledAfterDispatch { turn_id })
        }
    }
}
