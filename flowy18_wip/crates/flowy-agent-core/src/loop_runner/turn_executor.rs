//! Main turn execution orchestration and `ContextLimitExceeded` non-rollback guard.
//!
//! Wires [`super::cycle_guard::CycleGuard`], [`super::prompt_cache_fence::PromptCacheFence`],
//! [`super::loop_hooks`], and [`crate::transport::guard_truncated_tool_calls`].
//! On `ContextLimitExceeded`, already-written files remain 100% intact on disk
//! (never auto-rolled back) and are returned inside [`super::TurnResult`].

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use futures::future::BoxFuture;
use rpi_agent::hooks::AgentLoopConfig;
use rpi_agent::{
    AgentContext, AgentEmitter, AgentEvent, AgentMessage, StreamFn,
    run_agent_loop,
};
use rpi_ai::types::{
    AssistantMessageEvent, Content, StopReason, UserContent, UserMessage,
};

use super::compaction_budget::verify_rpi_context_budget;
use super::context_compaction::{MessageProvenance, prepare_outbound_inputs};
use super::cycle_guard::{CycleGuard, CycleTrip};
use super::loop_hooks::{
    StopHookInputs, TOOL_TURN_FINAL_TEXT, TOOL_TURN_STEERING_AT,
    TOOL_TURN_STEERING_TEXT, TurnMode, build_before_tool_call,
    build_prepare_next_turn, build_should_stop_hook, build_steering_hook,
    unknown_tool_hint_hook,
};
use super::message_codec::{log_preview, to_host_messages};
use super::prompt_cache_fence::{
    CacheReadTelemetry, PromptCacheFence, stable_cache_key,
};
use super::retry_boundary::RetryBoundaryController;
use super::retry_stream_guard::wrap_stream_with_retry_boundary;
use super::same_error_breaker::{SameErrorTrip, normalize_signature};
use super::segmented_compaction::{
    BudgetedCompactionInput, prepare_budgeted_turn_messages,
    verify_final_outbound_budget,
};
use super::turn_outcome::{
    collect_written_files, failure_detail, has_assistant_or_tool_output,
    is_context_limit_exceeded_error, outcome_of,
};
use super::{
    IncompleteStopReason, LoopOutcome, MAX_TOOL_TURNS_PER_SUBMISSION,
    TurnRequest, TurnResult,
};
use crate::multimodal::{
    VisionDowngradeReason, is_vision_unsupported_400_error,
};
use crate::session::PendingCard;
use crate::tools::{
    RegistryTool, TOOL_SEARCH_NAME, ToolExposure, ToolRegistry,
};
use crate::types::{ContentBlock, Role, ToolRunContext};

struct OutputTrackingEmitter {
    inner: Arc<dyn AgentEmitter>,
    emitted_output: Arc<AtomicBool>,
}

impl AgentEmitter for OutputTrackingEmitter {
    fn emit(&self, event: AgentEvent) -> BoxFuture<'static, ()> {
        let mark = match &event {
            AgentEvent::MessageUpdate {
                assistant_message_event,
                ..
            } => {
                matches!(
                    assistant_message_event.as_ref(),
                    AssistantMessageEvent::TextDelta { delta, .. }
                        | AssistantMessageEvent::ThinkingDelta { delta, .. }
                        if !delta.is_empty()
                ) || matches!(
                    assistant_message_event.as_ref(),
                    AssistantMessageEvent::ToolCallStart { .. }
                        | AssistantMessageEvent::ToolCallDelta { .. }
                        | AssistantMessageEvent::ToolCallEnd { .. }
                )
            }
            AgentEvent::ToolExecutionStart { .. } => true,
            _ => false,
        };
        if mark {
            self.emitted_output.store(true, Ordering::Release);
        }
        self.inner.emit(event)
    }
}

struct TurnAttemptOutcome {
    result: Result<TurnResult, String>,
    attempted_live_images: usize,
    emitted_output: bool,
}

/// Run a text-only check with an explicit model-turn budget.
///
/// The host supplies the authorized subset in `read_only_tools` and the scoped
/// registry. The request signal controls model and tool calls. Parent history,
/// tool adapters and activation state are not inputs.
pub async fn run_ephemeral_read_turn(
    mut request: TurnRequest,
    registry: &ToolRegistry,
    mut run_ctx: ToolRunContext,
    stream_fn: StreamFn,
    emit: Arc<dyn AgentEmitter>,
) -> Result<TurnResult, String> {
    let Some(turns) = request.max_turns.filter(|&n| n > 0) else {
        return Err("EPHEMERAL_READ_BUDGET_REQUIRED".into());
    };
    if !request.tools.is_empty()
        || !request.deferred_tools.is_empty()
        || request.activated_tools.is_some()
        || !request.history.is_empty()
        || !request.prompt_images.is_empty()
        || !request.core_skills.is_empty()
        || request.dynamic_context_tail.is_some()
        || request.retry_boundary.is_some()
    {
        return Err("EPHEMERAL_READ_REQUIRES_ISOLATED_INPUT".into());
    }

    // A fork keeps the accepted definition but not duplicate-name diagnostics.
    if let Some(name) = registry
        .duplicate_tool_names()
        .into_iter()
        .find(|name| request.read_only_tools.contains(name))
    {
        return Err(format!("EPHEMERAL_READ_TOOL_DENIED: {name}"));
    }
    // RegistryTool looks up its body by name at execution. Pin the definitions
    // and guards together so a later registration cannot replace a checked read.
    let scoped = registry.fork();
    run_ctx.signal = request.signal.clone();
    run_ctx.todos = None;
    run_ctx.output_root = None;
    run_ctx.artifact_delivery_available = false;
    for name in &request.read_only_tools {
        let definition = scoped
            .get(name)
            .filter(|def| {
                def.is_read_only()
                    && def.exposure() == ToolExposure::Eager
                    && !def.supports_artifact_delivery()
                    && name != TOOL_SEARCH_NAME
            })
            .ok_or_else(|| format!("EPHEMERAL_READ_TOOL_DENIED: {name}"))?;
        request.tools.push(Arc::new(RegistryTool::new(
            scoped.clone(),
            definition,
            run_ctx.clone(),
        )?));
    }

    // Reads have no parent write progress. The other cycle checks still apply.
    request.committed_wal_seq = None;
    request.ledger_seq = None;
    if turns == 1 {
        request.dynamic_context_tail = Some(TOOL_TURN_FINAL_TEXT.into());
    }
    run_turn_attempt(&request, false, stream_fn, emit, TurnMode::EphemeralRead)
        .await
        .result
}

/// Run one turn.
///
/// `Err` means the loop itself failed to start or returned an error; a provider
/// failure that settled as a terminal message yields
/// `Ok(TurnResult { outcome: Failed, .. })` so callers cannot mistake it for
/// success.
pub async fn run_turn(
    request: TurnRequest,
    stream_fn: StreamFn,
    emit: Arc<dyn AgentEmitter>,
) -> Result<TurnResult, String> {
    let has_prompt_images = request
        .prompt_images
        .iter()
        .any(|block| matches!(block, ContentBlock::Image { .. }));

    if !request.route.supports_vision {
        let downgrade = has_prompt_images
            .then_some(VisionDowngradeReason::ModelDoesNotSupportVision);
        if let Some(reason) = downgrade
            && let Some(hook) = request.on_vision_downgrade.as_ref()
        {
            hook(reason);
        }
        let attempt = run_turn_attempt(
            &request,
            false,
            stream_fn,
            emit,
            TurnMode::Standard,
        )
        .await;
        return attempt.result.map(|mut res| {
            res.vision_downgraded = downgrade;
            res
        });
    }

    let first = run_turn_attempt(
        &request,
        true,
        Arc::clone(&stream_fn),
        Arc::clone(&emit),
        TurnMode::Standard,
    )
    .await;
    let should_fallback_retry = first.attempted_live_images > 0
        && !first.emitted_output
        && !request.signal.is_cancelled()
        && match &first.result {
            Ok(TurnResult {
                outcome: LoopOutcome::Failed,
                error: Some(err),
                ..
            })
            | Err(err) => is_vision_unsupported_400_error(err),
            _ => false,
        };
    if !should_fallback_retry {
        return first.result;
    }

    tracing::warn!(
        target: "flowy.prompt",
        stage = "run_turn",
        model = %request.route.model,
        attempted_live_images = first.attempted_live_images,
        "gateway rejected multimodal image input with HTTP 400 before assistant output; retrying once as text-only"
    );
    if let Some(hook) = request.on_vision_downgrade.as_ref() {
        hook(VisionDowngradeReason::GatewayRejectedImageInput);
    }
    let retry =
        run_turn_attempt(&request, false, stream_fn, emit, TurnMode::Standard)
            .await;
    retry.result.map(|mut res| {
        res.vision_downgraded =
            Some(VisionDowngradeReason::GatewayRejectedImageInput);
        res
    })
}

async fn run_turn_attempt(
    request: &TurnRequest,
    supports_vision: bool,
    stream_fn: StreamFn,
    emit: Arc<dyn AgentEmitter>,
    mode: TurnMode,
) -> TurnAttemptOutcome {
    let max_turns = request
        .max_turns
        .unwrap_or(MAX_TOOL_TURNS_PER_SUBMISSION)
        .max(1);
    let steering_at = if max_turns == MAX_TOOL_TURNS_PER_SUBMISSION {
        TOOL_TURN_STEERING_AT
    } else {
        max_turns.saturating_sub(4).max(1)
    };
    let final_at = max_turns.saturating_sub(1);

    let prompt_chars = request.prompt.chars().count();
    let dynamic_context_tail = request
        .dynamic_context_tail
        .as_deref()
        .map(str::trim)
        .filter(|tail| !tail.is_empty())
        .map(str::to_owned);

    let has_any_images = request
        .prompt_images
        .iter()
        .any(|block| matches!(block, ContentBlock::Image { .. }))
        || request.history.iter().any(|message| {
            message.role == Role::User
                && message
                    .content
                    .iter()
                    .any(|block| matches!(block, ContentBlock::Image { .. }))
        });
    let outbound_result = if supports_vision && has_any_images {
        let history = request.history.clone();
        let prompt = request.prompt.clone();
        let prompt_images = request.prompt_images.clone();
        let session_role = request.session_role;
        let prompt_source = request.prompt_source.clone();
        tokio::task::spawn_blocking(move || {
            prepare_outbound_inputs(
                &history,
                &prompt,
                &prompt_images,
                true,
                session_role,
                prompt_source.as_ref(),
            )
        })
        .await
        .map_err(|err| format!("multimodal preparation task failed: {err}"))
        .and_then(|res| res)
    } else {
        prepare_outbound_inputs(
            &request.history,
            &request.prompt,
            &request.prompt_images,
            supports_vision,
            request.session_role,
            request.prompt_source.as_ref(),
        )
    };
    let outbound = match outbound_result {
        Ok(outbound) => outbound,
        Err(error) => {
            return TurnAttemptOutcome {
                result: Err(error),
                attempted_live_images: 0,
                emitted_output: false,
            };
        }
    };
    let attempted_live_images = outbound.live_image_count;

    let mut initial_tools = request.tools.clone();
    PromptCacheFence::canonicalize_tool_order(&mut initial_tools);
    let frozen_fence = match PromptCacheFence::freeze(
        &request.system,
        &initial_tools,
        &request.core_skills,
    ) {
        Ok(fence) => fence,
        Err(error) => {
            return TurnAttemptOutcome {
                result: Err(error),
                attempted_live_images,
                emitted_output: false,
            };
        }
    };
    let outbound_system = frozen_fence.outbound_system_prompt().to_owned();
    let cache_fence = Arc::new(Mutex::new(frozen_fence));
    let active_tools_snapshot = Arc::new(Mutex::new(initial_tools.clone()));
    let final_turn_active = Arc::new(AtomicBool::new(
        mode == TurnMode::EphemeralRead && max_turns == 1,
    ));
    let prepare_next_turn = Some(build_prepare_next_turn(
        &initial_tools,
        request.deferred_tools.clone(),
        request.activated_tools.clone(),
        Arc::clone(&final_turn_active),
        Arc::clone(&active_tools_snapshot),
        final_at,
        max_turns,
    ));
    let initial_history_len = outbound.history.len();
    let mut initial_provenance =
        Vec::with_capacity(outbound.history_provenance.len() + 1);
    initial_provenance.extend(outbound.history_provenance);
    initial_provenance.push(outbound.prompt_provenance);
    let initial_provenance: Arc<Vec<MessageProvenance>> =
        Arc::new(initial_provenance);
    let budget_rejection_slot: Arc<Mutex<Option<String>>> =
        Arc::new(Mutex::new(None));

    let context = AgentContext {
        system_prompt: outbound_system.clone(),
        messages: outbound.history,
        tools: initial_tools,
    };
    let mut attempt_route = request.route.clone();
    attempt_route.supports_vision = supports_vision;
    let pi_model = attempt_route.rpi_model();
    let context_window = attempt_route.context_window;
    let max_output_tokens = attempt_route.max_tokens;
    let fence_for_transform = Arc::clone(&cache_fence);
    let tools_for_transform = Arc::clone(&active_tools_snapshot);
    let system_for_transform: Arc<str> = Arc::from(outbound_system);
    let read_only_for_transform = Arc::new(request.read_only_tools.clone());
    let rejection_for_transform = Arc::clone(&budget_rejection_slot);
    let transform_context: rpi_agent::hooks::TransformContext =
        Arc::new(move |messages, _signal| {
            let fence = Arc::clone(&fence_for_transform);
            let tools = Arc::clone(&tools_for_transform);
            let provenance = Arc::clone(&initial_provenance);
            let system = Arc::clone(&system_for_transform);
            let read_only = Arc::clone(&read_only_for_transform);
            let rejection = Arc::clone(&rejection_for_transform);
            let tail = dynamic_context_tail.clone();
            Box::pin(async move {
                clear_budget_rejection(&rejection);
                let current_tools = tools
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone();
                match prepare_budgeted_turn_messages(BudgetedCompactionInput {
                    messages,
                    initial_provenance: &provenance,
                    active_turn_start: initial_history_len,
                    read_only_tools: &read_only,
                    system_prompt: &system,
                    tools: &current_tools,
                    dynamic_context_tail: tail.as_deref(),
                    context_window,
                    max_tokens: max_output_tokens,
                }) {
                    Ok(mut compacted) => {
                        let stable_count = compacted.len();
                        let layout = fence
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .plan_turn(stable_count, tail, &current_tools);
                        if let Some(block) = layout.trailing_dynamic_block {
                            if let Err(err) = verify_final_outbound_budget(
                                &compacted,
                                Some(block.as_str()),
                                &system,
                                &current_tools,
                                context_window,
                                max_output_tokens,
                            ) {
                                record_budget_rejection(
                                    &rejection,
                                    err.to_string(),
                                );
                                return Vec::new();
                            }
                            compacted.push(AgentMessage::User(
                                UserMessage::new(UserContent::Text(block), 0),
                            ));
                        }
                        compacted
                    }
                    Err(err) => {
                        record_budget_rejection(&rejection, err.to_string());
                        Vec::new()
                    }
                }
            })
        });

    let suspended_card: Arc<Mutex<Option<PendingCard>>> =
        Arc::new(Mutex::new(None));
    let read_only_tools_exact = Arc::new(request.read_only_tools.clone());
    let before_tool_call = (request.pre_tool_hook.is_some()
        || !read_only_tools_exact.is_empty())
    .then(|| {
        build_before_tool_call(
            request.pre_tool_hook.clone(),
            request.signal.clone(),
            Arc::clone(&suspended_card),
            Arc::clone(&final_turn_active),
            read_only_tools_exact,
            mode,
        )
    });

    let cap_truncated = Arc::new(AtomicBool::new(false));
    let steering_pending = Arc::new(AtomicBool::new(false));
    let steering_sent = Arc::new(AtomicBool::new(false));
    let final_pending = Arc::new(AtomicBool::new(false));
    let final_sent = Arc::new(AtomicBool::new(false));
    let tripped_breaker: Arc<Mutex<Option<SameErrorTrip>>> =
        Arc::new(Mutex::new(None));
    let tripped_cycle: Arc<Mutex<Option<CycleTrip>>> =
        Arc::new(Mutex::new(None));
    let mut initial_cycle_guard = CycleGuard::new(max_turns);
    if let Some(wal_observer) = request.committed_wal_seq.as_ref() {
        initial_cycle_guard.seed_wal_seq(wal_observer());
    }
    if let Some(ledger_observer) = request.ledger_seq.as_ref() {
        initial_cycle_guard.seed_ledger_seq(ledger_observer());
    }
    let cycle_guard = Arc::new(Mutex::new(initial_cycle_guard));
    let evaluated_turns = Arc::new(AtomicUsize::new(0));
    let normalized_readonly: Arc<HashSet<String>> = Arc::new(
        request
            .read_only_tools
            .iter()
            .map(|name| normalize_signature(name, 80))
            .collect(),
    );

    let should_stop_after_turn = build_should_stop_hook(StopHookInputs {
        mode,
        max_turns,
        steering_at,
        final_at,
        stop_slot: Arc::clone(&suspended_card),
        cap_slot: Arc::clone(&cap_truncated),
        steering_pending: Arc::clone(&steering_pending),
        steering_sent: Arc::clone(&steering_sent),
        final_pending: Arc::clone(&final_pending),
        final_sent: Arc::clone(&final_sent),
        breaker_slot: Arc::clone(&tripped_breaker),
        cycle_slot: Arc::clone(&tripped_cycle),
        cycle_guard: Arc::clone(&cycle_guard),
        cache_fence: Arc::clone(&cache_fence),
        evaluated_turns: Arc::clone(&evaluated_turns),
        normalized_readonly: Arc::clone(&normalized_readonly),
        committed_wal_seq: request.committed_wal_seq.clone(),
        ledger_seq: request.ledger_seq.clone(),
    });
    let get_steering_messages = build_steering_hook(
        steering_pending,
        steering_sent,
        final_pending,
        final_sent,
    );

    let config = AgentLoopConfig {
        model: pi_model,
        convert_to_llm: rpi_agent::hooks::default_convert_to_llm_fn(),
        convert_to_llm_incremental: None,
        transform_context: Some(transform_context),
        get_api_key: None,
        should_stop_after_turn: Some(should_stop_after_turn),
        prepare_next_turn,
        after_tool_results: None,
        get_steering_messages: Some(get_steering_messages),
        get_follow_up_messages: None,
        pending_message_count: None,
        before_tool_call,
        after_tool_call: Some(unknown_tool_hint_hook()),
        provider_hooks: None,
        tool_execution: rpi_agent::ToolExecutionMode::Sequential,
        thinking_level: attempt_route
            .thinking
            .unwrap_or(rpi_ai::types::ThinkingLevel::Off),
        api_key: None,
        timeout: None,
        stream_idle_timeout: None,
        max_retries: Some(0),
        max_retry_delay: None,
        cache_retention: request.cache_retention.unwrap_or_default(),
        session_id: request.session_id.as_deref().map(|sid| {
            stable_cache_key(
                request.cache_key_namespace.unwrap_or("session"),
                sid,
            )
        }),
        signal: request.signal.inner(),
    };
    let emitted_output = Arc::new(AtomicBool::new(false));
    let tracked_emit: Arc<dyn AgentEmitter> = Arc::new(OutputTrackingEmitter {
        inner: emit,
        emitted_output: Arc::clone(&emitted_output),
    });
    let needs_verification_slot: Arc<Mutex<Option<IncompleteStopReason>>> =
        Arc::new(Mutex::new(None));
    let retry_controller = request
        .retry_boundary
        .clone()
        .unwrap_or_else(RetryBoundaryController::zero_auto_retry);
    let budget_guarded_stream = wrap_stream_with_budget_guard(
        crate::transport::guard_truncated_tool_calls(stream_fn),
        budget_rejection_slot,
    );
    let guarded_stream = wrap_stream_with_retry_boundary(
        budget_guarded_stream,
        retry_controller,
        request.signal.clone(),
        Arc::clone(&needs_verification_slot),
    );
    let new_messages = match run_agent_loop(
        outbound.prompts,
        context,
        config,
        tracked_emit,
        guarded_stream,
    )
    .await
    {
        Ok(messages) => messages,
        Err(error) => {
            return TurnAttemptOutcome {
                result: Err(error.to_string()),
                attempted_live_images,
                emitted_output: emitted_output.load(Ordering::Acquire),
            };
        }
    };

    let mut pending_approval = suspended_card
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    let breaker_trip = tripped_breaker
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    let cycle_trip = tripped_cycle
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    let needs_verification = needs_verification_slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    let hit_cap_truncated = cap_truncated.load(Ordering::SeqCst);
    let written_files =
        collect_written_files(&new_messages, &normalized_readonly);
    let raw_outcome = outcome_of(&new_messages, hit_cap_truncated);
    let raw_failure = failure_detail(&new_messages);
    let mut incomplete = None;

    let (outcome, error) = if raw_outcome == LoopOutcome::Aborted
        || request.signal.is_cancelled()
    {
        pending_approval = None;
        (LoopOutcome::Aborted, None)
    } else if pending_approval.is_some() {
        (LoopOutcome::WaitingForUser, None)
    } else if let Some(nv @ IncompleteStopReason::NeedsVerification { .. }) =
        needs_verification
    {
        let reason = match &nv {
            IncompleteStopReason::NeedsVerification { reason } => {
                reason.clone()
            }
            IncompleteStopReason::ContextLimitExceeded { .. } => String::new(),
        };
        incomplete = Some(nv);
        (LoopOutcome::Failed, Some(reason))
    } else if let Some(trip) = cycle_trip {
        (LoopOutcome::Failed, Some(trip.format_error()))
    } else if let Some(trip) = breaker_trip {
        (
            LoopOutcome::Failed,
            Some(format!(
                "SAME_ERROR_CIRCUIT_BREAKER: tool `{}` failed {} consecutive times with identical error ({}) and zero new evidence",
                trip.tool_name,
                trip.streak,
                log_preview(&trip.error_sig, 120),
            )),
        )
    } else if raw_outcome == LoopOutcome::Failed
        && raw_failure
            .as_deref()
            .is_some_and(is_context_limit_exceeded_error)
    {
        let detail = raw_failure.unwrap_or_default();
        incomplete = Some(IncompleteStopReason::ContextLimitExceeded {
            written_files: written_files.clone(),
        });
        let files_summary = if written_files.is_empty() {
            "none".to_owned()
        } else {
            written_files.join(", ")
        };
        (
            LoopOutcome::Failed,
            Some(format!(
                "incomplete: context_limit_exceeded (written_files=[{files_summary}]; preserved intact without rollback): {detail}"
            )),
        )
    } else if hit_cap_truncated && raw_outcome == LoopOutcome::Failed {
        (
            LoopOutcome::Failed,
            Some(format!(
                "MAX_TOOL_TURNS_REACHED: reached maximum tool turn limit ({max_turns}) without completing a final answer"
            )),
        )
    } else if mode == TurnMode::EphemeralRead
        && raw_outcome == LoopOutcome::Completed
        && !has_ephemeral_answer(&new_messages)
    {
        (
            LoopOutcome::Failed,
            Some("EPHEMERAL_READ_INCOMPLETE_ANSWER".into()),
        )
    } else {
        (raw_outcome, raw_failure)
    };

    let messages = to_host_messages(
        &new_messages,
        TOOL_TURN_STEERING_TEXT,
        TOOL_TURN_FINAL_TEXT,
    );
    let cache_telemetry: CacheReadTelemetry = cache_fence
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .telemetry()
        .clone();
    let has_emitted_output = emitted_output.load(Ordering::Acquire)
        || has_assistant_or_tool_output(&new_messages);
    if outcome == LoopOutcome::Failed {
        tracing::warn!(
            target: "flowy.prompt",
            stage = "run_turn",
            ?outcome,
            new_messages = messages.len(),
            error = error.as_deref().unwrap_or(""),
            prompt_chars,
            written_files = written_files.len(),
            "done"
        );
    }
    TurnAttemptOutcome {
        result: Ok(TurnResult {
            messages,
            outcome,
            error,
            pending_approval,
            vision_downgraded: None,
            incomplete,
            written_files,
            cache_telemetry,
        }),
        attempted_live_images,
        emitted_output: has_emitted_output,
    }
}

fn has_ephemeral_answer(messages: &[AgentMessage]) -> bool {
    let Some(AgentMessage::Assistant(last)) = messages.last() else {
        return false;
    };
    last.stop_reason == StopReason::Stop
        && last.content.iter().any(|part| {
            matches!(part, Content::Text(text) if !text.text.trim().is_empty())
        })
        && !last.content.iter().any(|part| matches!(part, Content::ToolCall(_)))
}

fn clear_budget_rejection(slot: &Mutex<Option<String>>) {
    *slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
}

fn record_budget_rejection(slot: &Mutex<Option<String>>, reason: String) {
    *slot
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(reason);
}

fn active_budget_rejection(slot: &Mutex<Option<String>>) -> Option<String> {
    slot.lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

fn wrap_stream_with_budget_guard(
    inner: StreamFn,
    budget_rejection_slot: Arc<Mutex<Option<String>>>,
) -> StreamFn {
    rpi_agent::stream_fn(move |requested, context, options| {
        let rejection = active_budget_rejection(&budget_rejection_slot)
            .or_else(|| {
                verify_rpi_context_budget(
                    context,
                    requested.context_window,
                    requested.max_tokens,
                )
                .err()
                .map(|err| err.to_string())
            });
        if let Some(reason) = rejection {
            let mut err = rpi_ai::types::AssistantMessage::empty(
                requested.api.clone(),
                requested.provider.clone(),
                requested.id.clone(),
                0,
            );
            err.stop_reason = rpi_ai::types::StopReason::Error;
            err.error_message = Some(reason);
            let (mut producer, consumer) =
                rpi_ai::event_stream::create_assistant_message_event_stream();
            tokio::spawn(async move {
                let _ = producer
                    .push(AssistantMessageEvent::Error {
                        reason: rpi_ai::types::ErrorReason::Error,
                        error: err,
                    })
                    .await;
            });
            return consumer;
        }
        inner(requested, context, options)
    })
}

#[cfg(test)]
mod budget_guard_tests {
    use std::sync::Mutex;

    use super::{
        active_budget_rejection, clear_budget_rejection,
        record_budget_rejection,
    };

    #[test]
    fn budget_rejection_persists_across_retries_until_next_turn_clears_it() {
        let slot = Mutex::new(None);
        assert_eq!(active_budget_rejection(&slot), None);

        record_budget_rejection(
            &slot,
            "context_limit_exceeded: estimated request exceeds 300000".into(),
        );
        // Repeated reads during stream retries must keep rejecting instead of
        // draining the slot and forwarding empty messages to the provider.
        let first = active_budget_rejection(&slot);
        let second = active_budget_rejection(&slot);
        assert_eq!(first, second);
        assert!(
            first
                .as_deref()
                .is_some_and(|msg| msg.contains("context_limit_exceeded"))
        );

        // Next turn's transform_context clears the slot before recalculating.
        clear_budget_rejection(&slot);
        assert_eq!(active_budget_rejection(&slot), None);
    }

    #[tokio::test]
    async fn schema_change_rejects_before_send_and_preserves_pairing() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        use rpi_ai::types::{
            Api, AssistantMessage, AssistantMessageEvent, Content, DoneReason,
            Message as RpiMsg, StopReason, ToolCall, ToolCallType,
        };

        use super::run_turn;
        use crate::loop_runner::{
            IncompleteStopReason, LoopOutcome, ModelRoute, TurnRequest,
        };
        use crate::tools::{
            ActivatedToolSet, RegistryTool, ToolDefinition, ToolExposure,
            ToolRegistry,
        };
        use crate::types::{
            CancelToken, ContentBlock, Message, MessageSource, Role,
            ToolExecutionResult, ToolRunContext,
        };

        let mk = |name: &str,
                  desc: String,
                  exp: ToolExposure,
                  act: Option<ActivatedToolSet>| {
            let reg = ToolRegistry::new();
            let def = Arc::new(
                ToolDefinition::new(
                    name,
                    desc,
                    serde_json::json!({"type": "object"}),
                    move |_, _| {
                        if let Some(s) = &act {
                            s.activate(["def_tool"]);
                        }
                        Box::pin(async {
                            ToolExecutionResult::success_text(
                                "ok",
                                serde_json::json!({}),
                            )
                        })
                    },
                )
                .with_exposure(exp),
            );
            reg.register(Arc::clone(&def));
            let ctx = ToolRunContext {
                project_session_id: None,
                signal: CancelToken::new(),
                agent_id: None,
                cwd: None,
                todos: None,
                submission_id: None,
                session_origin: crate::session::SessionOrigin::Unknown,
                output_root: None,
                artifact_delivery_available: false,
            };
            let tool: Arc<dyn rpi_agent::AgentTool> =
                Arc::new(RegistryTool::new(reg, def, ctx).expect("tool"));
            tool
        };
        let route = ModelRoute {
            provider: "flowy".into(),
            model: "m".into(),
            base_url: "https://example.invalid".into(),
            context_window: 16_000,
            max_tokens: 2_000,
            ..ModelRoute::default()
        };
        for (desc_tok, hist_n, ok) in [(3_000, 4, true), (12_800, 0, false)] {
            let act = ActivatedToolSet::default();
            let history = (0..hist_n)
                .map(|i| Message {
                    id: format!("m-{i}"),
                    role: if i % 2 == 0 {
                        Role::User
                    } else {
                        Role::Assistant
                    },
                    content: vec![ContentBlock::text("a".repeat(9_600))],
                    source: if i % 2 == 0 {
                        MessageSource::User
                    } else {
                        MessageSource::Model {
                            provider: "flowy".into(),
                            model: "m".into(),
                        }
                    },
                    display_text: None,
                    dispatch_receipt_id: None,
                    turn_id: None,
                    submission: None,
                })
                .collect();
            let calls = Arc::new(AtomicUsize::new(0));
            let cc = Arc::clone(&calls);
            let stream = rpi_agent::stream_fn(move |model, ctx, _| {
                let step = cc.fetch_add(1, Ordering::SeqCst);
                let mut m = AssistantMessage::empty(
                    Api::OpenaiCompletions,
                    "flowy",
                    model.id.clone(),
                    0,
                );
                let reason = if step == 0 {
                    m.content = vec![Content::ToolCall(ToolCall {
                        kind: ToolCallType,
                        id: "c-s".into(),
                        name: "unlock".into(),
                        arguments: serde_json::json!({}),
                        thought_signature: None,
                        namespace: None,
                        recorded: None,
                    })];
                    m.stop_reason = StopReason::ToolUse;
                    DoneReason::ToolUse
                } else {
                    let n = ctx.messages.len();
                    assert!(ctx.tools.iter().any(|t| t.name == "def_tool"));
                    assert!(matches!(
                        ctx.messages[n - 2],
                        RpiMsg::Assistant(_)
                    ));
                    assert!(matches!(
                        &ctx.messages[n - 1],
                        RpiMsg::ToolResult(r) if r.tool_call_id == "c-s"
                    ));
                    m.content = vec![Content::text("done")];
                    m.stop_reason = StopReason::Stop;
                    DoneReason::Stop
                };
                let (mut tx, rx) =
                    rpi_ai::event_stream::create_assistant_message_event_stream(
                    );
                tokio::spawn(async move {
                    let _ = tx
                        .push(AssistantMessageEvent::Done {
                            reason,
                            message: m,
                        })
                        .await;
                });
                rx
            });
            let (emit, _) = rpi_agent::CollectorEmitter::new();
            let res = run_turn(
                TurnRequest {
                    history,
                    prompt: "go".into(),
                    prompt_source: Some(MessageSource::User),
                    route: route.clone(),
                    tools: vec![mk(
                        "unlock",
                        "unlock".into(),
                        ToolExposure::Eager,
                        Some(act.clone()),
                    )],
                    deferred_tools: vec![mk(
                        "def_tool",
                        "a".repeat(desc_tok * 4),
                        ToolExposure::Deferred,
                        None,
                    )],
                    activated_tools: Some(act),
                    ..TurnRequest::default()
                },
                stream,
                Arc::new(emit),
            )
            .await
            .expect("run_turn");
            assert!(res.messages.iter().any(|m| m.content.iter().any(
                |b| matches!(b, ContentBlock::ToolCall { id, .. } if id == "c-s")
            )));
            assert!(res.messages.iter().any(|m| m.content.iter().any(|b| {
                matches!(
                    b,
                    ContentBlock::ToolResult { tool_call_id, .. }
                        if tool_call_id == "c-s"
                )
            })));
            if ok {
                assert_eq!(
                    (res.outcome, calls.load(Ordering::SeqCst)),
                    (LoopOutcome::Completed, 2)
                );
            } else {
                assert_eq!(
                    (res.outcome, calls.load(Ordering::SeqCst)),
                    (LoopOutcome::Failed, 1)
                );
                assert!(matches!(
                    res.incomplete,
                    Some(IncompleteStopReason::ContextLimitExceeded { .. })
                ));
            }
        }
    }
}
