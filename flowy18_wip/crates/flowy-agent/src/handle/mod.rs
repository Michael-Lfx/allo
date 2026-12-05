//! Agent host port. UI depends on this crate only — never on an agent kernel.
//!
//! Turns run through `flowy-agent-core` (pi loop + provider transport). Chat
//! rows are projected from loop events and persisted next to the structured
//! history, so the UI keeps its snapshot semantics.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use flowy_agent_core::{
    AcceptanceQueue, AcceptedMessage, AttachmentReference, BranchHeartbeat,
    ContextReference, DeliveryCommit, Engine, EngineConfig,
    InvocationTelemetryKind, InvocationTelemetryRecord, LoopOutcome,
    MAX_SESSION_TELEMETRY_RECORDS, MAX_SKILL_INVOCATIONS, ModelRoute,
    PendingCard, PendingRouterFollowup, PromptSubmission, PromptTurn,
    ReceiptState, RequiredDeliverable, ScopedFileEditLock, SessionOrigin,
    SessionRecord, SessionRole, SessionTurnUsageIndex, SessionWorkspace,
    SkillInvocationRef, StopHandoffManifest, SubmissionAttribution,
    SubmissionOutcome, ToolProvider, TurnObserver, TurnState, WorkAccessMode,
    WorkspaceTargetCandidate, complete_text,
    tools::{
        ToolGuard, ToolRegistry, pi_shell_definition_for_host,
        register_builtin_tools,
    },
    types::{
        CancelToken, ContentBlock, Message, MessageSource, Role, ToolCallArgs,
    },
};
use flowy_skills::{
    InstalledSkill, SkillId, format_available_skills, format_skill_invocation,
};

use crate::artifact_store::{
    ArtifactRecord, ArtifactStore, SessionDeletionState,
};
use crate::config::LlmConfig;
pub use crate::index::AgentWorkspace;
use crate::index::{SessionIndex, SessionRecord as IndexRecord};
use crate::projection::{
    ChatHistory, ChatLine, ChatLineRole, ChatProjection, FileChangeKind,
    QuestionTurnPhase, QuestionTurnStatus, TurnStatus, VerificationIssue,
};
use crate::title::{self, TITLE_MAX_CHARS};

/// The lease handed to a consumer claim; long enough for a normal turn.
const ACCEPTED_LEASE_MS: u64 = 30_000;

/// First retry delay after a failed turn; doubled per attempt, capped.
const ACCEPTED_RELEASE_BASE_MS: u64 = 5_000;
const ACCEPTED_RELEASE_MAX_MS: u64 = 5 * 60_000;

/// Attempts before a receipt is buried instead of retried. The third failure
/// is surfaced to the user; the tenth is terminal.
const ACCEPTED_MAX_ATTEMPTS: u32 = 10;

/// Maximum number of durable acceptance receipts that may execute concurrently
/// across independent workspaces.
const DEFAULT_MAX_CONCURRENT_WORKS: usize = 3;

mod artifacts;
mod attention;
mod automation;
mod board_snapshot;
mod boot;
mod guards;
mod observer;
#[cfg(test)]
mod provider_tests;
mod queue;
mod router;
#[cfg(test)]
mod router_tests;
mod sessions;
mod settled_results;
mod submit;
mod target_scope;
#[cfg(test)]
mod tests;
mod work;
mod work_events;
mod workspace_lock;

pub use self::attention::{
    AttentionCapabilities, AttentionItem, AttentionKind, AttentionSeverity,
    AttentionTargetResolution, pending_card_summary_title,
};
pub use self::board_snapshot::{BoardSessionInput, BoardSnapshotInputs};
#[cfg(test)]
pub use self::guards::read_only_tool_registry;
pub use self::guards::tool_registry;
pub use self::guards::{confined_to, has_reserved_device_component};
use self::guards::{ensure_tool_cwd, tool_target};
use self::observer::{
    apply_delivery_commit_to_live, clear_live_heartbeat, confirm_commit_audit,
    extract_session_preview, mark_delivery_failed, persist_index,
};
pub use self::router::{
    ChildWorkState, ChildWorkSummary, DispatchWorkResult, RoutedPendingCard,
    StopWorkResult,
};
pub use self::settled_results::SettledSessionResult;
use self::work::{
    reconcile_partial_work_after_override, submission_committed_in_session,
};
pub use self::work_events::sanitize_user_facing_text;
use self::workspace_lock::{WorkspaceAccessMode, WorkspaceLockTable};

#[derive(Clone, Debug)]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    pub updated_at: u64,
    pub project_id: Option<String>,
    /// External local folder explicitly bound to this session. Always `None`
    /// for managed `SessionOrigin::Home` sandboxes.
    pub workspace_root: Option<PathBuf>,
    pub pinned: bool,
    pub archived: bool,
}

/// One scored match returned by [`AgentHandle::search_sessions`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionSearchHit {
    pub session_id: String,
    pub title: String,
    pub project_id: Option<String>,
    /// External local folder explicitly bound to this session, if any.
    pub workspace_root: Option<PathBuf>,
    pub updated_at: u64,
    pub pinned: bool,
    pub archived: bool,
    pub snippet: Option<String>,
    pub score: u32,
}

#[derive(Clone, Debug)]
pub enum AgentUpdate {
    Initialized,
    Sessions,
    Skills,
    Artifacts,
    Session {
        id: String,
    },
    /// Lifecycle transition for one durable acceptance receipt.
    Receipt {
        id: String,
        state: ReceiptState,
    },
    /// The session index could not be loaded or saved.
    StorageError,
    /// A conversation (or one of its Workers) settled with a completed turn.
    SessionResultSettled {
        session_id: String,
    },
}

/// Explicit target for host-level task cancellation, decoupled from UI focus.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskTarget {
    Session(String),
    Receipt(String),
}

/// Outcome of requesting cancellation on a [`TaskTarget`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CancelOutcome {
    Cancelled,
    AlreadySettled,
    FinalizingNotCancellable,
}

/// User selection submitted to resolve a persisted [`PendingCard`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CardSelection {
    Disambiguate { object_ids: Vec<String> },
    ApproveTool { args_hash: String },
    DenyTool { reason: Option<String> },
}

/// Structured card-level user actions executed exclusively by the host kernel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CardAction {
    OverrideDeliver {
        session_id: String,
        report_id: String,
        artifact_path: String,
    },
    RetryDelivery {
        session_id: String,
        submission_id: Option<String>,
    },
    RetryDeadReceipt {
        receipt_id: String,
    },
    ResolveCard {
        session_id: String,
        card_id: String,
        selection: CardSelection,
    },
    DismissAttention {
        session_id: String,
        event_key: String,
    },
}

/// Result of applying one [`CardAction`] inside the host kernel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CardActionOutcome {
    ArtifactDelivered { artifact_id: String },
    DeliveryRetried,
    ReceiptRequeued { receipt_id: String },
    CardResolved { card_id: String, resumed: bool },
    AttentionDismissed { event_key: String, changed: bool },
}

/// One accepted receipt claimed by `run_accepted_once`.
#[derive(Clone, Debug)]
pub struct AcceptedRun {
    pub receipt_id: String,
    pub attempt_id: String,
    pub session_id: String,
    pub submission: u128,
}

/// Cancellable foreground, background Worker, or queued task inside one conversation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StopTarget {
    pub target: TaskTarget,
    pub label: String,
    pub status_key: &'static str,
    pub stopping: bool,
    pub is_root: bool,
}

/// Unified host status for one work item (queried by `receipt_id` or
/// `submission_id`), reconciling requirements, outcome, and visible artifacts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkStatus {
    pub work_id: String,
    pub session_id: Option<String>,
    pub submission_id: Option<String>,
    pub contract_revision: Option<u32>,
    pub receipt_state: Option<ReceiptState>,
    pub outcome: Option<SubmissionOutcome>,
    pub required_items: Vec<RequiredDeliverable>,
    pub delivered_artifact_ids: Vec<String>,
    pub missing_items: Vec<String>,
}

/// Read-only in-memory projection of one tool invocation recorded in a
/// session's message history, pairing raw model JSON arguments with its
/// matching tool result (when settled).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionInvocationRecord {
    pub turn_index: usize,
    pub tool_call_id: String,
    pub tool_name: String,
    pub arguments_json: String,
    pub output: Option<String>,
    pub is_error: bool,
}

/// Latest provider-reported prompt context usage for a single session
/// (`OTel` inclusive `total_input_tokens` plus output and cache breakdown).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReportedContextUsage {
    pub total_input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: Option<u64>,
    pub cache_write_tokens: Option<u64>,
}

fn project_session_invocations(
    messages: &[Message],
) -> Vec<SessionInvocationRecord> {
    let mut records = Vec::new();
    let mut call_index_by_id: HashMap<&str, usize> = HashMap::new();
    let mut current_turn: Option<usize> = None;

    for message in messages {
        if message.role == Role::User
            && matches!(message.source, MessageSource::User)
        {
            current_turn = Some(current_turn.map_or(0, |turn| turn + 1));
        }
        let turn_index = current_turn.unwrap_or(0);
        for block in &message.content {
            match block {
                ContentBlock::ToolCall {
                    id,
                    name,
                    arguments,
                } => {
                    let idx = records.len();
                    records.push(SessionInvocationRecord {
                        turn_index,
                        tool_call_id: id.clone(),
                        tool_name: name.clone(),
                        arguments_json: arguments.clone(),
                        output: None,
                        is_error: false,
                    });
                    if !id.is_empty() {
                        call_index_by_id.insert(id.as_str(), idx);
                    }
                }
                ContentBlock::ToolResult {
                    tool_call_id,
                    content,
                    is_error,
                    ..
                } => {
                    let output = content
                        .iter()
                        .filter_map(ContentBlock::as_text)
                        .collect::<Vec<_>>()
                        .join("\n");
                    let errored = is_error.unwrap_or(false)
                        && !observer::is_suspension_control_signal(&output);
                    if let Some(&idx) =
                        call_index_by_id.get(tool_call_id.as_str())
                    {
                        records[idx].output = Some(output);
                        records[idx].is_error = errored;
                    }
                }
                ContentBlock::Text { .. }
                | ContentBlock::Reasoning { .. }
                | ContentBlock::Image { .. } => {}
            }
        }
    }
    records
}

/// Maximum automatic LLM title attempts per session before falling back
/// permanently to the graceful fallback title (prevents offline retry loops).
const MAX_AUTO_TITLE_ATTEMPTS: u8 = 2;

struct LiveSessionState {
    projection: ChatProjection,
    title: String,
    titled: bool,
    pinned: bool,
    archived: bool,
    /// A sidecar title request is still needed for this session.
    auto_title_pending: bool,
    /// Guards against spawning duplicate concurrent title requests.
    auto_title_in_flight: bool,
    /// Total sidecar title attempts already dispatched for this session.
    auto_title_attempts: u8,
    /// Cancels the in-flight title request on stop or manual rename.
    title_signal: CancelToken,
    status: TurnStatus,
    updated_at: u64,
    turn_started_at: Option<u64>,
    workspace: Option<AgentWorkspace>,
    origin: SessionOrigin,
    session_workspace: Option<SessionWorkspace>,
    heartbeat: Option<BranchHeartbeat>,
    role: SessionRole,
    root_session_id: Option<String>,
    access_mode: WorkAccessMode,
    /// True while the current turn is a background host event (`[WorkEventBatch]` / `SystemEvent`).
    active_turn_is_internal: bool,
    /// Non-busy status captured before an internal turn so transient failures restore cleanly.
    active_turn_prev_status: Option<TurnStatus>,
    /// Canonical card key (`verify:...` / `artifact:...`) -> originating dispatch `receipt_id`.
    card_receipts: BTreeMap<String, String>,
    /// Dispatch `receipt_id` for the currently active (or latest) Worker dispatch cycle.
    active_dispatch_receipt_id: Option<String>,
}

impl LiveSessionState {
    /// External local workspace root explicitly bound to this session.
    /// Managed `SessionOrigin::Home` sandboxes always return `None` so
    /// internal `sessions/workspaces/<id>` paths never leak into UI surfaces.
    pub(super) fn bound_workspace_root(&self) -> Option<PathBuf> {
        match &self.origin {
            SessionOrigin::Home => None,
            SessionOrigin::Project { .. } => self
                .workspace
                .as_ref()
                .map(|ws| ws.root.clone())
                .or_else(|| {
                    self.session_workspace.as_ref().map(|ws| ws.root.clone())
                }),
            SessionOrigin::Unknown => {
                self.workspace.as_ref().map(|ws| ws.root.clone())
            }
        }
    }

    pub(super) fn legacy_project_id(&self) -> Option<String> {
        self.workspace
            .as_ref()
            .map(|ws| ws.project_id.clone())
            .filter(|id| !id.trim().is_empty())
    }
}

/// Maximum recent Router turn submission contexts retained in memory for
/// Router-to-Worker inheritance and card resumes.
const MAX_ROUTER_TURN_SUBMISSION_CONTEXTS: usize = 128;

/// Authorized skills, context references, and read-only attachment paths bound
/// to one Router turn so dispatched child Workers inherit that turn's scope.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct RouterTurnSubmissionContext {
    inherited_skills: Vec<SkillInvocationRef>,
    context_references: Vec<ContextReference>,
    authorized_attachments: Vec<AttachmentReference>,
}

impl RouterTurnSubmissionContext {
    const fn is_empty(&self) -> bool {
        self.inherited_skills.is_empty()
            && self.context_references.is_empty()
            && self.authorized_attachments.is_empty()
    }
}

struct ResumedSubmission {
    pub(super) contract: Option<crate::verify::BriefContract>,
    pub(super) skip_contract_evolve: bool,
    pub(super) model_prompt_override: Option<String>,
    pub(super) model_prompt_suffix: Option<String>,
    pub(super) display_text_override: Option<String>,
    pub(super) skip_push_user_line: bool,
    pub(super) preserve_turn_denial: bool,
    pub(super) preserve_tool_approval: bool,
    pub(super) prompt_source: MessageSource,
    pub(super) is_router_announcement: bool,
    pub(super) bypass_busy_queue: bool,
    /// When set, `submit_message_targeted_with_staged` verifies inside the
    /// `dispatch` mutex that this `submission_id` is still queued in
    /// `pending_router_followups`, preventing TOCTOU dispatch of a cancelled
    /// follow-up.
    pub(super) expected_pending_followup_id: Option<String>,
    pub(super) dispatch_receipt_id: Option<String>,
    pub(super) origin_message_id: Option<String>,
    pub(super) dispatch_identity: Option<String>,
    pub(super) force_reconfirm_tools: BTreeSet<String>,
    pub(super) pre_staged: Option<guards::PreStagedWorkerProviders>,
    pub(super) structured_submission: Option<PromptSubmission>,
}

impl Default for ResumedSubmission {
    fn default() -> Self {
        Self {
            contract: None,
            skip_contract_evolve: false,
            model_prompt_override: None,
            model_prompt_suffix: None,
            display_text_override: None,
            skip_push_user_line: false,
            preserve_turn_denial: false,
            preserve_tool_approval: false,
            prompt_source: MessageSource::User,
            is_router_announcement: false,
            bypass_busy_queue: false,
            expected_pending_followup_id: None,
            dispatch_receipt_id: None,
            origin_message_id: None,
            dispatch_identity: None,
            force_reconfirm_tools: BTreeSet::new(),
            pre_staged: None,
            structured_submission: None,
        }
    }
}

#[derive(Clone)]
pub struct RegisteredProvider {
    pub(super) registration_id: u64,
    pub(super) provider: Arc<dyn ToolProvider>,
    pub(super) cached_router_hint: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderApprovalBinding {
    pub(super) provider_id: String,
    pub(super) registration_id: u64,
    pub(super) tool_name: String,
    pub(super) tool_fingerprint: String,
    pub(super) cwd_key: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovedToolGrant {
    pub(super) tool_name: String,
    pub(super) args_hash: String,
    pub(super) provider_binding: Option<ProviderApprovalBinding>,
}

impl ApprovedToolGrant {
    pub(super) const fn host(tool_name: String, args_hash: String) -> Self {
        Self {
            tool_name,
            args_hash,
            provider_binding: None,
        }
    }

    pub(super) const fn provider(
        tool_name: String,
        args_hash: String,
        binding: ProviderApprovalBinding,
    ) -> Self {
        Self {
            tool_name,
            args_hash,
            provider_binding: Some(binding),
        }
    }
}

#[derive(Clone)]
struct AcceptedClaim {
    receipt_id: String,
    attempt_id: String,
    session_id: String,
    submission_id: String,
    attempts: u32,
    expected_task_version: Option<u32>,
    expected_deliverables: Vec<flowy_agent_core::RequiredDeliverable>,
    dependency_context: Option<work::DependencyContext>,
    attribution: SubmissionAttribution,
    structured_submission: Option<PromptSubmission>,
    heartbeat_cancel: CancelToken,
}

#[cfg(test)]
type AcceptedSubmitHook = Arc<dyn Fn(&str) + Send + Sync>;

#[cfg(test)]
type WorkerFaultHook =
    Arc<dyn Fn(&str, &str) -> Result<(), &'static str> + Send + Sync>;

struct HostState {
    root: PathBuf,
    live: Mutex<HashMap<String, LiveSessionState>>,
    /// File-tool arguments held between `tool_start` and `tool_end`, keyed by
    /// session and call id, so the change card never re-reads the file.
    tool_args: Mutex<HashMap<String, serde_json::Value>>,
    /// Per-call wall-clock start instants for correlated millisecond duration telemetry.
    tool_started_at: Mutex<HashMap<String, std::time::Instant>>,
    /// Bounded live telemetry tail for in-flight turns per session (cleared on
    /// durable commit/settlement so durable + live reads never duplicate).
    live_telemetry: Mutex<HashMap<String, Vec<InvocationTelemetryRecord>>>,
    /// Monotonic counter bumped whenever any telemetry record is pushed live,
    /// allowing UI diagnostics caches to detect updates without locking.
    telemetry_revision: AtomicU64,
    /// One-shot pre-tool approval grants pinned to exact invocation + live
    /// provider identity per session, consumed upon execution.
    approved_tool_calls: Mutex<HashMap<String, Vec<ApprovedToolGrant>>>,
    /// In-memory live binding recorded when a provider `PreToolDecision::Ask`
    /// parks `PendingCard::ToolApproval`, keyed by `(session_id, args_hash)`.
    /// Cleared on provider swap/unregister, turn settle, and process restart.
    pending_provider_approvals:
        Mutex<HashMap<(String, String), ProviderApprovalBinding>>,
    /// Turn-scoped `UserDenied` anti-bypass guard per session; cleared once the
    /// resumed denial turn completes or a brand-new user turn starts.
    denied_tool_turns: Mutex<HashMap<String, String>>,
    active: Mutex<Option<String>>,
    /// Active acceptance receipt claims keyed by `receipt_id`.
    active_claims: Mutex<HashMap<String, AcceptedClaim>>,
    /// Normalized directory-level read/write leases across all running turns.
    workspace_locks: WorkspaceLockTable,
    /// Terminal `TurnStatus` staged by `UiObserver` until `submit_message` finishes
    /// post-turn commits (`commit_worker_question_result`, `finish_accepted_if_owned`,
    /// `settle_announcement`) so callers never observe idle before summary/claim settlement.
    deferred_terminal_statuses: Mutex<HashMap<String, Option<TurnStatus>>>,
    /// Per-Router bounded memory inbox for coalescing Worker terminal events.
    /// Strict leaf lock.
    router_inboxes: Mutex<HashMap<String, work_events::RouterInbox>>,
    /// Bounded recent Router turn submission scopes keyed by
    /// `(router_id, submission_id)` for Router-to-Worker inheritance and card
    /// resumes. Strict leaf lock.
    router_turn_submissions:
        Mutex<VecDeque<(String, String, RouterTurnSubmissionContext)>>,
    max_concurrent_works: AtomicUsize,
    accepted_lease_ms: AtomicU64,
    autonomous_drain: AtomicBool,
    shutdown_requested: AtomicBool,
    drain_wakeup_scheduled: AtomicBool,
    /// Epoch ms deadline of the currently scheduled drain backoff sleep (`0` = none).
    drain_sleep_until_ms: AtomicU64,
    drain_cancel: CancelToken,
    /// Latest registered task version per Worker (`work_id` -> `version`)
    /// consulted by `PreToolHook` before mutating tools run. Strict leaf lock.
    worker_task_versions: Mutex<HashMap<String, u32>>,
    /// Worker `(session_id, submission_id)` runs invalidated by predecessor
    /// revision before commit; consumed post-turn to re-queue cleanly without
    /// surfacing `DeliveryFailed` or emitting stale Worker events.
    dependency_requeues: Mutex<std::collections::HashSet<(String, String)>>,
    /// Sessions currently unwinding from `DEPENDENCY_SUPERSEDED` at commit
    /// time so `observer::finished` suppresses error banners before post-turn cleanup.
    dependency_requeue_sessions: Mutex<std::collections::HashSet<String>>,
    #[cfg(test)]
    before_accepted_bind_hook: Mutex<Option<AcceptedSubmitHook>>,
    #[cfg(test)]
    before_accepted_submit_hook: Mutex<Option<AcceptedSubmitHook>>,
    #[cfg(test)]
    before_worker_strict_enqueue_hook: Mutex<Option<WorkerFaultHook>>,
    #[cfg(test)]
    after_worker_strict_enqueue_before_ledger_hook:
        Mutex<Option<WorkerFaultHook>>,
    #[cfg(test)]
    before_revise_enqueue_hook: Mutex<Option<WorkerFaultHook>>,
    #[cfg(test)]
    before_card_resume_submit_hook: Mutex<Option<WorkerFaultHook>>,
    #[cfg(test)]
    after_first_child_deleted_hook: Mutex<Option<WorkerFaultHook>>,
    /// Host/test verifier consulted before retrying an unknown mutating external effect.
    external_effect_verifier:
        Mutex<Option<flowy_agent_core::ExternalEffectVerifier>>,
    workspace_for_new_sessions: Mutex<Option<AgentWorkspace>>,
    origin_for_new_sessions: Mutex<SessionOrigin>,
    artifact_store: OnceLock<ArtifactStore>,
    /// Backs the Worker automation tools; `None` hides them.
    automation: Mutex<Option<Arc<flowy_automation::AutomationService>>>,
    /// Read-only knowledge entry bodies keyed by `entry_id`, consulted only
    /// when the user explicitly `@`-mentions a `ContextReference::KnowledgeEntry`.
    knowledge_bodies: Mutex<Arc<HashMap<String, String>>>,
    initializing: Mutex<bool>,
    context_generation: AtomicU64,
    semantic_verify_enabled: AtomicBool,
    /// Network master switch for the built-in web tools (default on).
    web_tools_enabled: Arc<AtomicBool>,
    /// Built on first use so constructing the host never builds HTTP clients.
    web_search_router: OnceLock<Arc<crate::web_tools::SearchRouter>>,
    /// Fetch service for `web_fetch`, built on first use.
    web_fetch_host: crate::web_tools::fetch::host::FetchHost,
    updates: Mutex<VecDeque<AgentUpdate>>,
    notified_quarantined: Mutex<BTreeSet<String>>,
    load_failed: Mutex<bool>,
    history_unavailable: Mutex<bool>,
    accept_drain: Mutex<()>,
    dispatch: Mutex<()>,
    index_write: Mutex<()>,
}

fn env_semantic_verify_enabled() -> bool {
    !matches!(
        std::env::var("FLOWY_L3_VERIFY")
            .ok()
            .as_deref()
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("0" | "false" | "off")
    )
}

impl HostState {
    /// `web_search` bound to the network master switch and a router that is
    /// built on first use.
    pub(super) fn web_search_tool(
        &self,
    ) -> Arc<flowy_agent_core::tools::ToolDefinition> {
        let router = self.web_search_router.get_or_init(|| {
            Arc::new(crate::web_tools::default_search_router())
        });
        Arc::new(crate::web_tools::web_search_definition(
            Arc::clone(&self.web_tools_enabled),
            Arc::clone(router),
        ))
    }

    /// `web_fetch` for one Worker session. The session id isolates the result
    /// cache; any http(s) URL that passes the transport checks may be opened.
    pub(super) fn web_fetch_tool(
        &self,
        session_id: &str,
    ) -> Arc<flowy_agent_core::tools::ToolDefinition> {
        use crate::web_tools::fetch::web_fetch_definition;
        Arc::new(web_fetch_definition(
            Arc::clone(&self.web_tools_enabled),
            self.web_fetch_host.service(),
            session_id.to_owned(),
        ))
    }
    /// Removes any buffered live telemetry tail for `session_id` and bumps
    /// `telemetry_revision` whenever a non-empty tail was removed so cached UI
    /// diagnostics views immediately reconcile against durable `Engine` state.
    pub(super) fn clear_live_telemetry(&self, session_id: &str) -> bool {
        let removed = lock(&self.live_telemetry)
            .remove(session_id)
            .is_some_and(|entries| !entries.is_empty());
        if removed {
            self.telemetry_revision.fetch_add(1, Ordering::Release);
        }
        removed
    }

    /// Removes buffered live telemetry tails for multiple sessions (e.g.
    /// Router + owned Workers on cascade delete) and bumps `telemetry_revision`
    /// once if any non-empty tail was cleared.
    pub(super) fn clear_live_telemetry_for_sessions<'a>(
        &self,
        session_ids: impl IntoIterator<Item = &'a str>,
    ) -> bool {
        let removed_any = {
            let mut map = lock(&self.live_telemetry);
            let mut removed = false;
            for sid in session_ids {
                if map.remove(sid).is_some_and(|entries| !entries.is_empty()) {
                    removed = true;
                }
            }
            removed
        };
        if removed_any {
            self.telemetry_revision.fetch_add(1, Ordering::Release);
        }
        removed_any
    }

    fn new(root: PathBuf, artifact_store: Option<ArtifactStore>) -> Self {
        let store_slot = OnceLock::new();
        if let Some(store) = artifact_store {
            let _ = store_slot.set(store);
        }
        Self {
            root,
            live: Mutex::new(HashMap::new()),
            tool_args: Mutex::new(HashMap::new()),
            tool_started_at: Mutex::new(HashMap::new()),
            live_telemetry: Mutex::new(HashMap::new()),
            telemetry_revision: AtomicU64::new(0),
            approved_tool_calls: Mutex::new(HashMap::new()),
            pending_provider_approvals: Mutex::new(HashMap::new()),
            denied_tool_turns: Mutex::new(HashMap::new()),
            active: Mutex::new(None),
            active_claims: Mutex::new(HashMap::new()),
            workspace_locks: WorkspaceLockTable::new(),
            deferred_terminal_statuses: Mutex::new(HashMap::new()),
            router_inboxes: Mutex::new(HashMap::new()),
            router_turn_submissions: Mutex::new(VecDeque::new()),
            max_concurrent_works: AtomicUsize::new(
                DEFAULT_MAX_CONCURRENT_WORKS,
            ),
            accepted_lease_ms: AtomicU64::new(ACCEPTED_LEASE_MS),
            autonomous_drain: AtomicBool::new(false),
            shutdown_requested: AtomicBool::new(false),
            drain_wakeup_scheduled: AtomicBool::new(false),
            drain_sleep_until_ms: AtomicU64::new(0),
            drain_cancel: CancelToken::new(),
            worker_task_versions: Mutex::new(HashMap::new()),
            dependency_requeues: Mutex::new(std::collections::HashSet::new()),
            dependency_requeue_sessions: Mutex::new(
                std::collections::HashSet::new(),
            ),
            #[cfg(test)]
            before_accepted_bind_hook: Mutex::new(None),
            #[cfg(test)]
            before_accepted_submit_hook: Mutex::new(None),
            #[cfg(test)]
            before_worker_strict_enqueue_hook: Mutex::new(None),
            #[cfg(test)]
            after_worker_strict_enqueue_before_ledger_hook: Mutex::new(None),
            #[cfg(test)]
            before_revise_enqueue_hook: Mutex::new(None),
            #[cfg(test)]
            before_card_resume_submit_hook: Mutex::new(None),
            #[cfg(test)]
            after_first_child_deleted_hook: Mutex::new(None),
            external_effect_verifier: Mutex::new(None),
            workspace_for_new_sessions: Mutex::new(None),
            origin_for_new_sessions: Mutex::new(SessionOrigin::Unknown),
            artifact_store: store_slot,
            automation: Mutex::new(None),
            knowledge_bodies: Mutex::new(Arc::new(HashMap::new())),
            initializing: Mutex::new(true),
            context_generation: AtomicU64::new(0),
            semantic_verify_enabled: AtomicBool::new(
                env_semantic_verify_enabled(),
            ),
            web_tools_enabled: Arc::new(AtomicBool::new(true)),
            web_search_router: OnceLock::new(),
            web_fetch_host: crate::web_tools::fetch::host::FetchHost::default(),
            updates: Mutex::new(VecDeque::new()),
            notified_quarantined: Mutex::new(BTreeSet::new()),
            load_failed: Mutex::new(false),
            history_unavailable: Mutex::new(false),
            accept_drain: Mutex::new(()),
            dispatch: Mutex::new(()),
            index_write: Mutex::new(()),
        }
    }

    pub(super) fn mark_dependency_requeue(
        &self,
        session_id: &str,
        submission_id: &str,
    ) {
        lock(&self.dependency_requeues)
            .insert((session_id.to_owned(), submission_id.to_owned()));
    }

    pub(super) fn take_dependency_requeue(
        &self,
        session_id: &str,
        submission_id: &str,
    ) -> bool {
        lock(&self.dependency_requeues)
            .remove(&(session_id.to_owned(), submission_id.to_owned()))
    }

    pub(super) fn flush_deferred_terminal_status(&self, session_id: &str) {
        let Some(staged) =
            lock(&self.deferred_terminal_statuses).remove(session_id)
        else {
            return;
        };
        let Some(status) = staged else {
            return;
        };
        let completed = matches!(status, TurnStatus::Completed);
        let root_id = {
            let mut live = lock(&self.live);
            if let Some(entry) = live.get_mut(session_id) {
                if !matches!(entry.status, TurnStatus::DeliveryFailed)
                    && !matches!(status, TurnStatus::Running)
                {
                    entry.status = status;
                }
                (entry.role == SessionRole::Worker)
                    .then(|| entry.root_session_id.clone())
                    .flatten()
            } else {
                None
            }
        };
        self.push_update(AgentUpdate::Session {
            id: session_id.to_owned(),
        });
        if let Some(root_id) = root_id.as_ref()
            && root_id != session_id
        {
            self.push_update(AgentUpdate::Session {
                id: root_id.clone(),
            });
        }
        self.push_update(AgentUpdate::Sessions);
        if completed {
            self.push_update(AgentUpdate::SessionResultSettled {
                session_id: session_id.to_owned(),
            });
        }
    }

    fn push_update(&self, update: AgentUpdate) {
        lock(&self.updates).push_back(update);
    }

    fn stream_changed(&self, session: &str) {
        let mut updates = lock(&self.updates);
        if !updates.iter().any(|update| matches!(update, AgentUpdate::Session { id } if id == session)) {
            updates.push_back(AgentUpdate::Session { id: session.to_owned() });
        }
    }

    fn report_storage_error(&self) {
        tracing::error!(
            target: "flowy.storage",
            operation = "report session storage failure",
            root = %self.root.display(),
            "session storage failure reached the UI"
        );
        self.push_update(AgentUpdate::StorageError);
    }

    fn record_router_turn_submission(
        &self,
        router_id: &str,
        submission_id: &str,
        context: RouterTurnSubmissionContext,
    ) {
        let mut entries = lock(&self.router_turn_submissions);
        entries.retain(|(rid, sid, _)| {
            !(rid == router_id && sid == submission_id)
        });
        if !context.is_empty() {
            entries.push_back((
                router_id.to_owned(),
                submission_id.to_owned(),
                context,
            ));
            while entries.len() > MAX_ROUTER_TURN_SUBMISSION_CONTEXTS {
                entries.pop_front();
            }
        }
        drop(entries);
    }

    fn router_turn_submission(
        &self,
        router_id: &str,
        submission_id: &str,
    ) -> Option<RouterTurnSubmissionContext> {
        lock(&self.router_turn_submissions)
            .iter()
            .rev()
            .find(|(rid, sid, _)| rid == router_id && sid == submission_id)
            .map(|(_, _, ctx)| ctx.clone())
    }
}

/// External-only owner of the Tokio [`tokio::runtime::Runtime`].
///
/// Internal spawned tasks hold only `Weak<AgentRuntime>` (which owns a cheap
/// [`tokio::runtime::Handle`]), guaranteeing `Runtime::drop` never executes on
/// a Tokio worker thread when external [`AgentHandle`]s are dropped.
struct RuntimeOwner {
    state: Arc<HostState>,
    engine: Arc<Mutex<Option<Arc<Engine>>>>,
    _runtime: tokio::runtime::Runtime,
}

impl Drop for RuntimeOwner {
    fn drop(&mut self) {
        self.state.shutdown_requested.store(true, Ordering::Release);
        self.state.autonomous_drain.store(false, Ordering::Release);
        self.state.drain_cancel.cancel();
        let engine = lock(&self.engine).clone();
        if let Some(engine) = engine {
            engine.cancel_all_active();
        }
    }
}

/// Lock ordering invariant (outer -> inner; never acquire in reverse):
/// `accept_drain` -> `dispatch` -> `engine` (clone & release) ->
/// `index_write` -> `live` -> leaf locks (`active`, `active_claims`,
/// `workspace_locks`, `router_inboxes`, `updates`, `tool_args`,
/// `approved_tool_calls`, `pending_provider_approvals`, `denied_tool_turns`,
/// `notified_quarantined`, `providers`).
///
/// `providers` is strictly a leaf lock: callers must clone the `Vec` snapshot
/// and release it immediately before invoking any provider callback.
struct AgentRuntime {
    runtime: tokio::runtime::Handle,
    state: Arc<HostState>,
    engine: Arc<Mutex<Option<Arc<Engine>>>>,
    config: Mutex<LlmConfig>,
    skills: Mutex<Vec<InstalledSkill>>,
    process_nonce: String,
    next_provider_registration_id: AtomicU64,
    providers: Mutex<Vec<RegisteredProvider>>,
}

#[cfg(any(test, feature = "test-support"))]
struct SubmissionSelection<'a> {
    active: Option<&'a str>,
    generation: u64,
}

#[derive(Clone)]
pub struct AgentHandle {
    inner: Arc<AgentRuntime>,
    _runtime: Arc<RuntimeOwner>,
}

impl std::fmt::Debug for AgentHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentHandle").finish_non_exhaustive()
    }
}

impl Default for AgentHandle {
    fn default() -> Self {
        Self::new(std::env::temp_dir().join("flowy-agent"))
    }
}

impl AgentHandle {
    #[must_use]
    pub fn new(store_root: PathBuf) -> Self {
        Self::with_config(store_root, LlmConfig::from_env())
    }

    #[must_use]
    pub fn with_config(store_root: PathBuf, config: LlmConfig) -> Self {
        let handle = Self::uninitialized(store_root, config);
        handle.initialize();
        handle
    }

    /// Load history, recover artifact groups and clean pending deletions off
    /// the caller's UI thread. Queries remain empty/loading until Initialized.
    #[must_use]
    pub fn with_config_background(
        store_root: PathBuf,
        config: LlmConfig,
    ) -> Self {
        let handle = Self::uninitialized(store_root, config);
        let worker = handle.clone();
        if std::thread::Builder::new()
            .name("flowy-storage-init".into())
            .spawn(move || worker.initialize())
            .is_err()
        {
            *lock(&handle.inner.state.load_failed) = true;
            *lock(&handle.inner.state.initializing) = false;
            handle.inner.state.report_storage_error();
            handle.inner.state.push_update(AgentUpdate::Initialized);
        }
        handle
    }

    pub fn is_initializing(&self) -> bool {
        *lock(&self.inner.state.initializing)
    }

    /// Replaces the host-supplied read-only knowledge body map (`entry_id -> body`).
    /// Entries are never injected automatically into prompts; they are resolved
    /// strictly when explicitly referenced by `ContextReference::KnowledgeEntry`.
    pub fn set_knowledge_bodies(&self, bodies: Arc<HashMap<String, String>>) {
        *lock(&self.inner.state.knowledge_bodies) = bodies;
    }

    fn uninitialized(store_root: PathBuf, config: LlmConfig) -> Self {
        tracing::debug!(
            target: "flowy.boot",
            stage = "AgentHandle::with_config",
            root = %store_root.display(),
            live = config.api_key.is_some(),
            model = %config.model,
            "enter"
        );
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("flowy-agent")
            .build()
            .expect("tokio runtime for agent harness");
        let rt_handle = runtime.handle().clone();
        let state = Arc::new(HostState::new(store_root, None));
        let engine = Arc::new(Mutex::new(None));
        let owner = Arc::new(RuntimeOwner {
            state: Arc::clone(&state),
            engine: Arc::clone(&engine),
            _runtime: runtime,
        });
        let mut nonce_bytes = [0_u8; 16];
        let process_nonce = if getrandom::fill(&mut nonce_bytes).is_ok() {
            nonce_bytes
                .iter()
                .fold(String::with_capacity(32), |mut out, b| {
                    use std::fmt::Write as _;
                    let _ = write!(out, "{b:02x}");
                    out
                })
        } else {
            format!("fallback-{}-{}", std::process::id(), next_stamp())
        };
        Self {
            inner: Arc::new(AgentRuntime {
                runtime: rt_handle,
                state,
                engine,
                config: Mutex::new(config),
                skills: Mutex::new(Vec::new()),
                process_nonce,
                next_provider_registration_id: AtomicU64::new(1),
                providers: Mutex::new(Vec::new()),
            }),
            _runtime: owner,
        }
    }

    pub fn replace_skill_catalog(&self, skills: Vec<InstalledSkill>) {
        *lock(&self.inner.skills) = skills;
        self.inner.state.push_update(AgentUpdate::Skills);
    }

    /// Register or idempotently replace (by [`ToolProvider::id`]) a stateful
    /// Worker capability provider.
    ///
    /// Allocates a fresh process-local registration ID, pre-caches
    /// `router_capability_hint()` outside any lock (so Router prompt builds
    /// perform zero provider callbacks), and invalidates any pending approvals
    /// belonging to a replaced provider instance.
    pub fn register_tool_provider(&self, provider: Arc<dyn ToolProvider>) {
        self.inner.register_tool_provider(provider);
    }

    /// Unregister a previously registered [`ToolProvider`] by ID. Returns
    /// `true` if a matching provider was removed.
    #[must_use]
    pub fn unregister_tool_provider(&self, provider_id: &str) -> bool {
        self.inner.unregister_tool_provider(provider_id)
    }

    /// Snapshot IDs of currently registered [`ToolProvider`]s in order.
    #[must_use]
    pub fn registered_tool_provider_ids(&self) -> Vec<String> {
        lock(&self.inner.providers)
            .iter()
            .map(|item| item.provider.id().to_owned())
            .collect()
    }

    #[must_use]
    pub fn skill_catalog(&self) -> Vec<InstalledSkill> {
        self.inner.skill_catalog()
    }

    pub fn apply_config(&self, config: LlmConfig) -> Result<(), &'static str> {
        {
            let initializing = lock(&self.inner.state.initializing);
            if *initializing {
                *lock(&self.inner.config) = config;
                return Ok(());
            }
        }
        if *lock(&self.inner.state.load_failed) {
            return Err("notice.session_storage_failed");
        }
        let Some(engine) = lock(&self.inner.engine).clone() else {
            return Err("notice.agent_failed");
        };
        let cwd = ensure_tool_cwd(&self.inner.state.root);
        engine.set_config(engine_config(&config, &cwd, &self.inner.state.root));
        let runnable = config.can_run_turns();
        *lock(&self.inner.config) = config;
        if runnable && self.inner.state.autonomous_drain.load(Ordering::Acquire)
        {
            self.inner.kick_autonomous_drain();
        }
        if runnable {
            self.inner.schedule_pending_card_resolutions();
            self.inner.schedule_pending_router_followups();
        }
        Ok(())
    }

    /// Snapshot of the currently active LLM configuration (provider, endpoint,
    /// credential presence) for honest billing-mode detection.
    #[must_use]
    pub fn current_config(&self) -> LlmConfig {
        lock(&self.inner.config).clone()
    }

    /// Honest OS sandbox availability status for the host shell layer.
    #[must_use]
    pub fn sandbox_availability(
        &self,
    ) -> flowy_agent_core::tools::SandboxAvailability {
        flowy_agent_core::tools::detect_sandbox_availability()
    }

    pub fn drain_updates(&self) -> Vec<AgentUpdate> {
        lock(&self.inner.state.updates).drain(..).collect()
    }

    /// Durable session role (`Standard`, `Router`, or `Worker`).
    #[must_use]
    pub fn session_role(&self, session_id: &str) -> SessionRole {
        self.inner.session_role(session_id)
    }

    /// Durable FIFO user follow-ups currently queued on a Router session.
    #[must_use]
    pub fn pending_router_followups(
        &self,
        router_id: &str,
    ) -> Vec<PendingRouterFollowup> {
        let engine = lock(&self.inner.engine).clone();
        engine.map_or_default(|eng| eng.pending_router_followups(router_id))
    }

    /// Atomically cancels one queued Router follow-up under the `dispatch`
    /// mutex so a concurrent inbox flush cannot dispatch it after removal.
    /// Returns `Ok(Some(removed))` when the item was still queued and removed,
    /// or `Ok(None)` if it had already been dispatched or cancelled.
    pub fn cancel_router_followup(
        &self,
        router_id: &str,
        submission_id: &str,
    ) -> Result<Option<PendingRouterFollowup>, &'static str> {
        if self.is_initializing() {
            return Err("library.loading");
        }
        if *lock(&self.inner.state.load_failed) {
            return Err("notice.session_storage_failed");
        }
        let dispatch = lock(&self.inner.state.dispatch);
        let engine = lock(&self.inner.engine)
            .clone()
            .ok_or("notice.agent_failed")?;
        let removed = engine
            .remove_router_followup(router_id, submission_id)
            .map_err(|error| {
            if let flowy_agent_core::RunError::Storage(io_err) = error {
                log_storage_io_error(
                    "cancel router follow-up",
                    &flowy_agent_core::SessionIndex::path(
                        &self.inner.state.root,
                    ),
                    &io_err,
                );
            }
            self.inner.state.report_storage_error();
            "notice.session_storage_failed"
        })?;
        if removed.is_some() {
            {
                let mut live = lock(&self.inner.state.live);
                if let Some(session) = live.get_mut(router_id) {
                    session.updated_at = now_ms();
                }
            }
            if persist_index(&self.inner.state).is_err() {
                self.inner.state.report_storage_error();
            }
            self.inner.state.push_update(AgentUpdate::Session {
                id: router_id.to_owned(),
            });
            drop(dispatch);
            work_events::schedule_router_inbox_flush(&self.inner, router_id);
        } else {
            drop(dispatch);
        }
        Ok(removed)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn enqueue_router_followup_for_test(
        &self,
        router_id: &str,
        item: PendingRouterFollowup,
    ) -> Result<(), &'static str> {
        let _dispatch = lock(&self.inner.state.dispatch);
        let engine = lock(&self.inner.engine)
            .clone()
            .ok_or("notice.agent_failed")?;
        engine
            .enqueue_router_followup(
                router_id,
                item,
                work_events::MAX_ROUTER_FOLLOWUPS,
            )
            .map(|_| ())
            .map_err(|_| "notice.session_storage_failed")
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_session_running_heartbeat_for_test(
        &self,
        session_id: &str,
        heartbeat: BranchHeartbeat,
    ) {
        if let Some(live) = lock(&self.inner.state.live).get_mut(session_id) {
            live.status = TurnStatus::Running;
            live.turn_started_at.get_or_insert_with(now_ms);
            live.heartbeat = Some(heartbeat);
        }
    }

    pub fn active_session_id(&self) -> Option<String> {
        lock(&self.inner.state.active).clone()
    }

    /// Returns the IDs of sessions whose turn is currently running.
    #[must_use]
    pub fn busy_session_ids(&self) -> Vec<String> {
        let live = lock(&self.inner.state.live);
        let mut ids: Vec<(u64, String)> = live
            .iter()
            .filter(|(_, session)| session.status.is_busy())
            .map(|(id, session)| (session.updated_at, id.clone()))
            .collect();
        drop(live);
        ids.sort_by_key(|(updated_at, _)| std::cmp::Reverse(*updated_at));
        ids.into_iter().map(|(_, id)| id).collect()
    }

    /// Number of sessions currently executing a turn.
    #[must_use]
    pub fn running_session_count(&self) -> usize {
        lock(&self.inner.state.live)
            .values()
            .filter(|session| session.status.is_busy())
            .count()
    }

    /// Returns a compact single-line preview of the latest user or assistant
    /// message in `session_id`, if any.
    #[must_use]
    pub fn session_preview(&self, session_id: &str) -> Option<String> {
        lock(&self.inner.state.live)
            .get(session_id)
            .and_then(|session| {
                extract_session_preview(&session.projection.lines)
            })
    }

    /// Returns `true` when `session_id` (or any owned child Worker when
    /// `session_id` is a [`SessionRole::Router`]) has an unsettled failed
    /// verification gate in its latest turn, a pending card, a `Partial` latest
    /// submission, or a turn/delivery error awaiting user attention.
    #[must_use]
    pub fn session_needs_attention(&self, session_id: &str) -> bool {
        !self.session_attention_items(session_id).is_empty()
    }

    /// Returns `true` when `session_id` (or any owned child Worker when
    /// `session_id` is a [`SessionRole::Router`]) has an actionable
    /// persisted [`PendingCard`] waiting for user input.
    #[must_use]
    pub fn session_has_pending_cards(&self, session_id: &str) -> bool {
        let Some(engine) = lock(&self.inner.engine).clone() else {
            return false;
        };
        if engine
            .with_session(session_id, |rec| !rec.pending_cards.is_empty())
            .unwrap_or(false)
        {
            return true;
        }
        if self.inner.session_role(session_id) == SessionRole::Router {
            return engine.child_session_ids(session_id).iter().any(|child| {
                engine
                    .with_session(child, |rec| !rec.pending_cards.is_empty())
                    .unwrap_or(false)
            });
        }
        false
    }

    /// Returns the live [`TurnStatus`] of `session_id` in O(1) without disk I/O
    /// or cloning session history.
    #[must_use]
    pub fn session_status(&self, session_id: &str) -> TurnStatus {
        lock(&self.inner.state.live)
            .get(session_id)
            .map_or(TurnStatus::Idle, |session| session.status.clone())
    }

    /// Returns the projected lines of `session_id` so UI inspectors can
    /// render localized progress without mixing presentation copy into the
    /// agent layer.
    #[must_use]
    pub fn session_lines(&self, session_id: &str) -> Vec<ChatLine> {
        let Some((mut rows, role)) = lock(&self.inner.state.live)
            .get(session_id)
            .map(|session| (session.projection.lines.clone(), session.role))
        else {
            return Vec::new();
        };
        if role == SessionRole::Router {
            self.append_projected_question_results(session_id, &mut rows);
            self.append_pending_router_followups(session_id, &mut rows);
        }
        rows
    }

    /// Returns persisted interactive cards awaiting user resolution on
    /// `session_id` (disambiguation or tool-approval gates).
    #[must_use]
    pub fn session_pending_cards(&self, session_id: &str) -> Vec<PendingCard> {
        let engine = lock(&self.inner.engine).clone();
        engine
            .as_ref()
            .and_then(|engine| {
                engine.with_session(session_id, |rec| rec.pending_cards.clone())
            })
            .unwrap_or_default()
    }

    /// Read-only in-memory projection of every tool call recorded in
    /// `session_id`'s engine messages, pairing raw JSON arguments with its
    /// matching tool result (zero disk I/O).
    #[must_use]
    pub fn session_invocation_records(
        &self,
        session_id: &str,
    ) -> Vec<SessionInvocationRecord> {
        let engine = lock(&self.inner.engine).clone();
        engine
            .as_ref()
            .and_then(|engine| {
                engine.with_session(session_id, |rec| {
                    project_session_invocations(&rec.messages)
                })
            })
            .unwrap_or_default()
    }

    /// Lock-free monotonic counter incremented whenever live telemetry arrives.
    #[must_use]
    pub fn telemetry_revision(&self) -> u64 {
        self.inner.state.telemetry_revision.load(Ordering::Acquire)
    }

    /// Read-only in-memory telemetry for `session_id` combining persisted
    /// `Engine` records with any in-flight live turn tail (zero disk I/O).
    #[must_use]
    pub fn session_telemetry_records(
        &self,
        session_id: &str,
    ) -> Vec<InvocationTelemetryRecord> {
        let engine = lock(&self.inner.engine).clone();
        let mut records = engine
            .as_ref()
            .and_then(|engine| {
                engine.with_session(session_id, |rec| rec.telemetry.clone())
            })
            .unwrap_or_default();
        let live_tail = lock(&self.inner.state.live_telemetry)
            .get(session_id)
            .cloned()
            .unwrap_or_default();
        if !live_tail.is_empty() {
            records.extend(live_tail);
            if records.len() > MAX_SESSION_TELEMETRY_RECORDS {
                let overflow = records.len() - MAX_SESSION_TELEMETRY_RECORDS;
                records.drain(..overflow);
            }
        }
        records
    }

    /// Latest provider-reported context usage (`LlmCall` with
    /// `input_tokens > 0`) for `session_id` alone (isolated per Router and per
    /// Child Worker, zero disk I/O, zero `Vec` cloning).
    #[must_use]
    pub fn latest_reported_context_usage(
        &self,
        session_id: &str,
    ) -> Option<ReportedContextUsage> {
        let live_hit = lock(&self.inner.state.live_telemetry)
            .get(session_id)
            .and_then(|records| {
                records.iter().rev().find_map(reported_context_from_record)
            });
        if live_hit.is_some() {
            return live_hit;
        }
        let engine = lock(&self.inner.engine).clone()?;
        engine
            .with_session(session_id, |rec| {
                rec.telemetry
                    .iter()
                    .rev()
                    .find_map(reported_context_from_record)
            })
            .flatten()
    }
}

fn reported_context_from_record(
    rec: &InvocationTelemetryRecord,
) -> Option<ReportedContextUsage> {
    if rec.kind != InvocationTelemetryKind::LlmCall {
        return None;
    }
    let total_input_tokens = rec.input_tokens.filter(|&n| n > 0)?;
    Some(ReportedContextUsage {
        total_input_tokens,
        output_tokens: rec.output_tokens.unwrap_or(0),
        cache_read_tokens: rec
            .cache_read_tokens
            .filter(|&n| n > 0)
            .map(|n| n.min(total_input_tokens)),
        cache_write_tokens: rec.cache_write_tokens.filter(|&n| n > 0),
    })
}

impl AgentHandle {
    /// Returns the most recent persisted [`StopHandoffManifest`] recorded for
    /// `session_id` after cancellation cleanup settled, if any.
    #[must_use]
    pub fn session_stop_handoff(
        &self,
        session_id: &str,
    ) -> Option<StopHandoffManifest> {
        let engine = lock(&self.inner.engine).clone();
        engine.as_ref().and_then(|engine| {
            engine.with_session(session_id, |rec| rec.last_stop_handoff.clone())
        })?
    }

    /// Returns the latest honest 3-part execution heartbeat for `session_id`.
    #[must_use]
    pub fn session_heartbeat(
        &self,
        session_id: &str,
    ) -> Option<BranchHeartbeat> {
        lock(&self.inner.state.live)
            .get(session_id)
            .and_then(|session| session.heartbeat.clone())
    }

    /// Returns persisted `turn_id` coverage for `session_id` (aggregating
    /// owned child Worker sessions when `session_id` is a `Router`) so the
    /// Single-Session Board can query `/credits/usageByTurn` honestly.
    #[must_use]
    pub fn session_turn_usage_index(
        &self,
        session_id: &str,
    ) -> SessionTurnUsageIndex {
        let engine = lock(&self.inner.engine).clone();
        let Some(engine) = engine else {
            return SessionTurnUsageIndex::default();
        };
        engine.with_sessions(|sessions| {
            let Some(root) = sessions.iter().find(|rec| rec.id == session_id)
            else {
                return SessionTurnUsageIndex::default();
            };
            let children: Vec<&SessionRecord> =
                if root.role == SessionRole::Router {
                    sessions
                        .iter()
                        .filter(|rec| {
                            rec.role == SessionRole::Worker
                                && rec.root_session_id.as_deref()
                                    == Some(session_id)
                        })
                        .collect()
                } else {
                    Vec::new()
                };
            turn_usage_index_for_record(root, &children)
        })
    }

    /// Memory-only selection revision, including empty Home/Project contexts.
    pub fn context_generation(&self) -> u64 {
        self.inner.state.context_generation.load(Ordering::Acquire)
    }

    /// Set the workspace inherited by sessions created from this context.
    /// Existing sessions retain the workspace saved with their own history.
    pub fn set_workspace_for_new_sessions(
        &self,
        workspace: Option<AgentWorkspace>,
    ) {
        *lock(&self.inner.state.workspace_for_new_sessions) = workspace;
        self.inner
            .state
            .context_generation
            .fetch_add(1, Ordering::AcqRel);
    }

    /// Set the explicit origin used by sessions created through the host.
    /// Legacy and restored sessions keep their persisted origin.
    pub fn set_origin_for_new_sessions(&self, origin: SessionOrigin) {
        *lock(&self.inner.state.origin_for_new_sessions) = origin;
        self.inner
            .state
            .context_generation
            .fetch_add(1, Ordering::AcqRel);
    }

    /// Create a new global-home legacy `Standard` session with an isolated,
    /// durable workspace.
    ///
    /// Exists solely for legacy `Standard` replay fixtures and single-session
    /// engine unit tests; never callable from production builds.
    #[cfg(any(test, feature = "test-support"))]
    pub fn create_home_session(&self) -> Result<String, &'static str> {
        *lock(&self.inner.state.workspace_for_new_sessions) = None;
        self.set_origin_for_new_sessions(SessionOrigin::Home);
        self.create_session()
    }

    /// Create an explicit Home-origin [`SessionRole::Router`] root conversation.
    pub fn create_router_session(&self) -> Result<String, &'static str> {
        let id = self.inner.create_session_with_role_inner(
            SessionOrigin::Home,
            &mut None,
            true,
            SessionRole::Router,
            None,
            WorkAccessMode::ReadWrite,
        )?;
        *lock(&self.inner.state.workspace_for_new_sessions) = None;
        *lock(&self.inner.state.origin_for_new_sessions) = SessionOrigin::Home;
        Ok(id)
    }

    /// Create an explicit Project-origin [`SessionRole::Router`] root
    /// conversation bound to `workspace` (Router itself never locks `workspace`;
    /// spawned Workers inherit `workspace`).
    pub fn create_router_project_session(
        &self,
        workspace: AgentWorkspace,
    ) -> Result<String, &'static str> {
        let origin = SessionOrigin::Project {
            project_id: (!workspace.project_id.trim().is_empty())
                .then(|| workspace.project_id.clone()),
        };
        let mut workspace = Some(workspace);
        let id = self.inner.create_session_with_role_inner(
            origin.clone(),
            &mut workspace,
            true,
            SessionRole::Router,
            None,
            WorkAccessMode::ReadWrite,
        )?;
        *lock(&self.inner.state.workspace_for_new_sessions) = workspace;
        *lock(&self.inner.state.origin_for_new_sessions) = origin;
        Ok(id)
    }

    /// Submit one durable user message directly to an explicit `router_id`
    /// (decoupled from UI `active` focus; queues FIFO durably while Router is busy).
    pub fn submit_router_message(
        &self,
        router_id: &str,
        submission: u128,
        text: &str,
    ) -> Result<String, &'static str> {
        if self.inner.is_initializing() {
            return Err("library.loading");
        }
        if self.inner.session_role(router_id) != SessionRole::Router {
            return Err("notice.agent_failed");
        }
        self.inner.submit_message_targeted(
            Some(router_id),
            text,
            Some(submission),
            None,
            None,
            None,
        )
    }

    /// Atomically validate the UI's captured draft context (`expected_active`,
    /// `expected_generation`, `expected_workspace`), lazily create a
    /// [`SessionRole::Router`] when no session is active, and submit `text`
    /// with idempotent `submission`.
    ///
    /// Rolls back a freshly created empty Router if submission fails before
    /// committing so failed first sends never leave ghost conversations behind.
    pub fn submit_router_chat_if_active(
        &self,
        submission: u128,
        text: &str,
        expected_active: Option<&str>,
        expected_generation: u64,
        expected_workspace: Option<AgentWorkspace>,
    ) -> Result<String, &'static str> {
        self.submit_router_chat_inner(
            submission,
            text,
            None,
            expected_active,
            expected_generation,
            expected_workspace,
        )
    }

    /// Atomically validate the UI's captured draft context, lazily create a
    /// [`SessionRole::Router`] when no session is active, and submit a
    /// structured [`PromptSubmission`] with idempotent `submission`.
    pub fn submit_router_submission_if_active(
        &self,
        submission: u128,
        prompt: PromptSubmission,
        expected_active: Option<&str>,
        expected_generation: u64,
        expected_workspace: Option<AgentWorkspace>,
    ) -> Result<String, &'static str> {
        let text = prompt.text.clone();
        self.submit_router_chat_inner(
            submission,
            &text,
            Some(prompt),
            expected_active,
            expected_generation,
            expected_workspace,
        )
    }

    fn submit_router_chat_inner(
        &self,
        submission: u128,
        text: &str,
        structured: Option<PromptSubmission>,
        expected_active: Option<&str>,
        expected_generation: u64,
        mut expected_workspace: Option<AgentWorkspace>,
    ) -> Result<String, &'static str> {
        let is_empty = structured
            .as_ref()
            .map_or_else(|| text.trim().is_empty(), PromptSubmission::is_empty);
        if is_empty {
            return Err("notice.prompt_empty");
        }
        if self.inner.is_initializing() {
            return Err("library.loading");
        }
        let state = &self.inner.state;
        if *lock(&state.load_failed) {
            return Err("notice.session_storage_failed");
        }
        let _dispatch = lock(&state.dispatch);
        let engine = lock(&self.inner.engine)
            .clone()
            .ok_or("notice.agent_failed")?;
        if let Some(existing_sid) = engine.submitted_session(submission) {
            return Ok(existing_sid);
        }
        let expected_card_id = format!("disambig-submission-{submission:032x}");
        if let Some(existing_sid) =
            engine.sessions().into_iter().find_map(|rec| {
                rec.pending_cards
                    .iter()
                    .any(|card| card.card_id() == expected_card_id)
                    .then_some(rec.id)
            })
        {
            return Ok(existing_sid);
        }
        let still_current = state.context_generation.load(Ordering::Acquire)
            == expected_generation
            && lock(&state.active).as_deref() == expected_active;
        if let Some(router_id) = expected_active {
            if self.inner.session_role(router_id) != SessionRole::Router {
                return Err("notice.agent_failed");
            }
            if let Some(bound_root) = self.session_bound_workspace(router_id) {
                validate_bound_workspace_dir(&bound_root)?;
            }
            return self.inner.submit_request_locked(
                submit::TargetedSubmitRequest {
                    explicit_session_id: Some(router_id),
                    text,
                    structured_submission: structured,
                    submission: Some(submission),
                    ..Default::default()
                },
            );
        }
        let origin = match &expected_workspace {
            Some(ws) => SessionOrigin::Project {
                project_id: (!ws.project_id.trim().is_empty())
                    .then(|| ws.project_id.clone()),
            },
            None => SessionOrigin::Home,
        };
        let router_id = self.inner.create_session_with_role_inner(
            origin.clone(),
            &mut expected_workspace,
            still_current,
            SessionRole::Router,
            None,
            WorkAccessMode::ReadWrite,
        )?;
        let created_home_dir =
            matches!(origin, SessionOrigin::Home).then(|| {
                state
                    .root
                    .join("sessions")
                    .join("workspaces")
                    .join(&router_id)
            });
        match self
            .inner
            .submit_request_locked(submit::TargetedSubmitRequest {
                explicit_session_id: Some(&router_id),
                text,
                structured_submission: structured,
                submission: Some(submission),
                ..Default::default()
            }) {
            Ok(sid) => {
                if still_current {
                    *lock(&state.workspace_for_new_sessions) =
                        expected_workspace;
                    *lock(&state.origin_for_new_sessions) = origin;
                }
                Ok(sid)
            }
            Err(err) => {
                let _ = engine.remove_session(&router_id);
                let _ = crate::session_attachments::cleanup_session_attachments(
                    &state.root,
                    [router_id.as_str()],
                );
                lock(&state.live).remove(&router_id);
                if lock(&state.active).as_deref() == Some(router_id.as_str()) {
                    *lock(&state.active) = None;
                }
                if let Some(dir) = created_home_dir.as_deref() {
                    let _ = std::fs::remove_dir_all(dir);
                }
                let _ = persist_index(state);
                state.push_update(AgentUpdate::Sessions);
                Err(err)
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn set_before_worker_strict_enqueue_hook(
        &self,
        hook: Option<WorkerFaultHook>,
    ) {
        *lock(&self.inner.state.before_worker_strict_enqueue_hook) = hook;
    }

    #[cfg(test)]
    pub(crate) fn set_after_worker_strict_enqueue_before_ledger_hook(
        &self,
        hook: Option<WorkerFaultHook>,
    ) {
        *lock(
            &self
                .inner
                .state
                .after_worker_strict_enqueue_before_ledger_hook,
        ) = hook;
    }

    #[cfg(test)]
    pub(crate) fn set_before_revise_enqueue_hook(
        &self,
        hook: Option<WorkerFaultHook>,
    ) {
        *lock(&self.inner.state.before_revise_enqueue_hook) = hook;
    }

    #[cfg(test)]
    pub(crate) fn set_before_card_resume_submit_hook(
        &self,
        hook: Option<WorkerFaultHook>,
    ) {
        *lock(&self.inner.state.before_card_resume_submit_hook) = hook;
    }

    #[cfg(test)]
    pub(crate) fn set_after_first_child_deleted_hook(
        &self,
        hook: Option<WorkerFaultHook>,
    ) {
        *lock(&self.inner.state.after_first_child_deleted_hook) = hook;
    }

    /// Install or replace the host's external mutating-effect verifier used
    /// before retrying a timed-out or crashed non-readonly action.
    pub fn set_external_effect_verifier(
        &self,
        verifier: Option<flowy_agent_core::ExternalEffectVerifier>,
    ) {
        *lock(&self.inner.state.external_effect_verifier) = verifier;
    }

    #[cfg(test)]
    pub(crate) fn inject_work_event_for_test(
        &self,
        router_id: &str,
        worker_id: &str,
        submission_id: Option<String>,
        contract_revision: Option<u32>,
    ) {
        let origin_message_id =
            lock(&self.inner.engine).clone().and_then(|engine| {
                engine
                    .session(router_id)
                    .and_then(|router| {
                        router
                            .dispatch_requests
                            .values()
                            .find(|d| d.worker_id == worker_id)
                            .and_then(|d| d.origin_message_id.clone())
                    })
                    .or_else(|| {
                        engine
                            .session(worker_id)
                            .as_ref()
                            .and_then(attention::default_origin_message_id)
                    })
            });
        work_events::push_work_event(
            &self.inner.state,
            router_id,
            work_events::WorkEvent {
                worker_id: worker_id.to_owned(),
                submission_id,
                contract_revision,
                origin_message_id,
                result_key: None,
                kind: work_events::WorkEventKind::Completed,
                observed_at_ms: now_ms(),
            },
        );
        work_events::schedule_router_inbox_flush(&self.inner, router_id);
    }

    /// Return the active session's workspace, or the context for the next
    /// session when no session is active.
    #[must_use]
    pub fn active_workspace(&self) -> Option<AgentWorkspace> {
        let active = lock(&self.inner.state.active).clone();
        if let Some(id) = active {
            return lock(&self.inner.state.live)
                .get(&id)
                .and_then(|session| session.workspace.clone());
        }
        lock(&self.inner.state.workspace_for_new_sessions).clone()
    }

    /// Return the external local folder bound to the active session, or the
    /// draft folder configured for the next new session when none is active.
    /// Managed `SessionOrigin::Home` sandboxes always return `None`.
    #[must_use]
    pub fn active_bound_workspace(&self) -> Option<PathBuf> {
        let active = lock(&self.inner.state.active).clone();
        if let Some(id) = active {
            return lock(&self.inner.state.live)
                .get(&id)
                .and_then(LiveSessionState::bound_workspace_root);
        }
        lock(&self.inner.state.workspace_for_new_sessions)
            .as_ref()
            .map(|ws| ws.root.clone())
    }

    /// Return the external local folder explicitly bound to `session_id`, if
    /// any. Managed `SessionOrigin::Home` sandboxes always return `None`.
    #[must_use]
    pub fn session_bound_workspace(&self, session_id: &str) -> Option<PathBuf> {
        lock(&self.inner.state.live)
            .get(session_id)
            .and_then(LiveSessionState::bound_workspace_root)
    }

    /// Return the persisted origin of `session_id` (`Home`, `Project`, or
    /// `Unknown`) so handoff paths can fail closed when a `Project` session
    /// lacks a bound workspace directory.
    #[must_use]
    pub fn session_origin(&self, session_id: &str) -> Option<SessionOrigin> {
        lock(&self.inner.state.live)
            .get(session_id)
            .map(|session| session.origin.clone())
    }

    pub fn has_messages(&self) -> bool {
        let active = lock(&self.inner.state.active).clone();
        active.is_some_and(|id| {
            lock(&self.inner.state.live)
                .get(&id)
                .is_some_and(|session| !session.projection.lines.is_empty())
        })
    }

    pub fn lines(&self) -> Vec<ChatLine> {
        self.chat_history().rows
    }

    pub fn chat_history(&self) -> ChatHistory {
        let Some(active_id) = lock(&self.inner.state.active).clone() else {
            return ChatHistory::default();
        };
        let Some((mut rows, streaming, status, role)) =
            lock(&self.inner.state.live).get(&active_id).map(|session| {
                (
                    session.projection.visible_lines(),
                    session.projection.streaming_row(),
                    session.status.clone(),
                    session.role,
                )
            })
        else {
            return ChatHistory::default();
        };
        if role == SessionRole::Router {
            let stream_snapshot =
                streaming.and_then(|idx| rows.get(idx).cloned());
            let mut projected_result_rows =
                self.append_projected_question_results(&active_id, &mut rows);
            self.append_projected_child_cards(
                &active_id,
                &mut rows,
                &mut projected_result_rows,
            );
            let shifted_streaming = match (streaming, stream_snapshot.as_ref())
            {
                (Some(idx), Some(target)) => {
                    let floor = idx.min(rows.len());
                    rows[floor..]
                        .iter()
                        .rposition(|line| line == target)
                        .map(|rel| floor + rel)
                        .or(Some(idx))
                }
                _ => streaming,
            };
            let active_end = rows.len();
            self.append_pending_router_followups(&active_id, &mut rows);
            let pending_user_rows = rows.len() - active_end;
            let (roles, question_statuses) =
                self.classify_history_projection(&HistoryClassifyInput {
                    session_id: &active_id,
                    role,
                    rows: &rows,
                    streaming: shifted_streaming,
                    status: &status,
                    pending_user_rows,
                    projected_result_rows: &projected_result_rows,
                });
            return ChatHistory {
                pending_user_rows,
                rows,
                roles,
                question_statuses,
                streaming: shifted_streaming,
                status,
            };
        }
        let empty_results = BTreeSet::new();
        let (roles, question_statuses) =
            self.classify_history_projection(&HistoryClassifyInput {
                session_id: &active_id,
                role,
                rows: &rows,
                streaming,
                status: &status,
                pending_user_rows: 0,
                projected_result_rows: &empty_results,
            });
        ChatHistory {
            rows,
            roles,
            question_statuses,
            streaming,
            status,
            pending_user_rows: 0,
        }
    }

    /// Deterministically project host-saved per-question Worker conclusions
    /// under their originating Router user prompt (strictly before any later prompt),
    /// returning the final row indices in `rows` that belong to committed results.
    fn append_projected_question_results(
        &self,
        router_id: &str,
        rows: &mut Vec<ChatLine>,
    ) -> BTreeSet<usize> {
        let Some(engine) = lock(&self.inner.engine).clone() else {
            return BTreeSet::new();
        };
        engine
            .with_session(router_id, |router_rec| {
                append_projected_question_results_for_record(router_rec, rows)
            })
            .unwrap_or_default()
    }

    /// Deterministically project owned child Workers' `Verification` (tagged
    /// with `source_session_id`) and `Artifact` cards onto a parent Router
    /// timeline, deduplicated by report/artifact identity so refresh and
    /// restart render each card strictly once.
    fn append_projected_child_cards(
        &self,
        router_id: &str,
        rows: &mut Vec<ChatLine>,
        tracked_result_rows: &mut BTreeSet<usize>,
    ) {
        let Some(engine) = lock(&self.inner.engine).clone() else {
            return;
        };
        let child_ids = engine.child_session_ids(router_id);
        let router_record = engine.session(router_id);
        let has_qr_artifacts = router_record.as_ref().is_some_and(|rec| {
            rec.question_results.iter().any(|qr| {
                !qr.is_error
                    && !qr.legacy_fallback
                    && qr.delivered_to_chat
                    && !qr.artifact_ids.is_empty()
            })
        });
        if child_ids.is_empty() && !has_qr_artifacts {
            return;
        }

        #[derive(Clone, Copy)]
        enum CardSlot {
            Row(usize),
            Turn(usize, usize),
            Tail(usize),
        }

        let mut seen_artifacts: BTreeSet<String> = rows
            .iter()
            .filter_map(|line| match line {
                ChatLine::Artifact { artifact_id } => Some(artifact_id.clone()),
                _ => None,
            })
            .collect();
        let mut seen_reports: HashMap<String, CardSlot> = HashMap::new();
        for (idx, line) in rows.iter().enumerate() {
            if let ChatLine::Verification {
                report_id,
                artifact_path,
                ..
            } = line
            {
                let key = verification_dedup_key(report_id, artifact_path);
                seen_reports.insert(key, CardSlot::Row(idx));
            }
        }

        let live = lock(&self.inner.state.live);
        let user_positions: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter_map(|(idx, line)| {
                matches!(line, ChatLine::User { .. }).then_some(idx)
            })
            .collect();
        let work_turns =
            Self::collect_work_dispatch_turns(rows, &user_positions);
        let origin_index = router_record
            .as_ref()
            .map(attention::build_origin_turn_index);
        let resolve_card_turn = |work_id: &str, receipt_id: Option<&str>| {
            if let Some(turn) = work_turns.resolve(work_id, receipt_id) {
                return Some(turn);
            }
            if let Some(receipt) = receipt_id
                && let Some(record) = router_record.as_ref()
                && let Some(origin) = record
                    .dispatch_requests
                    .values()
                    .find(|request| {
                        request.worker_id == work_id
                            && request.receipt_id == receipt
                    })
                    .and_then(|request| request.origin_message_id.as_deref())
            {
                return origin_index
                    .as_ref()?
                    .origin_to_turn
                    .get(origin)
                    .copied();
            }
            None
        };
        let mut turn_inserts: Vec<Vec<(ChatLine, bool)>> =
            vec![Vec::new(); user_positions.len()];
        let mut tail_inserts: Vec<(ChatLine, bool)> = Vec::new();
        let push_to_slot = |target_turn: Option<usize>,
                            card: ChatLine,
                            turn_inserts: &mut [Vec<(ChatLine, bool)>],
                            tail_inserts: &mut Vec<(ChatLine, bool)>|
         -> CardSlot {
            if let Some(turn) = target_turn {
                let pos = turn_inserts[turn].len();
                turn_inserts[turn].push((card, false));
                CardSlot::Turn(turn, pos)
            } else {
                let pos = tail_inserts.len();
                tail_inserts.push((card, false));
                CardSlot::Tail(pos)
            }
        };
        for child_id in &child_ids {
            let Some(child_live) = live.get(child_id) else {
                continue;
            };
            for line in &child_live.projection.lines {
                match line {
                    ChatLine::Verification {
                        report_id,
                        artifact_path,
                        artifact_hash,
                        ok,
                        issues,
                        semantic_hint,
                        override_used,
                        provenance_warnings,
                        ..
                    } => {
                        let key =
                            verification_dedup_key(report_id, artifact_path);
                        let receipt_id = child_live
                            .card_receipts
                            .get(&verification_receipt_key(
                                report_id,
                                artifact_path,
                            ))
                            .map(String::as_str);
                        let Some(target_turn) =
                            resolve_card_turn(child_id, receipt_id)
                                .filter(|&turn| turn < user_positions.len())
                        else {
                            continue;
                        };
                        let card = ChatLine::Verification {
                            report_id: report_id.clone(),
                            artifact_path: artifact_path.clone(),
                            artifact_hash: artifact_hash.clone(),
                            ok: *ok,
                            issues: issues.clone(),
                            semantic_hint: semantic_hint.clone(),
                            override_used: *override_used,
                            provenance_warnings: provenance_warnings.clone(),
                            source_session_id: Some(child_id.clone()),
                        };
                        match seen_reports.get(&key).copied() {
                            Some(CardSlot::Row(idx)) => rows[idx] = card,
                            Some(CardSlot::Turn(t, p)) => {
                                turn_inserts[t][p] = (card, false);
                            }
                            Some(CardSlot::Tail(p)) => {
                                tail_inserts[p] = (card, false);
                            }
                            None => {
                                let slot = push_to_slot(
                                    Some(target_turn),
                                    card,
                                    &mut turn_inserts,
                                    &mut tail_inserts,
                                );
                                seen_reports.insert(key, slot);
                            }
                        }
                    }
                    ChatLine::Artifact { artifact_id } => {
                        let receipt_id = child_live
                            .card_receipts
                            .get(&artifact_receipt_key(artifact_id))
                            .map(String::as_str);
                        let Some(target_turn) =
                            resolve_card_turn(child_id, receipt_id)
                                .filter(|&turn| turn < user_positions.len())
                        else {
                            continue;
                        };
                        if !seen_artifacts.insert(artifact_id.clone()) {
                            continue;
                        }
                        push_to_slot(
                            Some(target_turn),
                            ChatLine::Artifact {
                                artifact_id: artifact_id.clone(),
                            },
                            &mut turn_inserts,
                            &mut tail_inserts,
                        );
                    }
                    _ => {}
                }
            }
        }
        if let Some(router_rec) = router_record
            && let Some(store) = self.inner.state.artifact_store.get()
        {
            let origin_index = attention::build_origin_turn_index(&router_rec);
            for qr in &router_rec.question_results {
                if qr.is_error || qr.legacy_fallback || !qr.delivered_to_chat {
                    continue;
                }
                let is_paste = qr.result_key.starts_with("paste:");
                let target_turn = if is_paste && qr.origin_message_id.is_none()
                {
                    None
                } else {
                    let Some(turn) = qr
                        .origin_message_id
                        .as_deref()
                        .and_then(|o| {
                            origin_index.origin_to_turn.get(o).copied()
                        })
                        .filter(|&t| t < user_positions.len())
                    else {
                        continue;
                    };
                    Some(turn)
                };
                for aid in &qr.artifact_ids {
                    let already_here = if is_paste {
                        match target_turn {
                            Some(t) => {
                                let seg_start = user_positions[t];
                                let seg_end = user_positions
                                    .get(t + 1)
                                    .copied()
                                    .unwrap_or(rows.len());
                                rows[seg_start..seg_end].iter().any(|l| {
                                    matches!(l, ChatLine::Artifact { artifact_id } if artifact_id == aid)
                                }) || turn_inserts[t].iter().any(|(l, _)| {
                                    matches!(l, ChatLine::Artifact { artifact_id } if artifact_id == aid)
                                })
                            }
                            None => tail_inserts.iter().any(|(l, _)| {
                                matches!(l, ChatLine::Artifact { artifact_id } if artifact_id == aid)
                            }),
                        }
                    } else {
                        seen_artifacts.contains(aid)
                    };
                    if !already_here
                        && store.get(aid).ok().flatten().is_some_and(|item| {
                            item.available
                                && !item.corrupt
                                && matches!(
                                    item.manifest.publication_state,
                                    crate::artifact_store::PublicationState::Committed
                                )
                                && !item.manifest.superseded
                                && item.preference.trashed_at_ms.is_none()
                        })
                    {
                        seen_artifacts.insert(aid.clone());
                        push_to_slot(
                            target_turn,
                            ChatLine::Artifact {
                                artifact_id: aid.clone(),
                            },
                            &mut turn_inserts,
                            &mut tail_inserts,
                        );
                    }
                }
            }
        }
        drop(live);
        splice_turn_inserts(
            rows,
            &user_positions,
            turn_inserts,
            tail_inserts,
            tracked_result_rows,
        );
    }

    fn classify_history_projection(
        &self,
        input: &HistoryClassifyInput<'_>,
    ) -> (Vec<ChatLineRole>, Vec<QuestionTurnStatus>) {
        let mut roles = Vec::with_capacity(input.rows.len());
        let mut statuses = Vec::new();
        let user_positions: Vec<usize> = input
            .rows
            .iter()
            .enumerate()
            .filter_map(|(idx, line)| {
                matches!(line, ChatLine::User { .. }).then_some(idx)
            })
            .collect();
        let prefix_end =
            user_positions.first().copied().unwrap_or(input.rows.len());
        for line in &input.rows[..prefix_end] {
            roles.push(default_non_turn_role(line));
        }
        if user_positions.is_empty() {
            return (roles, statuses);
        }

        let active_turn_end =
            input.rows.len().saturating_sub(input.pending_user_rows);
        let engine = lock(&self.inner.engine).clone();
        let session_rec =
            engine.as_ref().and_then(|e| e.session(input.session_id));
        let origin_index =
            session_rec.as_ref().map(attention::build_origin_turn_index);
        let child_ids = if input.role == SessionRole::Router {
            engine.as_ref().map_or_else(Vec::new, |e| {
                e.child_session_ids(input.session_id)
            })
        } else {
            Vec::new()
        };
        let child_works = if child_ids.is_empty() {
            Vec::new()
        } else {
            self.child_works(input.session_id)
        };
        let work_turns =
            Self::collect_work_dispatch_turns(input.rows, &user_positions);

        // Map each child Worker deterministically to its originating user turn.
        let mut works_by_turn: HashMap<usize, Vec<&ChildWorkSummary>> =
            HashMap::new();
        if !child_works.is_empty()
            && let Some(rec) = session_rec.as_ref()
            && let Some(oi) = origin_index.as_ref()
        {
            for work in &child_works {
                let child_rec =
                    engine.as_ref().and_then(|e| e.session(&work.work_id));
                let origin_opt = rec
                    .dispatch_requests
                    .values()
                    .find(|d| d.worker_id == work.work_id)
                    .and_then(|d| d.origin_message_id.clone())
                    .or_else(|| {
                        child_rec
                            .as_ref()
                            .and_then(attention::default_origin_message_id)
                    });
                let turn_opt = match origin_opt.as_deref() {
                    Some(origin) => oi.origin_to_turn.get(origin).copied(),
                    None if child_rec.as_ref().is_some_and(|child| {
                        child.active_task_version.is_none()
                            && child.revision_ledger.is_empty()
                    }) =>
                    {
                        work_turns.latest_by_work.get(&work.work_id).copied()
                    }
                    None => None,
                };
                if let Some(t) = turn_opt
                    && t < user_positions.len()
                {
                    works_by_turn.entry(t).or_default().push(work);
                }
            }
        }

        // Map Router-owned and Worker-owned PendingCards to their originating user turn.
        let mut cards_by_turn: HashMap<usize, Vec<(String, String)>> =
            HashMap::new();
        if let Some(rec) = session_rec.as_ref() {
            for card in &rec.pending_cards {
                let cid = card.card_id().to_owned();
                let turn_opt = rec.card_origins.get(&cid).and_then(|o| {
                    origin_index.as_ref()?.origin_to_turn.get(o).copied()
                });
                if let Some(t) = turn_opt {
                    cards_by_turn.entry(t).or_default().push((
                        cid,
                        attention::pending_card_summary_title(card),
                    ));
                }
            }
            for (t, works) in &works_by_turn {
                for w in works {
                    for card in &w.pending_cards {
                        let cid = card.card_id().to_owned();
                        let t_resolved = if let Some(origin) =
                            rec.card_origins.get(&cid)
                        {
                            let Some(turn) =
                                origin_index.as_ref().and_then(|index| {
                                    index.origin_to_turn.get(origin).copied()
                                })
                            else {
                                continue;
                            };
                            turn
                        } else {
                            *t
                        };
                        cards_by_turn.entry(t_resolved).or_default().push((
                            cid,
                            attention::pending_card_summary_title(card),
                        ));
                    }
                }
            }
        }

        // Map committed QuestionResultRecords to their originating turn.
        let mut results_by_turn: HashMap<
            usize,
            Vec<&flowy_agent_core::QuestionResultRecord>,
        > = HashMap::new();
        if let Some(rec) = session_rec.as_ref() {
            let active_user_turns = user_positions
                .iter()
                .filter(|&&pos| pos < active_turn_end)
                .count();
            for res in &rec.question_results {
                if res.legacy_fallback || !res.delivered_to_chat {
                    continue;
                }
                let target = res
                    .origin_message_id
                    .as_deref()
                    .and_then(|o| {
                        origin_index.as_ref()?.origin_to_turn.get(o).copied()
                    })
                    .filter(|&t| t < active_user_turns);
                if let Some(t) = target {
                    results_by_turn.entry(t).or_default().push(res);
                }
            }
        }

        let active_user_turns = user_positions
            .iter()
            .filter(|&&pos| pos < active_turn_end)
            .count();
        let legacy_work_event_turns =
            session_rec.as_ref().map_or_default(|rec| {
                observer::persisted_legacy_work_event_projection(
                    engine.as_deref(),
                    rec,
                )
                .turns
            });

        for turn_idx in 0..user_positions.len() {
            let start = user_positions[turn_idx];
            let end = user_positions
                .get(turn_idx + 1)
                .copied()
                .unwrap_or(input.rows.len());
            let is_pending_followup = start >= active_turn_end;
            let is_active_turn = !is_pending_followup
                && (end == active_turn_end)
                && input.status.is_busy();

            let origin_msg_id = origin_index
                .as_ref()
                .and_then(|oi| oi.turn_message_ids.get(turn_idx).cloned())
                .or_else(|| {
                    if !is_pending_followup {
                        return None;
                    }
                    let rec = session_rec.as_ref()?;
                    let unprinted: Vec<
                        &flowy_agent_core::PendingRouterFollowup,
                    > = rec
                        .pending_router_followups
                        .iter()
                        .filter(|item| {
                            !rec.messages.iter().any(|m| {
                                m.role == Role::User
                                    && m.id == item.submission_id
                            })
                        })
                        .collect();
                    let fu_idx = turn_idx.saturating_sub(active_user_turns);
                    unprinted.get(fu_idx).map(|item| item.submission_id.clone())
                });
            let origin_key = origin_msg_id.as_deref().map_or_else(
                || format!("turn:{turn_idx}"),
                |id| format!("msg:{id}"),
            );

            let turn_works = works_by_turn.get(&turn_idx);
            let turn_cards = cards_by_turn.get(&turn_idx);
            let turn_results = results_by_turn.get(&turn_idx);
            let has_dispatch_tool = input.rows[start + 1..end].iter().any(|l| {
                matches!(l, ChatLine::ToolCall { name, .. } if name == "dispatch_work")
            });
            let turn_has_child_work = turn_works.is_some_and(|w| !w.is_empty());
            let turn_has_results = turn_results.is_some_and(|r| !r.is_empty());
            let legacy_router_delivered = turn_results.is_some_and(|r| {
                r.iter().any(|entry| entry.delivered_via_router_message)
            });
            let legacy_empty_results_compat = !turn_has_results
                && legacy_work_event_turns.contains(&turn_idx)
                && turn_works.is_some_and(|works| {
                    !works.is_empty()
                        && works.iter().all(|w| {
                            matches!(
                                w.state,
                                ChildWorkState::Completed
                                    | ChildWorkState::Delivered
                                    | ChildWorkState::Partial
                            )
                        })
                });
            let turn_aborted_or_failed = matches!(
                (start + 1..end)
                    .rev()
                    .find(|idx| !input.projected_result_rows.contains(idx))
                    .map(|idx| &input.rows[idx]),
                Some(ChatLine::Status { text })
                    if matches!(
                        text.as_str(),
                        "chat.status_stopped"
                            | "chat.status_error"
                            | "chat.error_turn_limit_reached"
                            | "chat.result_missing_deliverable"
                    )
            );

            let last_process_or_tool = input.rows[start + 1..end]
                .iter()
                .enumerate()
                .rfind(|(rel, l)| {
                    !input.projected_result_rows.contains(&(start + 1 + *rel))
                        && matches!(
                            l,
                            ChatLine::Reasoning { .. }
                                | ChatLine::Tool { .. }
                                | ChatLine::ToolCall { .. }
                                | ChatLine::ToolResult { .. }
                        )
                })
                .map(|(rel, _)| start + 1 + rel);

            let direct_final_assistant = if is_active_turn
                || turn_aborted_or_failed
                || (has_dispatch_tool
                    && turn_has_child_work
                    && !legacy_router_delivered
                    && !legacy_empty_results_compat)
                || turn_has_results
                    && !legacy_router_delivered
                    && !legacy_empty_results_compat
            {
                None
            } else {
                let floor =
                    last_process_or_tool.map_or(start + 1, |idx| idx + 1);
                (floor..end).rfind(|&idx| {
                    !input.projected_result_rows.contains(&idx)
                        && input.streaming != Some(idx)
                        && matches!(input.rows[idx], ChatLine::Assistant { .. })
                })
            };

            let turn_has_status = (start + 1..end).any(|idx| {
                !input.projected_result_rows.contains(&idx)
                    && matches!(input.rows[idx], ChatLine::Status { .. })
            });
            let turn_recovered = direct_final_assistant.is_some()
                || turn_results
                    .is_some_and(|rs| rs.iter().any(|r| !r.is_error));

            roles.push(ChatLineRole::User);
            for row_ix in start + 1..end {
                let role = if input.projected_result_rows.contains(&row_ix)
                    && !matches!(input.rows[row_ix], ChatLine::Status { .. })
                {
                    ChatLineRole::PublicReply
                } else {
                    match &input.rows[row_ix] {
                        ChatLine::User { .. } => ChatLineRole::User,
                        ChatLine::Reasoning { .. }
                        | ChatLine::Tool { .. }
                        | ChatLine::ToolCall { .. }
                        | ChatLine::ToolResult {
                            is_error: false, ..
                        } => ChatLineRole::Process,
                        ChatLine::ToolResult { is_error: true, .. } => {
                            let has_later_step = (row_ix + 1..end).any(|idx| {
                                !matches!(
                                    input.rows[idx],
                                    ChatLine::ToolResult { is_error: true, .. }
                                )
                            });
                            if input.role == SessionRole::Router
                                || turn_recovered
                                || turn_has_status
                                || !is_active_turn
                                || has_later_step
                            {
                                ChatLineRole::Process
                            } else {
                                ChatLineRole::HostFact
                            }
                        }
                        ChatLine::AutomationResult { .. }
                        | ChatLine::ArtifactText { .. } => {
                            ChatLineRole::PublicReply
                        }
                        ChatLine::Assistant { .. } => {
                            if Some(row_ix) == direct_final_assistant {
                                ChatLineRole::PublicReply
                            } else {
                                ChatLineRole::Process
                            }
                        }
                        ChatLine::Status { .. }
                        | ChatLine::TaskReceipt { .. }
                        | ChatLine::FileChange { .. }
                        | ChatLine::FileChanges { .. }
                        | ChatLine::Artifact { .. }
                        | ChatLine::Verification { .. }
                        | ChatLine::Reminder { .. } => ChatLineRole::HostFact,
                    }
                };
                roles.push(role);
            }

            if let Some(qs) = build_question_turn_status(&QuestionStatusInput {
                origin_key,
                turn_index: turn_idx,
                is_pending_followup,
                is_active_turn,
                works: turn_works.map_or(&[][..], Vec::as_slice),
                cards: turn_cards.map_or(&[][..], Vec::as_slice),
                results: turn_results.map_or(&[][..], Vec::as_slice),
            }) {
                statuses.push(qs);
            }
        }
        (roles, statuses)
    }

    /// Project queued FIFO Router follow-up user messages strictly at the end
    /// of the timeline without prematurely closing or interleaving an active
    /// streaming turn in `live.projection`.
    fn append_pending_router_followups(
        &self,
        router_id: &str,
        rows: &mut Vec<ChatLine>,
    ) {
        let Some(engine) = lock(&self.inner.engine).clone() else {
            return;
        };
        let _ = engine.with_session(router_id, |router_rec| {
            append_pending_router_followups_for_record(router_rec, rows);
        });
    }

    pub fn turn_status(&self) -> TurnStatus {
        let active = lock(&self.inner.state.active).clone();
        active
            .and_then(|id| {
                lock(&self.inner.state.live)
                    .get(&id)
                    .map(|session| session.status.clone())
            })
            .unwrap_or_default()
    }

    /// Map each dispatched/revised `(work_id, receipt_id)` (and latest
    /// `work_id` fallback for legacy untagged cards) to its Router user turn
    /// index in `user_positions`.
    fn collect_work_dispatch_turns(
        rows: &[ChatLine],
        user_positions: &[usize],
    ) -> WorkDispatchTurns {
        let mut work_turns = WorkDispatchTurns::default();
        if user_positions.is_empty() {
            return work_turns;
        }
        let mut current_turn: Option<usize> = None;
        let mut user_cursor = 0_usize;
        let mut pending_tools: VecDeque<&str> = VecDeque::new();
        for (idx, line) in rows.iter().enumerate() {
            while user_cursor < user_positions.len()
                && user_positions[user_cursor] <= idx
            {
                current_turn = Some(user_cursor);
                pending_tools.clear();
                user_cursor += 1;
            }
            match line {
                ChatLine::ToolCall { name, .. } => {
                    pending_tools.push_back(name.as_str());
                }
                ChatLine::ToolResult {
                    text,
                    is_error: false,
                } => {
                    let prev_tool = pending_tools.pop_front();
                    if let Some(turn) = current_turn
                        && let Ok(val) =
                            serde_json::from_str::<serde_json::Value>(text)
                        && let Some(work_id) = val
                            .get("work_id")
                            .and_then(serde_json::Value::as_str)
                        && !work_id.is_empty()
                    {
                        let receipt_id = val
                            .get("receipt_id")
                            .and_then(serde_json::Value::as_str)
                            .map(str::trim)
                            .filter(|rid| !rid.is_empty());
                        if val.get("receipt_id").is_some()
                            || matches!(prev_tool, Some("dispatch_work"))
                        {
                            work_turns
                                .latest_by_work
                                .insert(work_id.to_owned(), turn);
                            if let Some(rid) = receipt_id {
                                work_turns
                                    .by_receipt
                                    .entry(work_id.to_owned())
                                    .or_default()
                                    .entry(rid.to_owned())
                                    .or_insert(turn);
                            }
                        }
                    }
                }
                ChatLine::ToolResult { is_error: true, .. } => {
                    let _ = pending_tools.pop_front();
                }
                _ => {}
            }
        }
        work_turns
    }

    pub fn working_elapsed_secs(&self) -> Option<u64> {
        let active = lock(&self.inner.state.active).clone();
        let started = active.and_then(|id| {
            lock(&self.inner.state.live)
                .get(&id)
                .and_then(|session| session.turn_started_at)
        })?;
        Some(now_ms().saturating_sub(started) / 1000)
    }

    pub fn session_title(&self) -> String {
        let active = lock(&self.inner.state.active).clone();
        active
            .and_then(|id| {
                lock(&self.inner.state.live)
                    .get(&id)
                    .map(|session| session.title.clone())
            })
            .unwrap_or_default()
    }

    /// Create a legacy `Standard` session using the configured draft origin and
    /// workspace.
    ///
    /// Exists solely for legacy `Standard` replay fixtures and single-session
    /// engine unit tests; never callable from production builds.
    #[cfg(any(test, feature = "test-support"))]
    pub fn create_session(&self) -> Result<String, &'static str> {
        let workspace =
            lock(&self.inner.state.workspace_for_new_sessions).clone();
        let origin = lock(&self.inner.state.origin_for_new_sessions).clone();
        self.inner.create_session_inner(origin, workspace, true)
    }

    pub fn select_session(&self, id: &str) -> Result<(), &'static str> {
        let _dispatch = lock(&self.inner.state.dispatch);
        self.select_session_locked(id)
    }

    pub fn select_session_if_active(
        &self,
        id: &str,
        expected: Option<&str>,
    ) -> Result<(), &'static str> {
        let _dispatch = lock(&self.inner.state.dispatch);
        if lock(&self.inner.state.active).as_deref() != expected {
            return Err("notice.agent_busy");
        }
        self.select_session_locked(id)
    }

    fn select_session_locked(&self, id: &str) -> Result<(), &'static str> {
        if self.is_initializing() {
            return Err("library.loading");
        }
        let workspace = lock(&self.inner.state.live)
            .get(id)
            .map(|session| session.workspace.clone())
            .ok_or("notice.agent_failed")?;
        let previous_active = lock(&self.inner.state.active).clone();
        let previous_workspace =
            lock(&self.inner.state.workspace_for_new_sessions).clone();
        *lock(&self.inner.state.active) = Some(id.to_owned());
        *lock(&self.inner.state.workspace_for_new_sessions) = workspace;
        if persist_index(&self.inner.state).is_err() {
            *lock(&self.inner.state.active) = previous_active;
            *lock(&self.inner.state.workspace_for_new_sessions) =
                previous_workspace;
            self.inner.state.report_storage_error();
            return Err("notice.session_storage_failed");
        }
        self.inner.state.push_update(AgentUpdate::Sessions);
        self.inner
            .state
            .push_update(AgentUpdate::Session { id: id.to_owned() });
        self.inner
            .state
            .context_generation
            .fetch_add(1, Ordering::AcqRel);
        Ok(())
    }

    pub fn clear_active(&self) -> Result<(), &'static str> {
        let _dispatch = lock(&self.inner.state.dispatch);
        self.clear_active_locked()
    }

    fn clear_active_locked(&self) -> Result<(), &'static str> {
        if self.is_initializing() {
            return Err("library.loading");
        }
        let previous = lock(&self.inner.state.active).clone();
        *lock(&self.inner.state.active) = None;
        if let Err(error) = persist_index(&self.inner.state) {
            *lock(&self.inner.state.active) = previous;
            self.inner.state.report_storage_error();
            return Err(error);
        }
        self.inner.state.push_update(AgentUpdate::Sessions);
        self.inner
            .state
            .context_generation
            .fetch_add(1, Ordering::AcqRel);
        Ok(())
    }

    pub fn begin_home_conversation_if_active(
        &self,
        expected: Option<&str>,
    ) -> Result<(), &'static str> {
        let _dispatch = lock(&self.inner.state.dispatch);
        if lock(&self.inner.state.active).as_deref() != expected {
            return Err("notice.agent_busy");
        }
        self.clear_active_locked()?;
        *lock(&self.inner.state.workspace_for_new_sessions) = None;
        *lock(&self.inner.state.origin_for_new_sessions) = SessionOrigin::Home;
        Ok(())
    }

    /// Submit a prompt directly to the active legacy `Standard` session.
    ///
    /// Exists solely for legacy `Standard` replay fixtures and single-session
    /// engine unit tests; never callable from production builds.
    #[cfg(any(test, feature = "test-support"))]
    pub fn send(&self, text: &str) -> Result<(), &'static str> {
        let mut bytes = [0_u8; 16];
        getrandom::fill(&mut bytes).map_err(|_| "notice.agent_failed")?;
        self.submit_message(text, Some(u128::from_le_bytes(bytes)), None)
            .map(|_| ())
    }

    /// Return this submission's existing legacy `Standard` session when its
    /// receipt is retried.
    ///
    /// Exists solely for legacy `Standard` replay fixtures and single-session
    /// engine unit tests; never callable from production builds.
    #[cfg(any(test, feature = "test-support"))]
    pub fn submit_chat(
        &self,
        submission: u128,
        text: &str,
    ) -> Result<String, &'static str> {
        self.submit_message(text, Some(submission), None)
    }

    /// Submit the captured UI request to a legacy `Standard` session only while
    /// its original selection is still current. Retried durable submission IDs
    /// keep their original receipt.
    ///
    /// Exists solely for legacy `Standard` replay fixtures and single-session
    /// engine unit tests; never callable from production builds.
    #[cfg(any(test, feature = "test-support"))]
    pub fn submit_chat_if_active(
        &self,
        submission: u128,
        text: &str,
        expected: Option<&str>,
        expected_generation: u64,
    ) -> Result<String, &'static str> {
        self.submit_message(
            text,
            Some(submission),
            Some(SubmissionSelection {
                active: expected,
                generation: expected_generation,
            }),
        )
    }

    /// Host disclosure switch controlling whether `verify_deck` may send
    /// extracted brief + deck text to the configured LLM for L3 semantic hints.
    pub fn set_semantic_verify_enabled(&self, enabled: bool) {
        self.inner
            .state
            .semantic_verify_enabled
            .store(enabled, Ordering::Release);
    }

    #[must_use]
    pub fn semantic_verify_enabled(&self) -> bool {
        self.inner
            .state
            .semantic_verify_enabled
            .load(Ordering::Acquire)
    }

    /// Network master switch for `web_search`. Read on every call, so a
    /// change applies to turns already running.
    pub fn set_web_tools_enabled(&self, enabled: bool) {
        self.inner
            .state
            .web_tools_enabled
            .store(enabled, Ordering::Release);
    }

    #[must_use]
    pub fn web_tools_enabled(&self) -> bool {
        self.inner.state.web_tools_enabled.load(Ordering::Acquire)
    }

    /// Whether the configured provider requires the cloud catalog before running.
    #[must_use]
    pub fn requires_cloud_ready(&self) -> bool {
        lock(&self.inner.config).requires_cloud_ready()
    }

    /// Whether the handle has an actionable model route (or local test echo).
    #[must_use]
    pub fn can_run_turns(&self) -> bool {
        self.inner.can_run_turns()
    }

    /// Whether the active LLM configuration supports multimodal image input.
    #[must_use]
    pub fn active_llm_supports_vision(&self) -> bool {
        lock(&self.inner.config).effective_supports_vision()
    }

    /// Resolve the top-level root conversation ID for `session_id` (returns
    /// parent Router ID for a child `Worker`, or `session_id` itself otherwise).
    #[must_use]
    pub fn root_session_id(&self, session_id: &str) -> String {
        self.inner.root_session_id_for(session_id)
    }

    /// Whether any live session is currently running a turn or reaping a
    /// cancelled turn's child processes.
    ///
    /// Draining the acceptance queue is a level condition over the whole
    /// handle: a receipt must not start while another session is still
    /// running or reaping, even if the user is looking at an idle one.
    #[must_use]
    pub fn has_busy_session(&self) -> bool {
        self.inner.has_busy_session()
    }

    #[cfg(any(test, feature = "test-support"))]
    fn submit_message(
        &self,
        text: &str,
        submission: Option<u128>,
        selection: Option<SubmissionSelection<'_>>,
    ) -> Result<String, &'static str> {
        self.inner
            .submit_message_with_selection(text, submission, selection)
    }
}

impl AgentRuntime {
    pub(super) fn register_tool_provider(
        &self,
        provider: Arc<dyn ToolProvider>,
    ) {
        let id = provider.id().trim().to_owned();
        if id.is_empty() {
            return;
        }
        let cached_router_hint = router::normalize_router_provider_hint(
            provider.router_capability_hint(),
        );
        let registration_id = self
            .next_provider_registration_id
            .fetch_add(1, Ordering::Relaxed);
        let entry = RegisteredProvider {
            registration_id,
            provider,
            cached_router_hint,
        };
        let replaced_reg_id = {
            let mut guard = lock(&self.providers);
            if let Some(existing) = guard
                .iter_mut()
                .find(|item| item.provider.id().trim() == id)
            {
                let old_id = existing.registration_id;
                *existing = entry;
                Some(old_id)
            } else {
                guard.push(entry);
                None
            }
        };
        if let Some(old_id) = replaced_reg_id {
            lock(&self.state.pending_provider_approvals)
                .retain(|_, binding| binding.registration_id != old_id);
        }
    }

    pub(super) fn unregister_tool_provider(&self, provider_id: &str) -> bool {
        let trimmed = provider_id.trim();
        if trimmed.is_empty() {
            return false;
        }
        let mut removed_ids = Vec::new();
        {
            let mut guard = lock(&self.providers);
            guard.retain(|item| {
                if item.provider.id().trim() == trimmed {
                    removed_ids.push(item.registration_id);
                    false
                } else {
                    true
                }
            });
        }
        if removed_ids.is_empty() {
            return false;
        }
        lock(&self.state.pending_provider_approvals).retain(|_, binding| {
            !removed_ids.contains(&binding.registration_id)
        });
        true
    }

    pub(super) fn session_role(&self, id: &str) -> SessionRole {
        let live_role =
            lock(&self.state.live).get(id).map(|session| session.role);
        if let Some(role) = live_role {
            return role;
        }
        let engine = lock(&self.engine).clone();
        engine
            .and_then(|eng| eng.with_session(id, |rec| rec.role))
            .unwrap_or(SessionRole::Standard)
    }

    /// Unified workspace lock access mode for `id`:
    /// - `Router` -> `None` (never acquires a directory lock)
    /// - `Worker(ReadOnly)` -> `Some(WorkspaceAccessMode::Read)`
    /// - `Worker(ReadWrite)` / `Standard` -> `Some(WorkspaceAccessMode::Write)`
    pub(super) fn session_access_mode(
        &self,
        id: &str,
    ) -> Option<WorkspaceAccessMode> {
        let role_and_mode = lock(&self.state.live)
            .get(id)
            .map(|session| (session.role, session.access_mode));
        let (role, mode) = if let Some(pair) = role_and_mode {
            pair
        } else {
            let engine = lock(&self.engine).clone();
            engine
                .and_then(|eng| {
                    eng.with_session(id, |rec| (rec.role, rec.access_mode))
                })
                .unwrap_or((SessionRole::Standard, WorkAccessMode::ReadWrite))
        };
        match role {
            SessionRole::Router => None,
            SessionRole::Worker => Some(match mode {
                WorkAccessMode::ReadOnly => WorkspaceAccessMode::Read,
                WorkAccessMode::ReadWrite => WorkspaceAccessMode::Write,
            }),
            SessionRole::Standard => Some(WorkspaceAccessMode::Write),
        }
    }

    pub(super) fn schedule_pending_router_followups(self: &Arc<Self>) {
        if self.state.shutdown_requested.load(Ordering::Acquire)
            || !self.can_run_turns()
        {
            return;
        }
        let engine = lock(&self.engine).clone();
        let Some(engine) = engine else {
            return;
        };
        let routers: Vec<String> = engine
            .sessions()
            .into_iter()
            .filter(|rec| {
                rec.role == SessionRole::Router
                    && !rec.pending_router_followups.is_empty()
            })
            .map(|rec| rec.id)
            .collect();
        for router_id in routers {
            work_events::schedule_router_inbox_flush(self, &router_id);
        }
    }

    pub(super) fn router_turn_submission_with_fallback(
        &self,
        router_id: &str,
        key_id: &str,
    ) -> RouterTurnSubmissionContext {
        if let Some(cached) =
            self.state.router_turn_submission(router_id, key_id)
        {
            return cached;
        }
        let Some(engine) = lock(&self.engine).clone() else {
            return RouterTurnSubmissionContext::default();
        };
        engine
            .with_session(router_id, |rec| {
                rec.messages
                    .iter()
                    .rev()
                    .find(|msg| {
                        msg.role == Role::User
                            && (msg.id == key_id
                                || msg.dispatch_receipt_id.as_deref()
                                    == Some(key_id))
                    })
                    .and_then(|msg| msg.submission.as_ref())
                    .map(|sub| RouterTurnSubmissionContext {
                        inherited_skills: sub.skills.clone(),
                        context_references: sub.references.clone(),
                        authorized_attachments: sub.attachments.clone(),
                    })
            })
            .flatten()
            .unwrap_or_default()
    }

    pub(super) fn is_initializing(&self) -> bool {
        *lock(&self.state.initializing)
    }

    pub(super) fn skill_catalog(&self) -> Vec<InstalledSkill> {
        lock(&self.skills).clone()
    }

    pub(super) fn tool_providers(&self) -> Vec<RegisteredProvider> {
        lock(&self.providers).clone()
    }

    pub(super) fn can_run_turns(&self) -> bool {
        lock(&self.config).can_run_turns()
    }

    pub(super) fn root_session_id_for(&self, session_id: &str) -> String {
        lock(&self.engine)
            .as_ref()
            .and_then(|engine| engine.session(session_id))
            .map_or_else(
                || session_id.to_owned(),
                |record| record.effective_root_session_id().to_owned(),
            )
    }

    /// If `UiObserver::finished`/`waiting_for_user`/`stop_settled` has already
    /// flipped `live[id].status` out of a busy state, `Engine::finish_after_observer`
    /// is microseconds away from calling `ticket.finish()`. Wait briefly for the
    /// `RunFence` drop so callers polling `session_status` never observe a
    /// spurious `notice.agent_busy` or stale `has_busy_session() == true`.
    pub(super) fn settle_finishing_fence(&self, engine: &Engine, id: &str) {
        if engine.is_active(id)
            && !engine.is_cancelling(id)
            && lock(&self.state.live)
                .get(id)
                .is_some_and(|session| !session.status.is_busy())
        {
            let _ = engine
                .wait_until_idle(id, std::time::Duration::from_millis(50));
        }
    }

    pub(super) fn has_busy_session(&self) -> bool {
        let live_busy = lock(&self.state.live)
            .values()
            .any(|session| session.status.is_busy());
        if live_busy {
            return true;
        }
        let Some(engine) = lock(&self.engine).clone() else {
            return false;
        };
        let active = engine.active_session_ids();
        if active.is_empty() {
            return false;
        }
        for sid in &active {
            self.settle_finishing_fence(&engine, sid);
        }
        !engine.active_session_ids().is_empty()
    }

    pub(super) fn is_session_busy_or_active(&self, id: &str) -> bool {
        if lock(&self.state.live)
            .get(id)
            .is_some_and(|session| session.status.is_busy())
        {
            return true;
        }
        let Some(engine) = lock(&self.engine).clone() else {
            return false;
        };
        self.settle_finishing_fence(&engine, id);
        engine.is_active(id)
    }

    pub(super) fn is_session_waiting_for_user(&self, id: &str) -> bool {
        if lock(&self.state.live).get(id).is_some_and(|session| {
            matches!(session.status, TurnStatus::WaitingForUser)
        }) {
            return true;
        }
        let engine = lock(&self.engine).clone();
        engine.as_ref().is_some_and(|engine| {
            engine
                .with_session(id, |rec| {
                    rec.status == TurnState::WaitingForUser
                        || !rec.pending_cards.is_empty()
                })
                .unwrap_or(false)
        })
    }

    /// Legacy Standard and Worker sessions pause the entire session while
    /// waiting on a card; Router sessions scope pending cards per request so
    /// independent prompts and announcements continue uninterrupted.
    pub(super) fn is_blocking_waiting_for_user(&self, id: &str) -> bool {
        if self.session_role(id) == SessionRole::Router {
            return false;
        }
        self.is_session_waiting_for_user(id)
    }

    /// Count of distinct non-Router work sessions currently executing or holding
    /// an unsettled acceptance claim (combining foreground direct Standard
    /// turns, active queue claims, and still-reaping engine turns, while
    /// excluding lightweight `SessionRole::Router` turns across all 3 sources).
    pub(super) fn in_flight_work_count(&self) -> usize {
        let sessions: BTreeSet<String> = {
            let live = lock(&self.state.live);
            let mut ids: BTreeSet<String> = live
                .iter()
                .filter(|(_, session)| {
                    session.status.is_busy()
                        && session.role != SessionRole::Router
                })
                .map(|(id, _)| id.clone())
                .collect();
            for claim in lock(&self.state.active_claims).values() {
                if live
                    .get(&claim.session_id)
                    .is_none_or(|s| s.role != SessionRole::Router)
                {
                    ids.insert(claim.session_id.clone());
                }
            }
            drop(live);
            ids
        };
        let mut total = sessions.len();
        let engine = lock(&self.engine).clone();
        if let Some(engine) = engine {
            for sid in engine.active_session_ids() {
                if !sessions.contains(&sid)
                    && self.session_role(&sid) != SessionRole::Router
                {
                    self.settle_finishing_fence(&engine, &sid);
                    if engine.is_active(&sid) {
                        total += 1;
                    }
                }
            }
        }
        total
    }

    /// Mirror [`Self::settle_finishing_fence`] for `workspace_locks`: if every
    /// conflicting holder on `cwd` has already left busy/active state (its turn
    /// ended and the monitor task is microseconds away from releasing its
    /// `WorkspaceLease`), wait briefly so immediate back-to-back submits or
    /// `ResolveCard` calls never observe a spurious `notice.agent_busy`.
    fn settle_finishing_workspace_lease(
        &self,
        engine: &Engine,
        cwd: &Path,
        mode: WorkspaceAccessMode,
    ) {
        let deadline =
            std::time::Instant::now() + std::time::Duration::from_millis(150);
        loop {
            let holders =
                self.state.workspace_locks.conflicting_holders(cwd, mode);
            if holders.is_empty() {
                return;
            }
            let all_finishing = {
                let live = lock(&self.state.live);
                let ok = holders.iter().all(|sid| {
                    !live.get(sid).is_some_and(|s| s.status.is_busy())
                        && !engine.is_cancelling(sid)
                });
                drop(live);
                ok
            };
            if !all_finishing {
                return;
            }
            for sid in &holders {
                self.settle_finishing_fence(engine, sid);
                if engine.is_active(sid) {
                    return;
                }
            }
            let remaining =
                deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return;
            }
            if self.state.workspace_locks.wait_for_release_step(
                cwd,
                mode,
                remaining.min(std::time::Duration::from_millis(25)),
            ) {
                return;
            }
        }
    }

    /// Resolve the working directory for `session_id` without mutating the
    /// filesystem, matching the exact resolution in `submit_message_targeted_locked`.
    pub(super) fn session_workspace_path(&self, id: &str) -> Option<PathBuf> {
        let engine = lock(&self.engine).clone();
        if let Some(root) = engine
            .as_ref()
            .and_then(|eng| {
                eng.with_session(id, |rec| {
                    rec.workspace.as_ref().map(|ws| ws.root.clone())
                })
            })
            .flatten()
        {
            return Some(root);
        }
        lock(&self.state.live).get(id).map(|session| {
            session
                .session_workspace
                .as_ref()
                .map(|ws| ws.root.clone())
                .or_else(|| {
                    session.workspace.as_ref().map(|ws| ws.root.clone())
                })
                .unwrap_or_else(|| self.state.root.join("sessions").join("cwd"))
        })
    }

    /// Create a new durable Home session in the background without ever
    /// mutating the UI's active selection or `context_generation`.
    pub(super) fn create_background_session_with_role(
        &self,
        origin: SessionOrigin,
        mut workspace: Option<AgentWorkspace>,
        role: SessionRole,
    ) -> Result<String, &'static str> {
        self.create_session_with_role_inner(
            origin,
            &mut workspace,
            false,
            role,
            None,
            WorkAccessMode::ReadWrite,
        )
    }

    fn create_session_inner(
        &self,
        origin: SessionOrigin,
        mut workspace: Option<AgentWorkspace>,
        make_active: bool,
    ) -> Result<String, &'static str> {
        self.create_session_with_role_inner(
            origin,
            &mut workspace,
            make_active,
            SessionRole::Standard,
            None,
            WorkAccessMode::ReadWrite,
        )
    }

    fn create_session_with_role_inner(
        &self,
        origin: SessionOrigin,
        workspace: &mut Option<AgentWorkspace>,
        make_active: bool,
        role: SessionRole,
        root_session_id: Option<String>,
        access_mode: WorkAccessMode,
    ) -> Result<String, &'static str> {
        if self.is_initializing() {
            return Err("library.loading");
        }
        if *lock(&self.state.load_failed) {
            return Err("notice.session_storage_failed");
        }
        let id = format!("s-{}", next_stamp());
        let now = now_ms();
        let session_workspace = match &origin {
            SessionOrigin::Home => {
                let root = self
                    .state
                    .root
                    .join("sessions")
                    .join("workspaces")
                    .join(&id);
                std::fs::create_dir_all(&root).map_err(|error| {
                    log_storage_io_error(
                        "create session workspace",
                        &root,
                        &error,
                    );
                    "notice.session_storage_failed"
                })?;
                Some(SessionWorkspace { root })
            }
            SessionOrigin::Project { .. } => {
                let ws =
                    workspace.as_mut().ok_or("project.folder_unavailable")?;
                let safe = validate_bound_workspace_dir(&ws.root)?;
                ws.root.clone_from(&safe);
                Some(SessionWorkspace { root: safe })
            }
            SessionOrigin::Unknown => {
                if let Some(ws) = workspace.as_mut() {
                    ws.root = validate_bound_workspace_dir(&ws.root)?;
                }
                None
            }
        };
        let engine = lock(&self.engine).clone().ok_or("notice.agent_failed")?;
        engine
            .create_session_with_role(
                id.clone(),
                now,
                origin.clone(),
                session_workspace.clone(),
                role,
                root_session_id.clone(),
                access_mode,
            )
            .map_err(|_| "notice.session_storage_failed")?;
        lock(&self.state.live).insert(
            id.clone(),
            LiveSessionState {
                projection: ChatProjection::new(),
                title: String::new(),
                titled: false,
                pinned: false,
                archived: false,
                auto_title_pending: false,
                auto_title_in_flight: false,
                auto_title_attempts: 0,
                title_signal: CancelToken::new(),
                status: TurnStatus::Idle,
                updated_at: now,
                turn_started_at: None,
                workspace: workspace.clone(),
                origin,
                session_workspace,
                heartbeat: None,
                role,
                root_session_id,
                access_mode,
                active_turn_is_internal: false,
                active_turn_prev_status: None,
                card_receipts: BTreeMap::new(),
                active_dispatch_receipt_id: None,
            },
        );
        if make_active {
            *lock(&self.state.active) = Some(id.clone());
            self.state.context_generation.fetch_add(1, Ordering::AcqRel);
        }
        if persist_index(&self.state).is_err() {
            self.state.report_storage_error();
        }
        self.state.push_update(AgentUpdate::Sessions);
        Ok(id)
    }

    /// Validate a session's bound workspace across both engine `SessionRecord`
    /// and in-memory `LiveSessionState` state (covering restored `Project` sessions,
    /// `SessionOrigin::Unknown` sessions carrying an explicit `bound_root`, and
    /// `hydrate_engine`-rebuilt sessions).
    fn validate_session_workspace_by_record(
        &self,
        session_id: &str,
        record: &SessionRecord,
    ) -> Result<(), &'static str> {
        let (live_origin, bound_root) = lock(&self.state.live)
            .get(session_id)
            .map(|session| {
                (session.origin.clone(), session.bound_workspace_root())
            })
            .unzip();
        validate_session_bound_workspace(
            record,
            live_origin.as_ref(),
            bound_root.flatten().as_deref(),
        )
    }
}

/// Validate a session's bound external workspace directory immediately before
/// dispatch, staging, or revision.
///
/// - Any `Project` session (in either `record.origin` or `live_origin`) MUST
///   have an existing, safe, readable local directory; missing workspace fails
///   closed with `"project.folder_unavailable"`.
/// - Any `SessionOrigin::Unknown` session carrying an explicit `record.workspace`
///   or `bound_root` is validated identically (no origin-based bypass).
/// - Managed `SessionOrigin::Home` sandboxes stay allowed unless an external
///   `bound_root` is unexpectedly attached.
fn validate_session_bound_workspace(
    record: &SessionRecord,
    live_origin: Option<&SessionOrigin>,
    bound_root: Option<&std::path::Path>,
) -> Result<(), &'static str> {
    let is_project = matches!(record.origin, SessionOrigin::Project { .. })
        || live_origin
            .is_some_and(|o| matches!(o, SessionOrigin::Project { .. }));
    let is_home = matches!(record.origin, SessionOrigin::Home) && !is_project;
    let external_root = if is_home {
        bound_root
    } else {
        record
            .workspace
            .as_ref()
            .map(|ws| ws.root.as_path())
            .or(bound_root)
    };
    if let Some(root) = external_root {
        validate_bound_workspace_dir(root)?;
    } else if is_project {
        return Err("project.folder_unavailable");
    }
    Ok(())
}

/// Validate that a bound external workspace directory resolves to a safe,
/// readable local directory using the authoritative `local_path` semantics
/// shared with `flowy-studio` (allowing Windows `OneDrive` cloud placeholders
/// and bounded safe local ancestor junctions while strictly rejecting leaf
/// symlinks/junctions, UNC/SMB shares, device namespaces, reserved Windows
/// device names, and relative/drive-relative paths).
fn validate_bound_workspace_dir(
    root: &std::path::Path,
) -> Result<PathBuf, &'static str> {
    let safe = crate::resolve_safe_local_dir(root)
        .ok_or("project.folder_unavailable")?;
    std::fs::read_dir(&safe).map_err(|_| "project.folder_unavailable")?;
    Ok(safe)
}

fn splice_turn_inserts(
    rows: &mut Vec<ChatLine>,
    user_positions: &[usize],
    mut turn_inserts: Vec<Vec<(ChatLine, bool)>>,
    tail_inserts: Vec<(ChatLine, bool)>,
    tracked_rows: &mut BTreeSet<usize>,
) {
    let prev_tracked = std::mem::take(tracked_rows);
    if turn_inserts.iter().any(|bucket| !bucket.is_empty()) {
        let extra: usize = turn_inserts.iter().map(Vec::len).sum::<usize>()
            + tail_inserts.len();
        let existing = std::mem::take(rows);
        let mut out = Vec::with_capacity(existing.len() + extra);
        let mut iter = existing.into_iter().enumerate();
        let mut emitted = 0_usize;
        for (turn_idx, bucket) in turn_inserts
            .iter_mut()
            .enumerate()
            .take(user_positions.len())
        {
            let end = user_positions
                .get(turn_idx + 1)
                .copied()
                .unwrap_or(usize::MAX);
            while emitted < end {
                let Some((old_ix, row)) = iter.next() else {
                    break;
                };
                if prev_tracked.contains(&old_ix) {
                    tracked_rows.insert(out.len());
                }
                out.push(row);
                emitted += 1;
            }
            for (row, is_tracked) in bucket.drain(..) {
                if is_tracked {
                    tracked_rows.insert(out.len());
                }
                out.push(row);
            }
        }
        for (old_ix, row) in iter {
            if prev_tracked.contains(&old_ix) {
                tracked_rows.insert(out.len());
            }
            out.push(row);
        }
        for (row, is_tracked) in tail_inserts {
            if is_tracked {
                tracked_rows.insert(out.len());
            }
            out.push(row);
        }
        *rows = out;
    } else {
        *tracked_rows = prev_tracked;
        for (row, is_tracked) in tail_inserts {
            if is_tracked {
                tracked_rows.insert(rows.len());
            }
            rows.push(row);
        }
    }
}

struct HistoryClassifyInput<'a> {
    session_id: &'a str,
    role: SessionRole,
    rows: &'a [ChatLine],
    streaming: Option<usize>,
    status: &'a TurnStatus,
    pending_user_rows: usize,
    projected_result_rows: &'a BTreeSet<usize>,
}

struct QuestionStatusInput<'a> {
    origin_key: String,
    turn_index: usize,
    is_pending_followup: bool,
    is_active_turn: bool,
    works: &'a [&'a ChildWorkSummary],
    cards: &'a [(String, String)],
    results: &'a [&'a flowy_agent_core::QuestionResultRecord],
}

const fn default_non_turn_role(line: &ChatLine) -> ChatLineRole {
    match line {
        ChatLine::User { .. } => ChatLineRole::User,
        ChatLine::Reasoning { .. }
        | ChatLine::Tool { .. }
        | ChatLine::ToolCall { .. }
        | ChatLine::ToolResult {
            is_error: false, ..
        } => ChatLineRole::Process,
        ChatLine::Assistant { .. }
        | ChatLine::AutomationResult { .. }
        | ChatLine::ArtifactText { .. } => ChatLineRole::PublicReply,
        ChatLine::Status { .. }
        | ChatLine::TaskReceipt { .. }
        | ChatLine::FileChange { .. }
        | ChatLine::FileChanges { .. }
        | ChatLine::Artifact { .. }
        | ChatLine::Verification { .. }
        | ChatLine::Reminder { .. }
        | ChatLine::ToolResult { is_error: true, .. } => ChatLineRole::HostFact,
    }
}

fn build_question_turn_status(
    input: &QuestionStatusInput<'_>,
) -> Option<QuestionTurnStatus> {
    if input.is_pending_followup {
        return Some(QuestionTurnStatus {
            origin_key: input.origin_key.clone(),
            turn_index: input.turn_index,
            phase: QuestionTurnPhase::Queued,
            goal: None,
            stage_hint: None,
            work_id: None,
            card_id: None,
        });
    }
    if !input.works.is_empty() || !input.cards.is_empty() {
        let waiting = !input.cards.is_empty()
            || input
                .works
                .iter()
                .any(|w| w.state == ChildWorkState::AwaitingApproval);
        let running = input.works.iter().find(|w| {
            matches!(
                w.state,
                ChildWorkState::Running
                    | ChildWorkState::Stopping
                    | ChildWorkState::Verifying
            )
        });
        let phase = if waiting {
            QuestionTurnPhase::WaitingForUser
        } else if running.is_some() {
            QuestionTurnPhase::Running
        } else if input
            .works
            .iter()
            .any(|w| w.state == ChildWorkState::Retrying)
        {
            QuestionTurnPhase::Retrying
        } else if input
            .works
            .iter()
            .any(|w| w.state == ChildWorkState::Queued)
        {
            QuestionTurnPhase::Queued
        } else if input
            .works
            .iter()
            .any(|w| w.state == ChildWorkState::NeedsVerification)
        {
            QuestionTurnPhase::NeedsVerification
        } else if input
            .works
            .iter()
            .any(|w| w.state == ChildWorkState::Failed)
        {
            QuestionTurnPhase::Failed
        } else if input
            .works
            .iter()
            .any(|w| w.state == ChildWorkState::Stopped)
        {
            QuestionTurnPhase::Stopped
        } else {
            QuestionTurnPhase::Completed
        };
        let primary = running.copied().or_else(|| input.works.first().copied());
        let goal = primary
            .and_then(|w| {
                let clean =
                    work_events::sanitize_user_facing_text(w.title.trim());
                let trimmed = clean.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            })
            .or_else(|| {
                input.cards.first().and_then(|(_, label)| {
                    let clean =
                        work_events::sanitize_user_facing_text(label.trim());
                    let trimmed = clean.trim();
                    (!trimmed.is_empty()).then(|| trimmed.to_owned())
                })
            });
        let stage_hint = if phase == QuestionTurnPhase::Running {
            primary.and_then(|w| w.heartbeat.as_ref()).and_then(|hb| {
                let clean = work_events::sanitize_user_facing_text(
                    hb.current_action.trim(),
                );
                let trimmed = clean.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            })
        } else {
            None
        };
        return Some(QuestionTurnStatus {
            origin_key: input.origin_key.clone(),
            turn_index: input.turn_index,
            phase,
            goal,
            stage_hint,
            work_id: primary.map(|w| w.work_id.clone()),
            card_id: input.cards.first().map(|(cid, _)| cid.clone()),
        });
    }
    if input.is_active_turn {
        return Some(QuestionTurnStatus {
            origin_key: input.origin_key.clone(),
            turn_index: input.turn_index,
            phase: QuestionTurnPhase::Processing,
            goal: None,
            stage_hint: None,
            work_id: None,
            card_id: None,
        });
    }
    if input.results.iter().any(|r| r.is_error) {
        return Some(QuestionTurnStatus {
            origin_key: input.origin_key.clone(),
            turn_index: input.turn_index,
            phase: QuestionTurnPhase::Failed,
            goal: None,
            stage_hint: None,
            work_id: None,
            card_id: None,
        });
    }
    None
}

#[derive(Debug, Default)]
struct WorkDispatchTurns {
    /// `work_id -> (receipt_id -> router_user_turn_index)` (first turn owning a receipt wins).
    by_receipt: HashMap<String, HashMap<String, usize>>,
    /// `work_id -> latest_router_user_turn_index` fallback for legacy untagged cards.
    latest_by_work: HashMap<String, usize>,
}

impl WorkDispatchTurns {
    fn resolve(
        &self,
        work_id: &str,
        receipt_id: Option<&str>,
    ) -> Option<usize> {
        if let Some(receipt_id) =
            receipt_id.map(str::trim).filter(|rid| !rid.is_empty())
        {
            self.by_receipt.get(work_id)?.get(receipt_id).copied()
        } else {
            self.latest_by_work.get(work_id).copied()
        }
    }
}

/// Canonical deduplication key for projected verification cards across refresh
/// and restart (prefers non-empty `report_id`, falls back to normalized path).
fn verification_dedup_key(report_id: &str, artifact_path: &str) -> String {
    let rid = report_id.trim();
    if rid.is_empty() {
        format!(
            "path:{}",
            crate::delivery::artifact_key(std::path::Path::new(artifact_path))
        )
    } else {
        format!("report:{rid}")
    }
}

fn verification_receipt_key(report_id: &str, artifact_path: &str) -> String {
    format!(
        "verify:{}",
        verification_dedup_key(report_id, artifact_path)
    )
}

fn artifact_receipt_key(artifact_id: &str) -> String {
    format!("artifact:{artifact_id}")
}

/// Remove and return all active receipt claims targeting `session_id`.
fn take_session_claims(
    claims: &Mutex<HashMap<String, AcceptedClaim>>,
    session_id: &str,
) -> Vec<AcceptedClaim> {
    let mut map = lock(claims);
    let mut removed = Vec::new();
    map.retain(|_, claim| {
        if claim.session_id == session_id {
            removed.push(claim.clone());
            false
        } else {
            true
        }
    });
    drop(map);
    removed
}

/// Internal sentinel returned when a receipt was cancelled/superseded between
/// `queue.bind` and `dispatch` entry. Never surfaced to callers.
const RECEIPT_SUPERSEDED_ERR: &str = "__flowy_receipt_superseded__";

/// Compose the full literal brief for L3 semantic verification across turns so
/// narrow follow-ups (e.g. "只改日期为 2026-12-01") preserve earlier turns'
/// unrevoked requirements while explicitly prioritizing the latest revision.
fn compose_semantic_brief(
    messages: &[Message],
    current_prompt: &str,
) -> String {
    const MAX_BRIEF_CHARS: usize = 2_000;
    let prior: Vec<String> = messages
        .iter()
        .filter(|msg| {
            msg.role == Role::User
                && matches!(msg.source, MessageSource::User)
                && msg.display_text.as_deref() != Some("")
        })
        .map(|msg| msg.text().trim().to_owned())
        .filter(|text| !text.is_empty())
        .collect();
    if current_prompt.trim().is_empty() {
        let start = prior.len().saturating_sub(4);
        return prior[start..]
            .join("\n\n")
            .chars()
            .take(MAX_BRIEF_CHARS)
            .collect();
    }
    if prior.is_empty() {
        return current_prompt.to_owned();
    }
    // Always place the latest user instruction FIRST so L3's 2,000-char prompt
    // cap never chops off the newest override/modification request; fill the
    // remaining budget with prior turns (preserving original turn order).
    use std::fmt::Write as _;
    let mut out = String::new();
    let _ = write!(
        out,
        "当前最新修改要求（与前序要求冲突时以本轮为准）：\n{current_prompt}"
    );
    let header = "\n\n原始与前序用户要求（未在本轮修改的部分仍须满足）：\n";
    let used = out.chars().count();
    let remaining_for_prior =
        MAX_BRIEF_CHARS.saturating_sub(used + header.chars().count());
    if remaining_for_prior == 0 {
        return out;
    }
    let mut selected: Vec<(usize, String)> = Vec::new();
    let mut budget = remaining_for_prior;
    for (idx, text) in prior.iter().enumerate().rev() {
        if budget < 16 {
            break;
        }
        let prefix = format!("[Turn {}] ", idx + 1);
        let overhead = prefix.chars().count() + 1;
        if budget <= overhead {
            break;
        }
        let take_chars = budget - overhead;
        let snippet: String = text.chars().take(take_chars).collect();
        budget = budget.saturating_sub(overhead + snippet.chars().count());
        selected.push((idx + 1, snippet));
    }
    if !selected.is_empty() {
        selected.reverse();
        out.push_str(header);
        for (turn_no, snippet) in selected {
            let _ = writeln!(out, "[Turn {turn_no}] {snippet}");
        }
    }
    out
}

fn model_route(config: &LlmConfig) -> ModelRoute {
    ModelRoute {
        provider: if config.provider.is_empty() {
            "flowy".into()
        } else {
            config.provider.clone()
        },
        model: if config.model.is_empty() {
            "mock".into()
        } else {
            config.model.clone()
        },
        base_url: config.base_url.clone(),
        context_window: config.context_window,
        max_tokens: config.max_tokens,
        turn_id: None,
        session_id: None,
        supports_vision: config.effective_supports_vision(),
    }
}

struct CompiledSkillPrompt {
    prompt: PromptTurn,
    active_skills: Vec<SkillId>,
    inherited_skills: Vec<SkillInvocationRef>,
}

fn resolve_installed_skill<'a>(
    reference: &str,
    skills: &'a [InstalledSkill],
) -> Result<&'a InstalledSkill, &'static str> {
    let name = reference.trim();
    if name.is_empty() {
        return Err("notice.skill_not_found");
    }
    let mut matches: Vec<&InstalledSkill> = skills
        .iter()
        .filter(|skill| {
            skill.name == name
                || format!("{}/{}", skill.id.owner_handle, skill.id.slug)
                    == name
                || format!(
                    "{}/{}@{}",
                    skill.id.owner_handle, skill.id.slug, skill.id.version
                ) == name
        })
        .collect();
    match matches.len() {
        0 => Err("notice.skill_not_found"),
        1 => Ok(matches.remove(0)),
        _ => Err("notice.skill_ambiguous"),
    }
}

fn normalize_skill_invocations(
    refs: &[SkillInvocationRef],
) -> Vec<SkillInvocationRef> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for item in refs {
        let skill_id = item.skill_id.trim();
        if skill_id.is_empty() || !seen.insert(skill_id.to_owned()) {
            continue;
        }
        if out.len() >= MAX_SKILL_INVOCATIONS {
            tracing::warn!(
                target: "flowy.prompt",
                max = MAX_SKILL_INVOCATIONS,
                omitted = skill_id,
                "capped explicit skill invocations at MAX_SKILL_INVOCATIONS"
            );
            break;
        }
        let label = item.display_label.trim();
        out.push(SkillInvocationRef {
            skill_id: skill_id.to_owned(),
            display_label: if label.is_empty() {
                skill_id.to_owned()
            } else {
                label.to_owned()
            },
        });
    }
    out
}

fn synthesize_submission_display(submission: &PromptSubmission) -> String {
    let mut parts = Vec::new();
    for att in &submission.attachments {
        let name = att.display_name.trim();
        if name.is_empty() {
            let path_text = att.path.display().to_string();
            if !path_text.trim().is_empty() {
                parts.push(format!("[{path_text}]"));
            }
        } else {
            parts.push(format!("[{name}]"));
        }
    }
    if parts.is_empty() {
        for reference in &submission.references {
            let label = reference.summary_label();
            let label = label.trim();
            if !label.is_empty() {
                parts.push(format!("@{label}"));
            }
        }
    }
    if parts.is_empty()
        && let Some(quote) = submission.quote.as_ref()
    {
        let excerpt = quote.excerpt.trim();
        if !excerpt.is_empty() {
            parts.push(format!("> {excerpt}"));
        } else if let Some(summary) = quote
            .attachment_summary
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            parts.push(format!("> {summary}"));
        } else if let Some(preview_name) = quote
            .preview_image
            .as_deref()
            .and_then(|p| p.file_name())
            .map(|s| s.to_string_lossy().into_owned())
            .filter(|s| !s.trim().is_empty())
        {
            parts.push(format!("> [{preview_name}]"));
        }
    }
    parts.join(" ")
}

fn followup_display_text(
    text: &str,
    submission: Option<&PromptSubmission>,
) -> String {
    let Some(sub) = submission else {
        return text.to_owned();
    };
    if let Some(display) = sub
        .display_text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return display.to_owned();
    }
    let body = sub.text.trim();
    if !sub.skills.is_empty() {
        let badges: Vec<String> = sub
            .skills
            .iter()
            .take(MAX_SKILL_INVOCATIONS)
            .filter_map(|skill| {
                let label = skill.display_label.trim();
                if label.is_empty() {
                    let id = skill.skill_id.trim();
                    (!id.is_empty()).then(|| format!("/skill:{id}"))
                } else {
                    Some(format!("/{label}"))
                }
            })
            .collect();
        if !badges.is_empty() {
            let prefix = badges.join(" ");
            return if body.is_empty() {
                prefix
            } else {
                format!("{prefix} {body}")
            };
        }
    }
    if !body.is_empty() {
        return body.to_owned();
    }
    let synthesized = synthesize_submission_display(sub);
    if !synthesized.is_empty() {
        return synthesized;
    }
    text.to_owned()
}

fn prepare_skill_prompt(
    text: &str,
    structured: Option<&PromptSubmission>,
    skills: &[InstalledSkill],
) -> Result<CompiledSkillPrompt, &'static str> {
    let raw_text =
        structured.map_or_else(|| text.trim(), |sub| sub.text.trim());
    let (legacy_ref, body_text) =
        if let Some(command) = raw_text.strip_prefix("/skill:") {
            let (name, args) = command
                .split_once(char::is_whitespace)
                .map_or((command, ""), |(n, a)| (n, a.trim()));
            let name = name.trim();
            if name.is_empty() {
                return Err("notice.skill_not_found");
            }
            (Some(name), args)
        } else {
            (None, raw_text)
        };

    let mut requested: Vec<(&str, Option<&str>)> = Vec::new();
    if let Some(name) = legacy_ref {
        requested.push((name, None));
    }
    if let Some(sub) = structured {
        for skill_ref in &sub.skills {
            let label = skill_ref.display_label.trim();
            requested.push((
                skill_ref.skill_id.as_str(),
                (!label.is_empty()).then_some(label),
            ));
        }
    }

    let mut resolved: Vec<(&InstalledSkill, String)> = Vec::new();
    let mut seen_ids = std::collections::HashSet::new();
    for (reference, explicit_label) in requested {
        let skill = resolve_installed_skill(reference, skills)?;
        if !seen_ids.insert(skill.id.clone()) {
            continue;
        }
        if resolved.len() >= MAX_SKILL_INVOCATIONS {
            tracing::warn!(
                target: "flowy.prompt",
                max = MAX_SKILL_INVOCATIONS,
                omitted = %skill.name,
                "capped compiled prompt skills at MAX_SKILL_INVOCATIONS"
            );
            continue;
        }
        let label =
            explicit_label.map_or_else(|| skill.name.clone(), str::to_owned);
        resolved.push((skill, label));
    }

    let active_skills: Vec<SkillId> =
        resolved.iter().map(|(skill, _)| skill.id.clone()).collect();
    let inherited_skills: Vec<SkillInvocationRef> = resolved
        .iter()
        .map(|(skill, label)| SkillInvocationRef {
            skill_id: format!(
                "{}/{}@{}",
                skill.id.owner_handle, skill.id.slug, skill.id.version
            ),
            display_label: label.clone(),
        })
        .collect();

    let model = if resolved.is_empty() {
        body_text.to_owned()
    } else {
        let mut blocks: Vec<String> = resolved
            .iter()
            .map(|(skill, _)| format_skill_invocation(skill, None))
            .collect();
        if !body_text.is_empty() {
            blocks.push(body_text.to_owned());
        }
        blocks.join("\n\n")
    };

    let explicit_display = structured
        .and_then(|sub| sub.display_text.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let display = if let Some(explicit) = explicit_display {
        Some(explicit)
    } else if resolved.is_empty() {
        structured
            .filter(|_| body_text.is_empty())
            .map(synthesize_submission_display)
            .filter(|s| !s.is_empty())
    } else if legacy_ref.is_some()
        && structured.is_none_or(|sub| sub.skills.is_empty())
    {
        Some(raw_text.to_owned())
    } else {
        let badges = resolved
            .iter()
            .map(|(_, label)| format!("/{label}"))
            .collect::<Vec<_>>()
            .join(" ");
        if body_text.is_empty() {
            Some(badges)
        } else {
            Some(format!("{badges} {body_text}"))
        }
    };

    let prompt = match display {
        Some(display_text) => PromptTurn::with_display(model, display_text),
        None => PromptTurn::plain(model),
    };
    Ok(CompiledSkillPrompt {
        prompt,
        active_skills,
        inherited_skills,
    })
}

fn append_submission_context_to_prompt(
    prompt: &mut PromptTurn,
    data_root: &Path,
    owner_session_id: &str,
    submission: &PromptSubmission,
    knowledge_bodies: &HashMap<String, String>,
) {
    let mut lines = Vec::new();
    for reference in &submission.references {
        match reference {
            ContextReference::WorkspaceFile {
                path,
                display_label,
                is_dir,
            } => {
                let kind = if *is_dir { "directory" } else { "file" };
                let label = display_label
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let Some(label) = label {
                    lines.push(format!(
                        "- workspace_{kind}: {} (label: {label})",
                        path.display()
                    ));
                } else {
                    lines.push(format!(
                        "- workspace_{kind}: {}",
                        path.display()
                    ));
                }
            }
            ContextReference::DeliverableArtifact {
                artifact_id,
                display_name,
            } => {
                let name = display_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(artifact_id.as_str());
                lines.push(format!(
                    "- deliverable_artifact: id={artifact_id} name={name}"
                ));
            }
            ContextReference::ConversationThread { session_id, title } => {
                let label = title
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(session_id.as_str());
                lines.push(format!(
                    "- conversation_thread: session_id={session_id} title={label}"
                ));
            }
            ContextReference::ExternalUrl { url, display_label } => {
                let label = display_label
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if let Some(label) = label {
                    lines.push(format!(
                        "- external_url: {url} (label: {label})"
                    ));
                } else {
                    lines.push(format!("- external_url: {url}"));
                }
            }
            ContextReference::PastedSnippet {
                staging_id,
                staged_path,
                byte_len,
                line_count,
                preview,
            } => {
                let safe_path = staged_path
                    .as_ref()
                    .and_then(|p| p.to_str())
                    .and_then(crate::local_path::resolve_safe_local_file)
                    .filter(|safe| {
                        crate::session_attachments::is_authorized_managed_attachment(
                            data_root,
                            owner_session_id,
                            safe,
                        )
                    });
                let preview_note = preview
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map_or_default(|p| {
                        format!(
                            " preview=\"{}\"",
                            flowy_agent_core::log_preview(p, 120)
                        )
                    });
                if let Some(safe) = safe_path {
                    lines.push(format!(
                        "- pasted_snippet (read_only): staging_id={staging_id} bytes={byte_len} lines={line_count} path={}{preview_note}",
                        safe.display()
                    ));
                } else {
                    lines.push(format!(
                        "- pasted_snippet: staging_id={staging_id} bytes={byte_len} lines={line_count}{preview_note}"
                    ));
                }
            }
            ContextReference::ConnectorResource {
                connector_id,
                resource_id,
                display_label,
            } => {
                let label = display_label
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(resource_id.as_str());
                lines.push(format!(
                    "- connector_resource: connector={connector_id} resource={resource_id} label={label}"
                ));
            }
            ContextReference::KnowledgeEntry {
                entry_id,
                source_kind,
                name,
                usage,
                excerpt,
            } => {
                let sanitize_inline = |s: &str| {
                    s.split_whitespace().collect::<Vec<_>>().join(" ")
                };
                let inline_opt = |opt: &Option<String>| {
                    opt.as_deref()
                        .map(sanitize_inline)
                        .filter(|s| !s.is_empty())
                };
                let safe_id = sanitize_inline(entry_id);
                let label = inline_opt(name).unwrap_or_else(|| safe_id.clone());
                let source = inline_opt(source_kind)
                    .unwrap_or_else(|| "knowledge".to_owned());
                let mut line = format!(
                    "- knowledge_entry: id={safe_id} source={source} name={label}"
                );
                if let Some(u) = inline_opt(usage) {
                    line.push_str(" usage=");
                    line.push_str(&u);
                }
                fn non_empty(s: Option<&str>) -> Option<&str> {
                    s.map(str::trim).filter(|v| !v.is_empty())
                }
                if let Some(body) = non_empty(
                    knowledge_bodies.get(entry_id).map(String::as_str),
                )
                .or_else(|| non_empty(excerpt.as_deref()))
                {
                    let bounded: String = body.chars().take(2000).collect();
                    line.push_str("\n  ");
                    line.push_str(&bounded.replace('\n', "\n  "));
                }
                lines.push(line);
            }
        }
    }
    for attachment in &submission.attachments {
        let Some(raw) = attachment.path.to_str() else {
            continue;
        };
        let Some(safe) = crate::local_path::resolve_safe_local_file(raw) else {
            continue;
        };
        if attachment.staged {
            if !crate::session_attachments::is_authorized_managed_attachment(
                data_root,
                owner_session_id,
                &safe,
            ) {
                continue;
            }
        } else if crate::session_attachments::is_under_managed_attachment_dir(
            data_root, &safe,
        ) {
            continue;
        }
        lines.push(format!(
            "- attachment (read_only): name={} mime={} bytes={} staged={} path={}",
            attachment.display_name,
            attachment.mime,
            attachment.byte_len,
            attachment.staged,
            safe.display()
        ));
    }
    if lines.is_empty() {
        return;
    }
    if !prompt.model.trim().is_empty() {
        prompt.model.push_str("\n\n");
    }
    prompt.model.push_str("[SubmissionContext]\n");
    prompt.model.push_str(&lines.join("\n"));
}

fn extract_authorized_image_blocks(
    data_root: &Path,
    owner_session_id: &str,
    submission: &PromptSubmission,
) -> Vec<ContentBlock> {
    let mut seen = std::collections::HashSet::new();
    let mut images = Vec::new();
    for attachment in &submission.attachments {
        let Some(mime_type) = flowy_agent_core::normalize_vision_image_mime(
            &attachment.mime,
            Some(&attachment.path),
        ) else {
            continue;
        };
        let Some(raw) = attachment.path.to_str() else {
            continue;
        };
        let Some(safe) = crate::local_path::resolve_safe_local_file(raw) else {
            continue;
        };
        if attachment.staged {
            if !crate::session_attachments::is_authorized_managed_attachment(
                data_root,
                owner_session_id,
                &safe,
            ) {
                continue;
            }
        } else if crate::session_attachments::is_under_managed_attachment_dir(
            data_root, &safe,
        ) {
            continue;
        }
        #[cfg(windows)]
        let dedup_key =
            safe.to_string_lossy().replace('/', "\\").to_lowercase();
        #[cfg(not(windows))]
        let dedup_key = safe.to_string_lossy().into_owned();
        if !seen.insert(dedup_key) {
            continue;
        }
        images.push(ContentBlock::Image {
            path: crate::local_path::strip_verbatim_prefix(&safe),
            mime_type: mime_type.to_owned(),
            display_name: attachment.display_name.clone(),
            byte_len: attachment.byte_len,
            width: None,
            height: None,
            sha256: None,
        });
    }
    images
}

const BASE_BEHAVIOR_PROMPT: &str = "Always respond in the same language as the user's latest message unless explicitly asked otherwise.";

/// Returns `true` when `dir` contains at least one user-visible file or folder
/// outside the current turn's `outputs/<current_submission>` directory and
/// dot-prefixed metadata (including deliverables from earlier turns).
fn workspace_has_user_files(dir: &Path, current_submission: &str) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            return true;
        };
        if name.starts_with('.') {
            continue;
        }
        if name == "outputs" {
            if let Ok(sub_entries) = std::fs::read_dir(entry.path())
                && sub_entries.flatten().any(|sub| {
                    sub.file_name().to_str() != Some(current_submission)
                })
            {
                return true;
            }
            continue;
        }
        return true;
    }
    false
}

fn append_skill_listing(base: &str, skills: &[InstalledSkill]) -> String {
    let listing = format_available_skills(skills);
    match (base.trim().is_empty(), listing.is_empty()) {
        (true, true) => String::new(),
        (false, true) => base.to_owned(),
        (true, false) => listing,
        (false, false) => format!("{base}\n\n{listing}"),
    }
}

fn engine_config(
    config: &LlmConfig,
    cwd: &Path,
    data_root: &Path,
) -> EngineConfig {
    EngineConfig {
        route: model_route(config),
        api_key: config.api_key.clone(),
        system: String::new(),
        registry: tool_registry(cwd, data_root, &[], Vec::new()),
        cwd: Some(cwd.display().to_string()),
        todos: None,
        delivery_committer: None,
        work_contract: None,
        pre_tool_hook: None,
        pre_activated_tools: Vec::new(),
    }
}

fn log_storage_io_error(
    operation: &'static str,
    path: &Path,
    error: &std::io::Error,
) {
    tracing::error!(
        target: "flowy.storage",
        operation,
        path = %path.display(),
        kind = ?error.kind(),
        error = %error,
        "storage operation failed"
    );
}

fn next_stamp() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 =
        std::sync::atomic::AtomicU64::new(0);
    let stamp = now_ms().saturating_mul(1000);
    stamp + NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
        })
}

/// Read-only artifact lookup shared by live single-session queries and
/// preloaded in-memory board snapshots (so `Engine` locks never perform disk I/O).
#[derive(Clone, Copy)]
enum ArtifactLookup<'a> {
    Live(&'a ArtifactStore),
    Snapshot(&'a HashMap<String, ArtifactRecord>),
}

impl ArtifactLookup<'_> {
    fn get(self, artifact_id: &str) -> Option<ArtifactRecord> {
        match self {
            Self::Live(store) => store.get(artifact_id).ok().flatten(),
            Self::Snapshot(records) => records.get(artifact_id).cloned(),
        }
    }

    fn payload_readable(self, artifact_id: &str) -> bool {
        match self {
            Self::Live(store) => store.read_payload(artifact_id).is_ok(),
            Self::Snapshot(_) => {
                debug_assert!(
                    false,
                    "ArtifactLookup::Snapshot must not be used for payload_readable"
                );
                false
            }
        }
    }
}

fn index_receipts_by_owner(
    receipts: &[AcceptedMessage],
) -> HashMap<&str, Vec<&AcceptedMessage>> {
    let mut by_owner: HashMap<&str, Vec<&AcceptedMessage>> = HashMap::new();
    for receipt in receipts {
        if let Some(sid) = receipt
            .target_session_id
            .as_deref()
            .or(receipt.session_hint.as_deref())
        {
            by_owner.entry(sid).or_default().push(receipt);
        }
    }
    by_owner
}

fn turn_usage_index_for_record(
    root: &SessionRecord,
    children: &[&SessionRecord],
) -> SessionTurnUsageIndex {
    if root.role != SessionRole::Router {
        return root.turn_usage_index();
    }
    let mut records: Vec<&SessionRecord> =
        Vec::with_capacity(1 + children.len());
    records.push(root);
    let mut sorted_children: Vec<&SessionRecord> = children.to_vec();
    sorted_children.sort_by_key(|rec| (rec.updated_at, rec.id.as_str()));
    records.extend(sorted_children);
    SessionTurnUsageIndex::merge_records(records)
}

fn append_projected_question_results_for_record(
    router_rec: &SessionRecord,
    rows: &mut Vec<ChatLine>,
) -> BTreeSet<usize> {
    let mut tracked_rows = BTreeSet::new();
    if router_rec.question_results.is_empty() {
        return tracked_rows;
    }
    let user_positions: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter_map(|(idx, line)| {
            matches!(line, ChatLine::User { .. }).then_some(idx)
        })
        .collect();
    let origin_index = attention::build_origin_turn_index(router_rec);
    let mut turn_inserts: Vec<Vec<(ChatLine, bool)>> =
        vec![Vec::new(); user_positions.len()];
    let mut tail_inserts: Vec<(ChatLine, bool)> = Vec::new();

    // Partition committed QuestionResultRecords per `(target_turn, origin_message_id)`
    // so valid multi-worker optional summaries replace the individual lines strictly
    // when the summary matches all current records for that origin; otherwise each
    // committed record stays readable directly under its originating question.
    let mut grouped: Vec<(
        Option<usize>,
        Option<String>,
        Vec<&flowy_agent_core::QuestionResultRecord>,
    )> = Vec::new();
    for result in &router_rec.question_results {
        if result.delivered_via_router_message || !result.delivered_to_chat {
            continue;
        }
        let unanchored_sync_paste = result.result_key.starts_with("paste:")
            && result.origin_message_id.is_none();
        let target_turn = if result.legacy_fallback || unanchored_sync_paste {
            None
        } else {
            let Some(turn) = result
                .origin_message_id
                .as_deref()
                .and_then(|o| origin_index.origin_to_turn.get(o).copied())
                .filter(|&t| t < user_positions.len())
            else {
                // Post-S2 records without a resolvable originating turn in
                // this Router session must never fall through to
                // `tail_inserts`, which would attach them onto the latest
                // user turn.
                continue;
            };
            Some(turn)
        };
        let origin_opt = (!result.legacy_fallback)
            .then(|| result.origin_message_id.clone())
            .flatten();
        if let Some(bucket) = origin_opt.as_ref().and_then(|origin| {
            grouped.iter_mut().find(|(t, o, _)| {
                *t == target_turn && o.as_deref() == Some(origin.as_str())
            })
        }) {
            bucket.2.push(result);
        } else {
            grouped.push((target_turn, origin_opt, vec![result]));
        }
    }

    for (target_turn, _origin_opt, group) in grouped {
        let valid_turn = target_turn.filter(|&t| t < user_positions.len());
        let (seg_start, seg_end) = match valid_turn {
            Some(t) => (
                user_positions[t],
                user_positions.get(t + 1).copied().unwrap_or(rows.len()),
            ),
            None => (user_positions.last().copied().unwrap_or(0), rows.len()),
        };
        let max_rev =
            group.iter().map(|r| r.contract_revision).max().unwrap_or(0);
        let mut cur_keys: Vec<&str> =
            group.iter().map(|r| r.result_key.as_str()).collect();
        cur_keys.sort_unstable();
        cur_keys.dedup();
        let valid_summary = group.iter().find_map(|r| {
            let body = r.summary_body.as_deref()?;
            let rev = r.summary_contract_revision?;
            let mut sum_keys: Vec<&str> =
                r.summary_result_keys.iter().map(String::as_str).collect();
            sum_keys.sort_unstable();
            sum_keys.dedup();
            (rev == max_rev && sum_keys == cur_keys).then_some(body)
        });

        if let Some(summary) = valid_summary {
            let combined_raw_body = group
                .iter()
                .filter(|r| !r.is_error && !r.body.trim().is_empty())
                .map(|r| {
                    let title = work_events::sanitize_user_facing_text(
                        r.worker_title.trim(),
                    );
                    let body =
                        work_events::sanitize_user_facing_text(r.body.trim());
                    if title.is_empty() {
                        body
                    } else {
                        format!("**{title}**\n\n{body}")
                    }
                })
                .collect::<Vec<_>>()
                .join("\n\n");
            let summary_is_longer = !combined_raw_body.trim().is_empty()
                && summary.trim().chars().count()
                    > combined_raw_body.chars().count();
            if summary_is_longer {
                let raw_line = ChatLine::Reasoning {
                    text: combined_raw_body,
                    duration_secs: 0,
                    live: false,
                };
                if let Some(t) = valid_turn {
                    turn_inserts[t].push((raw_line, false));
                } else {
                    tail_inserts.push((raw_line, false));
                }
            }
            let rendered =
                work_events::render_origin_group_text(summary, &group);
            let line = ChatLine::Assistant {
                text: rendered,
                message_id: Some(format!(
                    "qsum:{}:v{max_rev}",
                    cur_keys.join("+")
                )),
            };
            if let Some(t) = valid_turn {
                turn_inserts[t].push((line, true));
            } else {
                tail_inserts.push((line, true));
            }
            continue;
        }

        for result in group {
            if result.result_key.starts_with("paste:")
                && result.artifact_ids.is_empty()
                && !result.worker_id.starts_with("paste:")
            {
                let row = (
                    ChatLine::ArtifactText {
                        text: result.body.clone(),
                    },
                    true,
                );
                if let Some(turn) = valid_turn {
                    turn_inserts[turn].push(row);
                } else {
                    tail_inserts.push(row);
                }
                continue;
            }
            if result.is_error {
                let trimmed = result.body.trim();
                let status_key = if trimmed.starts_with("chat.")
                    || trimmed.starts_with("notice.")
                    || trimmed.starts_with("board.")
                {
                    trimmed.to_owned()
                } else {
                    "chat.status_error".to_owned()
                };
                let already = rows[seg_start..seg_end].iter().any(|l| {
                    matches!(l, ChatLine::Status { text } if text == &status_key)
                }) || match valid_turn {
                    Some(t) => turn_inserts[t].iter().any(|(l, _)| {
                        matches!(l, ChatLine::Status { text } if text == &status_key)
                    }),
                    None => tail_inserts.iter().any(|(l, _)| {
                        matches!(l, ChatLine::Status { text } if text == &status_key)
                    }),
                };
                if !already {
                    let line = ChatLine::Status { text: status_key };
                    if let Some(t) = valid_turn {
                        turn_inserts[t].push((line, false));
                    } else {
                        tail_inserts.push((line, true));
                    }
                }
                continue;
            }
            let rendered = work_events::render_question_result_text(result);
            if result.legacy_fallback {
                let needle = result.body.trim();
                let existing_pos =
                    rows[seg_start..seg_end].iter().position(|l| {
                        matches!(
                            l,
                            ChatLine::Assistant { text, .. }
                                if text == &rendered
                                    || (!needle.is_empty()
                                        && text.contains(needle))
                        )
                    });
                if let Some(rel) = existing_pos {
                    tracked_rows.insert(seg_start + rel);
                    continue;
                }
            }
            let dup_pending = match valid_turn {
                Some(t) => turn_inserts[t].iter().any(|(l, _)| {
                    matches!(l, ChatLine::Assistant { text, .. } if text == &rendered)
                }),
                None => tail_inserts.iter().any(|(l, _)| {
                    matches!(l, ChatLine::Assistant { text, .. } if text == &rendered)
                }),
            };
            if !dup_pending {
                let message_id = result
                    .delivered_router_message_id
                    .clone()
                    .or_else(|| Some(format!("qres:{}", result.result_key)));
                let line = ChatLine::Assistant {
                    text: rendered,
                    message_id,
                };
                if let Some(t) = valid_turn {
                    turn_inserts[t].push((line, true));
                } else {
                    tail_inserts.push((line, true));
                }
            }
        }
    }
    splice_turn_inserts(
        rows,
        &user_positions,
        turn_inserts,
        tail_inserts,
        &mut tracked_rows,
    );
    tracked_rows
}

fn append_pending_router_followups_for_record(
    router_rec: &SessionRecord,
    rows: &mut Vec<ChatLine>,
) {
    if router_rec.pending_router_followups.is_empty() {
        return;
    }
    let mut committed_counts: HashMap<String, usize> = HashMap::new();
    for msg in &router_rec.messages {
        if work_events::is_visible_user_prompt(msg) {
            let fallback = msg.text();
            let label = msg
                .display_text
                .as_deref()
                .unwrap_or(fallback.as_str())
                .trim();
            if !label.is_empty() {
                *committed_counts.entry(label.to_owned()).or_insert(0) += 1;
            }
        }
    }
    let mut projected_counts: HashMap<String, usize> = HashMap::new();
    for line in rows.iter() {
        if let ChatLine::User { text, .. } = line {
            *projected_counts.entry(text.trim().to_owned()).or_insert(0) += 1;
        }
    }
    let mut extra_projected: HashMap<String, usize> = HashMap::new();
    for (text, proj) in projected_counts {
        let committed = committed_counts.get(&text).copied().unwrap_or(0);
        if proj > committed {
            extra_projected.insert(text, proj - committed);
        }
    }
    for followup in &router_rec.pending_router_followups {
        let already_committed = router_rec
            .messages
            .iter()
            .any(|m| m.role == Role::User && m.id == followup.submission_id);
        if already_committed {
            continue;
        }
        let key = followup.text.trim();
        if let Some(rem) = extra_projected.get_mut(key)
            && *rem > 0
        {
            *rem -= 1;
            continue;
        }
        rows.push(ChatLine::User {
            text: followup.text.clone(),
            message_id: Some(followup.submission_id.clone()),
            submission: followup.submission.clone().map(Box::new),
        });
    }
}

#[cfg(test)]
thread_local! {
    static THREAD_LOCK_ACQUISITIONS: std::cell::Cell<usize> =
        const { std::cell::Cell::new(0) };
}

#[cfg(test)]
fn reset_thread_lock_count() {
    THREAD_LOCK_ACQUISITIONS.with(|count| count.set(0));
}

#[cfg(test)]
fn thread_lock_count() -> usize {
    THREAD_LOCK_ACQUISITIONS.with(std::cell::Cell::get)
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    #[cfg(test)]
    THREAD_LOCK_ACQUISITIONS.with(|count| count.set(count.get() + 1));
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[cfg(test)]
mod workspace_probe_tests {
    use super::workspace_has_user_files;

    #[test]
    fn ignores_internal_outputs_and_dotfiles_but_detects_user_files() {
        let dir = std::env::temp_dir()
            .join(format!("flowy-ws-probe-{}", super::next_stamp()));
        std::fs::create_dir_all(dir.join("outputs/submission-1")).unwrap();
        std::fs::create_dir_all(dir.join(".hidden")).unwrap();
        assert!(
            !workspace_has_user_files(&dir, "submission-1"),
            "workspace with only current submission dir and dotfiles must be treated as empty"
        );
        std::fs::create_dir_all(dir.join("outputs/submission-0")).unwrap();
        std::fs::write(
            dir.join("outputs/submission-0/index.html"),
            "<h1>prev</h1>",
        )
        .unwrap();
        assert!(
            workspace_has_user_files(&dir, "submission-1"),
            "prior turn deliverables under outputs/ must be detected as non-empty"
        );
        let _ = std::fs::remove_dir_all(dir.join("outputs/submission-0"));
        std::fs::write(dir.join("index.html"), "<h1>hi</h1>").unwrap();
        assert!(
            workspace_has_user_files(&dir, "submission-1"),
            "workspace with user-visible files must be detected as non-empty"
        );
        let _ = std::fs::remove_dir_all(dir);
    }
}
