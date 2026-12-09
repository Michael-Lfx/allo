//! All HTTP request/response DTOs shared across the API surface.
mod agent_eval;
mod acp;
pub mod app_server;
mod agent_build_extra;
mod agent_discovery;
mod agent_error;
mod agent_execution;
mod agent_execution_template;
mod auth;
mod channel;
mod cloud;
mod cloud_billing;
mod cloud_im;
mod expert_catalog;
mod campaign;
mod tv_show;
mod vimax_skill_hub;
mod generation_template;
mod vimax;
mod briefing;
mod confirmation;
mod connection_test;
mod conversation;
mod cron;
mod custom_agent;
mod extension;
mod file;
mod goal;
mod idmm;
mod insights;
mod knowledge;
mod legacy_import;
mod lifecycle;
mod managed_model;
mod mcp;
mod mcp_declarations;
pub mod dispatch_target;
mod media;
pub mod model_capability;
pub mod model_catalog;
pub mod model_task;
mod models_dev;
mod office;
mod poi;
mod provider;
mod provider_connection;
mod provider_model;
mod preset;
mod presentation;
mod remote_agent;
mod requirement;
mod response;
mod serde_util;
mod secret;
mod shell;
mod skill;
mod session_observation;
mod system;
mod mcp_bridge;
mod terminal;
mod tool_policy;
mod webhook;
mod websocket;
pub mod voice;

pub use agent_eval::{
    AgentQualityAck, AgentQualityBadcaseRequest, AgentQualityPromotedItem, AgentQualityRunRequest,
    EvalArtifactView, EvalBusinessMatrixRow, EvalBusinessReport, EvalBusinessTaskReport,
    EvalCaseFlip, EvalCaseTraceView, EvalCaseView, EvalCategoryView, EvalRunDiffView,
    EvalRunListItem, EvalRunView, EvalScorerView, EvalSuiteDescriptor, EvalSummaryView,
    EvalTrajectoryEventView, ImportEvalPackRequest, ImportEvalPackResponse,
    PullEvalDatasetResponse, StartEvalRunRequest,
};
pub use acp::{
    AcpHealthCheckRequest, AcpHealthCheckResponse, AgentModeResponse,
    GetModelInfoResponse, ModelInfoEntry, ModelInfoPayload,
    SetModeRequest, SetModelRequest, SideQuestionRequest, SideQuestionResponse,
    TryConnectCustomAgentRequest, TryConnectCustomAgentResponse, WorkspaceBrowseQuery,
    WorkspaceEntry,
};
pub use app_server::{
    APP_SERVER_EXPERT_PACK_FORMAT, AppServerAgentDetail, AppServerAgentSummary,
    AppServerCompatibilityStatus,
    AppServerCompatibilityTriple, AppServerConfigMcpRejectionView, AppServerConfigMcpServerView,
    AppServerConfigMcpView, AppServerConfigMemoryView, AppServerConfigProviderView,
    AppServerConfigView, AppServerMcpSourceView,
    AppServerResourceConnector, AppServerResourceManifest, AppServerResourcePersona,
    AppServerResourceSkill,
    AppServerConnectorDetail, AppServerConnectorCallResult, AppServerConnectorProbeResult,
    AppServerConnectorCredential, AppServerConnectorRegistration, AppServerConnectorStatus,
    AppServerConnectorStatusView,
    AppServerConnectorSummary, AppServerCredentialField, AppServerCredentialMode,
    AppServerCredentialStatus, AppServerLocalizedString,
    AppServerConnectorTool,
    AppServerExpertAssetKind, AppServerExpertAssetRef, AppServerExpertConnectorRef,
    AppServerExpertModel, AppServerExpertModelRef,
    AppServerExpertPack, AppServerExpertPackKind, AppServerExpertPersona,
    AppServerExpertProvenance, AppServerExpertRuntimeBinding, AppServerExpertSkillRef,
    AppServerExpertTeamPack, AppServerExpertToolPolicy,
    AppServerImportAssetList, AppServerImportComponent, AppServerImportDetail,
    AppServerImportRequest, AppServerImportResult, AppServerImportSourceKind,
    AppServerImportSummary, AppServerInstallComponent, AppServerInstallOutcome,
    AppServerInstallRequest,
    AppServerInstallReplaceResult,
    AppServerInstallResult, AppServerInstallState, AppServerInstallStatus,
    AppServerLocalizedText,
    AppServerMarketplaceAddRequest, AppServerMarketplaceDetail, AppServerMarketplaceEntry,
    AppServerMarketplaceEntrySnapshot,
    AppServerMarketplaceRefreshResult, AppServerMarketplaceRemoveResult,
    AppServerMarketplaceSourceKind, AppServerMarketplaceSummary,
    AppServerMarketSettings, AppServerMarketSettingsPatch, AppServerMarketSweepFailure,
    AppServerMarketSweepReport,
    AppServerModelList, AppServerModelSummary,
    AppServerOAuthStartResult, AppServerOAuthStatusView,
    AppServerSkillDeleteResult, AppServerSkillDetail, AppServerSkillFile, AppServerSkillFileList,
    AppServerSkillSummary,
    AppServerStoreInstallResult,
    AppServerStoreCategoriesResponse, AppServerStoreCategoryItem, AppServerStoreItem,
    AppServerStoreList, AppServerTeamDetail, AppServerTeamSummary,
};
pub use agent_build_extra::{
    AcpBuildExtra, AcpModelInfo, MoaSettings, MoaSlotSetting, NomiBuildExtra, NomiGoalSpec,
    OpenClawBuildExtra, OpenClawGatewayConfig, RemoteBuildExtra, SessionMcpServer,
    SessionMcpTransport, SlashCommandItem, SlashCommandOrigin, SummonConfig,
};
pub use agent_discovery::{
    AgentEnvEntry, AgentHandshake, AgentMetadata, AgentSource, AgentSourceInfo, BehaviorPolicy,
};
pub use agent_error::{
    AgentErrorCode, AgentErrorOwnership, AgentErrorResolution, AgentErrorResolutionKind,
    AgentErrorResolutionTarget, AgentStreamErrorData,
};
pub use agent_execution::{
    ActiveSubagent, AddExecutionStepsRequest, AdoptExecutionStepOutputRequest,
    AdjustAgentExecutionRequest, AgentExecution,
    AgentExecutionChangedEvent, AgentExecutionDetail, AgentExecutionEvent,
    AgentExecutionEventsQuery, AnswerExecutionDecisionRequest, ConfigureExecutionStepRequest,
    CreateAgentExecutionRequest, ExecutionAttempt,
    ExecutionModelPool, ExecutionModelRef, ExecutionParticipant, ExecutionStep,
    ExecutionStepDependency, ExecutionStepProfile, JudgeAggregation, LoopStopPolicy,
    ParticipantCapability, ParticipantConstraints, PlannedExecution, PlannedExecutionStep,
    ReassignExecutionStepRequest, RenameAgentExecutionRequest, ReplanAgentExecutionRequest,
    RetryExecutionStepRequest, SteerExecutionStepRequest, StepControlPolicy,
    UpdateExecutionStepRequest, VerificationPolicy, VersionedAgentExecutionCommand,
};
pub use agent_execution_template::{
    AgentExecutionTemplate, AgentExecutionTemplateDetail,
    AgentExecutionTemplateParticipant, AgentExecutionTemplateParticipantInput,
    CreateAgentExecutionTemplateRequest, CreateExecutionFromTemplateRequest,
    UpdateAgentExecutionTemplateRequest,
};
pub use preset::{
    AgentPreference, CreatePresetRequest, CreatePresetTagRequest, ImportPresetsRequest,
    ImportPresetsResult, KnowledgeBaseBinding, ModelPreference, PresetImportError,
    PresetKnowledgePolicy, PresetOverrides, PresetResponse, PresetSource, PresetTagDimension,
    PresetTagResponse, PresetTarget, ResolvePresetRequest, ResolvedPresetSnapshot,
    SetPresetStateRequest, SkillBinding, UpdatePresetRequest, UpdatePresetTagRequest,
};
pub use presentation::{
    PRESENTATION_CAPABILITY_STATUS_EVENT, PresentationCancelResponse, PresentationCapabilityStatus,
    PresentationCapabilityView, PresentationInstallFailure, PresentationInstallProgress,
    PresentationInstallRequest, PresentationInstallResponse, PresentationInstallStage,
    PresentationUninstallResponse,
};
pub use auth::{
    AuthStatusResponse, ChangePasswordRequest, ChangeUsernameRequest, ChangeUsernameResponse, LoginRequest,
    LoginResponse, PublicUser, QrLoginRequest, RefreshResponse, RefreshTokenRequest, UserInfoResponse,
    WebuiChangePasswordRequest, WebuiChangeUsernameRequest, WebuiChangeUsernameResponse,
    WebuiGenerateQrTokenResponse, WebuiResetPasswordResponse, WsTokenResponse,
};
pub use channel::{
    ApprovePairingRequest, BridgeResponse, CHANNEL_OWNER_DOMAIN_COMPANION,
    CHANNEL_OWNER_DOMAIN_CUSTOMER_SERVICE, ChannelSessionResponse, ChannelUserResponse,
    DisablePluginRequest, EnablePluginRequest, EnablePluginResponse, PairingRequestResponse,
    PairingRequestedPayload,
    PluginStatusChangedPayload, PluginStatusResponse, RejectPairingRequest, RevokeUserRequest,
    SyncChannelSettingsRequest, TestPluginExtraConfig, TestPluginRequest, TestPluginResponse,
    UserAuthorizedPayload,
};
pub use cloud::{
    CloudDeviceActivationRetryResponse, CloudDeviceActivationStatusResponse,
    CloudLoginContinueRequest, CloudLoginFailedResponse, CloudLoginInput,
    CloudLoginPendingResponse, CloudLoginStartRequest, CloudLoginStartResponse,
    CloudLoginSuccessResponse, CloudServerSettingsResponse, CloudSyncModelsResponse,
    CloudWebsiteEntryResponse, CloudWhoamiResponse, UpdateCloudNicknameRequest,
    UpdateCloudServerSettingsRequest,
    VideoGrowthEvent, VideoGrowthEventBatchRequest, VideoGrowthEventBatchResponse,
    VideoGrowthMetricsResponse,
};
pub use cloud_billing::{
    normalize_cloud_billing_pay_channel, CloudBillingAirwallexSession, CloudBillingCoupon,
    CloudBillingCouponList, CloudBillingCreateOrderRequest, CloudBillingCreditPack,
    CloudBillingCurrency, CloudBillingOrder, CloudBillingPaymentChannel, CloudBillingPaymentInfo,
    CloudBillingPlan, CLOUD_BILLING_CHANNEL_AIRWALLEX, CLOUD_BILLING_CHANNEL_WECHATPAY,
};
pub use cloud_im::{
    CloudImAttachmentPayload, CloudImConversation, CloudImLogUploadResponse, CloudImMessage,
    CloudImMessageList, CloudImReadRequest, CloudImSendMessageRequest,
};
pub use expert_catalog::{
    ExpertDetail, ExpertInstallIndex, ExpertInstallResponse, ExpertListResponse, ExpertSummary, ExpertText,
};
pub use campaign::{
    CampaignCarouselItem, CampaignCarouselResponse, CampaignDetail, CampaignListResponse,
    CampaignPhase, CampaignSummary,
};
pub use tv_show::{
    TvShowAuthor, TvShowLikeResponse, TvShowListResponse, TvShowPublishRequest,
    TvShowPublishResponse, TvShowPublishSessionRequest, TvShowVideo,
};
pub use vimax_skill_hub::{
    VimaxCloudSkill, VimaxCloudSkillInstallResponse, VimaxCloudSkillLikeResponse,
    VimaxCloudSkillListResponse, VimaxCloudSkillPublishLocalRequest,
    VimaxCloudSkillPublishRequest, VimaxCloudSkillPublishResponse, VimaxSkillAuthor,
};
pub use generation_template::{
    GenerationTemplateAsset, GenerationTemplateAuthor, GenerationTemplateDetail,
    GenerationTemplateEventRequest, GenerationTemplateListItem, GenerationTemplateListResponse,
    GenerationTemplateModelIntent, GenerationTemplatePrompt, GenerationTemplatePublishRequest,
    GenerationTemplateSlot, GenerationTemplateTarget,
};
pub use vimax::{VimaxSessionListResponse, VimaxSessionSummary};
pub use briefing::{
    BriefingCreateRequest, BriefingModelsRequest, BriefingSessionListResponse, BriefingSessionSummary,
};
pub use confirmation::{
    ApprovalCheckQuery, ApprovalCheckResponse, ConfirmRequest, ConfirmationListResponse,
};
pub use connection_test::TestBedrockConnectionRequest;
pub use conversation::{
    ActiveCountResponse, CloneConversationRequest, ForkConversationRequest, ConversationArtifactKind,
    ConversationArtifactListResponse, ConversationArtifactResponse, ConversationArtifactStatus,
    ConversationListResponse, ConversationMcpStatus, ConversationMcpStatusKind,
    ConversationResponse, ConversationRuntimeStateKind,
    ConversationRuntimeSummary, CreateConversationRequest, ListConversationsQuery,
    EditResubmitReceiptState, EditResubmitStateResponse, CodingTurnRollbackAvailability,
    CodingTurnRollbackResponse, ListMessagesQuery, MessageListResponse, MessageResponse, MessageSearchItem,
    MessageSearchResponse, SearchMessagesQuery, SendMessageRequest, SendMessageResponse,
    UpdateConversationArtifactRequest, UpdateConversationRequest, VoiceBoundMessageRequest,
};
pub use cron::{
    CreateCronJobRequest, CronAgentConfigDto, CronJobExecutedEvent, CronJobMetadataDto,
    CronJobRemovedPayload, CronJobResponse, CronJobRunResponse, CronJobStateDto, CronScheduleDto,
    HasSkillResponse, ListCronJobsQuery, RunNowResponse,
    SaveCronSkillRequest, UpdateCronJobRequest,
};
pub use custom_agent::{
    CustomAgentAdvancedOverrides, CustomAgentUpsertRequest, DeleteCustomAgentResponse, SetEnabledRequest,
};
pub use extension::{
    DisableExtensionRequest, EnableExtensionRequest, ExtensionSummaryResponse, GetI18nRequest,
    GetPermissionsRequest, GetRiskLevelRequest, HubExtensionListItem,
    HubOperationResponse, HubUpdateInfo, InstallExtensionRequest, PermissionDetailResponse,
    PermissionSummaryResponse,
};
pub use file::{
    BrowseDirectoryQuery, BrowseDirectoryResponse, BrowseEntry, CancelZipRequest, CopyFilesRequest,
    CreateDirectoryRequest,
    CopyFilesResponse, FetchRemoteImageRequest,
    FileChangeInfoResponse, FileMetadataResponse, FileWatchRequest, GetFileMetadataRequest,
    GetImageBase64Request, ListWorkspaceFilesRequest,
    ReadFileRequest, RemoveEntryRequest, RenameRequest, RenameResponse, SnapshotBaselineRequest,
    SnapshotCompareResponse, SnapshotDiscardRequest, SnapshotInfoResponse, SnapshotMode,
    SnapshotStageRequest, SnapshotWorkspaceRequest, WorkspaceFlatFileResponse,
    WorkspaceOfficeWatchRequest, WriteFileRequest, ZipFileEntry, ZipRequest,
};
pub use goal::{GoalActionRequest, GoalContractDto, GoalStatusResponse};
pub use idmm::{
    BlockedBehavior, BudgetConfig, BypassModelRef, CategoryMode, CategoryRules, DecisionStrategy,
    DecisionWatchConfig, FaultWatchConfig, IdmmBinding, IdmmConfig, IdmmRunState, IdmmSettings, IdmmState,
    IdmmTargetKind, InterventionRecord, ModelFailoverConfig, OpenQuestionRule, OptionRule,
    PermissionRule, ScanScope, SetIdmmRequest, Tendency, WakeStrategy, WatchBase, WatchTier,
};
pub use insights::{
    InsightsContributionStatusResponse, InsightsFlushResponse, InsightsResetOutboxRequest,
    InsightsResetOutboxResponse, UpdateInsightsContributionRequest,
};
pub use knowledge::{
    CreateKnowledgeTagRequest, KnowledgeDocumentImportResult, KnowledgeDocumentImportStatus, KnowledgeLocalSyncError,
    KnowledgeLocalSyncState, KnowledgeLocalSyncSummary, KnowledgeMountInfo,
    KnowledgeSource, KnowledgeSourceEntry, KnowledgeSourceMode, KnowledgeTag,
    ReorderKnowledgeTagsRequest, UpdateKnowledgeTagRequest,
};
pub use legacy_import::{LegacyImportPhase, LegacyImportPreview, LegacyImportReport};
pub use lifecycle::{
    GitHubReleaseAsset, PackSupportLogsRequest, SupportLogsPackResponse, SystemInfoResponse,
    UpdateCheckRequest,
    UpdateCheckResult, UpdateReleaseInfo, UpdateWorkDirRequest, UpdateWorkDirResponse,
    ReplaceWorkDirRelocationRequest, RuntimeCapabilities, RuntimeKind,
    WorkDirChangeState, WorkDirChangeStatus, WorkDirRecreatedStatus, WorkDirRelocationBackup,
    WorkDirRelocationCalculationMode, WorkDirRelocationErrorClass,
    WorkDirRelocationOperation, WorkDirRelocationOperationState,
    WorkDirRelocationResponse,
};
pub use managed_model::{
    ManagedModel, ManagedModelHealthBatchResult, ManagedModelHealthErrorKind,
    ManagedModelHealthResult, ManagedModelHealthStatus, ManagedModelServiceAvailability,
    ManagedModelServiceStatus, SetManagedModelEnabledRequest,
    SetManagedModelServiceEnabledRequest,
};
pub use mcp::{
    BatchImportMcpServersRequest, CreateMcpServerRequest, DetectedMcpServerEntry,
    DetectedMcpServerResponse, ImportMcpServerRequest, McpActivationResponse, McpAuthMethod,
    McpConnectionTestErrorCode, McpConnectionTestResult, McpServerId, McpServerResponse,
    McpTestByIdResponse, McpToolResponse, McpTransport, OAuthCheckStatusRequest, OAuthLoginRequest,
    OAuthLoginResponse, OAuthLogoutRequest, OAuthStatusResponse, TestMcpConnectionRequest,
    UpdateMcpServerRequest,
};
pub use mcp::oauth_state;
pub use mcp_declarations::{
    MAX_DECLARATION_KEY_LEN, MAX_STARTUP_TIMEOUT_MS, MAX_TOOL_TIMEOUT_MS, MIN_STARTUP_TIMEOUT_MS,
    MIN_TOOL_TIMEOUT_MS, McpSourceEditError, NomiMcpDeclarationRejection, NomiMcpDeclarations,
    ResolvedNomiMcpServer, set_server_enabled_in_source,
};
pub use media::{
    MediaCreditsCheckinRecords, MediaCreditsCheckinRecord, MediaCreditsUsageByType,
    MediaCreditsUsageTypeItem, MediaCreditsUsageBucket, valid_credits_month,
    MediaCreditsCheckinRequest, MediaCreditsCheckinResponse, MediaCreditsResponse,
    MediaModelListResponse, MediaModelOption, MediaSettingsResponse, MediaTurnCreditUsage,
    MediaTurnCreditUsageCall, MediaWorkflowHistoryItem, MediaWorkflowHistoryResponse,
    UpdateMediaSettingsRequest,
};
pub use model_capability::{infer_generation_capabilities, infer_model_modalities};
pub use dispatch_target::{resolve_dispatch_target, DispatchTarget, RequestShape};
pub use model_catalog::{resolve_models, CatalogModelRef, ResolveModelsRequest, ResolveModelsResponse};
pub use model_task::{
    derive_tasks_and_traits, ModelProfile, ModelProfileKeyRequest, ModelProfileUpsertRequest,
    ModelTask, ModelTrait, ProfileSource,
};
pub use models_dev::{
    ModelsDevLookupQuery, ModelsDevLookupResponse, ModelsDevRefreshRequest, ModelsDevSearchHit,
    ModelsDevSearchQuery, ModelsDevSearchResponse, ModelsDevStatusResponse, build_catalog_params,
    catalog_context_from_params, catalog_to_tasks_traits, resolve_effective_tasks_traits,
    resolve_model_modalities,
};
pub use office::{
    is_preview_capability, DetectStarOfficeRequest,
    GetSnapshotContentRequest, ListSnapshotsRequest,
    PreviewHistoryTargetDto, PreviewSnapshotInfoDto, PreviewState, PreviewStatusEvent,
    PreviewUrlResponse, SaveSnapshotRequest, SnapshotContentResponse, StarOfficeDetectResponse,
    StartPreviewRequest, StopPreviewRequest, PREVIEW_CAPABILITY_BYTES, PREVIEW_CAPABILITY_HEX_LEN,
};
pub use poi::{
    PoiPinRequest, PoiSettingsResponse, PoiStarterListQuery, PoiStarterListResponse,
    PoiStarterResponse, PoiStatusResponse, PoiTopicListResponse, PoiTopicResponse,
    PoiTopicStatusRequest, UpdatePoiSettingsRequest,
};
pub use provider::{
    BedrockAuthMethod, BedrockConfig, CloneProviderRequest, CreateProviderRequest,
    DetectProtocolRequest, DetectedProtocol, DetectionSuggestion, FetchModelsAnonymousRequest,
    FetchModelsRequest, FetchModelsResponse, FetchedModelProfile, HealthStatus, KeyTestResult,
    ModelHealthStatus, ModelInfo, ModelType, MultiKeyResult, ProtocolDetectionResponse,
    ProviderHealthCheckErrorKind, ProviderHealthCheckRequest, ProviderHealthCheckResponse,
    ProviderResponse, SuggestionType, UpdateProviderRequest,
};
pub use provider_connection::{ProviderConnectionResponse, UpsertProviderConnectionRequest};
pub use provider_model::{
    CreateProviderModelRequest, ProviderModelKeyRequest, ProviderModelResponse,
    UpdateProviderModelRequest,
};
pub use remote_agent::{
    CreateRemoteAgentRequest, HandshakeResponse, RemoteAgentListItem, RemoteAgentResponse,
    TestRemoteAgentConnectionRequest, UpdateRemoteAgentRequest,
};
pub use requirement::{
    AttachmentDto, AutoWorkConfigRequest, AutoWorkRunState, AutoWorkState, AutoWorkTargetKind,
    BatchDeleteRequest, BatchDeleteResponse, BoardResponse, CompleteRequest, CreateRequirementRequest,
    ListRequirementsQuery, NewAttachmentRef, Requirement, RequirementDeletedPayload, RequirementStatus,
    ResumeTagRequest, TagPausedPayload, TagSummary, UpdateRequirementRequest, UpdateStatusRequest,
};
pub use response::{ApiResponse, ErrorResponse};
pub use secret::{RegisterSecretRequest, SecretListItem};
pub use shell::{
    CheckToolInstalledRequest, CheckToolInstalledResponse, DeepgramSpeechToTextConfig,
    OpenAISpeechToTextConfig, OpenExternalRequest, OpenFileRequest, OpenFolderWithRequest,
    CopyFileRequest, ShowItemInFolderRequest, SpeechToTextConfig, SpeechToTextProvider,
    SpeechToTextResult,
    TEXT_TO_SPEECH_PREFERENCE_KEY, TextToSpeechConfig, ToolType, TtsApiRequest,
};
pub use session_observation::{
    ObservationSummaryDto, RecorderHealthDto, SessionObservationBuildDto, SessionObservationCallDto,
    SessionObservationEventDto, SessionObservationExportDto, SessionObservationExportTurnDto,
    SessionObservationGapDto, SessionObservationListDto, SessionObservationPrefixReuseDto,
    SessionObservationRequestMessageViewDto, SessionObservationRequestSummaryDto, SessionObservationResponseSummaryDto,
    SessionObservationTimelineEventDto, SessionObservationTokenUsageDto, SessionObservationToolDto,
    SessionObservationTurnDto,
};
pub use skill::{
    AddExternalPathRequest, BuiltinAutoSkillResponse, ExportSkillRequest,
    ExternalSkillSourceResponse, ImportSkillRequest, ImportSkillResponse, MaterializeSkillsRequest,
    MaterializeSkillsResponse, MaterializedSkillRef, NamedPathResponse, ReadPresetRuleRequest,
    ReadBuiltinResourceRequest, ReadSkillInfoRequest, ReadSkillInfoResponse,
    RemoveExternalPathRequest, ScanForSkillsRequest, ScanForSkillsResponse, ScannedSkillResponse,
    SetSkillTagsRequest, SkillCatalogItemResponse, SkillCatalogResponse, SkillCatalogSource, SkillId,
    SkillHubMarketCategoryItem, SkillHubMarketCategoriesResponse, SkillHubMarketContentSource,
    SkillHubMarketItem, SkillHubMarketQueryRequest, SkillHubMarketQueryResponse, SkillHubMarketSort,
    SkillHubMarketSource,
    SkillHubMarketSubCategory, SkillListItemResponse, SkillMarketInstallMode, SkillMarketInstallStatus,
    SkillMarketItemResponse,
    SkillMarketMcpConfigRequest,
    SkillMarketMcpConfigResponse, SkillMarketPackageInstallError, SkillMarketPackageInstallResponse,
    SkillMarketPackageRequest, SkillMarketPackageResponse, SkillMarketSkillInstallRequest,
    SkillMarketSkillInstallResponse, SkillMarketSyncRequest, SkillMarketSyncResponse, SkillPathsResponse,
    SkillSourceResponse, WritePresetRuleRequest,
};
pub use system::{
    ClientPreferencesResponse, SystemSettingsResponse, UpdateClientPreferencesRequest,
    UpdateSettingsRequest,
};
pub use mcp_bridge::{
    BROWSER_CAPABILITY_DOMAIN, BROWSER_MCP_TOOL_NAMES, BrowserCapabilityClaims,
    BrowserCapabilityOperation, BrowserCapabilityScope, BrowserCapabilitySurface,
    BrowserMcpChildConfig, BrowserMcpConfig, ComputerMcpConfig, GATEWAY_CALL_TOOL_OPERATION,
    GATEWAY_CAPABILITY_DOMAIN, GATEWAY_CREATE_CONVERSATION_TOOL,
    GATEWAY_LIST_TOOLS_OPERATION,
    GatewayCapabilityClaims, GatewayCapabilityScope, GatewayMcpChildConfig,
    GatewayMcpConfig,
    KNOWLEDGE_CAPABILITY_DOMAIN, KNOWLEDGE_READ_TOOL, KNOWLEDGE_SEARCH_TOOL,
    KNOWLEDGE_WRITE_TOOL, KnowledgeCapabilityClaims, KnowledgeCapabilityScope,
    KnowledgeMcpChildConfig, KnowledgeMcpConfig, OpenMcpConfig,
    REQUIREMENT_CAPABILITY_DOMAIN, REQUIREMENT_COMPLETE_TOOL,
    REQUIREMENT_UPDATE_STATUS_TOOL, RequirementCapabilityClaims,
    RequirementCapabilityScope, RequirementMcpChildConfig, RequirementMcpConfig,
    ScopedMcpChildBootstrap, ScopedMcpChildConfig, browser_tool_operation,
};
pub use terminal::{
    CreateTerminalRequest, TerminalExitEvent, TerminalInputRequest, TerminalOutputEvent,
    TerminalRemovedPayload, TerminalResizeRequest, TerminalSessionResponse, UpdateTerminalRequest,
};
pub use tool_policy::{NomiToolDomains, NomiToolPolicy};
pub use webhook::{
    CreateWebhookRequest, TagBinding, TagBindings, TagSetting, UpdateWebhookRequest,
    UpsertTagSettingRequest, Webhook, WebhookId, WebhookPlatform,
};
pub use websocket::WebSocketMessage;
pub use voice::{
    ModelInstallState, VoiceModelDeleteRequest, VoiceModelDeleteResponse, VoiceModelFileDetail,
    VoiceModelInstallRequest, VoiceModelInstallResponse, VoiceModelProgressEvent,
    VoiceModelStatusResponse,
};

#[cfg(test)]
mod public_contract_tests {
    use super::{AgentErrorResolution, AgentErrorResolutionKind, AgentErrorResolutionTarget};

    #[test]
    fn error_resolution_types_are_exported_from_crate_root() {
        let resolution = AgentErrorResolution::new(
            AgentErrorResolutionKind::Retry,
            Some(AgentErrorResolutionTarget::Feedback),
        );

        assert_eq!(resolution.kind, AgentErrorResolutionKind::Retry);
        assert_eq!(
            resolution.target,
            Some(AgentErrorResolutionTarget::Feedback)
        );
    }
}
