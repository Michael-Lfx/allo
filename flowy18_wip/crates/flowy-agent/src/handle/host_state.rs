//! In-memory host session state, deferred terminal status slots, and Router submission caches.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use flowy_agent_core::{
    AttachmentReference, BranchHeartbeat, ContextReference,
    InvocationTelemetryRecord, PromptSubmission, SessionOrigin, SessionRole,
    SessionWorkspace, SkillInvocationRef, SubmissionAttribution, ToolProvider,
    TurnScope, WorkAccessMode,
    types::{CancelToken, MessageSource},
};

use crate::artifact_store::ArtifactStore;
use crate::index::AgentWorkspace;
use crate::projection::{ChatProjection, TurnStatus};

#[cfg(test)]
use super::ACCEPTED_RELEASE_BASE_MS;
use super::approval_gate::ApprovalGate;
use super::route_gate::{ActiveServiceRoute, ConfirmedSessionRoute};
use super::workspace_lock::WorkspaceLockTable;
use super::{
    ACCEPTED_LEASE_MS, AgentUpdate, DEFAULT_MAX_CONCURRENT_WORKS, guards, lock,
    work, work_events,
};

pub(super) struct LiveSessionState {
    pub(super) projection: ChatProjection,
    pub(super) title: String,
    pub(super) titled: bool,
    pub(super) pinned: bool,
    pub(super) archived: bool,
    /// A sidecar title request is still needed for this session.
    pub(super) auto_title_pending: bool,
    /// Guards against spawning duplicate concurrent title requests.
    pub(super) auto_title_in_flight: bool,
    /// Total sidecar title attempts already dispatched for this session.
    pub(super) auto_title_attempts: u8,
    /// Cancels the in-flight title request on stop or manual rename.
    pub(super) title_signal: CancelToken,
    pub(super) status: TurnStatus,
    pub(super) updated_at: u64,
    pub(super) turn_started_at: Option<u64>,
    pub(super) workspace: Option<AgentWorkspace>,
    pub(super) origin: SessionOrigin,
    pub(super) session_workspace: Option<SessionWorkspace>,
    pub(super) heartbeat: Option<BranchHeartbeat>,
    pub(super) role: SessionRole,
    pub(super) root_session_id: Option<String>,
    pub(super) access_mode: WorkAccessMode,
    /// True while the current turn is a background host event (`[WorkEventBatch]` / `SystemEvent`).
    pub(super) active_turn_is_internal: bool,
    /// Non-busy status captured before an internal turn so transient failures restore cleanly.
    pub(super) active_turn_prev_status: Option<TurnStatus>,
    /// Canonical card key (`verify:...` / `artifact:...`) -> originating dispatch `receipt_id`.
    pub(super) card_receipts: BTreeMap<String, String>,
    /// Dispatch `receipt_id` for the currently active (or latest) Worker turn.
    pub(super) active_dispatch_receipt_id: Option<String>,
    /// Persisted/projected canonical service route key (`v1:<sha256>`) for this session.
    pub(super) last_route_key: Option<String>,
    /// Persisted/projected root-session local memory `matter` subject ID.
    pub(super) matter_id: Option<String>,
    /// Runtime service epoch in which this session was freshly created live
    /// (`None` for sessions restored from disk).
    pub(super) created_in_service_epoch: Option<u64>,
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
pub(super) struct RouterTurnSubmissionContext {
    pub(super) inherited_skills: Vec<SkillInvocationRef>,
    pub(super) context_references: Vec<ContextReference>,
    pub(super) authorized_attachments: Vec<AttachmentReference>,
}

impl RouterTurnSubmissionContext {
    pub(super) const fn is_empty(&self) -> bool {
        self.inherited_skills.is_empty()
            && self.context_references.is_empty()
            && self.authorized_attachments.is_empty()
    }
}

pub(super) struct ResumedSubmission {
    pub(super) approved_shell: Option<flowy_agent_core::ApprovedShellCall>,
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
    /// Expanded `TargetFiles` write targets carried across a `ScopeConfirm`
    /// card approval resume so narrow file locking is preserved without
    /// silently escalating to `DirectoryExclusive`.
    pub(super) scoped_write_targets: Vec<String>,
    /// Verified durable per-turn workspace/origin scope carried when dequeuing
    /// a `PendingRouterFollowup`.
    pub(super) turn_scope: Option<TurnScope>,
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
            approved_shell: None,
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
            scoped_write_targets: Vec::new(),
            turn_scope: None,
        }
    }
}

#[derive(Clone)]
pub(super) struct RegisteredProvider {
    pub(super) registration_id: u64,
    pub(super) provider: Arc<dyn ToolProvider>,
    pub(super) cached_router_hint: Option<String>,
}

#[derive(Clone)]
pub(super) struct AcceptedClaim {
    pub(super) receipt_id: String,
    pub(super) attempt_id: String,
    pub(super) session_id: String,
    pub(super) submission_id: String,
    pub(super) attempts: u32,
    pub(super) expected_task_version: Option<u32>,
    pub(super) expected_deliverables:
        Vec<flowy_agent_core::RequiredDeliverable>,
    pub(super) expected_write_paths: Vec<String>,
    pub(super) dependency_context: Option<work::DependencyContext>,
    pub(super) attribution: SubmissionAttribution,
    pub(super) structured_submission: Option<PromptSubmission>,
    pub(super) heartbeat_cancel: CancelToken,
}

#[cfg(test)]
pub(super) type AcceptedSubmitHook = Arc<dyn Fn(&str) + Send + Sync>;

#[cfg(test)]
pub(super) type WorkerFaultHook =
    Arc<dyn Fn(&str, &str) -> Result<(), &'static str> + Send + Sync>;

#[cfg(test)]
pub(super) type DispatchStageHook = Arc<dyn Fn() + Send + Sync>;

#[cfg(test)]
pub(super) type WriteHookObserver = Arc<
    dyn Fn(
            flowy_agent_core::tools::GuardedWriteHook,
        ) -> flowy_agent_core::tools::GuardedWriteHook
        + Send
        + Sync,
>;

#[derive(Clone, Debug)]
pub(super) struct DeferredTerminalSlot {
    generation: u64,
    status: Option<TurnStatus>,
}

/// Process-local runtime permission state for one root session.
///
/// Boot restores only the chosen mode. Folder and file grants are ephemeral.
#[derive(Clone, Debug, Default)]
pub(super) struct SessionPermissionRuntime {
    pub(super) effective_mode: flowy_agent_core::PermissionMode,
    pub(super) permission_epoch: u64,
    pub(super) authorized_external_roots: std::collections::BTreeSet<PathBuf>,
    attached_files: std::collections::BTreeSet<String>,
}

/// Rejects overbroad external folder grants such as filesystem roots (`/` or
/// `C:\`) or the user's home directory root (`~`).
pub(super) fn is_overbroad_external_root(path: &Path) -> bool {
    let clean = crate::local_path::strip_verbatim_prefix(path);
    if clean.parent().is_none() {
        return true;
    }
    if let Some(home) = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
    {
        let clean_home = crate::local_path::strip_verbatim_prefix(&home);
        if crate::handle::guards::normalize_cwd_key(&clean)
            == crate::handle::guards::normalize_cwd_key(&clean_home)
        {
            return true;
        }
    }
    false
}

/// Runtime-only opt-in. No claim, account or budget survives a restart.
pub(super) struct WorkReadDelegation {
    pub(super) permits: Arc<tokio::sync::Semaphore>,
    pub(super) reads: AtomicU64,
    #[cfg(test)]
    pub(super) before_read: OnceLock<Arc<dyn Fn() + Send + Sync>>,
    #[cfg(test)]
    pub(super) first_verified_reads: OnceLock<Arc<AtomicUsize>>,
    pub(super) meter: Arc<flowy_agent_core::transport::read_delegate::Meter>,
    pub(super) service_epoch: u64,
    pub(super) route_revision: u64,
    pub(super) leases: Mutex<HashMap<String, std::sync::Weak<CancelToken>>>,
}

pub(super) struct HostState {
    pub(super) read_delegation: Mutex<Option<Arc<WorkReadDelegation>>>,
    pub(super) guardian: super::guardian::Guardian,
    pub(super) external_tickets:
        Mutex<HashMap<String, (String, String, String)>>,
    pub(super) managed:
        std::sync::Arc<std::sync::OnceLock<flowy_runtime::Environment>>,
    pub(super) root: PathBuf,
    pub(super) live: Mutex<HashMap<String, LiveSessionState>>,
    /// Bounded incremental turn-boundary & origin-turn index cache for windowed
    /// chat history reads. Strict leaf lock (entries are moved out in O(1) and
    /// returned afterward; never held alongside `live` or `engine`).
    pub(super) window_cache: Mutex<super::history_window::HistoryWindowCache>,
    /// File-tool arguments held between `tool_start` and `tool_end`, keyed by
    /// session and call id, so the change card never re-reads the file.
    pub(super) tool_args: Mutex<HashMap<String, serde_json::Value>>,
    /// Per-call wall-clock start instants for correlated millisecond duration telemetry.
    pub(super) tool_started_at: Mutex<HashMap<String, std::time::Instant>>,
    /// Bounded live telemetry tail for in-flight turns per session (cleared on
    /// durable commit/settlement so durable + live reads never duplicate).
    pub(super) live_telemetry:
        Mutex<HashMap<String, Vec<InvocationTelemetryRecord>>>,
    /// Monotonic counter bumped whenever any telemetry record is pushed live,
    /// allowing UI diagnostics caches to detect updates without locking.
    pub(super) telemetry_revision: AtomicU64,
    /// Changes independently of context and telemetry on durable plan writes.
    pub(super) router_task_revision: AtomicU64,
    /// Monotonic revision bumped whenever sessions, messages, artifacts,
    /// skills, fold boundaries, or service epochs mutate, enabling lock-free
    /// cache validation for Quick Search.
    pub(super) search_revision: AtomicU64,
    /// Cumulative search invocation and workload counters (strictly relaxed
    /// atomics; zero lock overhead).
    pub(super) search_precise_calls: AtomicU64,
    pub(super) search_sessions_calls: AtomicU64,
    pub(super) search_deletion_plan_fs_checks: AtomicU64,
    pub(super) search_workers_materialized: AtomicU64,
    pub(super) search_lines_scanned: AtomicU64,
    /// Owned approval sub-state encapsulating the four leaf approval mutexes
    /// (`approved_tool_calls`, `pending_provider_approvals`, `denied_tool_turns`,
    /// `irreversible_write_bypasses`).
    pub(super) approvals: ApprovalGate,
    /// Per-root-session runtime permission mode (reset on sign-out),
    /// monotonic `permission_epoch`, and session-scoped authorized external folders.
    pub(super) session_permissions:
        Mutex<HashMap<String, SessionPermissionRuntime>>,
    pub(super) active: Mutex<Option<String>>,
    /// Active acceptance receipt claims keyed by `receipt_id`.
    pub(super) active_claims: Mutex<HashMap<String, AcceptedClaim>>,
    /// Consecutive unstarted pre-start storage rollback counts per ordinary
    /// receipt ID, capping unstarted rollbacks so persistent storage faults
    /// still consume durable retry budget and terminate cleanly. Strict leaf lock.
    pub(super) unstarted_storage_rollbacks: Mutex<HashMap<String, u32>>,
    /// Normalized directory-level read/write leases across all running turns.
    pub(super) workspace_locks: WorkspaceLockTable,
    /// Persistent 4-slot homogeneous Work pool & Wave 0 SQLite bounded queue.
    pub(super) work_pool: Arc<work::WorkPoolCoordinator>,
    /// In-memory hint mapping `session_id` -> latest persisted `VerifyReportRecord`
    /// coordinates (strict leaf lock; falls back to `RuntimeStore` across restarts).
    pub(super) latest_verify_refs:
        Mutex<HashMap<String, work::LatestVerifyRef>>,
    /// Monotonic turn generation counter keying `deferred_terminal_statuses`
    /// so a delayed Turn 1 `DeferredTerminalGuard::drop` can never pop or flush
    /// Turn 2's deferred status slot.
    next_turn_generation: AtomicU64,
    /// Terminal `TurnStatus` staged by `UiObserver` until `submit_message` finishes
    /// post-turn commits (`commit_worker_question_result`, `finish_accepted_if_owned`,
    /// `settle_announcement`) so callers never observe idle before summary/claim settlement.
    pub(super) deferred_terminal_statuses:
        Mutex<HashMap<String, DeferredTerminalSlot>>,
    /// Per-Router bounded memory inbox for coalescing Worker terminal events.
    /// Strict leaf lock.
    pub(super) router_inboxes: Mutex<HashMap<String, work_events::RouterInbox>>,
    /// Bounded recent Router turn submission scopes keyed by
    /// `(router_id, submission_id)` for Router-to-Worker inheritance and card
    /// resumes. Strict leaf lock.
    pub(super) router_turn_submissions:
        Mutex<VecDeque<(String, String, RouterTurnSubmissionContext)>>,
    pub(super) max_concurrent_works: AtomicUsize,
    pub(super) accepted_lease_ms: AtomicU64,
    #[cfg(test)]
    pub(super) accepted_release_base_ms: AtomicU64,
    #[cfg(test)]
    pub(super) rollback_reserve_override_bytes: AtomicU64,
    pub(super) autonomous_drain: AtomicBool,
    pub(super) shutdown_requested: AtomicBool,
    pub(super) plan_pass: Mutex<Option<bool>>,
    pub(super) drain_wakeup_scheduled: AtomicBool,
    /// Epoch ms deadline of the currently scheduled drain backoff sleep (`0` = none).
    pub(super) drain_sleep_until_ms: AtomicU64,
    pub(super) drain_cancel: CancelToken,
    /// Latest registered task version per Worker (`work_id` -> `version`)
    /// consulted by `PreToolHook` before mutating tools run. Strict leaf lock.
    pub(super) worker_task_versions: Mutex<HashMap<String, u32>>,
    /// The generation prevents a late monitor from revoking a newer turn.
    pub(super) write_fences:
        Mutex<HashMap<String, (u64, flowy_agent_core::tools::WriteFence)>>,
    #[cfg(test)]
    pub(super) write_hook_observer: Mutex<Option<WriteHookObserver>>,
    /// Worker `(session_id, submission_id)` runs invalidated by predecessor
    /// revision before commit; consumed post-turn to re-queue cleanly without
    /// surfacing `DeliveryFailed` or emitting stale Worker events.
    dependency_requeues: Mutex<std::collections::HashSet<(String, String)>>,
    /// Sessions currently unwinding from `DEPENDENCY_SUPERSEDED` at commit
    /// time so `observer::finished` suppresses error banners before post-turn cleanup.
    pub(super) dependency_requeue_sessions:
        Mutex<std::collections::HashSet<String>>,
    #[cfg(test)]
    pub(super) before_accepted_bind_hook: Mutex<Option<AcceptedSubmitHook>>,
    #[cfg(test)]
    pub(super) before_accepted_submit_hook: Mutex<Option<AcceptedSubmitHook>>,
    #[cfg(test)]
    pub(super) before_worker_strict_enqueue_hook:
        Mutex<Option<WorkerFaultHook>>,
    #[cfg(test)]
    pub(super) after_worker_strict_enqueue_before_ledger_hook:
        Mutex<Option<WorkerFaultHook>>,
    #[cfg(test)]
    pub(super) before_revise_enqueue_hook: Mutex<Option<WorkerFaultHook>>,
    #[cfg(test)]
    pub(super) before_card_resume_submit_hook: Mutex<Option<WorkerFaultHook>>,
    #[cfg(test)]
    pub(super) before_dispatch_live_lock_hook: Mutex<Option<DispatchStageHook>>,
    #[cfg(test)]
    pub(super) before_ambiguous_candidate_verify_hook:
        Mutex<Option<DispatchStageHook>>,
    #[cfg(test)]
    pub(super) after_first_child_deleted_hook: Mutex<Option<WorkerFaultHook>>,
    /// Deterministic fault injection for the direct work-result fallback:
    /// nonzero consumes one injected failure before committing any result.
    #[cfg(test)]
    pub(super) fallback_failures_remaining: AtomicUsize,
    #[cfg(test)]
    pub(super) fallback_calls: AtomicUsize,
    /// Host/test verifier consulted before retrying an unknown mutating external effect.
    pub(super) external_effect_verifier:
        Mutex<Option<flowy_agent_core::ExternalEffectVerifier>>,
    pub(super) workspace_for_new_sessions: Mutex<Option<AgentWorkspace>>,
    pub(super) origin_for_new_sessions: Mutex<SessionOrigin>,
    pub(super) artifact_store: OnceLock<ArtifactStore>,
    /// Verified host account, absent while signed out or switching.
    pub(super) automation_account: Mutex<Option<String>>,
    /// Backs the Worker automation tools; `None` hides them.
    pub(super) automation:
        Mutex<Option<Arc<flowy_automation::AutomationService>>>,
    /// Read-only knowledge entry bodies keyed by `entry_id`, consulted only
    /// when the user explicitly `@`-mentions a `ContextReference::KnowledgeEntry`.
    pub(super) knowledge_bodies: Mutex<Arc<HashMap<String, String>>>,
    pub(super) initializing: Mutex<bool>,
    pub(super) context_generation: AtomicU64,
    /// Monotonic service boundary epoch bumped on sign-out / account switch.
    pub(super) service_epoch: AtomicU64,
    /// Monotonic route transition revision bumped on ANY service route change
    /// (including `None -> A`, `A -> None`, `A -> B`, or sign-out).
    pub(super) route_revision: AtomicU64,
    /// Active verified host service route identity (leaf lock).
    pub(super) active_route: Mutex<ActiveServiceRoute>,
    /// Explicitly confirmed session routes keyed by `root_session_id` (leaf lock).
    pub(super) confirmed_session_routes:
        Mutex<HashMap<String, ConfirmedSessionRoute>>,
    /// Runtime `service_epoch` recorded when each session's currently running
    /// turn started so `UiObserver` drops late callbacks from superseded epochs.
    pub(super) active_turn_service_epochs: Mutex<HashMap<String, u64>>,
    /// Bounded in-memory attestation of direct plain-text user submissions on
    /// root Router sessions (strict leaf lock; never persisted).
    pub(super) direct_user_provenance:
        Mutex<super::direct_user_provenance::DirectUserProvenanceStore>,
    /// Single-flight gate for explicit isolated one-shot memory Q&A (leaf lock).
    pub(super) isolated_qa: super::isolated_memory_qa::IsolatedQaGate,
    pub(super) semantic_verify_enabled: AtomicBool,
    /// Network master switch for the built-in web tools (default on).
    pub(super) web_tools_enabled: Arc<AtomicBool>,
    /// Built on first use so constructing the host never builds HTTP clients.
    web_search_router: OnceLock<Arc<crate::web_tools::SearchRouter>>,
    /// Fetch service for `web_fetch`, built on first use.
    web_fetch_host: crate::web_tools::fetch::host::FetchHost,
    pub(super) updates: Mutex<VecDeque<AgentUpdate>>,
    pub(super) notified_quarantined: Mutex<BTreeSet<String>>,
    pub(super) load_failed: Mutex<bool>,
    pub(super) history_unavailable: Mutex<bool>,
    pub(super) accept_drain: Mutex<()>,
    pub(super) dispatch: Mutex<()>,
    pub(super) index_write: Mutex<()>,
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
    pub(super) const INITIAL_SERVICE_EPOCH: u64 = 1;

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

    pub(super) fn new(
        root: PathBuf,
        artifact_store: Option<ArtifactStore>,
    ) -> Self {
        let store_slot = OnceLock::new();
        if let Some(store) = artifact_store {
            let _ = store_slot.set(store);
        }
        Self {
            managed: Arc::default(),
            root: root.clone(),
            live: Mutex::new(HashMap::new()),
            window_cache: Mutex::new(
                super::history_window::HistoryWindowCache::new(),
            ),
            tool_args: Mutex::new(HashMap::new()),
            tool_started_at: Mutex::new(HashMap::new()),
            live_telemetry: Mutex::new(HashMap::new()),
            telemetry_revision: AtomicU64::new(0),
            router_task_revision: AtomicU64::new(0),
            search_revision: AtomicU64::new(1),
            search_precise_calls: AtomicU64::new(0),
            search_sessions_calls: AtomicU64::new(0),
            search_deletion_plan_fs_checks: AtomicU64::new(0),
            search_workers_materialized: AtomicU64::new(0),
            search_lines_scanned: AtomicU64::new(0),
            approvals: ApprovalGate::new(),
            session_permissions: Mutex::new(HashMap::new()),
            guardian: super::guardian::Guardian::default(),
            external_tickets: Mutex::default(),
            active: Mutex::new(None),
            active_claims: Mutex::new(HashMap::new()),
            unstarted_storage_rollbacks: Mutex::new(HashMap::new()),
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
            #[cfg(test)]
            rollback_reserve_override_bytes: AtomicU64::new(0),
            autonomous_drain: AtomicBool::new(false),
            read_delegation: Mutex::new(None),
            shutdown_requested: AtomicBool::new(false),
            plan_pass: Mutex::new(None),
            drain_wakeup_scheduled: AtomicBool::new(false),
            drain_sleep_until_ms: AtomicU64::new(0),
            drain_cancel: CancelToken::new(),
            worker_task_versions: Mutex::new(HashMap::new()),
            write_fences: Mutex::new(HashMap::new()),
            #[cfg(test)]
            write_hook_observer: Mutex::new(None),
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
        fallback_failures_remaining: AtomicUsize::new(0),
        #[cfg(test)]
        fallback_calls: AtomicUsize::new(0),
            #[cfg(test)]
            before_card_resume_submit_hook: Mutex::new(None),
            #[cfg(test)]
            before_dispatch_live_lock_hook: Mutex::new(None),
            #[cfg(test)]
            before_ambiguous_candidate_verify_hook: Mutex::new(None),
            #[cfg(test)]
            after_first_child_deleted_hook: Mutex::new(None),
            external_effect_verifier: Mutex::new(None),
            workspace_for_new_sessions: Mutex::new(None),
            origin_for_new_sessions: Mutex::new(SessionOrigin::Unknown),
            artifact_store: store_slot,
            automation_account: Mutex::new(None),
            automation: Mutex::new(None),
            knowledge_bodies: Mutex::new(Arc::new(HashMap::new())),
            initializing: Mutex::new(true),
            context_generation: AtomicU64::new(0),
            service_epoch: AtomicU64::new(Self::INITIAL_SERVICE_EPOCH),
            route_revision: AtomicU64::new(1),
            active_route: Mutex::new(ActiveServiceRoute::Unconfigured),
            confirmed_session_routes: Mutex::new(HashMap::new()),
            active_turn_service_epochs: Mutex::new(HashMap::new()),
            direct_user_provenance: Mutex::new(
                super::direct_user_provenance::DirectUserProvenanceStore::default(),
            ),
            isolated_qa: super::isolated_memory_qa::IsolatedQaGate::default(),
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

    pub(super) fn arm_deferred_terminal_status(&self, session_id: &str) -> u64 {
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

    pub(super) fn stage_deferred_terminal_status(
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

    pub(super) fn clear_deferred_terminal_status(&self, session_id: &str) {
        lock(&self.deferred_terminal_statuses).remove(session_id);
    }

    pub(super) fn is_deferred_completed(&self, session_id: &str) -> bool {
        matches!(
            lock(&self.deferred_terminal_statuses)
                .get(session_id)
                .and_then(|slot| slot.status.as_ref()),
            Some(TurnStatus::Completed)
        )
    }

    pub(super) fn is_in_deferred_error_window(&self, session_id: &str) -> bool {
        matches!(
            lock(&self.deferred_terminal_statuses)
                .get(session_id)
                .map(|slot| slot.status.as_ref()),
            Some(None | Some(TurnStatus::Error { .. } | TurnStatus::Stopped))
        )
    }

    pub(super) fn clear_deferred_error_slot(&self, session_id: &str) {
        let mut deferred = lock(&self.deferred_terminal_statuses);
        if matches!(
            deferred.get(session_id).map(|slot| slot.status.as_ref()),
            Some(None | Some(TurnStatus::Error { .. } | TurnStatus::Stopped))
        ) {
            deferred.remove(session_id);
        }
    }

    pub(super) fn flush_deferred_terminal_status_for_generation(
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

    pub(super) fn router_tasks_changed(&self) {
        self.router_task_revision.fetch_add(1, Ordering::Release);
        self.push_update(AgentUpdate::Sessions);
    }

    pub(super) fn bump_search_revision(&self) {
        self.search_revision.fetch_add(1, Ordering::Release);
    }

    pub(super) fn push_update(&self, update: AgentUpdate) {
        self.bump_search_revision();
        lock(&self.updates).push_back(update);
    }

    pub(super) fn stream_changed(&self, session: &str) {
        let mut updates = lock(&self.updates);
        if !updates.iter().any(|update| matches!(update, AgentUpdate::Session { id } if id == session)) {
            updates.push_back(AgentUpdate::Session { id: session.to_owned() });
        }
    }

    pub(super) fn report_storage_error(&self) {
        tracing::error!(
            target: "flowy.storage",
            operation = "report session storage failure",
            root = %self.root.display(),
            "session storage failure reached the UI"
        );
        self.push_update(AgentUpdate::StorageError);
    }

    pub(super) fn record_router_turn_submission(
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

    pub(super) fn router_turn_submission(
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

    pub(super) fn effective_permission_mode(
        &self,
        root_session_id: &str,
    ) -> flowy_agent_core::PermissionMode {
        lock(&self.session_permissions)
            .get(root_session_id)
            .map_or(flowy_agent_core::PermissionMode::Auto, |rt| {
                rt.effective_mode.normalized()
            })
    }

    pub(super) fn permission_epoch(&self, root_session_id: &str) -> u64 {
        lock(&self.session_permissions)
            .get(root_session_id)
            .map_or(0, |rt| rt.permission_epoch)
    }

    pub(super) fn set_runtime_permission_mode(
        &self,
        root_session_id: &str,
        mode: flowy_agent_core::PermissionMode,
    ) -> u64 {
        let normalized = mode.normalized();
        let mut map = lock(&self.session_permissions);
        let entry = map.entry(root_session_id.to_owned()).or_default();
        entry.effective_mode = normalized;
        entry.permission_epoch = entry.permission_epoch.saturating_add(1);
        if !normalized.is_full_access() {
            entry.authorized_external_roots.clear();
            entry.attached_files.clear();
        }
        let epoch = entry.permission_epoch;
        drop(map);
        epoch
    }

    pub(super) fn authorize_external_root(
        &self,
        root_session_id: &str,
        dir: &Path,
    ) -> Result<PathBuf, &'static str> {
        let resolved = crate::handle::guards::resolve_deepest_ancestor(dir);
        if is_overbroad_external_root(&resolved) {
            return Err("notice.external_root_too_broad");
        }
        let mut map = lock(&self.session_permissions);
        let entry = map.entry(root_session_id.to_owned()).or_default();
        entry.authorized_external_roots.insert(resolved.clone());
        drop(map);
        Ok(resolved)
    }

    /// Only a direct, non-staged attachment can authorize the exact file.
    /// A pasted snippet, a reference or a sibling never inherits access.
    pub(super) fn attach_user_files(
        &self,
        root: &str,
        input: &flowy_agent_core::PromptSubmission,
        epoch: u64,
    ) {
        let files: Vec<_> = input
            .attachments
            .iter()
            .filter(|a| !a.staged)
            .filter_map(|a| {
                crate::local_path::resolve_safe_local_file(a.path.to_str()?)
            })
            .map(|p| crate::handle::guards::normalize_cwd_key(&p))
            .collect();
        if files.is_empty() {
            return;
        }
        let mut map = lock(&self.session_permissions);
        if self
            .service_epoch
            .load(std::sync::atomic::Ordering::Acquire)
            == epoch
        {
            map.entry(root.to_owned())
                .or_default()
                .attached_files
                .extend(files);
        }
    }

    pub(super) fn is_authorized_external_path(
        &self,
        root_session_id: &str,
        raw_path: &str,
    ) -> bool {
        let map = lock(&self.session_permissions);
        let Some(entry) = map.get(root_session_id) else {
            return false;
        };
        let attached = entry.attached_files.contains(
            &crate::handle::guards::normalize_cwd_key(Path::new(raw_path)),
        );
        let roots = entry.authorized_external_roots.clone();
        drop(map);
        attached
            || roots
                .iter()
                .any(|root| crate::handle::guards::confined_to(root, raw_path))
    }

    pub(super) fn clear_all_session_permissions(&self) {
        lock(&self.session_permissions).clear();
        self.guardian.clear();
        lock(&self.external_tickets).clear();
    }
}
