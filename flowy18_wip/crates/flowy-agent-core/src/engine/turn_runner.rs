//! Turn preparation, execution, tool assembly, delivery commit,
//! cancellation settlement, and run-fence lifecycle for `Engine`.
//!
//! Delegates event streaming to `emitter` and persists state exclusively
//! through `Engine::persist_session_locked`.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::future::BoxFuture;
use rpi_agent::StreamFn;

use crate::invocation_telemetry::TurnTelemetryCollector;
use crate::loop_runner::{
    LoopOutcome, TurnRequest, VisionDowngradeHook, run_turn,
};
use crate::run_fence::{RunFence, RunTicket};
use crate::session::{
    DeliveryCommit, DeliveryDependency, SessionOrigin, SessionRecord,
    SessionRole, SubmissionOutcome, TurnState,
};
use crate::tools::{
    ActivatedToolSet, RegistryTool, TOOL_SEARCH_NAME, ToolExposure,
    format_deferred_tool_catalog, tool_search_definition,
};
use crate::types::{
    ArtifactReceipt, CancelToken, ContentBlock, Message, MessageSource,
    PromptTurn, Role, ToolRunContext,
};

use super::coordination::origin_message_id_in_record;
use super::emitter::{CancelTrace, EngineEmitter, TurnStreamTracker};
use super::{Engine, EngineConfig, RunError, now_ms};

pub(super) struct PreparedTurn {
    approved_shell: Option<crate::ApprovedShellCall>,
    pub(super) ticket: RunTicket,
    history: Vec<Message>,
    prompt_images: Vec<ContentBlock>,
    prompt_source: Option<MessageSource>,
    session_role: SessionRole,
    config: EngineConfig,
    submission_id: Option<String>,
    turn_id: String,
    turn_index: usize,
    origin: SessionOrigin,
    output_root: Option<PathBuf>,
}

struct CancelSettlementContext<'a> {
    session_id: &'a str,
    prompt: &'a str,
    cancel_trace: &'a Mutex<CancelTrace>,
    telemetry: &'a TurnTelemetryCollector,
    ticket: &'a RunTicket,
}

impl Engine {
    /// Cancel the active run of one session, if any.
    pub fn cancel(&self, id: &str) -> std::io::Result<()> {
        self.request_cancel(id).map(|_| ())
    }

    /// True while a cancelled run for `id` is still unwinding and reaping its
    /// child tools.
    #[must_use]
    pub fn is_cancelling(&self, id: &str) -> bool {
        let fence = self.lock_inner().fences.get(id).cloned();
        fence.is_some_and(|fence| fence.is_cancelling())
    }

    /// True while session `id` holds an active run fence (either running or
    /// cancelling/reaping child tools).
    #[must_use]
    pub fn is_active(&self, id: &str) -> bool {
        let fence = self.lock_inner().fences.get(id).cloned();
        fence.is_some_and(|fence| fence.is_active())
    }

    /// IDs of all sessions whose run fence is currently active (running or
    /// cancelling/reaping).
    #[must_use]
    pub fn active_session_ids(&self) -> Vec<String> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .fences
            .iter()
            .filter(|(_, fence)| fence.is_active())
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Defensively cancel every cancellable active run fence (for process
    /// shutdown / handle teardown) so child tool processes are signaled to exit
    /// immediately while preserving sessions currently finalizing a durable
    /// delivery commit.
    pub fn cancel_all_active(&self) {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (id, fence) in &inner.fences {
            if !inner.finalizing.contains(id.as_str()) && fence.is_active() {
                fence.cancel_active();
            }
        }
    }

    /// Wait up to `timeout` for session `id`'s active/cancelling run to finish
    /// reaping and release its fence. Returns `true` if idle.
    #[must_use]
    pub fn wait_until_idle(&self, id: &str, timeout: Duration) -> bool {
        let fence = self.lock_inner().fences.get(id).cloned();
        fence.is_none_or(|fence| fence.wait_until_idle(timeout))
    }

    /// Request cancellation before a successful delivery history commit.
    /// `false` means the delivery crossed its durable linearization point and
    /// is completing its independent store marker; callers must keep the
    /// saving state visible until the terminal notification arrives.
    pub fn request_cancel(&self, id: &str) -> std::io::Result<bool> {
        let mut inner = self.lock_inner();
        if inner.finalizing.contains(id) {
            return Ok(false);
        }
        let fence_active =
            inner.fences.get(id).is_some_and(|fence| fence.is_active());
        if let Some(fence) = inner.fences.get(id) {
            fence.cancel_active();
        }
        if let Some(record) = inner.index.get_mut(id)
            && record.status.is_busy()
        {
            if fence_active {
                // Keep durable status at `Stopping` until the worker finishes
                // unwinding/reaping and persists its StopHandoffManifest.
                record.status = TurnState::Stopping;
            } else {
                let prompt = record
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
                    .map_or_default(Message::text);
                let manifest =
                    CancelTrace::default().build_manifest(record, &prompt);
                record.last_stop_handoff = Some(manifest);
                record.status = cancelled_terminal_status(record);
            }
            if let Some(sub_id) = record
                .messages
                .iter()
                .rev()
                .find(|msg| {
                    msg.role == Role::User
                        && matches!(
                            msg.source,
                            MessageSource::User | MessageSource::CardResume
                        )
                        && msg.id.starts_with("submission-")
                })
                .map(|msg| msg.id.clone())
            {
                record
                    .submission_outcomes
                    .entry(sub_id)
                    .or_insert(SubmissionOutcome::Aborted);
            }
        }
        let saved = self.persist_session_locked(&inner, id);
        drop(inner);
        saved.map(|()| true)
    }

    fn settle_cancelled_run(&self, ctx: &CancelSettlementContext<'_>) {
        // Flush in-flight LLM/tool telemetry BEFORE locking `self.inner` so
        // `observer.telemetry` callbacks never run under the engine mutex.
        ctx.telemetry.flush_in_flight_aborted();
        let pending_telemetry = ctx.telemetry.drain();
        let (manifest, preserved_waiting_for_user, save_failed) = {
            let mut inner = self
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(record) = inner.index.get_mut(ctx.session_id) else {
                drop(inner);
                let _ = ctx.ticket.finish();
                return;
            };
            let manifest = ctx
                .cancel_trace
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .build_manifest(record, ctx.prompt);
            let next_status = cancelled_terminal_status(record);
            let preserved_waiting_for_user =
                matches!(next_status, TurnState::WaitingForUser);
            record.append_telemetry(pending_telemetry);
            record.status = next_status;
            record.last_stop_handoff = Some(manifest.clone());
            record.updated_at = now_ms();
            let save_failed =
                self.persist_session_locked(&inner, ctx.session_id).is_err();
            drop(inner);
            (manifest, preserved_waiting_for_user, save_failed)
        };
        if save_failed {
            self.observer.storage_error(ctx.session_id);
        }
        if preserved_waiting_for_user {
            self.observer
                .stop_settled_waiting_for_user(ctx.session_id, &manifest);
        } else {
            self.observer.stop_settled(ctx.session_id, &manifest);
        }
        let _ = ctx.ticket.finish();
    }

    /// Emit terminal observer callbacks while `ticket` still holds the
    /// session's `RunFence` and `inner.finalizing` blocks concurrent
    /// `request_cancel`, then release `ticket` under `self.inner`.
    fn finish_after_observer<F>(
        &self,
        session_id: &str,
        ticket: &RunTicket,
        notify: F,
    ) -> bool
    where
        F: FnOnce(),
    {
        let mut guard = FinalizingGuard {
            engine: self,
            session_id: session_id.to_owned(),
            armed: true,
        };
        if ticket.is_current() {
            notify();
        }
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.armed = false;
        let clean = ticket.finish();
        inner.finalizing.remove(session_id);
        drop(inner);
        clean
    }

    /// Either settle a cancelled run (when `armed == false`) or notify the
    /// observer while `inner.finalizing` blocks concurrent `request_cancel`
    /// and then release `ticket`.
    fn finish_non_commit<F>(
        &self,
        armed: bool,
        ctx: &CancelSettlementContext<'_>,
        notify: F,
    ) -> bool
    where
        F: FnOnce(),
    {
        if !armed {
            self.settle_cancelled_run(ctx);
            return false;
        }
        self.finish_after_observer(ctx.session_id, ctx.ticket, notify)
    }

    /// Run one turn against the configured provider. The caller spawns this;
    /// it is `async` so a host runtime owns scheduling.
    pub async fn run(
        &self,
        session_id: &str,
        prompt: &str,
    ) -> Result<LoopOutcome, RunError> {
        let prompt = PromptTurn::plain(prompt);
        tracing::debug!(
            target: "flowy.prompt",
            stage = "Engine::run",
            session = %session_id,
            chars = prompt.model.chars().count(),
            mode = "live",
            "enter"
        );
        let prepared = self.prepare(session_id, &prompt, None, true, None)?;
        self.run_prepared(session_id, &prompt.model, prepared, None)
            .await
    }

    /// Run with an explicit stream function (scripted stream in tests).
    pub async fn run_with_stream(
        &self,
        session_id: &str,
        prompt: &str,
        stream: StreamFn,
    ) -> Result<LoopOutcome, RunError> {
        let prompt = PromptTurn::plain(prompt);
        tracing::debug!(
            target: "flowy.prompt",
            stage = "Engine::run_with_stream",
            session = %session_id,
            chars = prompt.model.chars().count(),
            "enter"
        );
        let prepared = self.prepare(session_id, &prompt, None, false, None)?;
        self.run_prepared(session_id, &prompt.model, prepared, Some(stream))
            .await
    }

    /// Reserve the turn before scheduling it so an immediate stop can cancel it.
    pub fn start_with_config(
        self: &Arc<Self>,
        session_id: String,
        prompt: PromptTurn,
        config: EngineConfig,
        stream: Option<StreamFn>,
        submission: Option<u128>,
    ) -> Result<BoxFuture<'static, Result<LoopOutcome, RunError>>, RunError>
    {
        tracing::debug!(
            target: "flowy.prompt",
            stage = "Engine::start_with_config",
            session = %session_id,
            chars = prompt.model.chars().count(),
            echo = stream.is_some(),
            "enter"
        );
        let prepared = self.prepare(
            &session_id,
            &prompt,
            Some(config),
            stream.is_none(),
            submission,
        )?;
        let engine = Arc::clone(self);
        Ok(Box::pin(async move {
            engine
                .run_prepared(&session_id, &prompt.model, prepared, stream)
                .await
        }))
    }

    pub(super) fn prepare(
        &self,
        session_id: &str,
        prompt: &PromptTurn,
        config: Option<EngineConfig>,
        needs_credential: bool,
        submission: Option<u128>,
    ) -> Result<PreparedTurn, RunError> {
        tracing::debug!(
            target: "flowy.prompt",
            stage = "Engine::prepare",
            session = %session_id,
            chars = prompt.model.chars().count(),
            needs_credential,
            "enter"
        );
        let (prepared, saved) = {
            let mut inner = self.lock_inner();
            let mut config = config.unwrap_or_else(|| inner.config.clone());
            if needs_credential && config.api_key.is_none() {
                return Err(RunError::NoCredential);
            }
            if inner.index.get(session_id).is_none() {
                return Err(RunError::NotFound(session_id.to_owned()));
            }
            let fence = Arc::clone(
                inner
                    .fences
                    .entry(session_id.to_owned())
                    .or_insert_with(|| Arc::new(RunFence::new())),
            );
            let Some(ticket) = fence.try_begin() else {
                return Err(RunError::Busy);
            };
            let now = now_ms();
            let Some(record) = inner.index.get_mut(session_id) else {
                ticket.finish();
                return Err(RunError::NotFound(session_id.to_owned()));
            };
            let after_fold = slice_history_after_fold_boundary(
                &record.messages,
                config.folded_through_user_message_id.as_deref(),
            );
            let scoped_history = filter_history_by_context_scope(
                &after_fold,
                &record.turn_context_scopes,
                config.outbound_context_scope.as_ref(),
            );
            let history = redact_prior_history_tool_exchanges(scoped_history);
            let origin = record.origin.clone();
            let session_role = record.role;
            let submission_id =
                submission.map(|id| format!("submission-{id:032x}"));
            let turn_id = prompt
                .turn_id
                .as_deref()
                .and_then(crate::transport::normalize_turn_id)
                .unwrap_or_else(crate::transport::generate_turn_id);
            let approved_shell = prompt
                .approved_shell
                .clone()
                .filter(|_| prompt.source == MessageSource::CardResume);
            let staging = approved_shell
                .as_ref()
                .and_then(|call| call.output_submission)
                .map(|id| format!("submission-{id:032x}"));
            let output_root = (record.origin == SessionOrigin::Home)
                .then(|| {
                    record.workspace.as_ref().and_then(|workspace| {
                        staging.as_ref().or(submission_id.as_ref()).map(
                            |submission| {
                                workspace.root.join("outputs").join(submission)
                            },
                        )
                    })
                })
                .flatten();
            let previous_resolutions = record.pending_card_resolutions.clone();
            let previous_active_task_version = record.active_task_version;
            let previous_submission_scopes = record.submission_scopes.clone();
            let previous_turn_context_scope =
                record.turn_context_scopes.get(&turn_id).cloned();
            let previous = (
                record.status.clone(),
                record.updated_at,
                record.work_contract.clone(),
                record.submission_revisions.clone(),
                record.pending_router_followups.clone(),
                record.submission_attributions.clone(),
                record.pending_card_resolution.clone(),
            );
            if prompt.source == MessageSource::CardResume {
                let resumed_card_id = prompt
                    .attribution
                    .as_ref()
                    .and_then(|a| a.dispatch_identity.as_deref())
                    .and_then(|id| id.strip_prefix("resume:"));
                if let Some(cid) = resumed_card_id {
                    record
                        .pending_card_resolutions
                        .retain(|item| item.card.card_id() != cid);
                    if record
                        .pending_card_resolution
                        .as_ref()
                        .is_some_and(|item| item.card.card_id() == cid)
                    {
                        record.pending_card_resolution = None;
                    }
                } else {
                    record.pending_card_resolution = None;
                    record.pending_card_resolutions.clear();
                }
            } else if record.pending_cards.is_empty()
                && record.pending_card_resolutions.is_empty()
                && record.pending_card_resolution.is_some()
                && !matches!(prompt.source, MessageSource::SystemEvent { .. })
            {
                record.pending_card_resolution = None;
                record.pending_card_resolutions.clear();
            }
            if let Some(contract) = &config.work_contract {
                if let Some(sub_id) = submission_id.as_deref() {
                    record
                        .submission_revisions
                        .insert(sub_id.to_owned(), contract.revision);
                }
                if record.role == SessionRole::Worker && contract.revision > 0 {
                    let evolved = record
                        .active_task_version
                        .unwrap_or(0)
                        .max(contract.revision);
                    record.active_task_version = Some(evolved);
                }
                record.work_contract = Some(contract.clone());
            } else {
                // Preserve the contract actually admitted for this attempt.
                // A later correction may replace the session contract before
                // the previous ticket finishes committing its real results.
                config.work_contract.clone_from(&record.work_contract);
            }
            if let Some(sub_id) = submission_id.as_deref() {
                let queued_scope = record
                    .pending_router_followups
                    .iter()
                    .find(|item| item.submission_id == sub_id)
                    .and_then(|item| item.turn_scope.clone());
                record
                    .pending_router_followups
                    .retain(|item| item.submission_id != sub_id);
                if let Some(scope) = prompt.turn_scope.clone().or(queued_scope)
                {
                    record.submission_scopes.insert(sub_id.to_owned(), scope);
                }
                let mut attr = prompt.attribution.clone().unwrap_or_default();
                if attr.router_session_id.is_none()
                    && (record.role == SessionRole::Router
                        || record.root_session_id.is_some())
                {
                    attr.router_session_id =
                        Some(record.effective_root_session_id().to_owned());
                }
                if attr.receipt_id.is_none() {
                    attr.receipt_id.clone_from(&prompt.dispatch_receipt_id);
                }
                if let Some(rid) = attr.receipt_id.as_deref()
                    && let Some(rec_attr) = record.receipt_attributions.get(rid)
                {
                    if attr.router_session_id.is_none() {
                        attr.router_session_id
                            .clone_from(&rec_attr.router_session_id);
                    }
                    if attr.origin_message_id.is_none() {
                        attr.origin_message_id
                            .clone_from(&rec_attr.origin_message_id);
                    }
                    if attr.dispatch_identity.is_none() {
                        attr.dispatch_identity
                            .clone_from(&rec_attr.dispatch_identity);
                    }
                }
                if attr.origin_message_id.is_none()
                    && prompt.source == MessageSource::User
                {
                    attr.origin_message_id.clone_from(&submission_id);
                }
                if !attr.is_empty() {
                    record
                        .submission_attributions
                        .insert(sub_id.to_owned(), attr);
                }
            }
            let prompt_images: Vec<ContentBlock> = prompt
                .images
                .iter()
                .filter(|block| matches!(block, ContentBlock::Image { .. }))
                .cloned()
                .collect();
            let mut content = Vec::with_capacity(1 + prompt_images.len());
            content.push(crate::types::ContentBlock::text(&prompt.model));
            content.extend(prompt_images.iter().cloned());
            if let Some(super::OutboundContextScope::Scoped(raw_scope)) =
                &config.outbound_context_scope
            {
                let scope_key = raw_scope.trim();
                if !scope_key.is_empty() {
                    record
                        .turn_context_scopes
                        .insert(turn_id.clone(), scope_key.to_owned());
                }
            }
            record.messages.push(Message {
                id: submission.map_or_else(
                    || format!("u-{now}"),
                    |id| format!("submission-{id:032x}"),
                ),
                role: Role::User,
                content,
                source: prompt.source.clone(),
                display_text: prompt.display.clone(),
                dispatch_receipt_id: prompt.dispatch_receipt_id.clone(),
                turn_id: Some(turn_id.clone()),
                submission: prompt.submission.clone(),
            });
            let turn_index = record
                .messages
                .iter()
                .filter(|msg| {
                    msg.role == Role::User
                        && matches!(msg.source, MessageSource::User)
                })
                .count()
                .saturating_sub(1);
            record.status = TurnState::Running;
            record.updated_at = now;
            let saved = self.persist_session_locked(&inner, session_id);
            if submission.is_some()
                && let Err(error) = saved
            {
                if let Some(record) = inner.index.get_mut(session_id) {
                    record.messages.pop();
                    (
                        record.status,
                        record.updated_at,
                        record.work_contract,
                        record.submission_revisions,
                        record.pending_router_followups,
                        record.submission_attributions,
                        record.pending_card_resolution,
                    ) = previous;
                    record.pending_card_resolutions = previous_resolutions;
                    record.active_task_version = previous_active_task_version;
                    record.submission_scopes = previous_submission_scopes;
                    if let Some(prev_scope) = previous_turn_context_scope {
                        record.turn_context_scopes.insert(turn_id, prev_scope);
                    } else {
                        record.turn_context_scopes.remove(&turn_id);
                    }
                }
                ticket.finish();
                drop(inner);
                return Err(RunError::Storage(error));
            }
            let is_derived_resume = prompt.display.as_deref() == Some("")
                || prompt
                    .attribution
                    .as_ref()
                    .and_then(|attr| attr.dispatch_identity.as_deref())
                    .is_some_and(|id| id.starts_with("resume:"));
            let prompt_source =
                (!is_derived_resume).then(|| prompt.source.clone());
            let prepared = PreparedTurn {
                approved_shell,
                ticket,
                history,
                prompt_images,
                prompt_source,
                session_role,
                config,
                submission_id,
                turn_id,
                turn_index,
                origin,
                output_root,
            };
            drop(inner);
            (prepared, saved)
        };
        if saved.is_err() {
            self.observer.storage_error(session_id);
        }
        Ok(prepared)
    }

    pub(super) async fn run_prepared(
        &self,
        session_id: &str,
        prompt: &str,
        prepared: PreparedTurn,
        stream: Option<StreamFn>,
    ) -> Result<LoopOutcome, RunError> {
        let PreparedTurn {
            approved_shell,
            ticket,
            history,
            prompt_images,
            prompt_source,
            session_role,
            mut config,
            submission_id,
            turn_id,
            turn_index,
            origin,
            output_root,
        } = prepared;
        let cancel_trace = Arc::new(Mutex::new(CancelTrace::default()));
        let telemetry = Arc::new(TurnTelemetryCollector::new(
            session_id.to_owned(),
            turn_index,
            Some(turn_id.clone()),
            Arc::clone(&self.observer),
        ));
        let cancel_ctx = CancelSettlementContext {
            session_id,
            prompt,
            cancel_trace: &cancel_trace,
            telemetry: &telemetry,
            ticket: &ticket,
        };
        if !ticket.is_current() {
            self.settle_cancelled_run(&cancel_ctx);
            return Ok(LoopOutcome::Aborted);
        }
        config.route.turn_id = Some(turn_id.clone());
        config.route.session_id = Some(session_id.to_owned());
        let raw_stream = stream.unwrap_or_else(|| {
            crate::transport::openai_stream_fn(
                &config.route,
                config.api_key.clone(),
            )
        });
        let guarded_stream =
            crate::transport::guard_truncated_tool_calls(raw_stream);
        let stream = crate::transport::instrument_stream_fn(
            guarded_stream,
            Arc::clone(&telemetry),
            turn_index,
            Some(turn_id.clone()),
            ticket.signal().clone(),
        );
        // Replay through the normal loop and its pre-tool checks, outside
        // provider telemetry. There is no LLM request until the tool returns.
        let stream = if let Some(call) = approved_shell {
            crate::transport::resume_shell_once(
                stream,
                call,
                format!("approved-{turn_id}"),
            )
        } else {
            stream
        };
        let delivery_committer = config.delivery_committer.clone();
        let artifact_receipts = Arc::new(Mutex::new(Vec::new()));
        config.project_session_id = self
            .session(session_id)
            .map(|record| record.effective_root_session_id().to_owned());
        let prepared_tools = prepare_turn_tools(
            &config,
            session_id,
            ticket.signal().clone(),
            submission_id.clone(),
            origin,
            output_root,
            Arc::clone(&artifact_receipts),
        );
        tracing::debug!(
            target: "flowy.prompt",
            stage = "Engine::run_prepared",
            session = %session_id,
            history = history.len(),
            tools = prepared_tools.eager_tools.len(),
            deferred_tools = prepared_tools.deferred_tools.len(),
            model = %config.route.model,
            base_url = %config.route.base_url,
            "→ run_turn"
        );
        let downgrade_observer = Arc::clone(&self.observer);
        let downgrade_publisher = ticket.publisher();
        let downgrade_session = session_id.to_owned();
        let on_vision_downgrade: VisionDowngradeHook =
            Arc::new(move |reason| {
                downgrade_publisher.publish(|| {
                    downgrade_observer
                        .vision_downgraded(&downgrade_session, reason);
                });
            });
        let request = TurnRequest {
            session_id: Some(session_id.to_owned()),
            session_role,
            system: config.system,
            history,
            prompt: prompt.to_owned(),
            prompt_source,
            prompt_images,
            route: config.route,
            tools: prepared_tools.eager_tools,
            deferred_tools: prepared_tools.deferred_tools,
            activated_tools: prepared_tools.activated_tools,
            read_only_tools: prepared_tools.read_only_tools,
            signal: ticket.signal().clone(),
            pre_tool_hook: config.pre_tool_hook,
            on_vision_downgrade: Some(on_vision_downgrade),
            committed_wal_seq: config.committed_wal_seq,
            ledger_seq: config.ledger_seq,
            dynamic_context_tail: prepared_tools.dynamic_context_tail,
            ..TurnRequest::default()
        };
        let stream_tracker = Arc::new(Mutex::new(TurnStreamTracker::default()));
        let emitter = Arc::new(EngineEmitter {
            session: session_id.to_owned(),
            observer: Arc::clone(&self.observer),
            publisher: ticket.publisher(),
            trace: Some(Arc::clone(&cancel_trace)),
            telemetry: Some(Arc::clone(&telemetry)),
            stream_tracker: Arc::clone(&stream_tracker),
        });
        let mut result = run_turn(request, stream, emitter).await;
        // Storage recovery treats a persisted DeliveryCommit as authorization
        // to publish. Check the host gate before that linearization point.
        if let Ok(turn) = &mut result
            && turn.outcome == LoopOutcome::Completed
            && let (Some(committer), Some(sub)) =
                (delivery_committer.as_ref(), submission_id.as_deref())
            && ticket.is_current()
            && !artifact_receipts
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_empty()
            && let Err(reason) = committer
                .validate_staged(session_id, sub, &turn.messages)
                .await
        {
            turn.outcome = LoopOutcome::Failed;
            turn.error = Some(reason);
        }
        let stored = {
            let mut inner = self.lock_inner();
            if !ticket.is_current() {
                drop(inner);
                self.settle_cancelled_run(&cancel_ctx);
                return Ok(LoopOutcome::Aborted);
            }
            let Some(record) = inner.index.get_mut(session_id) else {
                return Ok(LoopOutcome::Aborted);
            };
            let mut before = record.clone();
            record.updated_at = now_ms();
            let mut committed_messages = Vec::new();
            let result = match result {
                Ok(mut result) => {
                    let final_text = result
                        .messages
                        .iter()
                        .rev()
                        .find(|message| message.role == Role::Assistant)
                        .map_or_default(Message::text);
                    if result.outcome == LoopOutcome::Failed {
                        let error = result
                            .error
                            .as_deref()
                            .filter(|text| !text.is_empty())
                            .unwrap_or(final_text.as_str());
                        tracing::warn!(
                            target: "flowy.prompt",
                            stage = "Engine::run_prepared",
                            session = %session_id,
                            error = %crate::loop_runner::log_preview(error, 500),
                            prompt_chars = prompt.chars().count(),
                            new_messages = result.messages.len(),
                            "turn failed"
                        );
                    }
                    let already_streamed = !final_text.is_empty() && {
                        let tracker = stream_tracker
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        !tracker.last_llm_streamed.is_empty()
                            && tracker.last_llm_streamed.trim()
                                == final_text.trim()
                    };
                    if !final_text.is_empty() && !already_streamed {
                        self.observer.assistant_text(session_id, &final_text);
                    }
                    if result.outcome == LoopOutcome::Completed {
                        attach_artifact_receipts(
                            &mut result.messages,
                            &artifact_receipts.lock().unwrap_or_else(
                                std::sync::PoisonError::into_inner,
                            ),
                            session_id,
                            submission_id.as_deref(),
                        );
                    }
                    let mut new_messages = result.messages;
                    // The loop echoes the prompt back (possibly with appended
                    // vision placeholder lines); the engine already stored the
                    // canonical user turn, so drop the duplicate.
                    if new_messages.first().is_some_and(|message| {
                        if message.role != Role::User {
                            return false;
                        }
                        let echoed = message.text();
                        echoed == prompt
                            || echoed.strip_prefix(prompt).is_some_and(|tail| {
                                tail.starts_with("\n[")
                                    || (prompt.is_empty()
                                        && tail.starts_with('['))
                            })
                    }) {
                        new_messages.remove(0);
                    }
                    let error = result.error.clone().or_else(|| {
                        (result.outcome == LoopOutcome::Failed
                            && !final_text.is_empty())
                        .then_some(final_text.clone())
                    });
                    let commit = delivery_commit(
                        &new_messages,
                        session_id,
                        submission_id.as_deref(),
                        record,
                        result.outcome,
                        delivery_committer
                            .as_ref()
                            .and_then(|store| store.dependency()),
                    );
                    clamp_persisted_tool_outputs(&mut new_messages);
                    for msg in &mut new_messages {
                        if msg.turn_id.is_none() {
                            msg.turn_id = Some(turn_id.clone());
                        }
                    }
                    committed_messages.clone_from(&new_messages);
                    record.messages.extend(new_messages);
                    if let Some(commit) = &commit {
                        record.delivery_commits.retain(|previous| {
                            previous.submission_id != commit.submission_id
                        });
                        record.delivery_commits.push(commit.clone());
                    }
                    let pending_approval = result.pending_approval.clone();
                    if let Some(card) = &pending_approval {
                        if let Some(sub_id) = submission_id.as_deref()
                            && let Some(origin) =
                                origin_message_id_in_record(record, sub_id)
                        {
                            record
                                .card_origins
                                .insert(card.card_id().to_owned(), origin);
                        }
                        record
                            .pending_cards
                            .retain(|c| c.card_id() != card.card_id());
                        record.pending_cards.push(card.clone());
                    }
                    let effective_outcome = if result.outcome
                        != LoopOutcome::Aborted
                        && commit.is_none()
                        && (pending_approval.is_some()
                            || (record.role != SessionRole::Router
                                && !record.pending_cards.is_empty()))
                    {
                        LoopOutcome::WaitingForUser
                    } else {
                        result.outcome
                    };
                    let effective_card = pending_approval
                        .or_else(|| record.pending_cards.first().cloned());
                    record.status = if record.role == SessionRole::Router
                        && !record.pending_cards.is_empty()
                        && matches!(
                            effective_outcome,
                            LoopOutcome::Completed | LoopOutcome::Aborted
                        ) {
                        TurnState::WaitingForUser
                    } else {
                        status_for(effective_outcome, error.as_deref())
                    };
                    if let Some(sub_id) = submission_id.as_ref() {
                        match effective_outcome {
                            LoopOutcome::Completed => {
                                let missing = missing_required_for_submission(
                                    record,
                                    sub_id,
                                    config.work_contract.as_ref(),
                                );
                                let outcome_entry = if missing.is_empty() {
                                    SubmissionOutcome::Completed
                                } else {
                                    SubmissionOutcome::Partial { missing }
                                };
                                record
                                    .submission_outcomes
                                    .insert(sub_id.clone(), outcome_entry);
                            }
                            LoopOutcome::Aborted => {
                                record.submission_outcomes.insert(
                                    sub_id.clone(),
                                    SubmissionOutcome::Aborted,
                                );
                            }
                            LoopOutcome::Failed => {
                                record.submission_outcomes.insert(
                                    sub_id.clone(),
                                    SubmissionOutcome::Failed {
                                        message: error
                                            .as_deref()
                                            .map(str::trim)
                                            .filter(|text| !text.is_empty())
                                            .unwrap_or(
                                                "model reported an error",
                                            )
                                            .to_owned(),
                                    },
                                );
                            }
                            LoopOutcome::WaitingForUser => {
                                // Suspended awaiting user confirmation; do not
                                // record a terminal Failed/Aborted outcome.
                            }
                        }
                    }
                    Ok((effective_outcome, commit, effective_card))
                }
                Err(message) => {
                    tracing::warn!(
                        target: "flowy.prompt",
                        stage = "Engine::run_prepared",
                        session = %session_id,
                        error = %crate::loop_runner::log_preview(&message, 500),
                        prompt_chars = prompt.chars().count(),
                        "turn failed"
                    );
                    record.status = TurnState::Error {
                        message: message.clone(),
                    };
                    if let Some(sub_id) = submission_id.as_ref() {
                        record.submission_outcomes.insert(
                            sub_id.clone(),
                            SubmissionOutcome::Failed {
                                message: message.clone(),
                            },
                        );
                    }
                    Err(RunError::Loop(message))
                }
            };
            record.append_telemetry(telemetry.drain());
            if let Err(error) = self.persist_session_locked(&inner, session_id)
            {
                // A later successful save must never resurrect this turn's
                // uncommitted receipts or its DeliveryCommit.
                before.status = TurnState::Error {
                    message: "could not save turn history".to_owned(),
                };
                inner.index.upsert(before);
                let armed = ticket.is_current();
                if armed {
                    inner.finalizing.insert(session_id.to_owned());
                }
                drop(inner);
                if !self.finish_non_commit(armed, &cancel_ctx, || {
                    self.observer.storage_error(session_id);
                    self.observer.finished(session_id, LoopOutcome::Failed);
                }) {
                    return Ok(LoopOutcome::Aborted);
                }
                return Err(RunError::Storage(error));
            }
            match result {
                Ok((outcome, Some(commit), _)) => {
                    // This lock also serializes request_cancel. The successful
                    // history save is the delivery's linearization point.
                    inner.finalizing.insert(session_id.to_owned());
                    drop(inner);
                    (outcome, commit, committed_messages)
                }
                Ok((LoopOutcome::WaitingForUser, None, Some(card))) => {
                    let armed = ticket.is_current();
                    if armed {
                        inner.finalizing.insert(session_id.to_owned());
                    }
                    drop(inner);
                    if !self.finish_non_commit(armed, &cancel_ctx, || {
                        if !committed_messages.is_empty() {
                            self.observer.turn_messages_committed(
                                session_id,
                                &committed_messages,
                            );
                        }
                        self.observer.waiting_for_user(session_id, &card);
                    }) {
                        return Ok(LoopOutcome::Aborted);
                    }
                    return Ok(LoopOutcome::WaitingForUser);
                }
                Ok((outcome, None, _)) => {
                    // History is durably saved; keep `inner.finalizing` armed
                    // across `observer.finished` so `request_cancel` cannot
                    // split durable history from live UI state and
                    // `wait_until_idle` never wakes up before live status leaves
                    // `Running`.
                    let armed = ticket.is_current();
                    if armed {
                        inner.finalizing.insert(session_id.to_owned());
                    }
                    drop(inner);
                    if !self.finish_non_commit(armed, &cancel_ctx, || {
                        if !committed_messages.is_empty() {
                            self.observer.turn_messages_committed(
                                session_id,
                                &committed_messages,
                            );
                        }
                        self.observer.finished(session_id, outcome);
                    }) {
                        return Ok(LoopOutcome::Aborted);
                    }
                    return Ok(outcome);
                }
                Err(error) => {
                    let armed = ticket.is_current();
                    if armed {
                        inner.finalizing.insert(session_id.to_owned());
                    }
                    drop(inner);
                    if !self.finish_non_commit(armed, &cancel_ctx, || {
                        self.observer.finished(session_id, LoopOutcome::Failed);
                    }) {
                        return Ok(LoopOutcome::Aborted);
                    }
                    return Err(error);
                }
            }
        };
        let (pending_outcome, commit, committed_messages) = stored;
        let mut finalizing_guard = FinalizingGuard {
            engine: self,
            session_id: session_id.to_owned(),
            armed: true,
        };
        if ticket.is_current() && !committed_messages.is_empty() {
            self.observer
                .turn_messages_committed(session_id, &committed_messages);
        }
        self.observer.saving_files(session_id);
        let committed = match delivery_committer {
            Some(committer) => committer.commit(&commit).await,
            None => Err("artifact delivery store is unavailable".to_owned()),
        };
        let outcome = match committed {
            Ok(()) => {
                // `inner.finalizing` already blocks `request_cancel`; avoid
                // holding `RunFence::active` across `delivery_committed` disk
                // audit/index fsyncs.
                if ticket.is_current() {
                    self.observer.delivery_committed(&commit);
                }
                Ok(pending_outcome)
            }
            Err(error) => {
                tracing::error!(
                    target: "flowy.storage",
                    operation = "commit delivered artifacts",
                    session = %session_id,
                    error = %error,
                    "storage operation failed"
                );
                self.observer.delivery_failed(&commit, &error);
                Err(RunError::Storage(std::io::Error::other(error)))
            }
        };
        // Keep the per-session flight active while the store writes its marker.
        // Notify observer while the RunFence still blocks replacement runs and
        // `inner.finalizing` still blocks cancellation, without holding
        // `self.inner` across the observer callback.
        if ticket.is_current() {
            self.observer.finished(
                session_id,
                outcome.as_ref().copied().unwrap_or(LoopOutcome::Failed),
            );
        }
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        finalizing_guard.armed = false;
        let clean = ticket.finish();
        inner.finalizing.remove(session_id);
        drop(inner);
        if !clean {
            return Ok(LoopOutcome::Aborted);
        }
        outcome
    }
}

/// Cap huge tool output strings (e.g., 2 MiB `read_file` dumps) before
/// persisting them into `history.json`, preserving all normal JSON tool results.
fn clamp_persisted_tool_outputs(messages: &mut [Message]) {
    const MAX_PERSISTED_TOOL_CHARS: usize = 64 * 1024;
    const SUFFIX: &str = "\n...[truncated in persisted history]";
    for message in messages {
        if !matches!(message.source, MessageSource::Tool { .. }) {
            continue;
        }
        for block in &mut message.content {
            if let ContentBlock::ToolResult { content, .. } = block {
                for inner in content {
                    if let ContentBlock::Text { text } = inner
                        && text.chars().count() > MAX_PERSISTED_TOOL_CHARS
                    {
                        let mut clipped: String = text
                            .chars()
                            .take(MAX_PERSISTED_TOOL_CHARS)
                            .collect();
                        clipped.push_str(SUFFIX);
                        *text = clipped;
                    }
                }
            }
        }
    }
}

struct FinalizingGuard<'a> {
    engine: &'a Engine,
    session_id: String,
    armed: bool,
}

impl Drop for FinalizingGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let mut inner = self
                .engine
                .inner
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            inner.finalizing.remove(&self.session_id);
        }
    }
}

fn attach_artifact_receipts(
    messages: &mut [Message],
    receipts: &[ArtifactReceipt],
    session_id: &str,
    submission_id: Option<&str>,
) {
    for message in messages {
        if !matches!(&message.source, MessageSource::Tool { tool } if tool == "publish_file")
        {
            continue;
        }
        for block in &mut message.content {
            if let ContentBlock::ToolResult {
                tool_call_id,
                is_error,
                artifact,
                ..
            } = block
                && *is_error != Some(true)
            {
                *artifact = receipts
                    .iter()
                    .find(|receipt| {
                        receipt.session_id == session_id
                            && Some(receipt.submission_id.as_str())
                                == submission_id
                            && receipt.tool_call_id == *tool_call_id
                    })
                    .cloned()
                    .map(Box::new);
            }
        }
    }
}

fn missing_required_for_submission(
    record: &SessionRecord,
    submission_id: &str,
    contract: Option<&crate::WorkContract>,
) -> Vec<String> {
    let Some(contract) = contract else {
        return Vec::new();
    };
    if contract.required_items.is_empty() {
        return Vec::new();
    }
    let current_rev = record
        .submission_revisions
        .get(submission_id)
        .copied()
        .unwrap_or(contract.revision);
    let committed_ids: std::collections::HashSet<&str> = record
        .delivery_commits
        .iter()
        .filter(|commit| {
            commit.completed_successfully
                && (commit.submission_id == submission_id
                    || record
                        .submission_revisions
                        .get(&commit.submission_id)
                        .copied()
                        == Some(current_rev))
        })
        .flat_map(|commit| commit.artifact_ids.iter().map(String::as_str))
        .collect();
    let mut delivered: Vec<(String, String)> = Vec::new();
    for message in &record.messages {
        for block in &message.content {
            if let ContentBlock::ToolResult {
                artifact: Some(receipt),
                ..
            } = block
                && receipt.session_id == record.id
                && committed_ids.contains(receipt.artifact_id.as_str())
                && !crate::session::is_scratch_deliverable_name(
                    &receipt.display_name,
                    &receipt.delivery_key,
                )
            {
                let receipt_rev = record
                    .submission_revisions
                    .get(&receipt.submission_id)
                    .copied();
                if receipt.submission_id == submission_id
                    || receipt_rev == Some(current_rev)
                {
                    delivered.push((
                        receipt.display_name.clone(),
                        receipt.delivery_key.clone(),
                    ));
                }
            }
        }
    }
    let pairs: Vec<(&str, &str)> = delivered
        .iter()
        .map(|(name, key)| (name.as_str(), key.as_str()))
        .collect();
    contract.missing_deliverables(&pairs)
}

fn delivery_commit(
    messages: &[Message],
    session_id: &str,
    submission_id: Option<&str>,
    record: &SessionRecord,
    outcome: LoopOutcome,
    dependency: Option<DeliveryDependency>,
) -> Option<DeliveryCommit> {
    if outcome != LoopOutcome::Completed {
        return None;
    }
    let submission_id = submission_id?;
    let mut artifact_ids = Vec::new();
    for message in messages {
        for block in &message.content {
            if let ContentBlock::ToolResult {
                artifact: Some(receipt),
                ..
            } = block
                && receipt.session_id == session_id
                && receipt.submission_id == submission_id
                && !artifact_ids.contains(&receipt.artifact_id)
            {
                artifact_ids.push(receipt.artifact_id.clone());
            }
        }
    }
    if artifact_ids.is_empty() {
        return None;
    }
    Some(DeliveryCommit {
        session_id: session_id.to_owned(),
        submission_id: submission_id.to_owned(),
        artifact_ids,
        completed_successfully: true,
        committed_at_ms: now_ms(),
        origin: record.origin.clone(),
        origin_title_snapshot: record.title.clone(),
        dependency,
    })
}

struct PreparedTurnTools {
    eager_tools: Vec<Arc<dyn rpi_agent::AgentTool>>,
    deferred_tools: Vec<Arc<dyn rpi_agent::AgentTool>>,
    activated_tools: Option<ActivatedToolSet>,
    read_only_tools: HashSet<String>,
    dynamic_context_tail: Option<String>,
}

fn prepare_turn_tools(
    config: &EngineConfig,
    session_id: &str,
    signal: CancelToken,
    submission_id: Option<String>,
    session_origin: SessionOrigin,
    output_root: Option<PathBuf>,
    artifact_receipts: Arc<Mutex<Vec<ArtifactReceipt>>>,
) -> PreparedTurnTools {
    let run_ctx = ToolRunContext {
        signal,
        agent_id: Some(session_id.to_owned()),
        project_session_id: config.project_session_id.clone(),
        cwd: config.cwd.clone(),
        todos: config.todos.clone(),
        submission_id,
        session_origin,
        output_root,
        artifact_delivery_available: config.delivery_committer.is_some(),
    };
    if !config.registry.has_deferred() {
        let eager_tools = config
            .registry
            .definitions()
            .into_iter()
            .filter_map(|definition| {
                RegistryTool::new_with_artifact_sink(
                    config.registry.clone(),
                    definition,
                    run_ctx.clone(),
                    Some(Arc::clone(&artifact_receipts)),
                )
                .ok()
                .map(|tool| -> Arc<dyn rpi_agent::AgentTool> { Arc::new(tool) })
            })
            .collect();
        return PreparedTurnTools {
            eager_tools,
            deferred_tools: Vec::new(),
            activated_tools: None,
            read_only_tools: config.registry.read_only_tool_names(),
            dynamic_context_tail: config.dynamic_context_tail.clone(),
        };
    }

    let turn_registry = config.registry.fork();
    let activated =
        ActivatedToolSet::new(config.pre_activated_tools.iter().cloned());
    if turn_registry.get(TOOL_SEARCH_NAME).is_none() {
        turn_registry.register(tool_search_definition(
            &turn_registry,
            activated.clone(),
        ));
    }

    let mut eager_tools = Vec::new();
    let mut deferred_tools = Vec::new();
    for definition in turn_registry.definitions() {
        let is_deferred = definition.exposure() == ToolExposure::Deferred
            && !activated.contains(&definition.name);
        let Ok(tool) = RegistryTool::new_with_artifact_sink(
            turn_registry.clone(),
            definition,
            run_ctx.clone(),
            Some(Arc::clone(&artifact_receipts)),
        ) else {
            continue;
        };
        let boxed: Arc<dyn rpi_agent::AgentTool> = Arc::new(tool);
        if is_deferred {
            deferred_tools.push(boxed);
        } else {
            eager_tools.push(boxed);
        }
    }

    let mut dynamic_context_tail = config.dynamic_context_tail.clone();
    if let Some(catalog) = format_deferred_tool_catalog(&turn_registry) {
        let already_present =
            config.system.contains("[DeferredToolsAvailable]")
                || dynamic_context_tail
                    .as_deref()
                    .is_some_and(|t| t.contains("[DeferredToolsAvailable]"));
        if !already_present {
            match &mut dynamic_context_tail {
                Some(tail) if !tail.trim().is_empty() => {
                    tail.push_str("\n\n");
                    tail.push_str(&catalog);
                }
                _ => dynamic_context_tail = Some(catalog),
            }
        }
    }

    PreparedTurnTools {
        eager_tools,
        deferred_tools,
        activated_tools: Some(activated),
        read_only_tools: turn_registry.read_only_tool_names(),
        dynamic_context_tail,
    }
}

fn cancelled_terminal_status(record: &SessionRecord) -> TurnState {
    if record.role == SessionRole::Router && !record.pending_cards.is_empty() {
        TurnState::WaitingForUser
    } else {
        TurnState::Stopped
    }
}

fn status_for(outcome: LoopOutcome, error: Option<&str>) -> TurnState {
    match outcome {
        LoopOutcome::Completed => TurnState::Completed,
        LoopOutcome::Aborted => TurnState::Stopped,
        LoopOutcome::WaitingForUser => TurnState::WaitingForUser,
        LoopOutcome::Failed => TurnState::Error {
            message: error
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .unwrap_or("model reported an error")
                .to_owned(),
        },
    }
}

fn is_tool_result_message(message: &Message) -> bool {
    matches!(message.source, MessageSource::Tool { .. })
        || message
            .content
            .iter()
            .any(|block| matches!(block, ContentBlock::ToolResult { .. }))
}

fn is_synthetic_turn_boundary_id(id: &str) -> bool {
    id.strip_prefix("turn:").is_some_and(|rest| {
        !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())
    })
}

/// Drops the entire user turn identified by `folded_through_user_message_id`
/// (including its assistant replies and `ToolCall`/`ToolResult` pairs) from
/// the outbound history slice without mutating `SessionRecord::messages`.
///
/// Always starts the returned slice at a subsequent non-tool-result
/// `Role::User` message (so post-fold `CardResume` / `SystemEvent` /
/// `AutomationResult` / `Reminder` survive), or returns an empty `Vec` if no
/// newer user turn exists yet, so an orphaned `ToolResult` can never leak into
/// the model context. Returns `messages.to_vec()` ONLY when the boundary is
/// `None`; any `Some(...)` boundary that is blank, synthetic (`turn:N`), or
/// missing from `messages` fails closed by returning `Vec::new()`.
fn slice_history_after_fold_boundary(
    messages: &[Message],
    folded_through_user_message_id: Option<&str>,
) -> Vec<Message> {
    let Some(raw_boundary) = folded_through_user_message_id else {
        return messages.to_vec();
    };
    let boundary_id = raw_boundary.trim();
    if boundary_id.is_empty() || is_synthetic_turn_boundary_id(boundary_id) {
        return Vec::new();
    }
    let Some(boundary_idx) = messages.iter().position(|msg| {
        msg.id == boundary_id
            && msg.role == Role::User
            && !is_tool_result_message(msg)
    }) else {
        return Vec::new();
    };
    let Some(next_rel) = messages[boundary_idx + 1..]
        .iter()
        .position(|msg| msg.role == Role::User && !is_tool_result_message(msg))
    else {
        return Vec::new();
    };
    messages[boundary_idx + 1 + next_rel..].to_vec()
}

fn message_recorded_scope<'a>(
    message: &Message,
    turn_scopes: &'a std::collections::BTreeMap<String, String>,
) -> Option<&'a str> {
    message
        .turn_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .and_then(|tid| turn_scopes.get(tid))
        .or_else(|| turn_scopes.get(&message.id))
        .map(String::as_str)
        .map(str::trim)
        .filter(|scope| !scope.is_empty())
}

/// Filters outbound model history to turns attributed to the confirmed
/// submission-time [`super::OutboundContextScope`], running strictly before
/// compaction and message serialization without mutating durable history.
///
/// - `None`: leaves `messages` untouched (Workers, standard sessions, tests).
/// - `Some(UnknownFailClosed)`: fails closed with an empty history.
/// - `Some(Scoped(key))`: keeps only whole turns whose leader message is
///   durably attributed to `key`, excluding foreign scopes and unattributed
///   legacy messages without guessing ownership, while preserving valid
///   `Assistant(ToolCall) -> ToolResult` pairing (never emitting orphaned
///   `ToolResult` messages).
fn filter_history_by_context_scope(
    messages: &[Message],
    turn_scopes: &std::collections::BTreeMap<String, String>,
    scope: Option<&super::OutboundContextScope>,
) -> Vec<Message> {
    let Some(scope) = scope else {
        return messages.to_vec();
    };
    let target = match scope {
        super::OutboundContextScope::UnknownFailClosed => return Vec::new(),
        super::OutboundContextScope::Scoped(raw) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Vec::new();
            }
            trimmed
        }
    };

    let mut out = Vec::with_capacity(messages.len());
    let mut current_turn_included = false;
    let mut open_tool_call_ids: HashSet<String> = HashSet::new();

    for message in messages {
        if message.role == Role::User && !is_tool_result_message(message) {
            open_tool_call_ids.clear();
            current_turn_included =
                message_recorded_scope(message, turn_scopes) == Some(target);
            if current_turn_included {
                out.push(message.clone());
            }
            continue;
        }
        if !current_turn_included {
            continue;
        }
        if let Some(msg_scope) = message_recorded_scope(message, turn_scopes)
            && msg_scope != target
        {
            continue;
        }
        if is_tool_result_message(message) {
            let mut has_result = false;
            let mut all_paired = true;
            for block in &message.content {
                if let ContentBlock::ToolResult { tool_call_id, .. } = block {
                    has_result = true;
                    if !open_tool_call_ids.contains(tool_call_id) {
                        all_paired = false;
                        break;
                    }
                }
            }
            if has_result && all_paired {
                out.push(message.clone());
            }
            continue;
        }
        if message.role == Role::Assistant {
            open_tool_call_ids.clear();
            for block in &message.content {
                if let ContentBlock::ToolCall { id, .. } = block {
                    open_tool_call_ids.insert(id.clone());
                }
            }
            out.push(message.clone());
        }
    }
    out
}

const PRIOR_SEARCH_HISTORY_OMITTED: &str = concat!(
    "[Prior search_history result omitted; ",
    "re-run search_history in the current authorized turn if needed.]"
);
const PRIOR_READ_HISTORY_OMITTED: &str = concat!(
    "[Prior read_history result omitted; ",
    "re-run search_history and read_history in the current authorized turn ",
    "if needed.]"
);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PriorHistoryToolKind {
    SearchHistory,
    ReadHistory,
}

impl PriorHistoryToolKind {
    fn from_tool_name(name: &str) -> Option<Self> {
        let trimmed = name.trim();
        if trimmed.eq_ignore_ascii_case("search_history") {
            Some(Self::SearchHistory)
        } else if trimmed.eq_ignore_ascii_case("read_history") {
            Some(Self::ReadHistory)
        } else {
            None
        }
    }

    const fn omitted_result_placeholder(self) -> &'static str {
        match self {
            Self::SearchHistory => PRIOR_SEARCH_HISTORY_OMITTED,
            Self::ReadHistory => PRIOR_READ_HISTORY_OMITTED,
        }
    }
}

/// Strips plaintext arguments and returned bodies from prior-turn
/// `search_history` and `read_history` tool exchanges in an outbound history
/// copy without mutating durable `SessionRecord::messages`.
///
/// Preserves `ToolCall` / `ToolResult` call-ID pairing with valid empty JSON
/// arguments (`"{}"`) and a minimal non-leaking placeholder instructing the
/// model to re-run authorized retrieval in the current turn. Normalizes
/// redacted results' `is_error` to `None` so prior history tool errors cannot
/// enter a newly built compaction checkpoint. Leaves all other tools,
/// active-turn visibility, callbacks, and already-sent assistant prose
/// untouched.
fn redact_prior_history_tool_exchanges(
    mut messages: Vec<Message>,
) -> Vec<Message> {
    let mut redacted_call_ids: HashMap<String, PriorHistoryToolKind> =
        HashMap::new();
    let mut has_history_tool_source = false;

    for message in &messages {
        if let MessageSource::Tool { tool } = &message.source
            && PriorHistoryToolKind::from_tool_name(tool).is_some()
        {
            has_history_tool_source = true;
        }
        for block in &message.content {
            if let ContentBlock::ToolCall { id, name, .. } = block
                && let Some(kind) = PriorHistoryToolKind::from_tool_name(name)
            {
                redacted_call_ids.insert(id.clone(), kind);
            }
        }
    }

    if redacted_call_ids.is_empty() && !has_history_tool_source {
        return messages;
    }

    for message in &mut messages {
        let source_kind = match &message.source {
            MessageSource::Tool { tool } => {
                PriorHistoryToolKind::from_tool_name(tool)
            }
            MessageSource::User
            | MessageSource::CardResume
            | MessageSource::SystemEvent { .. }
            | MessageSource::AutomationResult(_)
            | MessageSource::Reminder { .. }
            | MessageSource::Model { .. } => None,
        };
        if source_kind.is_some() {
            message.display_text = None;
        }
        let mut saw_tool_result = false;
        for block in &mut message.content {
            match block {
                ContentBlock::ToolCall {
                    name, arguments, ..
                } if PriorHistoryToolKind::from_tool_name(name).is_some() => {
                    arguments.clear();
                    arguments.push_str("{}");
                }
                ContentBlock::ToolResult {
                    tool_call_id,
                    content,
                    is_error,
                    artifact,
                } => {
                    let Some(kind) = source_kind.or_else(|| {
                        redacted_call_ids.get(tool_call_id.as_str()).copied()
                    }) else {
                        continue;
                    };
                    saw_tool_result = true;
                    *content = vec![ContentBlock::text(
                        kind.omitted_result_placeholder(),
                    )];
                    *is_error = None;
                    *artifact = None;
                }
                ContentBlock::Text { .. }
                | ContentBlock::Reasoning { .. }
                | ContentBlock::Image { .. }
                | ContentBlock::ToolCall { .. } => {}
            }
        }
        if let Some(kind) = source_kind {
            if saw_tool_result {
                message.content.retain(|block| {
                    matches!(block, ContentBlock::ToolResult { .. })
                });
            } else {
                message.content =
                    vec![ContentBlock::text(kind.omitted_result_placeholder())];
            }
        }
    }

    messages
}

#[cfg(test)]
mod fold_slice_tests {
    use std::collections::BTreeMap;

    use super::{
        PRIOR_READ_HISTORY_OMITTED, PRIOR_SEARCH_HISTORY_OMITTED,
        filter_history_by_context_scope, redact_prior_history_tool_exchanges,
        slice_history_after_fold_boundary,
    };
    use crate::engine::OutboundContextScope;
    use crate::types::{ContentBlock, Message, MessageSource, Role};

    fn msg(
        id: &str,
        role: Role,
        source: MessageSource,
        content: Vec<ContentBlock>,
    ) -> Message {
        Message {
            id: id.to_owned(),
            role,
            content,
            source,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        }
    }

    #[test]
    fn r07_fold_slice_drops_entire_turn_including_tool_pairs() {
        let messages = vec![
            msg(
                "u1",
                Role::User,
                MessageSource::User,
                vec![ContentBlock::text("secret old prompt")],
            ),
            msg(
                "a1",
                Role::Assistant,
                MessageSource::Model {
                    provider: "p".to_owned(),
                    model: "m".to_owned(),
                },
                vec![ContentBlock::ToolCall {
                    id: "c1".to_owned(),
                    name: "read".to_owned(),
                    arguments: "{}".to_owned(),
                }],
            ),
            msg(
                "t1",
                Role::User,
                MessageSource::Tool {
                    tool: "read".to_owned(),
                },
                vec![ContentBlock::ToolResult {
                    tool_call_id: "c1".to_owned(),
                    content: vec![ContentBlock::text("tool payload")],
                    is_error: None,
                    artifact: None,
                }],
            ),
            msg(
                "a2",
                Role::Assistant,
                MessageSource::Model {
                    provider: "p".to_owned(),
                    model: "m".to_owned(),
                },
                vec![ContentBlock::text("old final reply")],
            ),
            msg(
                "u2",
                Role::User,
                MessageSource::User,
                vec![ContentBlock::text("fresh prompt")],
            ),
            msg(
                "a3",
                Role::Assistant,
                MessageSource::Model {
                    provider: "p".to_owned(),
                    model: "m".to_owned(),
                },
                vec![ContentBlock::text("fresh reply")],
            ),
        ];

        // None keeps full history.
        assert_eq!(slice_history_after_fold_boundary(&messages, None).len(), 6);

        // Folding through u1 drops u1, a1 (ToolCall), t1 (ToolResult), and a2.
        let sliced = slice_history_after_fold_boundary(&messages, Some("u1"));
        let ids: Vec<&str> = sliced.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["u2", "a3"]);

        // Folding through the latest turn u2 returns empty history.
        let empty = slice_history_after_fold_boundary(&messages, Some("u2"));
        assert!(empty.is_empty(), "expected empty slice, got {empty:?}");

        // Unknown, blank, synthetic, or cropped boundaries fail closed (empty).
        for boundary in ["missing", "", "   ", "turn:0", "t1"] {
            let res =
                slice_history_after_fold_boundary(&messages, Some(boundary));
            assert!(
                res.is_empty(),
                "boundary {boundary:?} must fail closed, got {res:?}"
            );
        }
        // History cropped so u1 is gone leaving only [u2, a3]: still fails closed.
        let cropped = messages[4..].to_vec();
        let cropped_res =
            slice_history_after_fold_boundary(&cropped, Some("u1"));
        assert!(
            cropped_res.is_empty(),
            "cropped history missing boundary must fail closed, got {cropped_res:?}"
        );

        // Post-fold SystemEvent / CardResume (Role::User, non-ToolResult)
        // survives after u1's assistant/tool tail is stripped (R-2 #6).
        let with_post_event = vec![
            messages[0].clone(),
            messages[1].clone(),
            messages[2].clone(),
            messages[3].clone(),
            msg(
                "evt1",
                Role::User,
                MessageSource::SystemEvent {
                    event_kind: "batch".to_owned(),
                },
                vec![ContentBlock::text("[WorkEventBatch] done")],
            ),
            msg(
                "cr1",
                Role::User,
                MessageSource::CardResume,
                vec![ContentBlock::text("[CardChoiceConfirmed]")],
            ),
            messages[4].clone(),
        ];
        let sliced_evt =
            slice_history_after_fold_boundary(&with_post_event, Some("u1"));
        let evt_ids: Vec<&str> =
            sliced_evt.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(evt_ids, vec!["evt1", "cr1", "u2"]);
    }

    #[test]
    fn context_scope_filter_isolates_scopes_preserves_tool_pairs_and_protects_legacy()
     {
        let mut u_legacy = msg(
            "u-legacy",
            Role::User,
            MessageSource::User,
            vec![ContentBlock::text("legacy unknown prompt")],
        );
        u_legacy.turn_id = None;
        let a_legacy = msg(
            "a-legacy",
            Role::Assistant,
            MessageSource::Model {
                provider: "p".to_owned(),
                model: "m".to_owned(),
            },
            vec![ContentBlock::text("legacy unknown reply")],
        );

        let mut u_a = msg(
            "u-a",
            Role::User,
            MessageSource::User,
            vec![ContentBlock::text("project a prompt")],
        );
        u_a.turn_id = Some("turn-a".to_owned());
        let mut a_a_call = msg(
            "a-a-call",
            Role::Assistant,
            MessageSource::Model {
                provider: "p".to_owned(),
                model: "m".to_owned(),
            },
            vec![ContentBlock::ToolCall {
                id: "call-a1".to_owned(),
                name: "inspect_file".to_owned(),
                arguments: "{}".to_owned(),
            }],
        );
        a_a_call.turn_id = Some("turn-a".to_owned());
        let mut t_a = msg(
            "t-a",
            Role::User,
            MessageSource::Tool {
                tool: "inspect_file".to_owned(),
            },
            vec![ContentBlock::ToolResult {
                tool_call_id: "call-a1".to_owned(),
                content: vec![ContentBlock::text("tool result a")],
                is_error: None,
                artifact: None,
            }],
        );
        t_a.turn_id = Some("turn-a".to_owned());
        let mut a_a_final = msg(
            "a-a-final",
            Role::Assistant,
            MessageSource::Model {
                provider: "p".to_owned(),
                model: "m".to_owned(),
            },
            vec![ContentBlock::text("reply a")],
        );
        a_a_final.turn_id = Some("turn-a".to_owned());

        let mut u_b = msg(
            "u-b",
            Role::User,
            MessageSource::User,
            vec![ContentBlock::text("project b prompt")],
        );
        u_b.turn_id = Some("turn-b".to_owned());
        let mut orphan_t_b = msg(
            "t-b-orphan",
            Role::User,
            MessageSource::Tool {
                tool: "inspect_file".to_owned(),
            },
            vec![ContentBlock::ToolResult {
                tool_call_id: "missing-call".to_owned(),
                content: vec![ContentBlock::text("orphan payload")],
                is_error: None,
                artifact: None,
            }],
        );
        orphan_t_b.turn_id = Some("turn-b".to_owned());
        let mut a_b = msg(
            "a-b",
            Role::Assistant,
            MessageSource::Model {
                provider: "p".to_owned(),
                model: "m".to_owned(),
            },
            vec![ContentBlock::text("reply b")],
        );
        a_b.turn_id = Some("turn-b".to_owned());

        let all = vec![
            u_legacy, a_legacy, u_a, a_a_call, t_a, a_a_final, u_b, orphan_t_b,
            a_b,
        ];
        let mut scopes = BTreeMap::new();
        scopes.insert("turn-a".to_owned(), "project:v1:aaa".to_owned());
        scopes.insert("turn-b".to_owned(), "project:v1:bbb".to_owned());

        // None leaves history unchanged.
        assert_eq!(
            filter_history_by_context_scope(&all, &scopes, None).len(),
            all.len()
        );

        // Project A gets only turn-a with complete ToolCall -> ToolResult pairing.
        let scoped_a = filter_history_by_context_scope(
            &all,
            &scopes,
            Some(&OutboundContextScope::Scoped("project:v1:aaa".to_owned())),
        );
        let ids_a: Vec<&str> = scoped_a.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids_a, vec!["u-a", "a-a-call", "t-a", "a-a-final"]);

        // Project B gets only turn-b, drops A and legacy, and strips orphaned ToolResult.
        let scoped_b = filter_history_by_context_scope(
            &all,
            &scopes,
            Some(&OutboundContextScope::Scoped("project:v1:bbb".to_owned())),
        );
        let ids_b: Vec<&str> = scoped_b.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids_b, vec!["u-b", "a-b"]);

        // Home and UnknownFailClosed never inherit legacy unattributed messages.
        assert_eq!(
            filter_history_by_context_scope(
                &all,
                &scopes,
                Some(&OutboundContextScope::Scoped("home".to_owned())),
            ),
            Vec::<Message>::new()
        );
        assert_eq!(
            filter_history_by_context_scope(
                &all,
                &scopes,
                Some(&OutboundContextScope::UnknownFailClosed),
            ),
            Vec::<Message>::new()
        );
    }

    #[test]
    fn prior_history_redaction_strips_args_bodies_and_errors_without_breaking_pairs()
     {
        let original = vec![
            msg(
                "u1",
                Role::User,
                MessageSource::User,
                vec![ContentBlock::text("check prior discussion")],
            ),
            msg(
                "a-calls",
                Role::Assistant,
                MessageSource::Model {
                    provider: "p".to_owned(),
                    model: "m".to_owned(),
                },
                vec![
                    ContentBlock::ToolCall {
                        id: "c-search".to_owned(),
                        name: "search_history".to_owned(),
                        arguments: r#"{"query":"SECRET_Q","scope":"project"}"#
                            .to_owned(),
                    },
                    ContentBlock::ToolCall {
                        id: "c-read".to_owned(),
                        name: "read_history".to_owned(),
                        arguments: r#"{"hit_id":"h-sec-1","before":2}"#
                            .to_owned(),
                    },
                    ContentBlock::ToolCall {
                        id: "c-normal".to_owned(),
                        name: "read_file".to_owned(),
                        arguments: r#"{"path":"notes.md"}"#.to_owned(),
                    },
                ],
            ),
            msg(
                "t-search",
                Role::User,
                MessageSource::Tool {
                    tool: "search_history".to_owned(),
                },
                vec![ContentBlock::ToolResult {
                    tool_call_id: "c-search".to_owned(),
                    content: vec![ContentBlock::text(
                        r#"{"hits":[{"hit_id":"h-sec-1","snippet":"OLD_SNIP"}]}"#,
                    )],
                    is_error: Some(false),
                    artifact: None,
                }],
            ),
            msg(
                "t-read",
                Role::User,
                MessageSource::Tool {
                    tool: "read_history".to_owned(),
                },
                vec![ContentBlock::ToolResult {
                    tool_call_id: "c-read".to_owned(),
                    content: vec![ContentBlock::text(
                        "HISTORY_ERR_LEAK: SECRET_BODY",
                    )],
                    is_error: Some(true),
                    artifact: None,
                }],
            ),
            msg(
                "t-normal",
                Role::User,
                MessageSource::Tool {
                    tool: "read_file".to_owned(),
                },
                vec![ContentBlock::ToolResult {
                    tool_call_id: "c-normal".to_owned(),
                    content: vec![ContentBlock::text("NORMAL_FILE_BODY")],
                    is_error: Some(false),
                    artifact: None,
                }],
            ),
            msg(
                "a-final",
                Role::Assistant,
                MessageSource::Model {
                    provider: "p".to_owned(),
                    model: "m".to_owned(),
                },
                vec![ContentBlock::text("already sent reply")],
            ),
        ];

        let snapshot = original.clone();
        let redacted = redact_prior_history_tool_exchanges(original);

        assert_eq!(redacted.len(), snapshot.len());
        assert_eq!(
            redacted[1].content,
            vec![
                ContentBlock::ToolCall {
                    id: "c-search".to_owned(),
                    name: "search_history".to_owned(),
                    arguments: "{}".to_owned(),
                },
                ContentBlock::ToolCall {
                    id: "c-read".to_owned(),
                    name: "read_history".to_owned(),
                    arguments: "{}".to_owned(),
                },
                ContentBlock::ToolCall {
                    id: "c-normal".to_owned(),
                    name: "read_file".to_owned(),
                    arguments: r#"{"path":"notes.md"}"#.to_owned(),
                },
            ]
        );
        assert_eq!(
            redacted[2].content,
            vec![ContentBlock::ToolResult {
                tool_call_id: "c-search".to_owned(),
                content: vec![ContentBlock::text(PRIOR_SEARCH_HISTORY_OMITTED)],
                is_error: None,
                artifact: None,
            }]
        );
        assert_eq!(
            redacted[3].content,
            vec![ContentBlock::ToolResult {
                tool_call_id: "c-read".to_owned(),
                content: vec![ContentBlock::text(PRIOR_READ_HISTORY_OMITTED)],
                is_error: None,
                artifact: None,
            }]
        );
        assert_eq!(redacted[4], snapshot[4]);
        assert_eq!(redacted[5], snapshot[5]);
    }
}
