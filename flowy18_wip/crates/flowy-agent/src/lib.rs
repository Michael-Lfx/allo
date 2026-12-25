//! Agent host port. UI depends on this crate only — never on an agent kernel.
//!
//! Turns run through `flowy-agent-core` (pi loop + provider transport) with
//! config from env (`FLOWY_LLM_API_KEY` / `FLOWY_LLM_BASE_URL` /
//! `FLOWY_LLM_MODEL`), Flex BYOK prefs, or local echo when no key is set.
//! Loop events are projected into chat lines for Studio.

mod artifact_source;
mod artifact_store;
mod automation_tools;
mod catalog;
mod config;
mod conversation_artifacts;
pub mod delivery;
mod flex;
mod handle;
mod index;
mod local_path;
#[cfg(all(windows, target_arch = "x86_64"))]
mod managed_shell;
mod model;
mod model_directory;
mod office;
mod office_edit;
mod office_read;
mod office_write;
#[cfg(test)]
use handle::router_tests::common::deck as pptx;
mod projection;
mod publish_tool;
mod route_identity;
pub mod scope;
mod semantic_verify;
mod session_attachments;
mod skill_tools;
mod title;
mod verify;
pub mod web_tools;

pub use artifact_store::{
    ArtifactManifest, ArtifactPreference, ArtifactRecord, ArtifactStore,
    ArtifactUsage, MAX_ARTIFACT_BYTES, MAX_DELIVERY_BYTES, MAX_DELIVERY_FILES,
    MAX_STORE_BYTES, MAX_STORED_ITEMS, PrepareArtifact, PublicationState,
    ViewCopy, can_open_with_default_app,
};
pub use catalog::{CatalogModel, ProviderCatalog};
pub use config::LlmConfig;
pub use flex::FlexProvider;
pub use flowy_agent_core::{
    AcceptanceQueue, AcceptedMessage, AttachmentReference,
    AutomationResultMetadata, AutomationRunOutcome, BranchHeartbeat,
    CURRENT_HISTORY_SCHEMA_VERSION, ContextReference, DeliveryCommit,
    DisambiguationOption, DispatchOrigin, EffectOutcome, EffectVerification,
    ExternalEffectVerifier, FactEntry, FactStatus, FailureClass,
    InvocationTelemetryKind, InvocationTelemetryRecord,
    InvocationTelemetryStatus, Lease, MAX_SESSION_TELEMETRY_RECORDS,
    MAX_SKILL_INVOCATIONS, MessageSource, ObjectVerifyState, PendingCard,
    PendingExternalEffect, PendingRouterFollowup, PermissionMode,
    PreToolDecision, PromptQuote, PromptQuoteRole, PromptSubmission,
    QuestionResultRecord, ReceiptState, RequiredDeliverable, RetryBlockNote,
    RetrySafetyDecision, ScopeConfirmTargetRecord, ScopedFileEditLock,
    SessionOrigin, SessionRole, SessionTurnTracking, SessionTurnUsageIndex,
    SessionWorkspace, SkillInvocationRef, StopHandoffManifest,
    SubmissionAttribution, SubmissionOutcome, TOOL_SEARCH_NAME, ToolCallArgs,
    ToolDefinition, ToolExecutionResult, ToolExposure, ToolPolicyContext,
    ToolProvider, ToolProviderContext, ToolRegistry, ToolRunContext,
    ToolSource, TrackedObject, TrackedObjectKind, TurnScope,
    VisionDowngradeReason, WorkAccessMode, WorkContract,
    WorkspaceTargetCandidate, is_trusted_flowy_origin,
    normalize_vision_image_mime,
    tools::{
        SHELL_CONFIRM_REQUIRED, SandboxAvailability, SandboxBackend,
        SandboxPolicy, ShellPolicyDecision, detect_sandbox_availability,
        evaluate_shell_command, has_reserved_device_component,
        is_windows_reparse_point,
    },
};
pub use flowy_agent_store::{
    ActionReversibility, AssignmentId, AssignmentOutcome, AssignmentPhase,
    BoardTaskId, CheckOutcome, NamedCheckOutcome, PreservedConflictCopy,
    ReportStaleReason, RollbackReport, RouterAssignment, RouterTask,
    RouterTaskChange, RouterTaskCursor, RouterTaskDraft, RouterTaskPage,
    VerifyReportRecord,
};
pub use flowy_skills::{InstallOrigin, InstalledSkill};
pub use handle::automation::automation_scope_is_valid;
pub use handle::automation::context_scope_key as turn_context_scope_key;
pub use handle::automation::stored_context_scope_key as automation_context_scope_key;
pub use handle::{
    AcceptedRun, AgentHandle, AgentUpdate, AgentWorkspace,
    ArmedIsolatedQaPermit, AttentionCapabilities, AttentionItem, AttentionKind,
    AttentionSeverity, AttentionTargetResolution, BoardSessionInput,
    BoardSnapshotInputs, CancelOutcome, CardAction, CardActionOutcome,
    CardSelection, ChatHistoryAnchor, ChatHistoryDirection, ChatHistoryRowKind,
    ChatHistoryWindow, ChatHistoryWindowOutcome, ChatHistoryWindowRequest,
    ChildActivitySnapshot, ChildWorkState, ChildWorkSummary,
    DEFAULT_HISTORY_RETAINED_MAX_TURNS, DEFAULT_HISTORY_WINDOW_MAX_BYTES,
    DEFAULT_HISTORY_WINDOW_TURNS, DEFAULT_ISOLATED_QA_TIMEOUT,
    DispatchWorkResult, FoldBoundary, FoldSectionOutcome, FoldState,
    FollowupScopeBlockReason, FollowupScopeStatus, IsolatedMemoryQaOutcome,
    IsolatedMemoryQaRequest, IsolatedQaDestination, IsolatedQaError,
    IsolatedQaTokenBudget, LiveSessionProgress, LiveSessionProgressSnapshot,
    MAX_ISOLATED_QA_ITEMS, MAX_ISOLATED_QA_MEMORY_CHARS,
    ManagedPlanWriteReceipt, MessageSearchHit, PendingFoldIntent,
    PendingFoldResolution, PreciseSearchResults, PrimaryRouterStatus,
    ReportedContextUsage, RoutedPendingCard, RouterAssignmentAttempt,
    RouterTaskEvidence, RouterTaskRole, ScopedRouterTaskPage,
    SearchStatsSnapshot, SessionDeliverablesSummary, SessionInspectorSnapshot,
    SessionInvocationRecord, SessionSearchHit, SessionSummary,
    SettledSessionResult, StopTarget, StopWorkResult, TaskTarget,
    VerifiedDirectUserMessage, VerifiedSummaryContext, VerifiedUndoTarget,
    WindowReadStats, WorkSearchHit, WorkStageSnapshot, WorkStatus,
    check_isolated_qa_destination_budget, compose_isolated_qa_prompts,
    count_isolated_qa_memory_chars, guard_dispatch_directory_hijack,
    is_plain_text_submission, issue_router_managed_plan_write,
    pending_card_summary_title, render_isolated_qa_memory_block,
    sanitize_user_facing_text, sha256_bytes, write_managed_plan,
};
pub use index::{CURRENT_INDEX_SCHEMA_VERSION, validate_session_index};
pub use local_path::{
    LocalReparseKind, classify_local_reparse, has_unc_or_device_prefix,
    is_link_or_unsafe_reparse, resolve_safe_local_dir, resolve_safe_local_file,
    resolve_safe_parent_dir, strip_verbatim_prefix, strip_verbatim_prefix_str,
};
pub use model::{Model, Plan};
pub use model_directory::{
    CLOUD_TIERS, TierResolution, TierSpec, is_locked, required_level,
    resolve_tier, supports_vision,
};
pub use office_read::{
    MAX_OFFICE_PREVIEW_BYTES, OfficePreviewDocument, OfficePreviewError,
    OfficeSheetTable, parse_office_preview_bytes,
};
pub use projection::{
    ChatHistory, ChatLine, ChatLineRole, FileChangeKind, FileEntry,
    QuestionTurnPhase, QuestionTurnStatus, TurnStatus, VerificationIssue,
};
pub use route_identity::{
    CredentialRefVersion, ROUTE_KEY_VERSION_PREFIX, RouteConfirmationToken,
    RouteKeyError, ServiceRouteDescriptor, SessionRouteStatus,
    canonicalize_route_endpoint, is_valid_canonical_route_key,
    route_keys_match,
};
pub use session_attachments::is_under_managed_attachment_dir;
pub use title::{
    TITLE_MAX_CHARS, clamp_title, fallback_title, strip_markdown_inline,
};
pub use verify::{
    PROVENANCE_INVALID, ResolveOutcome, SAMPLE_DATA_NOTICE,
    provenance_warning_count, resolve_contract_sync, ui_key as verify_ui_key,
};

#[cfg(test)]
extern crate self as flowy_agent;

#[cfg(test)]
mod perf_tests;

#[cfg(test)]
mod artifact_integration_tests;

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
