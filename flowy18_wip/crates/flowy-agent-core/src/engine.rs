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
use rpi_agent::{AgentEmitter, AgentEvent, StreamFn};
use rpi_ai::types::AssistantMessageEvent;

use crate::invocation_telemetry::{
    InvocationTelemetryRecord, TurnTelemetryCollector,
};
use crate::loop_runner::{
    LoopOutcome, ModelRoute, PreToolHook, TurnRequest, VisionDowngradeHook,
    run_turn,
};
use crate::multimodal::VisionDowngradeReason;
use crate::run_fence::{PublishToken, RunFence, RunTicket};
use crate::session::{
    DeliveryCommit, DeliveryCommitter, DeliveryDependency, DispatchRecord,
    ObjectVerifyState, PendingCard, PendingCardResolution,
    PendingRouterFollowup, ScopedFileEditLock, SessionIndex, SessionOrigin,
    SessionRecord, SessionRole, SessionWorkspace, StopHandoffManifest,
    SubmissionAttribution, SubmissionOutcome, TrackedObject, TurnState,
    WorkAccessMode, WorkContract, WorkspaceTargetCandidate,
};
use crate::tools::{
    ActivatedToolSet, RegistryTool, TOOL_SEARCH_NAME, ToolExposure,
    ToolRegistry, format_deferred_tool_catalog, tool_search_definition,
};
use crate::types::{
    ArtifactReceipt, CancelToken, ContentBlock, Message, MessageSource,
    PromptTurn, Role, TodoSink, ToolRunContext,
};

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

    pub fn set_active(&self, id: Option<String>) -> std::io::Result<()> {
        let mut inner = self.lock_inner();
        inner.index.active = id;
        inner.index.save(&self.root)
    }

    /// Create an empty session and persist its record.
    pub fn create_session(&self, id: String, now: u64) -> std::io::Result<()> {
        self.insert_session(SessionRecord {
            id,
            updated_at: now,
            ..SessionRecord::default()
        })
    }

    /// Create a session with explicit, durable origin/workspace metadata.
    pub fn create_session_with_metadata(
        &self,
        id: String,
        now: u64,
        origin: SessionOrigin,
        workspace: Option<SessionWorkspace>,
    ) -> std::io::Result<()> {
        self.insert_session(SessionRecord {
            id,
            updated_at: now,
            origin,
            workspace,
            ..SessionRecord::default()
        })
    }

    /// Create a session with explicit Router/Worker role, root binding, and
    /// immutable workspace access mode.
    #[expect(
        clippy::too_many_arguments,
        reason = "explicit Router/Worker session constructor persists all immutable creation-time fields in one atomic write"
    )]
    pub fn create_session_with_role(
        &self,
        id: String,
        now: u64,
        origin: SessionOrigin,
        workspace: Option<SessionWorkspace>,
        role: SessionRole,
        root_session_id: Option<String>,
        access_mode: WorkAccessMode,
    ) -> std::io::Result<()> {
        self.insert_session(SessionRecord {
            id,
            updated_at: now,
            origin,
            workspace,
            role,
            root_session_id,
            access_mode,
            ..SessionRecord::default()
        })
    }

    /// All durable Worker sessions owned by `root_id`, ordered by `updated_at`
    /// descending (matching the underlying session index order).
    #[must_use]
    pub fn child_sessions(&self, root_id: &str) -> Vec<SessionRecord> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .index
            .sessions
            .iter()
            .filter(|rec| {
                rec.role == SessionRole::Worker
                    && rec.root_session_id.as_deref() == Some(root_id)
            })
            .cloned()
            .collect()
    }

    /// Sorted IDs of all durable Worker sessions owned by `root_id`, avoiding
    /// cloning full [`SessionRecord`] histories on hot projection paths.
    #[must_use]
    pub fn child_session_ids(&self, root_id: &str) -> Vec<String> {
        let mut ids: Vec<String> = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .index
            .sessions
            .iter()
            .filter(|rec| {
                rec.role == SessionRole::Worker
                    && rec.root_session_id.as_deref() == Some(root_id)
            })
            .map(|rec| rec.id.clone())
            .collect();
        ids.sort();
        ids
    }

    /// Finds the first durable Worker session owned by `root_id` (in index
    /// order) whose `WorkContract` tracks `object_id`, returning `(child_id,
    /// tracked_object, confirmed_facts)` without cloning sibling `messages` or
    /// histories.
    #[must_use]
    #[expect(
        clippy::type_complexity,
        reason = "preserves the explicit 3-tuple child object projection signature for callers"
    )]
    pub fn find_child_tracked_object(
        &self,
        root_id: &str,
        object_id: &str,
    ) -> Option<(String, TrackedObject, Vec<(String, String)>)> {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let found = inner
            .index
            .sessions
            .iter()
            .filter(|rec| {
                rec.role == SessionRole::Worker
                    && rec.root_session_id.as_deref() == Some(root_id)
            })
            .find_map(|child| {
                let wc = child.work_contract.as_ref()?;
                let obj = wc.find_object(object_id)?;
                let facts = wc
                    .confirmed_facts_for(object_id)
                    .into_iter()
                    .collect::<Vec<_>>();
                Some((child.id.clone(), obj.clone(), facts))
            });
        drop(inner);
        found
    }

    /// Returns lightweight deletion summaries for all durable Worker sessions
    /// owned by `root_id` without cloning full `messages` or event vectors.
    #[must_use]
    pub fn child_delete_summaries(
        &self,
        root_id: &str,
    ) -> Vec<ChildDeleteSummary> {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let summaries = inner
            .index
            .sessions
            .iter()
            .filter(|rec| {
                rec.role == SessionRole::Worker
                    && rec.root_session_id.as_deref() == Some(root_id)
            })
            .map(|child| {
                let mut artifact_ids = Vec::new();
                let mut submission_ids =
                    Vec::with_capacity(child.delivery_commits.len());
                for commit in &child.delivery_commits {
                    artifact_ids.extend(commit.artifact_ids.iter().cloned());
                    submission_ids.push(commit.submission_id.clone());
                }
                ChildDeleteSummary {
                    id: child.id.clone(),
                    is_busy: child.status.is_busy(),
                    artifact_ids,
                    submission_ids,
                }
            })
            .collect();
        drop(inner);
        summaries
    }

    /// Atomically enqueue a durable FIFO user follow-up onto a busy Router
    /// session, idempotent by `submission_id` and bounded by `max_len`.
    pub fn enqueue_router_followup(
        &self,
        router_id: &str,
        item: PendingRouterFollowup,
        max_len: usize,
    ) -> Result<EnqueueOutcome, RunError> {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(record) = inner.index.get_mut(router_id) else {
            return Err(RunError::NotFound(router_id.to_owned()));
        };
        let already_in_history = record
            .messages
            .iter()
            .any(|msg| msg.role == Role::User && msg.id == item.submission_id);
        let already_queued = record
            .pending_router_followups
            .iter()
            .any(|existing| existing.submission_id == item.submission_id);
        if already_in_history || already_queued {
            return Ok(EnqueueOutcome::Duplicate);
        }
        if record.pending_router_followups.len() >= max_len {
            return Ok(EnqueueOutcome::QueueFull);
        }
        let prev_updated = record.updated_at;
        record.pending_router_followups.push(item);
        record.updated_at = now_ms();
        if let Err(error) = inner.index.save(&self.root) {
            if let Some(record) = inner.index.get_mut(router_id) {
                record.pending_router_followups.pop();
                record.updated_at = prev_updated;
            }
            drop(inner);
            return Err(RunError::Storage(error));
        }
        drop(inner);
        Ok(EnqueueOutcome::Enqueued)
    }

    /// Peek the oldest durable follow-up queued on `router_id` without removing it.
    #[must_use]
    pub fn peek_router_followup(
        &self,
        router_id: &str,
    ) -> Option<PendingRouterFollowup> {
        self.with_session(router_id, |rec| {
            rec.pending_router_followups.first().cloned()
        })
        .flatten()
    }

    /// Atomically removes one queued durable follow-up matching `submission_id`
    /// from `router_id` and persists the session index. Returns `Ok(None)` when
    /// the session or follow-up is no longer present (e.g. already dispatched
    /// or cancelled), and rolls back in-memory state if persistence fails.
    pub fn remove_router_followup(
        &self,
        router_id: &str,
        submission_id: &str,
    ) -> Result<Option<PendingRouterFollowup>, RunError> {
        let mut inner = self.lock_inner();
        let Some(record) = inner.index.get_mut(router_id) else {
            return Ok(None);
        };
        let Some(pos) = record
            .pending_router_followups
            .iter()
            .position(|item| item.submission_id == submission_id)
        else {
            return Ok(None);
        };
        let prev_updated = record.updated_at;
        let removed = record.pending_router_followups.remove(pos);
        record.updated_at = now_ms();
        if let Err(error) = inner.index.save(&self.root) {
            if let Some(record) = inner.index.get_mut(router_id) {
                record.pending_router_followups.insert(pos, removed);
                record.updated_at = prev_updated;
            }
            drop(inner);
            return Err(RunError::Storage(error));
        }
        drop(inner);
        Ok(Some(removed))
    }

    /// Mutate `open_goals` on `router_id` and persist when `update` returns true.
    ///
    /// The closure must only change `open_goals`. A failed save restores that field.
    pub fn update_open_goals(
        &self,
        router_id: &str,
        update: impl FnOnce(&mut SessionRecord) -> bool,
    ) -> std::io::Result<bool> {
        let mut inner = self.lock_inner();
        let Some(record) = inner.index.get_mut(router_id) else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {router_id} not found"),
            ));
        };
        let previous = record.open_goals.clone();
        let previous_updated = record.updated_at;
        if !update(record) {
            record.open_goals = previous;
            return Ok(false);
        }
        record.updated_at = now_ms();
        if let Err(error) = inner.index.save(&self.root) {
            if let Some(record) = inner.index.get_mut(router_id) {
                record.open_goals = previous;
                record.updated_at = previous_updated;
            }
            return Err(error);
        }
        drop(inner);
        Ok(true)
    }

    /// Return all durable FIFO follow-ups currently queued on `router_id`.
    #[must_use]
    pub fn pending_router_followups(
        &self,
        router_id: &str,
    ) -> Vec<PendingRouterFollowup> {
        self.with_session(router_id, |rec| rec.pending_router_followups.clone())
            .unwrap_or_default()
    }

    /// Persist a Worker's settled conclusion (`body`, sources, timestamp,
    /// missing items, artifact references, and `origin_message_id`) onto the
    /// parent Router's durable session record.
    ///
    /// Returns `Ok(true)` if inserted or updated, or `Ok(false)` when ignored
    /// as a duplicate replay or stale lower `contract_revision`.
    pub fn record_question_result(
        &self,
        router_id: &str,
        incoming: crate::session::QuestionResultRecord,
    ) -> std::io::Result<bool> {
        let mut inner = self.lock_inner();
        let Some(record) = inner.index.get_mut(router_id) else {
            return Ok(false);
        };
        let slot = record.question_results.iter().position(|existing| {
            if incoming.result_key.starts_with("paste:")
                || existing.result_key.starts_with("paste:")
            {
                return existing.result_key == incoming.result_key;
            }
            match (&incoming.origin_message_id, &existing.origin_message_id) {
                (Some(in_o), Some(ex_o)) => {
                    in_o == ex_o && existing.worker_id == incoming.worker_id
                }
                (None, None) => existing.result_key == incoming.result_key,
                _ => false,
            }
        });
        let previous = record.question_results.clone();
        let prev_updated = record.updated_at;
        let updated_at = incoming.updated_at_ms;
        let incoming_origin = incoming.origin_message_id.clone();
        let incoming_rev = incoming.contract_revision;
        let incoming_key = incoming.result_key.clone();
        if let Some(pos) = slot {
            let existing = &mut record.question_results[pos];
            if incoming.contract_revision < existing.contract_revision {
                return Ok(false);
            }
            if incoming.contract_revision == existing.contract_revision
                && incoming.submission_id == existing.submission_id
                && incoming.receipt_id == existing.receipt_id
                && incoming.body == existing.body
                && incoming.is_error == existing.is_error
                && incoming.artifact_ids == existing.artifact_ids
            {
                return Ok(false);
            }
            *existing = incoming;
        } else {
            record.question_results.push(incoming);
        }
        // Invalidate any stale summary on sibling results for the same origin
        // when a new result commits or advances `contract_revision`.
        if let Some(origin) = incoming_origin.as_deref() {
            for entry in &mut record.question_results {
                if entry.origin_message_id.as_deref() != Some(origin) {
                    continue;
                }
                let stale_rev = entry
                    .summary_contract_revision
                    .is_some_and(|rev| rev < incoming_rev);
                let new_uncovered = entry.summary_body.is_some()
                    && !entry
                        .summary_result_keys
                        .iter()
                        .any(|k| k == &incoming_key);
                if stale_rev || new_uncovered {
                    entry.summary_body = None;
                    entry.summary_contract_revision = None;
                    entry.summary_result_keys.clear();
                }
            }
        }
        record.updated_at = std::cmp::max(record.updated_at, updated_at);
        if let Err(error) = inner.index.save(&self.root) {
            if let Some(record) = inner.index.get_mut(router_id) {
                record.question_results = previous;
                record.updated_at = prev_updated;
            }
            drop(inner);
            return Err(error);
        }
        drop(inner);
        Ok(true)
    }

    /// Record chat delivery outcome on `router_id` for specific `result_keys`.
    pub fn mark_question_results_delivered(
        &self,
        router_id: &str,
        result_keys: &[String],
        via_router_message: bool,
        router_reply_message_id: Option<&str>,
    ) -> std::io::Result<()> {
        if result_keys.is_empty() {
            return Ok(());
        }
        let mut inner = self.lock_inner();
        let Some(record) = inner.index.get_mut(router_id) else {
            return Ok(());
        };
        let previous = record.question_results.clone();
        let mut changed = false;
        for entry in &mut record.question_results {
            if result_keys.iter().any(|k| k == &entry.result_key) {
                if !entry.delivered_to_chat {
                    entry.delivered_to_chat = true;
                    changed = true;
                }
                if via_router_message && !entry.delivered_via_router_message {
                    entry.delivered_via_router_message = true;
                    if let Some(mid) = router_reply_message_id {
                        entry.delivered_router_message_id =
                            Some(mid.to_owned());
                    }
                    changed = true;
                }
            }
        }
        if !changed {
            return Ok(());
        }
        if let Err(error) = inner.index.save(&self.root) {
            if let Some(record) = inner.index.get_mut(router_id) {
                record.question_results = previous;
            }
            drop(inner);
            return Err(error);
        }
        drop(inner);
        Ok(())
    }

    /// Attach an optional synthesized summary to one origin question's committed
    /// results only when every covered `result_key` still matches the same
    /// `origin_message_id` and `contract_revision` and no newer revision exists.
    pub fn record_question_summary(
        &self,
        router_id: &str,
        origin_message_id: &str,
        expected_revisions: &[(String, u32)],
        summary_body: String,
    ) -> std::io::Result<bool> {
        let trimmed = summary_body.trim();
        if trimmed.is_empty() || expected_revisions.is_empty() {
            return Ok(false);
        }
        let mut inner = self.lock_inner();
        let Some(record) = inner.index.get_mut(router_id) else {
            return Ok(false);
        };
        let mut expected_max_rev = 0_u32;
        let mut expected_keys = Vec::with_capacity(expected_revisions.len());
        for (result_key, expected_rev) in expected_revisions {
            let Some(found) = record
                .question_results
                .iter()
                .find(|r| &r.result_key == result_key)
            else {
                return Ok(false);
            };
            if found.origin_message_id.as_deref() != Some(origin_message_id)
                || found.contract_revision != *expected_rev
            {
                return Ok(false);
            }
            expected_max_rev = expected_max_rev.max(*expected_rev);
            expected_keys.push(result_key.clone());
        }
        expected_keys.sort();
        expected_keys.dedup();
        // Reject if any committed result under the same origin already moved
        // to a higher contract revision or arrived outside this summary batch.
        let superseded = record.question_results.iter().any(|r| {
            r.origin_message_id.as_deref() == Some(origin_message_id)
                && (r.contract_revision > expected_max_rev
                    || !expected_keys.iter().any(|k| k == &r.result_key))
        });
        if superseded {
            return Ok(false);
        }
        let Some(anchor_key) = expected_keys.first().cloned() else {
            return Ok(false);
        };
        let previous = record.question_results.clone();
        for entry in &mut record.question_results {
            if entry.origin_message_id.as_deref() != Some(origin_message_id) {
                continue;
            }
            entry.delivered_to_chat = true;
            if entry.result_key == anchor_key {
                entry.summary_body = Some(trimmed.to_owned());
                entry.summary_contract_revision = Some(expected_max_rev);
                entry.summary_result_keys.clone_from(&expected_keys);
            } else {
                entry.summary_body = None;
                entry.summary_contract_revision = None;
                entry.summary_result_keys.clear();
            }
        }
        if let Err(error) = inner.index.save(&self.root) {
            if let Some(record) = inner.index.get_mut(router_id) {
                record.question_results = previous;
            }
            drop(inner);
            return Err(error);
        }
        drop(inner);
        Ok(true)
    }

    /// Atomically persist an idempotency record for a Router dispatch request,
    /// evicting oldest entries once [`MAX_DISPATCH_REQUESTS`] is exceeded.
    pub fn record_dispatch_request(
        &self,
        router_id: &str,
        record: DispatchRecord,
    ) -> std::io::Result<()> {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let session = inner.index.get_mut(router_id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {router_id} not found"),
            )
        })?;
        let key = record.request_id.clone();
        let previous = session.dispatch_requests.insert(key.clone(), record);
        let mut evicted: Vec<(String, DispatchRecord)> = Vec::new();
        while session.dispatch_requests.len() > MAX_DISPATCH_REQUESTS {
            let Some(oldest_key) = session
                .dispatch_requests
                .iter()
                .filter(|(k, _)| *k != &key)
                .min_by_key(|(k, rec)| (rec.created_at_ms, k.as_str()))
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(removed) = session.dispatch_requests.remove(&oldest_key)
            {
                evicted.push((oldest_key, removed));
            }
        }
        if let Err(error) = inner.index.save(&self.root) {
            if let Some(session) = inner.index.get_mut(router_id) {
                if let Some(old) = previous {
                    session.dispatch_requests.insert(key, old);
                } else {
                    session.dispatch_requests.remove(&key);
                }
                for (old_k, old_v) in evicted {
                    session.dispatch_requests.insert(old_k, old_v);
                }
            }
            drop(inner);
            return Err(error);
        }
        drop(inner);
        Ok(())
    }

    /// Look up an existing dispatch idempotency record on `router_id`.
    #[must_use]
    pub fn lookup_dispatch_request(
        &self,
        router_id: &str,
        request_id: &str,
    ) -> Option<DispatchRecord> {
        self.with_session(router_id, |rec| {
            rec.dispatch_requests.get(request_id).cloned()
        })
        .flatten()
    }

    /// Remove any dispatch idempotency records pointing at `worker_id` (used
    /// during boot reconciliation of rolled-back empty unqueued workers).
    pub fn remove_dispatch_requests_for_worker(
        &self,
        router_id: &str,
        worker_id: &str,
    ) -> std::io::Result<()> {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(session) = inner.index.get_mut(router_id) else {
            return Ok(());
        };
        let before = session.dispatch_requests.clone();
        session
            .dispatch_requests
            .retain(|_, rec| rec.worker_id != worker_id);
        if session.dispatch_requests.len() == before.len() {
            return Ok(());
        }
        if let Err(error) = inner.index.save(&self.root) {
            if let Some(session) = inner.index.get_mut(router_id) {
                session.dispatch_requests = before;
            }
            drop(inner);
            return Err(error);
        }
        drop(inner);
        Ok(())
    }

    /// Resolve the originating user prompt `submission_id` (`origin_message_id`)
    /// responsible for `submission_id` in `session_id` (tracing through
    /// `CardResume` turns back to the original question).
    #[must_use]
    pub fn origin_message_id_for_submission(
        &self,
        session_id: &str,
        submission_id: &str,
    ) -> Option<String> {
        self.with_session(session_id, |rec| {
            origin_message_id_in_record(rec, submission_id)
        })
        .flatten()
    }

    /// Look up the originating user prompt id saved when `card_id` was parked
    /// on `session_id`.
    #[must_use]
    pub fn card_origin_message_id(
        &self,
        session_id: &str,
        card_id: &str,
    ) -> Option<String> {
        self.with_session(session_id, |rec| {
            rec.card_origins.get(card_id).cloned()
        })
        .flatten()
    }

    /// Persist receipt-level attribution on a Worker session so original prompt
    /// and dispatch lineage exist prior to claim/execution and survive compaction.
    pub fn record_worker_receipt_attribution(
        &self,
        worker_id: &str,
        receipt_id: &str,
        attribution: SubmissionAttribution,
    ) -> std::io::Result<()> {
        if attribution.is_empty() {
            return Ok(());
        }
        let mut inner = self.lock_inner();
        let Some(record) = inner.index.get_mut(worker_id) else {
            return Ok(());
        };
        if record.receipt_attributions.get(receipt_id) == Some(&attribution) {
            return Ok(());
        }
        let prev = record
            .receipt_attributions
            .insert(receipt_id.to_owned(), attribution);
        if let Err(error) = inner.index.save(&self.root) {
            if let Some(record) = inner.index.get_mut(worker_id) {
                if let Some(old) = prev {
                    record
                        .receipt_attributions
                        .insert(receipt_id.to_owned(), old);
                } else {
                    record.receipt_attributions.remove(receipt_id);
                }
            }
            return Err(error);
        }
        drop(inner);
        Ok(())
    }

    /// Atomically clear all persisted pending cards on `id` and set its
    /// durable status (e.g. when explicitly cancelling or revising a parked work).
    pub fn clear_pending_cards(
        &self,
        id: &str,
        next_status: TurnState,
    ) -> std::io::Result<bool> {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let record = inner.index.get_mut(id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {id} not found"),
            )
        })?;
        if record.pending_cards.is_empty() && record.status == next_status {
            return Ok(false);
        }
        let prev_cards = record.pending_cards.clone();
        let prev_status = record.status.clone();
        let prev_updated = record.updated_at;
        record.pending_cards.clear();
        record.status = next_status;
        record.updated_at = now_ms();
        if let Err(error) = inner.index.save(&self.root) {
            if let Some(record) = inner.index.get_mut(id) {
                record.pending_cards = prev_cards;
                record.status = prev_status;
                record.updated_at = prev_updated;
            }
            drop(inner);
            return Err(error);
        }
        drop(inner);
        Ok(true)
    }

    /// Atomically record one per-event dismissed attention key on session `id`
    /// without altering task status, outcomes, messages, or timestamps.
    pub fn dismiss_attention(
        &self,
        id: &str,
        event_key: &str,
    ) -> std::io::Result<bool> {
        let mut inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let record = inner.index.get_mut(id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {id} not found"),
            )
        })?;
        if !record.dismissed_attentions.insert(event_key.to_owned()) {
            return Ok(false);
        }
        if let Err(error) = inner.index.save(&self.root) {
            if let Some(record) = inner.index.get_mut(id) {
                record.dismissed_attentions.remove(event_key);
            }
            drop(inner);
            return Err(error);
        }
        drop(inner);
        Ok(true)
    }

    /// Persist origin/workspace metadata on an existing session.
    pub fn set_session_origin_workspace(
        &self,
        id: &str,
        origin: SessionOrigin,
        workspace: Option<SessionWorkspace>,
    ) -> std::io::Result<()> {
        let mut inner = self.lock_inner();
        let record = inner.index.get_mut(id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {id} not found"),
            )
        })?;
        record.origin = origin;
        record.workspace = workspace;
        inner.index.save(&self.root)
    }

    /// Persist the active versioned work contract for a session and optionally
    /// record its revision for a specific submission.
    pub fn set_session_work_contract(
        &self,
        id: &str,
        contract: WorkContract,
        submission_id: Option<&str>,
    ) -> std::io::Result<()> {
        let mut inner = self.lock_inner();
        let record = inner.index.get_mut(id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {id} not found"),
            )
        })?;
        if let Some(sub_id) = submission_id {
            record
                .submission_revisions
                .insert(sub_id.to_owned(), contract.revision);
        }
        record.work_contract = Some(contract);
        inner.index.save(&self.root)
    }

    /// Record the contract revision for an auxiliary submission (such as an
    /// explicit override delivery or conversation auto-import) without changing
    /// the session's active `work_contract`.
    pub fn record_submission_revision(
        &self,
        id: &str,
        submission_id: &str,
        revision: u32,
    ) -> std::io::Result<()> {
        let mut inner = self.lock_inner();
        let record = inner.index.get_mut(id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {id} not found"),
            )
        })?;
        record
            .submission_revisions
            .insert(submission_id.to_owned(), revision);
        inner.index.save(&self.root)
    }

    /// Persist a submission outcome directly (for example after an explicit
    /// user override completes a previously partial work revision).
    pub fn set_submission_outcome(
        &self,
        id: &str,
        submission_id: &str,
        outcome: SubmissionOutcome,
    ) -> std::io::Result<()> {
        let mut inner = self.lock_inner();
        let record = inner.index.get_mut(id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {id} not found"),
            )
        })?;
        record
            .submission_outcomes
            .insert(submission_id.to_owned(), outcome);
        inner.index.save(&self.root)
    }

    /// Persist a pending interactive card on `id` and transition its durable
    /// status to [`TurnState::WaitingForUser`] without acquiring a run fence.
    pub fn park_pending_card(
        &self,
        id: &str,
        card: PendingCard,
        updated_contract: Option<WorkContract>,
    ) -> std::io::Result<()> {
        self.park_pending_card_with_origin(id, card, updated_contract, None)
    }

    /// Park a pending interactive card alongside an optional originating user
    /// prompt id inside the same atomic session save.
    pub fn park_pending_card_with_origin(
        &self,
        id: &str,
        card: PendingCard,
        updated_contract: Option<WorkContract>,
        origin_message_id: Option<String>,
    ) -> std::io::Result<()> {
        let mut inner = self.lock_inner();
        let record = inner.index.get_mut(id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {id} not found"),
            )
        })?;
        let prev_cards = record.pending_cards.clone();
        let prev_card_origins = record.card_origins.clone();
        let prev_contract = record.work_contract.clone();
        let prev_status = record.status.clone();
        let prev_updated = record.updated_at;
        record.pending_cards.retain(|existing| {
            if existing.card_id() == card.card_id() {
                return false;
            }
            !matches!(
                (existing, &card),
                (
                    PendingCard::Disambiguation { prompt: a, .. },
                    PendingCard::Disambiguation { prompt: b, .. }
                ) if a == b
            )
        });
        if let Some(origin) = origin_message_id {
            record
                .card_origins
                .insert(card.card_id().to_owned(), origin);
        }
        record.pending_cards.push(card);
        if let Some(contract) = updated_contract {
            record.work_contract = Some(contract);
        }
        record.status = TurnState::WaitingForUser;
        record.updated_at = now_ms();
        if let Err(error) = inner.index.save(&self.root) {
            if let Some(record) = inner.index.get_mut(id) {
                record.pending_cards = prev_cards;
                record.card_origins = prev_card_origins;
                record.work_contract = prev_contract;
                record.status = prev_status;
                record.updated_at = prev_updated;
            }
            drop(inner);
            return Err(error);
        }
        drop(inner);
        Ok(())
    }

    /// Remove and return a persisted pending card by `card_id`, optionally
    /// updating `work_contract` and durable status atomically.
    pub fn take_pending_card(
        &self,
        id: &str,
        card_id: &str,
        next_status: TurnState,
        updated_contract: Option<WorkContract>,
    ) -> std::io::Result<Option<PendingCard>> {
        let mut inner = self.lock_inner();
        let record = inner.index.get_mut(id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {id} not found"),
            )
        })?;
        let Some(pos) = record
            .pending_cards
            .iter()
            .position(|card| card.card_id() == card_id)
        else {
            return Ok(None);
        };
        let prev_contract = record.work_contract.clone();
        let prev_status = record.status.clone();
        let prev_updated = record.updated_at;
        let removed = record.pending_cards.remove(pos);
        if let Some(contract) = updated_contract {
            record.work_contract = Some(contract);
        }
        if record.pending_cards.is_empty() {
            record.status = next_status;
        }
        record.updated_at = now_ms();
        if let Err(error) = inner.index.save(&self.root) {
            if let Some(record) = inner.index.get_mut(id) {
                record.pending_cards.insert(pos, removed);
                record.work_contract = prev_contract;
                record.status = prev_status;
                record.updated_at = prev_updated;
            }
            return Err(error);
        }
        drop(inner);
        Ok(Some(removed))
    }

    /// Atomically remove a pending card from `pending_cards` while staging its
    /// [`PendingCardResolution`] on disk until `CardResume` commits.
    pub fn begin_card_resolution(
        &self,
        id: &str,
        card_id: &str,
        next_status: TurnState,
        updated_contract: Option<WorkContract>,
        selected_object_ids: Vec<String>,
    ) -> std::io::Result<Option<PendingCard>> {
        self.begin_card_resolution_with_lock(
            id,
            card_id,
            next_status,
            updated_contract,
            selected_object_ids,
            None,
        )
    }

    /// Atomically remove a pending card from `pending_cards`, record `card_id`
    /// in the durable `consumed_card_resolutions` ledger, and stage
    /// [`PendingCardResolution`] (including any [`ScopedFileEditLock`]).
    pub fn begin_card_resolution_with_lock(
        &self,
        id: &str,
        card_id: &str,
        next_status: TurnState,
        updated_contract: Option<WorkContract>,
        selected_object_ids: Vec<String>,
        scoped_target_lock: Option<ScopedFileEditLock>,
    ) -> std::io::Result<Option<PendingCard>> {
        let mut inner = self.lock_inner();
        let record = inner.index.get_mut(id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {id} not found"),
            )
        })?;
        if record.consumed_card_resolutions.contains(card_id) {
            return Ok(None);
        }
        let Some(pos) = record
            .pending_cards
            .iter()
            .position(|card| card.card_id() == card_id)
        else {
            return Ok(None);
        };
        let prev_contract = record.work_contract.clone();
        let prev_status = record.status.clone();
        let prev_updated = record.updated_at;
        let prev_resolution = record.pending_card_resolution.clone();
        let prev_resolutions = record.pending_card_resolutions.clone();
        let prev_consumed = record.consumed_card_resolutions.clone();
        let prev_locks = record.resolved_target_locks.clone();
        let removed = record.pending_cards.remove(pos);
        let origin_message_id = record.card_origins.get(card_id).cloned();
        let now = now_ms();
        record.consumed_card_resolutions.insert(card_id.to_owned());
        if let Some(ref lock) = scoped_target_lock {
            record
                .resolved_target_locks
                .insert(card_id.to_owned(), lock.clone());
            if let Some(origin) = origin_message_id.as_ref() {
                record
                    .resolved_target_locks
                    .insert(origin.clone(), lock.clone());
            }
        }
        let staged = PendingCardResolution {
            card: removed.clone(),
            previous_contract: prev_contract.clone(),
            selected_object_ids,
            origin_message_id,
            scoped_target_lock,
            created_at_ms: now,
        };
        record
            .pending_card_resolutions
            .retain(|item| item.card.card_id() != card_id);
        record.pending_card_resolutions.push(staged.clone());
        if record.pending_cards.is_empty() {
            record.pending_card_resolution = Some(staged);
            record.status = next_status;
        }
        if let Some(contract) = updated_contract {
            record.work_contract = Some(contract);
        }
        record.updated_at = now;
        if let Err(error) = inner.index.save(&self.root) {
            if let Some(record) = inner.index.get_mut(id) {
                record.pending_cards.insert(pos, removed);
                record.work_contract = prev_contract;
                record.status = prev_status;
                record.updated_at = prev_updated;
                record.pending_card_resolution = prev_resolution;
                record.pending_card_resolutions = prev_resolutions;
                record.consumed_card_resolutions = prev_consumed;
                record.resolved_target_locks = prev_locks;
            }
            return Err(error);
        }
        drop(inner);
        Ok(Some(removed))
    }

    /// Permanently dismiss a pending card (e.g. user clicked "暂不执行" on a
    /// Disambiguation card) without staging a crash-resume record.
    pub fn dismiss_pending_card(
        &self,
        id: &str,
        card_id: &str,
        next_status: TurnState,
    ) -> std::io::Result<Option<PendingCard>> {
        let mut inner = self.lock_inner();
        let record = inner.index.get_mut(id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {id} not found"),
            )
        })?;
        if record.consumed_card_resolutions.contains(card_id) {
            return Ok(None);
        }
        let Some(pos) = record
            .pending_cards
            .iter()
            .position(|card| card.card_id() == card_id)
        else {
            return Ok(None);
        };
        let prev_status = record.status.clone();
        let prev_updated = record.updated_at;
        let prev_resolution = record.pending_card_resolution.clone();
        let prev_resolutions = record.pending_card_resolutions.clone();
        let prev_consumed = record.consumed_card_resolutions.clone();
        let prev_locks = record.resolved_target_locks.clone();
        let prev_origins = record.card_origins.clone();
        let removed = record.pending_cards.remove(pos);
        record.consumed_card_resolutions.insert(card_id.to_owned());
        record.resolved_target_locks.remove(card_id);
        record.card_origins.remove(card_id);
        record
            .pending_card_resolutions
            .retain(|item| item.card.card_id() != card_id);
        if record
            .pending_card_resolution
            .as_ref()
            .is_some_and(|item| item.card.card_id() == card_id)
        {
            record.pending_card_resolution = None;
        }
        let now = now_ms();
        if record.pending_cards.is_empty() && !record.status.is_busy() {
            record.status = next_status;
        }
        record.updated_at = now;
        if let Err(error) = inner.index.save(&self.root) {
            if let Some(record) = inner.index.get_mut(id) {
                record.pending_cards.insert(pos, removed);
                record.status = prev_status;
                record.updated_at = prev_updated;
                record.pending_card_resolution = prev_resolution;
                record.pending_card_resolutions = prev_resolutions;
                record.consumed_card_resolutions = prev_consumed;
                record.resolved_target_locks = prev_locks;
                record.card_origins = prev_origins;
            }
            return Err(error);
        }
        drop(inner);
        Ok(Some(removed))
    }

    /// Roll back a staged card resolution after an in-process resume submit
    /// error, re-parking `card` in `WaitingForUser` state cleanly.
    pub fn abort_card_resolution(
        &self,
        id: &str,
        card: PendingCard,
        previous_contract: Option<WorkContract>,
    ) -> std::io::Result<()> {
        let mut inner = self.lock_inner();
        let record = inner.index.get_mut(id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {id} not found"),
            )
        })?;
        let prev_cards = record.pending_cards.clone();
        let prev_card_origins = record.card_origins.clone();
        let prev_contract = record.work_contract.clone();
        let prev_status = record.status.clone();
        let prev_updated = record.updated_at;
        let prev_resolution = record.pending_card_resolution.clone();
        let prev_resolutions = record.pending_card_resolutions.clone();
        let prev_consumed = record.consumed_card_resolutions.clone();
        let prev_locks = record.resolved_target_locks.clone();
        let cid = card.card_id().to_owned();
        record.consumed_card_resolutions.remove(&cid);
        record.resolved_target_locks.remove(&cid);
        let removed_multi_origin = record
            .pending_card_resolutions
            .iter()
            .position(|item| item.card.card_id() == cid)
            .map(|pos| record.pending_card_resolutions.remove(pos))
            .and_then(|item| item.origin_message_id);
        let removed_single_origin = if record
            .pending_card_resolution
            .as_ref()
            .is_some_and(|item| item.card.card_id() == cid)
        {
            record
                .pending_card_resolution
                .take()
                .and_then(|item| item.origin_message_id)
        } else {
            None
        };
        if let Some(origin) = removed_multi_origin.or(removed_single_origin) {
            record.resolved_target_locks.remove(&origin);
            record.card_origins.entry(cid).or_insert(origin);
        }
        record
            .pending_cards
            .retain(|existing| existing.card_id() != card.card_id());
        record.pending_cards.push(card);
        if let Some(contract) = previous_contract {
            record.work_contract = Some(contract);
        }
        record.status = TurnState::WaitingForUser;
        record.updated_at = now_ms();
        if let Err(error) = inner.index.save(&self.root) {
            if let Some(record) = inner.index.get_mut(id) {
                record.pending_cards = prev_cards;
                record.card_origins = prev_card_origins;
                record.work_contract = prev_contract;
                record.status = prev_status;
                record.updated_at = prev_updated;
                record.pending_card_resolution = prev_resolution;
                record.pending_card_resolutions = prev_resolutions;
                record.consumed_card_resolutions = prev_consumed;
                record.resolved_target_locks = prev_locks;
            }
            return Err(error);
        }
        drop(inner);
        Ok(())
    }

    /// Restore interrupted staged card resolutions back into `pending_cards`
    /// (`WaitingForUser`) when auto-resume is inapplicable or unsafe.
    pub fn restore_pending_card_resolution(
        &self,
        id: &str,
    ) -> std::io::Result<Option<PendingCardResolution>> {
        let mut inner = self.lock_inner();
        let record = inner.index.get_mut(id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {id} not found"),
            )
        })?;
        let mut staged_list = Vec::new();
        if let Some(single) = record.pending_card_resolution.clone() {
            staged_list.push(single);
        }
        for entry in &record.pending_card_resolutions {
            if !staged_list
                .iter()
                .any(|s| s.card.card_id() == entry.card.card_id())
            {
                staged_list.push(entry.clone());
            }
        }
        let Some(first_staged) = staged_list.first().cloned() else {
            return Ok(None);
        };
        let prev_cards = record.pending_cards.clone();
        let prev_card_origins = record.card_origins.clone();
        let prev_contract = record.work_contract.clone();
        let prev_status = record.status.clone();
        let prev_updated = record.updated_at;
        let prev_single = record.pending_card_resolution.clone();
        let prev_resolutions = record.pending_card_resolutions.clone();
        let prev_consumed = record.consumed_card_resolutions.clone();
        let prev_locks = record.resolved_target_locks.clone();
        record.pending_card_resolution = None;
        record.pending_card_resolutions.clear();
        for staged in &staged_list {
            let cid = staged.card.card_id().to_owned();
            record.consumed_card_resolutions.remove(&cid);
            record.resolved_target_locks.remove(&cid);
            if let Some(origin) = &staged.origin_message_id {
                record.resolved_target_locks.remove(origin);
                record
                    .card_origins
                    .entry(cid)
                    .or_insert_with(|| origin.clone());
            }
            record
                .pending_cards
                .retain(|existing| existing.card_id() != staged.card.card_id());
            record.pending_cards.push(staged.card.clone());
            if let Some(contract) = &staged.previous_contract {
                record.work_contract = Some(contract.clone());
            }
        }
        record.status = TurnState::WaitingForUser;
        record.updated_at = now_ms();
        if let Err(error) = inner.index.save(&self.root) {
            if let Some(record) = inner.index.get_mut(id) {
                record.pending_cards = prev_cards;
                record.card_origins = prev_card_origins;
                record.work_contract = prev_contract;
                record.status = prev_status;
                record.updated_at = prev_updated;
                record.pending_card_resolution = prev_single;
                record.pending_card_resolutions = prev_resolutions;
                record.consumed_card_resolutions = prev_consumed;
                record.resolved_target_locks = prev_locks;
            }
            return Err(error);
        }
        drop(inner);
        Ok(Some(first_staged))
    }

    /// Persist verified workspace regular-file candidates (`candidate_id` -> entry)
    /// onto `id` (Worker or Router) atomically.
    pub fn record_target_candidates(
        &self,
        id: &str,
        candidates: Vec<WorkspaceTargetCandidate>,
    ) -> std::io::Result<()> {
        if candidates.is_empty() {
            return Ok(());
        }
        let mut inner = self.lock_inner();
        let record = inner.index.get_mut(id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {id} not found"),
            )
        })?;
        let prev = record.target_candidates.clone();
        for cand in candidates {
            record
                .target_candidates
                .insert(cand.candidate_id.clone(), cand);
        }
        if let Err(error) = inner.index.save(&self.root) {
            if let Some(record) = inner.index.get_mut(id) {
                record.target_candidates = prev;
            }
            return Err(error);
        }
        drop(inner);
        Ok(())
    }

    /// Persist a host single-file edit target lock on a constrained Worker session.
    pub fn set_scoped_target_lock(
        &self,
        id: &str,
        target_lock: Option<ScopedFileEditLock>,
    ) -> std::io::Result<()> {
        let mut inner = self.lock_inner();
        let record = inner.index.get_mut(id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {id} not found"),
            )
        })?;
        let prev = record.scoped_target_lock.clone();
        record.scoped_target_lock = target_lock;
        if let Err(error) = inner.index.save(&self.root) {
            if let Some(record) = inner.index.get_mut(id) {
                record.scoped_target_lock = prev;
            }
            return Err(error);
        }
        drop(inner);
        Ok(())
    }

    /// Persist initial task version (`v1` or normalized) on a newly created Worker.
    pub fn initialize_worker_task_version(
        &self,
        worker_id: &str,
        version: u32,
    ) -> std::io::Result<()> {
        let mut inner = self.lock_inner();
        let record = inner.index.get_mut(worker_id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {worker_id} not found"),
            )
        })?;
        let prev = record.active_task_version;
        record.active_task_version = Some(version.max(1));
        if let Err(error) = inner.index.save(&self.root) {
            if let Some(record) = inner.index.get_mut(worker_id) {
                record.active_task_version = prev;
            }
            return Err(error);
        }
        drop(inner);
        Ok(())
    }

    /// Persist or update single-predecessor dependency metadata on a Worker.
    pub fn set_work_dependency(
        &self,
        worker_id: &str,
        dependency: Option<crate::WorkDependencySpec>,
    ) -> std::io::Result<()> {
        let mut inner = self.lock_inner();
        let record = inner.index.get_mut(worker_id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {worker_id} not found"),
            )
        })?;
        let prev = record.dependency.clone();
        record.dependency = dependency;
        if let Err(error) = inner.index.save(&self.root) {
            if let Some(record) = inner.index.get_mut(worker_id) {
                record.dependency = prev;
            }
            return Err(error);
        }
        drop(inner);
        Ok(())
    }

    /// Roll back an uncommitted per-turn delivery commit and clear transient
    /// completion/error state when pre-commit dependency validation triggers
    /// a clean host re-run against a newer predecessor version.
    pub fn discard_uncommitted_delivery_commit(
        &self,
        session_id: &str,
        submission_id: &str,
    ) -> std::io::Result<()> {
        let mut inner = self.lock_inner();
        let record = inner.index.get_mut(session_id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {session_id} not found"),
            )
        })?;
        let prev_commits = record.delivery_commits.clone();
        let prev_outcomes = record.submission_outcomes.clone();
        let prev_status = record.status.clone();
        record
            .delivery_commits
            .retain(|c| c.submission_id != submission_id);
        record.submission_outcomes.remove(submission_id);
        if matches!(
            record.status,
            TurnState::Completed | TurnState::Error { .. }
        ) {
            record.status = TurnState::Idle;
        }
        if let Err(error) = inner.index.save(&self.root) {
            if let Some(record) = inner.index.get_mut(session_id) {
                record.delivery_commits = prev_commits;
                record.submission_outcomes = prev_outcomes;
                record.status = prev_status;
            }
            return Err(error);
        }
        drop(inner);
        Ok(())
    }
    #[must_use]
    pub fn current_task_version(&self, session_id: &str) -> Option<u32> {
        self.with_session(session_id, |rec| {
            let v = rec.current_task_version();
            (v > 0).then_some(v)
        })
        .flatten()
    }

    /// Atomically persist a durable `CorrectionRecord` BEFORE cancelling prior
    /// queued/running Worker attempts so crashes between cancel and enqueue
    /// deterministically recover the revised instruction and target version.
    pub fn register_work_correction(
        &self,
        worker_id: &str,
        correction_id: &str,
        brief: &str,
        origin_message_id: Option<String>,
        fingerprint: &str,
        now_ms: u64,
    ) -> std::io::Result<u32> {
        let mut inner = self.lock_inner();
        let record = inner.index.get_mut(worker_id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {worker_id} not found"),
            )
        })?;
        let prev_ledger = record.revision_ledger.clone();
        let prev_active = record.active_task_version;
        let prev_contract = record.work_contract.clone();
        let prev_updated = record.updated_at;
        let target_version =
            record.current_task_version().max(1).saturating_add(1);
        for entry in &mut record.revision_ledger {
            if matches!(
                entry.status,
                crate::CorrectionStatus::Registered
                    | crate::CorrectionStatus::ReceiptEnqueued
            ) {
                entry.status = crate::CorrectionStatus::Superseded;
            }
        }
        record.revision_ledger.push(crate::CorrectionRecord {
            correction_id: correction_id.to_owned(),
            brief: brief.to_owned(),
            target_version,
            origin_message_id,
            fingerprint: fingerprint.to_owned(),
            status: crate::CorrectionStatus::Registered,
            receipt_id: None,
            created_at_ms: now_ms,
        });
        record.active_task_version = Some(target_version);
        if let Some(ref mut wc) = record.work_contract {
            wc.revision = target_version;
        }
        record.updated_at = now_ms;
        if let Err(error) = inner.index.save(&self.root) {
            if let Some(record) = inner.index.get_mut(worker_id) {
                record.revision_ledger = prev_ledger;
                record.active_task_version = prev_active;
                record.work_contract = prev_contract;
                record.updated_at = prev_updated;
            }
            return Err(error);
        }
        drop(inner);
        Ok(target_version)
    }

    /// Link a registered correction record to its queued strict receipt (or mark
    /// stale entries superseded cleanly on boot recovery).
    pub fn mark_work_correction_enqueued(
        &self,
        worker_id: &str,
        correction_id: &str,
        receipt_id: &str,
    ) -> std::io::Result<()> {
        let mut inner = self.lock_inner();
        let Some(record) = inner.index.get_mut(worker_id) else {
            return Ok(());
        };
        let prev_ledger = record.revision_ledger.clone();
        let mut changed = false;
        let mut target_ver = 0_u32;
        for entry in &mut record.revision_ledger {
            if entry.correction_id == correction_id {
                entry.status = crate::CorrectionStatus::ReceiptEnqueued;
                entry.receipt_id = Some(receipt_id.to_owned());
                target_ver = entry.target_version;
                changed = true;
            }
        }
        if !changed {
            return Ok(());
        }
        for entry in &mut record.revision_ledger {
            if entry.correction_id != correction_id
                && entry.target_version < target_ver
                && matches!(
                    entry.status,
                    crate::CorrectionStatus::Registered
                        | crate::CorrectionStatus::ReceiptEnqueued
                )
            {
                entry.status = crate::CorrectionStatus::Superseded;
            }
        }
        if let Err(error) = inner.index.save(&self.root) {
            if let Some(record) = inner.index.get_mut(worker_id) {
                record.revision_ledger = prev_ledger;
            }
            return Err(error);
        }
        drop(inner);
        Ok(())
    }

    /// Record a resolved target lock on a Router session (`card_id` / `origin_message_id`).
    pub fn record_resolved_target_lock(
        &self,
        id: &str,
        key: String,
        target_lock: ScopedFileEditLock,
    ) -> std::io::Result<()> {
        let mut inner = self.lock_inner();
        let record = inner.index.get_mut(id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {id} not found"),
            )
        })?;
        let prev = record.resolved_target_locks.clone();
        record.resolved_target_locks.insert(key, target_lock);
        if let Err(error) = inner.index.save(&self.root) {
            if let Some(record) = inner.index.get_mut(id) {
                record.resolved_target_locks = prev;
            }
            return Err(error);
        }
        drop(inner);
        Ok(())
    }

    /// Insert or replace one durable session record.
    pub fn insert_session(&self, record: SessionRecord) -> std::io::Result<()> {
        let mut inner = self.lock_inner();
        inner.index.upsert(record);
        inner.index.save(&self.root)
    }

    /// Update the durable title of one session.
    ///
    /// Titles are UI-facing metadata but live in the structured history too, so
    /// an index rebuild can restore the model-generated title instead of a
    /// fallback.
    pub fn set_session_title(
        &self,
        id: &str,
        title: String,
        titled: bool,
    ) -> std::io::Result<()> {
        let mut inner = self.lock_inner();
        let (prev_title, prev_titled, prev_snapshots) = {
            let record = inner.index.get_mut(id).ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("session {id} not found"),
                )
            })?;
            let prev_title = record.title.clone();
            let prev_titled = record.titled;
            let prev_snapshots: Vec<String> = record
                .delivery_commits
                .iter()
                .map(|commit| commit.origin_title_snapshot.clone())
                .collect();
            for commit in &mut record.delivery_commits {
                commit.origin_title_snapshot.clone_from(&title);
            }
            record.title = title;
            record.titled = titled;
            (prev_title, prev_titled, prev_snapshots)
        };
        let saved = inner.index.save(&self.root);
        if let Err(error) = saved {
            if let Some(record) = inner.index.get_mut(id) {
                record.title = prev_title;
                record.titled = prev_titled;
                for (commit, prev) in
                    record.delivery_commits.iter_mut().zip(prev_snapshots)
                {
                    commit.origin_title_snapshot = prev;
                }
            }
            return Err(error);
        }
        drop(inner);
        Ok(())
    }

    /// Persist the user-pinned flag for one session without altering its
    /// activity timestamp (`updated_at`), rolling back in-memory state if disk
    /// persistence fails.
    pub fn set_session_pinned(
        &self,
        id: &str,
        pinned: bool,
    ) -> std::io::Result<()> {
        let mut inner = self.lock_inner();
        let prev = {
            let record = inner.index.get_mut(id).ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("session {id} not found"),
                )
            })?;
            let prev = record.pinned;
            record.pinned = pinned;
            prev
        };
        let saved = inner.index.save(&self.root);
        if let Err(error) = saved {
            if let Some(record) = inner.index.get_mut(id) {
                record.pinned = prev;
            }
            return Err(error);
        }
        drop(inner);
        Ok(())
    }

    /// Persist the user-archived flag for one session without altering its
    /// activity timestamp (`updated_at`), rolling back in-memory state if disk
    /// persistence fails.
    pub fn set_session_archived(
        &self,
        id: &str,
        archived: bool,
    ) -> std::io::Result<()> {
        let mut inner = self.lock_inner();
        let prev = {
            let record = inner.index.get_mut(id).ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("session {id} not found"),
                )
            })?;
            let prev = record.archived;
            record.archived = archived;
            prev
        };
        let saved = inner.index.save(&self.root);
        if let Err(error) = saved {
            if let Some(record) = inner.index.get_mut(id) {
                record.archived = prev;
            }
            return Err(error);
        }
        drop(inner);
        Ok(())
    }

    /// Persist one host-derived delivery commit. Repeated calls with the same
    /// commit are idempotent; a different commit for the same submission
    /// replaces the previous receipt set.
    pub fn record_delivery_commit(
        &self,
        commit: &DeliveryCommit,
    ) -> std::io::Result<()> {
        let mut inner = self.lock_inner();
        let previous = inner
            .index
            .get(&commit.session_id)
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("session {} not found", commit.session_id),
                )
            })?
            .delivery_commits
            .clone();
        let saved = {
            let record = inner
                .index
                .get_mut(&commit.session_id)
                .expect("session still exists under the engine lock");
            if record
                .delivery_commits
                .iter()
                .any(|existing| existing == commit)
            {
                return Ok(());
            }
            record.delivery_commits.retain(|existing| {
                existing.submission_id != commit.submission_id
            });
            record.delivery_commits.push(commit.clone());
            inner.index.save(&self.root)
        };
        if let Err(error) = saved {
            if let Some(record) = inner.index.get_mut(&commit.session_id) {
                record.delivery_commits = previous;
            }
            return Err(error);
        }
        drop(inner);
        Ok(())
    }

    /// Appends one message to a session's model history without running a
    /// turn. A message whose id is already present is not added twice
    /// (`Ok(false)`). While the session is running a turn it is refused with
    /// `WouldBlock`, so the message never lands inside a reply being written.
    /// The append is rolled back if the index cannot be saved.
    pub fn append_message(
        &self,
        session_id: &str,
        message: Message,
    ) -> std::io::Result<bool> {
        let mut inner = self.lock_inner();
        let Some(record) = inner.index.get_mut(session_id) else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {session_id} not found"),
            ));
        };
        if record.status == TurnState::Running {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "session is running a turn",
            ));
        }
        if record
            .messages
            .iter()
            .any(|existing| existing.id == message.id)
        {
            return Ok(false);
        }
        record.messages.push(message);
        if let Err(error) = inner.index.save(&self.root) {
            if let Some(record) = inner.index.get_mut(session_id) {
                record.messages.pop();
            }
            return Err(error);
        }
        drop(inner);
        Ok(true)
    }

    pub fn remove_session(&self, id: &str) -> std::io::Result<bool> {
        let mut inner = self.lock_inner();
        if inner.finalizing.contains(id) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "delivery is being finalized",
            ));
        }
        let before = inner.index.clone();
        let removed = inner.index.remove(id).is_some();
        if removed && let Err(error) = inner.index.save(&self.root) {
            // A failed delete is not a source-deletion confirmation, and a
            // later unrelated save must not silently complete it.
            inner.index = before;
            return Err(error);
        }
        if let Some(fence) = inner.fences.remove(id) {
            fence.cancel_active();
        }
        drop(inner);
        Ok(removed)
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
        inner.index.save(&self.root).map(|()| true)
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
            let save_failed = inner.index.save(&self.root).is_err();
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
            let saved = inner.index.save(&self.root);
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
            if let Err(error) = inner.index.save(&self.root) {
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

fn origin_message_id_in_record(
    record: &SessionRecord,
    submission_id: &str,
) -> Option<String> {
    if let Some(origin) = record
        .submission_attributions
        .get(submission_id)
        .and_then(|attr| attr.origin_message_id.clone())
    {
        return Some(origin);
    }
    record
        .messages
        .iter()
        .find(|msg| {
            msg.id == submission_id
                && msg.role == Role::User
                && msg.source == MessageSource::User
        })
        .map(|msg| msg.id.clone())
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

#[derive(Default)]
struct CancelTrace {
    last_command: Option<String>,
    in_flight_tools: HashMap<String, (String, Option<String>)>,
    modified_files: Vec<String>,
    verified_effects: Vec<String>,
    verified_paths: Vec<String>,
}

impl CancelTrace {
    fn record_tool_start(
        &mut self,
        call_id: &str,
        name: &str,
        args: &serde_json::Value,
    ) {
        let target = args
            .get("path")
            .or_else(|| args.get("file_path"))
            .or_else(|| args.get("command"))
            .or_else(|| args.get("cmd"))
            .and_then(serde_json::Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| crate::loop_runner::log_preview(s, 120));
        let summary = match &target {
            Some(t) => format!("{name}: {t}"),
            None => name.to_owned(),
        };
        self.last_command = Some(summary);
        self.in_flight_tools
            .insert(call_id.to_owned(), (name.to_owned(), target));
    }

    fn record_tool_end(
        &mut self,
        call_id: &str,
        name: &str,
        result_text: &str,
        is_error: bool,
        aborted: bool,
    ) {
        if aborted {
            // Preserve the interrupted entry in `in_flight_tools` so
            // `StopHandoffManifest.pending_checks` reports `interrupted:*`.
            return;
        }
        let entry = self.in_flight_tools.remove(call_id);
        if is_error {
            return;
        }
        let target = entry.and_then(|(_, target)| target);
        if matches!(
            name,
            "write_file" | "edit_file" | "create_deck" | "publish_file"
        ) && let Some(path) = target.as_ref()
        {
            if !self.modified_files.contains(path) {
                self.modified_files.push(path.clone());
            }
            let effect = format!("{name} -> {path}");
            if !self.verified_effects.contains(&effect) {
                self.verified_effects.push(effect);
            }
        } else if matches!(name, "verify_deck" | "verify_artifact") {
            let parsed =
                serde_json::from_str::<serde_json::Value>(result_text).ok();
            let passed = parsed
                .as_ref()
                .and_then(|val| val.get("ok"))
                .and_then(serde_json::Value::as_bool)
                == Some(true);
            if !passed {
                return;
            }
            let verified_path = parsed
                .as_ref()
                .and_then(|val| val.get("artifact"))
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .or(target);
            let effect = match &verified_path {
                Some(path) => format!("{name} ({path})"),
                None => name.to_owned(),
            };
            if !self.verified_effects.contains(&effect) {
                self.verified_effects.push(effect);
            }
            if let Some(path) = verified_path
                && !self.verified_paths.contains(&path)
            {
                self.verified_paths.push(path);
            }
        }
    }

    fn is_object_verified(&self, obj: &crate::session::TrackedObject) -> bool {
        if matches!(
            obj.verify_state,
            ObjectVerifyState::Passed { .. }
                | ObjectVerifyState::Overridden { .. }
        ) {
            return true;
        }
        self.verified_paths.iter().any(|raw| {
            let path = Path::new(raw);
            if let Some(expected) = obj.filename.as_deref() {
                path.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|actual| actual.eq_ignore_ascii_case(expected))
            } else {
                path.extension().and_then(|e| e.to_str()).is_some_and(
                    |actual| actual.eq_ignore_ascii_case(&obj.extension),
                )
            }
        })
    }

    fn build_manifest(
        &self,
        record: &SessionRecord,
        prompt: &str,
    ) -> StopHandoffManifest {
        let input_revision = record
            .work_contract
            .as_ref()
            .map_or(0, |contract| contract.revision);
        let command_summary = self.last_command.clone().unwrap_or_else(|| {
            let trimmed = prompt.trim();
            if trimmed.is_empty() {
                "cancelled idle turn".to_owned()
            } else {
                crate::loop_runner::log_preview(trimmed, 160)
            }
        });
        let mut pending_checks: Vec<String> = self
            .in_flight_tools
            .values()
            .map(|(name, target)| match target {
                Some(t) => format!("interrupted:{name}:{t}"),
                None => format!("interrupted:{name}"),
            })
            .collect();
        pending_checks.sort();
        if let Some(contract) = &record.work_contract {
            for obj in contract.writable_deliverables() {
                if !self.is_object_verified(obj) {
                    pending_checks
                        .push(format!("unverified:{}", obj.display_label()));
                }
            }
        }
        let rollback_hint = if self.modified_files.is_empty() {
            "card.stop_rollback_none".to_owned()
        } else {
            "card.stop_rollback_modified".to_owned()
        };
        StopHandoffManifest {
            input_revision,
            command_summary,
            modified_files: self.modified_files.clone(),
            verified_effects: self.verified_effects.clone(),
            pending_checks,
            rollback_hint,
        }
    }
}

#[derive(Default)]
struct TurnStreamTracker {
    last_llm_streamed: String,
    segment_open: bool,
}

struct EngineEmitter {
    session: String,
    observer: Arc<dyn TurnObserver>,
    publisher: PublishToken,
    trace: Option<Arc<Mutex<CancelTrace>>>,
    telemetry: Option<Arc<TurnTelemetryCollector>>,
    stream_tracker: Arc<Mutex<TurnStreamTracker>>,
}

impl AgentEmitter for EngineEmitter {
    fn emit(&self, event: AgentEvent) -> BoxFuture<'static, ()> {
        let session = self.session.clone();
        let observer = Arc::clone(&self.observer);
        let publisher = self.publisher.clone();
        let trace = self.trace.clone();
        let telemetry = self.telemetry.clone();
        let stream_tracker = Arc::clone(&self.stream_tracker);
        Box::pin(async move {
            if let Some(collector) = &telemetry {
                match &event {
                    AgentEvent::ToolExecutionStart {
                        tool_call_id,
                        tool_name,
                        ..
                    } => {
                        collector.record_tool_start(tool_call_id, tool_name);
                    }
                    AgentEvent::ToolExecutionEnd {
                        tool_call_id,
                        tool_name,
                        result,
                        is_error,
                    } => {
                        let aborted = !publisher.is_current() && *is_error;
                        collector.record_tool_end(
                            tool_call_id,
                            tool_name,
                            &result.details,
                            *is_error,
                            aborted,
                        );
                    }
                    _ => {}
                }
            }
            let trace_end = match &event {
                AgentEvent::ToolExecutionEnd {
                    tool_call_id,
                    tool_name,
                    result,
                    is_error,
                } if trace.is_some() => {
                    let text = result
                        .content
                        .iter()
                        .filter_map(|item| match item {
                            rpi_agent::TextContentOrImage::Text(text) => {
                                Some(text.text.as_str())
                            }
                            rpi_agent::TextContentOrImage::Image(_) => None,
                        })
                        .collect::<Vec<_>>()
                        .join("");
                    Some((
                        tool_call_id.clone(),
                        tool_name.clone(),
                        text,
                        *is_error,
                    ))
                }
                _ => None,
            };
            if let (Some(trace), Some((call_id, name, text, is_error))) =
                (&trace, trace_end)
            {
                let aborted = !publisher.is_current() && is_error;
                trace
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .record_tool_end(&call_id, &name, &text, is_error, aborted);
            }
            publisher.publish(|| match event {
                AgentEvent::MessageUpdate {
                    assistant_message_event,
                    ..
                } => match *assistant_message_event {
                    AssistantMessageEvent::Start { .. } => {
                        let mut tracker = stream_tracker
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        tracker.last_llm_streamed.clear();
                        tracker.segment_open = true;
                    }
                    AssistantMessageEvent::TextDelta { delta, .. } => {
                        if !delta.is_empty() {
                            let mut tracker = stream_tracker
                                .lock()
                                .unwrap_or_else(
                                    std::sync::PoisonError::into_inner,
                                );
                            if !tracker.segment_open {
                                tracker.last_llm_streamed.clear();
                                tracker.segment_open = true;
                            }
                            tracker.last_llm_streamed.push_str(&delta);
                        }
                        observer.text(&session, &delta);
                    }
                    AssistantMessageEvent::ThinkingDelta { delta, .. } => {
                        observer.reasoning(&session, &delta);
                    }
                    AssistantMessageEvent::Done { .. } => {
                        let mut tracker = stream_tracker
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        if !tracker.segment_open {
                            tracker.last_llm_streamed.clear();
                        }
                        tracker.segment_open = false;
                    }
                    AssistantMessageEvent::Error { error, reason, .. } => {
                        let text: String = error
                            .content
                            .iter()
                            .filter_map(|content| match content {
                                rpi_ai::types::Content::Text(text) => {
                                    Some(text.text.as_str())
                                }
                                _ => None,
                            })
                            .collect();
                        tracing::warn!(
                            target: "flowy.prompt",
                            stage = "EngineEmitter",
                            session = %session,
                            ?reason,
                            error = %crate::loop_runner::log_preview(&text, 500),
                            "assistant stream error"
                        );
                    }
                    _ => {}
                },
                AgentEvent::ToolExecutionStart {
                    tool_call_id,
                    tool_name,
                    args,
                } => {
                    if let Some(trace) = &trace {
                        trace
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .record_tool_start(
                                &tool_call_id,
                                &tool_name,
                                &args,
                            );
                    }
                    observer.tool_start(
                        &session,
                        &tool_call_id,
                        &tool_name,
                        &args,
                    );
                }
                AgentEvent::ToolExecutionEnd {
                    tool_call_id,
                    tool_name,
                    result,
                    is_error,
                } => {
                    stream_tracker
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .segment_open = false;
                    let text = result
                        .content
                        .iter()
                        .filter_map(|item| match item {
                            rpi_agent::TextContentOrImage::Text(text) => {
                                Some(text.text.as_str())
                            }
                            rpi_agent::TextContentOrImage::Image(_) => None,
                        })
                        .collect::<Vec<_>>()
                        .join("");
                    observer.tool_end(
                        &session,
                        &tool_call_id,
                        &tool_name,
                        &text,
                        is_error,
                    );
                }
                _ => {}
            });
        })
    }
}

#[cfg(test)]
#[path = "engine_tests.rs"]
mod tests;
