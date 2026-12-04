pub(super) use std::cmp::Ordering;
pub(super) use std::collections::{HashMap, HashSet};
pub(super) use std::str::FromStr;
pub(super) use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
pub(super) use std::sync::{Arc, Mutex, RwLock};

pub(super) use chrono::Datelike;
pub(super) use nomifun_common::{
    AppError, KnowledgeBaseId, LearningActivityId, LearningAttemptId, LearningConceptId,
    LearningCourseId, LearningEnrollmentId, LearningGrowthBatchId,
    LearningLessonId, LearningModuleId, LearningReviewItemId, LearningTagId, ProviderId, UserId,
    UuidV7Error, generate_id, now_ms,
};
pub(super) use nomifun_db::SqlitePool;
pub(super) use nomifun_knowledge::KnowledgeService;
pub(super) use serde_json::Value;
pub(super) use sqlx::{Row, Sqlite, Transaction};

pub(super) use crate::completer::LearningCompleter;
pub(super) use flowy_web::provider::SearchProvider;
pub(super) use crate::events::LearningEventEmitter;
// sf8 R-b：后台建课闭包的 spawn 边界 catch_unwind（仅此一处用途）。
use futures::FutureExt;
pub(super) use crate::course_outline::draft::OutlineDraft;
pub(super) use crate::course_outline::{CourseOutlineAgentEngine, KnowledgeBaseBrief, OutlineBrief};
pub(super) use crate::lesson_draft::{
    ExcerptRole, GraphLessonContext, LessonContentAgentEngine, LessonDraft, LessonDraftView,
    LessonExcerpt, LessonGenerationContext, LessonInspectView, LessonOp, LessonPatchReport,
};
pub(super) use crate::generation::{
    Blueprint, LessonOutput, SampleBaseDisclosure, SampleDisclosure, annotate_blueprint_sources,
    assemble_outline_pack, base_for_sample_path, build_blueprint_prompt,
    build_description_blueprint_prompt, generate_blueprint, generate_lesson,
    generate_lesson_activity, namespace_for_base, rel_path_for_base, sample_bases,
    validate_blueprint, variant_v2_enabled,
};
pub(super) use crate::models::{
    ActivityKind, ActivityView, AttemptResult, CheckinStatus, CourseDetail, CourseKind, CoursePack,
    CourseSamplingView, CourseSummary, CreateCustomQuestionRequest, CreateLessonActivityRequest,
    DueReview, GenerateCourseRequest,
    GenerateLessonActivityRequest, GenerateLessonRequest, GeneratedLessonActivity, SectionKind,
    SectionView, LessonStatus,
    LessonView, MemoryCalibrationBin, MemoryCurvePoint, MemoryHealthStats, MemoryLoadDay,
    MemoryStateBucket, MemoryTrueRetention, ModuleView, QuestionEntry, QuizOverviewCourse,
    QuizProgressView,
    TeachingStyle,
    ReviewAnswerResult, ReviewQuestion, ReviewRating, ReviewResult,
    ReviewSource, SetTagsRequest, SourceSpan, StoredActivityConfig, UpdateQuestionRequest,
    XpCalendar, XpCalendarDay, XpReading,
};
pub(super) use crate::scheduler::{
    SchedulerSettings, days_elapsed_between, first_review_due_at, predicted_retrievability,
    recall_bucket, review_day_number, review_day_start_utc, schedule_review,
};

/// 前瞻可行动面的课程「现存且启用」共享过滤片段（单源口径，ADR-0017）：
/// 回答「现在该做什么」的读数（负荷预报、到期计数、卡片状态分布……）必须
/// 过滤墓碑贡献——已删除（`deleted_at` 非空）与已归档（`enabled = 0`）课程
/// 的卡永不复服务，计入即是对行动的误导。依赖前置：查询里注册行别名必须
/// 是 `e`（`learning_enrollments e`）。回望历史面（记忆校准、XP 总账、
/// 复习日志）**不**接本片段——「账本永远保留」是设计语义，错边即是 bug；
/// 新增读数面时先回答「前瞻还是回望」，回望须注明不过滤的理由。
pub(super) const COURSE_ARRANGEMENT_JOIN: &str = "JOIN learning_courses c \
     ON c.course_id = e.course_id AND c.deleted_at IS NULL AND c.enabled = 1";

/// skipped 课时进度扫描骨架（单源口径，比照 COURSE_ARRANGEMENT_JOIN）：
/// f2 课程卡进度分母（course.rs 两处 COUNT 相关子查询）与 c1 XP 进度尺
/// （xp.rs 的 NOT IN 子查询）按同一形状扫 `learning_lesson_progress`。
/// 别名依赖：进度行必须注册为 `p`、报名行必须注册为 `e`（进度归属经
/// `enrollment_id` 关联到人，多用户库下他人进度不越尺）。
/// `p.status = 'skipped'` 谓词与站点特有过滤留在各调用点：三处消费形状
/// 不同（相关 COUNT vs NOT IN 清单，且 course 卡在骨架与 WHERE 之间还
/// 要续接 lessons/modules 连接），谓词并入片段需重排站点 WHERE 文本，
/// 违背本次收敛「改前改后 SQL 文本逐字节不变（仅空白差异可容忍）」的
/// 硬约束——骨架单源、谓词同形逐点可见，语义漂移仍可 grep 钉住。
pub(super) const SKIPPED_LESSON_FILTER: &str = "FROM learning_lesson_progress p \
     JOIN learning_enrollments e ON e.enrollment_id = p.enrollment_id";

/// 「可服务卡」FROM/JOIN 骨架（单源口径，sf12）：回答「现在有多少可行动
/// 的到期卡」的读数（due_today 徽章、due_review_count、记忆负荷/逾期/
/// 状态分布、软闸供给 due 计数）与出队面（due_reviews）收敛到同一条活性
/// 链——卡未归档、未待修、题型在注册表白名单（[`served_kind_sql_list`]，
/// 与 review.rs 出队排除清单同源派生）、题目行存在。别名依赖：卡行 `r`、
/// 报名行 `e`、题目行 `a`、课时 `l`、模块 `m`（与队列逐字同形）。
/// **骨架刻意不连 `learning_courses`**：course.rs 两处徽章是相关子查询，
/// 靠外层别名 `c` 关联（`m.course_id = c.course_id`）——片段若自带
/// `JOIN learning_courses c`，内层 `c` 遮蔽外层，关联恒真，每门课都会数
/// 到全用户的到期卡。课程「现存且启用」的过滤由各站点另给（徽章经外层
/// `c`，独立查询经 COURSE_ARRANGEMENT_JOIN）；谓词（未归档/未待修/到期）
/// 也站点另给——到期形状各异（徽章带 `due_at <= ?`，负荷/分布面无到期
/// 过滤）。回望历史面（记忆校准、XP 总账、复习日志）不接本片段，理由同
/// COURSE_ARRANGEMENT_JOIN 的「账本永远保留」。
pub(super) const SERVED_CARD_FROM: &str = "FROM learning_review_items r \
     JOIN learning_enrollments e ON e.enrollment_id = r.enrollment_id \
     JOIN learning_activities a ON a.activity_id = r.activity_id \
     JOIN learning_lessons l ON l.lesson_id = a.lesson_id \
     JOIN learning_modules m ON m.module_id = l.module_id";

/// 注册表派生的「可服务题型」正向白名单（运行时派生，非 const——
/// deprecated 名单随注册表演进）：`ActivityKind::ALL × review_eligible`，
/// 与 review.rs 出队排除清单（NOT IN 反向形）同源。嵌进
/// `a.kind IN (…)` 使用。
pub(super) fn served_kind_sql_list() -> String {
    ActivityKind::ALL
        .iter()
        .filter(|kind| kind.review_eligible())
        .map(|kind| format!("'{}'", kind.as_str()))
        .collect::<Vec<_>>()
        .join(", ")
}

/// 「跳过但未结算」排除片段（pg4 单源）：已结算/已完成课时的历史 skipped
/// 状态不算 skipped（已学完优先）。参数 = 课时 id 的 SQL 别名（course 查询
/// 用 `l`，xp 用 `p`）；片段自带一个 `?`（user_id），绑定顺序紧跟 skipped
/// 子查询的 `e.user_id = ?` 之后。
pub(super) fn skipped_not_settled_clause(lesson_alias: &str) -> String {
    format!(
        " AND NOT EXISTS (SELECT 1 FROM learning_xp_events x \
         WHERE x.user_id = ? AND x.node_id = {lesson_alias}.lesson_id \
           AND x.kind = 'node-completed')"
    )
}

/// 大纲建课的落库快照：蓝图与采样维持旧形状（`blueprint_json` /
/// `samples_json`，既有消费方按原格式解析），目标与采样披露走独立列
/// （`learning_goal` / `samples_meta_json`，t1/t2）。无目标路径的
/// `learning_goal` 为空串、`samples_meta_json` 为 `None`（列上 NULL）。
/// 多知识库（t4）：`source_kb_ids` 是归一后的来源库列表（首个 = 主来源），
/// 空列表由导入侧回退 `CoursePack.source_kb_id` 的单元素视图。
pub(crate) struct OutlineSnapshot {
    pub blueprint_json: String,
    pub samples_json: String,
    pub learning_goal: String,
    pub samples_meta_json: Option<String>,
    pub source_kb_ids: Vec<KnowledgeBaseId>,
    /// 来源计划快照（t4）：建课走了「计划 → 展开」管线时的
    /// `CourseSourcePlanSnapshot` 信封序列化；描述流/legacy/回退采样路径
    /// 一律 `None`（列上 NULL，与旧课程不可区分——快照不伪造）。与
    /// modules/lessons 同一事务写入，导入中途失败零残留。
    pub course_source_plan_json: Option<String>,
}

#[derive(Clone)]
pub struct LearningService {
    pool: SqlitePool,
    knowledge_service: Arc<RwLock<Option<Arc<KnowledgeService>>>>,
    course_completer: Arc<RwLock<Option<Arc<dyn LearningCompleter>>>>,
    /// In-memory outline draft store backing the agent tool set (`co_start`
    /// .. `co_finish`). Same lifecycle as the learning-graph drafts:
    /// short-lived, `finish` is the single publish path.
    course_outline_drafts: Arc<RwLock<HashMap<String, OutlineDraft>>>,
    /// Two-loop course outline agent engine; when present, `generate_course`
    /// routes through it (draft + `co_*` tools, audit-gated publish),
    /// otherwise the legacy one-shot pipeline runs.
    course_outline_engine: Arc<RwLock<Option<Arc<dyn CourseOutlineAgentEngine>>>>,
    /// In-memory draft store backing the agent tool set (`ls_start` ..
    /// /// `ls_finish`). Entries carry their last-activity timestamp and are
    /// evicted lazily (see `service::lesson_draft::LESSON_DRAFT_TTL`) so
    /// abandoned drafts cannot leak memory; `finish` is the single publish
    /// path.
    lesson_drafts: Arc<RwLock<HashMap<String, (LessonDraft, std::time::Instant)>>>,
    /// 课时内容草稿的断点续跑映射（lesson_id → draft_id）：生成失败后草
    /// 稿仍在 TTL 内时，重试同一课时经 [`Self::live_lesson_draft_for_lesson`]
    /// 定位草稿续跑而非从零重建。发布成功即清除；草稿过期后查找自然落空
    /// （回退全新生成）。内存态，与草稿存储同生命周期（重启即失）。
    lesson_draft_ids: Arc<Mutex<HashMap<String, String>>>,
    /// Two-loop lesson content agent engine; when present,
    /// `generate_lesson_content` routes through it (draft + `ls_*` tools,
    /// audit-gated publish), otherwise the legacy two-stage pipeline runs.
    lesson_engine: Arc<RwLock<Option<Arc<dyn LessonContentAgentEngine>>>>,
    /// Best-effort WebSocket event emitter for generation progress; `None`
    /// in tests and standalone runs, where events are silently skipped.
    event_sink: Arc<RwLock<Option<LearningEventEmitter>>>,
    /// One in-flight course generation per (user, source key) — the HTTP
    /// endpoint runs the whole loop synchronously and the agent-session
    /// path runs it in a background task, so a duplicate submit (parallel
    /// tool calls, double click) is rejected up front instead of silently
    /// producing two near-identical courses.
    generation_slots: Arc<Mutex<HashSet<(UserId, String)>>>,
    /// In-memory registry backing the agent-session course generations:
    /// the sink spawns the synchronous pipeline as a background task and
    /// the session's status tool polls here. Memory-only by design — a
    /// restart loses in-flight generations, and a 1-3 minute task is
    /// simply re-issued.
    agent_course_jobs: Arc<Mutex<HashMap<String, AgentCourseJobEntry>>>,
    /// 课程生成的运行注册与取消（学习图生长/结构、大纲、课时四类长任务
    /// 共用，是 status/cancel/快照端点的唯一数据源，见
    /// [`generation_tasks`]）：每任务一枚 CancellationToken——任务体在检查
    /// 点轮询 + `select!` 真中断；取消端点触发 token；终态首写即定（取消
    /// 先到 = cancelled，任务先完成 = 竞速落败如实 done）。内存态，重启
    /// 即清（终态留痕由批行/草稿等持久面承担）。
    generation_tasks: Arc<GenerationTaskRegistry>,
    /// 最近一次生长的重试读数（attempts_used/stop_reason，二轮 t1 smoke
    /// 读数面）。内存态，仅诊断。
    growth_run_stats: Arc<Mutex<Option<GrowthRunStats>>>,
    /// 最近一次课时生成的重试读数（e4 门面重试环：attempts_used/stop_reason
    /// /last_error，smoke content 档瞬断臂判据数据源）。内存态，仅诊断。
    lesson_run_stats: Arc<Mutex<Option<LessonRunStats>>>,
    /// 铸名门外部证据搜索提供方（m11，ADR-0030 门内增强）：`None` = 零搜
    /// 索（fail-open 无证据）。组合根接线 DDG 无 key 提供方；开关
    /// `NOMI_LEARNING_MINT_RESEARCH` 在机制内再闸一道。
    mint_search: Arc<RwLock<Option<Arc<dyn SearchProvider>>>>,
    /// 图课参考来源搜索提供方（ac16，ADR-0021）：`None` = 检索步跳过
    /// （fail-open，照写 no-provider 留痕）。组合根与铸名门共用同一
    /// DDG 提供方实例；开关 `NOMI_LEARNING_LESSON_WEB_SOURCES` 在机制内
    /// 再闸一道（off = 零行为）。
    lesson_source_search: Arc<RwLock<Option<Arc<dyn SearchProvider>>>>,
    /// 数据目录（ac16：参考来源文件缓存 + lesson-sources.jsonl 留痕的
    /// 落盘根）。`None` = 检索步跳过（缓存与留痕无处写）。
    data_dir: Arc<RwLock<Option<std::path::PathBuf>>>,
    /// 最近一次生长的铸名门外部证据读数（搜索/命中/扩邻/降级，m11 smoke
    /// grow 读数面；读数面非门禁）。内存态，仅诊断。
    mint_research_stats: Arc<Mutex<Option<crate::learning_graph::mint_evidence::MintResearchStats>>>,
    /// companion XP 桥（j05 统一账）：结算落账后的同步授予接缝。缺省
    /// `None`（测试/CLI/无伙伴花名册）——只落学习账，companion 余额滞后。
    companion_xp_sink: Arc<RwLock<Option<Arc<dyn CompanionXpSink>>>>,
    /// 生长唤醒登记表（sb2，ADR-0018 决定 4）：被登记的课程 → 唤醒意图
    /// （一课至多一条，后登记覆盖先登记）。维护调度器（app-server）经
    /// [`Self::take_growth_wakes`] 一次性取空。内存态，重启即失——未及处理
    /// 的唤醒随进程消失，节点仍在待挂集，下次生长再登记。
    growth_wakes: Arc<Mutex<HashMap<LearningCourseId, UserId>>>,
    /// 唤醒信号（跨 crate 端点）：生长唤醒与修补后重挂登记后都 `notify_one`，
    /// 调度器经 [`Self::growth_wake_notified`] 在 `select!` 里等它。
    growth_wake_notify: Arc<tokio::sync::Notify>,
    /// 修补后重挂登记表（m2）：结构修补 `applied` 后登记的课程 → 重挂意图
    /// （一课至多一条，后登记覆盖先登记）。与生长唤醒分表、共用上面同一个信
    /// 号；维护调度器（app-server）经 [`Self::take_repair_followup_wakes`] 一
    /// 次性取空。内存态，重启即失——未及处理的重挂随进程消失，挂载保持失效
    /// （横幅提示手动「重新检查」，定时臂到点也会补挂）。
    repair_followup_wakes: Arc<Mutex<HashMap<LearningCourseId, UserId>>>,
}

/// 生长循环的重试读数（learning-smoke grow/loop 输出用；读数面非门禁）。
#[derive(Debug, Clone, serde::Serialize)]
pub struct GrowthRunStats {
    pub attempts_used: usize,
    /// success | early_stop | exhausted | cancelled。
    pub stop_reason: String,
    /// 挂号表机械校验读数（m3）：评审接受的表行数 / 判「结论不可用」次数 /
    /// 带死因重试次数 / 两连败 Degraded 保守放行 / 行 concept 命中本批复用
    /// 锚的行数（f1 A5 观察位：挂号行锚定 registry 概念的可观察信号）/
    /// 常识行撞名池机械归一行数（rs2：归一频率真机可观察不造数）。
    pub review_provenance_rows: usize,
    pub review_provenance_invalid: usize,
    pub review_provenance_retried: usize,
    pub review_provenance_degraded: bool,
    pub review_provenance_external_hits: usize,
    pub review_provenance_normalized: usize,
    /// Stage 1 读数：`已会声明` 行 / `已教` ref 在册未教 / 直接出处违规
    /// （term≠ref）/ 自教兄弟供给（report-only 档不挡门，读数可观察）。
    pub review_provenance_declared_rows: usize,
    pub review_provenance_registry_only: usize,
    pub review_provenance_direct_violations: usize,
    pub review_provenance_sibling_self_taught: usize,
    /// 循环自证/自落行按行作废数（sf13）：一行过度执行不再连坐整表的频率
    /// 真机可观察（off 臂恒零）。
    pub review_provenance_voided: usize,
    /// Stage 1 执法档标签（enforce-all / covered-enforce / report-all；off 表
    /// 时缺席 = `off`）。
    pub review_provenance_stage1: String,
    /// 碎片裁决机械读数（m9 补接）：点名片段数 / 评审裁决行数 / 未处置片段
    /// 数（report-only 降 findings / enforce 合成打回）/ 两连败 Degraded。
    pub review_fragments_total: usize,
    pub review_fragments_rows: usize,
    pub review_fragments_unhandled: usize,
    pub review_fragments_degraded: bool,
    /// 三值裁决分布（sf19 R-a）：被接受结论的裁决行按裁决词计数（和 =
    /// `review_fragments_rows`）——v3c 噪声占比基线的数据源。
    pub review_fragments_noise: usize,
    pub review_fragments_noun: usize,
    pub review_fragments_out_of_scope: usize,
    /// 点名清单分源计数（sf19 R-a）：机械清单跨源全行按来源落桶（和 =
    /// 清单行数；与 `review_fragments_total` 的合并渲染口径并存不互代）。
    pub review_fragments_by_definition: usize,
    pub review_fragments_by_node_title: usize,
    pub review_fragments_by_intent: usize,
    pub review_fragments_by_scope: usize,
    /// L1 名字形态提示读数（y01 生长侧）：`ng.mints.name_hint` 行数——
    /// 只提示不阻断（smoke 生长 OK 读数行 `name_hints={n}`）。
    pub name_hints: usize,
    /// 点修回填读数（u01）：本跑实际回填的未点名节点数——同标题漂移被系统
    /// 抹平、不再消耗守卫原地重试的可观察信号（smoke grow 读数行
    /// `redraft_spliced={n}`；`NOMI_LEARNING_REDRAFT_SPLICE` off 臂恒零）。
    pub redraft_spliced: usize,
    /// 有状态复审臂（m5）：`NOMI_LEARNING_REVIEW_STATE` 开关状态。
    pub review_state: bool,
    /// 前轮评审意见回灌重排的次数（0 = 本轮无回灌；off 臂恒 0）。
    pub review_state_injections: usize,
    /// 评审缺席降级放行信号（r01）：评审调用传输失败/回包违约重试仍败 =
    /// true——「评审缺席的成功」与「评审通过」在 smoke 读数上可区分
    ///（findings 通道同步留痕，issue 含「评审缺席」与死因）。
    pub review_degraded: bool,
    /// 终局种类判别位（sf17 R-2，读数面非门禁）：stop_reason × 末轮打回源
    /// 逐分支对号——success / budget_expired / cancelled / gate_exhausted /
    /// gate_early_stop / draft_exhausted / draft_early_stop /
    /// review_rejected_exhausted / review_rejected_early_stop /
    /// alias_exhausted / alias_early_stop。**这些读数是 rs9 数据闸与
    /// sf17-R4 拆分决策的判据**——「评审打回耗尽」终局里可拆占比显著才做
    /// R-4；stop_reason 字符串本身零变化（只加信息不改控制流）。
    pub terminal_kind: String,
    /// 终局为评审打回（exhausted / early_stop）时，末轮 problems 里 node
    /// 精确命中候选稿节点标题的条数；其余终局恒零（sf17 R-3）。
    pub terminal_named_problem_count: usize,
    /// 终局为评审打回时，末轮 problems 里批级（node 空白）或对不上批内
    /// 标题的条数；其余终局恒零（sf17 R-3）。
    pub terminal_unnamed_problem_count: usize,
}

/// 生成注册的内部状态（见 [`LearningService::generation_tasks`]）。
pub(crate) type GenerationRegistry = generation_tasks::GenerationTaskRegistry;

impl LearningService {
    pub fn new(pool: SqlitePool) -> Self {
        Self {
            pool,
            knowledge_service: Arc::new(RwLock::new(None)),
            course_completer: Arc::new(RwLock::new(None)),
            course_outline_drafts: Arc::new(RwLock::new(HashMap::new())),
            course_outline_engine: Arc::new(RwLock::new(None)),
            lesson_drafts: Arc::new(RwLock::new(HashMap::new())),
            lesson_draft_ids: Arc::new(Mutex::new(HashMap::new())),
            lesson_engine: Arc::new(RwLock::new(None)),
            event_sink: Arc::new(RwLock::new(None)),
            generation_slots: Arc::new(Mutex::new(HashSet::new())),
            agent_course_jobs: Arc::new(Mutex::new(HashMap::new())),
            generation_tasks: Arc::new(GenerationTaskRegistry::new()),
            growth_run_stats: Arc::new(Mutex::new(None)),
            lesson_run_stats: Arc::new(Mutex::new(None)),
            mint_search: Arc::new(RwLock::new(None)),
            lesson_source_search: Arc::new(RwLock::new(None)),
            data_dir: Arc::new(RwLock::new(None)),
            mint_research_stats: Arc::new(Mutex::new(None)),
            companion_xp_sink: Arc::new(RwLock::new(None)),
            growth_wakes: Arc::new(Mutex::new(HashMap::new())),
            growth_wake_notify: Arc::new(tokio::sync::Notify::new()),
            repair_followup_wakes: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// 删课收尾：取消本课可取消的生成任务（在跑 lesson 任务保留，发布路径
    /// 有墓碑守卫）；返回实际取消数。
    pub(crate) fn cancel_course_generation_tasks(
        &self,
        course_id: &LearningCourseId,
    ) -> usize {
        self.generation_tasks.cancel_for_course(course_id.as_str())
    }

    /// 删课收尾：清掉本课生长唤醒与修补重挂唤醒（内存态；后续轮次本会
    /// 重新判存活并 no-op，这里只是省一次调度）。
    pub(crate) fn clear_course_wakes(&self, course_id: &LearningCourseId) {
        if let Ok(mut wakes) = self.growth_wakes.lock() {
            wakes.remove(course_id);
        }
        if let Ok(mut wakes) = self.repair_followup_wakes.lock() {
            wakes.remove(course_id);
        }
    }

    /// 注入长任务的观测旁路（begin/finish JSONL 行；组合根接
    /// `<data-dir>/observation/learning-tasks.jsonl`，写失败降级）。
    pub fn set_generation_task_observer(
        &self,
        observer: Arc<dyn Fn(&str) + Send + Sync>,
    ) {
        self.generation_tasks.set_observer(observer);
    }

    /// 注入铸名门外部证据搜索提供方（m11；不注入 = 零搜索零证据，fail-open
    /// 同律）。组合根接 `DuckDuckGoSearchProvider`（无 key，代理感知）。
    pub fn set_mint_search_provider(&self, provider: Arc<dyn SearchProvider>) {
        *self
            .mint_search
            .write()
            .expect("learning mint search lock poisoned") = Some(provider);
    }

    /// 注入图课参考来源搜索提供方（ac16，[`Self::set_mint_search_provider`]
    /// 同缝：组合根接同一 DDG 无 key 提供方实例；不注入 = 检索步跳过，
    /// fail-open 并照写 no-provider 留痕）。
    pub fn set_lesson_source_search_provider(&self, provider: Arc<dyn SearchProvider>) {
        *self
            .lesson_source_search
            .write()
            .expect("learning lesson source search lock poisoned") = Some(provider);
    }

    /// 注入数据目录（ac16：参考来源文件缓存 `learning-web-cache/` 与留痕
    /// `observation/learning-live/<date>/lesson-sources.jsonl` 的落盘根；
    /// 不注入 = 检索步跳过）。
    pub fn set_data_dir(&self, data_dir: std::path::PathBuf) {
        *self
            .data_dir
            .write()
            .expect("learning data dir lock poisoned") = Some(data_dir);
    }

    pub fn set_generation_dependencies(
        &self,
        knowledge_service: Arc<KnowledgeService>,
        completer: Arc<dyn LearningCompleter>,
    ) {
        *self
            .knowledge_service
            .write()
            .expect("learning knowledge service lock poisoned") = Some(knowledge_service);
        *self
            .course_completer
            .write()
            .expect("learning course completer lock poisoned") = Some(completer);
    }

    /// Inject the best-effort WebSocket emitter for generation progress
    /// (wiring-time, before any request). Mirrors the knowledge service's
    /// emitter injection; absent, all event emissions are skipped.
    pub fn set_event_sink(&self, emitter: LearningEventEmitter) {
        *self
            .event_sink
            .write()
            .expect("learning event sink lock poisoned") = Some(emitter);
    }

    /// Clone of the injected event emitter, `None` when unconfigured. Public
    /// because the agent engines (nomifun-ai-agent) emit their loop events
    /// through the same sink seam.
    pub fn event_emitter(&self) -> Option<LearningEventEmitter> {
        self.event_sink
            .read()
            .ok()
            .and_then(|guard| guard.clone())
    }

    /// Best-effort course-outline generation progress push; silently
    /// skipped when no event sink is wired (tests, CLI).
    pub fn emit_course_event(&self, payload: serde_json::Value) {
        if let Some(emitter) = self.event_emitter() {
            emitter.emit_course_generation(&payload);
        }
    }

    /// Best-effort lesson-content generation progress push; same contract
    /// as [`Self::emit_course_event`].
    pub fn emit_lesson_event(&self, payload: serde_json::Value) {
        if let Some(emitter) = self.event_emitter() {
            emitter.emit_lesson_generation(&payload);
        }
    }

    /// Acquire the (user, source key) generation slot. The RAII guard
    /// releases the slot on drop, so a failed or panicked generation never
    /// wedges the user's next submit.
    pub(crate) fn acquire_generation_slot(
        &self,
        user_id: &UserId,
        kind_key: String,
    ) -> Result<GenerationSlotGuard, AppError> {
        let key = (user_id.clone(), kind_key);
        let mut slots = self.generation_slots.lock().map_err(|_| {
            AppError::Internal("learning generation slot registry poisoned".into())
        })?;
        if !slots.insert(key.clone()) {
            return Err(AppError::Conflict(format!(
                "course generation for this source is already running ({:?}); \
                 wait for it to finish before starting another",
                key.1
            )));
        }
        Ok(GenerationSlotGuard {
            slots: Arc::clone(&self.generation_slots),
            key,
        })
    }

    /// Start an agent-session course generation: validate the request,
    /// register an in-memory job, and run the synchronous pipeline in a
    /// background task. Returns the job handle immediately — the session
    /// tool polls [`Self::agent_course_job_status`]; the generation
    /// honors the same (user, source) slot guard as the HTTP endpoint, so
    /// a duplicate submit surfaces as a failed job with the conflict.
    pub fn start_agent_course_generation(
        &self,
        user_id: &UserId,
        request: GenerateCourseRequest,
    ) -> Result<String, AppError> {
        // Fail fast on an invalid request (source/size/provider rules)
        // before anything is registered.
        request.validate()?;
        let job_id = generate_id();
        self.agent_course_jobs
            .lock()
            .map_err(|_| AppError::Internal("learning agent job registry poisoned".into()))?
            .insert(
                job_id.clone(),
                AgentCourseJobEntry {
                    user_id: user_id.as_str().to_owned(),
                    status: "running",
                    course_id: None,
                    title: None,
                    error: None,
                    abort: None,
                },
            );
        let service = self.clone();
        let owner = user_id.clone();
        let task_job_id = job_id.clone();
        let handle = tokio::spawn(async move {
            // sf8 R-b 兜底：建课闭包 panic 不再把作业永远钉在 running——
            // spawn 边界 catch_unwind 把 panic 带成一行 error，复用下方既有
            // failed 分支落账（与 nomi-agent tool_execution.rs / nomi-vimax
            // service.rs 的同款范式；只截 Rust unwinding panic）。槽位守卫
            // 与大纲任务守卫是 RAII，随展开各自收尾，无需这里插手。
            let result = match std::panic::AssertUnwindSafe(service.generate_course(&owner, request))
                .catch_unwind()
                .await
            {
                Ok(result) => result,
                Err(payload) => {
                    let detail = panic_payload_message(payload.as_ref());
                    tracing::error!(
                        job = %task_job_id,
                        detail = %detail,
                        "agent course generation panicked; job marked failed"
                    );
                    Err(AppError::Internal(format!("课程生成任务崩溃：{detail}")))
                }
            };
            let Ok(mut jobs) = service.agent_course_jobs.lock() else {
                return;
            };
            if let Some(entry) = jobs.get_mut(&task_job_id) {
                match result {
                    Ok(detail) => {
                        entry.status = "completed";
                        entry.course_id = Some(detail.course.id.as_str().to_owned());
                        entry.title = Some(detail.course.title.clone());
                    }
                    Err(error) => {
                        entry.status = "failed";
                        entry.error = Some(error.to_string());
                    }
                }
                entry.abort = None;
            }
        });
        if let Ok(mut jobs) = self.agent_course_jobs.lock() {
            if let Some(entry) = jobs.get_mut(&job_id) {
                entry.abort = Some(handle.abort_handle());
            }
        }
        Ok(job_id)
    }

    /// Poll one agent-session generation. `None` when the job id is
    /// unknown to this user (foreign and absent jobs are
    /// indistinguishable, mirroring the HTTP 404).
    pub fn agent_course_job_status(
        &self,
        user_id: &UserId,
        job_id: &str,
    ) -> Option<AgentCourseJobView> {
        let jobs = self.agent_course_jobs.lock().ok()?;
        let entry = jobs.get(job_id)?;
        if entry.user_id != user_id.as_str() {
            return None;
        }
        Some(AgentCourseJobView {
            status: entry.status.to_owned(),
            course_id: entry.course_id.clone(),
            title: entry.title.clone(),
            error: entry.error.clone(),
        })
    }

    /// Cancel one agent-session generation: abort the background task (the
    /// RAII slot guard drops with it) and mark the entry cancelled. An
    /// unknown or foreign job is a not-found.
    pub fn cancel_agent_course_job(&self, user_id: &UserId, job_id: &str) -> Result<(), AppError> {
        let mut jobs = self
            .agent_course_jobs
            .lock()
            .map_err(|_| AppError::Internal("learning agent job registry poisoned".into()))?;
        let entry = jobs
            .get_mut(job_id)
            .ok_or_else(|| AppError::NotFound(format!("course generation job {job_id}")))?;
        if entry.user_id != user_id.as_str() {
            return Err(AppError::NotFound(format!("course generation job {job_id}")));
        }
        if let Some(abort) = entry.abort.take() {
            abort.abort();
        }
        // Only downgrade a still-running job: a task that already finished
        // keeps its terminal state (completed/failed wins over the cancel).
        if entry.status == "running" {
            entry.status = "cancelled";
        }
        Ok(())
    }

    /// Inject the two-loop course outline agent engine (wiring-time, before
    /// any request). Absent, `generate_course` falls back to the legacy
    /// one-shot pipeline.
    pub fn set_course_outline_engine(&self, engine: Arc<dyn CourseOutlineAgentEngine>) {
        *self
            .course_outline_engine
            .write()
            .expect("learning course outline engine lock poisoned") = Some(engine);
    }

    /// Clone of the injected outline engine, `None` when unconfigured.
    pub fn course_outline_engine(&self) -> Option<Arc<dyn CourseOutlineAgentEngine>> {
        self.course_outline_engine
            .read()
            .ok()
            .and_then(|guard| guard.clone())
    }

    /// Inject the two-loop lesson content agent engine (wiring-time, before
    /// any request). Absent, `generate_lesson_content` falls back to the
    /// legacy two-stage pipeline.
    pub fn set_lesson_engine(&self, engine: Arc<dyn LessonContentAgentEngine>) {
        *self
            .lesson_engine
            .write()
            .expect("learning lesson engine lock poisoned") = Some(engine);
    }

    /// Clone of the injected lesson engine, `None` when unconfigured.
    pub fn lesson_engine(&self) -> Option<Arc<dyn LessonContentAgentEngine>> {
        self.lesson_engine
            .read()
            .ok()
            .and_then(|guard| guard.clone())
    }

    /// Test-only access to the underlying pool (e.g. to simulate a stale
    /// seeded course version).
    #[cfg(test)]
    pub(crate) fn pool_for_tests(&self) -> &SqlitePool {
        &self.pool
    }

    /// The injected knowledge service, or a conflict when the learning
    /// service was constructed without generation dependencies (used by the
    /// tutorial seed, which needs knowledge-base registration and file IO).
    pub(crate) fn injected_knowledge_service(&self) -> Result<Arc<KnowledgeService>, AppError> {
        self.knowledge_service
            .read()
            .map_err(|_| AppError::Internal("learning knowledge service lock poisoned".into()))?
            .clone()
            .ok_or_else(|| {
                crate::conflict::conflict(
                    "knowledge-backed learning is not configured",
                    crate::conflict::CAPABILITY_NOT_CONFIGURED,
                )
            })
    }

    async fn lesson_activities(
        &self,
        lesson_id: &LearningLessonId,
    ) -> Result<Vec<ActivityView>, AppError> {
        let rows = sqlx::query(
            "SELECT activity_id, kind, prompt, config_json, position FROM learning_activities \
             WHERE lesson_id = ? ORDER BY position, activity_id",
        )
        .bind(lesson_id.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        let mut activities = Vec::with_capacity(rows.len());
        for row in rows {
            let id: LearningActivityId =
                parse_id(row.try_get("activity_id").map_err(internal)?)?;
            let kind_text: String = row.try_get("kind").map_err(internal)?;
            let config: StoredActivityConfig = serde_json::from_str(
                &row.try_get::<String, _>("config_json").map_err(internal)?,
            )
            .map_err(internal)?;
            activities.push(ActivityView {
                id,
                kind: ActivityKind::try_from(kind_text.as_str())
                    .map_err(AppError::Internal)?,
                prompt: row.try_get("prompt").map_err(internal)?,
                options: config.options,
                matches: config.matches,
                position: row.try_get("position").map_err(internal)?,
            });
        }
        Ok(activities)
    }

}

fn parse_id<T>(value: String) -> Result<T, AppError>
where
    T: FromStr<Err = UuidV7Error>,
{
    value
        .parse()
        .map_err(|error| AppError::Internal(format!("invalid persisted ID {value}: {error}")))
}

/// `catch_unwind` 载荷转可读文案（panic 常把死因藏进载荷形态里；与
/// nomi-vimax `error.rs::panic_payload_message` 同职能——跨 crate 单源意图
/// = 各自 error 面，不强行合并）。非字符串载荷（`panic_any` 自定义载荷、
/// `panic = "abort"` 不可达）如实回退占位。
fn panic_payload_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<String>() {
        return message.clone();
    }
    if let Some(message) = payload.downcast_ref::<&str>() {
        return (*message).to_owned();
    }
    "unknown panic payload".into()
}

fn internal(error: impl std::fmt::Display) -> AppError {
    AppError::Internal(error.to_string())
}

/// RAII handle for one in-flight generation slot; dropping it releases the
/// (user, source key) pair so failed or cancelled generations never wedge
/// the user's next submit.
pub(crate) struct GenerationSlotGuard {
    slots: Arc<Mutex<HashSet<(UserId, String)>>>,
    key: (UserId, String),
}

impl Drop for GenerationSlotGuard {
    fn drop(&mut self) {
        if let Ok(mut slots) = self.slots.lock() {
            slots.remove(&self.key);
        }
    }
}

/// Status snapshot of one agent-session course generation: the entry the
/// session's status tool polls. `course_id`/`title` are filled only when
/// the generation completed; `error` only when it failed.
#[derive(Debug, Clone)]
pub struct AgentCourseJobView {
    /// running | completed | failed | cancelled.
    pub status: String,
    pub course_id: Option<String>,
    pub title: Option<String>,
    pub error: Option<String>,
}

/// Internal registry entry: the pollable snapshot plus the abort handle
/// that backs cancellation.
struct AgentCourseJobEntry {
    user_id: String,
    status: &'static str,
    course_id: Option<String>,
    title: Option<String>,
    error: Option<String>,
    abort: Option<tokio::task::AbortHandle>,
}

mod checkin;
// la2 批草稿内核（coach_draft_kernel）的 finish 门经本模块调
// assemble_nominations（提名候选装配与生产 gate_batch 同源单源）——可见性
// 放宽，零行为变化。
pub(crate) mod learning_graph;
pub use learning_graph::{
    DEFAULT_AUTO_REFILL_ENABLED, DEFAULT_MAINTENANCE_ENABLED,
    DEFAULT_MAINTENANCE_INTERVAL_MINUTES, FINDINGS_WATERMARK_SWITCH_ENV,
    MAINTENANCE_INTERVAL_MINUTES,
    is_findings_watermark_disabled_value,
};
mod capacity_feedback;
mod course;
mod course_outline;
mod generation_tasks;
mod generate;
mod growth_wake;
mod lesson;
mod lesson_draft;
pub(crate) mod lesson_sources;
mod memory;
mod open_judge;
mod progress;
mod quiz;
mod repair_followup;
mod review;
mod system_actions;
mod tags;
mod xp;

pub use lesson::{LessonGenerationAccepted, LessonRunStats};

pub use xp::CompanionXpSink;

pub(crate) use system_actions::{
    NewSystemAction, SYSTEM_ACTION_DEFAULT_LIMIT, SYSTEM_ACTION_MAX_LIMIT, system_action_limit,
};

/// 生长唤醒意图（sb2，ADR-0018 决定 4）：维护调度器（app-server）取走后对
/// 这一课跑一个仅挂载回合。
pub use growth_wake::GrowthWake;

/// 修补后重挂意图（m2）：维护调度器（app-server）取走后对这一课跑一个全量
/// 重挂回合（仅挂载，触发源 `repair_followup`）。
pub use repair_followup::RepairFollowupWake;

pub(crate) use crate::learning_graph::system_action::{
    SystemActionKind, SystemActionResult, SystemActionTrigger,
};

/// 课程语境词切片（u04 on 臂单源）：rs5 R-b 病历回放缝
/// （`learning_graph::replay_concept_review`）生产同缝复用——评审已知面的
/// 课程层增词与 `derive_naming_list` 调用点同一函数。
pub(crate) use learning_graph::course_context_terms;

/// 展示截断（按字符截、截动补省略号）：m3 概念缺口行
/// （`learning_graph::concept_gaps`，纯机械面）与挂载观察池行同一截断口径。
pub(crate) use learning_graph::truncate_text;

/// 判分观测面脱敏占位（n4 D9）：smoke grade 档把判底/作答原文注册进
/// `ArchivingCompleter` 时引用同一常量——占位文本单源。
pub use open_judge::{REDACTED_GROUNDING_PLACEHOLDER, REDACTED_RESPONSE_PLACEHOLDER};

pub(crate) use generation_tasks::{
    CANCELLED_MESSAGE, CountingCompleter, CancellationCompleter, GenerationTaskGuard,
    GenerationTaskRegistry, GenerationTaskView, KIND_BASIS_DECLARE, KIND_GROWTH, KIND_LESSON,
    KIND_OUTLINE, KIND_STRUCTURE, KIND_STRUCTURE_MOUNT, KIND_STRUCTURE_REPAIR,
    OBJECTIVE_KIND_SQL_LIST, PreRegisteredTask, STATE_RUNNING,
};

/// 等待本课程出现 applied 生长批（tests.rs 与 basis_tests.rs 共用的测试
/// utility，同 [`LearningService::pool_for_tests`] 惯例住本模块——跨测试
/// 模块不互引，双方各经父模块取用）。只等 applied 批：pending 行在生长
/// 开始即落库，等它会抢在落库前返回。
///
/// 上限 10s（2000 次 × 5ms 轮询）。历史 2.5s（500 次）上限在并行全量下
/// 偶发 `service::tests::growth_auto_triggers_on_lesson_completion`
/// 「growth batch did not land in time」。归因勘误（sf7 票面 2026-11-30）：
/// 起因是**进程级 env `NOMI_LEARNING_READY_TARGET` 竞争**（未串行的该测试
/// 与把它设成 3 的串行测试并发，触发线降到 1 时不生长，等多久都超时），
/// 不是并行冷启动下时长偏紧——放宽上限并不治病，处置是给受影响的测试加
/// `#[serial]`（sf5 范围 C）。上限保留 10s 作鲁棒性余量：间隔不变，正常
/// 落库仍在首次命中时立即返回；调用点不动。
#[cfg(test)]
async fn wait_for_growth_batch(service: &LearningService, course_id: &str) {
    for _ in 0..2000 {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM learning_growth_batches \
             WHERE course_id = ? AND status = 'applied'",
        )
        .bind(course_id)
        .fetch_one(service.pool_for_tests())
        .await
        .unwrap();
        if count > 0 {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    panic!("growth batch did not land in time");
}

/// 为直接向 `learning_concept_registry` 灌种子的测试夹具挂一条未删课程的活跃引用
/// （`role = 'assumes'` 不污染 `taught_ledger` 全局已教账），满足 ac2 / ADR-0017
/// 读侧活跃引用双保险。
#[cfg(test)]
pub(super) async fn anchor_concept_live(pool: &sqlx::SqlitePool, concept_id: &str) {
    const ANCHOR_COURSE: &str = "0190f5fe-7c00-7a00-8abc-aaaaaaaaaaaa";
    const ANCHOR_MODULE: &str = "0190f5fe-7c00-7a00-8abc-bbbbbbbbbbbb";
    const ANCHOR_LESSON: &str = "0190f5fe-7c00-7a00-8abc-cccccccccccc";
    sqlx::query(
        "INSERT OR IGNORE INTO learning_courses \
         (course_id, title, description, domain, version, course_kind, learning_goal, \
          learning_scope, structure_json, created_at, updated_at) \
         VALUES (?, '测试活跃锚课程', '', 'general', 1, 'learning_graph', '', '', '{}', 1, 1)",
    )
    .bind(ANCHOR_COURSE)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT OR IGNORE INTO learning_modules (module_id, course_id, title, description, position) \
         VALUES (?, ?, '锚模块', '', 0)",
    )
    .bind(ANCHOR_MODULE)
    .bind(ANCHOR_COURSE)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT OR IGNORE INTO learning_lessons \
         (lesson_id, module_id, title, summary, purpose, position, estimated_minutes) \
         VALUES (?, ?, '锚节点', '', 'p', 0, 10)",
    )
    .bind(ANCHOR_LESSON)
    .bind(ANCHOR_MODULE)
    .execute(pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT OR IGNORE INTO learning_lesson_concepts (lesson_id, concept_id, role, tier) \
         VALUES (?, ?, 'assumes', 'know')",
    )
    .bind(ANCHOR_LESSON)
    .bind(concept_id)
    .execute(pool)
    .await
    .unwrap();
}

#[cfg(test)]
mod basis_tests;
#[cfg(test)]
mod capacity_feedback_tests;
#[cfg(test)]
mod concept_search_tests;
#[cfg(test)]
mod concept_view_tests;
#[cfg(test)]
mod tests;

use self::course::CourseKbSources;
use self::lesson::validate_question_payload;
use self::progress::{ensure_review_item, evaluate, update_mastery_and_review};
use self::xp::{SettlementOutcome, settlement_db_error};
