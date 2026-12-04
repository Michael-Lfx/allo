mod completer;
mod conflict;
mod envelope;
mod learning_graph;
mod course_outline;
mod events;
mod generation;
mod lesson_draft;
mod models;
mod routes;
mod scheduler;
mod settle;
mod service;
mod state;
mod switches;
mod tutorial;
mod verify_math;

pub use switches::{
    call_archive_enabled, call_archive_enabled_value, is_auto_refill_disabled_value,
    is_off_switch_value, is_task_gate_disabled_value, lexicon_enforce_enabled,
    lexicon_enforce_enabled_value, lesson_history_compact_enabled,
    lesson_history_compact_enabled_value, open_judge_enabled, open_judge_enabled_value,
    switch_env_guard, verify_batch_enabled, verify_batch_enabled_value, ANTI_LOOP_SWITCH_ENV,
    AUTO_REFILL_SWITCH_ENV, BASIS_REGISTER_SWITCH_ENV, CALL_ARCHIVE_SWITCH_ENV,
    EST_BUDGET_SWITCH_ENV, LESSON_HISTORY_COMPACT_SWITCH_ENV, LEXICON_ENFORCE_SWITCH_ENV,
    LIVE_ARCHIVE_SWITCH_ENV, OPEN_JUDGE_SWITCH_ENV, REDRAFT_SPLICE_SWITCH_ENV,
    REVIEW_CONTEXT_V2_SWITCH_ENV, SCOPE_SELF_CONSISTENT_SWITCH_ENV,
    TASK_GATE_SWITCH_ENV, TIER_PRIORITY_SWITCH_ENV, VARIANT_V2_SWITCH_ENV,
    VERIFY_BATCH_SWITCH_ENV, anti_loop_enabled, anti_loop_enabled_value,
    basis_register_enabled, basis_register_enabled_value, est_budget_enabled,
    est_budget_enabled_value, live_archive_enabled_value,
    live_archive_enabled_with_unset_default, redraft_splice_enabled,
    redraft_splice_enabled_value, review_context_v2_enabled,
    review_context_v2_enabled_value, scope_self_consistent_enabled,
    scope_self_consistent_enabled_value, tier_priority_enabled,
    tier_priority_enabled_value, variant_v2_enabled, variant_v2_enabled_value,
    coach_findings_input_enabled,
    coach_findings_input_enabled_value, COACH_FINDINGS_INPUT_SWITCH_ENV,
    no_reference_swap_enabled, no_reference_swap_enabled_value, NO_REFERENCE_SWAP_SWITCH_ENV,
    verify_spin_hint_enabled, verify_spin_hint_enabled_value, VERIFY_SPIN_HINT_SWITCH_ENV,
    internal_marker_gate_enabled, internal_marker_gate_enabled_value,
    INTERNAL_MARKER_GATE_SWITCH_ENV,
    applicability_clause_enabled, applicability_clause_enabled_value,
    APPLICABILITY_CLAUSE_SWITCH_ENV,
    alias_wording_enabled, alias_wording_enabled_value, ALIAS_WORDING_SWITCH_ENV,
    review_candidate_nouns_enabled, review_candidate_nouns_enabled_value,
    REVIEW_CANDIDATE_NOUNS_SWITCH_ENV, review_fragment_compact_enabled,
    review_fragment_compact_enabled_value, REVIEW_FRAGMENT_COMPACT_SWITCH_ENV,
    lesson_web_sources_enabled, lesson_web_sources_enabled_value,
    LESSON_WEB_SOURCES_SWITCH_ENV,
};

pub use completer::{CallUsage, LearningCompleter, LlmUsageDelta, LlmUsageMeter};

pub use events::LearningEventEmitter;
pub use events::{EVENT_COURSE_GENERATION, EVENT_LESSON_GENERATION, phase};

pub use course_outline::{CourseOutlineAgentEngine, KnowledgeBaseBrief, OutlineBrief};

pub use course_outline::draft::{
    OutlineDraftView, OutlineInspectView, OutlineOp, OutlinePatchReport, OutlineQuery,
    OutlineQueryView,
};

pub use lesson_draft::{
    ExcerptRole, GraphConceptFaces, GraphLessonContext, LessonContentAgentEngine,
    LessonDraftView, LessonExcerpt, LessonGenerationContext, LessonInspectView, LessonOp,
    LessonPatchReport, LessonPrecedent, LessonSectionBodySummary, SourceTier,
    normalize_capacity_note,
    render_est_budget_line, render_graph_goal_degree_lines, render_graph_no_brief_note,
    render_intent_scope_lines, render_known_names_line, render_learner_basis_line,
    render_precedent_block, render_prerequisite_path_block,
    render_teaches_tier_line, tier_prose_budget_cap,
};

pub use generation::{
    Blueprint, BlueprintLesson, BlueprintModule, LessonOutput, SampleDisclosure,
};
pub use generation::{QB_SIMILARITY_SWITCH_ENV, qb_readings};
// u10 变式链读数再导出：冒烟 quiz 臂的读数行（A/B 观测点）经 crate 根引用
//（qb_readings 同一先例）；变式链 V2 开关三件套住 switches（见上）。
pub use generation::variant_readings;
// R14 EN 块随开关常量再导出（w1 评审修复）：ai-agent 的跨宿互钉测试经
// crate 根引用（generation 模块私有，类型/常量公开先例同 SampleDisclosure）。
// y06 的 `DISTRACTOR_MENU_BLOCK` 同因再导出：R21 标记需要在两宿同时可见
// （EN 题库面 / CN 图线活动契约）。sq1 的 `STEM_SELF_CONTAINED_RULE` 与
// `DANGLING_REFERENCE_TERMS` 同因再导出：题面自足条款与机械门词表要在
// ai-agent 宿的三面一致性测试里对齐。sq2 的 `SCOPE_BOUNDARY_RULE` 同因
// 再导出：题面 scope 边界条款跨宿一致性测试用。sq4 的 `QUESTION_GROUP_RULE`
// 同因再导出：题组取向条款（绑定退役替换条款）跨宿互钉测试用。
pub use generation::{
    CONTENT_DISCIPLINE_V2_BLOCK, CONTENT_DISCIPLINE_V2_SWITCH_ENV, DANGLING_REFERENCE_TERMS,
    DISTRACTOR_MENU_BLOCK, QUESTION_GROUP_RULE, SCOPE_BOUNDARY_RULE, STEM_SELF_CONTAINED_RULE,
    content_discipline_v2_enabled, is_content_discipline_v2_disabled_value,
};
pub use generation::{
    KbFileKind, KbInventory, KbInventoryBase, KbInventoryFile, KbScanScope, KbTriageCounts,
    KbTriageDuplicate, KbTriageExclusion, KbTriageFile, KbTriageReport, KbTriageRole,
    run_kb_triage,
};
pub use generation::{
    ChapterContentType, ConceptEdgeRelation, ConceptGraph, ConceptGraphEdge, ConceptGraphNode,
    CoverageExclusion, CoverageFile, CoverageLedger, CoverageTopic, FileCoverageStatus,
    PlannedChapter, SourceAnchor, SourceCount, SourceEvidence, SourcePlan, TopicStatus,
    run_kb_structure,
};
pub use generation::{
    ExpansionChapterReport, ExpansionFileReport, ExpansionLessonReport, ExpansionOutcome,
    ExpansionTopicReport, SourceCoverage, run_kb_expansion,
};
pub use generation::{
    COURSE_SOURCE_PLAN_SNAPSHOT_VERSION, CourseSourcePlanSnapshot, SNAPSHOT_HEADINGS_MAX,
    SNAPSHOT_PREVIEW_MAX_CHARS,
};

pub use learning_graph::ConceptTier;
/// la2 smoke 臂的门事实装配（快照库 → CoachGateFacts）：登记表行解码与
/// 生产 `LearningService::registry_entries` 同源（pub(super) 方法探针侧够
/// 不着，经这些再导出装配，不另抄解码）。
pub use learning_graph::alias_records::{parse_alias_records, ALIAS_ACTIVE, ALIAS_DOC_VERSION};
pub use learning_graph::defnear::RegistryEntry;
pub use learning_graph::ConceptCoverage;
/// rs5 R-b 病历回放缝（smoke review-replay 臂）：录制批 + 臂内装配面直通
/// 评审单函数；批/上下文/铸名类型随行导出供臂内装配（零服务端状态）。
pub use learning_graph::{
    CoachContext, ConceptMint, ConceptNewAlias, ProposedBatch, ProposedNode,
    ReplayFragmentReadout, ReplayProvenanceReadout, ReplayReviewVerdict,
    REVIEW_FRAGMENTS_SWITCH_ENV, REVIEW_PROVENANCE_SWITCH_ENV, replay_concept_review,
};
/// T1 档案重放缝（smoke review-replay --replay-archive 臂）：录制评审 user 原样
/// 重发、只读模型原始结论的薄函数与其读数。
pub use learning_graph::{ReplayRawReply, ReplayRawReview, replay_review_with_raw_user};
/// sf24 通用探针回放缝（smoke prompt-replay）：教练 / 评审两通道、system 可
/// 覆盖、只调一次、回包原文返回——不解析、不过门、不重试。
pub use learning_graph::{RawCallChannel, replay_raw_call};
/// rs10 分块冻结探针缝（smoke staged-replay）：分轮 system 装配 + 挂号表 /
/// 碎片机械核公开薄封装——多轮编排落在探针侧，生产评审路径零改动。
pub use learning_graph::{
    FragmentsCheck, ProvenanceCheck, StagedReviewStage, fragments_check, provenance_table_check,
    staged_review_system,
};
/// la1 评审循环探针缝（R-a）：评审草稿内核 + draft 工具词汇 + 循环 system
/// 常量——同上下文多轮回放（`nomifun-ai-agent::replay_review_loop`）与 smoke
/// 臂的共用面。纯内存零 DB，生产评审路径零改动。`ReviewProblem` 随行导出
/// （DraftFinal.problems 的跨 crate 消费面）。
pub use learning_graph::review_draft::{
    DRAFT_OP_FINISH, DRAFT_OP_PATCH_FRAGMENTS, DRAFT_OP_PATCH_PROVENANCE, DRAFT_OP_SET_VERDICT,
    DraftFinal, DraftFinding, DraftKernel, DraftOp, DraftOpResult, DraftReuse, REVIEW_LOOP_SYSTEM,
    ReviewDraft,
};
pub use learning_graph::ReviewProblem;
/// rs10 探针聚合轮的输出契约核（与生产评审主路同款 `validate_review` 薄导出
/// ——聚合轮回包过同一形状门，读数不另立标准。ContractViolation 的正主在
/// structure_contract；growth_contract 里的是私有借用，不可直接再导）。
pub use learning_graph::growth_contract::validate_review;
pub use learning_graph::structure_contract::ContractViolation;
/// sf24 探针的装配单源（R-b）：重裁 user 全文与教练面概念缺口块——探针与
/// 实验侧离线装配合成输入时与生产模板同源，不另抄一份。
pub use learning_graph::{concept_gap_block, redraft_user};
pub use learning_graph::ConceptRefInput;
/// la2 批草稿内核（smoke coach-loop-replay 臂与循环缝的消费面）：draft 工具
/// 操作批草稿 + 每 op 投影式机械核 + finish 门（validate_batch 整批 +
/// GateOutcome 装配）；单发基线缝与教练面渲染缝随行。
pub use learning_graph::coach_draft_kernel::{
    CoachBatchDraft, CoachDraftFinal, CoachDraftOp, CoachDraftOpOutcome, CoachGateFacts,
    CoachNodePatch, render_coach_context, replay_coach_draft_one_shot,
};
pub use learning_graph::basis_declaration::{
    BASIS_DECLARATION_SWITCH_ENV, DECLARATION_SOURCE, DECLARATION_SYSTEM, DeclaredConceptView,
    is_basis_declaration_disabled_value,
};
pub use learning_graph::AutoRefillVerdict;
pub use learning_graph::definition_audit;
pub use learning_graph::lexicon;
pub use learning_graph::mounting::{
    fnv1a_64 as learning_graph_hash, hash_structure_column, mounts_stale,
    STRUCTURE_HASH_VERSION, STRUCTURE_HASH_VERSION_V1,
};
pub use learning_graph::structure_contract::{
    reconcile_doors as reconcile_structure_doors,
    validate_terrain as validate_terrain_artifact,
    validate_structure as validate_structure_artifact,
};
pub use learning_graph::structure_gen::StructureInput;
/// 门位标签读数单源（e2）：快照 info/warn 行与 smoke structure 档 OK 行共用。
pub use learning_graph::structure_gen::count_door_labeled_blocks;

pub use models::{
    ActivityKind, ActivityView, AttemptResult, BasisConceptView, BasisView,
    CapacityFeedbackChoice, CapacityFeedbackView, ConceptAuditCycle,
    ConceptAuditEntry, ConceptAuditReport, ConceptAuditSelfRef, ConceptSearchHit,
    ConceptSearchMode, ConceptSearchResults, CourseDetail,
    CourseGenerationMode, CourseKind, CoursePack, CourseSummary, DeclareBasisRequest,
    DeclarationResultView,
    DueReview, GenerateCourseRequest, GenerateLessonRequest,
    GraphBatchView, GraphBlockedView, GraphConceptRefView, GraphConceptRowView,
    GraphHistoryView, GraphNodeHistoryView, LearningGraphView, LessonStatus,
    LessonView,
    ModuleView, QuizGradeFeedback, QuizOverviewCourse, QuizProgressView, QuizRoundNodeReport,
    QuizRoundQuestionView,
    QuizRoundReport, QuizRoundView, RateReviewRequest, ReviewRating, ReviewResult, SectionKind,
    SectionPack,
    SectionView, SourceSpan, SubmitAttemptRequest, TeachingStyle, UpdateLessonProgressRequest,
    VISUAL_OPTIONS, XpCalendar, XpCalendarDay, XpReading,
};
pub use models::{
    MaintenanceCourseOutcome, MaintenanceNeedsView, MaintenanceSettings, MaintenanceTickReport,
    LearningTaskGateReadout, GrowthVerdictView, MountRoundSummary,
};
pub use service::{
    DEFAULT_AUTO_REFILL_ENABLED, DEFAULT_MAINTENANCE_ENABLED, DEFAULT_MAINTENANCE_INTERVAL_MINUTES,
    FINDINGS_WATERMARK_SWITCH_ENV, MAINTENANCE_INTERVAL_MINUTES,
    is_findings_watermark_disabled_value,
};
pub use models::{
    PRACTICE_BODY_TARGET_CHARS, prose_budget_rules, section_range_rules, visual_distribution,
    visual_menu_text,
};
/// verify_math 断言核验接口（票 w1/蓝图 4.1）：求值器与 claim 核验单源在
/// learning（A1），ai-agent 工具 handler 直调——零新依赖。
pub use verify_math::{ClaimVerdict, ExprError, MathClaim, eval_expr, verify_claim};
pub use routes::learning_routes;
pub use service::{
    CompanionXpSink, GrowthRunStats, GrowthWake, LearningService, RepairFollowupWake,
};
/// 课时生成双模面（e4）：异步臂 202 响应体 + 门面重试环读数（smoke 判据）。
pub use service::{LessonGenerationAccepted, LessonRunStats};
/// 判分观测面脱敏占位（n4 D9）：smoke grade 档注册进 `ArchivingCompleter`
/// 时引用同一常量——占位文本单源（判底/作答原文不进观测面）。
pub use service::{REDACTED_GROUNDING_PLACEHOLDER, REDACTED_RESPONSE_PLACEHOLDER};
pub use learning_graph::mint_evidence::MintResearchStats;
// ac16 参考来源块复用铸名门的不可信外部输入防线句（同口径、单一出处）。
pub use learning_graph::mint_evidence::EVIDENCE_GUARD_SENTENCE;
/// 铸名门外部证据开关（m11）：`NOMI_LEARNING_MINT_RESEARCH` 判定与取值。
pub use switches::{MINT_RESEARCH_SWITCH_ENV, mint_research_enabled};
pub use settle::{
    QUIZ_EXCELLENT_RATIO, QUIZ_HALF_RATIO, QUIZ_PASS_RATIO, QUIZ_QUESTION_BUDGET,
    QUIZ_TRIGGER_SETTLEMENTS,
};
pub use state::LearningRouterState;
