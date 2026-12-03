//! Agent runtime lifecycle, per-conversation runtime registration, and skill management.
pub(crate) mod runtime_state;
pub mod agent_eval;
pub mod archiving_completer;
pub mod agent_trace;
pub mod artifact_store;
pub mod boot_process_reaper;
pub mod runtime_handle;
// Rendering page-fetch adapter for knowledge URL sources. The implementation
// consumes the application-owned Browser Session Hub and keeps the knowledge
// crate browser-platform-free.
#[cfg(feature = "browser-use")]
pub mod browser_fetcher;
pub mod capability;
pub mod cc_switch;
pub mod course_outline_loop;
pub mod factory;
pub mod goal_bridge;
pub(crate) mod goal_probe;
pub(crate) mod idle_scanner;
pub(crate) mod shutdown_signal;
pub mod auxiliary_provider;
pub mod extraction_scanner;
/// 冒烟瞬断注入 provider（e4）：smoke content 档模拟「代理掐流两次再恢复」
/// 的注入面；计数器恒 0 = 纯透传，生产不装配（无 feature 门——smoke 命令
/// 在无 test-support 的常规依赖面上取用）。
pub mod flaky_provider;
/// 教练循环回放缝（la2 R-b 探针）：draft 工具文本协议 + 批草稿内核 +
/// finish 门整批复核——生产教练路径零改动（模块头注载全）。
pub mod coach_loop_replay;
pub mod knowledge_completer;
pub mod knowledge_retrieval;
pub mod knowledge_writeback;
pub mod learning_completer;
pub mod learning_course;
/// 同上下文评审循环回放缝（la1 探针）：draft 工具协议的手工穿线循环 +
/// smoke 臂的 provider 装配。零凭据依赖（provider 注入）、零生产路径改动。
pub mod learning_review_loop;
pub mod lesson_content_loop;
pub(crate) mod learning_loop;
pub(crate) mod loop_core;
pub mod meeting_sink;
#[cfg(feature = "managed-search")]
pub mod managed_search;
#[cfg(feature = "managed-search")]
pub mod managed_web;
pub mod manager;
pub mod nomi_session_persistence;
pub mod one_shot;
pub(crate) mod persistence;
pub mod protocol;
pub mod registry;
pub mod routes;
pub(crate) mod services;
pub mod session;
pub mod runtime_registry;
pub mod conversation_title_completer;
pub mod terminal_title_completer;
pub mod catalog_bridge;
pub mod types;
pub mod tool_policy;
mod voice_tool_policy;
pub use voice_tool_policy::voice_confirmation_summary;
pub use tool_policy::*;

// ── Agent-layer re-exports (the seam) ──────────────────────────────────────
// Backend crates reach the agent (nomi-*) layer ONLY through nomifun-ai-agent.
// When the agent layer is later extracted into its own repo, these re-exports
// become the single integration surface.
pub use nomi_agent::companion_tools::CompanionMemorySink;
pub use nomi_agent::companion_tools::{CompanionSkillSink, CreateCompanionSkillTool, SkillListing};
pub use nomi_agent::summon_tools::{SummonContextSink, SummonProposalSink};
pub use nomi_agent::cron_tools::{CronJobSummary, CronSink};
pub use nomi_agent::meeting_tools::{
    MeetingListenContextSink, MeetingListenContributor, MeetingSessionSummary, MeetingSink,
    MeetingTranscriptHit, MEETING_TOOL_NAMES,
};
pub use nomi_agent::ssh_backend::{
    RemoteCommandOutput, RemoteFileStat, SshBackend, SshBackendProvider, SshLeaseRelease,
    SshSessionBinding, SshSessionLease,
};
pub use nomi_agent::requirement_tools::RequirementSink;
pub use nomi_agent::SearchProviderBinding;
pub use nomi_agent::ExtractCoordinatorBinding;
pub use nomi_agent::{
    set_observation_telemetry_hook, ObservationTelemetryRecord,
};

/// Host-selected mode for the private managed extraction fallback.
///
/// This type lives on the backend-to-agent seam so non-managed-search builds
/// can still construct the host capability profile without depending on the
/// optional `flowy-web` implementation crate.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum ManagedExtractMode {
    #[default]
    Disabled,
    EvidenceBacked,
}
pub use nomi_config;
pub use nomi_types;
pub use nomi_providers::{
    FlowyProxyAttribution, current_flowy_billing_turn_id, current_flowy_chat_session_id,
    with_flowy_billing_turn_id, with_flowy_chat_session_id, with_flowy_proxy_attribution,
};
// `LlmProvider` trait 名随缝外露（la1 loop-replay 臂）：nomifun-app 的 smoke
// 臂要给 `replay_review_loop` 传 `&dyn LlmProvider`——backend 对 agent 层的
// nomi-* 直依赖禁令不变，类型名经本 crate 转手（知识面先例同构）。
pub use nomi_providers::LlmProvider;

pub use agent_eval::{
    eval_run_workspace_label, suite_business_label, EvalCaseTurnUsage, EvalLab, EvalQualityCase,
    EvalQualityReport, EvalQualitySink, EvalSessionBridge, OpenEvalCaseSession, RecordEvalCaseTurn,
};
pub use agent_trace::{
    AgentTraceHub, BuildInfo, set_build_info, ObservationIds, ObservationRecorder, ProjectedTurn, SessionObservationList,
    TraceApiError, session_observation_call_dto, session_observation_list_dto,
    session_observation_turn_dto, DEFAULT_SESSION_OBSERVATION_LIST_LIMIT,
    DEVELOPER_MODE_PREF_KEY, MAX_SESSION_OBSERVATION_LIST_LIMIT, classify_session_kind,
};
pub use runtime_state::AgentRuntimeState;
pub use boot_process_reaper::{
    AgentProcessReapReport, ConversationProcessReapVerdict, reap_orphan_agent_processes,
};
#[cfg(any(test, feature = "test-support"))]
pub use runtime_handle::MockAgentRuntime;
pub use runtime_handle::{
    AgentRuntimeControl, AgentRuntimeHandle, SystemResourceNoticeDelivery,
};
pub use capability::skill_manager::{
    AcpSkillManager, SkillDefinition, SkillIndex, build_skills_index_text, prepare_first_message_with_skills_index,
};
pub use capability::{
    ExtractionTrigger, LightweightTurnReviewer, PostTurnHook, PostTurnReviewHook, PreTurnHook,
    ProactiveSessionExtractor, SessionEndContext, SessionEndHook, SessionEndReason,
    SessionLifecycleCoordinator, TurnContext, WorkSessionEndHook,
};
pub use auxiliary_provider::AuxiliaryClientFactory;
pub use extraction_scanner::start_session_extraction_scanner;
pub use manager::acp::PoiPrefetchHook;
pub use manager::nomi::agent::goal_slash_commands;
pub use factory::provider_config::{
    one_shot_completion, resolve_provider_config, streaming_completion, streaming_completion_no_thinking,
    streaming_completion_text_or_reasoning, user_message, DeltaKind,
};
pub use one_shot::{OneShotDeps, OneShotTool, OneShotTurnRequest, one_shot_handler, run_one_shot_turn};
pub use factory::{
    AgentFactoryDeps, CompanionPromptProvider, CompanionSummonProvider,
    build_agent_factory,
};
#[cfg(feature = "browser-use")]
pub use factory::browser_lane::{
    BrowserLaneBinding, BrowserLaneClientProvider, BrowserLaneClientProviderSlot,
    BrowserOwnerLeaseGuard, TrustedBrowserRuntimeContext,
};
pub use idle_scanner::start_idle_scanner;
#[cfg(feature = "browser-use")]
pub use browser_fetcher::BrowserFetcher;
pub use knowledge_completer::LiveKnowledgeCompleter;
pub use knowledge_completer::{resolve_default_model, resolve_flowy_cloud_model};
pub use learning_completer::LiveLearningCompleter;
/// la2 教练循环探针缝（smoke coach-loop-replay 臂）：循环驱动器 + provider
/// 装配缝 + 读数（词表常量随模块引用）。
pub use coach_loop_replay::{
    resolve_loop_provider, replay_coach_loop, CoachLoopReplayReadout, CoachTurnStat,
    COACH_LOOP_MAX_TURNS,
};
pub use course_outline_loop::LiveCourseOutlineAgentEngine;
pub use lesson_content_loop::{LiveLessonContentAgentEngine, lesson_rounds_file_observer};
pub use knowledge_retrieval::LiveKnowledgeRetrievalSink;
pub use knowledge_writeback::LiveKnowledgeWritebackSink;
pub use learning_course::LiveLearningCourseSink;
pub use meeting_sink::{LiveMeetingListenContextSink, LiveMeetingSink};
#[cfg(feature = "managed-search")]
pub use managed_search::ManagedSearchHandle;
#[cfg(feature = "managed-search")]
pub use managed_web::ManagedWebHandle;
pub use conversation_title_completer::{ConversationTitleCompleter, LiveConversationTitleCompleter};
pub use nomi_session_persistence::{
    NomiPlainTextTurn, NomiSessionForkMode, NomiSessionForkOutcome, NomiSessionForkRequest,
    NomiSessionPersistence, NomiSessionResetOutcome, NomiSessionRewindOutcome,
};
pub use terminal_title_completer::LiveTerminalTitleCompleter;
pub use nomifun_api_types::{
    AcpBuildExtra, AcpModelInfo, NomiBuildExtra, OpenClawBuildExtra, OpenClawGatewayConfig, RemoteBuildExtra,
    SlashCommandItem,
};
pub use persistence::AcpSessionSyncService;
pub use protocol::events::{
    AcpPermissionEventData, AcpPermissionOptionKind, AcpToolCallKind, AgentStreamEvent, FinishEventData, TurnStopReason,
};
pub use protocol::send_error::AgentSendError;
pub use registry::{AgentRegistry, UnavailableReason};
pub use routes::{
    AgentRouterState, RemoteAgentRouterState, agent_routes, eval_routes, remote_agent_routes,
};
pub use services::AgentService;
pub use services::RemoteAgentService;
pub use runtime_registry::{AgentRuntimeRegistry, InMemoryAgentRuntimeRegistry};
