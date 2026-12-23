//! `rpi_agent` turn lifecycle hooks: pre-tool approval gating, turn-stop &
//! guard evaluation, steering notices, deferred-tool activation, and unknown-tool hints.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use rpi_agent::{AgentMessage, AgentTool, BeforeToolCallResult};
use rpi_ai::types::{AssistantMessage, StopReason, UserContent, UserMessage};

use super::cycle_guard::{
    CycleGuard, CycleTrip, latest_assistant_turn_calls_and_outcomes,
};
use super::message_codec::{log_preview, now_ms};
use super::prompt_cache_fence::PromptCacheFence;
use super::same_error_breaker::{
    SameErrorTrip, breaker_log_target,
    should_trip_same_error_breaker_with_readonly,
};
use super::{PreToolDecision, PreToolHook};
use crate::invocation_telemetry::normalize_rpi_usage;
use crate::session::PendingCard;
use crate::tools::ActivatedToolSet;
use crate::types::CancelToken;

/// One host-owned steering message encourages synthesis before the hard cap.
pub(super) const TOOL_TURN_STEERING_AT: usize = 20;
pub(super) const TOOL_TURN_STEERING_TEXT: &str = "Turn 20 reached. Stop broad discovery. Use the evidence already collected. Reserve the remaining turns for synthesis and, if applicable, file writing, verification, and publishing. Only make one narrowly targeted check if a specific blocker remains.";

/// Final-turn notice asking the model to synthesize a grounded final answer.
pub(super) const TOOL_TURN_FINAL_TEXT: &str = "Final turn: read, search, and other discovery tools are no longer available. Reply now with your final answer using only the evidence already collected. State what you verified, and list anything you did not get to check or could not complete. Do not start new investigation.";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TurnMode {
    Standard,
    EphemeralRead,
}

fn next_approval_card_id(now: u64) -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!("approval-{now}-{}", NEXT.fetch_add(1, Ordering::Relaxed))
}

pub(super) fn build_before_tool_call(
    hook: Option<PreToolHook>,
    cancel_for_hook: CancelToken,
    suspended_card: Arc<Mutex<Option<PendingCard>>>,
    final_turn_active: Arc<AtomicBool>,
    read_only_tools: Arc<HashSet<String>>,
    mode: TurnMode,
) -> rpi_agent::hooks::BeforeToolCall {
    Arc::new(move |ctx, _signal| {
        if cancel_for_hook.is_cancelled() {
            return Box::pin(async {
                Some(BeforeToolCallResult {
                    block: true,
                    reason: Some(
                        "CANCELLED: turn was cancelled before tool execution"
                            .to_owned(),
                    ),
                    terminate: true,
                    args: None,
                })
            });
        }
        let already_suspended = suspended_card
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some();
        if already_suspended {
            return Box::pin(async {
                Some(BeforeToolCallResult {
                    block: true,
                    reason: Some(
                        "TOOL_APPROVAL_REQUIRED: turn suspended awaiting user confirmation"
                            .to_owned(),
                    ),
                    terminate: true,
                    args: None,
                })
            });
        }
        // The provider can send a tool block despite a text stop reason.
        // The loop executes such blocks before consulting the stop hook.
        if mode == TurnMode::EphemeralRead
            && ctx.assistant_message.stop_reason != StopReason::ToolUse
        {
            return Box::pin(async {
                Some(BeforeToolCallResult {
                    block: true,
                    reason: Some("EPHEMERAL_READ_INVALID_TOOL_STOP".into()),
                    terminate: true,
                    args: None,
                })
            });
        }
        if final_turn_active.load(Ordering::SeqCst)
            && read_only_tools.contains(&ctx.tool_call.name)
        {
            let blocked_name = ctx.tool_call.name.clone();
            return Box::pin(async move {
                Some(BeforeToolCallResult {
                    block: true,
                    reason: Some(format!(
                        "FINAL_TURN_READONLY_BLOCKED: read-only tool `{blocked_name}` is disabled on the final turn; synthesize your final answer using evidence already collected."
                    )),
                    terminate: false,
                    args: None,
                })
            });
        }
        let Some(hook) = hook.as_ref() else {
            return Box::pin(async { None });
        };
        let decision = hook(&ctx.tool_call.id, &ctx.tool_call.name, ctx.args);
        let tool_name = ctx.tool_call.name.clone();
        let suspended_card = Arc::clone(&suspended_card);
        let cancel = cancel_for_hook.clone();
        Box::pin(async move {
            let decision = match decision {
                PreToolDecision::Review(review) => review.resolve().await,
                other => other,
            };
            if cancel.is_cancelled()
                || suspended_card
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .is_some()
            {
                return Some(BeforeToolCallResult {
                    block: true,
                    reason: Some(
                        "STALE_APPROVAL: turn cancelled or suspended".into(),
                    ),
                    terminate: true,
                    args: None,
                });
            }
            match decision {
                PreToolDecision::Review(_) => Some(BeforeToolCallResult {
                    block: true,
                    reason: Some(
                        "STALE_APPROVAL: nested review rejected".into(),
                    ),
                    terminate: true,
                    args: None,
                }),
                PreToolDecision::Allow => None,
                PreToolDecision::Deny { reason } => {
                    Some(BeforeToolCallResult {
                        block: true,
                        reason: Some(reason),
                        terminate: false,
                        args: None,
                    })
                }
                PreToolDecision::Ask {
                    target_summary,
                    args_hash,
                    risk_reason,
                    command_preview,
                } => {
                    let now = u64::try_from(now_ms()).unwrap_or(0);
                    let card = PendingCard::ToolApproval {
                        card_id: next_approval_card_id(now),
                        created_at_ms: now,
                        tool_name,
                        target_summary,
                        args_hash,
                        risk_reason,
                        command_preview,
                    };
                    *suspended_card
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) =
                        Some(card);
                    Some(BeforeToolCallResult {
                            block: true,
                            reason: Some(
                                "TOOL_APPROVAL_REQUIRED: awaiting explicit user confirmation"
                                    .to_owned(),
                            ),
                            terminate: true,
                            args: None,
                        })
                }
                PreToolDecision::SuspendWithCard { card, reason } => {
                    *suspended_card
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner) =
                        Some(card);
                    Some(BeforeToolCallResult {
                        block: true,
                        reason: Some(reason),
                        terminate: true,
                        args: None,
                    })
                }
            }
        })
    })
}

pub(super) struct StopHookInputs {
    pub(super) mode: TurnMode,
    pub(super) max_turns: usize,
    pub(super) steering_at: usize,
    pub(super) final_at: usize,
    pub(super) stop_slot: Arc<Mutex<Option<PendingCard>>>,
    pub(super) cap_slot: Arc<AtomicBool>,
    pub(super) steering_pending: Arc<AtomicBool>,
    pub(super) steering_sent: Arc<AtomicBool>,
    pub(super) final_pending: Arc<AtomicBool>,
    pub(super) final_sent: Arc<AtomicBool>,
    pub(super) breaker_slot: Arc<Mutex<Option<SameErrorTrip>>>,
    pub(super) cycle_slot: Arc<Mutex<Option<CycleTrip>>>,
    pub(super) cycle_guard: Arc<Mutex<CycleGuard>>,
    pub(super) cache_fence: Arc<Mutex<PromptCacheFence>>,
    pub(super) evaluated_turns: Arc<AtomicUsize>,
    pub(super) normalized_readonly: Arc<HashSet<String>>,
    pub(super) committed_wal_seq: Option<Arc<dyn Fn() -> u64 + Send + Sync>>,
    pub(super) ledger_seq: Option<Arc<dyn Fn() -> u64 + Send + Sync>>,
}

pub(super) fn build_should_stop_hook(
    inputs: StopHookInputs,
) -> rpi_agent::hooks::ShouldStopAfterTurn {
    Arc::new(move |ctx| {
        let awaiting_approval = inputs
            .stop_slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some();
        let assistant_turns = ctx
            .new_messages
            .iter()
            .filter(|msg| matches!(msg, AgentMessage::Assistant(_)))
            .count();

        let prev_evaluated = inputs
            .evaluated_turns
            .swap(assistant_turns, Ordering::SeqCst);
        let mut cycle_trip = None;
        if assistant_turns > prev_evaluated {
            if let Some(last_assistant) =
                ctx.new_messages.iter().rev().find_map(|msg| match msg {
                    AgentMessage::Assistant(assistant) => Some(assistant),
                    _ => None,
                })
                && let Some(usage) = normalize_rpi_usage(&last_assistant.usage)
            {
                inputs
                    .cache_fence
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .record_usage(
                        usage.total_input,
                        usage.cache_read.unwrap_or(0),
                        usage.cache_write.unwrap_or(0),
                    );
            }

            if !awaiting_approval {
                let turn =
                    latest_assistant_turn_calls_and_outcomes(ctx.new_messages);
                let wal_seq =
                    inputs.committed_wal_seq.as_ref().map(|obs| obs());
                let ledger_seq = inputs.ledger_seq.as_ref().map(|obs| obs());
                cycle_trip = inputs
                    .cycle_guard
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .record_observed_turn(
                        &turn.calls,
                        &turn.outcomes,
                        wal_seq,
                        ledger_seq,
                        &turn.evidence,
                    );
            }
        }

        let hit_cap = assistant_turns >= inputs.max_turns;
        let last_needs_tool = ctx
            .new_messages
            .iter()
            .rev()
            .find_map(|msg| match msg {
                AgentMessage::Assistant(assistant) => {
                    Some(assistant.stop_reason == StopReason::ToolUse)
                }
                _ => None,
            })
            .unwrap_or(false);
        if inputs.mode == TurnMode::Standard
            && (inputs.steering_at..inputs.max_turns).contains(&assistant_turns)
            && last_needs_tool
            && !awaiting_approval
            && !inputs.steering_sent.load(Ordering::SeqCst)
        {
            inputs.steering_pending.store(true, Ordering::SeqCst);
        }
        if (inputs.final_at..inputs.max_turns).contains(&assistant_turns)
            && last_needs_tool
            && !awaiting_approval
            && !inputs.final_sent.load(Ordering::SeqCst)
        {
            inputs.final_pending.store(true, Ordering::SeqCst);
        }
        let same_error_trip = (!awaiting_approval && cycle_trip.is_none())
            .then(|| {
                should_trip_same_error_breaker_with_readonly(
                    ctx.new_messages,
                    &inputs.normalized_readonly,
                )
            })
            .flatten();

        if let Some(trip) = &cycle_trip {
            tracing::warn!(
                target: "flowy.prompt",
                stage = "run_turn",
                assistant_turns,
                detail = %trip.format_error(),
                "scaled cycle guard tripped; stopping submission loop"
            );
            *inputs
                .cycle_slot
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(trip.clone());
        }
        if let Some(trip) = &same_error_trip {
            tracing::warn!(
                target: "flowy.prompt",
                stage = "run_turn",
                assistant_turns,
                tool = %trip.tool_name,
                target = %log_preview(breaker_log_target(trip), 80),
                error_sig = %log_preview(&trip.error_sig, 120),
                streak = trip.streak,
                transient = trip.transient,
                "same-error zero-new-evidence circuit breaker tripped"
            );
            *inputs
                .breaker_slot
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                Some(trip.clone());
        }
        if hit_cap
            && last_needs_tool
            && !awaiting_approval
            && cycle_trip.is_none()
            && same_error_trip.is_none()
        {
            inputs.cap_slot.store(true, Ordering::SeqCst);
        }
        // A read can continue only after a genuine tool round.
        let end_read = inputs.mode == TurnMode::EphemeralRead
            && (!last_needs_tool || ctx.tool_results.is_empty());
        let stop = end_read
            || awaiting_approval
            || hit_cap
            || cycle_trip.is_some()
            || same_error_trip.is_some();
        Box::pin(async move { stop })
    })
}

pub(super) fn build_steering_hook(
    steering_pending: Arc<AtomicBool>,
    steering_sent: Arc<AtomicBool>,
    final_pending: Arc<AtomicBool>,
    final_sent: Arc<AtomicBool>,
) -> rpi_agent::hooks::GetSteeringMessages {
    Arc::new(move || {
        let pending = Arc::clone(&steering_pending);
        let sent = Arc::clone(&steering_sent);
        let final_pending = Arc::clone(&final_pending);
        let final_sent = Arc::clone(&final_sent);
        Box::pin(async move {
            let mut messages = Vec::new();
            if pending.swap(false, Ordering::SeqCst)
                && !sent.swap(true, Ordering::SeqCst)
            {
                messages.push(AgentMessage::User(UserMessage::new(
                    UserContent::Text(TOOL_TURN_STEERING_TEXT.into()),
                    now_ms(),
                )));
            }
            if final_pending.swap(false, Ordering::SeqCst)
                && !final_sent.swap(true, Ordering::SeqCst)
            {
                messages.push(AgentMessage::User(UserMessage::new(
                    UserContent::Text(TOOL_TURN_FINAL_TEXT.into()),
                    now_ms(),
                )));
            }
            messages
        })
    })
}

fn precedes_final_tool_turn(
    message: &AssistantMessage,
    new_messages: &[AgentMessage],
    final_at: usize,
    max_turns: usize,
) -> bool {
    let assistant_turns = new_messages
        .iter()
        .filter(|msg| matches!(msg, AgentMessage::Assistant(_)))
        .count();
    message.stop_reason == StopReason::ToolUse
        && (final_at..max_turns).contains(&assistant_turns)
}

pub(super) fn build_prepare_next_turn(
    initial_tools: &[Arc<dyn AgentTool>],
    deferred_tools: Vec<Arc<dyn AgentTool>>,
    activated: Option<ActivatedToolSet>,
    final_turn_active: Arc<AtomicBool>,
    active_tools_snapshot: Arc<Mutex<Vec<Arc<dyn AgentTool>>>>,
    final_at: usize,
    max_turns: usize,
) -> rpi_agent::hooks::PrepareNextTurn {
    let deferred = build_deferred_tools_hook(
        initial_tools,
        deferred_tools,
        activated,
        active_tools_snapshot,
    );
    Arc::new(move |ctx| {
        // Keep Breakpoint #1 `tools[]` byte-frozen on the final turn so L0 KV
        // cache never drifts; read-only tools are physically denied in
        // `before_tool_call` via `final_turn_active`.
        if precedes_final_tool_turn(
            ctx.message,
            ctx.new_messages,
            final_at,
            max_turns,
        ) {
            final_turn_active.store(true, Ordering::SeqCst);
        }
        let deferred_update = deferred.as_ref().map(|hook| hook(ctx));
        Box::pin(async move {
            match deferred_update {
                Some(pending) => pending.await,
                None => None,
            }
        })
    })
}

pub(super) fn unknown_tool_hint_hook() -> rpi_agent::hooks::AfterToolCall {
    Arc::new(|ctx, _signal| {
        let rewritten = ctx
            .is_error
            .then(|| unknown_tool_hint(&ctx))
            .flatten()
            .map(|text| rpi_agent::AfterToolCallResult {
                content: Some(vec![rpi_agent::TextContentOrImage::text(text)]),
                ..Default::default()
            });
        Box::pin(async move { rewritten })
    })
}

fn unknown_tool_hint(
    ctx: &rpi_agent::AfterToolCallContext<'_>,
) -> Option<String> {
    let requested = &ctx.tool_call.name;
    let original = format!("Tool {requested} not found");
    let is_not_found = ctx.result.content.iter().any(|block| {
        matches!(block, rpi_agent::TextContentOrImage::Text(text)
            if text.text == original)
    });
    if !is_not_found {
        return None;
    }
    let names: Vec<String> = ctx
        .context
        .tools
        .iter()
        .map(|tool| tool.schema().name.clone())
        .collect();
    if names.is_empty() {
        return Some(format!(
            "Tool `{requested}` is not available: no tools can be called now. Reply with your final answer."
        ));
    }
    let suggestion = names
        .iter()
        .find(|name| {
            name.starts_with(requested.as_str())
                || requested.starts_with(name.as_str())
        })
        .map_or_else(String::new, |name| format!(" Did you mean `{name}`?"));
    Some(format!(
        "Tool `{requested}` does not exist.{suggestion} Available tools: {}.",
        names.join(", ")
    ))
}

fn build_deferred_tools_hook(
    initial_tools: &[Arc<dyn AgentTool>],
    deferred_tools: Vec<Arc<dyn AgentTool>>,
    activated: Option<ActivatedToolSet>,
    active_tools_snapshot: Arc<Mutex<Vec<Arc<dyn AgentTool>>>>,
) -> Option<rpi_agent::hooks::PrepareNextTurn> {
    if deferred_tools.is_empty() {
        return None;
    }
    let activated = activated?;
    let mut deferred_by_name: BTreeMap<String, Arc<dyn AgentTool>> =
        BTreeMap::new();
    for tool in deferred_tools {
        deferred_by_name.insert(tool.schema().name.clone(), tool);
    }
    let deferred_by_name = Arc::new(deferred_by_name);
    let initial_applied: BTreeSet<String> = initial_tools
        .iter()
        .map(|tool| tool.schema().name.clone())
        .collect();
    let applied = Arc::new(Mutex::new(initial_applied));
    Some(Arc::new(move |ctx| {
        let activated_names = activated.snapshot();
        let pending_names: Vec<String> = {
            let mut applied_guard = applied
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut names = Vec::new();
            for name in activated_names {
                if deferred_by_name.contains_key(&name)
                    && applied_guard.insert(name.clone())
                {
                    names.push(name);
                }
            }
            drop(applied_guard);
            names
        };
        if pending_names.is_empty() {
            return Box::pin(async { None });
        }
        let mut next_ctx = ctx.context.clone();
        for name in pending_names {
            if let Some(tool) = deferred_by_name.get(&name) {
                next_ctx.tools.push(Arc::clone(tool));
            }
        }
        PromptCacheFence::canonicalize_tool_order(&mut next_ctx.tools);
        active_tools_snapshot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone_from(&next_ctx.tools);
        Box::pin(async move {
            Some(rpi_agent::AgentLoopTurnUpdate {
                context: Some(next_ctx),
                model: None,
                thinking_level: None,
            })
        })
    }))
}
