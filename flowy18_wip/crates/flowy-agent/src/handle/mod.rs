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
    InvocationTelemetryRecord, LoopOutcome, MAX_SESSION_TELEMETRY_RECORDS,
    PendingCard, PendingRouterFollowup, PromptSubmission, ReceiptState,
    ScopedFileEditLock, SessionOrigin, SessionRecord, SessionRole,
    SessionWorkspace, SkillInvocationRef, StopHandoffManifest,
    SubmissionAttribution, SubmissionOutcome, ToolProvider, TurnObserver,
    TurnState, WorkAccessMode, WorkspaceTargetCandidate,
    complete_text_with_telemetry,
    tools::{
        ToolGuard, ToolRegistry, pi_shell_definition_for_host,
        register_builtin_tools,
    },
    types::{
        CancelToken, ContentBlock, Message, MessageSource, Role, ToolCallArgs,
    },
};
use flowy_skills::InstalledSkill;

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
/// across independent workspaces (`flowy_agent_store::MAX_WORK_SLOTS = 4`).
const DEFAULT_MAX_CONCURRENT_WORKS: usize =
    flowy_agent_store::MAX_WORK_SLOTS as usize;

mod approval_gate;
mod artifacts;
mod attention;
mod automation;
mod board_snapshot;
mod boot;
mod chat_projection;
mod contracts;
mod guards;
mod observer;
mod prompt_compiler;
#[cfg(test)]
mod provider_tests;
mod queue;
mod router;
#[cfg(test)]
pub mod router_tests;
mod session_queries;
mod sessions;
mod settled_results;
mod submit;
mod target_scope;
#[cfg(test)]
mod tests;
mod work;
mod work_events;
mod workspace_lock;

use self::approval_gate::{
    ApprovalGate, ApprovedToolGrant, ProviderApprovalBinding,
};
pub use self::work::{VerifiedSummaryContext, VerifiedUndoTarget};

pub use self::attention::{
    AttentionCapabilities, AttentionItem, AttentionKind, AttentionSeverity,
    AttentionTargetResolution, pending_card_summary_title,
};
pub use self::board_snapshot::{BoardSessionInput, BoardSnapshotInputs};
use self::chat_projection::{
    ArtifactLookup, append_pending_router_followups_for_record,
    append_projected_question_results_for_record, artifact_receipt_key,
    index_receipts_by_owner, take_session_claims, turn_usage_index_for_record,
    verification_receipt_key,
};
pub use self::contracts::{
    AcceptedRun, AgentUpdate, CancelOutcome, CardAction, CardActionOutcome,
    CardSelection, ReportedContextUsage, SessionInvocationRecord,
    SessionSearchHit, SessionSummary, StopTarget, TaskTarget, WorkStatus,
};
#[cfg(test)]
pub use self::guards::read_only_tool_registry;
pub use self::guards::tool_registry;
pub use self::guards::{confined_to, has_reserved_device_component};
use self::guards::{ensure_tool_cwd, tool_target};
use self::observer::{
    apply_delivery_commit_to_live, clear_live_heartbeat, confirm_commit_audit,
    extract_session_preview, mark_delivery_failed, persist_index,
};
use self::prompt_compiler::{
    BASE_BEHAVIOR_PROMPT, append_skill_listing,
    append_submission_context_to_prompt, compose_semantic_brief,
    extract_authorized_image_blocks, followup_display_text, model_route,
    normalize_skill_invocations, prepare_skill_prompt,
    workspace_has_user_files,
};
pub use self::router::{
    ChildWorkState, ChildWorkSummary, DispatchWorkResult,
    ManagedPlanWriteReceipt, RoutedPendingCard, StopWorkResult,
    guard_dispatch_directory_hijack, issue_router_managed_plan_write,
    write_managed_plan,
};
use self::session_queries::reported_context_from_record;
use self::sessions::{
    validate_bound_workspace_dir, validate_session_bound_workspace,
};
pub use self::settled_results::SettledSessionResult;
use self::work::{
    reconcile_partial_work_after_override, submission_committed_in_session,
};
pub use self::work_events::sanitize_user_facing_text;
use self::workspace_lock::{
    WorkspaceAccessMode, WorkspaceLockScope, WorkspaceLockTable,
};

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
    fn bound_workspace_root(&self) -> Option<PathBuf> {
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

    fn legacy_project_id(&self) -> Option<String> {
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
    contract: Option<crate::verify::BriefContract>,
    skip_contract_evolve: bool,
    model_prompt_override: Option<String>,
    model_prompt_suffix: Option<String>,
    display_text_override: Option<String>,
    skip_push_user_line: bool,
    preserve_turn_denial: bool,
    preserve_tool_approval: bool,
    prompt_source: MessageSource,
    is_router_announcement: bool,
    bypass_busy_queue: bool,
    /// When set, `submit_message_targeted_with_staged` verifies inside the
    /// `dispatch` mutex that this `submission_id` is still queued in
    /// `pending_router_followups`, preventing TOCTOU dispatch of a cancelled
    /// follow-up.
    expected_pending_followup_id: Option<String>,
    dispatch_receipt_id: Option<String>,
    origin_message_id: Option<String>,
    dispatch_identity: Option<String>,
    force_reconfirm_tools: BTreeSet<String>,
    pre_staged: Option<guards::PreStagedWorkerProviders>,
    structured_submission: Option<PromptSubmission>,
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
struct RegisteredProvider {
    registration_id: u64,
    provider: Arc<dyn ToolProvider>,
    cached_router_hint: Option<String>,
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
    expected_write_paths: Vec<String>,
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

#[derive(Clone, Debug)]
struct DeferredTerminalSlot {
    generation: u64,
    status: Option<TurnStatus>,
}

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
    /// Owned approval sub-state encapsulating the three leaf approval mutexes
    /// (`approved_tool_calls`, `pending_provider_approvals`, `denied_tool_turns`).
    approvals: ApprovalGate,
    active: Mutex<Option<String>>,
    /// Active acceptance receipt claims keyed by `receipt_id`.
    active_claims: Mutex<HashMap<String, AcceptedClaim>>,
    /// Normalized directory-level read/write leases across all running turns.
    workspace_locks: WorkspaceLockTable,
    /// Persistent 4-slot homogeneous Work pool & Wave 0 SQLite bounded queue.
    work_pool: Arc<work::WorkPoolCoordinator>,
    /// In-memory hint mapping `session_id` -> latest persisted `VerifyReportRecord`
    /// coordinates (strict leaf lock; falls back to `RuntimeStore` across restarts).
    latest_verify_refs: Mutex<HashMap<String, work::LatestVerifyRef>>,
    /// Monotonic turn generation counter keying `deferred_terminal_statuses`
    /// so a delayed Turn 1 `DeferredTerminalGuard::drop` can never pop or flush
    /// Turn 2's deferred status slot.
    next_turn_generation: AtomicU64,
    /// Terminal `TurnStatus` staged by `UiObserver` until `submit_message` finishes
    /// post-turn commits (`commit_worker_question_result`, `finish_accepted_if_owned`,
    /// `settle_announcement`) so callers never observe idle before summary/claim settlement.
    deferred_terminal_statuses: Mutex<HashMap<String, DeferredTerminalSlot>>,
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
    #[cfg(test)]
    accepted_release_base_ms: AtomicU64,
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
    fn web_search_tool(&self) -> Arc<flowy_agent_core::tools::ToolDefinition> {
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
    fn web_fetch_tool(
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
    fn clear_live_telemetry(&self, session_id: &str) -> bool {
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
    fn clear_live_telemetry_for_sessions<'a>(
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
            root: root.clone(),
            live: Mutex::new(HashMap::new()),
            tool_args: Mutex::new(HashMap::new()),
            tool_started_at: Mutex::new(HashMap::new()),
            live_telemetry: Mutex::new(HashMap::new()),
            telemetry_revision: AtomicU64::new(0),
            approvals: ApprovalGate::new(),
            active: Mutex::new(None),
            active_claims: Mutex::new(HashMap::new()),
            workspace_locks: WorkspaceLockTable::new(),
            work_pool: Arc::new(work::WorkPoolCoordinator::new(root)),
            latest_verify_refs: Mutex::new(HashMap::new()),
            next_turn_generation: AtomicU64::new(0),
            deferred_terminal_statuses: Mutex::new(HashMap::new()),
            router_inboxes: Mutex::new(HashMap::new()),
            router_turn_submissions: Mutex::new(VecDeque::new()),
            max_concurrent_works: AtomicUsize::new(
                DEFAULT_MAX_CONCURRENT_WORKS,
            ),
            accepted_lease_ms: AtomicU64::new(ACCEPTED_LEASE_MS),
            #[cfg(test)]
            accepted_release_base_ms: AtomicU64::new(ACCEPTED_RELEASE_BASE_MS),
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

    fn mark_dependency_requeue(&self, session_id: &str, submission_id: &str) {
        lock(&self.dependency_requeues)
            .insert((session_id.to_owned(), submission_id.to_owned()));
    }

    fn take_dependency_requeue(
        &self,
        session_id: &str,
        submission_id: &str,
    ) -> bool {
        lock(&self.dependency_requeues)
            .remove(&(session_id.to_owned(), submission_id.to_owned()))
    }

    fn arm_deferred_terminal_status(&self, session_id: &str) -> u64 {
        let generation = self
            .next_turn_generation
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1);
        lock(&self.deferred_terminal_statuses).insert(
            session_id.to_owned(),
            DeferredTerminalSlot {
                generation,
                status: None,
            },
        );
        generation
    }

    fn stage_deferred_terminal_status(
        &self,
        session_id: &str,
        status: TurnStatus,
    ) -> bool {
        let mut deferred = lock(&self.deferred_terminal_statuses);
        if let Some(slot) = deferred.get_mut(session_id) {
            slot.status = Some(status);
            true
        } else {
            false
        }
    }

    fn clear_deferred_terminal_status(&self, session_id: &str) {
        lock(&self.deferred_terminal_statuses).remove(session_id);
    }

    fn is_deferred_completed(&self, session_id: &str) -> bool {
        matches!(
            lock(&self.deferred_terminal_statuses)
                .get(session_id)
                .and_then(|slot| slot.status.as_ref()),
            Some(TurnStatus::Completed)
        )
    }

    fn is_in_deferred_error_window(&self, session_id: &str) -> bool {
        matches!(
            lock(&self.deferred_terminal_statuses)
                .get(session_id)
                .map(|slot| slot.status.as_ref()),
            Some(None | Some(TurnStatus::Error { .. } | TurnStatus::Stopped))
        )
    }

    fn clear_deferred_error_slot(&self, session_id: &str) {
        let mut deferred = lock(&self.deferred_terminal_statuses);
        if matches!(
            deferred.get(session_id).map(|slot| slot.status.as_ref()),
            Some(None | Some(TurnStatus::Error { .. } | TurnStatus::Stopped))
        ) {
            deferred.remove(session_id);
        }
    }

    fn flush_deferred_terminal_status_for_generation(
        &self,
        session_id: &str,
        turn_generation: u64,
    ) {
        let staged = {
            let mut deferred = lock(&self.deferred_terminal_statuses);
            if deferred
                .get(session_id)
                .is_none_or(|slot| slot.generation != turn_generation)
            {
                return;
            }
            deferred.remove(session_id).and_then(|slot| slot.status)
        };
        let Some(status) = staged else {
            return;
        };
        let mut settled_completed = false;
        let root_id = {
            let mut live = lock(&self.live);
            if let Some(entry) = live.get_mut(session_id) {
                if !matches!(
                    entry.status,
                    TurnStatus::DeliveryFailed | TurnStatus::Stopped
                ) && !matches!(status, TurnStatus::Running)
                {
                    settled_completed = matches!(status, TurnStatus::Completed);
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
        if settled_completed {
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
/// `approvals.{approved_tool_calls, pending_provider_approvals, denied_tool_turns}`,
/// `notified_quarantined`, `providers`).
///
/// `providers` is strictly a leaf lock: callers must clone the `Vec` snapshot
/// and release it immediately before invoking any provider callback.
struct AgentRuntime {
    runtime: tokio::runtime::Handle,
    state: Arc<HostState>,
    engine: Arc<Mutex<Option<Arc<Engine>>>>,
    config: Mutex<LlmConfig>,
    skills: Arc<Mutex<Vec<InstalledSkill>>>,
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
            .name("flowy-store-ini".into())
            .spawn(move || worker.initialize())
            .is_err()
        {
            let mut initializing = lock(&handle.inner.state.initializing);
            *lock(&handle.inner.state.load_failed) = true;
            handle.inner.state.report_storage_error();
            handle.inner.state.push_update(AgentUpdate::Initialized);
            *initializing = false;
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
        #[expect(
            clippy::expect_used,
            reason = "fatal startup invariant: OS refused 2-thread tokio runtime"
        )]
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("flowy-agent")
            .build()
            .expect("tokio runtime for agent harness");
        let rt_handle = runtime.handle().clone();
        let state = Arc::new(HostState::new(store_root.clone(), None));
        let skills = Arc::new(Mutex::new(Vec::new()));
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
        let handle = Self {
            inner: Arc::new(AgentRuntime {
                runtime: rt_handle,
                state,
                engine,
                config: Mutex::new(config),
                skills: Arc::clone(&skills),
                process_nonce,
                next_provider_registration_id: AtomicU64::new(1),
                providers: Mutex::new(Vec::new()),
            }),
            _runtime: owner,
        };
        handle.register_tool_provider(Arc::new(
            crate::skill_tools::SkillToolProvider::new(skills, store_root),
        ));
        handle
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
                    let _ = flowy_core::fs::remove_dir_all(dir);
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

    /// Returns the latest four-state deterministic [`flowy_agent_store::VerifyReportRecord`]
    /// for `session_id` (or its child Workers when `session_id` is a Router),
    /// running live 1-byte disk & WAL freshness verification via `verify_report_freshness`.
    #[must_use]
    pub fn latest_verify_summary(
        &self,
        session_id: &str,
    ) -> Option<flowy_agent_store::VerifyReportRecord> {
        self.latest_verify_summary_context(session_id)
            .map(|ctx| ctx.report)
    }

    /// Returns the live freshness-checked verification report along with its
    /// resolved artifact path and active user-side rollback anchors for Studio UI.
    #[must_use]
    pub fn latest_verify_summary_context(
        &self,
        session_id: &str,
    ) -> Option<VerifiedSummaryContext> {
        let rt_store = self.inner.state.work_pool.existing_runtime_store()?;
        let candidate_sessions = self.owned_session_scope(session_id)?;
        let hints = self.owned_verify_hints(&candidate_sessions);
        let task_ids = self.owned_task_ids_for_sessions(
            &rt_store,
            &candidate_sessions,
            &hints,
        );
        self.resolve_verify_summary_context(
            &rt_store,
            &candidate_sessions,
            &hints,
            &task_ids,
            None,
        )
    }

    /// Returns both the live freshness-checked verification summary and all
    /// active session undo anchors in a single pass, resolving owned task IDs
    /// and loading each task's `mutation_wal` rows once per refresh.
    #[must_use]
    pub fn latest_verify_summary_and_undo_targets(
        &self,
        session_id: &str,
    ) -> (Option<VerifiedSummaryContext>, Vec<VerifiedUndoTarget>) {
        let Some(rt_store) =
            self.inner.state.work_pool.existing_runtime_store()
        else {
            return (None, Vec::new());
        };
        let Some(candidate_sessions) = self.owned_session_scope(session_id)
        else {
            return (None, Vec::new());
        };
        let hints = self.owned_verify_hints(&candidate_sessions);
        let task_ids = self.owned_task_ids_for_sessions(
            &rt_store,
            &candidate_sessions,
            &hints,
        );
        let task_wals: Vec<work::TaskWalEntries> = task_ids
            .iter()
            .filter_map(|tid| {
                rt_store
                    .list_mutation_wal(tid)
                    .ok()
                    .map(|entries| (tid.clone(), entries))
            })
            .collect();
        let summary = self.resolve_verify_summary_context(
            &rt_store,
            &candidate_sessions,
            &hints,
            &task_ids,
            Some(&task_wals),
        );
        let undo_targets =
            work::collect_latest_session_undo_targets_from_wals(&task_wals);
        (summary, undo_targets)
    }

    fn resolve_verify_summary_context(
        &self,
        rt_store: &flowy_agent_store::RuntimeStore,
        candidate_sessions: &[String],
        hints: &[work::LatestVerifyRef],
        task_ids: &[flowy_agent_store::TaskId],
        preloaded_wals: Option<&[work::TaskWalEntries]>,
    ) -> Option<VerifiedSummaryContext> {
        let record =
            rt_store.latest_verify_report_for_tasks(task_ids).ok()??;
        let matching_hint = hints
            .iter()
            .find(|h| h.run_id == record.run_id || h.task_id == record.task_id);
        let workspace_root =
            matching_hint.map(|h| h.workspace_root.clone()).or_else(|| {
                self.resolve_owned_workspace_root_for_task(
                    rt_store,
                    candidate_sessions,
                    record.task_id.as_str(),
                )
            });
        let artifact_path = work::resolve_report_artifact_path(
            rt_store,
            &record,
            workspace_root.as_deref(),
            matching_hint.map(|h| h.artifact_path.as_path()),
        )?;
        let fresh_verdict = work::evaluate_live_freshness(
            rt_store,
            workspace_root.as_deref(),
            &record,
            &artifact_path,
        );
        let fresh_report = match fresh_verdict {
            crate::verify::report_binding::FreshnessVerdict::FreshPassed(r)
            | crate::verify::report_binding::FreshnessVerdict::FreshNotPassed(
                r,
            )
            | crate::verify::report_binding::FreshnessVerdict::Stale {
                report: r,
                ..
            } => r,
        };
        let undo_targets = preloaded_wals
            .and_then(|wals| {
                wals.iter().find(|(tid, _)| *tid == fresh_report.task_id)
            })
            .map_or_else(
                || {
                    work::collect_undo_targets_for_task(
                        rt_store,
                        &fresh_report.task_id,
                    )
                },
                |(_, entries)| {
                    work::collect_undo_targets_from_wal(
                        &fresh_report.task_id,
                        entries,
                    )
                },
            );
        Some(VerifiedSummaryContext {
            report: fresh_report,
            artifact_path,
            undo_targets,
        })
    }

    /// Lists active host-side undo anchors from `RuntimeStore`'s `mutation_wal`
    /// for `session_id` (and its owned child Workers when `session_id` is a
    /// Router), including non-Office files (`.md`, `.txt`, code) that do not
    /// have an Office `VerifyReportRecord`.
    #[must_use]
    pub fn latest_session_undo_targets(
        &self,
        session_id: &str,
    ) -> Vec<VerifiedUndoTarget> {
        let Some(rt_store) =
            self.inner.state.work_pool.existing_runtime_store()
        else {
            return Vec::new();
        };
        let Some(candidate_sessions) = self.owned_session_scope(session_id)
        else {
            return Vec::new();
        };
        let hints = self.owned_verify_hints(&candidate_sessions);
        let task_ids = self.owned_task_ids_for_sessions(
            &rt_store,
            &candidate_sessions,
            &hints,
        );
        work::collect_latest_session_undo_targets(&rt_store, &task_ids)
    }

    /// Host/user-only rollback of verified file mutations back to `target_wal_seq`.
    ///
    /// Strictly invoked by explicit human UI commands — NEVER registered as a
    /// model-callable tool. Verifies `session_id` ownership of `task_id`, rejects
    /// concurrent busy turns, acquires an exclusive RAII workspace Write lease
    /// across rollback and freshness sync, and reuses the single shared
    /// `Arc<RuntimeStore>`.
    pub fn undo_verified_mutation(
        &self,
        session_id: &str,
        task_id: &str,
        target_wal_seq: u64,
    ) -> Result<flowy_agent_store::RollbackReport, String> {
        self.undo_verified_mutation_inner(
            session_id,
            task_id,
            target_wal_seq,
            false,
        )
    }

    /// Host/user-only explicit conflict-preserving rollback.
    ///
    /// Saves a non-destructive sibling backup copy of any externally modified
    /// or unverified `Prepared` file before restoring its pre-image.
    pub fn undo_verified_mutation_preserving_conflicts(
        &self,
        session_id: &str,
        task_id: &str,
        target_wal_seq: u64,
    ) -> Result<flowy_agent_store::RollbackReport, String> {
        self.undo_verified_mutation_inner(
            session_id,
            task_id,
            target_wal_seq,
            true,
        )
    }

    fn undo_verified_mutation_inner(
        &self,
        session_id: &str,
        task_id: &str,
        target_wal_seq: u64,
        preserve_conflicts: bool,
    ) -> Result<flowy_agent_store::RollbackReport, String> {
        let session_id = session_id.trim();
        let candidate_sessions =
            self.owned_session_scope(session_id).ok_or_else(|| {
                format!(
                    "UNDO_SESSION_UNKNOWN: session '{session_id}' does not exist"
                )
            })?;
        let tid = flowy_agent_store::TaskId::new(task_id)
            .map_err(|e| format!("UNDO_INVALID_TASK_ID: {e}"))?;
        let rt_store = self
            .inner
            .state
            .work_pool
            .runtime_store()
            .map_err(str::to_owned)?;
        let hints = self.owned_verify_hints(&candidate_sessions);
        let owned_tasks = self.owned_task_ids_for_sessions(
            &rt_store,
            &candidate_sessions,
            &hints,
        );
        if !owned_tasks.contains(&tid) {
            return Err(format!(
                "UNDO_TASK_NOT_OWNED: task '{task_id}' does not belong to session '{session_id}'"
            ));
        }
        let busy_ids = self.busy_session_ids();
        if candidate_sessions.iter().any(|sid| {
            self.session_status(sid).is_busy()
                || busy_ids.iter().any(|b| b == sid)
        }) {
            return Err(format!(
                "UNDO_SESSION_BUSY: cannot undo while session '{session_id}' or its child work is active"
            ));
        }
        let workspace_root = self
            .resolve_owned_workspace_root_for_task(
                &rt_store,
                &candidate_sessions,
                task_id,
            )
            .ok_or_else(|| {
                format!(
                    "cannot resolve workspace root for rollback task '{task_id}'"
                )
            })?;
        let write_lease = self
            .inner
            .state
            .workspace_locks
            .try_acquire(
                &workspace_root,
                WorkspaceAccessMode::Write,
                session_id,
            )
            .ok_or_else(|| {
                format!(
                    "UNDO_WORKSPACE_BUSY: workspace '{}' has an active lock",
                    workspace_root.display()
                )
            })?;
        // Hold non-blocking exclusive Level-1 `<db>-writer.lock` across
        // explicit rollback and verification freshness sync so concurrent live
        // writers and boot recovery are strictly mutually excluded.
        let writer_guard = rt_store
            .try_lock_writer_exclusive()
            .map_err(|e| format!("UNDO_WRITER_LOCK_FAILED: {e}"))?
            .ok_or_else(|| {
                "UNDO_WRITER_BUSY: another write or recovery operation is in progress"
                    .to_owned()
            })?;
        let result = if preserve_conflicts {
            work::execute_verified_rollback_preserving_conflicts(
                Arc::clone(&rt_store),
                &workspace_root,
                task_id,
                target_wal_seq,
                &writer_guard,
            )
        } else {
            work::execute_verified_rollback(
                Arc::clone(&rt_store),
                &workspace_root,
                task_id,
                target_wal_seq,
                &writer_guard,
            )
        };
        // Reconcile persisted verification freshness even when a multi-step
        // rollback fails closed mid-plan after rolling back earlier WAL steps.
        if let Ok(verify_recs) = rt_store.list_verify_reports_for_task(&tid) {
            for verify_rec in verify_recs {
                let hinted_path = hints
                    .iter()
                    .find(|h| h.run_id == verify_rec.run_id)
                    .map(|h| h.artifact_path.clone());
                if let Some(artifact_path) = work::resolve_report_artifact_path(
                    &rt_store,
                    &verify_rec,
                    Some(&workspace_root),
                    hinted_path.as_deref(),
                ) {
                    let _ = work::evaluate_live_freshness(
                        &rt_store,
                        Some(&workspace_root),
                        &verify_rec,
                        &artifact_path,
                    );
                }
            }
        }
        drop(writer_guard);
        drop(write_lease);
        if result.is_ok() {
            let extra_roots = {
                let eng = lock(&self.inner.engine).clone();
                work::collect_host_workspace_roots(
                    &self.inner.state,
                    eng.as_deref(),
                )
            };
            work::run_post_undo_housekeeping(
                &rt_store,
                &workspace_root,
                &extra_roots,
            );
        }
        self.inner.state.stream_changed(session_id);
        let root_id = self.root_session_id(session_id);
        if root_id != session_id {
            self.inner.state.stream_changed(&root_id);
        }
        result
    }

    fn owned_session_scope(&self, session_id: &str) -> Option<Vec<String>> {
        let trimmed = session_id.trim();
        if trimmed.is_empty() {
            return None;
        }
        let exists_in_live = lock(&self.inner.state.live).contains_key(trimmed);
        let exists_in_engine = lock(&self.inner.engine)
            .as_ref()
            .is_some_and(|eng| eng.session(trimmed).is_some());
        if !exists_in_live && !exists_in_engine {
            return None;
        }
        let mut candidate_sessions = vec![trimmed.to_owned()];
        if self.session_role(trimmed) == SessionRole::Router {
            for child in self.child_works(trimmed) {
                if !candidate_sessions.contains(&child.work_id) {
                    candidate_sessions.push(child.work_id);
                }
            }
        }
        Some(candidate_sessions)
    }

    fn owned_verify_hints(
        &self,
        candidate_sessions: &[String],
    ) -> Vec<work::LatestVerifyRef> {
        let guard = lock(&self.inner.state.latest_verify_refs);
        candidate_sessions
            .iter()
            .filter_map(|sid| guard.get(sid).cloned())
            .collect()
    }

    fn owned_task_ids_for_sessions(
        &self,
        rt_store: &flowy_agent_store::RuntimeStore,
        candidate_sessions: &[String],
        hints: &[work::LatestVerifyRef],
    ) -> Vec<flowy_agent_store::TaskId> {
        let mut task_ids: Vec<flowy_agent_store::TaskId> = Vec::new();
        let mut push_tid = |tid: flowy_agent_store::TaskId| {
            if !task_ids.contains(&tid) {
                task_ids.push(tid);
            }
        };
        for hint in hints {
            push_tid(hint.task_id.clone());
        }
        let engine = lock(&self.inner.engine).clone();
        for sid in candidate_sessions {
            if let Ok(ids) = rt_store.list_task_ids_for_session(sid) {
                for tid in ids {
                    push_tid(tid);
                }
            }
            if let Some(ref eng) = engine
                && let Some(rec) = eng.session(sid)
            {
                for msg in rec.messages.iter().rev() {
                    if msg.role == Role::User {
                        if !msg.id.is_empty()
                            && let Ok(tid) =
                                flowy_agent_store::TaskId::new(&msg.id)
                        {
                            push_tid(tid);
                        }
                        if let Some(turn_id) = msg.turn_id.as_deref()
                            && !turn_id.is_empty()
                            && let Ok(tid) = flowy_agent_store::TaskId::new(
                                format!("turn-{turn_id}"),
                            )
                        {
                            push_tid(tid);
                        }
                    }
                }
            }
        }
        task_ids
    }

    fn resolve_owned_workspace_root_for_task(
        &self,
        rt_store: &flowy_agent_store::RuntimeStore,
        candidate_sessions: &[String],
        task_id: &str,
    ) -> Option<PathBuf> {
        if let Some(hint) = self
            .owned_verify_hints(candidate_sessions)
            .into_iter()
            .find(|h| h.task_id.as_str() == task_id)
        {
            return Some(hint.workspace_root);
        }
        if let Ok(tid) = flowy_agent_store::TaskId::new(task_id)
            && let Ok(Some(item)) = rt_store.get_work_item(&tid)
            && candidate_sessions
                .iter()
                .any(|s| s == item.session_id.as_str())
            && let Some(scope_id) = item.task_scope_id.as_ref()
            && let Ok(Some(scope)) = rt_store.get_task_scope(scope_id)
            && !scope.root_locator.trim().is_empty()
        {
            return Some(PathBuf::from(scope.root_locator));
        }
        let lookup_session_ws = |sid: &str| -> Option<PathBuf> {
            lock(&self.inner.state.live)
                .get(sid)
                .and_then(|live| {
                    live.session_workspace
                        .as_ref()
                        .map(|ws| ws.root.clone())
                        .or_else(|| {
                            live.workspace.as_ref().map(|ws| ws.root.clone())
                        })
                })
                .or_else(|| {
                    lock(&self.inner.engine)
                        .clone()?
                        .session(sid)?
                        .workspace
                        .map(|ws| ws.root)
                })
        };
        if let Ok(tid) = flowy_agent_store::TaskId::new(task_id)
            && let Ok(Some(item)) = rt_store.get_work_item(&tid)
            && candidate_sessions
                .iter()
                .any(|s| s == item.session_id.as_str())
            && let Some(ws) = lookup_session_ws(item.session_id.as_str())
        {
            return Some(ws);
        }
        for sid in candidate_sessions {
            if let Some(ws) = lookup_session_ws(sid) {
                return Some(ws);
            }
        }
        None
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
    fn register_tool_provider(&self, provider: Arc<dyn ToolProvider>) {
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
            self.state
                .approvals
                .invalidate_provider_registration(old_id);
        }
    }

    fn unregister_tool_provider(&self, provider_id: &str) -> bool {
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
        self.state
            .approvals
            .invalidate_provider_registrations(&removed_ids);
        true
    }

    fn session_role(&self, id: &str) -> SessionRole {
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
    fn session_access_mode(&self, id: &str) -> Option<WorkspaceAccessMode> {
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

    fn schedule_pending_router_followups(self: &Arc<Self>) {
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

    fn router_turn_submission_with_fallback(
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

    fn is_initializing(&self) -> bool {
        *lock(&self.state.initializing)
    }

    fn skill_catalog(&self) -> Vec<InstalledSkill> {
        lock(&self.skills).clone()
    }

    fn tool_providers(&self) -> Vec<RegisteredProvider> {
        lock(&self.providers).clone()
    }

    fn can_run_turns(&self) -> bool {
        lock(&self.config).can_run_turns()
    }

    fn root_session_id_for(&self, session_id: &str) -> String {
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
    fn settle_finishing_fence(&self, engine: &Engine, id: &str) {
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

    fn has_busy_session(&self) -> bool {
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

    fn is_session_busy_or_active(&self, id: &str) -> bool {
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

    fn is_session_waiting_for_user(&self, id: &str) -> bool {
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
    fn is_blocking_waiting_for_user(&self, id: &str) -> bool {
        if self.session_role(id) == SessionRole::Router {
            return false;
        }
        self.is_session_waiting_for_user(id)
    }

    /// Count of distinct non-Router work sessions currently executing or holding
    /// an unsettled acceptance claim (combining foreground direct Standard
    /// turns, active queue claims, and still-reaping engine turns, while
    /// excluding lightweight `SessionRole::Router` turns across all 3 sources).
    fn in_flight_work_count(&self) -> usize {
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

    /// Derives the fail-closed [`WorkspaceLockScope`] for `session_id`.
    ///
    /// Fine-grained [`WorkspaceLockScope::TargetFiles`] is enabled ONLY for
    /// `Worker` sessions bound to a shared `SessionOrigin::Project` workspace
    /// with clean, static single-file `expected_write_paths`; all other cases
    /// fail closed to [`WorkspaceLockScope::DirectoryExclusive`].
    fn workspace_lock_scope_for_session(
        &self,
        id: &str,
        cwd: &Path,
        expected_write_paths: &[String],
    ) -> WorkspaceLockScope {
        if expected_write_paths.is_empty() {
            return WorkspaceLockScope::DirectoryExclusive;
        }
        let is_project_worker =
            lock(&self.state.live).get(id).is_some_and(|session| {
                session.role == SessionRole::Worker
                    && matches!(session.origin, SessionOrigin::Project { .. })
            });
        if !is_project_worker {
            return WorkspaceLockScope::DirectoryExclusive;
        }
        WorkspaceLockScope::from_expected_files_in_workspace(
            cwd,
            expected_write_paths,
        )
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
        scope: &WorkspaceLockScope,
    ) {
        let deadline =
            std::time::Instant::now() + std::time::Duration::from_millis(150);
        loop {
            let holders = self
                .state
                .workspace_locks
                .conflicting_holders_for_scope(cwd, mode, scope);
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
            if self.state.workspace_locks.wait_for_release_step_for_scope(
                cwd,
                mode,
                scope,
                remaining.min(std::time::Duration::from_millis(25)),
            ) {
                return;
            }
        }
    }

    /// Resolve the working directory for `session_id` without mutating the
    /// filesystem, matching the exact resolution in `submit_message_targeted_locked`.
    fn session_workspace_path(&self, id: &str) -> Option<PathBuf> {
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
    fn create_background_session_with_role(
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
                flowy_core::fs::create_dir_all(&root).map_err(|error| {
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

/// Internal sentinel returned when a receipt was cancelled/superseded between
/// `queue.bind` and `dispatch` entry. Never surfaced to callers.
const RECEIPT_SUPERSEDED_ERR: &str = "__flowy_receipt_superseded__";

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
        committed_wal_seq: None,
        dynamic_context_tail: None,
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
    let pid = u64::from(std::process::id());
    let pid_bucket = (if cfg!(windows) { pid >> 2 } else { pid }) % 1_000;
    let pid_salt = pid_bucket * 1_000;
    let stamp = now_ms().saturating_mul(1_000_000);
    stamp
        .saturating_add(pid_salt)
        .saturating_add(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| {
            u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
        })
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
