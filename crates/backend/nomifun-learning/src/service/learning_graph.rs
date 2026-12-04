use super::*;

use super::progress::attempt_not_skipped_sql;
use crate::learning_graph::concept_gaps::{FindingRow, concept_gap_lines};
use crate::learning_graph::concept_search;
use crate::models::{ConceptSearchMode, ConceptSearchResults};

/// The single implicit module every learning-graph course hangs its node
/// lessons under (`learning_lessons.module_id` is NOT NULL). The graph UI
/// never renders modules; this row only satisfies the relational shape.
pub(crate) const GRAPH_MODULE_TITLE: &str = "学习图";

/// 「下一步推荐学习的节点」一次最多同时展示的数量。
pub(crate) const GRAPH_RECOMMEND_LIMIT: usize = 10;

/// 课程存活态（pg3/pg5 单源）：`Live` / `Archived` / `Missing`。比
/// `(live, enabled)` 少一个非法组合；调用方按自己的动作映射错误句。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CourseLiveness {
    Live,
    Archived,
    Missing,
}

/// 概念登记表邻近切片的行数上限（防上下文爆炸；登记表远超该值时教练以
/// 花名册/已教账为主，切片只服务撞名预防）。
const REGISTRY_EXCERPT_LIMIT: usize = 200;

/// findings 消费水位的运维开关（k02，learnhub #146/#147）：置 off/0/false
/// 时修补回合读全量留痕且不推水位（旧行为臂）。
pub const FINDINGS_WATERMARK_SWITCH_ENV: &str = "NOMI_LEARNING_FINDINGS_WATERMARK";

/// 开关取值判定（off/0/false；大小写与首尾空白宽容）。
pub fn is_findings_watermark_disabled_value(value: &str) -> bool {
    crate::is_off_switch_value(value)
}

/// 水位机制是否开启（未设/其它值 = 开启）。
fn findings_watermark_enabled() -> bool {
    std::env::var(FINDINGS_WATERMARK_SWITCH_ENV)
        .map(|value| !is_findings_watermark_disabled_value(&value))
        .unwrap_or(true)
}

/// u04 课程语境词（确定性切片，无 LLM）：课程标题 + 学习目标过 generation
/// 的 `context_word_slices`（w02 最大 munch：虚字分段 → 互含消解到不动点
/// → 去停用词 → 去重保序——跨词界二元垃圾不再产出；`term_slices` 本体
/// 不动，采样打分与检索查询仍吃二元）。on 臂（`NOMI_LEARNING_ANTI_LOOP`
/// 未设/非 off 值）= 切片词表——进教练每一批 prompt 与评审 user 的
/// 【课程语境词】块，并加入碎片点名清单的已知面（词对齐掩码，残片不再
/// 产生）；off 臂 = 空表（整面休眠，提示词逐字节回基线）。
pub(crate) fn course_context_terms(title: &str, goal: &str) -> Vec<String> {
    if !crate::learning_graph::anti_loop_enabled() {
        return Vec::new();
    }
    crate::generation::terms::context_word_slices(&format!("{title}\n{goal}"))
}

/// 自动维护设置缺省与边界（learnhub `infra/settings.rs` 同量级：缺省开、
/// 360 分钟、30..=10080；越界读侧回退缺省不报错）。
pub const DEFAULT_MAINTENANCE_ENABLED: bool = true;
pub const DEFAULT_MAINTENANCE_INTERVAL_MINUTES: i64 = 360;
pub const MAINTENANCE_INTERVAL_MINUTES: std::ops::RangeInclusive<i64> = 30..=10080;

/// 自动补批设置缺省（m10）：`learning.autoRefillEnabled` 缺省开——环境闸
/// `NOMI_LEARNING_AUTO_REFILL` 兜底（off = verdict 恒 Disabled）。
pub const DEFAULT_AUTO_REFILL_ENABLED: bool = true;

/// `search_concepts` 取行的硬上限（y03 评审）：登记表异常膨胀时保护单次工具
/// 调用的成本与延迟；命中上限即截断并 warn。共享 `registry_entries()` 保持
/// 无界（渲染/扩邻需要全集），detail 走 concept_id 精确查不受限。
const SEARCH_REGISTRY_LIMIT: i64 = 500;

/// 活跃非删课程引用 SQL 谓词（ac2 / ADR-0017 2026-12-03 修正案 §4 读侧双保险）：
/// 要求 `learning_concept_registry` 别名 `reg` 存在至少一条来自未删课程（含归档课，
/// `c.deleted_at IS NULL`）的课时概念引用或已会声明锚引用。用于 `registry_entries`、
/// `registry_entries_bounded`、`render_registry_excerpt`，确保即便存在未回填的
/// `deprecated = 0` 零引用孤儿行也不会渗入命名池与检索结果。
macro_rules! live_concept_ref_sql {
    () => {
        "(EXISTS (\
            SELECT 1 FROM learning_lesson_concepts lc \
            JOIN learning_lessons l ON l.lesson_id = lc.lesson_id \
            JOIN learning_modules m ON m.module_id = l.module_id \
            JOIN learning_courses c ON c.course_id = m.course_id AND c.deleted_at IS NULL \
            WHERE lc.concept_id = reg.concept_id\
        ) OR EXISTS (\
            SELECT 1 FROM learning_basis_declarations d \
            JOIN learning_courses c ON c.course_id = d.course_id AND c.deleted_at IS NULL, \
            json_each(d.concept_ids_json) je \
            WHERE je.value = reg.concept_id\
        ))"
    };
}

/// 布尔偏好的宽容解析（bool / "true"|"1"|"yes" / 1|0 / 其它回退缺省）：
/// maintenance 与 autoRefill 两个开关同式（k02 读侧纪律，坏值不报错）。
fn parse_bool_pref(parsed: &serde_json::Value, default: bool) -> bool {
    match parsed {
        serde_json::Value::Bool(flag) => *flag,
        serde_json::Value::String(text) => match text.trim().to_ascii_lowercase().as_str() {
            "true" | "1" | "yes" => true,
            "false" | "0" | "no" => false,
            _ => default,
        },
        serde_json::Value::Number(number) => match number.as_i64() {
            Some(1) => true,
            Some(0) => false,
            _ => default,
        },
        _ => default,
    }
}

/// 生长修复循环的轮数上限（g4：与结构门面同款 ≤3——首轮 + 至多 2 次带条款
/// 报告的重裁；形状违约/传输错误同样入轮次预算）。该上限只是成本/超时护栏，
/// 并非"两次即弃"的语义。
const GROWTH_MAX_ATTEMPTS: usize = 3;

/// 末轮打回源（sf17 R-2 终局种类判别的原料）：终局时 `stop_reason` 只有
/// exhausted / early_stop 两值，分不清「门错耗尽」与「评审打回耗尽」——
/// 本枚举记下**末轮**打回发生在哪个分支，与 `stop_reason` 组合成终局种类。
/// None = 尚无任何打回（预算/取消先于首轮打回；防御性：正常预算耗尽前
/// 必有打回）。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
enum RejectSource {
    #[default]
    None,
    /// 教练起草/重裁的输出契约或点修守卫打回（AttemptFail 收口）。
    Draft,
    /// 结构与语义门（gate_batch 报告）打回。
    Gate,
    /// 概念评审 problems 打回。
    Review,
    /// new_alias 未获复用裁决的机械守卫打回。
    Alias,
}

/// sf17 R-2 终局留痕（读数面非门禁，零行为变化）：末轮打回源 + 评审打回
/// 余量（problems 原文、rulings 索引、named/unnamed 计数）。每轮打回覆盖
/// ——只留末轮，不留历史。R-4（拆分，数据闸）若做，末轮 problems/rulings
/// 就是它的输入面；当前只有判别位与计数进 [`GrowthRunStats`] 读数。
#[derive(Default)]
struct TerminalTrace {
    source: RejectSource,
    review_problems: Vec<crate::learning_graph::ReviewProblem>,
    review_rulings: HashMap<String, String>,
    named_problems: usize,
    unnamed_problems: usize,
}

impl TerminalTrace {
    /// 非评审打回分支（起草契约 / 门 / 别名守卫）：换源并清评审余量——
    /// 终局若停在这里，末轮没有评审 problems。
    fn reset_to_non_review(&mut self, source: RejectSource) {
        *self = Self {
            source,
            ..Self::default()
        };
    }

    /// 评审打回分支（机械处置——裁决/转化/摘节点——后的真正打回余量）：
    /// 记 problems / rulings 原文，并按 node 精确命中候选稿节点标题计
    /// named/unnamed（批级 = node 空白、或对不上 → unnamed）。
    fn record_review(
        &mut self,
        problems: &[crate::learning_graph::ReviewProblem],
        rulings: &HashMap<String, String>,
        candidate: &crate::learning_graph::ProposedBatch,
    ) {
        let titles: HashSet<&str> = candidate
            .nodes
            .iter()
            .map(|node| node.title.trim())
            .collect();
        let named = problems
            .iter()
            .filter(|problem| {
                !problem.node.trim().is_empty() && titles.contains(problem.node.trim())
            })
            .count();
        *self = Self {
            source: RejectSource::Review,
            review_problems: problems.to_vec(),
            review_rulings: rulings.clone(),
            named_problems: named,
            unnamed_problems: problems.len() - named,
        };
    }
}

/// 终局种类判别位（sf17 R-2）：`stop_reason` × 末轮打回源逐分支对号——
/// success / budget_expired / cancelled 原样；exhausted / early_stop 按打
/// 回源细分为 gate_* / draft_* / review_rejected_* / alias_*。只加信息
/// 不改控制流：`stop_reason` 字符串本身逐字节不变。
fn terminal_kind(stop_reason: &str, source: RejectSource) -> String {
    match stop_reason {
        "success" | "budget_expired" | "cancelled" => stop_reason.to_owned(),
        other => {
            let suffix = if other == "early_stop" {
                "early_stop"
            } else {
                "exhausted"
            };
            match source {
                RejectSource::Gate => format!("gate_{suffix}"),
                RejectSource::Draft => format!("draft_{suffix}"),
                RejectSource::Review => format!("review_rejected_{suffix}"),
                RejectSource::Alias => format!("alias_{suffix}"),
                RejectSource::None => other.to_owned(),
            }
        }
    }
}

/// 自动补批墙钟预算（rs8，learnhub #257 `GrowBudget` 同构）：从自动补批
/// 任务起算的墙钟上界。注入决策在
/// [`LearningService::kick_growth_with_trigger`]——`None`（整个 Option 缺
/// 席）= 不限，手动 grow 缺省；只有自动补批臂（settlement / auto_refill
/// 两个触发源）注入。
///
/// **不是落位闸门**：预算只在 LLM 调用边界判定（每次 attempt 前 / 评审前 /
/// 重裁前），到点后不再发起新的起草/评审/重裁——已过全部门的批本尝试照常
/// 落位（note 留痕），未过门的批可见失败（缺口点名，不静默）。不中断在途
/// LLM 请求（同步接缝），判定本身纯内存零 IO。
pub(crate) struct GrowthBudget {
    /// 判定面：到点即超预算。字段私有——`GrowthBudget` 恒为「有限墙钟」，
    /// 不存在「无 deadline 的预算」这一组合；不限预算 = 注入点传 `None`。
    deadline: std::time::Instant,
    /// 预算墙钟秒数（仅文案/日志读数，不参与判定）。
    window_secs: u64,
}

impl GrowthBudget {
    /// 从墙钟秒数起算（`now + secs`）：自动补批臂构造预算的唯一入口。
    fn from_secs(secs: u64) -> Self {
        Self {
            deadline: std::time::Instant::now() + std::time::Duration::from_secs(secs),
            window_secs: secs,
        }
    }

    /// 是否已到点（纯内存；判定点只设在 LLM 调用边界，在途调用不被打断
    /// ——回包落定后的下一个判定点才生效）。测试臂先读进程槽
    /// （`TEST_BUDGET_EXPIRED_FLAG`）——确定性到点开关（单测强制边界时
    /// 序，不依赖真实时钟；生产不编译该臂）。
    fn expired(&self) -> bool {
        #[cfg(test)]
        if let Some(flag) = &*TEST_BUDGET_EXPIRED_FLAG.lock().expect("预算测试槽中毒") {
            if flag.load(std::sync::atomic::Ordering::SeqCst) {
                return true;
            }
        }
        std::time::Instant::now() >= self.deadline
    }

    /// 文案读数：「墙钟 10 分钟」/「墙钟 30 秒」。
    fn wall_label(&self) -> String {
        if self.window_secs >= 60 && self.window_secs % 60 == 0 {
            format!("墙钟 {} 分钟", self.window_secs / 60)
        } else {
            format!("墙钟 {} 秒", self.window_secs)
        }
    }
}

/// 超预算的可见失败文案（learnhub #257 `budget_failure` 同构）：
/// `自动补批超时（墙钟 N 分钟）：<缺口点名>`。前缀是测试与账本的断言面
/// （last 以「自动补批超时」开头），拼写单源防漂移。
fn budget_failure_message(budget: &GrowthBudget, detail: &str) -> String {
    format!("自动补批超时（{}）：{detail}", budget.wall_label())
}

/// rs8 预算到点判定的单一入口（growth_body 四处判定点同构面收敛）：预算
/// 在场且已到点时返回预算引用，否则 None。三处 break 判定点（attempt 前 /
/// 评审前 / 重裁前）各自只补「失败文案 + stop_reason + break」分工，落位
/// note 判定点补 note 留痕——判定本身纯内存零 IO。
fn expired_budget(budget: Option<&GrowthBudget>) -> Option<&GrowthBudget> {
    budget.filter(|budget| budget.expired())
}

/// 测试注入缝的进程内槽（rs8）：[`set_test_budget_expired_flag`] 装入的
/// 确定性到点开关，由 [`GrowthBudget::expired`] 每次判定直接读（测试各自
/// 装各自清）。进程全局态：测试必须 `#[serial]`，与写 env 的测试同律。
/// 测试辅助面：产品代码不读写。
#[cfg(test)]
static TEST_BUDGET_EXPIRED_FLAG: std::sync::Mutex<
    Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
> = std::sync::Mutex::new(None);

/// 装入/清除（`None`）预算到点测试开关（rs8 测试辅助面）。
#[cfg(test)]
pub(crate) fn set_test_budget_expired_flag(
    flag: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
) {
    *TEST_BUDGET_EXPIRED_FLAG.lock().expect("预算测试槽中毒") = flag;
}

/// 自动补批臂的预算构造（rs8）：`settlement` / `auto_refill` 两个自动触
/// 发源注入墙钟预算（system_action 枚举注释同款「自动补批触发①/②」——
/// 用户不在场的后台无界尾巴面）；manual 不注入（用户在场，上游同款不受
/// 限）。开关 `0` = 关（预算不注入，等效现行为）。
fn growth_budget_for_trigger(trigger: SystemActionTrigger) -> Option<GrowthBudget> {
    if !matches!(
        trigger,
        SystemActionTrigger::Settlement | SystemActionTrigger::AutoRefill
    ) {
        return None;
    }
    let secs = crate::switches::auto_refill_budget_secs()?;
    Some(GrowthBudget::from_secs(secs))
}

impl LearningService {

    // ── Course creation（建课 = 学习目标 → 知识结构生成，完成即停）────────

    /// 学习图课程创建入口（`GenerateCourseRequest.course_kind = learning_graph`）：
    /// 描述即学习目标，程度/基础声明可选（g2 输入最小化）。课程落库后
    /// **知识结构生成在后台启动**（双产物契约门 → structure_json 快照原子
    /// 落列，WS structure_* 事件驱动），**结构完成即停**（e3 声明窗口）——
    /// 首批生长不再自动衔接，改由用户在学习窗口显式触发（POST grow）。
    /// 接口立即返回课程详情，进度走 WS 与 generation_registry（状态/取消
    /// 端点共用）。
    pub(crate) async fn generate_learning_graph_course(
        &self,
        user_id: &UserId,
        request: &GenerateCourseRequest,
    ) -> Result<CourseDetail, AppError> {
        let topic = request
            .description
            .as_deref()
            .unwrap_or_default()
            .trim()
            .to_owned();
        if topic.is_empty() {
            return Err(AppError::BadRequest(
                "learning graph topic must not be empty".into(),
            ));
        }
        if topic.chars().count() > 200 {
            return Err(AppError::BadRequest("learning graph topic is too long".into()));
        }
        let proficiency_statement = optional_statement(
            request.proficiency_statement.as_deref(),
            "proficiency statement",
        )?;
        let learner_basis =
            optional_statement(request.learner_basis.as_deref(), "learner basis")?;
        let model_override = request.provider_id.as_ref().zip(request.model.as_deref());
        let _slot = self.acquire_generation_slot(user_id, "learning-graph-create".to_owned())?;
        // 提前校验生成依赖可用（未配置 provider 时建课即明确报错，而不是
        // 让它静默进入后台任务）。
        self.course_completer()?;

        let course_id = LearningCourseId::new();
        let module_id = LearningModuleId::new();
        let now = now_ms();
        let mut transaction = self.pool.begin().await.map_err(internal)?;
        // 声明落行（ADR-0020）：建课落行时写入两列，早于任何模型调用——
        // 声明随课程行存在，与结构生成的成败无关（首次生成失败或写前取消
        // 不再丢失，重生成从课程行恢复）。空声明绑 NULL（= 未声明）。
        sqlx::query(
            "INSERT INTO learning_courses \
             (course_id, title, description, domain, version, course_kind, learning_goal, \
              learner_basis, proficiency_statement, created_at, updated_at) \
             VALUES (?, ?, '', 'general', 1, 'learning_graph', ?, ?, ?, ?, ?)",
        )
        .bind(course_id.as_str())
        .bind(&topic)
        .bind(&topic)
        .bind(&learner_basis)
        .bind(&proficiency_statement)
        .bind(now)
        .bind(now)
        .execute(&mut *transaction)
        .await
        .map_err(internal)?;
        sqlx::query(
            "INSERT INTO learning_modules \
             (module_id, course_id, title, description, position) VALUES (?, ?, ?, '', 0)",
        )
        .bind(module_id.as_str())
        .bind(course_id.as_str())
        .bind(GRAPH_MODULE_TITLE)
        .execute(&mut *transaction)
        .await
        .map_err(internal)?;
        transaction.commit().await.map_err(internal)?;

        // 结构生成在后台跑（双产物契约门 → 快照落列），**完成即停**
        // （e3 声明窗口：结构就绪后前端给出门口声明窗口，首批生长改由用户
        // 显式触发——学习窗口「开始学习」= POST grow；learnhub ADR-0024
        // 语义：生长是学习动作的副作用，不是建课的副作用）。后台任务要求
        // 'static：模型偏好先持有化再入任务。
        // g3 冲突同步暴露：首结构生成的两把锁在请求生命周期内拿齐（新课程
        // UUID 实际撞不上冲突，但形状与 regenerate 收口一致，杜绝 spawn 后
        // Conflict 只 WARN 的静默面）。
        let (slot, registration) = self.admit_structure_generation(user_id, &course_id)?;
        let service = self.clone();
        let owner = user_id.clone();
        let course = course_id.clone();
        let structure_input = crate::learning_graph::structure_gen::StructureInput {
            goal: topic.clone(),
            proficiency_statement,
            learner_basis,
        };
        let spawn_override = model_override
            .map(|(provider, model)| (provider.clone(), model.to_owned()));
        tokio::spawn(async move {
            Self::run_detached_structure_generation(
                service,
                slot,
                registration,
                course,
                spawn_override,
                structure_input,
                "structure generation failed",
            )
            .await;
            // e3：不再衔接首生长。零节点时停摆臂本就拦住自动臂（m10 补批
            // 语义不动），首批 = 用户显式动作（POST grow，force 恒过停摆臂）。
        });

        self.course_detail(&course_id, Some(user_id)).await
    }

    // ── Structure generation（知识结构生成：双产物契约门 → 快照落列）────

    /// 运行知识结构生成：门面双产物过 gd.* 契约门 + 门口对账后，快照信封
    /// 原子写入 `structure_json`（重跑覆盖）。登记 generation_tasks 长任务
    /// （token 真取消——循环头检查 + 两次 LLM 调用 select! 竞速 + 快照写前
    /// 检查，写前取消 = 零快照）；WS structure_started/completed/failed/
    /// cancelled 四事件驱动前端；失败明示原因（含 provider 不支持
    /// json_object），课程保留、快照不动（重试 = 本方法重入）。
    pub async fn run_structure_generation(
        &self,
        course_id: &LearningCourseId,
        user_id: &UserId,
        model_override: Option<(&ProviderId, &str)>,
        input: &crate::learning_graph::structure_gen::StructureInput,
    ) -> Result<(), AppError> {
        self.require_live_graph_course(course_id).await?;
        let (_slot, registration) = self.admit_structure_generation(user_id, course_id)?;
        let task = self.generation_tasks.begin_registered(registration).await?;
        self.run_structure_generation_task(course_id, model_override, input, task)
            .await
    }

    /// g3 冲突同步暴露：结构生成的两把锁在请求生命周期内拿齐——每课程一把
    /// slot 锁 + registry 预登记（同键 `queued|running` 在场即 Conflict）。
    /// 冲突以 409 回路由，不再 spawn 后 WARN 静默（HTTP 恒 200 `kicked=true`
    /// 的病历面）。slot 锁在 registry 之前拿：registry 冲突时 slot guard
    /// RAII 自释放、不留半持锁；反序会留下一条永远无人接续准入的 queued
    /// 记录。返回的 slot guard 必须移交进后台任务（RAII）；登记凭证经
    /// `begin_registered` 接续准入（lesson 异步臂同款形状）——凭证被弃即
    /// 回收登记（sf8 弃窗兜底）。
    fn admit_structure_generation(
        &self,
        user_id: &UserId,
        course_id: &LearningCourseId,
    ) -> Result<(crate::service::GenerationSlotGuard, crate::service::PreRegisteredTask), AppError>
    {
        let slot_key = format!("learning-structure-{}", course_id.as_str());
        let slot = self.acquire_generation_slot(user_id, slot_key)?;
        let registration = self.generation_tasks.pre_register(
            crate::service::KIND_STRUCTURE,
            course_id.as_str(),
            None,
            "知识结构生成",
        )?;
        Ok((slot, registration))
    }

    /// spawn 侧共享样板（评审修复：首生长/重生成两处 16 行同形闭包收口）：
    /// slot guard RAII 移交 + `begin_registered` 接续准入 + 生成体运行。
    /// `failure_log` 参数化两臂唯一的日志文案差（首生长/重生成）；
    /// 「detached … never admitted」文案两臂共享。排队期取消 / 记录消失：
    /// 终态已由取消侧、注册表落账或凭证弃窗回收，无可收尾。语义零改动
    /// （growth/lesson 异步臂各走各自的形状，不在此列）。
    async fn run_detached_structure_generation(
        service: Self,
        slot: crate::service::GenerationSlotGuard,
        registration: crate::service::PreRegisteredTask,
        course: LearningCourseId,
        model_override: Option<(ProviderId, String)>,
        input: crate::learning_graph::structure_gen::StructureInput,
        failure_log: &'static str,
    ) {
        let spawn_override = model_override
            .as_ref()
            .map(|(provider, model)| (provider, model.as_str()));
        let _slot = slot; // RAII：任务结束（含 panic）即释放
        match service
            .generation_tasks
            .begin_registered(registration)
            .await
        {
            Ok(task) => {
                if let Err(error) = service
                    .run_structure_generation_task(&course, spawn_override, &input, task)
                    .await
                {
                    tracing::warn!(course = course.as_str(), %error, "{}", failure_log);
                }
            }
            // 排队期取消 / 记录消失：终态已由取消侧或注册表落账，无可收尾。
            Err(error) => {
                tracing::warn!(%error, "detached structure generation was never admitted")
            }
        }
    }

    /// 结构生成任务体（g3 拆分）：两把锁已由
    /// [`Self::admit_structure_generation`] 在请求生命周期内拿齐（冲突同步
    /// 409），本方法只跑生成体。任务 guard 随调用移交；slot guard 由 spawn
    /// 侧持有（RAII：任务结束含 panic 即释放）。
    async fn run_structure_generation_task(
        &self,
        course_id: &LearningCourseId,
        model_override: Option<(&ProviderId, &str)>,
        input: &crate::learning_graph::structure_gen::StructureInput,
        mut task: crate::service::GenerationTaskGuard,
    ) -> Result<(), AppError> {
        self.require_live_graph_course(course_id).await?;
        let token = task.token();
        task.set_step("structure", "正在生成知识结构与前置地形…");
        // attempt 起步同步初始化（v1 spec「任务启动 set_step 处同步初始化，
        // running 全程 attempt 非空」对齐）：首轮回写原本在生成循环入口——
        // begin 到循环之间（require_live await + set_step + completer 解析）
        // running 行 attempt=None。此处先置 1，循环回调照旧（首轮重复置 1
        // 无害，拒收重试按轮次覆盖）。
        task.set_attempt(1);
        self.emit_graph_event(
            course_id,
            "structure_started",
            serde_json::json!({
                "phase": crate::events::phase::STARTED,
                "text": "正在生成知识结构与前置地形…",
            }),
        );
        let completer = self.course_completer()?;
        // 相位耗时读数（e1）：计数包在内、取消包在门面内层——被取消竞速丢
        // 弃的调用不上报（观测面只算活着走完的调用）。
        let usage = task.usage();
        let counting = crate::service::CountingCompleter::new(completer.as_ref(), &usage);
        let result = crate::learning_graph::structure_gen::generate_structure_artifacts(
            &counting,
            model_override,
            input,
            Some(&token),
            // 轮次回写（v1 机器面）：门面每轮回调 → 注册表快照行 attempt。
            &|n| task.set_attempt(n),
        )
        .await;
        match result {
            Ok(artifacts) => {
                // 快照写前检查点（三轮 t2）：写前取消 = 零快照（磁盘无半
                // 成品的 allo 等价语义）。
                if token.is_cancelled() {
                    task.finish_cancelled();
                    self.emit_graph_event(
                        course_id,
                        "structure_cancelled",
                        serde_json::json!({
                            "phase": crate::events::phase::CANCELLED,
                            "outcome": "cancelled",
                        }),
                    );
                    return Err(crate::conflict::cancelled());
                }
                let mut envelope = crate::learning_graph::structure_gen::snapshot_envelope(
                    &artifacts.structure,
                    &artifacts.terrain,
                    now_ms(),
                );
                // 课程层旁键（m9）：重跑覆盖整信封重建时，lexicon 旁键从旧
                // 快照原样带过（本课程 slot 锁在手，无并发结构写）。
                let previous_snapshot: Option<String> = sqlx::query_scalar(
                    "SELECT structure_json FROM learning_courses WHERE course_id = ?",
                )
                .bind(course_id.as_str())
                .fetch_one(&self.pool)
                .await
                .map_err(internal)?;
                crate::learning_graph::lexicon::carry_lexicon_side_key(
                    &mut envelope,
                    previous_snapshot.as_deref(),
                );
                let snapshot = serde_json::to_string(&envelope).map_err(internal)?;
                // 程度声明写回（ADR-0020）：列空（建课未提供 / 存量背填落空）
                // 时把本次产物里的模型扩写写进课程行——列成为重生成、教练、
                // 挂载、修补、已会声明与课时生成的单一读源；已有值（学习者
                // 声明或此前扩写）零改写。COALESCE 单句原子完成；产物无该标
                // 量时绑 NULL，COALESCE 原样保留。learner_basis 永不从产物
                // 写（回执不回灌）。
                let model_proficiency = artifacts
                    .structure
                    .get("proficiency_statement")
                    .and_then(|value| value.as_str())
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .map(str::to_owned);
                let updated = sqlx::query(
                    "UPDATE learning_courses SET structure_json = ?, \
                     proficiency_statement = COALESCE(proficiency_statement, ?), updated_at = ? \
                     WHERE course_id = ? AND deleted_at IS NULL AND enabled = 1",
                )
                .bind(&snapshot)
                .bind(&model_proficiency)
                .bind(now_ms())
                .bind(course_id.as_str())
                .execute(&self.pool)
                .await
                .map_err(internal)?;
                if updated.rows_affected() == 0 {
                    return Err(crate::conflict::conflict(
                        "课程已删除/归档，结构不再写回",
                        crate::conflict::COURSE_ARCHIVED,
                    ));
                }
                let blocks = artifacts
                    .structure
                    .get("blocks")
                    .and_then(|blocks| blocks.as_array())
                    .map(Vec::len)
                    .unwrap_or(0);
                let doors = artifacts
                    .terrain
                    .get("doors")
                    .and_then(|doors| doors.as_array())
                    .map(Vec::len)
                    .unwrap_or(0);
                // 零标注读数（e2，learnhub check_door_references 同款 warn-only，
                // 刻意不加机械门）：门口对账已过、地形门口在场，却零块带门位
                // 标签——过门自检与已会声明将无命中（静默失活）。读数不拒收
                // 不回炉；标注块数随 info 行透出（smoke structure 档对照面，
                // 口径单源 = count_door_labeled_blocks）。
                let labeled = crate::learning_graph::structure_gen::count_door_labeled_blocks(
                    &artifacts.structure,
                );
                if doors > 0 && labeled == 0 {
                    tracing::warn!(
                        course = course_id.as_str(),
                        terrain_doors = doors,
                        labeled_blocks = labeled,
                        "结构门口对账通过但零块门位标签——door_refs 静默失活（过门自检与已会声明将无命中）"
                    );
                }
                tracing::info!(
                    course = course_id.as_str(),
                    blocks,
                    doors,
                    labeled,
                    "knowledge structure snapshot stored"
                );
                task.finish_done(format!("双产物落列（{blocks} 块 / {doors} 门）"));
                self.emit_graph_event(
                    course_id,
                    "structure_completed",
                    serde_json::json!({
                        "phase": crate::events::phase::COMPLETED,
                        "blocks": blocks,
                        "doors": doors,
                    }),
                );
                Ok(())
            }
            Err(error) => {
                let cancelled = token.is_cancelled()
                    || error.to_string().contains(crate::service::CANCELLED_MESSAGE);
                if cancelled {
                    task.finish_cancelled();
                    self.emit_graph_event(
                        course_id,
                        "structure_cancelled",
                        serde_json::json!({
                            "phase": crate::events::phase::CANCELLED,
                            "outcome": "cancelled",
                        }),
                    );
                } else {
                    task.finish_failed(error.to_string());
                    self.emit_graph_event(
                        course_id,
                        "structure_failed",
                        serde_json::json!({
                            "phase": crate::events::phase::FAILED,
                            "error": error.to_string(),
                        }),
                    );
                }
                Err(error)
            }
        }
    }

    /// 重跑知识结构生成（g2：重生成 = 换参考地图不换课，快照原子覆盖）。
    /// 输入从课程行恢复（ADR-0020 单一真相源）：目标 = learning_goal（回退
    /// 标题）；基础/程度声明 = 课程行两列，请求补传的声明（`Some`）先按建
    /// 课口径校验并落行再读——`Some("")` = 显式清除为未声明（NULL），`None`
    /// = 沿用课程行现值。程度列空时的只读兜底 = 快照回执（存量背填落空或
    /// 写回失败）；基础声明无兜底：地形回执 `learner_basis_assumed`（缺省
    /// 「纯零基础（未声明）」）是假定起点，回读它等于把占位文案当成学习者
    /// 提供的声明回灌（ac10 病历）。后台执行，进度走 WS 事件。
    pub async fn regenerate_structure(
        &self,
        user_id: &UserId,
        course_id: &LearningCourseId,
        model_override: Option<(&ProviderId, &str)>,
        learner_basis: Option<&str>,
        proficiency_statement: Option<&str>,
    ) -> Result<bool, AppError> {
        self.require_live_graph_course(course_id).await?;
        let course = sqlx::query(
            "SELECT title, learning_goal, structure_json, learner_basis, proficiency_statement \
             FROM learning_courses WHERE course_id = ?",
        )
        .bind(course_id.as_str())
        .fetch_one(&self.pool)
        .await
        .map_err(internal)?;
        let title: String = course.try_get("title").map_err(internal)?;
        let goal: String = course.try_get("learning_goal").map_err(internal)?;
        let snapshot: Option<String> = course.try_get("structure_json").map_err(internal)?;
        let row_basis: Option<String> = course.try_get("learner_basis").map_err(internal)?;
        let row_proficiency: Option<String> =
            course.try_get("proficiency_statement").map_err(internal)?;
        // 补传声明先校验（可选声明的归一同建课口径：trim、空即 None、
        // 超 500 字 400）——校验拒绝行值零改动（有测试钉）。
        let next_basis = match learner_basis {
            None => row_basis.clone(),
            Some(raw) => optional_statement(Some(raw), "learner basis")?,
        };
        let next_proficiency = match proficiency_statement {
            None => row_proficiency.clone(),
            Some(raw) => optional_statement(Some(raw), "proficiency statement")?,
        };
        let envelope: Option<serde_json::Value> = snapshot
            .as_deref()
            .map(serde_json::from_str)
            .transpose()
            .map_err(internal)?;
        // g3 冲突同步暴露：两把锁（slot + registry 预登记）在请求生命周期内
        // 拿齐，冲突 = 409 回路由——不再 spawn 后 WARN、HTTP 恒 200
        // `kicked=true`（2026-11-09 病历：1ms 200 + 后台 WARN + UI 零反馈）。
        // CR-05（评审顺序语义）：准入提到补传落行**之前**——生成在途时补传
        // 被 409 拒绝，课程行保持旧值（被拒的请求不得改状态，与 >400 校验
        // 拒绝「行值零改动」同语义；红绿样
        // regenerate_conflict_with_redeclaration_leaves_course_row_untouched）。
        // 准入前只做只读准备（校验 + 快照解析），准入到 spawn 之间只剩补传
        // UPDATE 一个可失败点：失败即提前返回，slot guard RAII 自释放、登记
        // 凭证被弃即回收登记（sf8 弃窗兜底）——与首生长路径（准入后直入
        // spawn）同款形状，不漏半持锁、不漏在途登记。
        let (slot, registration) = self.admit_structure_generation(user_id, course_id)?;
        if next_basis.as_deref() != row_basis.as_deref()
            || next_proficiency.as_deref() != row_proficiency.as_deref()
        {
            sqlx::query(
                "UPDATE learning_courses SET learner_basis = ?, proficiency_statement = ?, \
                 updated_at = ? \
                 WHERE course_id = ? AND deleted_at IS NULL AND enabled = 1",
            )
            .bind(&next_basis)
            .bind(&next_proficiency)
            .bind(now_ms())
            .bind(course_id.as_str())
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        }
        // 程度声明读侧兜底（只读）：列空时回读快照回执——回执里的模型扩写
        // 是课程事实，存量背填落空 / 写回失败的行靠它保住程度面。
        let proficiency = next_proficiency
            .or_else(|| receipt_proficiency_statement(envelope.as_ref()));
        let input = crate::learning_graph::structure_gen::StructureInput {
            goal: if goal.trim().is_empty() { title } else { goal },
            proficiency_statement: proficiency,
            learner_basis: next_basis,
        };
        let service = self.clone();
        let owner = user_id.clone();
        let course = course_id.clone();
        let spawn_override =
            model_override.map(|(provider, model)| (provider.clone(), model.to_owned()));
        tokio::spawn(async move {
            Self::run_detached_structure_generation(
                service,
                slot,
                registration,
                course,
                spawn_override,
                input,
                "structure regeneration failed",
            )
            .await;
        });
        Ok(true)
    }

    /// 结构挂载回合（j08，三轮 g1「结构转活文档·上」）：把待挂集节点逐条
    /// 挂到结构块（导航事实）。显式命令触发、单课串行（slot 锁）、可取消；
    /// 待挂集空 = skipped（零 LLM 零写）；落盘 = 挂载行单行原子覆盖
    /// （merge upsert：本轮替换、未评估保留、孤儿清出）。
    ///
    /// y04：默认 manual 触发包装（路由/显式命令）；维护 tick 走
    /// [`Self::run_structure_mount_with_trigger`] 传 `timer`。
    pub async fn run_structure_mount(
        &self,
        user_id: &UserId,
        course_id: &LearningCourseId,
        model_override: Option<(&ProviderId, &str)>,
    ) -> Result<crate::models::MountRoundSummary, AppError> {
        self.run_structure_mount_with_trigger(
            user_id,
            course_id,
            model_override,
            SystemActionTrigger::Manual,
        )
        .await
    }

    /// 结构挂载回合（trigger 显式版）：终态写一条系统动作账——mounted = Done，
    /// 真失败 = Failed；skipped（零工作）、同键忙拒/任务键在途（Conflict）与
    /// 用户取消都零行。账本 fail-open，写失败不阻断回合。
    pub async fn run_structure_mount_with_trigger(
        &self,
        user_id: &UserId,
        course_id: &LearningCourseId,
        model_override: Option<(&ProviderId, &str)>,
        trigger: SystemActionTrigger,
    ) -> Result<crate::models::MountRoundSummary, AppError> {
        use crate::learning_graph::mounting;
        self.require_live_graph_course(course_id).await?;
        let slot_key = format!("learning-mount-{}", course_id.as_str());
        let _slot = self.acquire_generation_slot(user_id, slot_key)?;
        let mut task = self.begin_generation_task(
            crate::service::KIND_STRUCTURE_MOUNT,
            course_id.as_str(),
            None,
            "结构挂载",
        ).await?;
        let token = task.token();
        task.set_step("mount", "正在挂载节点到结构块…");
        self.emit_graph_event(
            course_id,
            "structure_mount_started",
            serde_json::json!({ "phase": crate::events::phase::STARTED }),
        );

        // 结构快照与宪章（宪章三项 + 结构参考行的数据源）。无结构 = 冲突
        // （先跑结构生成再挂载）。
        let course = sqlx::query(
            "SELECT title, learning_goal, structure_json, learner_basis, proficiency_statement \
             FROM learning_courses WHERE course_id = ?",
        )
        .bind(course_id.as_str())
        .fetch_one(&self.pool)
        .await
        .map_err(internal)?;
        let title: String = course.try_get("title").map_err(internal)?;
        let goal: String = course.try_get("learning_goal").map_err(internal)?;
        let structure_raw: String = sqlx::query_scalar(
            "SELECT structure_json FROM learning_courses WHERE course_id = ?",
        )
        .bind(course_id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?
        .filter(|raw: &String| !raw.trim().is_empty())
        .ok_or_else(|| {
            crate::conflict::conflict(
                "课程还没有知识结构快照——先生成结构再挂载",
                crate::conflict::COURSE_NO_STRUCTURE,
            )
        })?;
        let envelope: serde_json::Value = serde_json::from_str(&structure_raw).map_err(internal)?;
        let structure = envelope
            .get("structure")
            .ok_or_else(|| AppError::Internal("结构快照信封缺 structure".into()))?;
        // 声明读课程行（ADR-0020）：程度列空回读快照回执（模型扩写——存量
        // 背填落空/写回失败的只读兜底）；基础列空 = 未声明，占位文案与结构
        // 生成同源（地形回执的假定起点不再读回作输入）。
        let row_basis: Option<String> = course.try_get("learner_basis").map_err(internal)?;
        let proficiency = declaration_column(course.try_get("proficiency_statement").map_err(internal)?)
            .or_else(|| receipt_proficiency_statement(Some(&envelope)))
            .unwrap_or_default();
        let basis = row_basis
            .filter(|text| !text.trim().is_empty())
            .unwrap_or_else(|| "（未提供——按纯零基础处理）".to_owned());
        let (hash, hash_version) = mounting::hash_structure_column(&structure_raw);

        // 块参考行与 slug 集合。
        let mut block_rows: Vec<(String, String)> = Vec::new();
        if let Some(blocks) = structure.get("blocks").and_then(|value| value.as_array()) {
            for block in blocks {
                let slug = block.get("slug").and_then(|value| value.as_str()).unwrap_or("");
                let name = block.get("name").and_then(|value| value.as_str()).unwrap_or("");
                if slug.trim().is_empty() {
                    continue;
                }
                let spine = block.get("spine").and_then(|value| value.as_str()).unwrap_or("");
                let stage = block.get("stage").and_then(|value| value.as_str()).unwrap_or("");
                let note = block.get("note").and_then(|value| value.as_str()).unwrap_or("");
                block_rows.push((slug.to_owned(), name.to_owned()));
                let _ = (spine, stage, note);
            }
        }
        let block_slugs: std::collections::HashSet<String> =
            block_rows.iter().map(|(slug, _)| slug.clone()).collect();

        // 现存节点（现存且启用课程内的课时，图守卫已过；标题逐字）。
        let node_rows: Vec<String> = sqlx::query_scalar(
            "SELECT l.title FROM learning_lessons l \
             JOIN learning_modules m ON m.module_id = l.module_id \
             WHERE m.course_id = ? ORDER BY l.position, l.lesson_id",
        )
        .bind(course_id.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        let node_titles = node_rows;
        let node_title_set: std::collections::HashSet<String> =
            node_titles.iter().cloned().collect();

        // 既有挂载行 + stale 判定（按存量 hash_version 选算法比较）。
        let existing_row: Option<(String, i64, i64)> = sqlx::query_as(
            "SELECT mounts_json, structure_hash, hash_version \
             FROM learning_structure_mounts WHERE course_id = ?",
        )
        .bind(course_id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?;
        let (existing, stale) = match &existing_row {
            Some((mounts_json, stored_hash, stored_version)) => {
                let value: serde_json::Value =
                    serde_json::from_str(mounts_json).map_err(internal)?;
                (
                    mounting::parse_mount_entries(&value),
                    mounting::mounts_stale(*stored_hash, *stored_version, &structure_raw),
                )
            }
            None => (Vec::new(), true),
        };

        // 待挂集；空 = skipped（零 LLM 零写）。
        let pending = if stale {
            node_titles.clone()
        } else {
            mounting::pending_nodes(&node_titles, &existing, &block_slugs)
        };
        // y04 账本判据读数（终态行 only；skipped 不落账）。
        let ledger_basis = format!("pending_mount={} stale={stale}", pending.len());
        if pending.is_empty() {
            task.finish_done("挂载跳过：无待挂节点");
            self.emit_graph_event(
                course_id,
                "structure_mount_completed",
                serde_json::json!({ "phase": crate::events::phase::COMPLETED, "outcome": "skipped" }),
            );
            return Ok(crate::models::MountRoundSummary {
                status: "skipped".into(),
                pending_nodes: 0,
                mounted_nodes: 0,
                outside_nodes: existing
                    .iter()
                    .filter(|entry| entry.blocks.is_empty())
                    .count(),
                total_entries: existing.len(),
                stale,
                structure_hash: hash as i64,
            });
        }

        // 回合输入（七件）。
        let structure_blocks = block_rows
            .iter()
            .map(|(slug, name)| format!("- {slug} | {name}"))
            .collect::<Vec<_>>()
            .join("\n");
        let pending_lines = pending
            .iter()
            .map(|title| format!("- {title}"))
            .collect::<Vec<_>>()
            .join("\n");
        let existing_text = if existing.is_empty() {
            "（无——首次挂载）".to_owned()
        } else {
            let items: Vec<serde_json::Value> =
                existing.iter().map(mounting::MountEntry::to_json).collect();
            serde_json::json!({ "mounts": items }).to_string()
        };
        let round_input = mounting::MountRoundInput {
            goal: if goal.trim().is_empty() { &title } else { goal.as_str() },
            proficiency_statement: &proficiency,
            learner_basis: &basis,
            structure_blocks: &structure_blocks,
            pending_nodes: &pending_lines,
            existing_mounts: &existing_text,
        };

        let completer = self.course_completer()?;
        // 契约门的覆盖面按**待挂集**校验（`validate_mounts` 的 `node_titles`
        // 语义）：fresh 行上的增量挂载，提示词明写既有挂载「不要重复输出」，
        // 模型只答待挂集是合规回包——不得再要求它为已挂节点重出条目。全量
        // 节点集只用于下面 `merge_mounts` 的孤儿过滤。
        let pending_set: std::collections::HashSet<String> =
            pending.iter().cloned().collect();
        let evaluated = mounting::run_mount_round(
            completer.as_ref(),
            model_override,
            &round_input,
            &block_slugs,
            &pending_set,
            Some(&token),
        )
        .await;
        let evaluated = match evaluated {
            Ok(entries) => entries,
            Err(error) => {
                let cancelled = token.is_cancelled()
                    || error.to_string().contains(crate::service::CANCELLED_MESSAGE);
                if cancelled {
                    task.finish_cancelled();
                    self.emit_graph_event(
                        course_id,
                        "structure_mount_cancelled",
                        serde_json::json!({ "phase": crate::events::phase::CANCELLED }),
                    );
                } else {
                    // y04：真失败 = Failed 终态行（取消零行）。
                    self.record_system_action(
                        ledger_action(
                            course_id,
                            SystemActionKind::MaintenanceMount,
                            trigger,
                            SystemActionResult::Failed,
                            user_id,
                        )
                        .basis(&ledger_basis)
                        .reason(error.to_string()),
                    )
                    .await;
                    task.finish_failed(error.to_string());
                    self.emit_graph_event(
                        course_id,
                        "structure_mount_failed",
                        serde_json::json!({ "phase": crate::events::phase::FAILED, "error": error.to_string() }),
                    );
                }
                return Err(error);
            }
        };
        // 写前检查点（与结构生成同款）。
        if token.is_cancelled() {
            task.finish_cancelled();
            self.emit_graph_event(
                course_id,
                "structure_mount_cancelled",
                serde_json::json!({ "phase": crate::events::phase::CANCELLED }),
            );
            return Err(crate::conflict::cancelled());
        }

        // 单行原子覆盖（merge upsert）。
        let merged = mounting::merge_mounts(
            &existing,
            &evaluated,
            &pending,
            &node_title_set,
            &block_slugs,
        );
        let payload = mounting::entries_json(&merged);
        // pg3 迟到写守卫：墓碑/归档课不再写挂载（挂载是导航事实，删课会清）。
        match self.course_liveness(course_id).await? {
            CourseLiveness::Live => {}
            CourseLiveness::Missing => {
                return Err(AppError::NotFound(format!("course {course_id}")));
            }
            CourseLiveness::Archived => {
                return Err(crate::conflict::conflict(
                    "课程已归档，挂载不再写回",
                    crate::conflict::COURSE_ARCHIVED,
                ));
            }
        }
        sqlx::query(
            "INSERT INTO learning_structure_mounts \
             (course_id, mounts_json, structure_hash, hash_version, updated_at) \
             VALUES (?, ?, ?, ?, ?) \
             ON CONFLICT(course_id) DO UPDATE SET \
               mounts_json = excluded.mounts_json, \
               structure_hash = excluded.structure_hash, \
               hash_version = excluded.hash_version, \
               updated_at = excluded.updated_at",
        )
        .bind(course_id.as_str())
        .bind(&payload)
        .bind(hash as i64)
        .bind(hash_version)
        .bind(now_ms())
        .execute(&self.pool)
        .await
        .map_err(internal)?;
        let mounted = evaluated.iter().filter(|entry| !entry.blocks.is_empty()).count();
        let outside = evaluated.iter().filter(|entry| entry.blocks.is_empty()).count();
        // y04：mounted = 终态 Done 行。
        self.record_system_action(
            ledger_action(
                course_id,
                SystemActionKind::MaintenanceMount,
                trigger,
                SystemActionResult::Done,
                user_id,
            )
            .basis(&ledger_basis),
        )
        .await;
        task.finish_done(format!(
            "挂载完成：{}/{} 挂入块，{} 结构外",
            mounted,
            pending.len(),
            outside
        ));
        self.emit_graph_event(
            course_id,
            "structure_mount_completed",
            serde_json::json!({
                "phase": crate::events::phase::COMPLETED,
                "outcome": "mounted",
                "mounted": mounted,
                "pending": pending.len(),
            }),
        );
        Ok(crate::models::MountRoundSummary {
            status: "mounted".into(),
            pending_nodes: pending.len(),
            mounted_nodes: mounted,
            outside_nodes: outside,
            total_entries: merged.len(),
            stale: false,
            structure_hash: hash as i64,
        })
    }

    /// 结构修补回合（j09，结构转活文档·下）：触发门槛 = findings 非空 ∪
    /// 挂载观察非空（皆空 = skipped 零 LLM 零写）；ops 空 = noop（LLM 已跑
    /// 不写盘）；ops 应用后 gd.* 全量重过零放宽 → 结构快照原子写 → 修补审
    /// 计行落表。**级联口径（ADR-0017）**：本回合不动挂载——hash 变即既有
    /// 挂载待重评估（mounts_stale），不建逐 op 跟迁；全量重挂是**另一个回合**
    /// （m2：applied 之后登记一次修补后重挂，见 `service::repair_followup`）。
    ///
    /// y04：默认 manual 触发包装（路由/显式命令）；维护 tick 走
    /// [`Self::run_structure_repair_with_trigger`] 传 `timer`。
    pub async fn run_structure_repair(
        &self,
        user_id: &UserId,
        course_id: &LearningCourseId,
        model_override: Option<(&ProviderId, &str)>,
    ) -> Result<crate::models::StructureRepairSummary, AppError> {
        self.run_structure_repair_with_trigger(
            user_id,
            course_id,
            model_override,
            SystemActionTrigger::Manual,
        )
        .await
    }

    /// 结构修补回合（trigger 显式版）：终态写一条系统动作账——applied =
    /// Done，真失败 = Failed；noop/skipped（零工作）、同键忙拒/任务键在途
    /// （Conflict）与用户取消都零行。账本 fail-open，写失败不阻断回合。
    ///
    /// m2（R-b）：applied 的结构写盘**之后**立即登记一次修补后重挂意图（ADR-
    /// 0019：结构已经变了就必须重挂），排在修补审计行、Done 账本行与水位
    /// 推进之前——这几步写了也可能失败并让本函数以 Err 返回，登记不能跟着
    /// 一次记账失败一起丢。结构变了挂载就整体失效，重挂作为独立的仅挂载
    /// 回合跑（触发源 `repair_followup`，见
    /// [`Self::register_repair_followup_wake`]）。noop 结构没变、失败 / 取消
    /// 没改结构，都不登记。
    pub async fn run_structure_repair_with_trigger(
        &self,
        user_id: &UserId,
        course_id: &LearningCourseId,
        model_override: Option<(&ProviderId, &str)>,
        trigger: SystemActionTrigger,
    ) -> Result<crate::models::StructureRepairSummary, AppError> {
        use crate::learning_graph::structure_ops;
        self.require_live_graph_course(course_id).await?;
        let slot_key = format!("learning-repair-{}", course_id.as_str());
        let _slot = self.acquire_generation_slot(user_id, slot_key)?;
        let mut task = self.begin_generation_task(
            crate::service::KIND_STRUCTURE_REPAIR,
            course_id.as_str(),
            None,
            "结构修补",
        ).await?;
        let token = task.token();
        task.set_step("repair", "正在按留痕与观察修补结构…");
        self.emit_graph_event(
            course_id,
            "structure_repair_started",
            serde_json::json!({ "phase": crate::events::phase::STARTED }),
        );

        // 结构快照 + 宪章。
        let course = sqlx::query(
            "SELECT title, learning_goal, structure_json, learner_basis, proficiency_statement \
             FROM learning_courses WHERE course_id = ?",
        )
        .bind(course_id.as_str())
        .fetch_one(&self.pool)
        .await
        .map_err(internal)?;
        let title: String = course.try_get("title").map_err(internal)?;
        let goal: String = course.try_get("learning_goal").map_err(internal)?;
        let structure_raw: String = sqlx::query_scalar(
            "SELECT structure_json FROM learning_courses WHERE course_id = ?",
        )
        .bind(course_id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?
        .filter(|raw: &String| !raw.trim().is_empty())
        .ok_or_else(|| {
            crate::conflict::conflict(
                "课程还没有知识结构快照——先生成结构再修补",
                crate::conflict::COURSE_NO_STRUCTURE,
            )
        })?;
        let envelope: serde_json::Value = serde_json::from_str(&structure_raw).map_err(internal)?;
        let structure = envelope
            .get("structure")
            .cloned()
            .ok_or_else(|| AppError::Internal("结构快照信封缺 structure".into()))?;
        let terrain = envelope.get("terrain").cloned().unwrap_or(serde_json::Value::Null);
        // 声明读课程行（ADR-0020）：程度列空回读快照回执（模型扩写——存量
        // 背填落空/写回失败的只读兜底）；基础列空 = 未声明，占位文案与结构
        // 生成同源（地形回执的假定起点不再读回作输入）。
        let row_basis: Option<String> = course.try_get("learner_basis").map_err(internal)?;
        let proficiency = declaration_column(course.try_get("proficiency_statement").map_err(internal)?)
            .or_else(|| receipt_proficiency_statement(Some(&envelope)))
            .unwrap_or_default();
        let basis = row_basis
            .filter(|text| !text.trim().is_empty())
            .unwrap_or_else(|| "（未提供——按纯零基础处理）".to_owned());
        let (old_hash, _old_hash_version) =
            crate::learning_graph::mounting::hash_structure_column(&structure_raw);

        // 触发面：findings 行（k02 水位化——只读未消费留痕）+ 挂载观察。
        // off 臂 = 水位恒 0 读全量且不推（旧行为）。
        let watermark_enabled = findings_watermark_enabled();
        let watermark = if watermark_enabled {
            self.findings_watermark(course_id).await?
        } else {
            0
        };
        let finding_rows: Vec<(i64, String, String, String, String, String)> = sqlx::query_as(
            "SELECT seq, source, node, field, issue, advice FROM learning_structure_findings \
             WHERE course_id = ? AND seq > ? ORDER BY seq",
        )
        .bind(course_id.as_str())
        .bind(watermark)
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        // 本回合消费上界 = 本回合读到的最大 seq（成功终态才推进）。
        let consumed_through = finding_rows.last().map(|row| row.0);
        // sf16 R2（map §十裁决）：修补输入按 field 排除教练类留痕
        // （`concept_gaps::COACH_ONLY_FINDING_FIELDS`——missing-row /
        // provenance_voided 进教练缺口块，不进修补 LLM 输入；修补只会结构
        // op，读了也处置不了）。只滤**输入文本**，消费口径不动：
        // consumed_through 仍取全部行的最大 seq——这些行会显示「修补已读」
        // 但实际没被读过，代价按裁决接受；触发判定（maintenance_needs 不分
        // field）也不动，任何新行仍触发 needs_repair（既有语义）。
        let input_rows: Vec<_> = finding_rows
            .iter()
            .filter(|(_, _, _, field, _, _)| {
                !crate::learning_graph::concept_gaps::COACH_ONLY_FINDING_FIELDS
                    .contains(&field.trim())
            })
            .collect();
        let findings_text = if input_rows.is_empty() {
            "（无留痕）".to_owned()
        } else {
            input_rows
                .iter()
                .map(|(_, source, node, field, issue, advice)| {
                    format!(
                        "- [{source}] {node}.{field}: {issue}（建议：{advice}）",
                        node = node.trim(),
                        field = field.trim()
                    )
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        let blocks_for_obs: Vec<(String, String)> = structure
            .get("blocks")
            .and_then(|value| value.as_array())
            .map(|blocks| {
                blocks
                    .iter()
                    .filter_map(|block| {
                        let slug = block.get("slug")?.as_str()?.to_owned();
                        let name = block.get("name")?.as_str()?.to_owned();
                        Some((slug, name))
                    })
                    .collect()
            })
            .unwrap_or_default();
        let mounts_json: Option<String> = sqlx::query_scalar(
            "SELECT mounts_json FROM learning_structure_mounts WHERE course_id = ?",
        )
        .bind(course_id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?;
        let has_mount_row = mounts_json.is_some();
        let mount_entries: Vec<crate::learning_graph::mounting::MountEntry> = mounts_json
            .map(|raw| {
                crate::learning_graph::mounting::parse_mount_entries(
                    &serde_json::from_str::<serde_json::Value>(&raw).unwrap_or(serde_json::Value::Null),
                )
            })
            .unwrap_or_default();
        // 挂载观察只在挂载回合已跑过时派生（无挂载行的课程没有挂载事实，
        // 「空块」无从谈起——修补触发门槛不被未挂载课程常驻点燃）。
        let observations = if has_mount_row {
            crate::learning_graph::mounting::mount_observations(&blocks_for_obs, &mount_entries)
        } else {
            Vec::new()
        };
        let observations_text = if observations.is_empty() {
            "（无观察）".to_owned()
        } else {
            observations
                .iter()
                .map(|(kind, detail)| format!("- [{kind}] {detail}"))
                .collect::<Vec<_>>()
                .join("\n")
        };

        // y04 账本判据读数（终态行 only；skipped/noop 不落账）。
        let ledger_basis = format!(
            "unconsumed={} observations={}",
            finding_rows.len(),
            observations.len()
        );

        // 触发门槛：皆空 = skipped（零 LLM 零写）。
        if finding_rows.is_empty() && observations.is_empty() {
            task.finish_done("修补跳过：无留痕与观察");
            // R-e 读数：回合结果级 info，每个 Ok 出口一行。
            tracing::info!(
                course = course_id.as_str(),
                trigger = trigger.as_str(),
                status = "skipped",
                ops = 0_usize,
                old_hash = old_hash as i64,
                new_hash = old_hash as i64,
                mounts_stale = false,
                "structure repair round finished"
            );
            self.emit_graph_event(
                course_id,
                "structure_repair_completed",
                serde_json::json!({ "phase": crate::events::phase::COMPLETED, "outcome": "skipped" }),
            );
            return Ok(crate::models::StructureRepairSummary {
                status: "skipped".into(),
                old_hash: old_hash as i64,
                new_hash: old_hash as i64,
                applied: Vec::new(),
                cascade: Vec::new(),
                mounts_stale: false,
                noop: false,
                skipped: true,
            });
        }

        // 回合输入（七件）。快照投影含主干名单（u08）——add_block 的 spine
        // 逐字合法源；块/边行与既有投影逐字同形。
        let structure_snapshot = structure_ops::repair_snapshot_text(&structure);
        let round_input = structure_ops::RepairRoundInput {
            goal: if goal.trim().is_empty() { &title } else { goal.as_str() },
            proficiency_statement: &proficiency,
            learner_basis: &basis,
            structure_snapshot: &structure_snapshot,
            findings: &findings_text,
            mount_observations: &observations_text,
        };

        let completer = self.course_completer()?;
        let ops = structure_ops::run_repair_round(
            completer.as_ref(),
            model_override,
            &round_input,
            &structure,
            &terrain,
            Some(&token),
        )
        .await;
        let ops = match ops {
            Ok(ops) => ops,
            Err(error) => {
                let cancelled = token.is_cancelled()
                    || error.to_string().contains(crate::service::CANCELLED_MESSAGE);
                if cancelled {
                    task.finish_cancelled();
                    self.emit_graph_event(
                        course_id,
                        "structure_repair_cancelled",
                        serde_json::json!({ "phase": crate::events::phase::CANCELLED }),
                    );
                } else {
                    // y04：真失败 = Failed 终态行（取消零行）。
                    self.record_system_action(
                        ledger_action(
                            course_id,
                            SystemActionKind::MaintenanceRepair,
                            trigger,
                            SystemActionResult::Failed,
                            user_id,
                        )
                        .basis(&ledger_basis)
                        .reason(error.to_string()),
                    )
                    .await;
                    task.finish_failed(error.to_string());
                    self.emit_graph_event(
                        course_id,
                        "structure_repair_failed",
                        serde_json::json!({ "phase": crate::events::phase::FAILED, "error": error.to_string() }),
                    );
                }
                return Err(error);
            }
        };
        if token.is_cancelled() {
            task.finish_cancelled();
            self.emit_graph_event(
                course_id,
                "structure_repair_cancelled",
                serde_json::json!({ "phase": crate::events::phase::CANCELLED }),
            );
            return Err(crate::conflict::cancelled());
        }

        let noop = ops.is_empty();
        let (new_structure, cascade) = if noop {
            (structure.clone(), Vec::new())
        } else {
            let mut candidate = structure.clone();
            let cascade = match structure_ops::apply_ops(&mut candidate, &ops) {
                Ok(cascade) => cascade,
                Err(error) => {
                    let message = format!("修补意图无法应用（结构与审计均未改动）：{error}");
                    // y04：真失败（LLM 已跑、意图应用不了）= Failed 终态行。
                    self.record_system_action(
                        ledger_action(
                            course_id,
                            SystemActionKind::MaintenanceRepair,
                            trigger,
                            SystemActionResult::Failed,
                            user_id,
                        )
                        .basis(&ledger_basis)
                        .reason(&message),
                    )
                    .await;
                    task.finish_failed(message.clone());
                    return Err(AppError::UnprocessableEntity(message));
                }
            };
            // st.ops.apply：gd.* 全量重过零放宽——任一**红条**拒整回合。
            // y01：L1 名字形态只出 `gd.blocks.name_hint` 警告（不阻断），与
            // learnhub 维护面同款——这里只留读数，L0 纯标点仍硬拒。
            let mut violations = crate::learning_graph::structure_contract::validate_structure(&candidate);
            violations.extend(crate::learning_graph::structure_contract::reconcile_doors(
                &candidate,
                &terrain,
            ));
            let name_hints = violations
                .iter()
                .filter(|item| item.code == "gd.blocks.name_hint")
                .count();
            if name_hints > 0 {
                tracing::info!(
                    course = course_id.as_str(),
                    name_hints,
                    "structure repair name hints (non-blocking)"
                );
            }
            let red: Vec<_> = violations.iter().filter(|item| !item.warning).collect();
            if !red.is_empty() {
                let owned: Vec<crate::learning_graph::structure_contract::ContractViolation> =
                    red.into_iter().cloned().collect();
                let report = crate::learning_graph::structure_contract::format_violations(&owned);
                let message = format!(
                    "修补后的结构未通过全量复核（结构与审计均未改动）：\n{report}"
                );
                self.record_system_action(
                    ledger_action(
                        course_id,
                        SystemActionKind::MaintenanceRepair,
                        trigger,
                        SystemActionResult::Failed,
                        user_id,
                    )
                    .basis(&ledger_basis)
                    .reason(&message),
                )
                .await;
                task.finish_failed(report.clone());
                return Err(AppError::UnprocessableEntity(message));
            }
            (candidate, cascade)
        };
        let mut next_envelope = serde_json::json!({
            "version": crate::learning_graph::structure_gen::STRUCTURE_ENVELOPE_VERSION,
            "generated_at": envelope.get("generated_at").cloned().unwrap_or(serde_json::json!(now_ms())),
            "structure": new_structure,
            "terrain": terrain,
        });
        // 课程层旁键（m9）：修补重写信封时 lexicon 旁键原样带过。
        crate::learning_graph::lexicon::attach_lexicon_side_key(
            &mut next_envelope,
            envelope.get(crate::learning_graph::lexicon::COURSE_LEXICON_KEY),
        );
        let new_structure_raw = serde_json::to_string(&next_envelope).map_err(internal)?;
        let (new_hash, new_hash_version) =
            crate::learning_graph::mounting::hash_structure_column(&new_structure_raw);
        // 结构已改 = 既有挂载待重评估。Done 行的 basis 与重挂登记都要用它，所以
        // 在写盘之前先算。
        let mounts_stale = old_hash != new_hash;
        if !noop {
            // 结构快照原子写（唯一权威；pg3：墓碑/归档课不再写回）。
            let updated = sqlx::query(
                "UPDATE learning_courses SET structure_json = ?, updated_at = ? \
                 WHERE course_id = ? AND deleted_at IS NULL AND enabled = 1",
            )
            .bind(&new_structure_raw)
            .bind(now_ms())
            .bind(course_id.as_str())
            .execute(&self.pool)
            .await
            .map_err(internal)?;
            if updated.rows_affected() == 0 {
                return Err(crate::conflict::conflict(
                    "课程已删除/归档，结构不再写回",
                    crate::conflict::COURSE_ARCHIVED,
                ));
            }
            // m2（R-b / D1）：结构已改 = 既有挂载整体失效 → 登记一次全量重挂。
            // 登记紧跟结构写盘（ADR-0019：结构已经变了就必须重挂）：修补审计
            // 行与 Done 账本行都排在它之后，且写了也可能失败并让本函数以 Err
            // 返回——登记不能跟着一次记账失败一起丢。失败 / 取消路径在前面
            // 就 return 了，到不了这里；noop 也不进这个分支。
            self.register_repair_followup_wake(course_id, user_id).await;
            // 修补审计行。
            let ops_log: Vec<serde_json::Value> = ops
                .iter()
                .map(|op| {
                    serde_json::json!({
                        "op": op.label(),
                        "reason": op.reason(),
                    })
                })
                .collect();
            let _ = sqlx::query(
                "INSERT INTO learning_structure_repairs \
                 (ts, course_id, old_hash, new_hash, hash_version, result, ops_json, note) \
                 VALUES (?, ?, ?, ?, ?, 'applied', ?, ?)",
            )
            .bind(now_ms())
            .bind(course_id.as_str())
            .bind(old_hash as i64)
            .bind(new_hash as i64)
            .bind(new_hash_version)
            .bind(
                crate::envelope::write_envelope(
                    crate::envelope::REPAIR_OPS_SCHEMA_VERSION,
                    &crate::envelope::OpsLog { ops: ops_log },
                )
                .map_err(internal)?,
            )
            .bind(cascade.join("；"))
            .execute(&self.pool)
            .await
            .map_err(internal)?;
            // y04：applied = 终态 Done 行。basis 追加 op 条数与挂载失效读数
            // （R-e：动作簿里能直接读到「改了几处、挂载是否因此失效」）；失败
            // 行保持原样。
            self.record_system_action(
                ledger_action(
                    course_id,
                    SystemActionKind::MaintenanceRepair,
                    trigger,
                    SystemActionResult::Done,
                    user_id,
                )
                .basis(&format!(
                    "{ledger_basis} ops={} stale={}",
                    ops.len(),
                    i32::from(mounts_stale)
                )),
            )
            .await;
        }
        // noop 不落审计行（learnhub 同款「无修补动作不留档案」——评估过、
        // 无修补动作是合法结论，但没发生的事不造档案）。
        let applied: Vec<String> = ops.iter().map(|op| op.label()).collect();
        // 水位推进（k02）：applied/noop 才算本回合读到的留痕已消费；失败
        // 路径在函数前面已 return，skipped 路径没有可推进的留痕。
        if watermark_enabled {
            if let Some(through) = consumed_through {
                self.advance_findings_watermark(course_id, through).await?;
            }
        }
        task.finish_done(if noop {
            "修补完成：本轮无修补动作（noop）".to_owned()
        } else {
            format!("修补完成：{} 条 op 应用", applied.len())
        });
        let status = if noop { "noop" } else { "applied" };
        // R-e 读数：回合结果级 info，每个 Ok 出口一行（applied / noop）。
        tracing::info!(
            course = course_id.as_str(),
            trigger = trigger.as_str(),
            status,
            ops = applied.len(),
            old_hash = old_hash as i64,
            new_hash = new_hash as i64,
            mounts_stale,
            "structure repair round finished"
        );
        self.emit_graph_event(
            course_id,
            "structure_repair_completed",
            serde_json::json!({
                "phase": crate::events::phase::COMPLETED,
                "outcome": if noop { "noop" } else { "applied" },
                "applied": applied.len(),
            }),
        );
        Ok(crate::models::StructureRepairSummary {
            status: status.into(),
            old_hash: old_hash as i64,
            new_hash: new_hash as i64,
            applied,
            cascade,
            mounts_stale,
            noop,
            skipped: false,
        })
    }

    /// findings warn 通道落表（j09）：逐条追加进
    /// `learning_structure_findings`（source = concept-review）；坏行（issue
    /// 空）跳过 warn 不 Broken——留痕是线索不是第二真相。
    async fn record_review_findings(
        &self,
        course_id: &LearningCourseId,
        findings: &[crate::learning_graph::ReviewFinding],
    ) {
        // 行数据在这里成形（trim 单源在共享通道内再做一遍无害）：node/
        // field/advice 照评审结论逐条落。
        let rows: Vec<(String, String, String, String)> = findings
            .iter()
            .map(|finding| {
                (
                    finding.node.clone(),
                    finding.field.clone(),
                    finding.issue.clone(),
                    finding.advice.clone(),
                )
            })
            .collect();
        self.append_structure_findings(course_id, "concept-review", "review", rows)
            .await;
    }

    /// 预算触发事件落 findings（rs8 R-c）：一行 `source = 'growth-budget'`
    /// ——到点 / 停在哪 / 剩余缺口点名（issue = 同一条可见失败文案）。与
    /// j09 同律：留痕是线索不是第二真相，坏行/落表失败只 warn 不阻断。
    async fn record_budget_finding(&self, course_id: &LearningCourseId, issue: &str) {
        self.append_structure_findings(
            course_id,
            "growth-budget",
            "budget",
            vec![(String::new(), String::new(), issue.to_owned(), String::new())],
        )
        .await;
    }

    /// findings 落表共享私有通道（j09 评审留痕 + rs8 预算留痕同一模板）：
    /// 每课程单调 seq 取号（`COALESCE(MAX(seq),0)+1`，x06——水位锚它而非
    /// 自增 id；回合持 generation slot 单写者，取号与插入之间无并发源）→
    /// 逐行 INSERT（`source` 参数化）→ 任何失败只 warn 不阻断。行数据 =
    /// (node, field, issue, advice) 四元组（trim 在此单源）；issue 空的坏行
    /// 跳过并 warn（线索行坏档不落）。取号失败整批放弃（warn 不 Broken）。
    /// `label` 只进日志措辞（"review finding …" / "budget finding …"）。
    async fn append_structure_findings(
        &self,
        course_id: &LearningCourseId,
        source: &'static str,
        label: &str,
        rows: Vec<(String, String, String, String)>,
    ) {
        let now = now_ms();
        let mut next_seq: i64 = match sqlx::query_scalar(
            "SELECT COALESCE(MAX(seq), 0) + 1 FROM learning_structure_findings WHERE course_id = ?",
        )
        .bind(course_id.as_str())
        .fetch_one(&self.pool)
        .await
        {
            Ok(seq) => seq,
            Err(error) => {
                tracing::warn!(
                    course = course_id.as_str(),
                    error = %error,
                    "{label} finding seq lookup failed — 留痕不阻断生长"
                );
                return;
            }
        };
        for (node, field, issue, advice) in rows {
            let (node, field, issue, advice) = (
                node.trim(),
                field.trim(),
                issue.trim(),
                advice.trim(),
            );
            if issue.is_empty() {
                tracing::warn!(
                    course = course_id.as_str(),
                    "{label} finding with empty issue skipped (线索行坏档不落)"
                );
                continue;
            }
            let result = sqlx::query(
                "INSERT INTO learning_structure_findings \
                 (ts, course_id, seq, source, node, field, issue, advice) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(now)
            .bind(course_id.as_str())
            .bind(next_seq)
            .bind(source)
            .bind(node)
            .bind(field)
            .bind(issue)
            .bind(advice)
            .execute(&self.pool)
            .await;
            match result {
                Ok(_) => next_seq += 1,
                Err(error) => tracing::warn!(
                    course = course_id.as_str(),
                    error = %error,
                    "{label} finding insert failed — 留痕不阻断生长"
                ),
            }
        }
    }

    // ── 维护水位 + 自动维护回合（k02）────────────────────────────────────

    /// 当前消费水位（锚 findings 的每课程 seq；不再按 MAX(id) 钳制——seq
    /// 随 bundle 原值复制，还原后水位不漂移）。
    async fn findings_watermark(&self, course_id: &LearningCourseId) -> Result<i64, AppError> {
        let stored: Option<i64> = sqlx::query_scalar(
            "SELECT findings_watermark FROM learning_maintenance_state WHERE course_id = ?",
        )
        .bind(course_id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?;
        Ok(stored.unwrap_or(0).max(0))
    }

    /// 推进消费水位（只升不降：`max(旧值, 新值)` 的原子 upsert；seq 游标
    /// 无需钳制）。成功回合才调用。
    async fn advance_findings_watermark(
        &self,
        course_id: &LearningCourseId,
        through_seq: i64,
    ) -> Result<(), AppError> {
        let through = through_seq.max(0);
        sqlx::query(
            "INSERT INTO learning_maintenance_state \
             (course_id, findings_watermark, updated_at) VALUES (?, ?, ?) \
             ON CONFLICT(course_id) DO UPDATE SET \
             findings_watermark = MAX(findings_watermark, excluded.findings_watermark), \
             updated_at = excluded.updated_at",
        )
        .bind(course_id.as_str())
        .bind(through)
        .bind(now_ms())
        .execute(&self.pool)
        .await
        .map_err(internal)?;
        Ok(())
    }

    /// 维护需求纯读判定（k02 `maintenance_needs`）：零 LLM。归档/软删/非图
    /// 课程/无结构 = `eligible = false`（不在扫描面）。
    pub async fn maintenance_needs(
        &self,
        course_id: &LearningCourseId,
    ) -> Result<crate::models::MaintenanceNeedsView, AppError> {
        let course: Option<(String, Option<i64>, i64, Option<String>)> = sqlx::query_as(
            "SELECT course_kind, deleted_at, enabled, structure_json \
             FROM learning_courses WHERE course_id = ?",
        )
        .bind(course_id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?;
        let ineligible = crate::models::MaintenanceNeedsView {
            eligible: false,
            unconsumed_findings: 0,
            pending_mounts: 0,
            mounts_stale: false,
            needs_repair: false,
            needs_mount: false,
        };
        let Some((course_kind, deleted_at, enabled, structure_json)) = course else {
            return Ok(ineligible);
        };
        let Some(structure_raw) = structure_json.filter(|raw| !raw.trim().is_empty()) else {
            return Ok(ineligible);
        };
        if deleted_at.is_some() || enabled == 0 || course_kind != "learning_graph" {
            return Ok(ineligible);
        }

        // 未消费留痕（水位之后的条数；off 臂 = 全量）。
        let watermark = if findings_watermark_enabled() {
            self.findings_watermark(course_id).await?
        } else {
            0
        };
        let unconsumed_findings: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM learning_structure_findings \
             WHERE course_id = ? AND seq > ?",
        )
        .bind(course_id.as_str())
        .bind(watermark)
        .fetch_one(&self.pool)
        .await
        .map_err(internal)?;

        // 挂载面：待挂集（未评估 ∪ 失效 slug）+ stale（按存量 hash_version
        // 选算法比较/无挂载行）。
        let node_titles: Vec<String> = sqlx::query_scalar(
            "SELECT l.title FROM learning_lessons l \
             JOIN learning_modules m ON m.module_id = l.module_id \
             WHERE m.course_id = ? ORDER BY l.position, l.lesson_id",
        )
        .bind(course_id.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        let mount_row: Option<(String, i64, i64)> = sqlx::query_as(
            "SELECT mounts_json, structure_hash, hash_version \
             FROM learning_structure_mounts WHERE course_id = ?",
        )
        .bind(course_id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?;
        let envelope: serde_json::Value =
            serde_json::from_str(&structure_raw).map_err(internal)?;
        let block_slugs: std::collections::HashSet<String> = envelope
            .pointer("/structure/blocks")
            .and_then(|value| value.as_array())
            .map(|blocks| {
                blocks
                    .iter()
                    .filter_map(|block| block.get("slug")?.as_str())
                    .filter(|slug| !slug.trim().is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let (existing, mounts_stale) = match &mount_row {
            Some((mounts_json, stored_hash, stored_version)) => {
                let value: serde_json::Value =
                    serde_json::from_str(mounts_json).unwrap_or(serde_json::Value::Null);
                (
                    crate::learning_graph::mounting::parse_mount_entries(&value),
                    crate::learning_graph::mounting::mounts_stale(
                        *stored_hash,
                        *stored_version,
                        &structure_raw,
                    ),
                )
            }
            None => (Vec::new(), true),
        };
        let pending_mounts = if mounts_stale {
            node_titles.len()
        } else {
            crate::learning_graph::mounting::pending_nodes(
                &node_titles,
                &existing,
                &block_slugs,
            )
            .len()
        };

        Ok(crate::models::MaintenanceNeedsView {
            eligible: true,
            unconsumed_findings,
            pending_mounts,
            mounts_stale,
            needs_repair: unconsumed_findings > 0 || mounts_stale,
            needs_mount: pending_mounts > 0 || mounts_stale,
        })
    }

    /// 自动维护设置（k02）：`learning.maintenanceAutoEnabled` +
    /// `learning.maintenanceIntervalMinutes`。缺省开 / 360 分钟；越界或坏值
    /// 读侧回退缺省（dailyXpGoal 同款）。
    pub async fn maintenance_settings(&self) -> crate::models::MaintenanceSettings {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT key, value FROM client_preferences \
             WHERE key IN ('learning.maintenanceAutoEnabled', \
                           'learning.maintenanceIntervalMinutes')",
        )
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();
        let mut settings = crate::models::MaintenanceSettings {
            enabled: DEFAULT_MAINTENANCE_ENABLED,
            interval_minutes: DEFAULT_MAINTENANCE_INTERVAL_MINUTES,
        };
        for (key, value) in rows {
            let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&value) else {
                continue;
            };
            match key.as_str() {
                "learning.maintenanceAutoEnabled" => {
                    settings.enabled = parse_bool_pref(&parsed, DEFAULT_MAINTENANCE_ENABLED);
                }
                "learning.maintenanceIntervalMinutes" => {
                    settings.interval_minutes = parsed
                        .as_i64()
                        .filter(|minutes| MAINTENANCE_INTERVAL_MINUTES.contains(minutes))
                        .unwrap_or(DEFAULT_MAINTENANCE_INTERVAL_MINUTES);
                }
                _ => {}
            }
        }
        settings
    }

    /// 自动补批开关合力（m10）：环境闸 `NOMI_LEARNING_AUTO_REFILL`（off =
    /// 恒 Disabled）∧ 设置 `learning.autoRefillEnabled`（缺省开；坏值读侧
    /// 回退缺省，写侧拒绝在 nomifun-system）。任一关闭即 Disabled。
    pub async fn auto_refill_enabled(&self) -> bool {
        if !crate::learning_graph::auto_refill_env_enabled() {
            return false;
        }
        let raw: Option<String> = sqlx::query_scalar(
            "SELECT value FROM client_preferences WHERE key = 'learning.autoRefillEnabled'",
        )
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();
        let Some(raw) = raw else {
            return DEFAULT_AUTO_REFILL_ENABLED;
        };
        let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&raw) else {
            return DEFAULT_AUTO_REFILL_ENABLED;
        };
        parse_bool_pref(&parsed, DEFAULT_AUTO_REFILL_ENABLED)
    }

    /// 自动补批判定（m10 触发②）：纯读零 LLM 零写入——守卫与 grow 同源
    /// （`require_live_graph_course`：非图课程/软删 404、归档 409），裁决
    /// 三态如实读数（Disabled 臂不藏），停摆臂随行（空图 = stalled，前端
    /// 以此抑制自动补批）。无副作用：不占 slot、不 spawn。
    pub async fn growth_verdict(
        &self,
        user_id: &UserId,
        course_id: &LearningCourseId,
    ) -> Result<crate::models::GrowthVerdictView, AppError> {
        self.require_live_graph_course(course_id).await?;
        let enabled = self.auto_refill_enabled().await;
        let ready_count = self.ready_count(course_id, user_id).await?;
        let verdict = crate::learning_graph::auto_refill_verdict(ready_count, enabled);
        let stalled = self.growth_stalled(course_id).await?;
        Ok(crate::models::GrowthVerdictView {
            verdict: verdict.as_str().to_owned(),
            ready_count,
            trigger: crate::learning_graph::ready_trigger(),
            enabled,
            stalled,
        })
    }

    /// 一次自动维护回合（k02，learnhub `tick_with` 同构）：逐 enabled 图
    /// 课程纯读判定 → **先修补后挂载**；busy/失败跳过该课（含挂载）；
    /// 零工作 = 零任务零 LLM。归档课（enabled=0）与软删课不在扫描面。
    /// findings 水位是 `findings.readings` 的消费侧；调度器（app-server）
    /// 负责节奏与开关，本函数只跑一轮。
    pub async fn run_maintenance_tick(
        &self,
        user_id: &UserId,
        model_override: Option<(&ProviderId, &str)>,
    ) -> Result<crate::models::MaintenanceTickReport, AppError> {
        let course_ids: Vec<String> = sqlx::query_scalar(
            "SELECT course_id FROM learning_courses \
             WHERE deleted_at IS NULL AND enabled = 1 \
             AND course_kind = 'learning_graph' \
             AND structure_json IS NOT NULL AND trim(structure_json) <> '' \
             ORDER BY course_id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        let mut report = crate::models::MaintenanceTickReport {
            scanned: course_ids.len(),
            idle: 0,
            courses: Vec::new(),
        };
        for raw in course_ids {
            let Ok(course_id) = LearningCourseId::parse(&raw) else {
                continue;
            };
            let needs = match self.maintenance_needs(&course_id).await {
                Ok(needs) => needs,
                Err(error) => {
                    report.courses.push(crate::models::MaintenanceCourseOutcome {
                        course_id: raw,
                        needs: crate::models::MaintenanceNeedsView {
                            eligible: false,
                            unconsumed_findings: 0,
                            pending_mounts: 0,
                            mounts_stale: false,
                            needs_repair: false,
                            needs_mount: false,
                        },
                        repair: None,
                        mount: None,
                        recheck: None,
                        skipped_busy: false,
                        error: Some(error.to_string()),
                    });
                    continue;
                }
            };
            if needs.is_idle() {
                report.idle += 1;
                continue;
            }
            let mut outcome = crate::models::MaintenanceCourseOutcome {
                course_id: raw,
                needs: needs.clone(),
                repair: None,
                mount: None,
                recheck: None,
                skipped_busy: false,
                error: None,
            };
            // 先修补：失败/在途 = 跳过该课含挂载（不掩错）。
            if needs.needs_repair {
                match self
                    .run_structure_repair_with_trigger(
                        user_id,
                        &course_id,
                        model_override,
                        SystemActionTrigger::Timer,
                    )
                    .await
                {
                    Ok(summary) => outcome.repair = Some(summary.status),
                    Err(error) => {
                        // 两种冲突变体同答（sf5）：带原因码的 409（已归档 / 已取消 /
                        // 结构缺失）照旧记 skipped_busy——与裸 Conflict 逐字等价。
                        outcome.skipped_busy = error.is_conflict();
                        outcome.error = Some(error.to_string());
                        report.courses.push(outcome);
                        continue;
                    }
                }
                // 修补可能改了结构 → 重判定（挂载 stale 随之点亮）。
                outcome.recheck = Some(self.maintenance_needs(&course_id).await?);
            }
            let after = outcome.recheck.as_ref().unwrap_or(&needs);
            if after.needs_mount {
                match self
                    .run_structure_mount_with_trigger(
                        user_id,
                        &course_id,
                        model_override,
                        SystemActionTrigger::Timer,
                    )
                    .await
                {
                    Ok(summary) => outcome.mount = Some(summary.status),
                    Err(error) => {
                        outcome.error = Some(error.to_string());
                        report.courses.push(outcome);
                        continue;
                    }
                }
            }
            report.courses.push(outcome);
        }
        Ok(report)
    }

    /// 课程存活态（quiz 读面/start 与删课守卫共用；不区分课程类型）。
    pub(super) async fn course_liveness(
        &self,
        course_id: &LearningCourseId,
    ) -> Result<CourseLiveness, AppError> {
        let row: Option<(Option<i64>, i64)> = sqlx::query_as(
            "SELECT deleted_at, enabled FROM learning_courses WHERE course_id = ?",
        )
        .bind(course_id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?;
        Ok(match row {
            Some((None, enabled)) if enabled != 0 => CourseLiveness::Live,
            Some((None, _)) => CourseLiveness::Archived,
            _ => CourseLiveness::Missing,
        })
    }

    /// 学习图课程守卫（对齐软删语义 + 现存且启用口径）：存在、未软删、未
    /// 归档、且是学习图课程。已归档 = 人面错误（可恢复），不是 404。
    async fn require_live_graph_course(&self, course_id: &LearningCourseId) -> Result<(), AppError> {
        let row: Option<(String, Option<i64>, i64)> = sqlx::query_as(
            "SELECT course_kind, deleted_at, enabled FROM learning_courses WHERE course_id = ?",
        )
        .bind(course_id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?;
        let Some((kind, deleted_at, enabled)) = row else {
            return Err(AppError::NotFound(format!("course {course_id}")));
        };
        if deleted_at.is_some() {
            return Err(AppError::NotFound(format!("course {course_id}")));
        }
        if enabled == 0 {
            return Err(crate::conflict::conflict(
                "课程已归档，恢复后可继续学习",
                crate::conflict::COURSE_ARCHIVED,
            ));
        }
        if kind != CourseKind::LearningGraph.as_str() {
            return Err(AppError::NotFound(format!("learning graph course {course_id}")));
        }
        Ok(())
    }

    // ── Growth（就绪 < 3 触发 / 手动显式，共用一条管道）────────────────────

    /// 触发一次生长。`force = false` 时（节点完成自动触发）就绪存量不低于
    /// [`crate::learning_graph::ready_trigger`] 就什么都不做；`force = true`
    ///（手动显式触发）总是补到 [`crate::learning_graph::ready_target`]。
    /// 返回是否真的启动了后台生长。
    ///
    /// y04：默认 manual 触发包装（显式命令）；结算钩子走
    /// [`Self::kick_growth_with_trigger`] 传 `settlement`，自动补批端点传
    /// `auto_refill`。
    pub async fn kick_growth(
        &self,
        user_id: &UserId,
        course_id: &LearningCourseId,
        force: bool,
        model_override: Option<(&ProviderId, &str)>,
    ) -> Result<bool, AppError> {
        self.kick_growth_with_trigger(
            user_id,
            course_id,
            force,
            model_override,
            SystemActionTrigger::Manual,
        )
        .await
    }

    /// 触发一次生长（trigger 显式版）：trigger 只进动作簿（终态 done/failed
    /// 一行），不改变任何裁决/门/槽行为。
    pub async fn kick_growth_with_trigger(
        &self,
        user_id: &UserId,
        course_id: &LearningCourseId,
        force: bool,
        model_override: Option<(&ProviderId, &str)>,
        trigger: SystemActionTrigger,
    ) -> Result<bool, AppError> {
        // 安排面守卫（三轮 g3）：生长只服务现存且启用的学习图课程——归档课
        // 的手动/自动触发都给人面错误（可恢复），不再烧教练预算。
        self.require_live_graph_course(course_id).await?;
        let ready_count = self.ready_count(course_id, user_id).await?;
        // 自动臂的门消费 verdict 纯函数（m10 显式化，行为等价重构）：默认
        // 开关组合下与原 `ready_count >= READY_TRIGGER → Ok(false)` 门逐字
        // 同语义；开关关 = Disabled 同样在此早退。手动 force 不进裁决——
        // 补批开关只管自动臂，手动补充永远可达（ADR-0010 豁免纪律）。
        if !force {
            let enabled = self.auto_refill_enabled().await;
            if crate::learning_graph::auto_refill_verdict(ready_count, enabled)
                != crate::learning_graph::AutoRefillVerdict::Due
            {
                return Ok(false);
            }
        }
        // 停摆臂只约束自动触发；手动 force 永远豁免（ADR-0010：只留空图臂）。
        if !force && self.growth_stalled(course_id).await? {
            return Ok(false);
        }
        // 每课程一把 slot 锁：进行中的生长让重复触发快速退出（自动触发
        // 静默容忍，手动触发报冲突）。
        let slot_key = format!("graph-growth-{}", course_id.as_str());
        let slot = match self.acquire_generation_slot(user_id, slot_key) {
            Ok(slot) => slot,
            Err(_) if !force => return Ok(false),
            Err(error) => return Err(error),
        };
        let engine = crate::learning_graph::GrowthRunner {
            course_id: course_id.clone(),
            user_id: user_id.clone(),
            model_override: model_override
                .map(|(provider, model)| (provider.to_owned(), model.to_owned())),
            trigger,
            ready_count,
        };
        let service = self.clone();
        // rs8 预算注入点：自动补批臂（settlement / auto_refill 两个触发源
        // ——system_action 枚举同款「自动补批触发①/②」）在此构造墙钟预算
        // 随任务下传；manual 不注入（用户在场，上游 #257 同款不受限）。
        let budget = growth_budget_for_trigger(trigger);
        tokio::spawn(async move {
            let _slot = slot; // RAII：任务结束（含 panic）即释放
            if let Err(error) = service.run_growth(&engine, budget).await {
                tracing::warn!(course = engine.course_id.as_str(), %error, "learning graph growth failed");
            }
        });
        Ok(true)
    }

    /// 节点进度变化的生长钩子：完成或跳过都可能改变就绪存量。best-effort，
    /// 任何失败只留日志——不打断学习者当下的操作。
    pub async fn maybe_kick_growth(&self, user_id: &UserId, lesson_id: &LearningLessonId) {
        let course_id: Option<String> = sqlx::query_scalar(
            "SELECT m.course_id FROM learning_modules m \
             JOIN learning_lessons l ON l.module_id = m.module_id \
             WHERE l.lesson_id = ?",
        )
        .bind(lesson_id.as_str())
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();
        let Some(course_id) = course_id else {
            return;
        };
        let Ok(course_id) = LearningCourseId::parse(&course_id) else {
            return;
        };
        let kind = self.course_kind(&course_id).await;
        if kind != Some(CourseKind::LearningGraph) {
            return;
        }
        let _ = self
            .kick_growth_with_trigger(
                user_id,
                &course_id,
                false,
                None,
                SystemActionTrigger::Settlement,
            )
            .await;
    }

    /// 停摆臂（ADR-0010 裁决：只留空图一臂）：课程还没有任何学习节点时
    /// 自动触发退出（e3 起首批 = 用户显式 POST grow，force 恒过停摆臂，
    /// 不占自动触发）。生长无自动终态——「课程长完了」不再有机器语义，
    /// 收尾交给学习者归档。
    async fn growth_stalled(&self, course_id: &LearningCourseId) -> Result<bool, AppError> {
        let learning_nodes: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM learning_lessons l \
             JOIN learning_modules m ON m.module_id = l.module_id \
             WHERE m.course_id = ?",
        )
        .bind(course_id.as_str())
        .fetch_one(&self.pool)
        .await
        .map_err(internal)?;
        Ok(learning_nodes == 0)
    }

    /// 一轮生长：上下文组装 → 教练起草/重裁 → 结构门 →（打回重裁，≤3 轮）→
    /// AI 概念评审 →（打回同上）→ 事务落库（铸名/节点/概念网/批次）。
    /// `budget` = 自动补批墙钟预算（rs8；`None` = 不限——手动 grow 缺省）。
    /// 全程登记 generation_tasks 长任务（token 真取消 + 快照可见）；结束发
    /// WS 终态帧（取消 = 中性 cancelled，不报错误）。
    async fn run_growth(
        &self,
        engine: &crate::learning_graph::GrowthRunner,
        budget: Option<GrowthBudget>,
    ) -> Result<(), AppError> {
        let course_id = &engine.course_id;
        let mut task = self.begin_growth_task(course_id).await?;
        let token = task.token();
        task.set_step("draft", "教练正在阅读地形清单与花名册，起草本批节点…");
        // 运行级计时（o1）：accept/failure 读数行与 reject WARN 对称——批次
        // 通过不再静默（2026-11-16 病历：attempt-3 通过后零日志，确认只能
        // 查 DB learning_growth_batches.status）。
        let started = std::time::Instant::now();
        let model_label = match engine.model_override() {
            Some((provider, model)) => format!("{}/{}", provider.as_str(), model),
            None => "default".to_owned(),
        };
        tracing::info!(
            course = course_id.as_str(),
            model = %model_label,
            "learning graph growth run started"
        );
        // phase 字段对齐前端过程视图的形状约定（started/round/failed）。
        self.emit_graph_event(
            course_id,
            "growth_started",
            serde_json::json!({
                "phase": crate::events::phase::STARTED,
                "text": "教练正在阅读地形清单与花名册，起草本批节点…",
            }),
        );
        // 批行状态机：生长开始即落 pending 行（slot 串行保证此课程此刻
        // 不可能有别的生长在跑，残留的 pending 一律是上次中断 → 转 failed）。
        let pending = self.begin_pending_batch(course_id).await?;
        // 相位耗时读数（e1）：用量句柄随批体下传（计数包在取消包内层）。
        let usage = task.usage();
        let result = self.growth_body(engine, &pending, token.clone(), &usage, budget.as_ref()).await;
        // y04 账本判据读数：触发时就绪存量（kick 时刻的裁决输入原样回显）。
        let ledger_basis = format!("ready={}", engine.ready_count);
        match &result {
            Ok(applied) => {
                // o1 accept 对称行：reject 有 WARN（concept review 打回），
                // 通过也要有一行（attempt 序号 + 耗时 + 节点数）——零正文，
                // 只数字与 id。
                tracing::info!(
                    course = course_id.as_str(),
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    attempts = applied.attempts_used,
                    nodes = applied.node_count,
                    ready = applied.ready_count,
                    idle = applied.idle,
                    "learning graph growth batch accepted"
                );
                task.finish_done(if applied.idle { "就绪已满，本批无可长方向" } else { "批次已落库" });
                // 空手批（idle）= 零工作：不落账本。落库批 = Done 终态行。
                if !applied.idle {
                    self.record_system_action(
                        ledger_action(
                            course_id,
                            SystemActionKind::Growth,
                            engine.trigger,
                            SystemActionResult::Done,
                            &engine.user_id,
                        )
                        .basis(&ledger_basis),
                    )
                    .await;
                }
                // 空手批的 pending 行已在 growth_body 内自清；WS 以
                // outcome=idle 收尾——前端刷新就绪读数即可，无历史噪音。
                self.emit_graph_event(
                    course_id,
                    "growth_completed",
                    serde_json::json!({
                        "phase": crate::events::phase::COMPLETED,
                        "outcome": if applied.idle { "idle" } else { "applied" },
                        "batch": applied.batch_id,
                        "nodes": applied.node_count,
                        "note": applied.note,
                        "ready": applied.ready_count,
                    }),
                );
            }
            Err(error) => {
                // 失败留痕：pending 行转终态——真失败 failed、取消 cancelled
                // （中性：不是失败，也不落账本行）。取消的本批零落库（事务
                // 原子）。
                let cancelled = token.is_cancelled()
                    || error.to_string().contains(crate::service::CANCELLED_MESSAGE);
                self.finish_pending_batch(
                    &pending.batch_id,
                    if cancelled { "cancelled" } else { "failed" },
                )
                .await;
                if cancelled {
                    task.finish_cancelled();
                    self.emit_graph_event(
                        course_id,
                        "growth_cancelled",
                        serde_json::json!({
                            "phase": crate::events::phase::CANCELLED,
                            "outcome": "cancelled",
                        }),
                    );
                } else {
                    // y04：真失败 = Failed 终态行。
                    self.record_system_action(
                        ledger_action(
                            course_id,
                            SystemActionKind::Growth,
                            engine.trigger,
                            SystemActionResult::Failed,
                            &engine.user_id,
                        )
                        .basis(&ledger_basis)
                        .reason(error.to_string()),
                    )
                    .await;
                    task.finish_failed(error.to_string());
                    // o1 失败臂对称读数：耗时随失败行可见（cancelled 臂不记
                    // ——用户取消不是诊断对象）。
                    tracing::info!(
                        course = course_id.as_str(),
                        elapsed_ms = started.elapsed().as_millis() as u64,
                        "learning graph growth run failed"
                    );
                    self.emit_graph_event(
                        course_id,
                        "growth_failed",
                        serde_json::json!({
                            "phase": crate::events::phase::FAILED,
                            "error": error.to_string(),
                        }),
                    );
                }
            }
        }
        result.map(|_| ())
    }

    /// 预留一条 pending 批行（先于任何 LLM 调用）：seq 单调分配，残留的
    /// pending（上次崩溃/重启的中断痕迹）就地转 failed。
    async fn begin_pending_batch(
        &self,
        course_id: &LearningCourseId,
    ) -> Result<PendingBatch, AppError> {
        sqlx::query(
            "UPDATE learning_growth_batches SET status = 'failed' \
             WHERE course_id = ? AND status = 'pending'",
        )
        .bind(course_id.as_str())
        .execute(&self.pool)
        .await
        .map_err(internal)?;
        let seq: i64 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(seq) + 1, 1) FROM learning_growth_batches WHERE course_id = ?",
        )
        .bind(course_id.as_str())
        .fetch_one(&self.pool)
        .await
        .map_err(internal)?;
        let batch_id = LearningGrowthBatchId::new().into_string();
        sqlx::query(
            "INSERT INTO learning_growth_batches \
             (batch_id, course_id, seq, node_ids_json, status, created_at) \
             VALUES (?, ?, ?, '[]', 'pending', ?)",
        )
        .bind(&batch_id)
        .bind(course_id.as_str())
        .bind(seq)
        .bind(now_ms())
        .execute(&self.pool)
        .await
        .map_err(internal)?;
        Ok(PendingBatch { batch_id })
    }

    /// pending 批行收尾（y04）：真失败 `failed`、用户取消 `cancelled`（中性
    /// 终态，不再把取消记成失败）。状态串是 Rust 单源机器名（无 DB CHECK）。
    async fn finish_pending_batch(&self, batch_id: &str, status: &str) {
        let _ = sqlx::query(
            "UPDATE learning_growth_batches SET status = ? WHERE batch_id = ?",
        )
        .bind(status)
        .bind(batch_id)
        .execute(&self.pool)
        .await;
    }

    async fn delete_pending_batch(&self, batch_id: &str) {
        let _ = sqlx::query("DELETE FROM learning_growth_batches WHERE batch_id = ?")
            .bind(batch_id)
            .execute(&self.pool)
            .await;
    }

    async fn growth_body(
        &self,
        engine: &crate::learning_graph::GrowthRunner,
        pending: &PendingBatch,
        token: tokio_util::sync::CancellationToken,
        usage: &crate::completer::LlmUsageMeter,
        budget: Option<&GrowthBudget>,
    ) -> Result<GrowthApplied, AppError> {
        use crate::learning_graph::growth_retry::{
            AttemptFail, is_batch_size_violation, normalize_report, redraft_capacity_report,
            redraft_guard_violation, review_history_round, review_point_names, should_stop_early,
            splice_unnamed_nodes_if_enabled,
        };
        let course_id = &engine.course_id;
        let inner_completer = self.course_completer()?;
        // 相位耗时读数（e1）：计数包在内、取消包在外——被取消竞速丢弃的调
        // 用不上报（与结构循环同一组装次序）。
        let counting = crate::service::CountingCompleter::new(inner_completer.as_ref(), usage);
        // 真取消（三轮 t2）：全部 completer 调用与 token select! 竞速——调用
        // 前已取消 = 零调用；调用中被取消 = 断 HTTP。批事务原子落库 =
        // 中断零落库。
        let cancellation = crate::service::CancellationCompleter::new(
            &counting,
            token.clone(),
        );
        let completer: &dyn LearningCompleter = &cancellation;
        let model_override = engine
            .model_override
            .as_ref()
            .map(|(provider, model)| (provider, model.as_str()));
        let context = self.build_coach_context(course_id, engine, inner_completer.as_ref()).await?;
        tracing::info!(
            course = course_id.as_str(),
            prompt_chars = context.render().len(),
            "coach context assembled"
        );

        // 修复循环（g4：与结构门面同款——≤3 轮，每轮把**逐条款报告**
        // （ng.*）注入重试装配）：教练起草/重裁 → 形状与语义门/概念评审打回
        // 时把报告喂回重裁再试，直到某一稿同时过门与评审即落库；仅当预算
        // 耗尽才失败。首轮解析失败（无上一稿可点修）直接带报告重新起草。
        // 重试机制（二轮 t1）：同指纹早停（连败两次即停）+「未点名被改」
        // 机械守卫（豁免早停、原地重试恰一次不占预算）+ 重裁出口容量定向
        // 打回；每轮起草/重裁/评审前后有取消检查点（loop 头 + select! 竞速）。
        let cancel_err = || crate::conflict::cancelled();
        let mut previous: Option<crate::learning_graph::ProposedBatch> = None;
        let mut feedback = String::new();
        let mut last = String::from("(未执行)");
        let mut prev_fingerprint: Option<String> = None;
        let mut batch: Option<crate::learning_graph::ProposedBatch> = None;
        let mut batch_rulings: Option<HashMap<String, String>> = None;
        let mut attempts_used = 0usize;
        // 挂号表机械校验读数（m3 smoke rows/invalid/retried/degraded）：
        // 跨预算轮累加，随 growth stats 落内存态（读数面非门禁）。
        let mut provenance_readout = crate::learning_graph::provenance::ProvenanceReadout::default();
        // 碎片裁决机械读数（m9 补接 smoke total/rows/unhandled/degraded）：
        // 同款跨轮累加（读数面非门禁）。
        let mut fragment_readout = crate::learning_graph::fragment_verdict::FragmentReadout::default();
        // 评审缺席降级信号（r01）：任一轮评审调用失败/回包违约重试仍败即置
        // 位——「评审缺席的成功」在 smoke 读数与批次 note 上可区分（读数面
        // 非门禁）。
        let mut review_degraded = false;
        // L1 名字提示读数（y01）：跨预算轮累加，smoke 生长 OK 读数行透出
        // （读数面非门禁；提示不阻断）。
        let mut name_hints_readout = 0usize;
        // 点修回填读数（u01）：跨预算轮累加的实际回填节点数——同标题漂移
        // 被系统抹平的可观察信号（smoke grow 读数行 `redraft_spliced={n}`；
        // off 臂恒零。读数面非门禁）。
        let mut redraft_spliced_total = 0usize;
        // 终局留痕（sf17 R-2，读数面非门禁）：末轮打回源 + 评审打回余量，
        // 每轮打回覆盖（只留末轮）——终局种类判别位与 named/unnamed 计数的
        // 原料（R-4 拆分决策的判据数据）。
        let mut terminal_trace = TerminalTrace::default();
        // 有状态复审（m5 #175C，learnhub prior_review/AttemptFail.review_history
        // 同构）：评审往返记录（点名集合 + 结论）随 attempt 传递，守卫违规/
        // 输出违约上抛时经 into_feedback 作独立段回灌重排；评审放行即清空
        // （已过不翻案）。off 臂（NOMI_LEARNING_REVIEW_STATE=off）= 不积累
        // 不回灌（m5 前行为）。
        let review_state = crate::learning_graph::review_state_enabled();
        let mut review_history: Vec<String> = Vec::new();
        let mut review_state_injections = 0usize;
        // 上一条反馈是否已内嵌评审意见段（m5 #175C：守卫/输出违约收口时
        // into_feedback 注入；重排处据此免二次注入——评审打回路的意见段由
        // 重排 prior 参数独立注入）。
        let mut feedback_has_review_section = false;
        // 点名集（m5 #175A 机械面）：评审问题清单各条的 node 字段集（批级
        // 意见不点名任何节点）；门/契约等散文报告 = None（守卫退回子串口
        // 径）。守卫文案不得扩张点名集——原地重试期间保持评审集不变。
        let mut point_names: Option<HashSet<String>> = None;
        // 点名探针（w01）：守卫/回填的散文回退口径取材面。正常轮与
        // feedback 同源（None = 直接用 feedback）；守卫文案入 feedback
        // 期间（原地重试轮、守卫计轮失败后的下一轮）钉在触发本轮重裁的
        // 原始打回报告——守卫文本提及的标题（被守卫点为越权的节点）不
        // 是点名，散文回退口径不得被守卫文本污染。任何非守卫报告落
        // feedback 即复位（探针与 feedback 重新同源）。
        let mut naming_probe: Option<String> = None;
        let mut stop_reason = "exhausted";
        'budget: for attempt in 1..=GROWTH_MAX_ATTEMPTS {
            // rs8 预算判定点 1（learnhub #257 同点位）：每次 attempt 开始前
            // （纯内存）。到点 = 不再发起新的起草/评审/重裁——后续尝试预判
            // 预算不再白跑；本批尚未过门 → 可见失败（缺口点名，不静默）。
            // 预算不是落位闸门：已过门的批在前序尝试内已照常落位。
            if let Some(budget) = expired_budget(budget) {
                let detail = if last == "(未执行)" {
                    "本批未落位，不再发起起草/评审/重裁".to_owned()
                } else {
                    format!("本批未通过全部门，不再发起新一轮；最后一次打回：{last}")
                };
                last = budget_failure_message(budget, &detail);
                stop_reason = "budget_expired";
                break 'budget;
            }
            attempts_used = attempt;
            if token.is_cancelled() {
                stop_reason = "cancelled";
                break 'budget;
            }
            let mut in_place_retried = false;
            // ── 起草/重裁（guard 的原地重试在本 attempt 内恰一次）────────
            let mut candidate = 'drafting: loop {
                if token.is_cancelled() {
                    // stop_reason 已由外层/本轮置位；无赋值必要。
                    break 'budget;
                }
                // rs8 预算判定点 3（learnhub #257「下一轮点修前」同点位）：重
                // 裁发起前（纯内存）。评审打回的重裁与守卫原地重试都从本口
                // 发起新的教练调用——到点即不再重裁；缺口 = 最后一次打回报
                // 告（feedback），可见失败不静默。
                if previous.is_some() {
                    if let Some(budget) = expired_budget(budget) {
                        last = budget_failure_message(
                            budget,
                            &format!("本批尚未落位，不再发起重裁；缺口：{}", feedback),
                        );
                        stop_reason = "budget_expired";
                        break 'budget;
                    }
                }
                let drafted = match previous.as_ref() {
                    Some(previous) => {
                        // 前轮评审意见回灌（m5 #175C）：非首轮评审打回史在场
                        // 且开关开启 = 重排带独立意见段 + 反乒乓纪律句；反馈
                        // 已内嵌意见段（守卫/契约收口）时免二次注入。
                        let prior_review =
                            if review_state && !review_history.is_empty() && !feedback_has_review_section
                            {
                                review_state_injections += 1;
                                tracing::info!(
                                    course = course_id.as_str(),
                                    attempt,
                                    rounds = review_history.len(),
                                    "coach redraft carries prior review opinions — stateful re-review active"
                                );
                                review_history.join("\n")
                            } else {
                                if feedback_has_review_section {
                                    review_state_injections += 1;
                                }
                                String::new()
                            };
                        crate::learning_graph::coach_redraft(
                            completer,
                            model_override,
                            &context,
                            previous,
                            &feedback,
                            &prior_review,
                        )
                        .await
                        .map_err(|error| match crate::generation::AttemptFailure::from_app_error(error) {
                            // 传输失败（模型没收到）：原错误随失败携带，本轮
                            // 直接终止——不写反馈、不进早停指纹（y02）。
                            crate::generation::AttemptFailure::Transport(error) => {
                                AttemptFail::transport(error)
                            }
                            // 输出违约上抛（m5 #175C 契约命中路）：前轮评审
                            // 意见随失败携带，经 into_feedback 作独立段回灌
                            // ——重排不只剩 ng.* 固定文案。
                            crate::generation::AttemptFailure::Rejected(report) => {
                                let fail = AttemptFail::generation(report);
                                if review_state && !review_history.is_empty() {
                                    fail.with_review_history(Some(review_history.join("\n")))
                                } else {
                                    fail
                                }
                            }
                        })
                    }
                    None => crate::learning_graph::coach_draft(
                        completer,
                        model_override,
                        &context,
                        &feedback,
                    )
                    .await
                    .map_err(|error| match crate::generation::AttemptFailure::from_app_error(error) {
                        crate::generation::AttemptFailure::Transport(error) => {
                            AttemptFail::transport(error)
                        }
                        crate::generation::AttemptFailure::Rejected(report) => {
                            AttemptFail::generation(report)
                        }
                    }),
                };
                let outcome: Result<crate::learning_graph::ProposedBatch, AttemptFail> =
                    match drafted {
                        Ok(candidate) => {
                            // 「未点名被改」机械守卫（仅重裁路径有上一稿可比；
                            // 全量枚举 + 点名集口径 = m5 #175A/#175B）。
                            if let Some(prev_ref) = previous.as_ref() {
                                // 点名判定取材面（w01）：探针在位（feedback 是
                                // 守卫文案）用探针，否则用 feedback——守卫文本
                                // 自身提及的标题不得构成点名。
                                let probe = naming_probe.as_deref().unwrap_or(feedback.as_str());
                                // 点修回填（u01，守卫前；on 臂）：上一稿中不在
                                // 点名集、候选稿同标题仍在的节点整对象回填——
                                // 标点/措辞漂移由系统抹平，守卫不再为它们消耗
                                // 原地重试；off 臂候选稿原样返回（基线逐字节）。
                                let (candidate, spliced) = splice_unnamed_nodes_if_enabled(
                                    prev_ref,
                                    candidate,
                                    probe,
                                    point_names.as_ref(),
                                );
                                if spliced > 0 {
                                    redraft_spliced_total += spliced;
                                    tracing::info!(
                                        course = course_id.as_str(),
                                        attempt,
                                        spliced,
                                        "coach redraft unnamed-node drift spliced back from the previous draft"
                                    );
                                }
                                if let Some(violation) = redraft_guard_violation(
                                    prev_ref,
                                    &candidate,
                                    probe,
                                    point_names.as_ref(),
                                ) {
                                    if !in_place_retried {
                                        // 原地重试恰一次（不占轮预算）：带守卫
                                        // 原因对**原始上一稿**重新点修，评审上下
                                        // 文保留；点名集不因守卫文案扩张。
                                        // w01：失败候选稿整稿作废——previous 不
                                        // 动（守卫比对与【上一稿】装配仍以原始
                                        // 上一稿为基准，越权改动不得经重试洗白
                                        // 成「原样」）；探针钉在触发本轮重裁的
                                        // 原始报告（守卫文案入 feedback 后，散
                                        // 文回退口径仍认原始点名，守卫文本提及
                                        // 的标题不构成点名）。
                                        in_place_retried = true;
                                        tracing::warn!(
                                            course = course_id.as_str(),
                                            attempt,
                                            "coach redraft edited unnamed nodes — in-place retry with the guard reason"
                                        );
                                        if naming_probe.is_none() {
                                            naming_probe = Some(feedback.clone());
                                        }
                                        feedback = violation;
                                        continue 'drafting;
                                    }
                                    // 二次越权 = 本 attempt 失败，计轮推进
                                    //（guard 豁免早停——固定文案 ≠ 同输出）；
                                    // 前轮评审意见随失败回灌（m5 #175C 守卫
                                    // 违约路：重装不只剩守卫固定文案）。
                                    tracing::warn!(
                                        course = course_id.as_str(),
                                        attempt,
                                        "coach redraft violated the point-edit guard twice — attempt consumed"
                                    );
                                    let fail = AttemptFail::guard(violation);
                                    Err(if review_state && !review_history.is_empty() {
                                        fail.with_review_history(Some(review_history.join("\n")))
                                    } else {
                                        fail
                                    })
                                } else {
                                    Ok(candidate)
                                }
                            } else {
                                Ok(candidate)
                            }
                        }
                        Err(mut fail) => {
                            // 容量守卫（重裁出口）：ng.batch.size 整批违规改判
                            // 定向重装指令（专用条款码），起草轮执法单源不变。
                            // 传输失败不是契约形状问题：不重写报告。
                            if !fail.is_transport()
                                && previous.is_some()
                                && is_batch_size_violation(&fail.report)
                            {
                                fail.report = redraft_capacity_report(
                                    previous.as_ref().expect("redraft has previous"),
                                );
                            }
                            Err(fail)
                        }
                    };
                let candidate = match outcome {
                    Ok(candidate) => candidate,
                    Err(mut fail) => {
                        // 终局留痕（sf17 R-2）：末轮打回源 = 起草/点修契约。
                        terminal_trace.reset_to_non_review(RejectSource::Draft);
                        // 传输失败（y02）：原错误立即上抛——不写 feedback、
                        // 不进 should_stop_early、不占契约轮次。取消仍走既
                        // 有停止面（stats 留痕 + 中性终态），不混进传输日志。
                        if let Some(error) = fail.transport.take() {
                            if error
                                .to_string()
                                .contains(crate::service::CANCELLED_MESSAGE)
                            {
                                stop_reason = "cancelled";
                                break 'budget;
                            }
                            tracing::warn!(
                                failure_kind = "transport",
                                attempt,
                                stage = if previous.is_some() { "redraft" } else { "draft" },
                                error = %error,
                                "coach call transport failure — aborting growth without retry feedback"
                            );
                            return Err(error);
                        }
                        // 本 attempt 失败收口：早停判据 + 报告回灌。指纹只取
                        // `report`——前轮评审意见（#175C）走独立段，逐轮漂移
                        // 不得击穿同指纹早停。
                        let guard = fail.guard;
                        let fingerprint = normalize_report(&fail.report);
                        if should_stop_early(
                            attempt,
                            &fingerprint,
                            prev_fingerprint.as_deref(),
                            guard,
                        ) {
                            tracing::warn!(
                                course = course_id.as_str(),
                                attempt,
                                "growth failed with the same fingerprint twice — stopping early (retry budget not burned)"
                            );
                            stop_reason = "early_stop";
                            last = fail.report;
                            break 'budget;
                        }
                        prev_fingerprint = if guard { None } else { Some(fingerprint) };
                        last = fail.report.clone();
                        feedback_has_review_section = fail.review_history.is_some();
                        // 探针随 feedback 的性质同步（w01）：非守卫报告落
                        // feedback = 复位（散文回退口径重新同源）；守卫文案
                        // 落 feedback = 探针保持（同 attempt 的原地重试已把
                        // 它钉在原始报告）。
                        if !fail.guard {
                            naming_probe = None;
                        }
                        feedback = fail.into_feedback();
                        tracing::warn!(
                            course = course_id.as_str(),
                            attempt,
                            failure_kind = "parse",
                            stage = if previous.is_some() { "redraft" } else { "draft" },
                            report = %feedback,
                            "coach draft failed — regenerating with feedback"
                        );
                        continue 'budget;
                    }
                };
                break 'drafting candidate;
            };
            tracing::info!(
                course = course_id.as_str(),
                attempt,
                nodes = candidate.nodes.len(),
                mints = candidate.mints.len(),
                batch_json = %serde_json::to_string(&candidate).unwrap_or_default(),
                "coach proposed growth batch"
            );
            let mut outcome = self.gate_batch(course_id, &mut candidate).await?;
            name_hints_readout += outcome.name_hints;
            if !outcome.errors.is_empty() {
                // 终局留痕（sf17 R-2）：末轮打回源 = 结构与语义门。
                terminal_trace.reset_to_non_review(RejectSource::Gate);
                let report = crate::learning_graph::format_gate_report(&outcome.errors);
                tracing::warn!(
                    course = course_id.as_str(),
                    attempt,
                    gate_count = outcome.errors.len(),
                    report = %report,
                    "growth batch rejected by structural gates"
                );
                self.emit_graph_event(course_id, "growth_redraft", serde_json::json!({
                    "stage": "gates",
                    "problems": report,
                }));
                // 指纹 = 门报告结构化序列化（字段序稳定即确定性）；门报告是
                // 散文（无 node 字段面），点名集退回子串口径。
                point_names = None;
                naming_probe = None;
                feedback_has_review_section = false;
                let fingerprint = serde_json::to_string(&outcome.errors)
                    .unwrap_or_else(|_| normalize_report(&report));
                if should_stop_early(attempt, &fingerprint, prev_fingerprint.as_deref(), false) {
                    tracing::warn!(
                        course = course_id.as_str(),
                        attempt,
                        "growth rejected by the same gates twice — stopping early"
                    );
                    stop_reason = "early_stop";
                    last = report;
                    break 'budget;
                }
                prev_fingerprint = Some(fingerprint);
                last = report.clone();
                feedback = report;
                // m1 铸名缺漏机械补全：refs-resolvable 红条附可照抄的 mints
                // 补条形状——通用反馈（「先铸名」）在真机上两轮重裁都修不上
                // （2026-11-16 病历），反馈须给到可执行的最小补丁。
                let patch =
                    crate::learning_graph::growth_retry::mint_completion_feedback(&outcome.errors);
                if !patch.is_empty() {
                    feedback.push_str(&patch);
                }
                previous = Some(candidate);
                continue;
            }
            if token.is_cancelled() {
                stop_reason = "cancelled";
                return Err(cancel_err());
            }
            // 铸名门外部通行名证据（m11，ADR-0030 纪律移植）：歧义多候选案
            // 恰一次搜索（flowy-web 无 key 缝，查询词机械派生），证据标题
            // 命中扩候选集 + 证据块随 j04 候选集注入通道进评审 user 消息。
            // fail-open：开关关/无提供方/搜索失败/零结果 = 无证据照常评审，
            // 判据条款与评审输出契约零改动；off 臂读数记显式零。
            let mint_stats = crate::learning_graph::mint_evidence::attach_evidence(
                &mut outcome.nominations,
                &outcome.mint_registry,
                self.mint_search_provider().as_deref(),
            )
            .await;
            self.record_mint_research_stats(mint_stats);
            let candidates_text = Self::render_nomination_candidates(&outcome.nominations);
            // 碎片点名清单（m9 补接，learnhub ReviewInput.naming_list 同缝）：
            // 本批提名定义 × 已知面（已教账 ∪ 登记表 ∪ 本批 ∪ base ∪ 课程增
            // 词）→ 未着落片段；课程豁免的片段视而不见。off 臂零派生（整面
            // 休眠，连 DB 读都没有）；课程层损坏 = fail loud（旁键坏了不能
            // 悄悄放行，与审计面同律）。
            let naming_list = if crate::learning_graph::review_fragments_enabled() {
                self.derive_naming_list(course_id, &candidate, &outcome.provenance_pool)
                    .await?
            } else {
                Vec::new()
            };
            // u04 翻案锁回灌（有状态复审臂）：评审往返记录随评审 user 进
            // 【前轮评审意见与教练修订】段——「按前轮意见做出的修改本身不
            // 得再判为问题」；off 臂（NOMI_LEARNING_ANTI_LOOP=off 或
            // REVIEW_STATE=off 或首轮）恒空串（基线逐字节）。
            let review_prior = if review_state
                && crate::learning_graph::anti_loop_enabled()
                && !review_history.is_empty()
            {
                review_history.join("\n")
            } else {
                String::new()
            };
            // rs8 预算判定点 2：评审调用前（纯内存）。起草/结构门耗掉的墙
            // 钟若已到点，不再发起评审——本批尚未过评审门，可见失败（缺口
            // 点名，不静默），评审在途期间到点则由本点之后的落位/重裁判定
            // 面接手（在途调用不被打断）。
            if let Some(budget) = expired_budget(budget) {
                last = budget_failure_message(
                    budget,
                    &format!(
                        "本批尚未过评审门，不再发起评审（{} 个节点在途作废）",
                        candidate.nodes.len()
                    ),
                );
                stop_reason = "budget_expired";
                break 'budget;
            }
            let mut review = crate::learning_graph::concept_review(
                completer,
                model_override,
                &candidate,
                &context,
                &candidates_text,
                &outcome.provenance_pool.iter().cloned().collect::<Vec<_>>(),
                &naming_list,
                crate::lexicon_enforce_enabled(),
                &outcome,
                // u04 翻案锁的回灌面（有状态复审臂；off 臂/首轮恒空串——
                // concept_review 内再闸一道开关）。
                &review_prior,
            )
            .await;
            provenance_readout.merge(&review.provenance);
            fragment_readout.merge(&review.fragments);
            // 评审缺席信号（r01）：任一轮置位即保持（跨轮不褪）。
            if review.degraded {
                review_degraded = true;
            }
            // findings warn 通道（j09）：数据缺陷观察落 findings 表（追加、
            // 坏行跳过）——第一轮生长即开始留痕，修补回合的输入源。留痕是
            // 线索不是第二真相：reject 照旧打回，findings 不参与判定。
            if !review.findings.is_empty() {
                self.record_review_findings(course_id, &review.findings).await;
            }
            // ── 复用裁决先行（j04 + 2026-10-19 真机发现）：模型在 reject 里
            // 也会附 reuse（近义铸名的正确出路）。裁决先于 problems 处置：能
            // 被裁决覆盖的问题（mint 重叠类，issue 里带「提名名」）从报告中
            // 剔除——落库侧 j04 机械通道会把该 mint 转为宿主活跃别名，无需折
            // 返模型。此处不改写 candidate：红裁路径的 previous/点修守卫基线
            // 必须保持模型自己的输出。
            //
            // 裁决核验的事实边界是**登记表全量**（t3）：候选集只是评审的可见
            // 面之一，正确宿主常常在近邻子集之外（真机 run-1792395614887）。
            // 候选集归属降级为日志注记；反伪造边界不变——concept_id 必须真实
            // 存在且未退役（即 register_alias_tx 可接受的宿主）。
            // 裁决核验单源（f1 4.2）：过滤与锚装配在
            // `verify_reuse_rulings`（concept_review 放行域同源——同一 reuse
            // 两处判定必须一致）；此处只按核验通过的锚重建落池 rulings
            // （提名名小写 → 宿主 concept_id），行为与原内联循环逐条一致。
            let mut rulings: HashMap<String, String> = HashMap::new();
            for anchor in crate::learning_graph::verify_reuse_rulings(&review.reuse, &outcome) {
                rulings.insert(anchor.name, anchor.concept_id);
            }
            // ── 评审建议机械转化（t4）：advice 指向「裁为别名/复用」且宿主可
            // 机械解析的 teaches/mints 问题，由代码直接执行——合成 reuse 裁决
            // （复用 j04 落池通道：不铸新行、落宿主活跃别名、引用随裁决改
            // 写），问题从报告剔除，不折返模型。真机实录（run-1792403482606
            // call 3）这类问题每次打回烧一轮重裁预算（点修越权高发段）。解析
            // 面从窄（见 advice_alias 模块），解析失败的问题照常打回。转化不
            // 进点修守卫基线（不改写 candidate；记录进批次 note 留痕）。
            let mut advice_converted: Vec<(String, String, String)> = Vec::new();
            {
                let nomination_names: HashSet<String> = outcome
                    .nominations
                    .iter()
                    .map(|plan| plan.name.trim().to_lowercase())
                    .collect();
                let parsed = crate::learning_graph::advice_alias::advice_reuse_conversions(
                    &review.problems,
                    &nomination_names,
                    &outcome.registry_name_hosts,
                    &outcome.registry_concept_ids,
                );
                let mut dropped: Vec<usize> = Vec::new();
                for (index, name, host_id) in parsed {
                    if rulings.contains_key(&name) {
                        // 评审显式裁决优先；advice 只是补位。
                        continue;
                    }
                    let canonical = outcome
                        .registry_name_hosts
                        .values()
                        .find_map(|(id, canonical)| (id == &host_id).then_some(canonical.clone()))
                        .unwrap_or_else(|| host_id.clone());
                    tracing::warn!(
                        course = course_id.as_str(),
                        name = %name,
                        host = %canonical,
                        concept_id = %host_id,
                        "review advice mechanically converted to a reuse ruling — problem dropped"
                    );
                    advice_converted.push((name.clone(), canonical, host_id.clone()));
                    rulings.insert(name, host_id);
                    dropped.push(index);
                }
                if !dropped.is_empty() {
                    let mut kept = Vec::with_capacity(review.problems.len());
                    for (index, problem) in review.problems.drain(..).enumerate() {
                        if !dropped.contains(&index) {
                            kept.push(problem);
                        }
                    }
                    review.problems = kept;
                }
            }
            // 撞池机械复用（gate 面已吸收红条）：裁决合入——机械事实优先于
            // 评审/advice 裁决（撞池名落别的宿主会在落池时 Conflict）。
            for (name, host_id) in &outcome.auto_reusals {
                rulings.insert(name.clone(), host_id.clone());
            }
            // ── 评审「移出本批」建议机械执行（t9）：同批内容依赖类问题的
            // 唯一正路是摘节点（评审判据 2 明文；gate 只能看 assumes 按名
            // 引用，看不见内容级依赖）。advice 含「移出本批」且 node 精确
            // 匹配批内标题 → 摘除留痕，问题剔除；否则照常打回。真机实录
            // （run-1792473152116 call 3）：这类 reject 走重裁必触发点修越
            // 权烧光预算——「移出本批」是逐字可执行的动作，不折返模型。
            let mut removed_nodes: Vec<String> = Vec::new();
            if review.problems.iter().any(|problem| problem.advice.contains("移出本批")) {
                let mut kept_nodes = Vec::with_capacity(candidate.nodes.len());
                for node in candidate.nodes.drain(..) {
                    let remove = review.problems.iter().any(|problem| {
                        problem.advice.contains("移出本批")
                            && !problem.node.trim().is_empty()
                            && problem.node.trim() == node.title.trim()
                    });
                    if remove {
                        removed_nodes.push(node.title.trim().to_owned());
                    } else {
                        kept_nodes.push(node);
                    }
                }
                candidate.nodes = kept_nodes;
                if !removed_nodes.is_empty() {
                    let mut kept_problems = Vec::with_capacity(review.problems.len());
                    for problem in review.problems.drain(..) {
                        let resolved = problem.advice.contains("移出本批")
                            && removed_nodes.iter().any(|title| title == problem.node.trim());
                        if !resolved {
                            kept_problems.push(problem);
                        }
                    }
                    review.problems = kept_problems;
                    tracing::warn!(
                        course = course_id.as_str(),
                        nodes = ?removed_nodes,
                        "review node-removal advice executed mechanically — nodes dropped from the batch"
                    );
                }
            }
            if !rulings.is_empty() && !review.problems.is_empty() {
                let resolved_mask: Vec<bool> = review
                    .problems
                    .iter()
                    .map(|problem| {
                        matches!(problem.field.as_str(), "teaches" | "mints")
                            && rulings.keys().any(|key| {
                                // 「」/『』两种书名习惯都认（真机实录混用）。
                                problem.issue.contains(&format!("「{key}」"))
                                    || problem.issue.contains(&format!("『{key}』"))
                            })
                    })
                    .collect();
                let resolved_count = resolved_mask.iter().filter(|resolved| **resolved).count();
                if resolved_count > 0 {
                    tracing::warn!(
                        course = course_id.as_str(),
                        resolved = resolved_count,
                        "review problems resolved by reuse rulings — dropped from the report"
                    );
                    let mut kept = Vec::with_capacity(review.problems.len());
                    for (problem, resolved) in review.problems.drain(..).zip(resolved_mask) {
                        if !resolved {
                            kept.push(problem);
                        }
                    }
                    review.problems = kept;
                }
            }
            if !review.problems.is_empty() {
                // 终局留痕（sf17 R-2）：末轮 = 评审打回——此刻 problems 是
                // 机械处置（裁决/转化/摘节点）后的真正打回余量，candidate 是
                // 评审所见的候选稿（t9 摘除后存活面），named/unnamed 按它计。
                terminal_trace.record_review(&review.problems, &rulings, &candidate);
                let report = crate::learning_graph::format_review_problems(&review.problems);
                tracing::warn!(
                    course = course_id.as_str(),
                    attempt,
                    problem_count = review.problems.len(),
                    report = %report,
                    "growth batch rejected by concept review"
                );
                self.emit_graph_event(course_id, "growth_redraft", serde_json::json!({
                    "stage": "concept_review",
                    "problems": report,
                }));
                // sf16 R-a（每轮打回即落）：打回的问题清单落 findings（field =
                // problem）——正常打回路径此前不入 findings（末轮报告只以字符
                // 串活在动作簿 Failed 行的 reason 与 growth_failed 事件里）；每
                // 轮即落让 sf17 不拆的预算终局与早停终局也有账。记的是机械处
                // 置（裁决/转化/摘节点）后**真正打回**的余量。留痕是线索不是
                // 第二真相：不参与判定，打回照旧。
                self.record_review_findings(
                    course_id,
                    &review
                        .problems
                        .iter()
                        .map(|problem| crate::learning_graph::ReviewFinding {
                            node: problem.node.clone(),
                            field: "problem".into(),
                            issue: problem.issue.clone(),
                            advice: problem.advice.clone(),
                        })
                        .collect::<Vec<_>>(),
                )
                .await;
                // 点名集 = 评审问题清单各条的 node 字段（m5 #175A 机械面）；
                // 评审往返记录随 attempt 传递（m5 #175C，off 臂不积累）。
                point_names = Some(review_point_names(&review.problems));
                naming_probe = None;
                feedback_has_review_section = false;
                if review_state {
                    let round = review_history.len() + 1;
                    review_history.push(review_history_round(round, &report));
                }
                let fingerprint = serde_json::to_string(&review.problems)
                    .unwrap_or_else(|_| normalize_report(&report));
                if should_stop_early(attempt, &fingerprint, prev_fingerprint.as_deref(), false) {
                    tracing::warn!(
                        course = course_id.as_str(),
                        attempt,
                        "growth rejected by the same review problems twice — stopping early"
                    );
                    stop_reason = "early_stop";
                    last = report;
                    break 'budget;
                }
                prev_fingerprint = Some(fingerprint);
                last = report.clone();
                feedback = report;
                previous = Some(candidate);
                continue;
            }
            // 评审放行 = 前轮意见全部有着落：往返记录就地清空（已过不翻案
            // ——放行后的别名/落库打回不带陈旧意见）；点名集随之退回散文口
            // 径（后续反馈非评审问题清单）。
            review_history.clear();
            point_names = None;
            feedback_has_review_section = false;
            // new_alias 必须裁复用或直定宿主，否则整批打回指点改走 mints
            // （rulings 已在 problems 处置前核验构建；直定宿主在此并入）。
            let mut reuse_failures: Vec<String> = Vec::new();
            let mut reuse_failure_names: Vec<String> = Vec::new();
            // 守卫取材面（sf15 R-c）：剔除近邻段后的报告（提名名 + 出路动词
            // 段），钉进点名探针。
            let mut reuse_guard_lines: Vec<String> = Vec::new();
            for nomination in &candidate.new_aliases {
                let key = nomination.name.trim().to_lowercase();
                let plan = outcome
                    .nominations
                    .iter()
                    .find(|plan| plan.name.to_lowercase() == key);
                let direct = plan.and_then(|plan| plan.direct_host.clone());
                match rulings.get(&key).cloned().or(direct) {
                    Some(host) => {
                        rulings.insert(key, host);
                    }
                    None => {
                        let name = nomination.name.trim();
                        reuse_failure_names.push(name.to_owned());
                        // 近邻段（sf15 R-a 订正口径）：只取定义近邻（trigram
                        // ≥0.55）top-3——词面补位的零分兜底与名字近形不是
                        // 「被比的定义」，进消息就是伪造被比对象。reason 词
                        // 前缀判定与 ：6461 剥词面补位同款（defnear 单源词表）。
                        let neighbors: Vec<&str> = plan
                            .map(|plan| plan.candidates.iter())
                            .into_iter()
                            .flatten()
                            .filter(|neighbor| neighbor.reason.starts_with("定义近邻"))
                            .take(3)
                            .map(|neighbor| neighbor.canonical.as_str())
                            .collect();
                        let head = format!(
                            "- [ng.aliases.not_reuse] 别名提名「{name}」未被裁决为复用——\
                             别名提名的语义是「既有概念的新名字」。"
                        );
                        let exits = "三条出路：①改用近邻正名直接引用；②确是新概念就改走 mints \
                                     铸名；③删掉该提名改用登记表已有名。"
                            .to_owned();
                        let mut line = head.clone();
                        if !neighbors.is_empty() {
                            let quoted: Vec<String> = neighbors
                                .iter()
                                .map(|canonical| format!("「{canonical}」"))
                                .collect();
                            line.push_str(&format!("近邻候选（定义近邻）：{}。", quoted.join("")));
                        }
                        line.push_str(&exits);
                        reuse_failures.push(line);
                        // 守卫取材面（sf15 R-c / map R10）：点名文本剔除近邻
                        // 段，只留提名名与出路动词段——近邻正名进散文口径的
                        // 比对面，会把标题恰为该正名的节点误标「已点名」而
                        // 豁免守卫/回填。
                        let mut guard_line = head;
                        guard_line.push_str(&exits);
                        reuse_guard_lines.push(guard_line);
                    }
                }
            }
            if !reuse_failures.is_empty() {
                // 终局留痕（sf17 R-2）：末轮打回源 = 别名复用守卫。
                terminal_trace.reset_to_non_review(RejectSource::Alias);
                let report = reuse_failures.join("\n");
                tracing::warn!(
                    course = course_id.as_str(),
                    attempt,
                    report = %report,
                    "new_alias nominations without a reuse ruling — whole batch returned with pointer"
                );
                // 指纹只取被拒提名名（sf15 R-b / map R10）：近邻正名进消息
                // 后，教练改写提名定义会让候选集跟着变 → 消息字面跟着变；
                // 指纹若含全文，同指纹早停会被打穿、多烧一整轮。被拒集合的
                // 身份 = 提名名本身。
                let fingerprint = normalize_report(&reuse_failure_names.join("\n"));
                if should_stop_early(attempt, &fingerprint, prev_fingerprint.as_deref(), false) {
                    stop_reason = "early_stop";
                    last = report;
                    break 'budget;
                }
                prev_fingerprint = Some(fingerprint);
                last = report.clone();
                // 点名探针（sf15 R-c / map R10，w01 语义不变）：钉在触发本轮
                // 重裁的原始报告——但取材面剔除近邻段（只留提名名与出路动词
                // 段）。近邻正名在散文子串口径下会把标题恰为该正名的节点误
                // 标「已点名」，越权改动就此豁免守卫/回填；探针在场也让后续
                // 守卫文案不得扩张点名（守卫提及的标题不是点名）。
                naming_probe = Some(reuse_guard_lines.join("\n"));
                feedback = report;
                previous = Some(candidate);
                continue;
            }
            // 门与评审都过：立即落库，不再对同一稿重复评估（评审非确定，
            // 重复跑可能把已过稿误杀）。机械转化留痕进批次 note（t4：转化面
            // 数据随行；note 不在点修守卫比对面）。
            if !advice_converted.is_empty()
                || !outcome.auto_reusals.is_empty()
                || !removed_nodes.is_empty()
            {
                let mut traces = Vec::new();
                for (name, canonical, _) in &advice_converted {
                    traces.push(format!("评审建议机械转化「{name}」→复用「{canonical}」"));
                }
                for name in outcome.auto_reusals.keys() {
                    traces.push(format!("撞池机械复用「{name}」"));
                }
                for title in &removed_nodes {
                    traces.push(format!("评审摘除「{title}」（移出本批）"));
                }
                if !candidate.note.trim().is_empty() {
                    candidate.note.push('；');
                }
                candidate
                    .note
                    .push_str(&format!("机械复用留痕：{}", traces.join("、")));
            }
            // 评审降级留痕（r01）：批次 note 不在点修守卫比对面，与
            // 机械复用留痕同缝——「评审结论不可用的成功」在批次档案上可追溯
            // （覆盖调用失败/回包违约/挂号表·碎片机械校验降级；真机病历
            // run-1793951137445：评审在场且 reject，但挂号表违约致整份结论
            // 不可用——故措辞不写「缺席」）。
            if review_degraded {
                if !candidate.note.trim().is_empty() {
                    candidate.note.push('；');
                }
                candidate.note.push_str("评审降级放行（评审结论不可用：调用失败、回包违约或机械校验未过，重试仍败——见 findings 留痕）");
                // u02 降级保全留痕：最后一次成功解析的 verdict 的 problems 已
                // 逐条转 findings（field=`review_problems`）——批次 note 记数，
                // 档案面可追溯；放行语义不变（不新增阻断）。
                let preserved = review
                    .findings
                    .iter()
                    .filter(|finding| finding.field == "review_problems")
                    .count();
                if preserved > 0 {
                    candidate.note.push_str(&format!(
                        "；降级前评审提出 {preserved} 条问题，已转 findings 留痕"
                    ));
                }
            }
            // rs8 预算到点落位：墙钟在评审在途期间到点，而本批已过全部门
            // ——照常落库（预算不是落位闸门，learnhub #257 同款），note 留
            // 痕可追溯（上游 Stopped 行同款读数面）。
            if let Some(budget) = expired_budget(budget) {
                if !candidate.note.trim().is_empty() {
                    candidate.note.push('；');
                }
                candidate.note.push_str(&format!(
                    "预算到点落位（{}已到，本批已过全部门照常落库）",
                    budget.wall_label()
                ));
            }
            batch = Some(candidate);
            batch_rulings = Some(rulings);
            stop_reason = "success";
            break;
        }
        // 终局种类判别位（sf17 R-2/R-3，读数面非门禁，零行为变化）：
        // stop_reason × 末轮打回源逐分支对号；评审打回终局携带末轮
        // named/unnamed 计数，其余终局恒零。这些读数是 rs9 数据闸与
        // sf17-R4 拆分决策的判据——「评审打回耗尽」终局里可拆占比显著
        // 才做 R-4（末轮 problems 全部精确命中节点标题才拆）。
        let terminal = terminal_kind(stop_reason, terminal_trace.source);
        let review_rejected_terminal =
            terminal == "review_rejected_exhausted" || terminal == "review_rejected_early_stop";
        let terminal_named_problems = if review_rejected_terminal {
            terminal_trace.named_problems
        } else {
            0
        };
        let terminal_unnamed_problems = if review_rejected_terminal {
            terminal_trace.unnamed_problems
        } else {
            0
        };
        if terminal != "success" {
            tracing::info!(
                course = course_id.as_str(),
                kind = %terminal,
                named_problems = terminal_named_problems,
                unnamed_problems = terminal_unnamed_problems,
                problems = terminal_trace.review_problems.len(),
                rulings = terminal_trace.review_rulings.len(),
                "growth terminal disposition (sf17 R-2/R-3 readout)"
            );
        }
        self.record_growth_stats(
            attempts_used,
            stop_reason,
            &terminal,
            terminal_named_problems,
            terminal_unnamed_problems,
            provenance_readout,
            fragment_readout,
            name_hints_readout,
            redraft_spliced_total,
            review_state,
            review_state_injections,
            review_degraded,
        );
        if stop_reason == "cancelled" {
            return Err(cancel_err());
        }
        let Some(batch) = batch else {
            tracing::warn!(
                course = course_id.as_str(),
                attempts = GROWTH_MAX_ATTEMPTS,
                stop_reason,
                last = %last,
                "growth failed: retry budget exhausted"
            );
            // rs8 预算到点的可见失败：错误文案即缺口点名（自动补批超时：
            // 停在哪 + 剩余缺口），沿既有失败留痕面流进账本/任务/WS。
            if stop_reason == "budget_expired" {
                self.record_budget_finding(course_id, &last).await;
                return Err(AppError::UnprocessableEntity(last));
            }
            return Err(AppError::UnprocessableEntity(format!(
                "生长批次 {GROWTH_MAX_ATTEMPTS} 轮均未通过（最后一轮原因见下）：\n{last}"
            )));
        };
        // 落库前检查点（写前取消 = 零落库；事务原子兜底同律）。
        if token.is_cancelled() {
            return Err(cancel_err());
        }
        if batch.nodes.is_empty() {
            // 空手批：不落档案（run_growth 删 pending 行），无节点可补
            // ——就绪已满或确实无可长方向。
            self.delete_pending_batch(&pending.batch_id).await;
            let ready_count = self.ready_count_for_owner(course_id, &engine.user_id).await?;
            return Ok(GrowthApplied {
                batch_id: pending.batch_id.clone(),
                node_count: 0,
                note: batch.note.clone(),
                ready_count,
                idle: true,
                attempts_used,
            });
        }
        let mut applied = self
            .apply_batch(
                course_id,
                engine,
                pending,
                &batch,
                batch_rulings.as_ref().unwrap_or(&HashMap::new()),
            )
            .await?;
        applied.attempts_used = attempts_used;
        // sb2（ADR-0018 决定 4）：批次已提交——登记唤醒意图，让维护调度器对
        // 这门课跑一个**仅挂载**回合。只发信号，不在这里挂载（ADR-0012
        // 「挂载不内联生长批」）；手动生长不登记，空手批不走这里。
        if matches!(
            engine.trigger,
            SystemActionTrigger::Settlement | SystemActionTrigger::AutoRefill
        ) {
            self.register_growth_wake(course_id, &engine.user_id).await;
        }
        Ok(applied)
    }

    /// 提名候选集的评审可见面渲染（j04）：每条提名一节，直定宿主注明；
    /// 外部通行名证据块（m11）随同一节进评审 user 消息（判据面零污染：
    /// 只加参考段，判据条款一字不动）。空块省略（p03）：无直定宿主、无候选、
    /// 无证据的提名段零信息量（真机首批五连「提名「X」的候选：」空块只占
    /// token 与注意力），不渲染该条；整块无任何候选行时输出一行缺省语义
    /// 注记——触发条件按「无任何候选行」判，覆盖两种情形：①登记表空
    /// （首批唯一真机形状）；②登记表非空但全部提名都无近邻。注记措辞与
    /// 提示词侧【提名候选集】条款同款（「候选缺席 = 登记表无近邻，直接
    /// 裁新铸」，learning_graph/mod.rs）——「登记表为空」旧文案在情形②
    /// 与事实不符。复用裁决行为零变化：候选缺席 = 登记表无近邻，缺省
    /// 新铸（既有语义，纯渲染收敛）。
    fn render_nomination_candidates(
        nominations: &[crate::learning_graph::NominationPlan],
    ) -> String {
        if nominations.is_empty() {
            // 零提名（无 mints 无 new_aliases）：空串——调用侧按空省略整个
            // 【提名候选集】块（面前行为，不得凭空出现注记）。
            return String::new();
        }
        let mut sections = Vec::new();
        for plan in nominations {
            let mut lines = Vec::new();
            if let Some(host) = &plan.direct_host {
                lines.push(format!(
                    "- 直定宿主：{host}（定义归一化逐字相同——机械绑定，无需裁决）"
                ));
            }
            for candidate in &plan.candidates {
                lines.push(candidate.format_line("- ", "："));
            }
            if let Some(block) =
                crate::learning_graph::mint_evidence::render_evidence_block(&plan.evidence)
            {
                lines.push(block);
            }
            if lines.is_empty() {
                continue;
            }
            sections.push(format!("提名「{}」的候选：\n{}", plan.name, lines.join("\n")));
        }
        if sections.is_empty() {
            return "（登记表无近邻——候选缺席，全部按新铸处置）".to_owned();
        }
        sections.join("\n")
    }

    /// 记录最近一次生长的铸名门外部证据读数（m11 smoke grow 读数面；
    /// off 臂记录显式零——证明零搜索）。
    pub(crate) fn record_mint_research_stats(
        &self,
        stats: crate::learning_graph::mint_evidence::MintResearchStats,
    ) {
        if let Ok(mut slot) = self.mint_research_stats.lock() {
            *slot = Some(stats);
        }
    }

    /// 最近一次生长的铸名门外部证据读数（smoke 读数面非门禁）。
    pub fn mint_research_stats(
        &self,
    ) -> Option<crate::learning_graph::mint_evidence::MintResearchStats> {
        self.mint_research_stats.lock().ok().and_then(|stats| *stats)
    }

    /// 铸名门搜索提供方快照（None = 未接线，零搜索）。
    fn mint_search_provider(&self) -> Option<Arc<dyn SearchProvider>> {
        self.mint_search.read().ok().and_then(|slot| slot.clone())
    }

    /// 最近一次生长的重试读数（smoke `attempts_used`/`stop_reason` 与 m3 挂
    /// 号表读数行 rows/invalid/retried/degraded 的数据源；m5 增有状态复审臂
    /// `review_state` 与前轮意见回灌次数。读数面非门禁）。内存态，仅诊断。
    pub(crate) fn record_growth_stats(
        &self,
        attempts_used: usize,
        stop_reason: &str,
        terminal_kind: &str,
        terminal_named_problems: usize,
        terminal_unnamed_problems: usize,
        provenance: crate::learning_graph::provenance::ProvenanceReadout,
        fragments: crate::learning_graph::fragment_verdict::FragmentReadout,
        name_hints: usize,
        redraft_spliced: usize,
        review_state: bool,
        review_state_injections: usize,
        review_degraded: bool,
    ) {
        if let Ok(mut stats) = self.growth_run_stats.lock() {
            *stats = Some(GrowthRunStats {
                attempts_used,
                stop_reason: stop_reason.to_owned(),
                terminal_kind: terminal_kind.to_owned(),
                terminal_named_problem_count: terminal_named_problems,
                terminal_unnamed_problem_count: terminal_unnamed_problems,
                review_provenance_rows: provenance.rows,
                review_provenance_invalid: provenance.invalid,
                review_provenance_retried: provenance.retried,
                review_provenance_degraded: provenance.degraded,
                review_provenance_external_hits: provenance.external_hits,
                review_provenance_normalized: provenance.normalized,
                review_provenance_declared_rows: provenance.declared_rows,
                review_provenance_registry_only: provenance.registry_only_refs,
                review_provenance_direct_violations: provenance.direct_violations,
                review_provenance_sibling_self_taught: provenance.sibling_self_taught,
                review_provenance_voided: provenance.voided_circular,
                review_provenance_stage1: provenance
                    .stage1_label
                    .unwrap_or("off")
                    .to_owned(),
                review_fragments_total: fragments.fragments,
                review_fragments_rows: fragments.rows,
                review_fragments_unhandled: fragments.unhandled,
                review_fragments_degraded: fragments.degraded,
                review_fragments_noise: fragments.verdicts.noise,
                review_fragments_noun: fragments.verdicts.noun,
                review_fragments_out_of_scope: fragments.verdicts.out_of_scope,
                review_fragments_by_definition: fragments.by_source.definition,
                review_fragments_by_node_title: fragments.by_source.node_title,
                review_fragments_by_intent: fragments.by_source.intent,
                review_fragments_by_scope: fragments.by_source.scope,
                name_hints,
                redraft_spliced,
                review_state,
                review_state_injections,
                review_degraded,
            });
        }
    }

    pub fn growth_run_stats(&self) -> Option<GrowthRunStats> {
        self.growth_run_stats
            .lock()
            .ok()
            .and_then(|stats| stats.clone())
    }

    /// 教练上下文（g3 九块）：地形清单（按挂载覆盖折叠，ADR-0018 决定 2）与
    /// 地形门口从本课 structure_json 快照重读（课程内铁律：只读本课快照与
    /// 本课挂载行，不触碰概念登记表）；无快照 = 两块均为空，教练退回自行
    /// 盘点。同一份上下文起草、重裁、评审复用——评审面渲染时不含地形清单，
    /// 也不含概念缺口附注（m3，教练面专属；开关 on 臂才装配）
    /// （[`crate::learning_graph::CoachContext::render_for_review`]）。
    pub(super) async fn build_coach_context(
        &self,
        course_id: &LearningCourseId,
        engine: &crate::learning_graph::GrowthRunner,
        _completer: &dyn LearningCompleter,
    ) -> Result<crate::learning_graph::CoachContext, AppError> {
        let course = sqlx::query(
            "SELECT title, learning_goal, structure_json, learner_basis, proficiency_statement \
             FROM learning_courses WHERE course_id = ?",
        )
        .bind(course_id.as_str())
        .fetch_one(&self.pool)
        .await
        .map_err(internal)?;
        let title: String = course.try_get("title").map_err(internal)?;
        let goal: String = course.try_get("learning_goal").map_err(internal)?;
        let snapshot: Option<String> = course.try_get("structure_json").map_err(internal)?;
        let envelope = snapshot
            .as_deref()
            .map(serde_json::from_str::<serde_json::Value>)
            .transpose()
            .map_err(internal)?;
        let structure = envelope
            .as_ref()
            .and_then(|envelope| envelope.get("structure").cloned());
        let terrain = envelope
            .as_ref()
            .and_then(|envelope| envelope.get("terrain").cloned());
        // 块 1 附注（程度/基础声明，ADR-0020）：声明读课程行；程度列空回读
        // 快照回执（模型扩写——存量背填落空/写回失败的只读兜底）。基础声明
        // 无兜底：地形回执 `learner_basis_assumed` 是假定起点（呈现面），
        // 未声明 = 空串，渲染面缺省文案（「未声明（按纯零基础处理）」）接管。
        let learner_basis = declaration_column(
            course.try_get("learner_basis").map_err(internal)?,
        )
        .unwrap_or_default();
        let proficiency_statement = declaration_column(
            course.try_get("proficiency_statement").map_err(internal)?,
        )
        .or_else(|| receipt_proficiency_statement(envelope.as_ref()))
        .unwrap_or_default();
        // 块 2：地形清单（ADR-0018 决定 2；呈现序 = 难度档/前置链深/主干序/
        // 块序）：覆盖读数取自本课挂载行 × 现存节点——无挂载行、行过时
        // （结构变过）一律按未覆盖，清单回到完整地形。挂载是导航事实：这
        // 里只取「位置事实」供折叠，不取判定。无结构快照 = 清单为空，也就
        // 不必读挂载表。
        let lesson_titles = self.lesson_titles(course_id).await?;
        // Stage 1c：真首批（本课尚无节点）参考面减去本课已会声明块；非首批
        // 零读（花名册为空是更宽的「无就绪候选」，不等于首批）。
        let first_batch = lesson_titles.is_empty();
        let declared_blocks = if first_batch {
            self.declared_block_slugs(course_id).await?
        } else {
            std::collections::BTreeSet::new()
        };
        let terrain_list = match structure.as_ref() {
            Some(structure) => {
                let mount_row: Option<(String, i64, i64)> = sqlx::query_as(
                    "SELECT mounts_json, structure_hash, hash_version \
                     FROM learning_structure_mounts WHERE course_id = ?",
                )
                .bind(course_id.as_str())
                .fetch_optional(&self.pool)
                .await
                .map_err(internal)?;
                let node_titles: std::collections::HashSet<String> =
                    lesson_titles.values().cloned().collect();
                // stale 判定要拿整列原始字符串去比：v1 行比的是原样字节。
                let coverage = crate::learning_graph::structure_view::terrain_coverage(
                    structure,
                    snapshot.as_deref().unwrap_or_default(),
                    &node_titles,
                    mount_row
                        .as_ref()
                        .map(|(mounts_json, hash, version)| (mounts_json.as_str(), *hash, *version)),
                );
                crate::learning_graph::structure_view::render_terrain_list_with_declared(
                    structure,
                    &coverage.covered,
                    coverage.note,
                    &declared_blocks,
                    first_batch,
                )
            }
            None => String::new(),
        };
        // 块 3：前置地形门口。
        let terrain_doors = terrain
            .as_ref()
            .map(render_terrain_doors)
            .unwrap_or_default();

        let ready_count = self.ready_count_for_owner(course_id, &engine.user_id).await?;
        let coverage_gauge = self.render_coverage_gauge(course_id, &engine.user_id).await?;
        // 行为摘要先折（卡点节点要在花名册行上加 ⚑）。
        let digest = self.fold_behavior_digest(course_id, &engine.user_id).await?;
        let stalled: Vec<String> = digest
            .as_ref()
            .map(|digest| digest.blockers.iter().map(|b| b.lesson_id.clone()).collect())
            .unwrap_or_default();
        let roster = self.render_roster(course_id, &engine.user_id, &stalled).await?;
        let behavior_digest = digest
            .map(|digest| digest.render(&lesson_titles))
            .unwrap_or_default();
        let taught_summary = self.render_taught_summary().await?;
        let registry_excerpt = self.render_registry_excerpt().await?;

        // u04 课程语境词（on 臂；off 臂恒空 = 提示词基线逐字节）——取数在
        // struct 字面量前（goal/title 随 goal 字段移动）。
        let course_context_words = course_context_terms(&title, &goal).join("、");
        // m3 未处置概念缺口（on 臂；off 臂恒空 = 提示词基线逐字节）：开关在
        // 装配时读一次，off 臂不读表。对照已教概念账去已处置，所以排在已教
        // 账之后装配。
        let concept_gaps = if crate::coach_findings_input_enabled() {
            self.coach_concept_gaps(course_id, &taught_summary)
                .await
        } else {
            String::new()
        };
        Ok(crate::learning_graph::CoachContext {
            goal: if goal.is_empty() { title } else { goal },
            proficiency_statement,
            learner_basis,
            terrain_list,
            terrain_doors,
            roster,
            taught_summary,
            coverage_gauge,
            behavior_digest,
            ready_count,
            registry_excerpt,
            // u04 课程语境词（on 臂；off 臂恒空 = 提示词基线逐字节）。
            course_context_words,
            // m3 未处置概念缺口（on 臂；off 臂恒空 = 提示词基线逐字节）。
            concept_gaps,
        })
    }

    /// m3 未处置概念缺口（教练面专属块的正文）：本课评审留痕（source =
    /// concept-review）最近 200 行过纯机械面
    /// （[`crate::learning_graph::concept_gaps`]：认缺口 → 去重 → 去已处置 →
    /// 封顶 → 渲染行），行间换行连接、不带块头。
    ///
    /// 块名是「未处置」：`taught_summary`（已教概念账文本）里已经有的概念，
    /// 点名它的缺口就不再出行——补上了的缺口不该一直重放到它掉出读表窗口。
    ///
    /// **旁路**：读失败只 warn 并回空串——缺口节是参考，永远不拖垮生长回合
    /// （与唤醒通道同律）。不碰水位：水位的意思是「修补已读」，与教练消费
    /// 无关。on 臂留一行读数（rows = 扫过几行、gaps = 出几行、resolved = 因
    /// 已处置丢掉几组），真机 A/B 靠它确认 on 臂真的渲染了缺口块。
    async fn coach_concept_gaps(&self, course_id: &LearningCourseId, taught_summary: &str) -> String {
        let rows: Vec<FindingRow> = match sqlx::query_as(
            "SELECT seq, source, field, issue, advice FROM learning_structure_findings \
             WHERE course_id = ? AND source = 'concept-review' ORDER BY seq DESC LIMIT 200",
        )
        .bind(course_id.as_str())
        .fetch_all(&self.pool)
        .await
        {
            Ok(rows) => rows,
            Err(error) => {
                tracing::warn!(
                    course = course_id.as_str(),
                    error = %error,
                    "coach concept gaps read failed — 缺口节不阻断生长"
                );
                return String::new();
            }
        };
        let gaps = concept_gap_lines(&rows, taught_summary);
        tracing::info!(
            course = course_id.as_str(),
            rows = rows.len(),
            gaps = gaps.lines.len(),
            resolved = gaps.resolved,
            "coach concept gaps assembled"
        );
        gaps.lines.join("\n")
    }

    /// 课程内课时标题表（行为摘要渲染卡点用）。
    async fn lesson_titles(
        &self,
        course_id: &LearningCourseId,
    ) -> Result<HashMap<String, String>, AppError> {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT l.lesson_id, l.title FROM learning_lessons l \
             JOIN learning_modules m ON m.module_id = l.module_id WHERE m.course_id = ?",
        )
        .bind(course_id.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        Ok(rows.into_iter().collect())
    }

    /// 行为摘要折叠（ADR-0009 Amendment 1 三件：趋势 / 卡点 / 真实保留率）。
    /// 返回 None = 课程无作答历史（窗口为空，教练上下文整块省略）。
    /// 行为摘要折叠（ADR-0009 Amendment 1 三件：趋势 / 卡点 / 真实保留率）。
    /// 返回 None = 课程无作答历史（窗口为空，教练上下文整块省略）。
    /// sq3：skipped attempt（跳过标记）不进摘要——跳过 ≠ 作答 ≠ 失败，
    /// 计入会拉低趋势正确率并伪造卡点节点（消费清单①）。
    pub(super) async fn fold_behavior_digest(
        &self,
        course_id: &LearningCourseId,
        user_id: &UserId,
    ) -> Result<Option<crate::learning_graph::BehaviorDigest>, AppError> {
        let settings = self.scheduler_settings().await;
        let tz = settings.tz_offset_minutes;
        let now = now_ms();
        let today = crate::scheduler::review_day_number(now, tz);
        // 窗口候选作答：近 60 学习日足够覆盖 7/10 双条款窗口。
        let not_skipped = attempt_not_skipped_sql("a");
        let attempt_rows: Vec<(String, i64, i64, f64)> = sqlx::query_as(&format!(
            "SELECT l.lesson_id, a.created_at, a.passed, a.score FROM learning_attempts a \
             JOIN learning_enrollments e ON e.enrollment_id = a.enrollment_id AND e.user_id = ? \
             JOIN learning_activities act ON act.activity_id = a.activity_id \
             JOIN learning_lessons l ON l.lesson_id = act.lesson_id \
             JOIN learning_modules m ON m.module_id = l.module_id \
             WHERE m.course_id = ? AND a.created_at >= ? AND {not_skipped}"
        ))
        .bind(user_id.as_str())
        .bind(course_id.as_str())
        .bind(now - 60 * 24 * 60 * 60 * 1000)
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        if attempt_rows.is_empty() {
            return Ok(None);
        }
        let attempts: Vec<crate::learning_graph::DigestAttempt> = attempt_rows
            .iter()
            .map(|(lesson_id, created_at, passed, score)| {
                crate::learning_graph::DigestAttempt {
                    lesson_id: lesson_id.clone(),
                    day: crate::scheduler::review_day_number(*created_at, tz),
                    correct: *passed == 1 || *score >= 0.6,
                }
            })
            .collect();

        // 停滞基线（全历史）：最近一次答对的学习日，从未答对则首次作答日。
        // sq3 同谓词剔 skipped：跳过既不是答对也不是作答，不得充当基线端点。
        let base_rows: Vec<(String, Option<i64>, i64)> = sqlx::query_as(&format!(
            "SELECT l.lesson_id, \
                    MAX(CASE WHEN a.passed = 1 OR a.score >= 0.6 THEN a.created_at END), \
                    MIN(a.created_at) \
             FROM learning_attempts a \
             JOIN learning_enrollments e ON e.enrollment_id = a.enrollment_id AND e.user_id = ? \
             JOIN learning_activities act ON act.activity_id = a.activity_id \
             JOIN learning_lessons l ON l.lesson_id = act.lesson_id \
             JOIN learning_modules m ON m.module_id = l.module_id \
             WHERE m.course_id = ? AND {base_not_skipped} GROUP BY l.lesson_id",
            base_not_skipped = attempt_not_skipped_sql("a")
        ))
        .bind(user_id.as_str())
        .bind(course_id.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        let stagnation_base: HashMap<String, i64> = base_rows
            .into_iter()
            .map(|(lesson_id, last_correct, first_attempt)| {
                let base = last_correct.unwrap_or(first_attempt);
                (lesson_id, crate::scheduler::review_day_number(base, tz))
            })
            .collect();

        // 到期推进（真实保留率口径）：本课程的课程卡、auto/self 评分。
        let push_rows: Vec<(i64, i64)> = sqlx::query_as(
            "SELECT rl.review_day, rl.rating FROM learning_review_log rl \
             JOIN learning_review_items ri ON ri.review_item_id = rl.item_id \
             JOIN learning_enrollments e ON e.enrollment_id = ri.enrollment_id AND e.user_id = ? \
             JOIN learning_activities act ON act.activity_id = ri.activity_id \
             JOIN learning_lessons l ON l.lesson_id = act.lesson_id \
             JOIN learning_modules m ON m.module_id = l.module_id \
             WHERE m.course_id = ? AND rl.source = 'course' \
               AND rl.rating_source IN ('auto', 'self')",
        )
        .bind(user_id.as_str())
        .bind(course_id.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        let pushes: Vec<crate::learning_graph::DigestPush> = push_rows
            .into_iter()
            .map(|(day, rating)| crate::learning_graph::DigestPush { day, passed: rating >= 2 })
            .collect();

        Ok(Some(crate::learning_graph::fold_behavior_digest(
            &attempts, &pushes, today, &stagnation_base,
        )))
    }

    /// 覆盖读数（共用存量）：total = 课程全部学习节点，met = completed、
    /// skipped 单列，附概念档位足迹（ADR-0009 Amendment 1）。
    async fn render_coverage_gauge(
        &self,
        course_id: &LearningCourseId,
        user_id: &UserId,
    ) -> Result<String, AppError> {
        let user_value = user_id.as_str();
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT COALESCE(p.status, 'not_started'), l.title FROM learning_lessons l \
             JOIN learning_modules m ON m.module_id = l.module_id \
             LEFT JOIN learning_enrollments e ON e.course_id = m.course_id AND e.user_id = ? \
             LEFT JOIN learning_lesson_progress p \
               ON p.lesson_id = l.lesson_id AND p.enrollment_id = e.enrollment_id \
             WHERE m.course_id = ? \
             ORDER BY l.position, l.lesson_id",
        )
        .bind(user_value)
        .bind(course_id.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        let mut met = 0usize;
        let mut skipped = 0usize;
        let mut pending_titles = Vec::new();
        for (status, title) in &rows {
            match LessonStatus::try_from(status.as_str()).map_err(AppError::Internal)? {
                LessonStatus::Completed => met += 1,
                LessonStatus::Skipped => skipped += 1,
                _ => pending_titles.push(title.clone()),
            }
        }
        // 概念档位足迹：本课程 teaches 的概念按最高档折叠计数。
        let tier_rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT lc.concept_id, lc.tier FROM learning_lesson_concepts lc \
             JOIN learning_lessons l ON l.lesson_id = lc.lesson_id \
             JOIN learning_modules m ON m.module_id = l.module_id \
             WHERE m.course_id = ? AND lc.role = 'teaches'",
        )
        .bind(course_id.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        let mut best: HashMap<String, crate::learning_graph::ConceptTier> = HashMap::new();
        for (concept_id, tier) in &tier_rows {
            let Some(tier) = crate::learning_graph::ConceptTier::try_from_str(tier) else {
                continue;
            };
            let entry = best.entry(concept_id.clone()).or_insert(tier);
            if tier > *entry {
                *entry = tier;
            }
        }
        let mut counts = [0usize; 3];
        for tier in best.values() {
            counts[*tier as usize] += 1;
        }
        let tier_footprint = [
            (crate::learning_graph::ConceptTier::Teach, counts[2]),
            (crate::learning_graph::ConceptTier::Apply, counts[1]),
            (crate::learning_graph::ConceptTier::Know, counts[0]),
        ]
        .into_iter()
        .filter(|(_, count)| *count > 0)
        .collect();
        Ok(crate::learning_graph::render_coverage_gauge(
            &crate::learning_graph::CoverageReading {
                total: rows.len(),
                met,
                skipped,
                pending_titles,
                tier_footprint,
            },
        ))
    }

    /// 结构门所需的全部事实（全局已教账按 canonical 名折叠）+ 提名候选集
    /// 装配（j04 复用通道：defnear 机械面）。近形归一（ng.refs.nearform）会
    /// 就地改写批内引用名——因此拿 `&mut`。
    pub(super) async fn gate_batch(
        &self,
        course_id: &LearningCourseId,
        batch: &mut crate::learning_graph::ProposedBatch,
    ) -> Result<crate::learning_graph::GateOutcome, AppError> {
        // 已教账（名字 → 最高档）：全部**存活**课程的 teaches（孤儿课时不算
        // 供给，口径与 taught_ledger 一致）。
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT reg.canonical, lc.tier FROM learning_lesson_concepts lc \
             JOIN learning_concept_registry reg ON reg.concept_id = lc.concept_id \
             JOIN learning_lessons l ON l.lesson_id = lc.lesson_id \
             JOIN learning_modules m ON m.module_id = l.module_id \
             JOIN learning_courses c ON c.course_id = m.course_id AND c.deleted_at IS NULL \
             WHERE lc.role = 'teaches'",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        let mut coverage = crate::learning_graph::ConceptCoverage::new();
        for (canonical, tier) in rows {
            let Some(tier) = crate::learning_graph::ConceptTier::try_from_str(&tier) else {
                continue;
            };
            let entry = coverage.entry(canonical.trim().to_lowercase()).or_insert(tier);
            if tier > *entry {
                *entry = tier;
            }
        }
        // 已会声明并网（m2）：声明概念按「已会」= 满档供给——下游 assumes
        // 在生长语义门即判就绪（与 taught_ledger 投影同源，机械保证）。名字
        // 键 = 登记表正名（声明概念必在册；已删概念的声明引用在此无行可加，
        // 自然降级）。Stage 1 同时把声明正名收进独立的 declared 面。
        let mut declared_canonicals: HashSet<String> = HashSet::new();
        for concept_id in self.declared_concept_ids().await? {
            let canonical: Option<String> = sqlx::query_scalar(
                "SELECT canonical FROM learning_concept_registry \
                 WHERE concept_id = ? AND deprecated = 0",
            )
            .bind(&concept_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
            if let Some(canonical) = canonical {
                declared_canonicals.insert(canonical.trim().to_lowercase());
                let entry = coverage
                    .entry(canonical.trim().to_lowercase())
                    .or_insert(crate::learning_graph::ConceptTier::Teach);
                if crate::learning_graph::ConceptTier::Teach > *entry {
                    *entry = crate::learning_graph::ConceptTier::Teach;
                }
            }
        }

        // 登记表全部活跃名字（canonical ∪ 活跃别名，小写）+ 名字宿主映射
        // （撞名消息指引）+ 近邻装配条目（j04 复用通道）。
        let registry_entries = self.registry_entries().await?;
        let mut registry_names: HashSet<String> = HashSet::new();
        let mut name_owner: HashMap<String, String> = HashMap::new();
        for entry in &registry_entries {
            registry_names.insert(entry.canonical.trim().to_lowercase());
            name_owner.insert(
                entry.canonical.trim().to_lowercase(),
                entry.canonical.trim().to_owned(),
            );
            for alias in &entry.active_aliases {
                registry_names.insert(alias.trim().to_lowercase());
                name_owner.insert(
                    alias.trim().to_lowercase(),
                    entry.canonical.trim().to_owned(),
                );
            }
        }

        // advice 机械转化的宿主解析面（t4）：活跃名 → (concept_id, canonical)。
        // 撞库歧义名不参与机械解析（活跃池按单点登记应唯一，防御性收窄）。
        let mut ambiguous_names: HashSet<String> = HashSet::new();
        let mut registry_name_hosts: HashMap<String, (String, String)> = HashMap::new();
        for entry in &registry_entries {
            let canonical = entry.canonical.trim().to_owned();
            let mut names: Vec<&str> = vec![entry.canonical.as_str()];
            names.extend(entry.active_aliases.iter().map(String::as_str));
            for name in names {
                let key = name.trim().to_lowercase();
                match registry_name_hosts.get(&key) {
                    Some((existing_id, _)) if existing_id != &entry.concept_id => {
                        ambiguous_names.insert(key);
                    }
                    Some(_) => {}
                    None => {
                        registry_name_hosts
                            .insert(key, (entry.concept_id.clone(), canonical.clone()));
                    }
                }
            }
        }
        for key in &ambiguous_names {
            registry_name_hosts.remove(key);
        }

        // 课程已有节点标题（批内标题与课程内唯一）。
        let existing_titles: HashSet<String> = sqlx::query_scalar(
            "SELECT lower(l.title) FROM learning_lessons l \
             JOIN learning_modules m ON m.module_id = l.module_id WHERE m.course_id = ?",
        )
        .bind(course_id.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?
        .into_iter()
        .collect();

        let (mut errors, nearform_warns) = crate::learning_graph::validate_batch(
            batch,
            &coverage,
            &registry_names,
            &name_owner,
            &existing_titles,
        );
        let name_hints = nearform_warns
            .iter()
            .filter(|warn| warn.kind == "ng.mints.name_hint")
            .count();
        for warn in &nearform_warns {
            tracing::warn!(
                course = course_id.as_str(),
                kind = warn.kind,
                "{}",
                warn.message
            );
        }

        // 铸名撞登记表现有名处理（t4 + ac2 Q6 单源，与 CoachBatchDraft::finish_audit 共用）：
        // 定义兼容则机械复用并吸收 ng.mints.collision；跨学科低相似定义拒绝静默劫持，
        // 保留红条并附既有原定义指引教练改用带语境限定的正名。
        let auto_reusals = crate::learning_graph::resolve_exact_name_collisions(
            course_id.as_str(),
            &batch.mints,
            &registry_entries,
            &registry_name_hosts,
            &mut errors,
        );

        // 同批互不供给的机械剪枝（learnhub 约束过滤纯代码同旨——可机械判定
        // 的不送模型）：节点 assumes 引用了「本课程内未教过、但本批兄弟正在
        // teach」的概念时，评审必打回且修法只有移出本批；与其烧一轮点修重
        // 裁，本批直接摘除该节点留痕，它的需求下一批自然再长。注意口径是
        // **课程内**已教：全局账（跨课程）只供覆盖律，不供本课教学序。
        if errors.is_empty() {
            let course_taught: HashSet<String> = sqlx::query_as(
                "SELECT reg.canonical FROM learning_lesson_concepts lc \
                 JOIN learning_concept_registry reg ON reg.concept_id = lc.concept_id \
                 JOIN learning_lessons l ON l.lesson_id = lc.lesson_id \
                 JOIN learning_modules m ON m.module_id = l.module_id \
                 WHERE m.course_id = ? AND lc.role = 'teaches'",
            )
            .bind(course_id.as_str())
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?
            .into_iter()
            .map(|(canonical,): (String,)| canonical.trim().to_lowercase())
            .collect();
            let sibling_teaches: HashSet<String> = batch
                .nodes
                .iter()
                .flat_map(|node| node.teaches.iter())
                .map(|concept| concept.name.trim().to_lowercase())
                .collect();
            let before = batch.nodes.len();
            batch.nodes.retain(|node| {
                let sibling_dependent = node.assumes.iter().any(|assumption| {
                    let key = assumption.name.trim().to_lowercase();
                    !course_taught.contains(&key) && sibling_teaches.contains(&key)
                });
                if sibling_dependent {
                    tracing::warn!(
                        course = course_id.as_str(),
                        node = %node.title,
                        "pruned node assuming same-batch teaches（同批互不供给；移出本批，下一批再长）"
                    );
                }
                !sibling_dependent
            });
            if batch.nodes.len() < before {
                tracing::warn!(
                    course = course_id.as_str(),
                    pruned = before - batch.nodes.len(),
                    remaining = batch.nodes.len(),
                    "growth batch pruned for same-batch dependencies"
                );
            }
        }

        // 提名候选集装配（j04 复用通道的机械面）：每条 mints canonical 与
        // new_aliases 提名各装配一份；定义归一化直定宿主在此定案（不送裁
        // 决）；空白名/无近邻 = 门级错误点名（见 `assemble_nominations`）。
        let (nominations, nomination_errors) = assemble_nominations(batch, &registry_entries);
        errors.extend(nomination_errors);
        // 深度水位门已退役（g3：档位比较是精度剧场）——难度诚实性由 AI 概念
        // 评审门作语义兜底。
        let registry_concept_ids: HashSet<String> = registry_entries
            .iter()
            .map(|entry| entry.concept_id.clone())
            .collect();
        // 评审挂号表的已知名池（m3）：已教账 ∪ 登记表活跃名+别名 ∪ 本批
        // 铸名/提名（小写折叠）——机械校验所需的已知名字池，评审上下文已
        // 装配的机械面输入原样复用（learnhub `ReviewInput.known_names` 同缝）。
        let mut provenance_pool: HashSet<String> = coverage.keys().cloned().collect();
        provenance_pool.extend(registry_names.iter().cloned());
        for mint in &batch.mints {
            provenance_pool.insert(mint.canonical.trim().to_lowercase());
            for alias in &mint.aliases {
                let alias = alias.trim();
                if !alias.is_empty() {
                    provenance_pool.insert(alias.to_lowercase());
                }
            }
        }
        for nomination in &batch.new_aliases {
            let name = nomination.name.trim();
            if !name.is_empty() {
                provenance_pool.insert(name.to_lowercase());
            }
        }
        // Stage 1 已知域三面：covered（已教 ∪ 已会声明）/ declared（已会
        // 声明）/ pool（登记表活跃名+别名 ∪ 本批名）；名字↔正名解析面从
        // 登记表 + 本批 + 已教账装配。covered 只认知识面，pool 在册 ≠ 已知；
        // 命名面仍用上面的 provenance_pool（含已教账，保持掩码零变化）。
        let domain_pool: HashSet<String> = provenance_pool
            .iter()
            .filter(|name| !coverage.contains_key(*name) || registry_names.contains(*name))
            .cloned()
            .collect();
        let mut provenance_domain = crate::learning_graph::provenance::ProvenanceDomain {
            covered: coverage.keys().cloned().collect(),
            declared: declared_canonicals,
            pool: domain_pool,
            ..Default::default()
        };
        for entry in &registry_entries {
            provenance_domain.ensure_name(&entry.canonical);
            for alias in &entry.active_aliases {
                provenance_domain.register_name(alias, &entry.canonical);
            }
        }
        for mint in &batch.mints {
            provenance_domain.ensure_name(&mint.canonical);
            for alias in &mint.aliases {
                provenance_domain.register_name(alias, &mint.canonical);
            }
        }
        for nomination in &batch.new_aliases {
            provenance_domain.ensure_name(&nomination.name);
        }
        for node in &batch.nodes {
            for teaches in &node.teaches {
                provenance_domain.ensure_name(&teaches.name);
            }
        }
        for name in coverage.keys() {
            provenance_domain.ensure_name(name);
        }
        // f1：本批复用命中的机械锚（auto_reusals + direct_host 两源，评审
        // 前已知）——注入块与挂号表放行域同源装配。
        let external_anchors_mech = crate::learning_graph::assemble_external_anchors(
            batch,
            &auto_reusals,
            &nominations,
            &registry_entries,
        );
        Ok(crate::learning_graph::GateOutcome {
            errors,
            nominations,
            mint_registry: registry_entries,
            registry_concept_ids,
            registry_name_hosts,
            auto_reusals,
            provenance_pool,
            provenance_domain,
            external_anchors_mech,
            name_hints,
        })
    }

    /// 碎片点名清单派生（m9 补接；absorb-8 z02 四源扩面带来源标记——返回
    /// `NameFragment` 行，跨源同词保留多行；纯函数在
    /// [`crate::learning_graph::fragment_verdict::derive_naming_list`]，本
    /// 方法只管取数）：读本课 `structure_json` 的课程层旁键（损坏 = fail
    /// loud）∪ 仓库 base ∪ gate 装配的已知名池（已教账 ∪ 登记表活跃名+别名
    /// ∪ 本批铸名/提名）→ 本批提名定义 ∪ 节点显示名 ∪ intent ∪ scope 的
    /// 未着落片段。u04（on 臂）：课程语境词并入已知面——语境词不再作为
    /// 碎片下发（它们已随【课程语境词】块获得显式豁免语义）。
    async fn derive_naming_list(
        &self,
        course_id: &LearningCourseId,
        batch: &crate::learning_graph::ProposedBatch,
        provenance_pool: &HashSet<String>,
    ) -> Result<Vec<crate::learning_graph::fragment_verdict::NameFragment>, AppError> {
        let course: (String, String, Option<String>) = sqlx::query_as(
            "SELECT title, learning_goal, structure_json FROM learning_courses WHERE course_id = ?",
        )
        .bind(course_id.as_str())
        .fetch_one(&self.pool)
        .await
        .map_err(internal)?;
        let snapshot = course.2;
        let course_lexicon =
            crate::learning_graph::lexicon::course_lexicon_from_snapshot(snapshot.as_deref())
                .map_err(AppError::Internal)?;
        let base = crate::learning_graph::lexicon::parse_base().map_err(AppError::Internal)?;
        let mut known = crate::learning_graph::lexicon::grounded_words(&base, &course_lexicon);
        known.extend(provenance_pool.iter().cloned());
        known.extend(course_context_terms(&course.0, &course.1));
        Ok(crate::learning_graph::fragment_verdict::derive_naming_list(
            batch, &known, &course_lexicon,
        ))
    }

    /// 落库：铸名（含复用落池）→ 节点 → 概念网 → 完成裁决 → 批次档案，单事务。
    /// `rulings` = 评审复用裁决（j04：提名名 → 宿主 concept_id；mints 复用
    /// 不铸新行、new_aliases 按裁决落池）。只铸/落池存活节点引用的 mints /
    /// new_aliases（sf17 R-1 孤儿过滤，见函数内注释）。
    async fn apply_batch(
        &self,
        course_id: &LearningCourseId,
        engine: &crate::learning_graph::GrowthRunner,
        pending: &PendingBatch,
        batch: &crate::learning_graph::ProposedBatch,
        rulings: &HashMap<String, String>,
    ) -> Result<GrowthApplied, AppError> {
        use crate::learning_graph::alias_records::{register_alias_tx, AliasSpec};
        // pg3 迟到写守卫：删课/归档后不再落批（可见失败、零写）。放在读
        // module/position 之前——墓碑课的模块行已被 purge，先读会报内部错。
        match self.course_liveness(course_id).await? {
            CourseLiveness::Live => {}
            CourseLiveness::Missing => {
                return Err(AppError::NotFound(format!("course {course_id}")));
            }
            CourseLiveness::Archived => {
                return Err(crate::conflict::conflict(
                    "课程已归档，本批不再落库",
                    crate::conflict::COURSE_ARCHIVED,
                ));
            }
        }
        // 模块与下一 position。
        let module_id: String = sqlx::query_scalar(
            "SELECT module_id FROM learning_modules WHERE course_id = ? \
             ORDER BY position LIMIT 1",
        )
        .bind(course_id.as_str())
        .fetch_one(&self.pool)
        .await
        .map_err(internal)?;
        let next_position: i64 = sqlx::query_scalar(
            "SELECT COALESCE(MAX(l.position) + 1, 0) FROM learning_lessons l \
             JOIN learning_modules m ON m.module_id = l.module_id WHERE m.course_id = ?",
        )
        .bind(course_id.as_str())
        .fetch_one(&self.pool)
        .await
        .map_err(internal)?;
        // sf17 R-1 孤儿铸名过滤（纯计算，事务开始之前）：节点级摘除（评审
        // 「移出本批」t9、门级兄弟剪枝、标题重复摘除）只动 nodes，被摘节点
        // 独有的 mints / new_aliases 若照常入册，登记表里会留下没人教的孤儿
        // 概念。只铸存活节点引用的提名：引用键 = 存活节点 teaches/assumes 名
        // （trim + 小写），命中 mint 的 canonical ∪ 别名、或 new_aliases 的
        // 提名名即算被引用。引用集必须与下方节点循环的解析同口径（teaches ∪
        // assumes）——只认 teaches 会把「存活节点只假定、没人教」的铸名当孤儿
        // 跳过，assumes 落库时解析不到活跃行（gate miss），本可落位的批整批
        // 失败（map §七：不得把本可落位的 run 变成失败）。
        // 口径是「存活节点引用」而非「被摘节点独有」：没有任何节点引用的纸面
        // 提名同样跳过（pg0 读数 0/64 次评审，正常批无可见变化）。
        // rulings 按提名名键控（非位置），不过滤 rulings——存活提名的复用裁决
        // 照常生效；nominations 按位置对齐 mints，只经评审消费、先于本步结束，
        // 这里不改写 batch.mints / batch.new_aliases。
        let referenced: HashSet<String> = batch
            .nodes
            .iter()
            .flat_map(|node| node.teaches.iter().chain(node.assumes.iter()))
            .map(|concept| concept.name.trim().to_lowercase())
            .collect();
        let mut orphan_mints: Vec<&str> = Vec::new();
        let mut referenced_mints: Vec<&crate::learning_graph::ConceptMint> = Vec::new();
        for mint in &batch.mints {
            let named = std::iter::once(mint.canonical.trim())
                .chain(mint.aliases.iter().map(String::as_str))
                .any(|name| referenced.contains(&name.trim().to_lowercase()));
            if named {
                referenced_mints.push(mint);
            } else {
                orphan_mints.push(mint.canonical.trim());
            }
        }
        let mut orphan_aliases: Vec<&str> = Vec::new();
        let mut referenced_aliases: Vec<&crate::learning_graph::ConceptNewAlias> = Vec::new();
        for nomination in &batch.new_aliases {
            if referenced.contains(&nomination.name.trim().to_lowercase()) {
                referenced_aliases.push(nomination);
            } else {
                orphan_aliases.push(nomination.name.trim());
            }
        }
        if !orphan_mints.is_empty() || !orphan_aliases.is_empty() {
            tracing::warn!(
                course = course_id.as_str(),
                mints = ?orphan_mints,
                new_aliases = ?orphan_aliases,
                "orphan nominations skipped at apply — no surviving node references them"
            );
        }
        let mut transaction = self.pool.begin().await.map_err(internal)?;
        let now = now_ms();

        // 0) 评审复用裁决先行：提名名 → 宿主（引用解析与落池都按它走）。
        let mut name_to_concept: HashMap<String, String> = HashMap::new();
        for (name, concept_id) in rulings {
            name_to_concept.insert(name.clone(), concept_id.clone());
        }
        // new_aliases 经登记单点落池（四保证：宿主非废弃/活跃占池/幂等/复活）。
        // 只遍历存活节点引用的别名提名（孤儿过滤见事务前的纯计算）。
        for nomination in &referenced_aliases {
            let Some(concept_id) = rulings.get(&nomination.name.trim().to_lowercase()) else {
                return Err(AppError::Internal(format!(
                    "new alias {} landed without a reuse ruling (gate miss)",
                    nomination.name
                )));
            };
            let spec = AliasSpec::projection(
                &nomination.name,
                Some(&nomination.definition),
                Some(&nomination.source),
            );
            match register_alias_tx(&mut transaction, concept_id, &spec).await? {
                outcome => tracing::info!(
                    concept = concept_id,
                    alias = %spec.name,
                    ?outcome,
                    "new alias registered via the single registration point"
                ),
            }
        }

        // 1) 铸名（canonical/别名唯一性已过门；事务内幂等重查防并发；
        // deprecated = 0 与活跃别名同口径——退役概念不接新名，退役名不占池）。
        // 只遍历存活节点引用的铸名（孤儿过滤见事务前的纯计算）。
        for mint in &referenced_mints {
            let canonical_key = mint.canonical.trim().to_lowercase();
            // 评审复用裁决：不铸新行——提名 canonical + 未入池别名落为该
            // 概念的活跃别名记录（复用即落池，二轮 g3 ①）。
            if let Some(ruling_host) = rulings.get(&canonical_key) {
                let host = ruling_host.clone();
                let spec = AliasSpec::projection(&mint.canonical, Some(&mint.definition), None);
                register_alias_tx(&mut transaction, &host, &spec).await?;
                for alias in &mint.aliases {
                    let alias = alias.trim();
                    if alias.is_empty() {
                        continue;
                    }
                    let spec = AliasSpec::projection(alias, Some(&mint.definition), None);
                    register_alias_tx(&mut transaction, &host, &spec).await?;
                }
                name_to_concept.insert(canonical_key, host.clone());
                for alias in &mint.aliases {
                    name_to_concept.insert(alias.trim().to_lowercase(), host.clone());
                }
                continue;
            }
            let existing: Option<String> = sqlx::query_scalar(
                "SELECT concept_id FROM learning_concept_registry \
                 WHERE (lower(canonical) = ? \
                 OR EXISTS (SELECT 1 FROM json_each(aliases_json) je \
                            WHERE lower(COALESCE(json_extract(je.value, '$.name'), je.value)) = ? \
                              AND COALESCE(json_extract(je.value, '$.status'), 'active') = 'active')) \
                   AND deprecated = 0",
            )
            .bind(&canonical_key)
            .bind(&canonical_key)
            .fetch_optional(&mut *transaction)
            .await
            .map_err(internal)?;
            let concept_id = match existing {
                Some(concept_id) => concept_id,
                None => {
                    let concept_id = LearningConceptId::new().into_string();
                    let aliases = serde_json::to_string(
                        &mint.aliases
                            .iter()
                            .filter(|alias| !alias.trim().is_empty())
                            .map(|alias| {
                                serde_json::json!({
                                    "name": alias.trim(),
                                    "status": crate::learning_graph::alias_records::ALIAS_ACTIVE,
                                })
                            })
                            .collect::<Vec<_>>(),
                    )
                    .map_err(internal)?;
                    sqlx::query(
                        "INSERT INTO learning_concept_registry \
                         (concept_id, canonical, aliases_json, definition, source, created_at, updated_at) \
                         VALUES (?, ?, ?, ?, ?, ?, ?)",
                    )
                    .bind(&concept_id)
                    .bind(mint.canonical.trim())
                    .bind(aliases)
                    .bind(mint.definition.trim())
                    // attestation 出处（t8）：纯簿记，缺省 NULL。
                    .bind(mint.source.as_deref().map(str::trim).filter(|s| !s.is_empty()))
                    .bind(now)
                    .bind(now)
                    .execute(&mut *transaction)
                    .await
                    .map_err(internal)?;
                    concept_id
                }
            };
            name_to_concept.insert(mint.canonical.trim().to_lowercase(), concept_id.clone());
            for alias in &mint.aliases {
                name_to_concept.insert(alias.trim().to_lowercase(), concept_id.clone());
            }
        }

        // 2) 节点 + 3) 概念网。
        let mut node_ids: Vec<String> = Vec::with_capacity(batch.nodes.len());
        for (offset, node) in batch.nodes.iter().enumerate() {
            let lesson_id = LearningLessonId::new();
            // est 缺省 10（专注工作量尺寸锚；列名保留旧名 estimated_minutes）。
            let est = node.est.unwrap_or(10).max(1) as i64;
            sqlx::query(
                "INSERT INTO learning_lessons \
                 (lesson_id, module_id, title, summary, purpose, intent, scope, position, \
                  estimated_minutes, difficulty, content_generated) \
                 VALUES (?, ?, ?, '', ?, ?, ?, ?, ?, ?, 0)",
            )
            .bind(lesson_id.as_str())
            .bind(&module_id)
            .bind(node.title.trim())
            .bind(node.purpose.trim())
            // 声明面两列（absorb-8 z01）：契约门已保证 trim 后非空，落库照抄。
            .bind(node.intent.trim())
            .bind(node.scope.trim())
            .bind(next_position + offset as i64)
            .bind(est)
            .bind(i64::from(node.difficulty.unwrap_or(2)))
            .execute(&mut *transaction)
            .await
            .map_err(internal)?;
            for concept in node.teaches.iter().chain(node.assumes.iter()) {
                let role = if node.teaches.contains(concept) { "teaches" } else { "assumes" };
                // 同名引用同一概念：teaches 里出现过的名字先入账，assumes
                // 引用同一名字时不再插（role 不同可共存，名字相同且 role
                // 相同才是重复）。
                let key = concept.name.trim().to_lowercase();
                let concept_id = match name_to_concept.get(&key) {
                    Some(concept_id) => concept_id.clone(),
                    None => {
                        // 引用解析同口径（二轮 g3 deprecated 修复）：退役行
                        // 不接引用；退役名不占池（活跃别名才可解析）。
                        let resolved: Option<String> = sqlx::query_scalar(
                            "SELECT concept_id FROM learning_concept_registry \
                             WHERE (lower(canonical) = ? \
                             OR EXISTS (SELECT 1 FROM json_each(aliases_json) je \
                                        WHERE lower(COALESCE(json_extract(je.value, '$.name'), je.value)) = ? \
                                          AND COALESCE(json_extract(je.value, '$.status'), 'active') = 'active')) \
                               AND deprecated = 0",
                        )
                        .bind(&key)
                        .bind(&key)
                        .fetch_optional(&mut *transaction)
                        .await
                        .map_err(internal)?;
                        resolved.ok_or_else(|| {
                            AppError::Internal(format!(
                                "concept {key} unresolved at apply time (gate miss)"
                            ))
                        })?
                    }
                };
                let exists: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM learning_lesson_concepts \
                     WHERE lesson_id = ? AND concept_id = ? AND role = ?",
                )
                .bind(lesson_id.as_str())
                .bind(&concept_id)
                .bind(role)
                .fetch_one(&mut *transaction)
                .await
                .map_err(internal)?;
                if exists == 0 {
                    // ref_name：节点引用该概念时使用的名字（j04——跨课程反查
                    // 按投影名分组的数据源；空名写 NULL）。
                    let ref_name = {
                        let name = concept.name.trim();
                        (!name.is_empty()).then(|| name.to_owned())
                    };
                    sqlx::query(
                        "INSERT INTO learning_lesson_concepts \
                         (lesson_id, concept_id, role, tier, ref_name) VALUES (?, ?, ?, ?, ?)",
                    )
                    .bind(lesson_id.as_str())
                    .bind(&concept_id)
                    .bind(role)
                    .bind(concept.tier.as_str())
                    .bind(ref_name)
                    .execute(&mut *transaction)
                    .await
                    .map_err(internal)?;
                }
            }
            node_ids.push(lesson_id.into_string());
        }

        // 4) 批次档案转正（pending 行已在生长开始时落库，seq 早已分配）。
        let node_ids_json = serde_json::to_string(&node_ids).map_err(internal)?;
        sqlx::query(
            "UPDATE learning_growth_batches SET node_ids_json = ?, note = ?, status = 'applied' \
             WHERE batch_id = ?",
        )
        .bind(&node_ids_json)
        .bind(batch.note.trim())
        .bind(pending.batch_id.as_str())
        .execute(&mut *transaction)
        .await
        .map_err(internal)?;
        transaction.commit().await.map_err(internal)?;

        let ready_count = self.ready_count_for_owner(course_id, &engine.user_id).await?;
        Ok(GrowthApplied {
            batch_id: pending.batch_id.clone(),
            node_count: node_ids.len(),
            note: batch.note.clone(),
            ready_count,
            idle: false,
            // 调用侧（growth_body）以预算轮实际消耗数回填（apply_batch 不在
            // attempt 循环作用域内）。
            attempts_used: 0,
        })
    }

    // ── Readiness（就绪集合的读取侧）────────────────────────────────────

    /// 全局已教账：concept_id → 最高已教档位（跨课程，但只计**存活课程**——
    /// 已删课程的孤儿课时不再供给：它们不可达、不可推荐，却会把新课的入口
    /// 层向上顶（2026-09-29 实测：删课重建后新课首批直接长出 ε-δ/∀∃，因为
    /// 幽灵供给「已覆盖」了底层格）。
    pub(super) async fn taught_ledger(&self) -> Result<crate::learning_graph::ConceptCoverage, AppError> {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT lc.concept_id, lc.tier FROM learning_lesson_concepts lc \
             JOIN learning_lessons l ON l.lesson_id = lc.lesson_id \
             JOIN learning_modules m ON m.module_id = l.module_id \
             JOIN learning_courses c ON c.course_id = m.course_id AND c.deleted_at IS NULL \
             WHERE lc.role = 'teaches'",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        let teaches = rows
            .into_iter()
            .filter_map(|(concept_id, tier)| {
                crate::learning_graph::ConceptTier::try_from_str(&tier)
                    .map(|tier| (concept_id, tier))
            });
        let mut ledger = crate::learning_graph::taught_ledger(teaches);
        // 已会声明并网（m2，learnhub 506d107 同构）：声明概念无档位——就绪
        // 语义按「已会」= 满档供给（任何 assumes 档位都被覆盖）。下游节点
        // 的 assumes 就此就绪，教练教新与「当前可学」徽标同源。声明锚里解
        // 析不了的概念（已删）如实降级：登记表里已无行，账面残留无害——
        // assumes 引用解析只对在册概念成立，这里只留痕不炸。
        let declared = self.declared_concept_ids().await?;
        if !declared.is_empty() {
            let live: HashSet<String> = sqlx::query(
                "SELECT concept_id FROM learning_concept_registry WHERE deprecated = 0",
            )
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?
            .into_iter()
            .filter_map(|row| {
                row.try_get::<String, _>("concept_id")
                    .map_err(internal)
                    .ok()
            })
            .collect();
            for concept_id in declared {
                if live.contains(&concept_id) {
                    ledger.insert(concept_id, crate::learning_graph::ConceptTier::Teach);
                } else {
                    tracing::warn!(
                        concept_id = %concept_id,
                        "已会声明引用的概念已不在登记表——Broken 如实降级（跳过不炸）"
                    );
                }
            }
        }
        Ok(ledger)
    }

    /// 一门课程的就绪候选（全部节点及其 assumes + 学习者满足状态）。
    async fn ready_candidates(
        &self,
        course_id: &LearningCourseId,
        user_id: Option<&UserId>,
    ) -> Result<Vec<crate::learning_graph::ReadyCandidate>, AppError> {
        let lesson_rows: Vec<(String, String, Option<String>)> = sqlx::query_as(
            "SELECT l.lesson_id, l.title, p.status FROM learning_lessons l \
             JOIN learning_modules m ON m.module_id = l.module_id \
             LEFT JOIN learning_enrollments e ON e.course_id = m.course_id AND e.user_id = ? \
             LEFT JOIN learning_lesson_progress p \
               ON p.lesson_id = l.lesson_id AND p.enrollment_id = e.enrollment_id \
             WHERE m.course_id = ? \
             ORDER BY l.position, l.lesson_id",
        )
        .bind(user_id.map(UserId::as_str).unwrap_or(""))
        .bind(course_id.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;

        let assumes: HashMap<String, Vec<(String, crate::learning_graph::ConceptTier)>> =
            sqlx::query_as(
                "SELECT lc.lesson_id, lc.concept_id, lc.tier FROM learning_lesson_concepts lc \
                 JOIN learning_lessons l ON l.lesson_id = lc.lesson_id \
                 JOIN learning_modules m ON m.module_id = l.module_id \
                 WHERE m.course_id = ? AND lc.role = 'assumes'",
            )
            .bind(course_id.as_str())
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?
            .into_iter()
            .fold(
                HashMap::<String, Vec<(String, crate::learning_graph::ConceptTier)>>::new(),
                |mut map, (lesson_id, concept_id, tier): (String, String, String)| {
                    if let Some(tier) = crate::learning_graph::ConceptTier::try_from_str(&tier) {
                        map.entry(lesson_id).or_insert_with(Vec::new).push((concept_id, tier));
                    }
                    map
                },
            );

        let candidates = lesson_rows
            .into_iter()
            .map(|(lesson_id, title, status)| {
                let satisfied = status
                    .as_deref()
                    .and_then(|status| LessonStatus::try_from(status).ok())
                    .map(|status| status.satisfies())
                    .unwrap_or(false);
                let assumes_for_lesson = assumes.get(&lesson_id).cloned().unwrap_or_default();
                crate::learning_graph::ReadyCandidate {
                    lesson_id,
                    title,
                    assumes: assumes_for_lesson,
                    satisfied,
                }
            })
            .collect();
        Ok(candidates)
    }

    /// 就绪集（推荐序 = 花名册序）。
    pub(super) async fn ready_set_for(
        &self,
        course_id: &LearningCourseId,
        user_id: Option<&UserId>,
    ) -> Result<Vec<LearningLessonId>, AppError> {
        let ledger = self.taught_ledger().await?;
        let candidates = self.ready_candidates(course_id, user_id).await?;
        Ok(crate::learning_graph::ready_set(&candidates, &ledger)
            .into_iter()
            .map(parse_id::<LearningLessonId>)
            .collect::<Result<Vec<_>, AppError>>()?)
    }

    async fn ready_count_for_owner(
        &self,
        course_id: &LearningCourseId,
        user_id: &UserId,
    ) -> Result<usize, AppError> {
        Ok(self.ready_set_for(course_id, Some(user_id)).await?.len())
    }

    /// 触发判定用的就绪存量。无 enrollment 时按零进度者视角（建课瞬间的
    /// 首生长即此口径）。
    async fn ready_count(
        &self,
        course_id: &LearningCourseId,
        user_id: &UserId,
    ) -> Result<usize, AppError> {
        self.ready_count_for_owner(course_id, user_id).await
    }

    // ── Views（图视图 / 学习记录 / 概念表）───────────────────────────────

    /// 知识结构读侧投影（wayfinder 票 t1）：课程不存在或已软删 → 404；
    /// 否则 200 恒答（structure: null = 未生成）。IO 只有这一次快照行读，
    /// 重算是 `structure_view::build_structure_view` 纯函数；**不 join 概念
    /// 登记表**（课程边界铁律）。
    pub async fn structure_view(
        &self,
        course_id: &LearningCourseId,
    ) -> Result<crate::models::LearningStructureView, AppError> {
        let row: Option<(Option<String>,)> = sqlx::query_as(
            "SELECT structure_json FROM learning_courses \
             WHERE course_id = ? AND deleted_at IS NULL",
        )
        .bind(course_id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?;
        let Some((snapshot,)) = row else {
            return Err(AppError::NotFound(format!("course {course_id}")));
        };
        let envelope = snapshot
            .as_deref()
            .map(serde_json::from_str::<serde_json::Value>)
            .transpose()
            .map_err(internal)?;
        // 挂载三态投影的数据面（j08）：现存节点标题 + 挂载行（一课一行）+
        // 当前结构 hash（与落盘 hash 比对 = stale）。
        let node_titles: Vec<String> = sqlx::query_scalar(
            "SELECT l.title FROM learning_lessons l \
             JOIN learning_modules m ON m.module_id = l.module_id \
             WHERE m.course_id = ? ORDER BY l.position, l.lesson_id",
        )
        .bind(course_id.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        let mount_row: Option<(String, i64, i64)> = sqlx::query_as(
            "SELECT mounts_json, structure_hash, hash_version \
             FROM learning_structure_mounts WHERE course_id = ?",
        )
        .bind(course_id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?;
        let stale = mount_row.as_ref().is_some_and(|(_, hash, version)| {
            crate::learning_graph::mounting::mounts_stale(
                *hash,
                *version,
                snapshot.as_deref().unwrap_or(""),
            )
        });
        Ok(crate::learning_graph::structure_view::build_structure_view(
            course_id.clone(),
            envelope.as_ref(),
            &node_titles,
            mount_row
                .as_ref()
                .map(|(json, hash, version)| (json.as_str(), *hash, *version)),
            stale,
        ))
    }

    /// 评审留痕读侧（m1）：按 seq 倒序返回最近 limit 条 + 三个读数
    /// （`total` 本课全部行数 / `watermark` 当前水位 / `unread` 水位之后的
    /// 行数）。纯读——零 LLM 零写：不推水位、不触发任何回合。
    /// `read_by_repair` = `seq <= 库里的水位`，**不套**
    /// `NOMI_LEARNING_FINDINGS_WATERMARK` 开关：读面与进程级 env 解耦，开关
    /// off 时水位停在最后一次推进处，「修补已读」仍是如实读数。limit 归一
    /// 复用系统动作簿口径（下限 1、上限 200，坏值截断不拒绝；缺省 50 在
    /// handler 侧补）。404 口径与 [`Self::structure_view`] / 系统动作簿同：
    /// 课程不存在或已软删 → 404；归档 / 非图课仍 200。
    pub async fn structure_findings(
        &self,
        course_id: &LearningCourseId,
        limit: i64,
    ) -> Result<crate::models::StructureFindingsView, AppError> {
        let deleted_at: Option<Option<i64>> =
            sqlx::query_scalar("SELECT deleted_at FROM learning_courses WHERE course_id = ?")
                .bind(course_id.as_str())
                .fetch_optional(&self.pool)
                .await
                .map_err(internal)?;
        match deleted_at {
            Some(None) => {}
            Some(Some(_)) | None => {
                return Err(AppError::NotFound(format!("course {course_id}")));
            }
        }
        let limit = system_action_limit(Some(limit));
        let rows: Vec<(i64, i64, String, String, String, String, String)> = sqlx::query_as(
            "SELECT seq, ts, source, node, field, issue, advice \
             FROM learning_structure_findings \
             WHERE course_id = ? ORDER BY seq DESC LIMIT ?",
        )
        .bind(course_id.as_str())
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        let total: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM learning_structure_findings WHERE course_id = ?",
        )
        .bind(course_id.as_str())
        .fetch_one(&self.pool)
        .await
        .map_err(internal)?;
        // 水位只读一次：行的 read_by_repair 与 unread 同源于这一个值，响应
        // 自洽（修补回合在两次查询之间推进水位也不会出现「读数对不上」）。
        let watermark = self.findings_watermark(course_id).await?;
        let unread: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM learning_structure_findings \
             WHERE course_id = ? AND seq > ?",
        )
        .bind(course_id.as_str())
        .bind(watermark)
        .fetch_one(&self.pool)
        .await
        .map_err(internal)?;
        let findings = rows
            .into_iter()
            .map(
                |(seq, ts, source, node, field, issue, advice)| {
                    crate::models::StructureFindingView {
                        seq,
                        ts,
                        source,
                        node,
                        field,
                        issue,
                        advice,
                        // 水位 = 已读不是已修复：applied 与 noop 都推水位。
                        read_by_repair: seq <= watermark,
                    }
                },
            )
            .collect();
        Ok(crate::models::StructureFindingsView {
            findings,
            total,
            watermark,
            unread,
        })
    }

    /// 组装学习图课程视图：就绪集推荐 + 水位读数。
    /// DAG 画布已不存在——节点本体就是模块课时，图视图只承载生长语义
    /// （结构读侧投影走独立的 structure 视图接口）。
    pub(super) async fn assemble_learning_graph_view(
        &self,
        course_id: &LearningCourseId,
        user_id: Option<&UserId>,
    ) -> Result<crate::models::LearningGraphView, AppError> {
        let course = sqlx::query(
            "SELECT learning_goal FROM learning_courses WHERE course_id = ?",
        )
        .bind(course_id.as_str())
        .fetch_one(&self.pool)
        .await
        .map_err(internal)?;
        let goal: String = course.try_get("learning_goal").map_err(internal)?;

        // R 软闸分桶：结构就绪集合不变（ready_count 是水位口径），被挡的
        // 候选从推荐里剔除并出建议（ADR-0009 Amendment 1）。sf20 前置缺口
        // 只提示不挡——推荐序零重排，缺口行不回流就绪谓词（检测/处置分离）。
        let (ready, blocked, prerequisite_gaps) = match user_id {
            Some(user_id) => self.ready_partition(course_id, user_id).await?,
            None => (
                self.ready_set_for(course_id, None).await?,
                Vec::new(),
                Vec::new(),
            ),
        };
        let ready_count = ready.len();
        let recommended = ready.into_iter().take(GRAPH_RECOMMEND_LIMIT).collect();

        Ok(crate::models::LearningGraphView {
            goal,
            recommended,
            blocked,
            prerequisite_gaps,
            ready_count,
            ready_target: crate::learning_graph::ready_target(),
            ready_trigger: crate::learning_graph::ready_trigger(),
            growth_running: self.growth_running(course_id),
        })
    }

    /// R 软闸分桶（ADR-0009 Amendment 1）：就绪候选按「供给节点代表预测
    /// 回忆率 ≥ 0.85」分为推荐与被挡。供给节点 = 教该候选所假定概念的节点
    /// （跨课程）；代表 R = 该节点为该用户名下全部复习卡的最小预测回忆率，
    /// 无卡视为满血 1.0。被挡条目按 R 升序最多 3 条。
    ///
    /// sf20 前置缺口（第三返回值，只提示不挡）：候选 assumes 指向的概念其
    /// 供给节点该学习者未学完也未跳过（`LessonStatus::satisfies`）。缺口
    /// 不回流就绪谓词、零重排；已会声明概念整条排除；`user_id` 的 None
    /// 视角不进本函数（调用侧沿 `blocked` 先例回空）。
    pub(super) async fn ready_partition(
        &self,
        course_id: &LearningCourseId,
        user_id: &UserId,
    ) -> Result<
        (
            Vec<LearningLessonId>,
            Vec<crate::models::GraphBlockedView>,
            Vec<crate::models::GraphPrerequisiteGapView>,
        ),
        AppError,
    > {
        const R_GATE: f64 = 0.85;
        const BLOCKED_LIMIT: usize = 3;
        let candidates = self.ready_candidates(course_id, Some(user_id)).await?;
        let ledger = self.taught_ledger().await?;
        // 就绪谓词（内联副本，mod.rs ready_set 同源）：sf20 不在此处动手——
        // 缺口是旁路读数，推荐序零变化。
        let ready: Vec<&crate::learning_graph::ReadyCandidate> = candidates
            .iter()
            .filter(|candidate| {
                !candidate.satisfied
                    && candidate.assumes.iter().all(|(concept_id, tier)| {
                        ledger.get(concept_id).is_some_and(|taught| taught >= tier)
                    })
            })
            .collect();
        if ready.is_empty() {
            return Ok((Vec::new(), Vec::new(), Vec::new()));
        }

        // 供给表：概念 → 教它的节点（跨课程，不含被评估的候选自身）。
        // 知识供给全宽含归档课（支撑其它课程，ADR-0017 修正案）——
        // deleted_at 过滤只挡墓碑，归档课已掌握的前置照常支撑就绪门。
        let assumed_concepts: HashSet<String> = ready
            .iter()
            .flat_map(|candidate| candidate.assumes.iter().map(|(concept_id, _)| concept_id.clone()))
            .collect();
        let mut teachers: HashMap<String, Vec<String>> = HashMap::new();
        if !assumed_concepts.is_empty() {
            let mut query = sqlx::QueryBuilder::new(
                "SELECT lc.concept_id, lc.lesson_id FROM learning_lesson_concepts lc \
                 JOIN learning_lessons l ON l.lesson_id = lc.lesson_id \
                 JOIN learning_modules m ON m.module_id = l.module_id \
                 JOIN learning_courses c ON c.course_id = m.course_id \
                    AND c.deleted_at IS NULL \
                 WHERE lc.role = 'teaches' AND lc.concept_id IN (",
            );
            let mut separated = query.separated(", ");
            for concept in &assumed_concepts {
                separated.push_bind(concept.clone());
            }
            query.push(")");
            let rows = query.build().fetch_all(&self.pool).await.map_err(internal)?;
            for row in rows {
                let concept_id: String = row.try_get("concept_id").map_err(internal)?;
                let lesson_id: String = row.try_get("lesson_id").map_err(internal)?;
                teachers.entry(concept_id).or_default().push(lesson_id);
            }
        }

        // 供给节点集合及其标题。
        let supplier_ids: HashSet<String> = teachers
            .values()
            .flatten()
            .cloned()
            .collect();
        if supplier_ids.is_empty() {
            let ready_ids: Vec<LearningLessonId> = ready
                .iter()
                .map(|candidate| parse_id(candidate.lesson_id.clone()))
                .collect::<Result<Vec<_>, _>>()?;
            return Ok((ready_ids, Vec::new(), Vec::new()));
        }
        let mut titles: HashMap<String, String> = HashMap::new();
        {
            let ids: Vec<String> = supplier_ids.iter().cloned().collect();
            let mut query = sqlx::QueryBuilder::new(
                "SELECT lesson_id, title FROM learning_lessons WHERE lesson_id IN (",
            );
            let mut separated = query.separated(", ");
            for lesson_id in &ids {
                separated.push_bind(lesson_id.clone());
            }
            query.push(")");
            let rows = query.build().fetch_all(&self.pool).await.map_err(internal)?;
            for row in rows {
                let lesson_id: String = row.try_get("lesson_id").map_err(internal)?;
                let title: String = row.try_get("title").map_err(internal)?;
                titles.insert(lesson_id, title);
            }
        }

        // ── sf20 前置缺口（只提示不挡；检测/处置分离铁律）──────────────────
        // 缺口 = 就绪候选的 assumes 指向的概念，其供给节点该学习者未学完也
        // 未跳过。就绪谓词（上面内联副本）不看缺口——推荐序零变化；与软闸
        // 分开：未学节点没有复习卡，不进 blocked/weakNodes。
        let declared_known: HashSet<String> = self
            .declared_concept_ids()
            .await?
            .into_iter()
            .collect();

        // 供给节点的学习者进度：按 user 关联的报名查——跨课程供给的进度在
        // 另一门课的报名名下（ready_candidates 只载本课进度）；无报名/无进度
        // 行 = 未学。「已学/已跳过」口径 = LessonStatus::satisfies。
        let mut supplier_satisfied: HashSet<String> = HashSet::new();
        {
            let ids: Vec<String> = supplier_ids.iter().cloned().collect();
            let mut query = sqlx::QueryBuilder::new(
                "SELECT l.lesson_id, p.status FROM learning_lessons l \
                 JOIN learning_modules m ON m.module_id = l.module_id \
                 JOIN learning_enrollments e ON e.course_id = m.course_id AND e.user_id = ? \
                 LEFT JOIN learning_lesson_progress p \
                   ON p.lesson_id = l.lesson_id AND p.enrollment_id = e.enrollment_id \
                 WHERE l.lesson_id IN (",
            );
            let mut separated = query.separated(", ");
            separated.push_bind(user_id.as_str());
            for lesson_id in &ids {
                separated.push_bind(lesson_id.clone());
            }
            query.push(")");
            let rows = query.build().fetch_all(&self.pool).await.map_err(internal)?;
            for row in rows {
                let lesson_id: String = row.try_get("lesson_id").map_err(internal)?;
                let satisfied = row
                    .try_get::<Option<String>, _>("status")
                    .map_err(internal)?
                    .and_then(|status| LessonStatus::try_from(status.as_str()).ok())
                    .is_some_and(|status| status.satisfies());
                if satisfied {
                    supplier_satisfied.insert(lesson_id);
                }
            }
        }

        // 供给节点所属课程（跨课程缺口带课程名；墓碑课的供给进不了 teachers，
        // 这里同口径只接存活课程）。lesson_id → (course_id, title)。
        let mut supplier_courses: HashMap<String, (String, String)> = HashMap::new();
        {
            let ids: Vec<String> = supplier_ids.iter().cloned().collect();
            let mut query = sqlx::QueryBuilder::new(
                "SELECT l.lesson_id, c.course_id, c.title FROM learning_lessons l \
                 JOIN learning_modules m ON m.module_id = l.module_id \
                 JOIN learning_courses c ON c.course_id = m.course_id \
                    AND c.deleted_at IS NULL \
                 WHERE l.lesson_id IN (",
            );
            let mut separated = query.separated(", ");
            for lesson_id in &ids {
                separated.push_bind(lesson_id.clone());
            }
            query.push(")");
            let rows = query.build().fetch_all(&self.pool).await.map_err(internal)?;
            for row in rows {
                let lesson_id: String = row.try_get("lesson_id").map_err(internal)?;
                let course_id: String = row.try_get("course_id").map_err(internal)?;
                let title: String = row.try_get("title").map_err(internal)?;
                supplier_courses.insert(lesson_id, (course_id, title));
            }
        }

        // 收 (候选序, 供给 lesson_id) 对再排序构造：行序确定化（候选按花名册
        // 序、供给按 lesson_id 升序——SQL 行序不保证），且不碰供给表本身的
        // 消费序（teachers 的迭代序是软闸 tie-break 面，不在本票范围）。
        let mut gap_pairs: Vec<(usize, String)> = Vec::new();
        let mut seen_gap_pairs: HashSet<(String, String)> = HashSet::new();
        for (candidate_index, candidate) in ready.iter().enumerate() {
            for (concept_id, _) in &candidate.assumes {
                // 已会声明概念整条排除：声明按满档并进就绪账（taught_ledger），
                // 再报「建议先学」就是对着已会概念废话。
                if declared_known.contains(concept_id) {
                    continue;
                }
                for supplier in teachers.get(concept_id).into_iter().flatten() {
                    // 自供给（候选教自己假定的概念）不成缺口；已学/已跳过
                    // 的供给不成缺口。
                    if supplier == &candidate.lesson_id
                        || supplier_satisfied.contains(supplier)
                    {
                        continue;
                    }
                    if !seen_gap_pairs.insert((candidate.lesson_id.clone(), supplier.clone())) {
                        continue;
                    }
                    gap_pairs.push((candidate_index, supplier.clone()));
                }
            }
        }
        gap_pairs.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let prerequisite_gaps = gap_pairs
            .into_iter()
            .map(|(candidate_index, supplier_id)| {
                let candidate = ready[candidate_index];
                let (supplier_course_id, supplier_course_title) = supplier_courses
                    .get(&supplier_id)
                    .cloned()
                    .unwrap_or_default();
                Ok(crate::models::GraphPrerequisiteGapView {
                    lesson_id: parse_id(candidate.lesson_id.clone())?,
                    title: candidate.title.clone(),
                    supplier_lesson_id: parse_id(supplier_id.clone())?,
                    supplier_title: titles.get(&supplier_id).cloned().unwrap_or_default(),
                    // 同课程供给不带课程名（前端原位跳转）；跨课程带课程名
                    // （前端只展示、不跳转——openNode 对不在本课的 id no-op）。
                    supplier_course_title: (supplier_course_id != course_id.as_str())
                        .then_some(supplier_course_title),
                })
            })
            .collect::<Result<Vec<_>, AppError>>()?;

        // 供给节点代表 R：该节点名下（该用户）全部复习卡的最小预测回忆率；
        // 无卡/从未推进（stability 0）视为满血。顺带数到期题。
        let settings = self.scheduler_settings().await;
        let now = now_ms();
        let mut card_rows: HashMap<String, Vec<(f64, Option<i64>)>> = HashMap::new();
        {
            let ids: Vec<String> = supplier_ids.iter().cloned().collect();
            let mut query = sqlx::QueryBuilder::new(
                "SELECT l.lesson_id, ri.stability_days, ri.last_reviewed_at, ri.due_at, \
                        ri.archived_at \
                 FROM learning_review_items ri \
                 JOIN learning_enrollments e ON e.enrollment_id = ri.enrollment_id AND e.user_id = ? \
                 JOIN learning_activities a ON a.activity_id = ri.activity_id \
                 JOIN learning_lessons l ON l.lesson_id = a.lesson_id \
                 WHERE l.lesson_id IN (",
            );
            let mut separated = query.separated(", ");
            separated.push_bind(user_id.as_str());
            for lesson_id in &ids {
                separated.push_bind(lesson_id.clone());
            }
            query.push(")");
            let rows = query.build().fetch_all(&self.pool).await.map_err(internal)?;
            for row in rows {
                let lesson_id: String = row.try_get("lesson_id").map_err(internal)?;
                let stability: f64 = row.try_get("stability_days").map_err(internal)?;
                let last_reviewed_at: Option<i64> =
                    row.try_get("last_reviewed_at").map_err(internal)?;

                card_rows.entry(lesson_id).or_default().push((stability, last_reviewed_at));
            }
        }
        let mut supplier_r: HashMap<String, f64> = HashMap::new();
        let mut supplier_due: HashMap<String, i64> = HashMap::new();
        for (lesson_id, cards) in &card_rows {
            let mut worst = 1.0f64;
            for (stability, last_reviewed_at) in cards {
                let elapsed = last_reviewed_at
                    .map(|last| crate::scheduler::days_elapsed_between(last, now, settings.tz_offset_minutes))
                    .unwrap_or(0);
                if let Some(r) = crate::scheduler::predicted_retrievability(*stability, elapsed, &settings) {
                    worst = worst.min(r);
                }
            }
            supplier_r.insert(lesson_id.clone(), worst);
            supplier_due.insert(lesson_id.clone(), 0);
        }
        // 到期题数（未归档、未待修、注册表白名单、供给课程现存且启用、已
        // 到期）。u9 R1 修复：IN 列表只放 lesson ids，user_id 挪进 WHERE 段
        // ——每个占位符与绑定经 push_bind 同生（字面 `?` 与 push_bind 计数
        // 错位正是原缺陷：user_id 被推进 IN 列表后，尾部 `ri.due_at <= ?`
        // 落到无绑定态，SQLite 按 NULL → 恒假 → due_count 恒 0 且无报错）。
        // sf12 单源口径：接可服务卡骨架 + COURSE_ARRANGEMENT_JOIN——软闸
        // due 是「现在有多少可行动的到期卡」读数，与徽章/队列同一活性链；
        // 归档供给课的 due 归 0（前端转早练文案，票面订正节已裁可接受）。
        // R 面不受影响（上面的 card_rows 仍全宽——记忆强度读数不是行动
        // 读数，归档课已掌握的前置照常支撑就绪门）。
        {
            let ids: Vec<String> = supplier_ids.iter().cloned().collect();
            let served_kinds = served_kind_sql_list();
            let mut query = sqlx::QueryBuilder::new("SELECT l.lesson_id, COUNT(*) AS due ");
            query
                .push(SERVED_CARD_FROM)
                .push(" ")
                .push(COURSE_ARRANGEMENT_JOIN)
                .push(" WHERE l.lesson_id IN (");
            let mut separated = query.separated(", ");
            for lesson_id in &ids {
                separated.push_bind(lesson_id.clone());
            }
            query
                .push(") AND e.user_id = ")
                .push_bind(user_id.as_str())
                .push(" AND r.due_at <= ")
                .push_bind(now)
                .push(" AND r.archived_at IS NULL AND r.edit_pending_at IS NULL \
                        AND a.kind IN (")
                .push(&served_kinds)
                .push(") GROUP BY l.lesson_id");
            let rows = query.build().fetch_all(&self.pool).await.map_err(internal)?;
            for row in rows {
                let lesson_id: String = row.try_get("lesson_id").map_err(internal)?;
                let due: i64 = row.try_get("due").map_err(internal)?;
                supplier_due.insert(lesson_id, due);
            }
        }

        // 分桶：候选的最差供给节点决定去留。
        let mut blocked: Vec<crate::models::GraphBlockedView> = Vec::new();
        let mut blocked_ids: HashSet<String> = HashSet::new();
        for candidate in &ready {
            let mut worst: Option<(f64, String)> = None;
            for (concept_id, _) in &candidate.assumes {
                for supplier in teachers.get(concept_id).into_iter().flatten() {
                    let r = supplier_r.get(supplier).copied().unwrap_or(1.0);
                    match &worst {
                        Some((best_r, _)) if *best_r <= r => {}
                        _ => worst = Some((r, supplier.clone())),
                    }
                }
            }
            if let Some((r, supplier_id)) = worst {
                if r < R_GATE {
                    blocked_ids.insert(candidate.lesson_id.clone());
                    blocked.push(crate::models::GraphBlockedView {
                        lesson_id: parse_id(candidate.lesson_id.clone())?,
                        title: candidate.title.clone(),
                        supplier_lesson_id: parse_id(supplier_id.clone())?,
                        supplier_title: titles.get(&supplier_id).cloned().unwrap_or_default(),
                        r,
                        due_count: supplier_due.get(&supplier_id).copied().unwrap_or(0),
                    });
                }
            }
        }
        blocked.sort_by(|a, b| a.r.partial_cmp(&b.r).unwrap_or(std::cmp::Ordering::Equal));
        blocked.truncate(BLOCKED_LIMIT);
        let ready_ids: Vec<LearningLessonId> = ready
            .iter()
            .filter(|candidate| !blocked_ids.contains(&candidate.lesson_id))
            .map(|candidate| parse_id(candidate.lesson_id.clone()))
            .collect::<Result<Vec<_>, _>>()?;
        Ok((ready_ids, blocked, prerequisite_gaps))
    }

    /// 学习记录：批次时间线（倒序），每批带节点行与学习者进度。
    pub async fn graph_history(
        &self,
        course_id: &LearningCourseId,
        user_id: &UserId,
    ) -> Result<crate::models::GraphHistoryView, AppError> {
        let enrollment = self.enrollment_id_for(user_id, course_id).await?;
        let enrollment_value = enrollment.as_ref().map(LearningEnrollmentId::as_str);
        let batches = sqlx::query(
            "SELECT batch_id, seq, status, node_ids_json, note, created_at \
             FROM learning_growth_batches WHERE course_id = ? \
             ORDER BY seq DESC, batch_id",
        )
        .bind(course_id.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        let mut views = Vec::with_capacity(batches.len());
        for batch in &batches {
            let batch_id: String = batch.try_get("batch_id").map_err(internal)?;
            let node_ids_json: String = batch.try_get("node_ids_json").map_err(internal)?;
            let node_ids: Vec<String> =
                serde_json::from_str(&node_ids_json).unwrap_or_default();
            let mut nodes = Vec::with_capacity(node_ids.len());
            for node_id in node_ids {
                let Ok(lesson_id) = parse_id::<LearningLessonId>(node_id.clone()) else {
                    continue;
                };
                let row = sqlx::query(
                    "SELECT l.title, l.estimated_minutes, COALESCE(p.status, 'not_started') AS status, \
                            p.completed_at \
                     FROM learning_lessons l \
                     LEFT JOIN learning_lesson_progress p \
                       ON p.lesson_id = l.lesson_id AND p.enrollment_id = ? \
                     WHERE l.lesson_id = ?",
                )
                .bind(enrollment_value)
                .bind(&node_id)
                .fetch_optional(&self.pool)
                .await
                .map_err(internal)?;
                let Some(row) = row else { continue };
                let status_text: String = row.try_get("status").map_err(internal)?;
                nodes.push(crate::models::GraphNodeHistoryView {
                    lesson_id,
                    title: row.try_get("title").map_err(internal)?,
                    est: row.try_get("estimated_minutes").map_err(internal)?,
                    status: LessonStatus::try_from(status_text.as_str())
                        .map_err(AppError::Internal)?,
                    completed_at: row.try_get("completed_at").map_err(internal)?,
                });
            }
            views.push(crate::models::GraphBatchView {
                batch_id,
                seq: batch.try_get("seq").map_err(internal)?,
                status: batch.try_get("status").map_err(internal)?,
                note: batch.try_get("note").map_err(internal)?,
                created_at: batch.try_get("created_at").map_err(internal)?,
                nodes,
            });
        }
        Ok(crate::models::GraphHistoryView { batches: views })
    }

    /// 概念表：本课程涉及的概念（教/假定 × 档位 × 节点）+ 跨课程来源标注。
    pub async fn graph_concepts(
        &self,
        course_id: &LearningCourseId,
        user_id: &UserId,
    ) -> Result<Vec<crate::models::GraphConceptRowView>, AppError> {
        // 概念 × 本课程节点（教/假定 + 档位 + 学习者状态 + 投影名 ref_name）。
        // 已会声明概念（m2）无节点引用——单列锚行反查入表（declared 行）。
        let ref_rows = sqlx::query(
            "SELECT reg.concept_id, reg.canonical, reg.aliases_json, reg.doc_version, reg.definition, \
             reg.source AS reg_source, \
             lc.role, lc.tier, lc.ref_name, l.lesson_id, l.title, \
                     COALESCE(p.status, 'not_started') AS status              FROM learning_lesson_concepts lc              JOIN learning_lessons l ON l.lesson_id = lc.lesson_id              JOIN learning_modules m ON m.module_id = l.module_id              JOIN learning_concept_registry reg ON reg.concept_id = lc.concept_id              LEFT JOIN learning_enrollments e ON e.course_id = m.course_id AND e.user_id = ?              LEFT JOIN learning_lesson_progress p                ON p.lesson_id = l.lesson_id AND p.enrollment_id = e.enrollment_id              WHERE m.course_id = ?              ORDER BY reg.canonical, l.position, l.lesson_id",
        )
        .bind(user_id.as_str())
        .bind(course_id.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        // 本课声明锚反查（concept_id → 声明次数）。
        let mut declared_counts: HashMap<String, u32> = HashMap::new();
        for (doors_json, blocks_json, concept_ids_json) in
            self.declared_anchor_rows_for_course(course_id).await?
        {
            let (_, _, concepts) =
                Self::parse_anchor_row(&doors_json, &blocks_json, &concept_ids_json)?;
            for concept_id in concepts {
                *declared_counts.entry(concept_id).or_insert(0) += 1;
            }
        }
        if ref_rows.is_empty() && declared_counts.is_empty() {
            return Ok(Vec::new());
        }
        // 跨课程来源：还有哪些别的课程在教这些概念（带 course_id——c7 形状
        // 升级，前端可点跳课程；teaches 口径与去重语义不变）。
        let mut other_courses: HashMap<String, Vec<crate::models::ConceptCourseTitleView>> =
            HashMap::new();
        for row in &sqlx::query(
            "SELECT lc.concept_id, c.course_id, c.title FROM learning_lesson_concepts lc              JOIN learning_lessons l ON l.lesson_id = lc.lesson_id              JOIN learning_modules m ON m.module_id = l.module_id              JOIN learning_courses c ON c.course_id = m.course_id AND c.deleted_at IS NULL              WHERE lc.role = 'teaches' AND m.course_id <> ?              ORDER BY c.title, c.course_id",
        )
        .bind(course_id.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?
        {
            let concept_id: String = row.try_get("concept_id").map_err(internal)?;
            let other_course_id: String = row.try_get("course_id").map_err(internal)?;
            let title: String = row.try_get("title").map_err(internal)?;
            let courses = other_courses.entry(concept_id).or_default();
            if !courses.iter().any(|course| course.course_id == other_course_id) {
                courses.push(crate::models::ConceptCourseTitleView {
                    course_id: other_course_id,
                    title,
                });
            }
        }

        // 按概念聚合（查询已按 canonical 排序，顺序稳定）。
        let mut rows: Vec<crate::models::GraphConceptRowView> = Vec::new();
        let mut index_by_concept: HashMap<String, usize> = HashMap::new();
        for row in &ref_rows {
            let concept_id: String = row.try_get("concept_id").map_err(internal)?;
            let index = match index_by_concept.get(&concept_id) {
                Some(index) => *index,
                None => {
                    let index = rows.len();
                    rows.push(crate::models::GraphConceptRowView {
                        concept_id: concept_id.clone(),
                        canonical: row.try_get("canonical").map_err(internal)?,
                        // 别名带定义与出处（j04 结构化记录；老形状双读）。
                        aliases: {
                            let doc_version: i64 =
                                row.try_get("doc_version").map_err(internal)?;
                            if doc_version
                                == crate::learning_graph::alias_records::ALIAS_DOC_VERSION
                            {
                                let aliases_json: String =
                                    row.try_get("aliases_json").map_err(internal)?;
                                crate::learning_graph::alias_records::parse_alias_records(
                                    &aliases_json,
                                )
                            } else {
                                tracing::warn!(
                                    concept_id,
                                    doc_version,
                                    "alias doc version unsupported; treating the alias pool as empty"
                                );
                                Vec::new()
                            }
                            .into_iter()
                            .filter(|record| {
                                record.status
                                    == crate::learning_graph::alias_records::ALIAS_ACTIVE
                            })
                            .map(|record| crate::models::GraphConceptAliasView {
                                name: record.name,
                                definition: record.definition,
                                attestation: record.attestation,
                            })
                            .collect()
                        },
                        definition: row.try_get("definition").map_err(internal)?,
                        refs: Vec::new(),
                        other_courses: other_courses.get(&concept_id).cloned().unwrap_or_default(),
                        // 铸造出处（t8 簿记；basis-declaration = 已会声明徽标）。
                        source: row
                            .try_get::<Option<String>, _>("reg_source")
                            .map_err(internal)?,
                        declared: declared_counts.contains_key(&concept_id),
                    });
                    index_by_concept.insert(concept_id.clone(), index);
                    index
                }
            };
            let status_text: String = row.try_get("status").map_err(internal)?;
            rows[index].refs.push(crate::models::GraphConceptRefView {
                lesson_id: parse_id(row.try_get::<String, _>("lesson_id").map_err(internal)?)?,
                title: row.try_get("title").map_err(internal)?,
                role: row.try_get("role").map_err(internal)?,
                tier: row.try_get("tier").map_err(internal)?,
                // 投影名（j04）：节点引用该概念时使用的名字；老行为空。
                ref_name: row
                    .try_get::<Option<String>, _>("ref_name")
                    .map_err(internal)?
                    .filter(|name| !name.trim().is_empty()),
                status: LessonStatus::try_from(status_text.as_str()).map_err(AppError::Internal)?,
            });
        }
        // 已会声明概念（m2）：无节点引用也入表（概念表的本课位置）；
        // 已在 ref 行里的只翻 declared 旗标。
        let declared_only: Vec<(String, u32)> = declared_counts
            .iter()
            .filter(|(concept_id, _)| !index_by_concept.contains_key(concept_id.as_str()))
            .map(|(concept_id, count)| (concept_id.clone(), *count))
            .collect();
        if !declared_only.is_empty() {
            let mut placeholders = sqlx::QueryBuilder::new(
                "SELECT concept_id, canonical, definition, source FROM learning_concept_registry \
                 WHERE deprecated = 0 AND concept_id IN (",
            );
            let mut separated = placeholders.separated(", ");
            for (concept_id, _) in &declared_only {
                separated.push_bind(concept_id.clone());
            }
            placeholders.push(")");
            let declared_rows = placeholders
                .build()
                .fetch_all(&self.pool)
                .await
                .map_err(internal)?;
            let mut declared_view: Vec<crate::models::GraphConceptRowView> = Vec::new();
            for row in &declared_rows {
                let concept_id: String = row.try_get("concept_id").map_err(internal)?;
                if !declared_counts.contains_key(&concept_id) {
                    continue;
                };
                declared_view.push(crate::models::GraphConceptRowView {
                    concept_id: concept_id.clone(),
                    canonical: row.try_get("canonical").map_err(internal)?,
                    aliases: Vec::new(),
                    definition: row.try_get("definition").map_err(internal)?,
                    refs: Vec::new(),
                    other_courses: other_courses
                        .get(&concept_id)
                        .cloned()
                        .unwrap_or_default(),
                    source: row.try_get("source").map_err(internal)?,
                    declared: true,
                });
            }
            declared_view.sort_by(|left, right| left.canonical.cmp(&right.canonical));
            rows.extend(declared_view);
        }
        Ok(rows)
    }

    /// 单概念详情（c7）：条目 + 读时推导关系 + 按课程分组的跨课程使用 +
    /// 声明使用。未知 id = 404；deprecated 照常返回（存档阅读面，关系索引
    /// 只扫非废弃集——已废弃概念的互指/提及面随之留空，如实）。
    pub async fn concept_detail(
        &self,
        user_id: &UserId,
        concept_id: &str,
    ) -> Result<crate::models::ConceptDetailView, AppError> {
        let row = sqlx::query(
            "SELECT concept_id, canonical, aliases_json, doc_version, definition, source, \
             deprecated, created_at, updated_at \
             FROM learning_concept_registry WHERE concept_id = ?",
        )
        .bind(concept_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?;
        let Some(row) = row else {
            return Err(AppError::NotFound(format!("concept {concept_id}")));
        };
        let canonical: String = row.try_get("canonical").map_err(internal)?;
        let definition: String = row.try_get("definition").map_err(internal)?;
        let aliases_json: String = row.try_get("aliases_json").map_err(internal)?;
        let doc_version: i64 = row.try_get("doc_version").map_err(internal)?;

        // 关系：非废弃全量做一次读时推导（零 LLM 零写库，CONTEXT：登记表
        // 不存关系）。互指 partner 不重复计入单向提及（展示契约：互指优先）。
        let index_rows = sqlx::query(
            "SELECT concept_id, canonical, definition FROM learning_concept_registry \
             WHERE deprecated = 0 ORDER BY canonical, concept_id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        let mut entries: Vec<(String, String, String)> = Vec::with_capacity(index_rows.len());
        for index_row in &index_rows {
            entries.push((
                index_row.try_get("concept_id").map_err(internal)?,
                index_row.try_get("canonical").map_err(internal)?,
                index_row.try_get("definition").map_err(internal)?,
            ));
        }
        let relations = concept_relation_index(&entries);
        let empty = ConceptRelations::default();
        let entry = relations.get(concept_id).unwrap_or(&empty);
        let name_by_id: HashMap<&str, &str> = entries
            .iter()
            .map(|(id, name, _)| (id.as_str(), name.as_str()))
            .collect();
        let mut mention_ids = entry.mentions.clone();
        mention_ids.retain(|id| !entry.mutual.contains(id));
        let mut mentioned_by_ids = entry.mentioned_by.clone();
        mentioned_by_ids.retain(|id| !entry.mutual.contains(id));
        let links = |ids: &std::collections::BTreeSet<String>| -> Vec<crate::models::ConceptLinkView> {
            ids.iter()
                .map(|id| crate::models::ConceptLinkView {
                    concept_id: id.clone(),
                    canonical: name_by_id
                        .get(id.as_str())
                        .map(|name| (*name).to_owned())
                        .unwrap_or_default(),
                })
                .collect()
        };

        // 使用面：teaches + assumes 全量（概念表 Tab 只显示本课；详情页给
        // 跨课程全貌），按课程分组（查询按课程排序，顺序稳定），带学习者
        // 进度状态（无注册 = not_started）。
        let usage_rows = sqlx::query(
            "SELECT m.course_id, c.title AS course_title, lc.role, lc.tier, lc.ref_name, \
             l.lesson_id, l.title AS lesson_title, \
             COALESCE(p.status, 'not_started') AS status \
             FROM learning_lesson_concepts lc \
             JOIN learning_lessons l ON l.lesson_id = lc.lesson_id \
             JOIN learning_modules m ON m.module_id = l.module_id \
             JOIN learning_courses c ON c.course_id = m.course_id AND c.deleted_at IS NULL \
             LEFT JOIN learning_enrollments e ON e.course_id = m.course_id AND e.user_id = ? \
             LEFT JOIN learning_lesson_progress p \
               ON p.lesson_id = l.lesson_id AND p.enrollment_id = e.enrollment_id \
             WHERE lc.concept_id = ? \
             ORDER BY c.title, c.course_id, m.position, l.position, l.lesson_id",
        )
        .bind(user_id.as_str())
        .bind(concept_id)
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        let mut usages: Vec<crate::models::ConceptCourseRefsView> = Vec::new();
        for usage_row in &usage_rows {
            let usage_course_id: String = usage_row.try_get("course_id").map_err(internal)?;
            let course_title: String = usage_row.try_get("course_title").map_err(internal)?;
            let status_text: String = usage_row.try_get("status").map_err(internal)?;
            let reference = crate::models::GraphConceptRefView {
                lesson_id: parse_id(
                    usage_row
                        .try_get::<String, _>("lesson_id")
                        .map_err(internal)?,
                )?,
                title: usage_row.try_get("lesson_title").map_err(internal)?,
                role: usage_row.try_get("role").map_err(internal)?,
                tier: usage_row.try_get("tier").map_err(internal)?,
                ref_name: usage_row
                    .try_get::<Option<String>, _>("ref_name")
                    .map_err(internal)?
                    .filter(|name| !name.trim().is_empty()),
                status: LessonStatus::try_from(status_text.as_str())
                    .map_err(AppError::Internal)?,
            };
            match usages.last_mut() {
                Some(group) if group.course_id == usage_course_id => group.refs.push(reference),
                _ => usages.push(crate::models::ConceptCourseRefsView {
                    course_id: usage_course_id,
                    course_title,
                    refs: vec![reference],
                }),
            }
        }

        // 声明使用：锚行 concept_ids_json 反查（未删课程；一课多次声明去重）。
        let mut declared_in: Vec<crate::models::ConceptDeclaredInView> = Vec::new();
        for anchor_row in &sqlx::query(
            "SELECT d.course_id, d.concept_ids_json, c.title FROM learning_basis_declarations d \
             JOIN learning_courses c ON c.course_id = d.course_id AND c.deleted_at IS NULL \
             ORDER BY c.title, d.course_id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?
        {
            let anchor_course_id: String = anchor_row.try_get("course_id").map_err(internal)?;
            let concept_ids_json: String = anchor_row.try_get("concept_ids_json").map_err(internal)?;
            let Ok(ids) = serde_json::from_str::<Vec<String>>(&concept_ids_json) else {
                continue;
            };
            if ids.iter().any(|id| id == concept_id)
                && !declared_in.iter().any(|declared| declared.course_id == anchor_course_id)
            {
                declared_in.push(crate::models::ConceptDeclaredInView {
                    course_id: anchor_course_id,
                    course_title: anchor_row.try_get("title").map_err(internal)?,
                });
            }
        }

        Ok(crate::models::ConceptDetailView {
            concept_id: concept_id.to_owned(),
            canonical,
            definition,
            aliases: Self::alias_views(&aliases_json, doc_version),
            source: row.try_get("source").map_err(internal)?,
            deprecated: row.try_get::<i64, _>("deprecated").map_err(internal)? != 0,
            created_at: row.try_get("created_at").map_err(internal)?,
            updated_at: row.try_get("updated_at").map_err(internal)?,
            self_reference: entry.self_reference,
            mutual: links(&entry.mutual),
            mentions: links(&mention_ids),
            mentioned_by: links(&mentioned_by_ids),
            usages,
            declared_in,
        })
    }

    /// 全局概念总览（c7）：登记表非废弃全量（检索同界上限，命中即 warn 截
    /// 断）+ 跨课使用计数 + 声明课程计数 + 审计旗标（自指/互指，读时推导）。
    pub async fn concepts_overview(
        &self,
    ) -> Result<Vec<crate::models::ConceptOverviewRowView>, AppError> {
        let registry_rows = sqlx::query(
            "SELECT concept_id, canonical, aliases_json, doc_version, definition \
             FROM learning_concept_registry WHERE deprecated = 0 \
             ORDER BY canonical, concept_id LIMIT ?",
        )
        .bind(SEARCH_REGISTRY_LIMIT)
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        if registry_rows.len() as i64 >= SEARCH_REGISTRY_LIMIT {
            tracing::warn!(
                limit = SEARCH_REGISTRY_LIMIT,
                "concept overview read hit the registry cap; rows may be truncated"
            );
        }
        // 跨课使用计数（teaches + assumes 都算在用；未删课程去重）。
        let mut usage_counts: HashMap<String, (u32, u32)> = HashMap::new();
        for count_row in &sqlx::query(
            "SELECT lc.concept_id, COUNT(DISTINCT m.course_id) AS course_count, COUNT(*) AS ref_count \
             FROM learning_lesson_concepts lc \
             JOIN learning_lessons l ON l.lesson_id = lc.lesson_id \
             JOIN learning_modules m ON m.module_id = l.module_id \
             JOIN learning_courses c ON c.course_id = m.course_id AND c.deleted_at IS NULL \
             GROUP BY lc.concept_id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?
        {
            let concept_id: String = count_row.try_get("concept_id").map_err(internal)?;
            let course_count: i64 = count_row.try_get("course_count").map_err(internal)?;
            let ref_count: i64 = count_row.try_get("ref_count").map_err(internal)?;
            usage_counts.insert(concept_id, (course_count as u32, ref_count as u32));
        }
        // 声明课程计数（锚行 concept_ids_json 反查；未删课程）。
        let mut declared_courses: HashMap<String, std::collections::BTreeSet<String>> =
            HashMap::new();
        for (course_id_str, concept_ids_json) in sqlx::query_as::<_, (String, String)>(
            "SELECT d.course_id, d.concept_ids_json FROM learning_basis_declarations d \
             JOIN learning_courses c ON c.course_id = d.course_id AND c.deleted_at IS NULL",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?
        {
            let Ok(ids) = serde_json::from_str::<Vec<String>>(&concept_ids_json) else {
                continue;
            };
            for id in ids {
                declared_courses.entry(id).or_default().insert(course_id_str.clone());
            }
        }
        // 审计旗标：一次全局关系推导（自指/互指；缺口片段依赖课程词表，留
        // 在课程内审计端点）。
        let mut entries: Vec<(String, String, String)> = Vec::with_capacity(registry_rows.len());
        let mut rows = Vec::with_capacity(registry_rows.len());
        for registry_row in &registry_rows {
            let concept_id: String = registry_row.try_get("concept_id").map_err(internal)?;
            let canonical: String = registry_row.try_get("canonical").map_err(internal)?;
            let definition: String = registry_row.try_get("definition").map_err(internal)?;
            let aliases_json: String = registry_row.try_get("aliases_json").map_err(internal)?;
            let doc_version: i64 = registry_row.try_get("doc_version").map_err(internal)?;
            let (course_count, ref_count) = usage_counts
                .get(&concept_id)
                .copied()
                .unwrap_or((0, 0));
            let declared_course_count = declared_courses
                .get(&concept_id)
                .map(|set| set.len() as u32)
                .unwrap_or(0);
            // ac2 Q1 双保险（ADR-0017 2026-12-03 修正案）：概念总览只暴露有活
            // 引用（未删课含归档课的节点或已会声明）的活跃概念，零引用幽灵行
            // 不进入总览与互指关系计算。
            if course_count == 0 && declared_course_count == 0 {
                continue;
            }
            entries.push((concept_id.clone(), canonical.clone(), definition.clone()));
            rows.push(crate::models::ConceptOverviewRowView {
                alias_count: Self::alias_views(&aliases_json, doc_version).len() as u32,
                course_count,
                ref_count,
                declared_course_count,
                concept_id,
                canonical,
                definition,
                self_reference: false,
                mutual_count: 0,
            });
        }
        let relations = concept_relation_index(&entries);
        for row in &mut rows {
            if let Some(entry) = relations.get(row.concept_id.as_str()) {
                row.self_reference = entry.self_reference;
                row.mutual_count = entry.mutual.len() as u32;
            }
        }
        Ok(rows)
    }

    /// `aliases_json` → 活跃别名视图（行级代际不符降级空池 + warn；与
    /// graph_concepts 行装配同口径，抽出供详情/总览复用）。
    fn alias_views(
        aliases_json: &str,
        doc_version: i64,
    ) -> Vec<crate::models::GraphConceptAliasView> {
        if doc_version != crate::learning_graph::alias_records::ALIAS_DOC_VERSION {
            tracing::warn!(
                doc_version,
                "alias doc version unsupported; treating the alias pool as empty"
            );
            return Vec::new();
        }
        crate::learning_graph::alias_records::parse_alias_records(aliases_json)
            .into_iter()
            .filter(|record| record.status == crate::learning_graph::alias_records::ALIAS_ACTIVE)
            .map(|record| crate::models::GraphConceptAliasView {
                name: record.name,
                definition: record.definition,
                attestation: record.attestation,
            })
            .collect()
    }

    /// 定义审计（m9 只读，零 LLM 零写入）：登记表全量 × 用语表三层
    /// （登记表活跃名 ∪ 仓库 base ∪ 课程增词/豁免）→ 缺口片段/自指/互指环。
    /// 「读侧先看见」——审计是缺口标记不是拦截门；概念表 Tab 的行级标记
    /// 以 concept_id join 本报告。课程层损坏 = fail loud（旁键坏了不能
    /// 悄悄放行）。
    pub async fn concept_audit(
        &self,
        course_id: &LearningCourseId,
    ) -> Result<crate::models::ConceptAuditReport, AppError> {
        // 概念表入口同款守卫：现存、未软删、未归档的学习图课程（课程层
        // 豁免/增词挂在本课 structure_json 的 lexicon 旁键上）。
        self.require_live_graph_course(course_id).await?;
        let snapshot: Option<String> = sqlx::query_scalar(
            "SELECT structure_json FROM learning_courses WHERE course_id = ?",
        )
        .bind(course_id.as_str())
        .fetch_one(&self.pool)
        .await
        .map_err(internal)?;
        let course_lexicon =
            crate::learning_graph::lexicon::course_lexicon_from_snapshot(snapshot.as_deref())
                .map_err(AppError::Internal)?;
        let base = crate::learning_graph::lexicon::parse_base().map_err(AppError::Internal)?;

        let rows = sqlx::query(
            "SELECT concept_id, canonical, aliases_json, doc_version, definition \
             FROM learning_concept_registry \
             WHERE deprecated = 0 ORDER BY canonical, concept_id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;

        // 已知面 = 登记表活跃名（正名 + 活跃别名，退役名不掩码）∪ base
        // ∪ 课程增词。译名（英文）永不匹配 CJK 片段，进已知面无害；
        // 中文名必须进（掩码面）。
        let mut known = crate::learning_graph::lexicon::grounded_words(&base, &course_lexicon);
        let mut entries: Vec<(String, String, String)> = Vec::with_capacity(rows.len());
        for row in &rows {
            let concept_id: String = row.try_get("concept_id").map_err(internal)?;
            let canonical: String = row.try_get("canonical").map_err(internal)?;
            known.push(canonical.clone());
            let doc_version: i64 = row.try_get("doc_version").map_err(internal)?;
            if doc_version != crate::learning_graph::alias_records::ALIAS_DOC_VERSION {
                tracing::warn!(
                    concept_id,
                    doc_version,
                    "alias doc version unsupported; treating the alias pool as empty"
                );
                continue;
            }
            let aliases_json: String = row.try_get("aliases_json").map_err(internal)?;
            for record in
                crate::learning_graph::alias_records::parse_alias_records(&aliases_json)
            {
                if record.status == crate::learning_graph::alias_records::ALIAS_ACTIVE
                    && !record.name.is_empty()
                {
                    known.push(record.name);
                }
            }
            let definition: String = row.try_get("definition").map_err(internal)?;
            entries.push((concept_id, canonical, definition));
        }

        // 自指与互指控 (正名, 定义) 对做纯图/字符串检查（跨域零失败）。
        let pairs: Vec<(String, String)> = entries
            .iter()
            .map(|(_, name, definition)| (name.clone(), definition.clone()))
            .collect();
        let self_ref_names = crate::learning_graph::definition_audit::self_references(&pairs);
        let cycles = crate::learning_graph::definition_audit::mutual_cycles(&pairs);
        let id_of: HashMap<String, String> = entries
            .iter()
            .map(|(concept_id, name, _)| (name.clone(), concept_id.clone()))
            .collect();
        let self_refs = self_ref_names
            .iter()
            .filter_map(|name| {
                id_of.get(name).map(|concept_id| crate::models::ConceptAuditSelfRef {
                    concept_id: concept_id.clone(),
                    name: name.clone(),
                })
            })
            .collect();
        let mutual_cycles = cycles
            .iter()
            .filter_map(|(a, b)| {
                Some(crate::models::ConceptAuditCycle {
                    a_concept_id: id_of.get(a)?.clone(),
                    a_name: a.clone(),
                    b_concept_id: id_of.get(b)?.clone(),
                    b_name: b.clone(),
                })
            })
            .collect();

        // 缺口片段：最长优先掩码 → 课程豁免过滤（含豁免词的片段视而不见）；
        // 零片段的概念不占行，有缺口的按片段数降序（learnhub 同款读数形）。
        let mut flagged = Vec::new();
        for (concept_id, canonical, definition) in &entries {
            let fragments = crate::learning_graph::lexicon::apply_ignores(
                &crate::learning_graph::definition_audit::grounding_runs(definition, &known),
                &course_lexicon,
            );
            if !fragments.is_empty() {
                flagged.push(crate::models::ConceptAuditEntry {
                    concept_id: concept_id.clone(),
                    canonical: canonical.clone(),
                    definition: definition.clone(),
                    fragments,
                });
            }
        }
        flagged.sort_by_key(|entry| std::cmp::Reverse(entry.fragments.len()));
        Ok(crate::models::ConceptAuditReport {
            concept_count: entries.len() as u32,
            flagged,
            self_refs,
            mutual_cycles,
        })
    }

    // ── Status/cancel（generation_tasks 注册表薄封装，端点不变）────────────

    /// 登记一个长任务（三轮 t2 统一注册表；m7 起异步过闸）：同键并发拒绝
    /// （Conflict，排队态同样拒绝），守卫 drop 未收尾按 failed 留痕；token
    /// 供任务体接取消检查点。排队期取消 = Err（取消冲突文案，body 零执行）。
    pub(crate) async fn begin_generation_task(
        &self,
        kind: &'static str,
        course_key: &str,
        node_id: Option<&str>,
        topic: &str,
    ) -> Result<crate::service::GenerationTaskGuard, AppError> {
        self.generation_tasks
            .begin(kind, course_key, node_id, topic)
            .await
    }

    /// 长任务快照（`GET /api/learning/generation-tasks`）。
    pub fn generation_task_snapshot(&self) -> Vec<crate::service::GenerationTaskView> {
        self.generation_tasks.snapshot()
    }

    /// 任务资源闸读数（m7，smoke 对照卡数据源）。
    pub fn generation_gate_readout(&self) -> crate::models::LearningTaskGateReadout {
        self.generation_tasks.gate_readout()
    }

    /// 统一取消（按任务键）：取消胜出 = cancelled 终态；任务已终态（竞速
    /// 落败）= 如实返回其终态；键不存在 = 404。
    pub fn cancel_generation_task(&self, key: &str) -> Result<String, AppError> {
        match self.generation_tasks.cancel(key)? {
            Some(state) => Ok(state.to_owned()),
            None => self
                .generation_tasks
                .snapshot()
                .into_iter()
                .find(|task| task.key == key)
                .map(|task| task.state)
                .ok_or_else(|| AppError::NotFound(format!("generation task {key}"))),
        }
    }

    /// 置位取消：全部可取消的在跑任务（legacy 全局取消端点的转发面）。
    /// 返回置位时是否存在可取消的在跑任务。
    pub fn cancel_generation(&self) -> bool {
        self.generation_tasks.cancel_running() > 0
    }

    /// 大纲流的取消旗标视图（agent 循环经 CancellableProvider 轮询）：
    /// 最新在跑 outline 任务的 token；无在跑 = 未触发的空令牌。
    pub fn generation_cancel_flag(&self) -> tokio_util::sync::CancellationToken {
        self.generation_tasks.running_token(crate::service::KIND_OUTLINE)
    }

    pub fn generation_cancel_requested(&self) -> bool {
        self.generation_cancel_flag().is_cancelled()
    }

    /// 本课生长读数（b1 收窄）：只有**本课的 KIND_GROWTH 在跑**才算。
    /// 修复前对任务快照做全局 `any(RUNNING)`——任何课程的任何任务在跑
    /// 都点亮所有课程的 graph 视图（跨课程串扰 + kind 混计，tickets/b1）。
    fn growth_running(&self, course_id: &LearningCourseId) -> bool {
        self.generation_tasks
            .snapshot()
            .iter()
            .any(|task| {
                task.state == crate::service::STATE_RUNNING
                    && task.course_id == course_id.as_str()
                    && task.kind == crate::service::KIND_GROWTH
            })
    }

    /// 生长任务的注册：主题取课程标题前缀，便于前端指示条展示。
    async fn begin_growth_task(
        &self,
        course_id: &LearningCourseId,
    ) -> Result<crate::service::GenerationTaskGuard, AppError> {
        let title: Option<String> = sqlx::query_scalar(
            "SELECT title FROM learning_courses WHERE course_id = ?",
        )
        .bind(course_id.as_str())
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();
        self.begin_generation_task(
            crate::service::KIND_GROWTH,
            course_id.as_str(),
            None,
            &format!(
                "学习图生长 · {title}",
                title = title.unwrap_or_else(|| course_id.as_str().to_owned())
            ),
        )
        .await
    }

    fn emit_graph_event(&self, course_id: &LearningCourseId, event: &str, mut fields: Value) {
        if let Some(object) = fields.as_object_mut() {
            object.insert("course_id".into(), serde_json::json!(course_id.as_str()));
            object.insert("kind".into(), serde_json::json!("learning_graph"));
            object.insert("event".into(), serde_json::json!(event));
        }
        self.emit_course_event(fields);
    }

    // ── Small helpers ──────────────────────────────────────────────────────

    async fn course_kind(&self, course_id: &LearningCourseId) -> Option<CourseKind> {
        let kind: Option<String> = sqlx::query_scalar(
            "SELECT course_kind FROM learning_courses WHERE course_id = ?",
        )
        .bind(course_id.as_str())
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten();
        kind.and_then(|kind| CourseKind::try_from(kind.as_str()).ok())
    }

    fn course_completer(&self) -> Result<Arc<dyn LearningCompleter>, AppError> {
        self.course_completer
            .read()
            .map_err(|_| AppError::Internal("learning course completer lock poisoned".into()))?
            .clone()
            .ok_or_else(|| {
                crate::conflict::conflict(
                    "learning graph growth is not configured",
                    crate::conflict::CAPABILITY_NOT_CONFIGURED,
                )
            })
    }

    /// 登记表全名集合（canonical ∪ 别名，小写、未退役）。
    /// 登记表活跃条目（j04 复用通道的装配面）：canonical + 定义 + 活跃别名
    /// 登记表活跃条目全量投影（`deprecated = 0` 且存在未删课程活跃引用，
    /// ac2 / ADR-0017 2026-12-03 修正案 §4 读侧双保险；别名池退役不占）。
    /// pub(super) 供服务侧投影测试（m11：deprecated 排除是扩邻匹配域的前置机械保证）。
    ///
    /// **无界**：渲染/扩邻需要全集，语义不动。检索工具有自己的有界取行
    /// （[`Self::registry_entries_bounded`]）。
    pub(super) async fn registry_entries(
        &self,
    ) -> Result<Vec<crate::learning_graph::defnear::RegistryEntry>, AppError> {
        let rows: Vec<(String, String, String, String, i64)> = sqlx::query_as(concat!(
            "SELECT reg.concept_id, reg.canonical, reg.definition, reg.aliases_json, reg.doc_version \
             FROM learning_concept_registry reg WHERE reg.deprecated = 0 AND ",
            live_concept_ref_sql!(),
        ))
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        Ok(rows
            .into_iter()
            .map(Self::decode_registry_entry)
            .collect())
    }

    /// 检索专用的有界取行（y03 评审 + ac2 读侧活跃引用双保险）：
    /// `ORDER BY reg.canonical LIMIT ?`，上限 [`SEARCH_REGISTRY_LIMIT`]。
    /// 命中上限即截断（`warn!` 留痕），读侧不报错——工具的 top-5 输出本就只需
    /// 要有界候选；detail 走 concept_id 精确查，不受本上限影响。
    pub(super) async fn registry_entries_bounded(
        &self,
        limit: i64,
    ) -> Result<Vec<crate::learning_graph::defnear::RegistryEntry>, AppError> {
        let limit = limit.clamp(1, SEARCH_REGISTRY_LIMIT);
        let rows: Vec<(String, String, String, String, i64)> = sqlx::query_as(concat!(
            "SELECT reg.concept_id, reg.canonical, reg.definition, reg.aliases_json, reg.doc_version \
             FROM learning_concept_registry reg WHERE reg.deprecated = 0 AND ",
            live_concept_ref_sql!(),
            " ORDER BY reg.canonical LIMIT ?",
        ))
        .bind(limit)
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        if rows.len() as i64 >= limit {
            tracing::warn!(
                limit,
                "concept registry search read hit the row cap; candidate set may be truncated"
            );
        }
        Ok(rows
            .into_iter()
            .map(Self::decode_registry_entry)
            .collect())
    }

    /// 按 concept_id 精确取一行（deprecated = 0；detail 模式专用，不受检索
    /// 上限影响）。
    async fn registry_entry_by_id(
        &self,
        concept_id: &str,
    ) -> Result<Option<crate::learning_graph::defnear::RegistryEntry>, AppError> {
        let row: Option<(String, String, String, String, i64)> = sqlx::query_as(
            "SELECT concept_id, canonical, definition, aliases_json, doc_version \
             FROM learning_concept_registry WHERE deprecated = 0 AND concept_id = ?",
        )
        .bind(concept_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?;
        Ok(row.map(Self::decode_registry_entry))
    }

    /// 登记表行 → 活跃条目（别名池按行级 `doc_version` 解码；未知代际降级
    /// 为空池 + warn——render_registry_excerpt / 检索同口径）。
    fn decode_registry_entry(
        (concept_id, canonical, definition, aliases_json, doc_version): (
            String,
            String,
            String,
            String,
            i64,
        ),
    ) -> crate::learning_graph::defnear::RegistryEntry {
        let records = if doc_version == crate::learning_graph::alias_records::ALIAS_DOC_VERSION {
            crate::learning_graph::alias_records::parse_alias_records(&aliases_json)
        } else {
            tracing::warn!(
                concept_id,
                doc_version,
                "alias doc version unsupported; treating the alias pool as empty"
            );
            Vec::new()
        };
        crate::learning_graph::defnear::RegistryEntry {
            concept_id,
            canonical,
            definition,
            active_aliases: records
                .into_iter()
                .filter(|record| {
                    record.status == crate::learning_graph::alias_records::ALIAS_ACTIVE
                })
                .map(|record| record.name)
                .collect(),
        }
    }

    /// 花名册：每节点一行的紧凑文本（状态 | 标题 | teaches | assumes）。
    async fn render_roster(
        &self,
        course_id: &LearningCourseId,
        user_id: &UserId,
        stalled: &[String],
    ) -> Result<String, AppError> {
        let candidates = self.ready_candidates(course_id, Some(user_id)).await?;
        let concepts: HashMap<String, Vec<(String, String, String)>> = sqlx::query_as(
            "SELECT lc.lesson_id, reg.canonical, lc.tier, lc.role \
             FROM learning_lesson_concepts lc \
             JOIN learning_lessons l ON l.lesson_id = lc.lesson_id \
             JOIN learning_modules m ON m.module_id = l.module_id \
             JOIN learning_concept_registry reg ON reg.concept_id = lc.concept_id \
             WHERE m.course_id = ?",
        )
        .bind(course_id.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?
        .into_iter()
        .fold(HashMap::new(), |mut map, (lesson_id, canonical, tier, role)| {
            map.entry(lesson_id).or_insert_with(Vec::new).push((canonical, tier, role));
            map
        });
        let stalled: HashSet<&str> = stalled.iter().map(String::as_str).collect();
        let mut lines = Vec::with_capacity(candidates.len());
        for candidate in &candidates {
            let status = if candidate.satisfied {
                "已满足".to_owned()
            } else if stalled.contains(candidate.lesson_id.as_str()) {
                "⚑ 未开始（近期答错集中）".to_owned()
            } else {
                "未开始".to_owned()
            };
            let mut parts: Vec<String> = Vec::new();
            if let Some(concepts) = concepts.get(candidate.lesson_id.as_str()) {
                for (canonical, tier, role) in concepts {
                    // 档位词表用英文（t7：教练面单源词表——花名册是模型
                    // 照抄档位的主要源头）。
                    let tier = crate::learning_graph::ConceptTier::try_from_str(tier)
                        .map(|tier| tier.as_str())
                        .unwrap_or("?");
                    parts.push(format!("{role}:{canonical}@{tier}"));
                }
            }
            lines.push(format!(
                "{status} | {title} | {concepts}",
                status = status,
                title = candidate.title,
                concepts = parts.join(" "),
            ));
        }
        Ok(lines.join("\n"))
    }

    /// 已教概念账文本（canonical@最高档）。
    /// 知识供给全宽含归档课（支撑其它课程，ADR-0017 修正案）；零过滤依赖
    /// purge 不变量——删除路径必清 lesson_concepts（软删 g3/硬删 t2），孤儿
    /// 边不存在则账面只含未删课程。
    pub(super) async fn render_taught_summary(&self) -> Result<String, AppError> {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT reg.canonical, lc.tier FROM learning_lesson_concepts lc \
             JOIN learning_concept_registry reg ON reg.concept_id = lc.concept_id \
             WHERE lc.role = 'teaches' GROUP BY reg.canonical",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        let mut items: Vec<(String, crate::learning_graph::ConceptTier)> = rows
            .into_iter()
            .filter_map(|(canonical, tier)| {
                crate::learning_graph::ConceptTier::try_from_str(&tier)
                    .map(|tier| (canonical, tier))
            })
            .collect();
        items.sort();
        let mut text = items
            .into_iter()
            // 档位词表用英文（t7：已教账是模型照抄中文档位的根因源头）。
            .map(|(canonical, tier)| format!("{canonical}@{}", tier.as_str()))
            .collect::<Vec<_>>()
            .join("、");
        // 已会声明并网（m2）：声明概念进教练已教账面（同源已知集）——无档
        // 位，单列一段钉「视为已掌握，不要再为其安排教学」。join 键直接用
        // `je.value`（json_each 的元素标量本身就是文本）——此前误写成单参
        // `json_extract(je.value)`（缺路径参数，SQLite 静默返回 NULL），
        // join 永远空match：声明的概念从未进过教练/评审提示面（2026-11-16
        // 真机病历：声明 5 项覆盖 45 概念，生长照教 赋值语句/变量声明 等
        // 9 个已声明概念）。
        let declared_canonicals: Vec<String> = sqlx::query(
            "SELECT DISTINCT reg.canonical FROM learning_basis_declarations d, \
             json_each(d.concept_ids_json) je \
             JOIN learning_concept_registry reg ON reg.concept_id = je.value \
             JOIN learning_courses c ON c.course_id = d.course_id AND c.deleted_at IS NULL \
             WHERE reg.deprecated = 0 ORDER BY reg.canonical",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?
        .into_iter()
        .filter_map(|row| {
            row.try_get::<String, _>("canonical")
                .map_err(internal)
                .ok()
        })
        .collect();
        if !declared_canonicals.is_empty() {
            if !text.is_empty() {
                text.push('、');
            }
            text.push_str(&format!(
                "{}（尾部无 @ 档位者为学习者已会声明：视为已掌握，等同已知，不要再为其安排教学）",
                declared_canonicals.join("、")
            ));
        }
        Ok(text)
    }

    /// 登记表切片（canonical（别名）一行一个，截断到上限；含 ac2 活跃引用双保险）。
    pub(super) async fn render_registry_excerpt(&self) -> Result<String, AppError> {
        let rows: Vec<(String, String, i64)> = sqlx::query_as(concat!(
            "SELECT reg.canonical, reg.aliases_json, reg.doc_version \
             FROM learning_concept_registry reg WHERE reg.deprecated = 0 AND ",
            live_concept_ref_sql!(),
            " ORDER BY reg.canonical LIMIT ?",
        ))
        .bind(REGISTRY_EXCERPT_LIMIT as i64)
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        // 登记表切片 + 概念别名池（二轮 g3 池可见；j04 别名记录带定义）：
        // 单名概念只列正名；多名概念列「正名=别名1/别名2」，别名带投影定义
        // （j07 R3 投影词表的数据源），超长截断。
        let mut lines = Vec::new();
        let mut pool_lines = Vec::new();
        for (canonical, aliases_json, doc_version) in rows {
            if doc_version != crate::learning_graph::alias_records::ALIAS_DOC_VERSION {
                tracing::warn!(
                    canonical,
                    doc_version,
                    "alias doc version unsupported; treating the alias pool as empty"
                );
                continue;
            }
            let records = crate::learning_graph::alias_records::parse_alias_records(&aliases_json);
            let active: Vec<&crate::learning_graph::alias_records::AliasRecord> = records
                .iter()
                .filter(|record| record.status == crate::learning_graph::alias_records::ALIAS_ACTIVE)
                .collect();
            lines.push(canonical.clone());
            if !active.is_empty() {
                let pool: Vec<String> = active
                    .iter()
                    .map(|record| match &record.definition {
                        Some(definition) if !definition.trim().is_empty() => {
                            format!("{}（{}）", record.name, definition.trim())
                        }
                        _ => record.name.clone(),
                    })
                    .collect();
                pool_lines.push(format!(
                    "{}={}",
                    canonical,
                    truncate_text(&pool.join("/"), 120)
                ));
            }
        }
        let mut text = lines.join("\n");
        if !pool_lines.is_empty() {
            text.push_str("\n\n【概念别名池（正名=别名；多名概念才列）】\n");
            text.push_str(&pool_lines.join("\n"));
        }
        Ok(text)
    }

    /// 概念登记表只读检索（y03，内容面 `search_concepts` 工具的服务单源）：
    /// 四通道 exact / alias / nearname / fulltext（近名机械单源在
    /// [`crate::learning_graph::defnear`]），按 concept_id 去重取最高等级、
    /// 截 top-5；零命中返回 `not_found: true` 不抛错。`detail` 按 concept_id
    /// 取全定义 + 全部活跃别名（不受 top-5 限制），查无 = 404、缺 id = 400。
    ///
    /// **只读**：本方法只发 SELECT，登记表（及其 mtime 语义的 `updated_at`）
    /// 零写侧——自查赋权不是新门，也不是写入口。
    pub async fn search_concepts(
        &self,
        query: &str,
        mode: ConceptSearchMode,
        concept_id: Option<&str>,
    ) -> Result<ConceptSearchResults, AppError> {
        let query = query.trim();
        if query.is_empty() {
            return Err(AppError::BadRequest(
                "search_concepts: query must not be empty".into(),
            ));
        }
        match mode {
            ConceptSearchMode::Search => {
                let registry = self.registry_entries_bounded(SEARCH_REGISTRY_LIMIT).await?;
                Ok(concept_search::search_hits(&registry, query))
            }
            ConceptSearchMode::Detail => {
                let concept_id = concept_id
                    .map(str::trim)
                    .filter(|concept_id| !concept_id.is_empty())
                    .ok_or_else(|| {
                        AppError::BadRequest(
                            "search_concepts: detail mode requires concept_id".into(),
                        )
                    })?;
                // detail 按 concept_id 精确取行（deprecated=0、别名池按行级
                // doc_version 解码）——不受 search 取行上限影响。
                let entry = self
                    .registry_entry_by_id(concept_id)
                    .await?
                    .ok_or_else(|| {
                        AppError::NotFound(format!(
                            "concept {concept_id} is absent from the registry"
                        ))
                    })?;
                Ok(ConceptSearchResults {
                    hits: vec![concept_search::detail_hit(&entry)],
                    not_found: false,
                })
            }
        }
    }

    // ── 已会声明（Declared Known，m2 / ADR-0032 移植）───────────────────────
    //
    // 勾选即已会：系统按声明铸概念（走既有铸名纪律），只铸概念不落节点
    // ——不排课、不计 XP、不建任何学习行为。已知集 = 已教 ∪ 已会声明
    // （`taught_ledger` / 生长语义门 coverage / 教练已教账三面同源并网）。
    // 撤销 = 删锚行；概念留池，「声明可撤、概念不灭」。

    /// 声明锚行（course_id 维度；声明是本课事实）。pub(super)：已知概念
    /// （Known Names，n3）的声明半边经它读锚（service/lesson.rs 消费）。
    pub(super) async fn declared_anchor_rows_for_course(
        &self,
        course_id: &LearningCourseId,
    ) -> Result<Vec<(String, String, String)>, AppError> {
        sqlx::query_as(
            "SELECT doors_json, blocks_json, concept_ids_json FROM learning_basis_declarations \
             WHERE course_id = ? ORDER BY declared_at, id",
        )
        .bind(course_id.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(internal)
    }

    /// 全部**存活课程**的声明锚行（已知集并网取全局口径——与 taught_ledger
    /// 的跨课程存活面一致）。
    async fn declared_anchor_rows_live(&self) -> Result<Vec<(String, String, String)>, AppError> {
        sqlx::query_as(
            "SELECT d.doors_json, d.blocks_json, d.concept_ids_json FROM learning_basis_declarations d \
             JOIN learning_courses c ON c.course_id = d.course_id AND c.deleted_at IS NULL \
             ORDER BY d.declared_at, d.id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(internal)
    }

    /// 解析锚行 JSON 清单（doors, blocks, concept_ids）；坏档如实上抛
    /// （Broken 语义——锚行是本管线的唯一写面，坏档不该被静默吞）。
    fn parse_anchor_row(
        doors_json: &str,
        blocks_json: &str,
        concept_ids_json: &str,
    ) -> Result<(Vec<String>, Vec<String>, Vec<String>), AppError> {
        let parse = |raw: &str, label: &str| -> Result<Vec<String>, AppError> {
            serde_json::from_str::<Vec<String>>(raw)
                .map_err(|error| AppError::Internal(format!("declaration {label} corrupted: {error}")))
        };
        Ok((
            parse(doors_json, "doors")?,
            parse(blocks_json, "blocks")?,
            parse(concept_ids_json, "concepts")?,
        ))
    }

    /// 本课已会声明块 slug 并集（Stage 1c 首批参考面减法；跨多次声明累加）。
    /// 只读 `blocks_json`；坏档走 [`Self::parse_anchor_row`] 如实上抛。
    pub(super) async fn declared_block_slugs(
        &self,
        course_id: &LearningCourseId,
    ) -> Result<std::collections::BTreeSet<String>, AppError> {
        let mut slugs = std::collections::BTreeSet::new();
        for (doors_json, blocks_json, concept_ids_json) in
            self.declared_anchor_rows_for_course(course_id).await?
        {
            let (_, blocks, _) =
                Self::parse_anchor_row(&doors_json, &blocks_json, &concept_ids_json)?;
            for slug in blocks {
                let slug = slug.trim();
                if !slug.is_empty() {
                    slugs.insert(slug.to_owned());
                }
            }
        }
        Ok(slugs)
    }

    /// 全局已声明 concept_id 并集（存活课程；已知集投影的声明面）。
    pub(super) async fn declared_concept_ids(&self) -> Result<Vec<String>, AppError> {
        let mut ids = Vec::new();
        for (doors_json, blocks_json, concept_ids_json) in
            self.declared_anchor_rows_live().await?
        {
            let (_, _, concepts) =
                Self::parse_anchor_row(&doors_json, &blocks_json, &concept_ids_json)?;
            for concept_id in concepts {
                if !ids.contains(&concept_id) {
                    ids.push(concept_id);
                }
            }
        }
        Ok(ids)
    }

    /// 已会声明的取消终态收尾（sf10 R-a/R-d）：finish_cancelled（对取消端点
    /// 先置的 cancelled 终态是无操作——首写即定）+ 取消帧（`phase: cancelled`
    /// 既有形制，不动 x12 互钉）+ 409 取消冲突（前端按 `generation.cancelled`
    /// 原因码分流为中性提示，不弹红色失败）。取消 = 整单零写入：实码是
    /// 1–2 次 LLM + 单事务，不存在「停在已完成概念」。
    fn declare_cancelled_outcome(
        &self,
        task: crate::service::GenerationTaskGuard,
        course_id: &LearningCourseId,
    ) -> AppError {
        task.finish_cancelled();
        self.emit_graph_event(
            course_id,
            "basis_declare_cancelled",
            serde_json::json!({
                "phase": crate::events::phase::CANCELLED,
                "outcome": "cancelled",
            }),
        );
        crate::conflict::cancelled()
    }

    /// 运行一次已会声明（learnhub basis_declaration/facade 同构）：
    /// 勾选校验 → 幂等增量 → AND 命中块 → 一次结构化 LLM 调用 → 既有命名门
    /// → 单事务写锚行。零 learning_nodes / learning_lessons / growth 写入。
    /// 真取消（sf10）：四处检查点（登记后 / 二次 LLM 前 / 事务前 / commit 前）
    /// + 两次 LLM 调用与任务 token `select!` 竞速（CancellationCompleter）。
    /// 取消端点此前就能把本任务置 cancelled（只拒 KIND_LESSON）——收口后
    /// 任务体认 token，假取消不再发生；事务首句另复核课程未墓碑（R-b）。
    pub async fn declare_basis(
        &self,
        user_id: &UserId,
        course_id: &LearningCourseId,
        request: crate::models::DeclareBasisRequest,
    ) -> Result<crate::models::DeclarationResultView, AppError> {
        use crate::learning_graph::basis_declaration as basis;
        // 开关：off = 端点 409 如实拒绝（机制无静默降级）。
        if !basis::basis_declaration_enabled() {
            return Err(AppError::Conflict(format!(
                "已会声明通道已关闭（{}=off）",
                basis::BASIS_DECLARATION_SWITCH_ENV
            )));
        }
        if request.provider_id.is_some() != request.model.is_some() {
            return Err(AppError::BadRequest(
                "provider_id and model must be provided together".into(),
            ));
        }
        // 勾选归一（learnhub 同律：空编号拒绝、BTreeSet 去重保序）。
        let mut checked: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        for door in &request.doors {
            let door = door.trim();
            if door.is_empty() {
                return Err(AppError::BadRequest("门口编号不能为空".into()));
            }
            checked.insert(door.to_owned());
        }
        if checked.is_empty() {
            return Err(AppError::BadRequest(
                "未勾选任何门口：请先在过门自检里勾选已具备的判据".into(),
            ));
        }
        self.require_live_graph_course(course_id).await?;
        // 每课程一把 slot 锁：并发重复声明快速冲突（幂等增量本身兜底，锁防
        // 的是 LLM 双烧）。
        let slot_key = format!("basis-declare-{}", course_id.as_str());
        let _slot = self.acquire_generation_slot(user_id, slot_key)?;
        // 注册表行（d6）：声明是分钟级 LLM 操作，此前是唯一不进注册表的长
        // 任务——前端切页重挂载后无从发现「本课声明在跑」（快照行是唯一服
        // 务端真相；挂载回合同款 begin/drop 自动收尾）。
        let mut task = self
            .begin_generation_task(
                crate::service::KIND_BASIS_DECLARE,
                course_id.as_str(),
                None,
                "已会声明",
            )
            .await?;
        task.set_step("declare", "正在按声明铸概念…");
        let token = task.token();
        // 检查点 1（sf10 R-a，登记后）：排队期取消（等闸窗取消 / 凭证 abandon）
        // 已把终态落账并触发 token——起步前先看，零 LLM 零写。
        if token.is_cancelled() {
            return Err(self.declare_cancelled_outcome(task, course_id));
        }

        // 快照行读（goal + 结构 + 地形 + 课程行声明两列，ADR-0020）。
        let row: (String, Option<String>, Option<String>, Option<String>) = sqlx::query_as(
            "SELECT learning_goal, structure_json, learner_basis, proficiency_statement \
             FROM learning_courses WHERE course_id = ?",
        )
        .bind(course_id.as_str())
        .fetch_one(&self.pool)
        .await
        .map_err(internal)?;
        let goal: String = row.0;
        let row_basis = declaration_column(row.2);
        let row_proficiency = declaration_column(row.3);
        let envelope: Option<serde_json::Value> = row
            .1
            .as_deref()
            .map(serde_json::from_str::<serde_json::Value>)
            .transpose()
            .map_err(internal)?;
        let Some(envelope) = envelope else {
            return Err(AppError::BadRequest(
                "课程还没有结构快照：已会声明是结构生成之后的课后动作".into(),
            ));
        };
        let structure = envelope.get("structure").cloned().unwrap_or(serde_json::Value::Null);
        let terrain = envelope.get("terrain").cloned().unwrap_or(serde_json::Value::Null);
        let structure_view = crate::learning_graph::structure_view::build_structure(&structure);
        let terrain_view = crate::learning_graph::structure_view::build_terrain(
            &terrain,
            &structure_view.blocks,
        );

        // 勾选 ⊆ 课程门口（与过门自检同一门口清单：terrain.doors，缺席回退
        // 结构 domain.prerequisite_doors——较早快照只有后者）。
        let mut course_doors: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        if let Some(terrain_view) = terrain_view.as_ref() {
            for door in &terrain_view.doors {
                course_doors.insert(door.id.clone());
            }
        }
        if course_doors.is_empty() {
            for door in &structure_view.domain.prerequisite_doors {
                course_doors.insert(door.clone());
            }
        }
        let unknown: Vec<String> = checked.difference(&course_doors).cloned().collect();
        if !unknown.is_empty() {
            return Err(AppError::BadRequest(format!(
                "勾选的门口不在课程门口清单（{}）：{}",
                course_doors.into_iter().collect::<Vec<_>>().join("、"),
                unknown.join("、")
            )));
        }

        // 幂等增量：已声明门口剔除；全部已声明 = noop（零 LLM 零写）。
        let mut declared = std::collections::BTreeSet::new();
        for (doors_json, blocks_json, concept_ids_json) in
            self.declared_anchor_rows_for_course(course_id).await?
        {
            let (doors, _, _) = Self::parse_anchor_row(&doors_json, &blocks_json, &concept_ids_json)?;
            declared.extend(doors);
        }
        let pending: Vec<String> = checked.difference(&declared).cloned().collect();
        if pending.is_empty() {
            tracing::info!(
                course = course_id.as_str(),
                doors = ?checked,
                "已会声明幂等空跑：勾选门口全部已声明，零 LLM 零写"
            );
            // 幂等空跑也是正常收尾（d6）：守卫显式 finish，注册表行不留 failed。
            task.finish_done("幂等空跑：勾选门口均已声明，零改动");
            return Ok(crate::models::DeclarationResultView {
                course_id: course_id.clone(),
                doors: Vec::new(),
                blocks: Vec::new(),
                concepts: Vec::new(),
                minted: 0,
                reused: 0,
                noop: true,
                warnings: Vec::new(),
            });
        }

        // 命中块（AND 口径，m1 door_refs 读侧同源）：door_refs 全落勾选集。
        let target_rows = basis::target_rows(&structure_view.blocks, &checked);
        if target_rows.is_empty() {
            // 零命中拒绝带出路（e2，learnhub 同款文案域中立化）：较早生成的课
            // 程无 door_refs 标注时声明走不通，出路 = 学习图逐节点跳过（既有
            // UI 面：节点跳过满足前置、不种复习项）。
            return Err(AppError::BadRequest(
                "勾选的门口没有命中任何带门位标签的知识块：较早生成的课程无 door_refs 标注，请改用逐节点跳过".into(),
            ));
        }
        let block_names: Vec<String> = target_rows.iter().map(|row| row.name.clone()).collect();
        let block_slugs: Vec<String> = target_rows.iter().map(|row| row.slug.clone()).collect();
        tracing::info!(
            course = course_id.as_str(),
            doors = ?pending,
            blocks = block_names.len(),
            "已会声明开始（只铸概念，不落节点——ADR-0032）"
        );

        // 一次结构化 LLM 调用（概念清单；最小可教单元条款住模板）。两次调用
        // 都经取消包（sf10 R-a）：调用前已取消 = 零调用；调用中被取消 = 竞速
        // 丢弃回稿（断 LLM HTTP），错误带取消文案。
        let inner_completer = self.course_completer()?;
        let cancellation =
            crate::service::CancellationCompleter::new(inner_completer.as_ref(), token.clone());
        let completer: &dyn LearningCompleter = &cancellation;
        let model_override = request
            .provider_id
            .as_ref()
            .zip(request.model.as_deref());
        // 声明读课程行（ADR-0020）：程度列空回读快照回执（模型扩写）；基线
        // 声明行取学习者的基础声明原文——地形回执的假定起点（占位文案含
        // 「纯零基础（未声明）」）不再回灌为声明，未声明即整行省略。
        let proficiency = row_proficiency
            .or_else(|| receipt_proficiency_statement(Some(&envelope)))
            .unwrap_or_default();
        let proficiency = proficiency.trim();
        let proficiency_line = if proficiency.is_empty() { "未声明" } else { proficiency };
        let terrain_reference = match terrain_view.as_ref() {
            Some(terrain_view) if !terrain_view.doors.is_empty() => {
                let mut text = String::from(
                    "> 参考：本课门口判据与前置地形（假设已会的基线声明），仅供教学视野，不是判定面。\n",
                );
                if let Some(basis) = row_basis.as_deref().map(str::trim).filter(|text| !text.is_empty()) {
                    text.push_str(&format!("> 基线声明：{basis}\n"));
                }
                for door in &terrain_view.doors {
                    text.push_str(&format!(
                        "- [{}]（{}）{}\n",
                        door.id,
                        if door.kind == "hard" { "硬前置" } else { "可自检" },
                        door.criterion
                    ));
                }
                text
            }
            _ => "（本课无前置地形）".to_owned(),
        };
        let prompt = crate::learning_graph::structure_prompts::assemble(
            &basis::BASIS_DECLARATION,
            &[
                ("goal", goal.as_str()),
                ("proficiency_statement", proficiency_line),
                ("target_blocks", basis::target_lines(&target_rows).as_str()),
                ("terrain", terrain_reference.as_str()),
            ],
        )
        .map_err(|error| AppError::Internal(format!("declaration prompt assembly failed: {error}")))?;
        let raw = match crate::generation::complete_json_coach(
            completer,
            model_override,
            "basis_declare",
            basis::DECLARATION_SYSTEM,
            prompt.text.as_str(),
            crate::generation::STRUCTURE_MAX_TOKENS,
            Some(basis::BASIS_DECLARATION.temperature),
        )
        .await
        {
            Ok(raw) => raw,
            Err(error) => {
                // 竞速落败 = 取消（token 先触发或错误带取消文案）：取消终态收
                // 尾（finish + 取消帧 + 409 取消冲突），整单零写入。
                let cancelled = token.is_cancelled()
                    || error.to_string().contains(crate::service::CANCELLED_MESSAGE);
                if cancelled {
                    return Err(self.declare_cancelled_outcome(task, course_id));
                }
                return Err(error);
            }
        };
        let batch: basis::DeclarationBatch = crate::generation::parse_json_object(&raw)
            .map_err(|error| {
                AppError::Internal(format!("声明产物形态不合契约（缺 concepts 四字段）:{error}"))
            })?;
        if batch.concepts.is_empty() {
            return Err(AppError::Conflict(
                "模型未产出任何概念：已具备块的内容无法入册，后续内容将无基线可挂".into(),
            ));
        }
        let (nominations, mut warnings) = basis::normalize_nominations(batch.concepts);
        if nominations.is_empty() {
            return Err(AppError::Conflict(
                "模型产出的概念清单全为空名/空定义：无法入册".into(),
            ));
        }

        // 既有命名门（不得绕过登记单点）：
        // 1) 定义归一化直定宿主 → 无歧义机械复用（defnear 直定不送裁）；
        // 2) 名字精确占用：仅当定义亦足够兼容（exact_name_auto_reusable）时才机械
        //    复用；低相似（跨学科同名异义风险，ac2 Q6）不得静默绑定，必须送入复用
        //    裁决携带候选原定义语义核；
        // 3) 其余近邻候选非空（含低相似精确同名）→ j04 复用裁决通道（一次评审调用，
        //    缺席 = 新铸）；候选为空 → 干净新铸。
        let registry = self.registry_entries().await?;
        let mut resolutions: Vec<(String, std::result::Result<String, ()>)> = Vec::new();
        let mut ambiguous: Vec<(
            &basis::DeclarationNomination,
            Vec<crate::learning_graph::defnear::NeighborCandidate>,
        )> = Vec::new();
        for nomination in &nominations {
            let nominate = crate::learning_graph::defnear::Nomination {
                name: nomination.name.clone(),
                definition: nomination.definition.clone(),
            };
            // 1) 定义归一化直定宿主。
            if let Some(host) =
                crate::learning_graph::defnear::definition_exact_host(&nominate, &registry)
            {
                resolutions.push((nominate.name.clone(), Ok(host.concept_id.clone())));
                continue;
            }
            // 2) 名字精确占用（活跃名全库查重，大小写折叠 + 定义兼容守卫 ac2 Q6）。
            let exact = registry.iter().find(|entry| {
                std::iter::once(entry.canonical.as_str())
                    .chain(entry.active_aliases.iter().map(String::as_str))
                    .any(|name| {
                        crate::learning_graph::defnear::normalize(name)
                            == crate::learning_graph::defnear::normalize(&nominate.name)
                    })
            });
            if let Some(host) = exact
                && crate::learning_graph::defnear::exact_name_auto_reusable(
                    &nominate.definition,
                    &host.definition,
                )
            {
                resolutions.push((nominate.name.clone(), Ok(host.concept_id.clone())));
                continue;
            }
            // 3) 近邻候选（含低相似精确同名——assemble_neighbors 会把精确占用宿主放首位
            //    并带原定义；剥掉词面补位——那是评审保底可见面，不是复用信号）。
            let strong: Vec<_> = crate::learning_graph::defnear::assemble_neighbors(
                &nominate,
                &registry,
            )
            .into_iter()
            .filter(|candidate| !candidate.reason.starts_with("词面补位"))
            .collect();
            if strong.is_empty() {
                resolutions.push((nominate.name.clone(), Err(())));
            } else {
                ambiguous.push((nomination, strong));
            }
        }
        // j04 复用裁决（歧义多候选走评审 reuse 通道；缺席 = 新铸；裁决宿主
        // 必须在该提名的候选集内——编造即违约，如实失败）。
        if !ambiguous.is_empty() {
            // 检查点 2（sf10 R-a，二次 LLM 前）：纯内存分类循环无 await，
            // 竞速无法覆盖——入口先看 token。
            if token.is_cancelled() {
                return Err(self.declare_cancelled_outcome(task, course_id));
            }
            let mut user = String::from("【待裁决提名】\n");
            for (nomination, candidates) in &ambiguous {
                user.push_str(&format!(
                    "\n- 提名「{}」：{}\n  候选：\n",
                    nomination.name, nomination.definition
                ));
                for candidate in candidates {
                    user.push_str(&candidate.format_line("  - ", "— "));
                    user.push('\n');
                }
            }
            let raw = match crate::generation::complete_json_coach(
                completer,
                model_override,
                "reuse_ruling",
                basis::REUSE_RULING_SYSTEM,
                user.as_str(),
                crate::generation::CONCEPT_REVIEW_MAX_TOKENS,
                Some(0.0),
            )
            .await
            {
                Ok(raw) => raw,
                Err(error) => {
                    let cancelled = token.is_cancelled()
                        || error.to_string().contains(crate::service::CANCELLED_MESSAGE);
                    if cancelled {
                        return Err(self.declare_cancelled_outcome(task, course_id));
                    }
                    return Err(error);
                }
            };
            #[derive(serde::Deserialize)]
            struct Ruling {
                name: String,
                verdict: String,
                #[serde(default)]
                concept_id: String,
            }
            #[derive(serde::Deserialize)]
            struct Rulings {
                #[serde(default)]
                rulings: Vec<Ruling>,
            }
            let parsed: Rulings = crate::generation::parse_json_object(&raw).map_err(|error| {
                AppError::Internal(format!("复用裁决产物形态不合契约:{error}"))
            })?;
            for (nomination, candidates) in &ambiguous {
                let ruling = parsed.rulings.iter().find(|ruling| {
                    ruling.name.trim() == nomination.name.as_str()
                });
                let Some(ruling) = ruling else {
                    // 缺席 = 新铸（j04：缺省新铸——复用必须显式）。
                    resolutions.push((nomination.name.clone(), Err(())));
                    continue;
                };
                if ruling.verdict == "reuse" {
                    let concept_id = ruling.concept_id.trim();
                    if !candidates.iter().any(|candidate| candidate.concept_id == concept_id) {
                        return Err(AppError::Internal(format!(
                            "复用裁决引用了候选之外的 concept_id（{concept_id}）——编造即违约，声明如实失败"
                        )));
                    }
                    resolutions.push((nomination.name.clone(), Ok(concept_id.to_owned())));
                } else {
                    resolutions.push((nomination.name.clone(), Err(())));
                }
            }
        }

        // 单事务落库：铸名/落池 → 锚行。零 learning_nodes / learning_lessons
        // / growth_batches 写入（锚表即铸造出处）。
        let now = now_ms();
        // 检查点 3（sf10 R-a，事务前）：裁决回稿被竞速丢弃时走不到这里；纯
        // 内存的 resolutions 循环无 await，入口先看 token。
        if token.is_cancelled() {
            return Err(self.declare_cancelled_outcome(task, course_id));
        }
        let mut transaction = self.pool.begin().await.map_err(internal)?;
        // R-b（sf10）：事务首句复核课程未墓碑（pg3 四条迟到写守卫未覆盖声明
        // 路径）——分钟级 LLM 窗口里删课/归档，声明不得把概念写回墓碑课。
        // 失败即整事务回滚（零写入），注册表行由守卫兜底收口。
        let liveness: Option<(Option<i64>, i64)> = sqlx::query_as(
            "SELECT deleted_at, enabled FROM learning_courses WHERE course_id = ?",
        )
        .bind(course_id.as_str())
        .fetch_optional(&mut *transaction)
        .await
        .map_err(internal)?;
        match liveness {
            Some((None, enabled)) if enabled != 0 => {}
            Some((None, _)) => {
                return Err(crate::conflict::conflict(
                    "课程已归档，声明不再写回",
                    crate::conflict::COURSE_ARCHIVED,
                ));
            }
            _ => return Err(AppError::NotFound(format!("course {course_id}"))),
        }
        let mut occupied_normalized: HashSet<String> = registry
            .iter()
            .flat_map(|entry| {
                std::iter::once(entry.canonical.as_str())
                    .chain(entry.active_aliases.iter().map(String::as_str))
                    .map(crate::learning_graph::defnear::normalize)
            })
            .collect();
        let context_qualifier = target_rows
            .first()
            .map(|row| row.name.as_str())
            .unwrap_or(goal.as_str());
        let mut concepts: Vec<crate::learning_graph::basis_declaration::DeclaredConceptView> =
            Vec::new();
        let mut minted = 0u32;
        let mut reused = 0u32;
        for nomination in &nominations {
            let resolution = resolutions
                .iter()
                .find(|(name, _)| name == &nomination.name)
                .map(|(_, resolution)| resolution.clone())
                .unwrap_or(Err(()));
            let (concept_id, resolved_name, minted_this) = match resolution {
                Ok(host) => {
                    // 复用即落池（登记单点幂等：宿主已含活跃同名 = Skipped）。
                    let spec = crate::learning_graph::alias_records::AliasSpec::projection(
                        &nomination.name,
                        Some(&nomination.definition),
                        Some(&nomination.source),
                    );
                    crate::learning_graph::alias_records::register_alias_tx(
                        &mut transaction,
                        &host,
                        &spec,
                    )
                    .await?;
                    reused += 1;
                    (host, nomination.name.clone(), false)
                }
                Err(()) => {
                    // ac2 Q6：精确同名跨学科异义经复用裁决判 `mint` 时，改用带语境
                    // 限定的唯一正名独立铸名，保持活跃正名全局唯一且不回退劫持原宿主。
                    let norm_name = crate::learning_graph::defnear::normalize(&nomination.name);
                    let target_name = if occupied_normalized.contains(&norm_name) {
                        let disambiguated = basis::disambiguate_homonym_name(
                            &nomination.name,
                            &nomination.source,
                            context_qualifier,
                            &mut occupied_normalized,
                        );
                        warnings.push(format!(
                            "概念「{}」与登记表跨学科同名，已按限定正名「{}」独立铸名",
                            nomination.name, disambiguated
                        ));
                        disambiguated
                    } else {
                        occupied_normalized.insert(norm_name);
                        nomination.name.trim().to_owned()
                    };
                    // 事务内幂等重查防并发（与生长落库同律）：并发铸名撞池
                    // = 复用既有概念（警告留痕）。
                    let key = target_name.trim().to_lowercase();
                    let existing: Option<String> = sqlx::query_scalar(
                        "SELECT concept_id FROM learning_concept_registry \
                         WHERE (lower(canonical) = ? \
                         OR EXISTS (SELECT 1 FROM json_each(aliases_json) je \
                                    WHERE lower(COALESCE(json_extract(je.value, '$.name'), je.value)) = ? \
                                      AND COALESCE(json_extract(je.value, '$.status'), 'active') = 'active')) \
                           AND deprecated = 0",
                    )
                    .bind(&key)
                    .bind(&key)
                    .fetch_optional(&mut *transaction)
                    .await
                    .map_err(internal)?;
                    match existing {
                        Some(concept_id) => {
                            warnings.push(format!(
                                "概念「{}」在铸名落库时撞登记表现有名，已改为复用",
                                target_name
                            ));
                            let spec =
                                crate::learning_graph::alias_records::AliasSpec::projection(
                                    &target_name,
                                    Some(&nomination.definition),
                                    Some(&nomination.source),
                                );
                            crate::learning_graph::alias_records::register_alias_tx(
                                &mut transaction,
                                &concept_id,
                                &spec,
                            )
                            .await?;
                            reused += 1;
                            (concept_id, target_name, false)
                        }
                        None => {
                            let concept_id = LearningConceptId::new().into_string();
                            sqlx::query(
                                "INSERT INTO learning_concept_registry \
                                 (concept_id, canonical, aliases_json, definition, source, created_at, updated_at) \
                                 VALUES (?, ?, '[]', ?, ?, ?, ?)",
                            )
                            .bind(&concept_id)
                            .bind(target_name.trim())
                            .bind(nomination.definition.trim())
                            // 来源标记（m2 定案：恒 'basis-declaration'——
                            // 概念行来源徽标与「来自哪次声明」反查的锚点）。
                            .bind(crate::learning_graph::basis_declaration::DECLARATION_SOURCE)
                            .bind(now)
                            .bind(now)
                            .execute(&mut *transaction)
                            .await
                            .map_err(internal)?;
                            minted += 1;
                            (concept_id, target_name, true)
                        }
                    }
                }
            };
            if !concepts
                .iter()
                .any(|declared| declared.concept_id == concept_id)
            {
                concepts.push(
                    crate::learning_graph::basis_declaration::DeclaredConceptView {
                        concept_id,
                        name: resolved_name,
                        minted: minted_this,
                    },
                );
            }
        }
        let concept_ids: Vec<String> = concepts
            .iter()
            .map(|declared| declared.concept_id.clone())
            .collect();
        let doors_json = serde_json::to_string(&pending).map_err(internal)?;
        let blocks_json = serde_json::to_string(&block_slugs).map_err(internal)?;
        let concept_ids_json = serde_json::to_string(&concept_ids).map_err(internal)?;
        sqlx::query(
            "INSERT INTO learning_basis_declarations \
             (course_id, doors_json, blocks_json, concept_ids_json, declared_at, note) \
             VALUES (?, ?, ?, ?, ?, '')",
        )
        .bind(course_id.as_str())
        .bind(&doors_json)
        .bind(&blocks_json)
        .bind(&concept_ids_json)
        .bind(now)
        .execute(&mut *transaction)
        .await
        .map_err(internal)?;
        // 检查点 4（sf10 R-a，commit 前）：落库循环的每个 INSERT 都是 await，
        // 取消可能落在事务窗内——commit 前最后一看，Err 即整事务回滚（零写入）。
        // 若取消落在 commit 之后的毫秒竞态：注册表记 cancelled 而声明已落库，
        // 读数为准（票面缺省裁决，前端重拉后如实显示已声明态）。
        if token.is_cancelled() {
            return Err(self.declare_cancelled_outcome(task, course_id));
        }
        transaction.commit().await.map_err(internal)?;

        tracing::info!(
            course = course_id.as_str(),
            doors = ?pending,
            blocks = block_names.len(),
            minted,
            reused,
            "已会声明收尾：已具备块内容已铸为概念并写锚行（零学习节点）"
        );
        // WS 复用既有 course-generation 流（零新事件面）：概念表订阅方据此重拉。
        self.emit_graph_event(
            course_id,
            "basis_declared",
            serde_json::json!({
                "phase": crate::events::phase::BASIS_DECLARED,
                "text": "已会声明完成：已按声明铸出概念（不生成节点、不排课、不计 XP）",
                "doors": pending,
                "blocks": block_slugs,
            }),
        );
        // 注册表收尾（d6）：显式 done（守卫 drop 的兜底语义是 failed）。
        task.finish_done(format!(
            "已会声明完成：铸出/复用概念 {} 个（零节点、零排课、零 XP）",
            minted + reused
        ));
        Ok(crate::models::DeclarationResultView {
            course_id: course_id.clone(),
            doors: pending,
            blocks: block_names,
            concepts,
            minted,
            reused,
            noop: false,
            warnings,
        })
    }

    /// 已会声明读数（GET basis）：累计已声明 doors/blocks/concepts + Broken
    /// 如实降级计数（锚行里解析不了的概念 id）。开关 off 时照常可读、如实
    /// 标注 enabled = false。
    pub async fn basis_view(
        &self,
        course_id: &LearningCourseId,
    ) -> Result<crate::models::BasisView, AppError> {
        let exists: Option<String> = sqlx::query_scalar(
            "SELECT course_id FROM learning_courses WHERE course_id = ? AND deleted_at IS NULL",
        )
        .bind(course_id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?;
        if exists.is_none() {
            return Err(AppError::NotFound(format!("course {course_id}")));
        }
        let mut doors: Vec<String> = Vec::new();
        let mut blocks: Vec<String> = Vec::new();
        let mut declaration_counts: std::collections::BTreeMap<String, u32> =
            std::collections::BTreeMap::new();
        let mut declarations = 0u32;
        for (doors_json, blocks_json, concept_ids_json) in
            self.declared_anchor_rows_for_course(course_id).await?
        {
            let (row_doors, row_blocks, row_concepts) =
                Self::parse_anchor_row(&doors_json, &blocks_json, &concept_ids_json)?;
            declarations += 1;
            for door in row_doors {
                if !doors.contains(&door) {
                    doors.push(door);
                }
            }
            for block in row_blocks {
                if !blocks.contains(&block) {
                    blocks.push(block);
                }
            }
            for concept_id in row_concepts {
                *declaration_counts.entry(concept_id).or_insert(0) += 1;
            }
        }
        // 概念回显 + Broken 降级（解析不了的概念 id 不炸、只披露）。
        let mut concepts = Vec::new();
        let mut unresolved = Vec::new();
        for (concept_id, count) in &declaration_counts {
            let canonical: Option<(String, Option<String>)> = sqlx::query_as(
                "SELECT canonical, source FROM learning_concept_registry WHERE concept_id = ?",
            )
            .bind(concept_id)
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
            match canonical {
                Some((canonical, source)) => concepts.push(crate::models::BasisConceptView {
                    concept_id: concept_id.clone(),
                    canonical,
                    source,
                    declaration_count: *count,
                }),
                None => unresolved.push(concept_id.clone()),
            }
        }
        concepts.sort_by(|left, right| left.canonical.cmp(&right.canonical));
        Ok(crate::models::BasisView {
            course_id: course_id.clone(),
            doors,
            blocks,
            concepts,
            unresolved_concept_ids: unresolved,
            declarations,
            enabled: crate::learning_graph::basis_declaration::basis_declaration_enabled(),
        })
    }

    /// 撤销本课全部已会声明（删锚行）：单事务删锚行并自动退役已无任何未删课
    /// （含归档课）引用的孤儿概念（`deprecated = 1`，表行与来源标记保留供历史
    /// 审计，不再参与新课复用）；仍被其他未删课引用的概念留在活跃池。返回删除
    /// 的声明数。
    pub async fn revoke_basis(
        &self,
        user_id: &UserId,
        course_id: &LearningCourseId,
    ) -> Result<u32, AppError> {
        use crate::learning_graph::basis_declaration as basis;
        // 开关：通道整体关闭时撤销同样 409（机制无静默降级）。
        if !basis::basis_declaration_enabled() {
            return Err(AppError::Conflict(format!(
                "已会声明通道已关闭（{}=off）",
                basis::BASIS_DECLARATION_SWITCH_ENV
            )));
        }
        self.require_live_graph_course(course_id).await?;
        let slot_key = format!("basis-declare-{}", course_id.as_str());
        let _slot = self.acquire_generation_slot(user_id, slot_key)?;
        let now = now_ms();
        let mut transaction = self.pool.begin().await.map_err(internal)?;
        let result = sqlx::query("DELETE FROM learning_basis_declarations WHERE course_id = ?")
            .bind(course_id.as_str())
            .execute(&mut *transaction)
            .await
            .map_err(internal)?;
        let revoked = result.rows_affected() as u32;
        let retired = if revoked > 0 {
            retire_orphaned_concepts_tx(&mut transaction, now).await?
        } else {
            0
        };
        transaction.commit().await.map_err(internal)?;
        if revoked > 0 {
            tracing::info!(
                course = course_id.as_str(),
                revoked,
                retired,
                "已会声明撤销：锚行已删，无活引用概念自动退役（表行与来源标记保留）"
            );
            self.emit_graph_event(
                course_id,
                "basis_revoked",
                serde_json::json!({
                    "phase": crate::events::phase::BASIS_REVOKED,
                    "text": "已会声明已撤销：本课已知投影收缩，无活引用概念已退出活跃命名池",
                    "revoked": revoked,
                }),
            );
        }
        Ok(revoked)
    }
}

/// 孤儿概念自动退役单源（ac2 Q1，ADR-0017 2026-12-03 修正案）：在删课
/// （`delete_course` / `delete_courses_by_title`）与撤声明（`revoke_basis`）
/// 事务尾执行。将全库已无任何未删课程（含归档课，`deleted_at IS NULL`）的
/// `learning_lesson_concepts` 或 `learning_basis_declarations` 引用的活跃概念
/// 置为 `deprecated = 1`；保留历史表行（零 DELETE），供审计/日志按 `concept_id`
/// 反查。与迁移 `072_learning_concept_orphan_retire_backfill.sql` 同一语义口径。
pub(super) async fn retire_orphaned_concepts_tx(
    transaction: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    now: i64,
) -> Result<u64, AppError> {
    let result = sqlx::query(
        "UPDATE learning_concept_registry \
         SET deprecated = 1, updated_at = ? \
         WHERE deprecated = 0 \
           AND NOT EXISTS ( \
               SELECT 1 \
               FROM learning_lesson_concepts lc \
               JOIN learning_lessons l ON l.lesson_id = lc.lesson_id \
               JOIN learning_modules m ON m.module_id = l.module_id \
               JOIN learning_courses c ON c.course_id = m.course_id \
               WHERE lc.concept_id = learning_concept_registry.concept_id \
                 AND c.deleted_at IS NULL \
           ) \
           AND NOT EXISTS ( \
               SELECT 1 \
               FROM learning_basis_declarations d, json_each(d.concept_ids_json) je \
               JOIN learning_courses c ON c.course_id = d.course_id \
               WHERE je.value = learning_concept_registry.concept_id \
                 AND c.deleted_at IS NULL \
           )",
    )
    .bind(now)
    .execute(&mut **transaction)
    .await
    .map_err(internal)?;
    Ok(result.rows_affected())
}

/// 系统动作账本输入（y04）：trigger 决定是否记操作者——只有手动动作记
/// `actor_user_id`；timer/settlement/auto_refill 一列为 NULL。
fn ledger_action(
    course_id: &LearningCourseId,
    kind: SystemActionKind,
    trigger: SystemActionTrigger,
    result: SystemActionResult,
    user_id: &UserId,
) -> NewSystemAction {
    let action = NewSystemAction::new(course_id.clone(), kind, trigger, result);
    if trigger.records_actor() {
        action.actor(user_id)
    } else {
        action
    }
}

/// 展示截断（池行超长保护）。`pub(crate)`：m3 概念缺口行
/// （`learning_graph::concept_gaps`）沿用同一截断口径，经 `service::mod` 再导出。
pub(crate) fn truncate_text(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let truncated: String = text.chars().take(max_chars).collect();
    format!("{truncated}…")
}

/// 可选声明输入的归一：去空白、空串视为未提供、限长（结构产物标量的上游）。
fn optional_statement(raw: Option<&str>, label: &str) -> Result<Option<String>, AppError> {
    let Some(text) = raw.map(str::trim).filter(|text| !text.is_empty()) else {
        return Ok(None);
    };
    if text.chars().count() > 500 {
        return Err(AppError::BadRequest(format!("{label} is too long")));
    }
    Ok(Some(text.to_owned()))
}

/// 课程行声明列的统一读法（ADR-0020）：trim 后空白折叠成 `None`（= 未声
/// 明）。声明列带「在场即非空白」CHECK，此处折叠只防旧库形状，不改语义。
fn declaration_column(value: Option<String>) -> Option<String> {
    value
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// 快照回执里的程度声明（`structure.proficiency_statement`）：非空字符串才
/// 视为在场。ADR-0020 后它是**只读兜底面**——程度列空（存量背填落空 / 写
/// 回失败）时回读模型扩写保住程度面；声明的单一真相源是课程行列。
fn receipt_proficiency_statement(envelope: Option<&serde_json::Value>) -> Option<String> {
    envelope
        .and_then(|envelope| envelope.get("structure"))
        .and_then(|structure| structure.get("proficiency_statement"))
        .and_then(|value| value.as_str())
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

/// 地形门口的教练上下文渲染（课程内读侧重算）：每门一行
/// `- [G1]（硬前置）判据`，判据即地形产物原文。
fn render_terrain_doors(terrain: &serde_json::Value) -> String {
    let Some(doors) = terrain.get("doors").and_then(|doors| doors.as_array()) else {
        return String::new();
    };
    doors
        .iter()
        .filter_map(|door| {
            let id = door.get("id")?.as_str()?.trim();
            let criterion = door.get("criterion")?.as_str()?.trim();
            if id.is_empty() || criterion.is_empty() {
                return None;
            }
            let kind = match door.get("kind").and_then(|kind| kind.as_str()) {
                Some("self_check") => "可自检",
                _ => "硬前置",
            };
            Some(format!("- [{id}]（{kind}）{criterion}"))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// 生长进行中的批行（生长开始时落库的 pending 行；seq 已在落库时分配）。
pub(crate) struct PendingBatch {
    pub batch_id: String,
}

/// 一批生长落库的结果快照（WS 终态帧的数据源）：idle = 空手批（就绪已满
/// 或无可长方向，不落档案）。attempts_used = 预算轮消耗数（o1 accept 读数
/// ——通过行与 reject WARN 对称，不再要 DB 才知道第几轮过的）。
pub(crate) struct GrowthApplied {
    pub batch_id: String,
    pub node_count: usize,
    pub note: String,
    pub ready_count: usize,
    pub idle: bool,
    pub attempts_used: usize,
}

/// 单概念的关系集（c7；concept_id 集，展示层 join 登记表补 canonical 名）。
#[derive(Default)]
struct ConceptRelations {
    self_reference: bool,
    mutual: std::collections::BTreeSet<String>,
    mentions: std::collections::BTreeSet<String>,
    mentioned_by: std::collections::BTreeSet<String>,
}

/// 登记表 (concept_id, canonical, definition) 集合 → 全局关系索引（纯函数，
/// 零 LLM 零写库）。自指/互指控 `definition_audit` 的 canonical 名子串原语
/// （与课程内审计同口径）；单向提及 = A 的定义包含 B 的正名（A≠B）——audit
/// 不产出的非对称一半，互指的两半在这里也各记一笔（调用侧把互指 partner 从
/// 单向集里剔除）。名字名单与审计共用「宁滥勿缺」取向：短词过匹配是已接受
/// 的展示口径，不做第二套截断。
fn concept_relation_index(
    entries: &[(String, String, String)],
) -> HashMap<String, ConceptRelations> {
    let mut index: HashMap<String, ConceptRelations> = entries
        .iter()
        .map(|(id, _, _)| (id.clone(), ConceptRelations::default()))
        .collect();
    let pairs: Vec<(String, String)> = entries
        .iter()
        .map(|(_, name, definition)| (name.clone(), definition.clone()))
        .collect();
    for name in crate::learning_graph::definition_audit::self_references(&pairs) {
        if let Some((id, _, _)) = entries.iter().find(|(_, candidate, _)| *candidate == name) {
            if let Some(relations) = index.get_mut(id) {
                relations.self_reference = true;
            }
        }
    }
    let name_to_id: HashMap<&str, &str> = entries
        .iter()
        .map(|(id, name, _)| (name.as_str(), id.as_str()))
        .collect();
    for (a, b) in crate::learning_graph::definition_audit::mutual_cycles(&pairs) {
        let (Some(a_id), Some(b_id)) = (name_to_id.get(a.as_str()), name_to_id.get(b.as_str()))
        else {
            continue;
        };
        if let Some(relations) = index.get_mut(*a_id) {
            relations.mutual.insert((*b_id).to_owned());
        }
        if let Some(relations) = index.get_mut(*b_id) {
            relations.mutual.insert((*a_id).to_owned());
        }
    }
    for (a_id, a_name, a_definition) in entries {
        if a_name.is_empty() {
            continue;
        }
        for (b_id, b_name, _) in entries {
            if a_id == b_id || b_name.is_empty() {
                continue;
            }
            if a_definition.contains(b_name.as_str()) {
                if let Some(relations) = index.get_mut(a_id) {
                    relations.mentions.insert(b_id.clone());
                }
                if let Some(relations) = index.get_mut(b_id) {
                    relations.mentioned_by.insert(a_id.clone());
                }
            }
        }
    }
    index
}

/// 提名候选集装配（j04 复用通道的机械面，自 `gate_batch` 抽成纯函数以便
/// 红绿样直测）：每条 mints canonical 与 new_aliases 提名各装配一份；定义
/// 归一化直定宿主在此定案（不送裁决）。
///
/// 空白名 = push 静默早退（重名早退是既有行为）——此时装配集里没有对应
/// 计划，按门级错误点名（`ng.aliases.empty_name`），不做 expect 炸整批
/// （图模块生产代码零 panic 红线；上游 parse 已 trim+拒空，这是绕过面的
/// 兜底，m1 同款）。new_aliases 无近邻 = 门级打回（`ng.aliases.no_neighbor`：
/// 登记表空或机械面找不到任何候选）。
pub(crate) fn assemble_nominations(
    batch: &crate::learning_graph::ProposedBatch,
    registry_entries: &[crate::learning_graph::defnear::RegistryEntry],
) -> (
    Vec<crate::learning_graph::NominationPlan>,
    Vec<crate::learning_graph::GateError>,
) {
    let mut nominations: Vec<crate::learning_graph::NominationPlan> = Vec::new();
    let mut errors: Vec<crate::learning_graph::GateError> = Vec::new();
    let mut push_nomination = |nominations: &mut Vec<crate::learning_graph::NominationPlan>,
                               name: &str,
                               definition: &str| {
        let name = name.trim();
        if name.is_empty() || nominations.iter().any(|plan| plan.name == name) {
            return;
        }
        let nomination = crate::learning_graph::defnear::Nomination {
            name: name.to_owned(),
            definition: definition.to_owned(),
        };
        let direct_host = crate::learning_graph::defnear::definition_exact_host(
            &nomination,
            registry_entries,
        )
        .map(|entry| entry.concept_id.clone());
        let candidates =
            crate::learning_graph::defnear::assemble_neighbors(&nomination, registry_entries);
        nominations.push(crate::learning_graph::NominationPlan {
            name: name.to_owned(),
            direct_host,
            candidates,
            evidence: Vec::new(),
        });
    };
    for mint in &batch.mints {
        push_nomination(&mut nominations, &mint.canonical, &mint.definition);
    }
    for nomination in &batch.new_aliases {
        push_nomination(&mut nominations, &nomination.name, &nomination.definition);
        // 空白名 = push 静默早退，装配集里没有对应计划——门级点名而非
        // expect（零 panic 红线）。
        let Some(plan) = nominations
            .iter()
            .find(|plan| plan.name == nomination.name.trim())
        else {
            errors.push(crate::learning_graph::GateError {
                kind: "ng.aliases.empty_name",
                message: format!(
                    "别名提名「{}」名字为空白，装配被跳过——别名字段全必填\
                     （parse 红线 ng.aliases.required 的绕过面兜底）",
                    nomination.name.trim()
                ),
            });
            continue;
        };
        // 无近邻 = 门级打回（登记表空或机械面找不到任何候选）。
        if plan.candidates.is_empty() {
            errors.push(crate::learning_graph::GateError {
                kind: "ng.aliases.no_neighbor",
                message: format!(
                    "别名提名「{}」在登记表找不到任何近邻候选（登记表为空或无近邻）——\
                     别名提名必须指向既有概念；这是新概念就改走 mints 铸名",
                    nomination.name.trim()
                ),
            });
        }
    }
    (nominations, errors)
}

/// 提名候选集装配的红绿样（s3 票面验收）：绿面 = 正常提名/重名去重路径
/// 行为不变；红面 = 绕过 parse 直灌空白名 → 不 panic 且门级错误点名
/// （修复前此路径 `expect("just pushed")` 必炸）。
#[cfg(test)]
mod nomination_assembly_tests {
    use super::assemble_nominations;
    use crate::learning_graph::defnear::RegistryEntry;
    use crate::learning_graph::{ConceptMint, ConceptNewAlias, ProposedBatch};

    fn registry(concept: &str, aliases: &[&str]) -> RegistryEntry {
        RegistryEntry {
            concept_id: format!("cpt-{concept}"),
            canonical: concept.to_owned(),
            definition: format!("{concept} 的定义"),
            active_aliases: aliases.iter().map(|alias| (*alias).to_owned()).collect(),
        }
    }

    fn alias(name: &str) -> ConceptNewAlias {
        ConceptNewAlias {
            name: name.to_owned(),
            definition: "别名的定义".to_owned(),
            source: "test".to_owned(),
        }
    }

    fn mint(canonical: &str) -> ConceptMint {
        ConceptMint {
            canonical: canonical.to_owned(),
            aliases: Vec::new(),
            definition: format!("{canonical} 的定义"),
            source: None,
        }
    }

    #[test]
    fn normal_alias_assembles_with_neighbors_and_no_errors() {
        let batch = ProposedBatch {
            mints: vec![mint("闭包")],
            new_aliases: vec![alias("FP")],
            ..Default::default()
        };
        let entries = vec![registry("函数式编程", &["FP"])];
        let (plans, errors) = assemble_nominations(&batch, &entries);
        assert_eq!(plans.iter().map(|plan| plan.name.as_str()).collect::<Vec<_>>(), ["闭包", "FP"]);
        // FP 精确占用登记表活跃别名 → 候选非空，无门级错误。
        assert!(plans[1].direct_host.as_deref() == Some("cpt-函数式编程") || !plans[1].candidates.is_empty());
        assert!(errors.is_empty(), "正常提名不得产生门级错误: {errors:?}");
    }

    #[test]
    fn alias_matching_a_mint_name_dedupes_onto_the_mint_plan() {
        let batch = ProposedBatch {
            mints: vec![mint("闭包")],
            new_aliases: vec![alias("闭包")],
            ..Default::default()
        };
        let (plans, errors) = assemble_nominations(&batch, &[]);
        // 重名早退是既有行为：find 命中 mint 的计划，不 panic；候选检查
        // 照发——空登记表下该计划零候选，no_neighbor 门错误如实出现。
        assert_eq!(plans.len(), 1);
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].kind, "ng.aliases.no_neighbor");
    }

    #[test]
    fn neighborless_alias_is_gate_rejected() {
        let batch = ProposedBatch {
            new_aliases: vec![alias("量子纠缠")],
            ..Default::default()
        };
        let (plans, errors) = assemble_nominations(&batch, &[]);
        assert_eq!(plans.len(), 1);
        assert!(plans[0].candidates.is_empty());
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].kind, "ng.aliases.no_neighbor");
    }

    #[test]
    fn blank_alias_name_yields_gate_error_instead_of_panicking() {
        let batch = ProposedBatch {
            new_aliases: vec![alias("   ")],
            ..Default::default()
        };
        // 修复前：push 静默早退 → find 落空 → expect("just pushed") panic。
        let (plans, errors) = assemble_nominations(&batch, &[]);
        assert!(plans.is_empty(), "空白名不得进装配集: {plans:?}");
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].kind, "ng.aliases.empty_name");
    }
}

/// 提名候选集渲染的空省略单测（p03 票面验收）：真机 grow-review-user L147-155
/// 病历——首批（登记表空）五连「提名「X」的候选：」空块只占 token 与注意力。
#[cfg(test)]
mod nomination_candidate_render_tests {
    use super::LearningService;
    use crate::learning_graph::defnear::NeighborCandidate;
    use crate::learning_graph::NominationPlan;

    fn plan(name: &str, candidates: Vec<NeighborCandidate>) -> NominationPlan {
        NominationPlan {
            name: name.to_owned(),
            direct_host: None,
            candidates,
            evidence: Vec::new(),
        }
    }

    /// 整块无任何候选 → 一行缺省语义注记，不再逐条渲出空块。触发条件 =
    /// 「无任何候选行」，覆盖登记表空（首批真机形状）与登记表非空但全部
    /// 提名无近邻两情形；注记措辞与提示词条款同款（不再断言「登记表为空」
    /// ——情形②下与事实不符）。
    #[test]
    fn empty_candidates_render_as_single_default_note() {
        let plans = vec![plan("滤杯", Vec::new()), plan("流程线", Vec::new())];
        let text = LearningService::render_nomination_candidates(&plans);
        assert_eq!(
            text, "（登记表无近邻——候选缺席，全部按新铸处置）",
            "空候选 = 一行注记（空块五连收敛；措辞与提示词同款）"
        );
        assert!(!text.contains("提名「滤杯」的候选"), "空块不得再渲染：{text}");
    }

    /// 有候选的提名照常渲染（复用裁决可见面零变化）；同批空候选提名不再
    /// 渲出空块——候选缺席 = 登记表无近邻，缺省新铸语义不变。
    #[test]
    fn sections_with_candidates_render_and_empty_ones_are_skipped() {
        let with_candidates = plan(
            "历史波动率",
            vec![NeighborCandidate {
                concept_id: "c1".to_owned(),
                canonical: "波动率".to_owned(),
                definition: "资产收益率在一段时间内的标准差".to_owned(),
                reason: "定义近邻 0.86".to_owned(),
            }],
        );
        let empty = plan("无邻提名", Vec::new());
        let text = LearningService::render_nomination_candidates(&[with_candidates, empty]);
        assert!(text.contains("提名「历史波动率」的候选"), "{text}");
        assert!(
            text.contains("- 波动率（c1）：定义近邻 0.86｜原定义：资产收益率在一段时间内的标准差"),
            "{text}"
        );
        assert!(!text.contains("提名「无邻提名」的候选"), "空块省略：{text}");
        assert!(!text.contains("（登记表无近邻"), "有候选案不注记缺省：{text}");
    }

    /// 直定宿主（无候选）照常渲染——机械绑定信息不随空块省略丢失；该案
    /// 不注记缺省缺项（直定宿主恰恰证明该词与登记表有机械绑定，非「无近邻」）。
    #[test]
    fn direct_host_without_candidates_still_renders() {
        let mut direct = plan("对数收益率", Vec::new());
        direct.direct_host = Some("对数收益率".to_owned());
        let text = LearningService::render_nomination_candidates(&[direct]);
        assert!(text.contains("直定宿主：对数收益率"), "{text}");
        assert!(!text.contains("（登记表无近邻"), "直定宿主案不注记缺省：{text}");
    }

    /// 提名零条（无 mints 无 new_aliases）→ 空串（面前行为：调用侧按空省略
    /// 整个【提名候选集】块，不得凭空出现注记）。
    #[test]
    fn no_nominations_renders_empty_string() {
        let text = LearningService::render_nomination_candidates(&[]);
        assert_eq!(text, "", "零提名 = 空串（块级省略，面前行为）");
    }
}

/// F5（v1 spec「任务启动 set_step 处同步初始化，running 全程 attempt 非空」
/// 的时机对齐）红绿样：attempt 在任务体起步（set_step 处）即同步置 1，不
/// 依赖生成循环的首轮回写。取证构造：取消先于循环——loop 头的取消检查
/// （`generate_structure_artifacts` 首行）先于首轮 `on_attempt` 回调，任务体
/// 照常起步（require_live + set_step）并以 cancelled 收口。旧实现（生成循环
/// 入口才初始化）此行 attempt = None；规格口径此行 attempt = Some(1)——
/// 「启动后、循环前」的注册表快照时序钉子。测试住本文件：任务体方法对本
/// 模块私有，tests.rs 夹具经 `pub(super)` 复用。
#[cfg(test)]
mod structure_attempt_init_tests {
    use crate::service::tests::{job_test_service, seed_graph_course};

    /// 启动后、循环前：取消先于生成循环 → 快照行 state=cancelled 且
    /// attempt=Some(1)（循环零回调，轮次读数只能来自起步段）。
    #[tokio::test]
    async fn attempt_initializes_at_task_body_start_not_at_the_generation_loop() {
        let (service, _knowledge, _owner) = job_test_service().await;
        let (course_id, _lesson_a, _lesson_b) = seed_graph_course(&service).await;
        let course = nomifun_common::LearningCourseId::parse(&course_id).unwrap();
        let task = service
            .generation_tasks
            .begin(
                crate::service::KIND_STRUCTURE,
                course.as_str(),
                None,
                "知识结构生成",
            )
            .await
            .expect("structure task registered");
        // 循环前取消：任务体起步后，loop 头取消检查即退出——生成循环零回调，
        // 快照行的 attempt 只能来自任务体起步段（set_step 同步初始化）。
        let token = task.token();
        token.cancel();
        let result = service
            .run_structure_generation_task(
                &course,
                None,
                &crate::learning_graph::structure_gen::StructureInput::new("目标", None, None),
                task,
            )
            .await;
        assert!(result.is_err(), "循环前取消以 Conflict 收口");
        let key = format!("{}:{}:-", crate::service::KIND_STRUCTURE, course.as_str());
        let view = service
            .generation_task_snapshot()
            .into_iter()
            .find(|row| row.key == key)
            .expect("structure task row stays in the snapshot");
        // state=cancelled 只能出自任务体 Err 臂的 finish_cancelled——它证明
        // 任务体已起步跑过 set_step（guard drop 兜底是 failed，非 cancelled；
        // finish 收尾会清 step，故 step 无从断言，终态本身即起步凭证）。
        assert_eq!(view.state, "cancelled", "任务体起步且按取消终态收口");
        assert_eq!(
            view.attempt,
            Some(1),
            "启动后、循环前 attempt 已在场（set_step 处同步初始化，非循环回写）"
        );
    }
}

/// b1 回归：`growth_running` 按课程 + kind 收窄（learning-growth-state-scoping
/// /tickets/b1）。修复前 `generation_running()` 对任务快照做全局
/// `any(RUNNING)`——任何课程的任何任务在跑都点亮所有课程的 graph 视图
/// （真机病历：别课建课跑结构期间，本课知识结构卡标「生长中…」且补充
/// 节点钮禁用）。语义基准：只有**本课的 KIND_GROWTH 在跑**才点亮本课。
#[cfg(test)]
mod growth_running_scope_tests {
    use crate::service::LearningService;
    use crate::service::tests::{job_test_service, seed_graph_course};

    async fn view_growth_running(service: &LearningService, course_id: &str) -> bool {
        let course = nomifun_common::LearningCourseId::parse(course_id).unwrap();
        service
            .assemble_learning_graph_view(&course, None)
            .await
            .unwrap()
            .growth_running
    }

    /// 三段时序一次跑完（同一夹具内状态机推进）：
    /// 1. A 课 KIND_GROWTH 在跑 → A true、B false（跨课程隔离）；
    /// 2. B 课 KIND_LESSON 在跑 → A 仍 true、B 仍 false（kind 隔离——
    ///    lesson 任务既不点亮别课也不点亮本课的 growth_running）；
    /// 3. A 课 growth 终态（guard drop = failed 留痕）→ A 回落 false。
    #[tokio::test]
    async fn growth_running_scopes_to_own_course_own_kind_running_only() {
        let (service, _knowledge, _owner) = job_test_service().await;
        let (course_a, _lesson_a1, _lesson_a2) = seed_graph_course(&service).await;
        let (course_b, _lesson_b1, _lesson_b2) = seed_graph_course(&service).await;

        let growth_a = service
            .generation_tasks
            .begin(crate::service::KIND_GROWTH, &course_a, None, "生长 A")
            .await
            .expect("A 课 growth 任务注册即 running");
        assert!(
            view_growth_running(&service, &course_a).await,
            "本课 growth 在跑 → growth_running = true"
        );
        assert!(
            !view_growth_running(&service, &course_b).await,
            "别课 growth 在跑不得点亮本课（跨课程串扰即本票病历）"
        );

        let lesson_b = service
            .generation_tasks
            .begin(crate::service::KIND_LESSON, &course_b, None, "课时 B")
            .await
            .expect("B 课 lesson 任务注册即 running");
        assert!(
            view_growth_running(&service, &course_a).await,
            "别课 lesson 在跑不得干扰本课 growth 读数（跨课程隔离）"
        );
        assert!(
            !view_growth_running(&service, &course_b).await,
            "本课 lesson 在跑也不算 growth_running（kind 隔离）"
        );

        drop(growth_a);
        assert!(
            !view_growth_running(&service, &course_a).await,
            "本课 growth 终态（guard drop = failed 留痕）→ 读数回落 false"
        );
        drop(lesson_b);
    }
}

#[cfg(test)]
mod delete_write_guard_tests {
    use super::*;
    use crate::service::tests::{job_test_service, seed_graph_course};

    /// pg3：apply_batch 在删课后入口即拒，零写（批行也不落）。
    #[tokio::test]
    async fn apply_batch_refuses_deleted_course_before_any_write() {
        let (service, _knowledge, owner) = job_test_service().await;
        let (course_id, _lesson_a, _lesson_b) = seed_graph_course(&service).await;
        let course = LearningCourseId::parse(&course_id).unwrap();
        service.delete_course(&course, &owner).await.unwrap();

        let engine = crate::learning_graph::GrowthRunner {
            course_id: course.clone(),
            user_id: owner.clone(),
            model_override: None,
            trigger: crate::learning_graph::system_action::SystemActionTrigger::Manual,
            ready_count: 0,
        };
        let pending = PendingBatch {
            batch_id: LearningGrowthBatchId::new().into_string(),
        };
        let result = service
            .apply_batch(
                &course,
                &engine,
                &pending,
                &crate::learning_graph::ProposedBatch::default(),
                &HashMap::new(),
            )
            .await;
        assert!(result.is_err(), "墓碑课必须在入口拒绝");
        let error = result.err().expect("checked is_err");
        assert!(matches!(error, AppError::NotFound(_)), "{error:?}");
        let batches: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM learning_growth_batches WHERE course_id = ?",
        )
        .bind(course.as_str())
        .fetch_one(service.pool_for_tests())
        .await
        .unwrap();
        assert_eq!(batches, 0, "墓碑课不得落批");
    }
}
