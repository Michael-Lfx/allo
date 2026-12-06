//! Session engine: owns durable history, one active run per session, and the
//! bridge from loop events to a UI observer.
//!
//! The embedding host keeps its own projection; this engine only reports
//! deltas, tool lifecycle, and terminal outcomes. Nothing here knows about GPUI.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures::future::BoxFuture;
use rpi_agent::StreamFn;

use crate::invocation_telemetry::{
    InvocationTelemetryRecord, TurnTelemetryCollector,
};
use crate::loop_runner::{
    LoopOutcome, ModelRoute, PreToolHook, TurnRequest, VisionDowngradeHook,
    run_turn,
};
use crate::multimodal::VisionDowngradeReason;
use crate::run_fence::{RunFence, RunTicket};
use crate::session::{
    DeliveryCommit, DeliveryCommitter, DeliveryDependency, PendingCard,
    SessionIndex, SessionOrigin, SessionRecord, SessionRole,
    StopHandoffManifest, SubmissionOutcome, TurnState, WorkContract,
};
use crate::tools::{
    ActivatedToolSet, RegistryTool, TOOL_SEARCH_NAME, ToolExposure,
    ToolRegistry, format_deferred_tool_catalog, tool_search_definition,
};
use crate::types::{
    ArtifactReceipt, CancelToken, ContentBlock, Message, MessageSource,
    PromptTurn, Role, TodoSink, ToolRunContext,
};

mod coordination;
mod emitter;
mod session_ledger;

use emitter::{CancelTrace, EngineEmitter, TurnStreamTracker};

/// UI-facing turn events. All methods have no-op defaults so a caller may
/// implement only what it renders. Callbacks are synchronous and must not
/// call back into the engine.
pub trait TurnObserver: Send + Sync {
    fn text(&self, _session: &str, _delta: &str) {}
    fn reasoning(&self, _session: &str, _delta: &str) {}
    fn assistant_text(&self, _session: &str, _text: &str) {}
    fn tool_start(
        &self,
        _session: &str,
        _call_id: &str,
        _name: &str,
        _args: &serde_json::Value,
    ) {
    }
    fn tool_end(
        &self,
        _session: &str,
        _call_id: &str,
        _name: &str,
        _text: &str,
        _is_error: bool,
    ) {
    }
    fn finished(&self, _session: &str, _outcome: LoopOutcome) {}
    /// The engine could not persist this session's history.
    fn storage_error(&self, _session: &str) {}
    /// A file group crossed both durable history and store marker barriers.
    /// This callback is emitted before `finished(Completed)`.
    fn delivery_committed(&self, _commit: &DeliveryCommit) {}
    /// The delivery crossed its history commit point and is completing its
    /// independent artifact-store marker. It can no longer be cancelled.
    fn saving_files(&self, _session: &str) {}
    /// The history commit is durable, but the independent artifact-store marker
    /// failed. The host may retry this same commit without rerunning the turn.
    fn delivery_failed(&self, _commit: &DeliveryCommit, _error: &str) {}
    /// A cancelled run finished unwinding and reaping child tools, persisted
    /// its 5-element [`StopHandoffManifest`], and transitioned to `Stopped`.
    fn stop_settled(&self, _session: &str, _manifest: &StopHandoffManifest) {}
    /// A turn persisted new messages to `history.json` (user/assistant/tool).
    /// Emitted after the engine lock is released and before completion/wait
    /// notifications so live UI projections can bind committed message ids.
    fn turn_messages_committed(&self, _session: &str, _messages: &[Message]) {}
    /// A turn suspended cleanly before executing a medium-risk tool call,
    /// persisted its [`PendingCard::ToolApproval`], released `RunFence`, and
    /// transitioned to `WaitingForUser`.
    fn waiting_for_user(&self, _session: &str, _card: &PendingCard) {}
    /// A turn carrying images fell back to Phase 1 text path references rather
    /// than native multimodal image blocks.
    fn vision_downgraded(
        &self,
        _session: &str,
        _reason: VisionDowngradeReason,
    ) {
    }
    /// Live invocation telemetry pushed as each LLM call or tool call settles.
    fn telemetry(&self, _session: &str, _record: &InvocationTelemetryRecord) {}
}

/// Everything needed to run a turn in this engine.
#[derive(Clone)]
pub struct EngineConfig {
    pub route: ModelRoute,
    pub api_key: Option<String>,
    pub system: String,
    pub registry: ToolRegistry,
    pub cwd: Option<String>,
    pub todos: Option<Arc<dyn TodoSink>>,
    /// Store-side second commit barrier for prepared artifact groups.
    pub delivery_committer: Option<Arc<dyn DeliveryCommitter>>,
    /// Optional work contract to persist atomically once the session run fence
    /// is acquired in [`Engine::prepare`].
    pub work_contract: Option<WorkContract>,
    /// Optional host pre-tool gate wired into `rpi_agent`'s `before_tool_call`.
    pub pre_tool_hook: Option<PreToolHook>,
    /// Deferred tool names pre-activated at Step 1 of this turn (used e.g. when
    /// resuming after `PendingCard::ToolApproval`).
    pub pre_activated_tools: Vec<String>,
}

impl std::fmt::Debug for EngineConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EngineConfig")
            .field("route", &self.route)
            .field("has_key", &self.api_key.is_some())
            .field("system_len", &self.system.len())
            .field("tools", &self.registry.list().len())
            .field("pre_activated_tools", &self.pre_activated_tools.len())
            .field("has_delivery_committer", &self.delivery_committer.is_some())
            .finish_non_exhaustive()
    }
}

/// Outcome of durably enqueuing a user follow-up onto a busy Router session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnqueueOutcome {
    Enqueued,
    Duplicate,
    QueueFull,
}

/// Lightweight summary of a durable Worker child session for cascade deletion
/// without cloning full `messages` or event histories.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChildDeleteSummary {
    pub id: String,
    pub is_busy: bool,
    pub artifact_ids: Vec<String>,
    pub submission_ids: Vec<String>,
}

#[derive(Debug)]
pub enum RunError {
    Busy,
    NotFound(String),
    NoCredential,
    Storage(std::io::Error),
    Loop(String),
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Busy => write!(f, "session already has an active run"),
            Self::NotFound(id) => write!(f, "session {id} not found"),
            Self::NoCredential => {
                write!(f, "no account credential for this run")
            }
            Self::Storage(error) => {
                write!(f, "could not save the submission: {error}")
            }
            Self::Loop(message) => write!(f, "{message}"),
        }
    }
}

struct EngineState {
    index: SessionIndex,
    config: EngineConfig,
    fences: HashMap<String, Arc<RunFence>>,
    /// History already committed this delivery; cancellation cannot undo it.
    finalizing: HashSet<String>,
}

struct PreparedTurn {
    ticket: RunTicket,
    history: Vec<Message>,
    prompt_images: Vec<ContentBlock>,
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

/// Owns the durable index and the per-session run fences.
pub struct Engine {
    root: PathBuf,
    inner: Mutex<EngineState>,
    observer: Arc<dyn TurnObserver>,
}

impl std::fmt::Debug for Engine {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Engine")
            .field("root", &self.root)
            .field("sessions", &self.lock_inner().index.sessions.len())
            .finish_non_exhaustive()
    }
}

/// Maximum durable dispatch idempotency records retained per Router session
/// (oldest entries by `created_at_ms` are evicted to keep `history.json` bounded).
pub const MAX_DISPATCH_REQUESTS: usize = 128;

impl Engine {
    pub fn open(
        root: PathBuf,
        config: EngineConfig,
        observer: Arc<dyn TurnObserver>,
    ) -> std::io::Result<Self> {
        let index = SessionIndex::load(&root)?;
        Ok(Self {
            root,
            inner: Mutex::new(EngineState {
                index,
                config,
                fences: HashMap::new(),
                finalizing: HashSet::new(),
            }),
            observer,
        })
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    fn lock_inner(&self) -> std::sync::MutexGuard<'_, EngineState> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Single Engine-layer persistence seam for mutating `SessionIndex`.
    /// Callers retain exact lock scope and rollback/logging semantics on error.
    fn persist_index_locked(&self, inner: &EngineState) -> std::io::Result<()> {
        inner.index.save(&self.root)
    }

    pub fn set_config(&self, config: EngineConfig) {
        self.lock_inner().config = config;
    }

    #[must_use]
    pub fn sessions(&self) -> Vec<SessionRecord> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .index
            .sessions
            .clone()
    }

    #[must_use]
    pub fn session(&self, id: &str) -> Option<SessionRecord> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .index
            .get(id)
            .cloned()
    }

    /// Borrows a single session record under the engine lock without cloning
    /// its full message history.
    pub fn with_session<R>(
        &self,
        id: &str,
        f: impl FnOnce(&SessionRecord) -> R,
    ) -> Option<R> {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.index.get(id).map(f)
    }

    /// Borrows all session records under the engine lock for zero-clone batch
    /// projections (e.g. Work Board snapshots).
    pub fn with_sessions<R>(&self, f: impl FnOnce(&[SessionRecord]) -> R) -> R {
        let guard = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        f(&guard.index.sessions)
    }

    /// Borrows all session records and the active run-fence session IDs under
    /// a single engine lock acquisition (preserving the existing
    /// `engine.inner -> fence.active` lock order with zero history cloning).
    pub fn with_sessions_snapshot<R>(
        &self,
        f: impl FnOnce(&[SessionRecord], &HashSet<String>) -> R,
    ) -> R {
        let guard = self.lock_inner();
        let active_ids: HashSet<String> = guard
            .fences
            .iter()
            .filter(|(_, fence)| fence.is_active())
            .map(|(id, _)| id.clone())
            .collect();
        f(&guard.index.sessions, &active_ids)
    }

    #[must_use]
    pub fn active(&self) -> Option<String> {
        self.lock_inner().index.active.clone()
    }

    #[must_use]
    pub fn submitted_session(&self, submission: u128) -> Option<String> {
        let message_id = format!("submission-{submission:032x}");
        self.lock_inner().index.sessions.iter().find_map(|record| {
            let in_history = record.messages.iter().any(|message| {
                message.role == Role::User && message.id == message_id
            });
            let in_followups = record
                .pending_router_followups
                .iter()
                .any(|item| item.submission_id == message_id);
            (in_history || in_followups).then(|| record.id.clone())
        })
    }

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
                record.status = TurnState::Stopped;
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
        let saved = self.persist_index_locked(&inner);
        drop(inner);
        saved.map(|()| true)
    }

    fn settle_cancelled_run(&self, ctx: &CancelSettlementContext<'_>) {
        // Flush in-flight LLM/tool telemetry BEFORE locking `self.inner` so
        // `observer.telemetry` callbacks never run under the engine mutex.
        ctx.telemetry.flush_in_flight_aborted();
        let pending_telemetry = ctx.telemetry.drain();
        let (manifest, save_failed) = {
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
            record.append_telemetry(pending_telemetry);
            record.status = TurnState::Stopped;
            record.last_stop_handoff = Some(manifest.clone());
            record.updated_at = now_ms();
            let save_failed = self.persist_index_locked(&inner).is_err();
            drop(inner);
            (manifest, save_failed)
        };
        if save_failed {
            self.observer.storage_error(ctx.session_id);
        }
        self.observer.stop_settled(ctx.session_id, &manifest);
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

    fn prepare(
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
            let config = config.unwrap_or_else(|| inner.config.clone());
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
            let record =
                inner.index.get_mut(session_id).expect("record exists");
            let history = record.messages.clone();
            let origin = record.origin.clone();
            let submission_id =
                submission.map(|id| format!("submission-{id:032x}"));
            let turn_id = prompt
                .turn_id
                .as_deref()
                .and_then(crate::transport::normalize_turn_id)
                .unwrap_or_else(crate::transport::generate_turn_id);
            let output_root = record.workspace.as_ref().and_then(|workspace| {
                submission_id.as_ref().map(|submission| {
                    workspace.root.join("outputs").join(submission)
                })
            });
            let previous_resolutions = record.pending_card_resolutions.clone();
            let previous_active_task_version = record.active_task_version;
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
            }
            if let Some(sub_id) = submission_id.as_deref() {
                record
                    .pending_router_followups
                    .retain(|item| item.submission_id != sub_id);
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
            let saved = self.persist_index_locked(&inner);
            if submission.is_some()
                && let Err(error) = saved
            {
                let record =
                    inner.index.get_mut(session_id).expect("record exists");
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
                ticket.finish();
                drop(inner);
                return Err(RunError::Storage(error));
            }
            let prepared = PreparedTurn {
                ticket,
                history,
                prompt_images,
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

    async fn run_prepared(
        &self,
        session_id: &str,
        prompt: &str,
        prepared: PreparedTurn,
        stream: Option<StreamFn>,
    ) -> Result<LoopOutcome, RunError> {
        let PreparedTurn {
            ticket,
            history,
            prompt_images,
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
        let stream = crate::transport::instrument_stream_fn(
            raw_stream,
            Arc::clone(&telemetry),
            turn_index,
            Some(turn_id.clone()),
            ticket.signal().clone(),
        );
        let delivery_committer = config.delivery_committer.clone();
        let artifact_receipts = Arc::new(Mutex::new(Vec::new()));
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
            system: prepared_tools.system,
            history,
            prompt: prompt.to_owned(),
            prompt_images,
            route: config.route,
            tools: prepared_tools.eager_tools,
            deferred_tools: prepared_tools.deferred_tools,
            activated_tools: prepared_tools.activated_tools,
            read_only_tools: prepared_tools.read_only_tools,
            signal: ticket.signal().clone(),
            pre_tool_hook: config.pre_tool_hook,
            on_vision_downgrade: Some(on_vision_downgrade),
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
        let result = run_turn(request, stream, emitter).await;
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
                                coordination::origin_message_id_in_record(
                                    record, sub_id,
                                )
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
                                    record, sub_id,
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
            if let Err(error) = self.persist_index_locked(&inner) {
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
) -> Vec<String> {
    let Some(contract) = record.work_contract.as_ref() else {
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
    system: String,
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
            system: config.system.clone(),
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

    let mut system = config.system.clone();
    if let Some(catalog) = format_deferred_tool_catalog(&turn_registry)
        && !system.contains("[DeferredToolsAvailable]")
    {
        if !system.trim().is_empty() {
            system.push_str("\n\n");
        }
        system.push_str(&catalog);
    }

    PreparedTurnTools {
        eager_tools,
        deferred_tools,
        activated_tools: Some(activated),
        read_only_tools: turn_registry.read_only_tool_names(),
        system,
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

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| {
            u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
        })
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;
