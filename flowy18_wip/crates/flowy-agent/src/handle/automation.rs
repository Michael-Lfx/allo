//! Automations live inside the conversation that created them.
//!
//! - Only a read-write Worker the user dispatched in a conversation gets the
//!   automation tools; it creates automations owned by that conversation.
//! - A due `AgentTask` dispatches a new Worker under the conversation's Router,
//!   exactly like `dispatch_work`. The Router does not announce it. When it
//!   ends, the host writes the Worker's final text back to the conversation
//!   as one block, into the model history and as a visible row, once the
//!   conversation's running turn (if any) has ended.
//! - A due `Reminder` is saved as a message in the conversation.
//!
//! - `automation_run_now` starts the same kind of run immediately (a test
//!   run). It reports in the conversation like a scheduled run and leaves
//!   the schedule unchanged.
//!
//! No session is created outside the conversation.

use std::sync::{Arc, Weak};
use std::time::Duration;

use flowy_agent_core::{
    AutomationResultMetadata, AutomationRunOutcome, ContentBlock, Engine,
    Message, MessageSource, Role, SessionOrigin, SessionRecord, SessionRole,
    TurnScope, WorkAccessMode,
};
use flowy_automation::{
    Access, Action, Automation, AutomationService, CancelToken as RunCancel,
    DeliverFuture, Run, RunExecutor, RunFuture, RunId, RunOutcome, RunReport,
    RunStatus,
};

use super::observer::persist_index;
use super::router::{ChildWorkState, DispatchWorkRequest};
use super::work_events::extract_worker_submission_output;
use super::{AgentHandle, AgentRuntime, ChatLine, lock};

const POLL: Duration = Duration::from_millis(500);
/// How many times a write-back waits for the conversation's running turn to
/// end (about ten minutes at `POLL`).
const DELIVER_ATTEMPTS: u32 = 1_200;
/// How long a cancelled Worker may take to stop before the run is closed.
const CANCEL_SETTLE: Duration = Duration::from_secs(30);
/// Dispatch `request_id` prefix that marks Workers started by a run.
const RUN_REQUEST_PREFIX: &str = "automation-run-";

/// Canonical outbound-context key for an automation's persisted owner scope.
///
/// Missing, malformed, or unknown scopes deliberately yield `None` so legacy
/// records are never adopted by Home or whichever project happens to be active.
pub fn stored_context_scope_key(automation: &Automation) -> Option<String> {
    let raw = automation.context_scope_json.as_deref()?.trim();
    let scope: TurnScope = serde_json::from_str(raw).ok()?;
    context_scope_key(&scope)
}

/// Canonical key shared by tool principals, persisted automations, query/status
/// filtering, dispatch, delivery, and reminder attribution.
pub fn context_scope_key(scope: &TurnScope) -> Option<String> {
    super::router::space_state::canonical_context_scope_key(
        &scope.origin,
        scope.workspace.as_ref().map(|ws| ws.root.as_path()),
    )
}

/// Parses and live-validates an automation's persisted scope before dispatch,
/// delivery, reminder append, or readiness gating.
fn validated_automation_scope(
    automation: &Automation,
) -> Option<(TurnScope, String)> {
    let raw = automation.context_scope_json.as_deref()?.trim();
    let parsed: TurnScope = serde_json::from_str(raw).ok()?;
    let verified = super::sessions::validate_turn_scope(&parsed).ok()?;
    let key = super::router::space_state::canonical_context_scope_key(
        &verified.origin,
        verified.workspace.as_ref().map(|ws| ws.root.as_path()),
    )?;
    Some((verified, key))
}

impl AgentHandle {
    /// Run previews and details must remain bound to a live Router and its
    /// recorded scope. A different window may already have archived it.
    #[must_use]
    pub fn automation_target_is_available(&self, task: &Automation) -> bool {
        let owner = &task.conversation_id;
        let router = lock(&self.inner.state.live)
            .get(owner)
            .is_some_and(|session| session.role == SessionRole::Router);
        router
            && task.paused_reason
                != Some(flowy_automation::PausedReason::Archived)
            && !self.inner.is_session_archived(owner)
            && validated_automation_scope(task).is_some()
    }

    /// Bind even offline reminders to the verified host account, independently
    /// of model availability, API keys, and per-conversation route consent.
    pub fn set_automation_account(&self, key: Option<String>) {
        *lock(&self.inner.state.automation_account) =
            key.filter(|s| !s.is_empty());
    }

    /// Installs the service behind the automation tools. `None` removes the
    /// tools from later turns.
    pub fn set_automation_service(
        &self,
        service: Option<Arc<AutomationService>>,
    ) {
        *lock(&self.inner.state.automation) = service;
    }

    #[must_use]
    pub fn automation_executor(&self) -> Arc<dyn RunExecutor> {
        Arc::new(AgentRunExecutor {
            harness: Arc::downgrade(&self.inner),
            recovery_service: lock(&self.inner.state.automation)
                .as_ref()
                .map(Arc::downgrade),
            run_epochs: std::sync::Mutex::new(std::collections::HashMap::new()),
        })
    }

    /// Recheck only stored interruptions after an explicit route confirmation.
    /// No worker is started and no scheduling state is changed.
    pub(super) fn retry_interrupted_messages(&self, root: String) {
        let Some(service) = lock(&self.inner.state.automation).clone() else {
            return;
        };
        let executor = AgentRunExecutor {
            harness: Arc::downgrade(&self.inner),
            recovery_service: Some(Arc::downgrade(&service)),
            run_epochs: std::sync::Mutex::new(std::collections::HashMap::new()),
        };
        self.runtime_handle().spawn(async move {
            let source = Arc::clone(&service);
            let Ok(Ok(pending)) = tokio::task::spawn_blocking(move || {
                source.pending_interruptions(&root)
            }).await else {
                return;
            };
            for (task, run) in pending {
                if executor.deliver(&task, &run).await
                    && let Err(error) = service.mark_delivered(run.id, flowy_automation::now_ms())
                {
                    tracing::warn!(%error, "could not record interrupted message delivery");
                }
            }
        });
    }

    /// The agent's runtime, for the automation worker.
    #[must_use]
    pub fn runtime_handle(&self) -> tokio::runtime::Handle {
        self.inner.runtime.clone()
    }
}

/// Whether a durable Worker record says it must not be treated as an ordinary
/// interactive Worker. Automation members and unknown/legacy provenance both
/// fail closed here; the bounded Router dispatch index is never consulted.
pub(super) fn is_non_interactive_worker_record(worker: &SessionRecord) -> bool {
    worker.worker_provenance != flowy_agent_core::WorkerProvenance::Interactive
}

impl AgentRuntime {
    fn deliver_interruption(
        &self,
        owner: &Weak<AutomationService>,
        task: &Automation,
        run: &Run,
    ) -> std::io::Result<bool> {
        if run.automation_id != task.id
            || !self.is_session_route_allowed(&task.conversation_id)
            || self.is_session_archived(&task.conversation_id)
        {
            return Ok(false);
        }
        // Serialize the final append with detaching the account. Release
        // this lock before any retry and recheck the stored task each time.
        let current = lock(&self.state.automation);
        let Some(service) = current.as_ref() else {
            return Ok(false);
        };
        if !Weak::ptr_eq(owner, &Arc::downgrade(service))
            || !service.is_interruption_pending(run.id)
            || !service.get(task.id).is_ok_and(|live| {
                live.paused_reason
                    != Some(flowy_automation::PausedReason::Archived)
                    && live.conversation_id == task.conversation_id
                    && live.context_scope_json == task.context_scope_json
                    && live.title == task.title
                    && live.action == task.action
                    && live.access == task.access
            })
        {
            return Ok(false);
        }
        let delivered = self.deliver_run(task, run);
        drop(current);
        delivered
    }

    fn owns_automation(&self, task: &Automation) -> bool {
        lock(&self.state.automation_account)
            .as_ref()
            .is_some_and(|key| task.owner_key.as_ref() == Some(key))
    }

    /// The service and owning conversation for this turn's automation tools.
    /// Only read-write Workers in a conversation qualify; Workers started by
    /// a run never do, so an automation cannot create automations.
    pub(super) fn automation_tools_for(
        &self,
        session: &SessionRecord,
    ) -> Option<(Arc<AutomationService>, String, TurnScope)> {
        if session.role != SessionRole::Worker
            || session.access_mode != WorkAccessMode::ReadWrite
            || is_non_interactive_worker_record(session)
        {
            return None;
        }
        let conversation = session.root_session_id.clone()?;
        let raw_scope = match &session.origin {
            SessionOrigin::Home => TurnScope::home(),
            SessionOrigin::Project { project_id } => TurnScope::project(
                project_id.clone(),
                session.workspace.as_ref()?.root.clone(),
            ),
            SessionOrigin::Unknown => return None,
        };
        let scope = super::sessions::validate_turn_scope(&raw_scope).ok()?;
        let service = lock(&self.state.automation).clone()?;
        Some((service, conversation, scope))
    }

    /// Whether the effective durable Worker record is non-interactive
    /// (automation or unknown provenance) under `conversation`.
    pub(super) fn is_run_worker(
        engine: &Engine,
        conversation: &str,
        worker_id: &str,
    ) -> bool {
        engine.session(worker_id).is_some_and(|worker| {
            is_non_interactive_worker_record(&worker)
                && worker.root_session_id.as_deref() == Some(conversation)
        })
    }

    /// Dispatches the run's Worker in the owning conversation.
    fn dispatch_run(
        self: &Arc<Self>,
        automation: &Automation,
        run_id: RunId,
        prompt: &str,
    ) -> Result<String, &'static str> {
        self.ensure_session_route_allowed(&automation.conversation_id)?;
        let (scope, _) = validated_automation_scope(automation)
            .ok_or("WORK_SCOPE_DENIED")?;
        let mode = match automation.access {
            Access::Read => WorkAccessMode::ReadOnly,
            Access::Write => WorkAccessMode::ReadWrite,
        };
        self.dispatch_work_from_router(
            &automation.conversation_id,
            DispatchWorkRequest {
                brief: format!("[Automation: {}] {prompt}", automation.title),
                requested_mode: Some(mode),
                target_work_id: None,
                target_object_ids: Vec::new(),
                expected_files: Vec::new(),
                request_id: Some(format!("{RUN_REQUEST_PREFIX}{run_id}")),
                call_id: None,
                caller_submission_id: None,
                dependency: None,
                completes_request: true,
                automation_turn_scope: Some(scope),
                ..DispatchWorkRequest::default()
            },
        )
        .map(|result| result.work_id)
    }

    /// This conversation's automations as the host stored them, each with
    /// `next_run_local` and its most recent run, for `query_work_status`.
    /// Empty when automations are unavailable.
    pub(super) fn conversation_automations(
        &self,
        conversation: &str,
        scope: &flowy_agent_core::OutboundContextScope,
    ) -> Vec<serde_json::Value> {
        let flowy_agent_core::OutboundContextScope::Scoped(target_scope) =
            scope
        else {
            return Vec::new();
        };
        let Some(service) = lock(&self.state.automation).clone() else {
            return Vec::new();
        };
        service
            .list_for(conversation)
            .unwrap_or_default()
            .iter()
            .filter(|automation| {
                service.owns(automation)
                    && stored_context_scope_key(automation).as_deref()
                        == Some(target_scope.as_str())
            })
            .map(|automation| {
                let mut value =
                    crate::automation_tools::automation_to_json(automation);
                let last_run = service
                    .history(automation.id, 1)
                    .ok()
                    .and_then(|runs| runs.into_iter().next());
                if let Some(object) = value.as_object_mut() {
                    object.insert(
                        "last_run".to_owned(),
                        serde_json::to_value(last_run)
                            .unwrap_or(serde_json::Value::Null),
                    );
                }
                value
            })
            .collect()
    }

    fn work_state(
        &self,
        conversation: &str,
        work_id: &str,
    ) -> Option<ChildWorkState> {
        self.child_works(conversation)
            .into_iter()
            .find(|work| work.work_id == work_id)
            .map(|work| work.state)
    }

    /// The Worker's final text for a finished run, if it produced any.
    pub(super) fn run_output(&self, work_id: &str) -> Option<String> {
        let engine = lock(&self.engine).clone()?;
        let record = engine.session(work_id)?;
        let live = lock(&self.state.live)
            .get(work_id)
            .map(|session| session.projection.lines.clone());
        extract_worker_submission_output(&record, live.as_deref(), None)
            .map(|(text, _)| text)
            .filter(|text| !text.trim().is_empty())
    }

    /// Writes a finished run back to its conversation as one block: first
    /// into the model history (so a follow-up question can read it), then as
    /// a visible row. `WouldBlock` means the conversation is still running a
    /// turn; the caller retries once it has ended. Writing the same run twice
    /// adds nothing.
    fn deliver_run(
        &self,
        automation: &Automation,
        run: &Run,
    ) -> std::io::Result<bool> {
        const MAX_MODEL_CHARS: usize = 8_000;
        const MAX_META_PROMPT_CHARS: usize = 2_048;
        if *lock(&self.state.initializing) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "agent initializing",
            ));
        }
        let conversation = &automation.conversation_id;
        let is_router = lock(&self.state.live)
            .get(conversation)
            .is_some_and(|session| session.role == SessionRole::Router);
        if !is_router {
            return Err(std::io::Error::other("ROUTER_NOT_FOUND"));
        }
        let engine = lock(&self.engine)
            .clone()
            .ok_or_else(|| std::io::Error::other("engine unavailable"))?;
        let body = run
            .output
            .as_deref()
            .filter(|text| !text.trim().is_empty())
            .or_else(|| {
                run.error.as_deref().filter(|text| {
                    !text.trim().is_empty()
                        && !matches!(*text, "partial" | "schedule_expired")
                })
            })
            .map_or_default(str::to_owned);
        let duration_secs = match (run.started_at_ms, run.finished_at_ms) {
            (Some(start), Some(end)) => {
                u64::try_from((end - start).max(0) / 1_000).ok()
            }
            _ => None,
        };
        let elapsed =
            duration_secs.map_or_else(String::new, |secs| format!(", {secs}s"));
        let header =
            format!("{} ({}{elapsed})", automation.title, run.status.as_str());
        let (clipped, full_body) = if body.chars().count() > MAX_MODEL_CHARS {
            (
                body.chars()
                    .take(MAX_MODEL_CHARS)
                    .chain(['\u{2026}'])
                    .collect(),
                Some(body.clone()),
            )
        } else {
            (body.clone(), None)
        };
        let prompt = match &automation.action {
            Action::AgentTask { prompt } => {
                prompt.chars().take(MAX_META_PROMPT_CHARS).collect()
            }
            Action::Reminder { .. } => String::new(),
        };
        let outcome = match run.status {
            RunStatus::Succeeded
                if run.error.as_deref() == Some("schedule_expired") =>
            {
                AutomationRunOutcome::ScheduleExpired
            }
            RunStatus::Failed if run.error.as_deref() == Some("partial") => {
                AutomationRunOutcome::Partial
            }
            RunStatus::Succeeded => AutomationRunOutcome::Succeeded,
            RunStatus::Failed => AutomationRunOutcome::Failed,
            RunStatus::Interrupted
            | RunStatus::Cancelled
            | RunStatus::Skipped
            | RunStatus::Missed
            | RunStatus::Running => AutomationRunOutcome::Interrupted,
        };
        let meta = AutomationResultMetadata {
            automation_id: automation.id.to_string(),
            run_id: run.id.to_string(),
            title: automation.title.clone(),
            outcome,
            started_at_ms: run.started_at_ms,
            duration_secs,
            prompt,
            full_body,
        };
        let message = Message {
            id: format!("{RUN_REQUEST_PREFIX}{}", run.id),
            role: Role::User,
            content: vec![ContentBlock::text(format!(
                "[Scheduled automation result]\n{header}\n\n{clipped}"
            ))],
            source: MessageSource::AutomationResult(Box::new(meta.clone())),
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        };
        let (_, delivery_scope) = validated_automation_scope(automation)
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "AUTOMATION_SCOPE_DENIED",
                )
            })?;
        if !engine.append_message_with_scope(
            conversation,
            message,
            Some(delivery_scope.as_str()),
        )? {
            return Ok(true);
        }
        // `text` already carries the unclipped body, so strip `full_body` from
        // the `index.json` cache line while keeping it durable in `history.json`.
        let mut line_meta = meta;
        line_meta.full_body = None;
        let line = ChatLine::AutomationResult {
            text: body,
            meta: Some(Box::new(line_meta)),
        };
        lock(&self.state.live)
            .get_mut(conversation)
            .filter(|session| session.role == SessionRole::Router)
            .ok_or_else(|| std::io::Error::other("ROUTER_NOT_FOUND"))?
            .projection
            .lines
            .push(line);
        persist_index(&self.state).map_err(std::io::Error::other)?;
        self.state.bump_search_revision();
        self.state.stream_changed(conversation);
        Ok(true)
    }

    /// Saves the fixed reminder in both `history.json` (for lossless index
    /// rebuilds without entering LLM prompts) and the live conversation view.
    ///
    /// When the conversation is mid-turn (`TurnState::Running`), the live
    /// `ChatLine::Reminder` is pushed and persisted to `index.json`
    /// immediately so time-sensitive reminders are never delayed, while a
    /// lightweight background task retries the idempotent `history.json`
    /// append once the turn settles (without duplicating the live row).
    fn post_reminder(
        self: &Arc<Self>,
        automation: &Automation,
        run_id: RunId,
        text: &str,
    ) -> std::io::Result<bool> {
        let conversation = &automation.conversation_id;
        let is_router = lock(&self.state.live)
            .get(conversation)
            .is_some_and(|session| session.role == SessionRole::Router);
        if !is_router {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "ROUTER_NOT_FOUND",
            ));
        }
        let engine = lock(&self.engine)
            .clone()
            .ok_or_else(|| std::io::Error::other("engine unavailable"))?;
        let (_, scope_key) = validated_automation_scope(automation)
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "AUTOMATION_SCOPE_DENIED",
                )
            })?;
        let message = Message {
            id: format!("{RUN_REQUEST_PREFIX}{run_id}"),
            role: Role::User,
            content: vec![ContentBlock::text(text)],
            source: MessageSource::Reminder {
                automation_id: automation.id.to_string(),
                run_id: run_id.to_string(),
                title: automation.title.clone(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        };
        let mut deferred_history = false;
        match engine.append_message_with_scope(
            conversation,
            message.clone(),
            Some(scope_key.as_str()),
        ) {
            Ok(false) => return Ok(true),
            Ok(true) => {}
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                deferred_history = true;
            }
            Err(error) => return Err(error),
        }
        let line = ChatLine::Reminder {
            title: automation.title.clone(),
            text: text.to_owned(),
        };
        lock(&self.state.live)
            .get_mut(conversation)
            .filter(|session| session.role == SessionRole::Router)
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "ROUTER_NOT_FOUND",
                )
            })?
            .projection
            .lines
            .push(line);
        persist_index(&self.state).map_err(std::io::Error::other)?;
        self.state.bump_search_revision();
        self.state.stream_changed(conversation);
        if deferred_history {
            let expected_epoch = self.service_epoch();
            self.spawn_deferred_reminder_history_persist(
                conversation.clone(),
                message,
                scope_key,
                expected_epoch,
            );
        }
        Ok(true)
    }

    fn spawn_deferred_reminder_history_persist(
        self: &Arc<Self>,
        conversation: String,
        message: Message,
        scope_key: String,
        expected_epoch: u64,
    ) {
        const FAST_RETRIES: u32 = 20;
        const FAST_POLL: Duration = Duration::from_millis(50);
        let weak = Arc::downgrade(self);
        self.runtime.spawn(async move {
            for attempt in 0..(FAST_RETRIES + DELIVER_ATTEMPTS) {
                let delay = if attempt < FAST_RETRIES {
                    FAST_POLL
                } else {
                    POLL
                };
                tokio::time::sleep(delay).await;
                let Some(harness) = weak.upgrade() else {
                    return;
                };
                if harness.service_epoch() != expected_epoch {
                    return;
                }
                let conv = conversation.clone();
                let msg = message.clone();
                let scope_key = scope_key.clone();
                let outcome = tokio::task::spawn_blocking(move || {
                    let Some(engine) = lock(&harness.engine).clone() else {
                        return Err(std::io::Error::other(
                            "engine unavailable",
                        ));
                    };
                    engine.append_message_with_scope(
                        &conv,
                        msg,
                        Some(scope_key.as_str()),
                    )
                })
                .await;
                if !matches!(
                    outcome,
                    Ok(Err(ref error))
                        if error.kind() == std::io::ErrorKind::WouldBlock
                ) {
                    return;
                }
            }
        });
    }
}

struct AgentRunExecutor {
    /// Weak so the worker never keeps the agent (and its runtime) alive.
    harness: Weak<AgentRuntime>,
    /// The host creates a dedicated recovery executor after attaching its
    /// account's service. Normal workers start earlier and use run epochs.
    recovery_service: Option<Weak<AutomationService>>,
    /// Binds each dispatched automation `RunId` to the runtime `service_epoch`
    /// in which it started so late `deliver()` calls drop across switches.
    run_epochs: std::sync::Mutex<std::collections::HashMap<RunId, u64>>,
}

impl RunExecutor for AgentRunExecutor {
    fn account_key(&self) -> Option<String> {
        let harness = self.harness.upgrade()?;
        lock(&harness.state.automation_account).clone()
    }

    fn is_ready(&self, automation: &Automation) -> bool {
        if !self.owns(automation) {
            return false;
        }
        if validated_automation_scope(automation).is_none() {
            return false;
        }
        self.harness.upgrade().is_some_and(|harness| {
            let Some(engine) = lock(&harness.engine).clone() else {
                return false;
            };
            // Backstop for a missed archive event: an archived conversation
            // never gets a run.
            let archived = engine
                .with_session(&automation.conversation_id, |record| {
                    record.archived
                })
                .unwrap_or(false);
            !archived
                && (matches!(automation.action, Action::Reminder { .. })
                    || (harness.can_run_turns()
                        && harness.is_session_route_allowed(
                            &automation.conversation_id,
                        )))
        })
    }

    fn run<'a>(
        &'a self,
        automation: &'a Automation,
        run_id: RunId,
        cancel: RunCancel,
    ) -> RunFuture<'a> {
        Box::pin(async move {
            if !self.owns(automation) {
                return report(None, failed("automation account unavailable"));
            }
            match &automation.action {
                Action::Reminder { text } => {
                    self.remind(automation, run_id, text, &cancel).await
                }
                Action::AgentTask { prompt } => {
                    self.dispatch(automation, run_id, prompt, &cancel).await
                }
            }
        })
    }

    fn deliver<'a>(
        &'a self,
        automation: &'a Automation,
        run: &'a Run,
    ) -> DeliverFuture<'a> {
        Box::pin(async move {
            let expected_epoch = self
                .run_epochs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .remove(&run.id);
            if matches!(automation.action, Action::Reminder { .. })
                || !self.owns(automation)
                || run.status == RunStatus::Running
            {
                return false;
            }
            if validated_automation_scope(automation).is_none() {
                // Never promote/confirm a task whose own workspace or scope
                // became invalid before the verification result is delivered.
                return false;
            }
            // Drop delivery and verification-confirm if the service epoch
            // advanced since this run started (or, for cold-recovered runs,
            // if the conversation route is not currently allowed).
            let conv_id = automation.conversation_id.clone();
            let route_still_valid = self
                .blocking(move |harness| match expected_epoch {
                    Some(epoch) => harness.service_epoch() == epoch,
                    None => harness.is_session_route_allowed(&conv_id),
                })
                .await
                .unwrap_or(false);
            if !route_still_valid {
                return false;
            }
            // A test run that succeeded on the current definition enables
            // the automation, before the result reaches the conversation.
            let mut delivered_run = run.clone();
            if let Some(epoch) = expected_epoch
                && matches!(automation.action, Action::AgentTask { .. })
            {
                let id = automation.id;
                let run_id = run.id;
                let result = self
                    .blocking(move |harness| {
                        if harness.service_epoch() != epoch {
                            return None;
                        }
                        let service = lock(&harness.state.automation).clone();
                        if let Some(service) = service
                            && let Err(error) = service.finish_trial(id, run_id)
                        {
                            tracing::warn!(%error, %run_id, "trial could not be enabled");
                            return Some(matches!(error, flowy_automation::ServiceError::Invalid("schedule has no future occurrence")));
                        }
                        Some(false)
                    })
                    .await.flatten();
                let Some(expired) = result else {
                    return false;
                };
                if expired {
                    delivered_run.error = Some("schedule_expired".into());
                }
            }
            let recovery = if expected_epoch.is_some() {
                None
            } else {
                if run.status != RunStatus::Interrupted {
                    return false;
                }
                let Some(owner) = self.recovery_service.clone() else {
                    return false;
                };
                Some(owner)
            };
            for _ in 0..DELIVER_ATTEMPTS {
                let (owned, finished) =
                    (automation.clone(), delivered_run.clone());
                let owner = recovery.clone();
                match self
                    .blocking(move |harness| {
                        if !harness.owns_automation(&owned) {
                            return Ok(false);
                        }
                        if let Some(owner) = owner {
                            return harness.deliver_interruption(
                                &owner, &owned, &finished,
                            );
                        }
                        if Some(harness.service_epoch()) != expected_epoch {
                            return Ok(false);
                        }
                        harness.deliver_run(&owned, &finished)
                    })
                    .await
                {
                    Some(Ok(done)) => return done,
                    // The conversation is mid-turn: wait for it to end so
                    // the result never lands inside a reply being written.
                    Some(Err(error))
                        if error.kind() == std::io::ErrorKind::WouldBlock =>
                    {
                        tokio::time::sleep(POLL).await;
                    }
                    _ => return false,
                }
            }
            false
        })
    }
}

impl AgentRunExecutor {
    fn owns(&self, task: &Automation) -> bool {
        self.harness
            .upgrade()
            .is_some_and(|harness| harness.owns_automation(task))
    }

    /// Host calls take blocking locks and do file I/O, so they stay off the
    /// async workers.
    async fn blocking<T: Send + 'static>(
        &self,
        call: impl FnOnce(&Arc<AgentRuntime>) -> T + Send + 'static,
    ) -> Option<T> {
        let harness = self.harness.clone();
        tokio::task::spawn_blocking(move || {
            harness.upgrade().map(|harness| call(&harness))
        })
        .await
        .ok()
        .flatten()
    }

    async fn remind(
        &self,
        automation: &Automation,
        run_id: RunId,
        text: &str,
        cancel: &RunCancel,
    ) -> RunReport {
        if cancel.is_cancelled() {
            return report(None, RunOutcome::Cancelled);
        }
        let (owned, body, cancel_check) =
            (automation.clone(), text.to_owned(), cancel.clone());
        let outcome = self
            .blocking(move |harness| {
                if cancel_check.is_cancelled()
                    || !harness.owns_automation(&owned)
                {
                    return RunOutcome::Cancelled;
                }
                match harness.post_reminder(&owned, run_id, &body) {
                    Ok(_) => RunOutcome::Succeeded,
                    Err(error) => failed(&error.to_string()),
                }
            })
            .await
            .unwrap_or_else(|| failed("agent unavailable"));
        report(None, outcome)
    }

    async fn dispatch(
        &self,
        automation: &Automation,
        run_id: RunId,
        prompt: &str,
        cancel: &RunCancel,
    ) -> RunReport {
        let (owned, prompt) = (automation.clone(), prompt.to_owned());
        let dispatch_cancel = cancel.clone();
        let (run_epoch, work_id) = match self
            .blocking(move |harness| {
                if dispatch_cancel.is_cancelled()
                    || !harness.owns_automation(&owned)
                {
                    return None;
                }
                let epoch = harness.service_epoch();
                Some((epoch, harness.dispatch_run(&owned, run_id, &prompt)))
            })
            .await
        {
            None => return report(None, failed("agent unavailable")),
            Some(None) => return report(None, RunOutcome::Cancelled),
            Some(Some(result)) => result,
        };
        {
            let mut epochs = self
                .run_epochs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if epochs.len() >= 512 {
                epochs.clear();
            }
            epochs.insert(run_id, run_epoch);
        }
        let work_id = match work_id {
            Ok(id) => id,
            Err(code) => return report(None, failed(code)),
        };
        let outcome = self
            .wait(&automation.conversation_id, &work_id, run_epoch, cancel)
            .await;
        let output =
            if matches!(outcome, RunOutcome::Succeeded | RunOutcome::Partial) {
                let work = work_id.clone();
                self.blocking(move |harness| {
                    (harness.service_epoch() == run_epoch)
                        .then(|| harness.run_output(&work))
                        .flatten()
                })
                .await
                .flatten()
            } else {
                None
            };
        let final_outcome =
            if matches!(outcome, RunOutcome::Succeeded | RunOutcome::Partial) {
                let still_same_epoch = self
                    .blocking(move |harness| {
                        harness.service_epoch() == run_epoch
                    })
                    .await
                    .unwrap_or(false);
                if still_same_epoch {
                    outcome
                } else {
                    RunOutcome::Cancelled
                }
            } else {
                outcome
            };
        RunReport {
            output: matches!(
                final_outcome,
                RunOutcome::Succeeded | RunOutcome::Partial
            )
            .then_some(output)
            .flatten(),
            ..report(Some(work_id), final_outcome)
        }
    }

    async fn wait(
        &self,
        conversation: &str,
        work_id: &str,
        expected_epoch: u64,
        cancel: &RunCancel,
    ) -> RunOutcome {
        let mut cancel_deadline = None;
        loop {
            let (owner, work) = (conversation.to_owned(), work_id.to_owned());
            let Some((epoch_matches, state)) = self
                .blocking(move |harness| {
                    let matches = harness.service_epoch() == expected_epoch;
                    let state = harness.work_state(&owner, &work);
                    (matches, state)
                })
                .await
            else {
                return failed("agent unavailable");
            };
            if !epoch_matches {
                let (owner, work) =
                    (conversation.to_owned(), work_id.to_owned());
                let _ = self
                    .blocking(move |harness| harness.cancel_work(&owner, &work))
                    .await;
                return RunOutcome::Cancelled;
            }
            let Some(state) = state else {
                return failed("the run's work was removed");
            };
            if let Some(outcome) = settled(state) {
                return outcome;
            }
            if let Some(deadline) = cancel_deadline {
                if tokio::time::Instant::now() >= deadline {
                    return RunOutcome::Cancelled;
                }
                tokio::time::sleep(POLL).await;
                continue;
            }
            tokio::select! {
                () = cancel.cancelled() => {
                    cancel_deadline =
                        Some(tokio::time::Instant::now() + CANCEL_SETTLE);
                    let (owner, work) =
                        (conversation.to_owned(), work_id.to_owned());
                    let _ = self
                        .blocking(move |harness| harness.cancel_work(&owner, &work))
                        .await;
                }
                () = tokio::time::sleep(POLL) => {}
            }
        }
    }
}

/// Maps a child Work state to the run outcome, or `None` while it is still
/// queued or running.
fn settled(state: ChildWorkState) -> Option<RunOutcome> {
    Some(match state {
        ChildWorkState::Completed | ChildWorkState::Delivered => {
            RunOutcome::Succeeded
        }
        ChildWorkState::Partial => RunOutcome::Partial,
        ChildWorkState::Failed => failed("the work failed"),
        ChildWorkState::Stopped => RunOutcome::Cancelled,
        ChildWorkState::Running
        | ChildWorkState::Verifying
        | ChildWorkState::Stopping
        | ChildWorkState::AwaitingApproval
        | ChildWorkState::NeedsVerification
        | ChildWorkState::Retrying
        | ChildWorkState::Queued
        | ChildWorkState::Idle => return None,
    })
}

fn failed(message: &str) -> RunOutcome {
    RunOutcome::Failed(message.to_owned())
}

const fn report(work_id: Option<String>, outcome: RunOutcome) -> RunReport {
    RunReport::new(work_id, outcome)
}

#[cfg(test)]
mod tests;
