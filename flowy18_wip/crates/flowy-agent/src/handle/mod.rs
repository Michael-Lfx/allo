//! Agent host port. UI depends on this crate only — never on an agent kernel.
//!
//! Turns run through `flowy-agent-core` (pi loop + provider transport). Chat
//! rows are projected from loop events and persisted next to the structured
//! history, so the UI keeps its snapshot semantics.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use flowy_agent_core::{
    AcceptanceQueue, AcceptedMessage, BranchHeartbeat, DeliveryCommit, Engine,
    EngineConfig, InvocationTelemetryRecord, LoopOutcome,
    MAX_SESSION_TELEMETRY_RECORDS, PendingCard, ReceiptState,
    ScopedFileEditLock, SessionOrigin, SessionRecord, SessionRole,
    StopHandoffManifest, SubmissionOutcome, ToolProvider, TurnObserver,
    TurnState, WorkspaceTargetCandidate, complete_text_with_telemetry,
    tools::{
        ToolGuard, ToolRegistry, pi_shell_definition_for_host,
        register_builtin_tools,
    },
    types::{
        CancelToken, ContentBlock, Message, MessageSource, Role, ToolCallArgs,
    },
};
#[cfg(test)]
use flowy_agent_core::{
    AttachmentReference, ContextReference, PromptSubmission, SessionWorkspace,
    SubmissionAttribution, WorkAccessMode,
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

mod adopt_opus;
mod approval_gate;
mod artifacts;
mod attention;
pub mod automation;
mod board_snapshot;
mod boot;
mod chat_projection;
mod contracts;
mod direct_user_provenance;
mod gate_trace;
mod guardian;
mod guards;
mod history_window;
mod host_state;
mod isolated_memory_qa;
mod live_snapshot;
mod observer;
mod prompt_compiler;
mod prompt_graph;
#[cfg(test)]
mod provider_tests;
mod queue;
mod route_gate;
mod router;
mod router_submission;
mod router_tasks;
#[cfg(test)]
pub mod router_tests;
mod runtime_ops;
mod session_matter;
mod session_queries;
mod sessions;
mod settled_results;
mod submit;
mod target_scope;
#[cfg(test)]
mod tests;
mod verify_and_undo;
mod work;
mod work_events;
mod workspace_lock;

use self::approval_gate::{ApprovedToolGrant, ProviderApprovalBinding};
pub use self::work::{VerifiedSummaryContext, VerifiedUndoTarget};

pub use self::attention::{
    AttentionCapabilities, AttentionItem, AttentionKind, AttentionSeverity,
    AttentionTargetResolution, pending_card_summary_title,
};
pub use self::board_snapshot::{
    BoardSessionInput, BoardSnapshotInputs, SessionInspectorSnapshot,
    WorkStageSnapshot,
};
use self::chat_projection::{
    ArtifactLookup, append_pending_router_followups_for_record,
    append_projected_question_results_for_record, artifact_receipt_key,
    index_receipts_by_owner, take_session_claims, turn_usage_index_for_record,
    verification_receipt_key,
};
pub use self::contracts::{
    AcceptedRun, AgentUpdate, CancelOutcome, CardAction, CardActionOutcome,
    CardSelection, FoldBoundary, FoldSectionOutcome, FoldState,
    FollowupScopeBlockReason, FollowupScopeStatus, MessageSearchHit,
    PendingFoldIntent, PendingFoldResolution, PreciseSearchResults,
    PrimaryRouterStatus, ReportedContextUsage, SearchStatsSnapshot,
    SessionInvocationRecord, SessionSearchHit, SessionSummary, StopTarget,
    TaskTarget, WorkSearchHit, WorkStatus,
};
pub use self::direct_user_provenance::{
    VerifiedDirectUserMessage, is_plain_text_submission, sha256_bytes,
};
#[cfg(test)]
pub use self::guards::read_only_tool_registry;
#[cfg(test)]
pub use self::guards::tool_registry;
use self::guards::tool_target;
pub use self::guards::{
    confined_to, has_reserved_device_component, host_local_write_allowed,
};
pub use self::history_window::{
    ChatHistoryAnchor, ChatHistoryDirection, ChatHistoryRowKind,
    ChatHistoryWindow, ChatHistoryWindowOutcome, ChatHistoryWindowRequest,
    ChildActivitySnapshot, DEFAULT_HISTORY_RETAINED_MAX_TURNS,
    DEFAULT_HISTORY_WINDOW_MAX_BYTES, DEFAULT_HISTORY_WINDOW_TURNS,
    SessionDeliverablesSummary, WindowReadStats,
};
use self::host_state::{
    AcceptedClaim, HostState, LiveSessionState, RegisteredProvider,
    ResumedSubmission, RouterTurnSubmissionContext,
};
#[cfg(test)]
use self::host_state::{AcceptedSubmitHook, WorkerFaultHook};
pub use self::isolated_memory_qa::{
    ArmedIsolatedQaPermit, DEFAULT_ISOLATED_QA_TIMEOUT,
    IsolatedMemoryQaOutcome, IsolatedMemoryQaRequest, IsolatedQaDestination,
    IsolatedQaError, IsolatedQaTokenBudget, MAX_ISOLATED_QA_ITEMS,
    MAX_ISOLATED_QA_MEMORY_CHARS, check_isolated_qa_destination_budget,
    compose_isolated_qa_prompts, count_isolated_qa_memory_chars,
    render_isolated_qa_memory_block,
};
pub use self::live_snapshot::{
    LiveSessionProgress, LiveSessionProgressSnapshot,
};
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
pub use self::router_tasks::{
    RouterAssignmentAttempt, RouterTaskEvidence, RouterTaskRole,
    ScopedRouterTaskPage,
};
use self::session_queries::reported_context_from_record;
use self::sessions::validate_bound_workspace_dir;
pub use self::settled_results::SettledSessionResult;
use self::work::{
    reconcile_partial_work_after_override, submission_committed_in_session,
};
pub use self::work_events::sanitize_user_facing_text;

/// Maximum automatic LLM title attempts per session before falling back
/// permanently to the graceful fallback title (prevents offline retry loops).
const MAX_AUTO_TITLE_ATTEMPTS: u8 = 2;

/// External-only owner of the Tokio [`tokio::runtime::Runtime`].
///
/// Internal spawned tasks hold only `Weak<AgentRuntime>` (which owns a cheap
/// [`tokio::runtime::Handle`]), guaranteeing `Runtime::drop` never executes on
/// a Tokio worker thread when external [`AgentHandle`]s are dropped.
struct RuntimeOwner {
    state: Arc<HostState>,
    engine: Arc<Mutex<Option<Arc<Engine>>>>,
    runtime: Option<tokio::runtime::Runtime>,
}

impl Drop for RuntimeOwner {
    fn drop(&mut self) {
        self.state.shutdown_requested.store(true, Ordering::Release);
        self.state.autonomous_drain.store(false, Ordering::Release);
        self.state.drain_cancel.cancel();
        let _ = self.state.isolated_qa.cancel_all();
        let engine = lock(&self.engine).clone();
        if let Some(engine) = engine {
            engine.cancel_all_active();
        }
        // Shut down the Tokio runtime BEFORE releasing execution authority so
        // no in-flight worker thread from this handle can touch SQLite after
        // the exclusive lock is handed off.
        drop(self.runtime.take());
        self.state.work_pool.release_execution_authority_on_drop();
    }
}

/// Lock ordering invariant (outer -> inner; never acquire in reverse):
/// `accept_drain` -> `dispatch` -> `engine` (clone & release) ->
/// `index_write` -> `live` -> leaf locks (`active`, `active_claims`,
/// `workspace_locks`, `router_inboxes`, `updates`, `tool_args`,
/// `approvals.{approved_tool_calls, pending_provider_approvals, denied_tool_turns, irreversible_write_bypasses}`,
/// `notified_quarantined`, `providers`).
///
/// `providers` is strictly a leaf lock: callers must clone the `Vec` snapshot
/// and release it immediately before invoking any provider callback.
struct AgentRuntime {
    /// The desktop Studio hosts only bound creations and scheduled workers.
    /// Fixed before boot so recovery follows the same rule as foreground send.
    studio_host: bool,
    runtime: tokio::runtime::Handle,
    state: Arc<HostState>,
    engine: Arc<Mutex<Option<Arc<Engine>>>>,
    config: Mutex<LlmConfig>,
    skills: Arc<crate::skill_tools::SkillToolProvider>,
    process_nonce: String,
    next_provider_registration_id: AtomicU64,
    providers: Mutex<Vec<RegisteredProvider>>,
    creation_enabled: AtomicBool,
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

#[cfg(any(test, feature = "test-support"))]
impl Default for AgentHandle {
    fn default() -> Self {
        Self::new(std::env::temp_dir().join("flowy-agent"))
    }
}

impl AgentHandle {
    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn new(store_root: PathBuf) -> Self {
        Self::with_config(store_root, LlmConfig::from_env())
    }

    #[cfg(any(test, feature = "test-support"))]
    #[must_use]
    pub fn with_config(store_root: PathBuf, config: LlmConfig) -> Self {
        let handle = Self::uninitialized(store_root, config);
        handle.initialize();
        handle
    }

    /// Load history, recover artifact groups and clean pending deletions off
    /// the caller's UI thread. Queries remain empty/loading until Initialized.
    #[must_use]
    pub fn for_studio(
        store_root: PathBuf,
        config: LlmConfig,
        background: bool,
    ) -> Self {
        let handle = Self::build_runtime(store_root, config, true);
        if !background {
            handle.initialize();
            return handle;
        }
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

    #[cfg(any(test, feature = "test-support"))]
    fn uninitialized(store_root: PathBuf, config: LlmConfig) -> Self {
        Self::build_runtime(store_root, config, false)
    }

    fn build_runtime(
        store_root: PathBuf,
        config: LlmConfig,
        studio_host: bool,
    ) -> Self {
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
        let skills = Arc::new(
            crate::skill_tools::SkillToolProvider::new(
                Arc::default(),
                store_root,
            )
            .with_runtime(Arc::clone(&state.managed)),
        );
        let engine = Arc::new(Mutex::new(None));
        let owner = Arc::new(RuntimeOwner {
            state: Arc::clone(&state),
            engine: Arc::clone(&engine),
            runtime: Some(runtime),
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
                studio_host,
                runtime: rt_handle,
                state,
                engine,
                config: Mutex::new(config),
                skills: Arc::clone(&skills),
                process_nonce,
                next_provider_registration_id: AtomicU64::new(1),
                providers: Mutex::new(Vec::new()),
                creation_enabled: AtomicBool::new(false),
            }),
            _runtime: owner,
        };
        handle.register_tool_provider(skills);
        handle
    }

    /// Share the desktop worker's live status, including repairs and late Office activation.
    pub fn bind_managed_runtime(&self, service: flowy_runtime::Environment) {
        let _ = self.inner.state.managed.set(service);
    }

    pub fn replace_skill_catalog(&self, skills: Vec<InstalledSkill>) {
        *lock(&self.inner.skills.catalog) = skills.into();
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

    /// Mount or remove the opus tools. The host turns this on from preferences.
    pub fn set_creation_enabled(&self, enabled: bool) {
        let was_enabled =
            self.inner.creation_enabled.swap(enabled, Ordering::AcqRel);
        if enabled {
            let path =
                flowy_creation_tools::catalog_path(&self.inner.state.root);
            self.register_tool_provider(Arc::new(
                flowy_creation_tools::CreationToolProvider::new(path),
            ));
            if self.inner.studio_host
                && !was_enabled
                && !self.is_initializing()
                && !*lock(&self.inner.state.load_failed)
            {
                let runtime = self.inner.clone();
                self.inner.runtime.spawn(async move {
                    runtime.kick_autonomous_drain();
                    runtime.schedule_pending_card_resolutions();
                    runtime.schedule_pending_router_followups();
                });
            }
        } else {
            let _ = self.unregister_tool_provider("creation");
        }
    }

    #[must_use]
    pub fn creation_enabled(&self) -> bool {
        self.inner.creation_enabled.load(Ordering::Acquire)
    }

    #[must_use]
    pub fn creation_catalog_path(&self) -> std::path::PathBuf {
        flowy_creation_tools::catalog_path(&self.inner.state.root)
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
        self.inner.skill_catalog().to_vec()
    }

    /// Trigger a best-effort, cooldown-throttled TLS prewarm for the active
    /// live LLM gateway origin on the background Tokio runtime.
    pub fn prewarm_connection(&self) {
        let base_url = {
            let config = lock(&self.inner.config);
            config
                .uses_live()
                .then(|| config.base_url.clone())
                .filter(|url| !url.trim().is_empty())
        };
        if let Some(base_url) = base_url {
            self.inner.runtime.spawn(async move {
                let _ = flowy_agent_core::prewarm_llm_origin(&base_url).await;
            });
        }
    }

    pub fn apply_config(&self, config: LlmConfig) -> Result<(), &'static str> {
        self.apply_config_and_route(
            config,
            route_gate::RouteConfigUpdate::KeepCurrent,
        )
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
}

/// Internal sentinel returned when a receipt was cancelled/superseded between
/// `queue.bind` and `dispatch` entry. Never surfaced to callers.
const RECEIPT_SUPERSEDED_ERR: &str = "__flowy_receipt_superseded__";

fn engine_config(config: &LlmConfig, cwd: &Path) -> EngineConfig {
    EngineConfig {
        route: model_route(config),
        api_key: config.api_key.clone(),
        system: String::new(),
        // Only a concrete creation, automation or scoped Worker turn supplies tools.
        registry: ToolRegistry::new(),
        cwd: Some(cwd.display().to_string()),
        todos: None,
        delivery_committer: None,
        work_contract: None,
        pre_tool_hook: None,
        pre_activated_tools: Vec::new(),
        committed_wal_seq: None,
        ledger_seq: None,
        project_session_id: None,
        dynamic_context_tail: None,
        folded_through_user_message_id: None,
        outbound_context_scope: None,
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

#[cfg(test)]
fn open_existing_test_runtime_db(
    root: &std::path::Path,
) -> rusqlite::Connection {
    let path = root.join("runtime.sqlite");
    let db_path = flowy_core::persistence::windows_extended_path(&path);
    let flags = rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE
        | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX;
    #[expect(
        clippy::disallowed_methods,
        reason = "test SQLite fault-injection gateway on the normalized, isolated database path"
    )]
    rusqlite::Connection::open_with_flags(db_path, flags).unwrap()
}

#[cfg(test)]
fn evict_terminal_receipts(root: &std::path::Path, keep: usize) {
    let conn = open_existing_test_runtime_db(root);
    conn.create_scalar_function(
        "flowy_store_writer_version",
        0,
        rusqlite::functions::FunctionFlags::SQLITE_UTF8
            | rusqlite::functions::FunctionFlags::SQLITE_INNOCUOUS,
        |_| Ok(i64::from(flowy_agent_store::CURRENT_SCHEMA_VERSION)),
    )
    .unwrap();
    conn.execute("DELETE FROM receipt_snapshots WHERE seq IN (
        SELECT seq FROM receipt_snapshots WHERE status IN ('completed','cancelled')
        AND (assignment_id IS NULL OR json_extract(body,'$.acknowledged')=1)
        ORDER BY seq DESC LIMIT -1 OFFSET ?1)", [keep]).unwrap();
}
