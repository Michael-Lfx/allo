//! quiz 回合载体（q2，方案 A 瘦回合制——mount/repair 回合先例，无会话实体；
//! g4 会话命令面后置，载体票不依赖它）+ 质量增量（q3：弱先排序 / LLM 变体 /
//! 校准点与读面）。
//!
//! # 三句真相声明（违反即缺陷）
//!
//! 1. **判底只住服务端**：银行旧题的 answer/explanation 住
//!    `learning_activities.config_json`；本场变式的判分底住回合行
//!    `plan_json`（DB 即服务端，两者同纪律）——start 投影判底零字段，判底
//!    只随 [`quiz_grade`] 的反馈下发（判分已定，揭示不破红线）。
//! 2. **首写为终**：completed 是单向转移（`UPDATE … WHERE status =
//!    'active'` 兜并发——落败方的整笔事务回滚：账本零残留、不过桥，回合行
//!    不被折叠后事实改写）；被新回合取代的 active 回合标 abandoned（learnhub
//!    内存会话簿「重启即弃」的落表显式化）。逐节点落账与回合行同一事务
//!    （sf7 R-b），过桥在 commit 之后。
//! 3. **同日折叠**（learnhub `quiz_settled_on_day` 语义）：同课程同节点同
//!    学习日只结算一笔（anchor = `quiz:{course}:{node}:{day}`）——coverage
//!    保持、earned 空，不重复计薪；判据 = 账本 anchor 存在性。
//!
//! # 链路
//!
//! `quiz_start`（due 门 + 弱先选题 + 变体生成落回合）→ `quiz_grade`（逐题
//! 确定性判分 [`progress::evaluate`]，零 LLM 零落账）→ `quiz_complete`（逐
//! 覆盖节点 [`Settlement::settle_quiz`] → 一笔 `quiz-completed` 落
//! `learning_xp_events` → 逐题校准点入回合行）→ `quiz_calibration`（跨回合
//! 分桶读面）。
//!
//! # 选题：弱先七档（q3；learnhub `plan_quiz` 全序的 allo 适配）
//!
//! 候选 = 触发时刻已结算未 quiz 的节点（N ≥ K，追加序），排序全档确定性、
//! 全部账面回放派生零新存储（learnhub 的归因面 allo 未建，escalation 取
//! 「最近一次真实推进打脸」的账本等价物）：
//! escalation（最近一次真实推进 rating=1 = 上卷错题优先重出）>
//! non-retention（节点真保留率升序：`Σ(review−lapse)/Σreview`，无样本不进
//! 档）> lapses（`Σ lapse_count` 降序）> 低预测 R（节点卡最小 FSRS 预测
//! 升序，无预测不进档）> untouched（最近触及时点升序——从未触及视作最陈旧
//! 排最前）> node ULID 兜底。预算 clamp 取弱先序前 `QUIZ_QUESTION_BUDGET`
//! 个；每节点 1 道该节点 objective 旧题（LRU = 最久未出），无题节点跳过
//! （如实缩减覆盖面）。
//!
//! # 变体（q3；learnhub 变式站同职能，allo 复用课时加题引擎）
//!
//! 每覆盖节点在旧题之外生成 1 道同型变式（要求原文点名旧题考点换皮 +
//! 防复用池 = 该节点既有全部题面），过既有质量门（题型形状 + 新颖性 + 可
//! 判分；u10 on 臂追证据逐字核）；**生成失败如实跳过**（该节点只出旧题
//! ——learnhub「quiz 无 abandon，失败顺延」的回合内化：不阻断回合，不降
//! 级旧题）。u10（`NOMI_LEARNING_VARIANT_V2`，缺省 on——2026-11-07 真机
//! A/B 达标）：有已生成
//! 课时正文才装配判底 document，正文缺席同样如实跳过（读数
//! `variants_skipped_no_document` 留痕——不造「逐字证据」随判分下发学习
//! 者）；变式硬性要求走独立指令段（不再伪装学习者提示）；单题提示词按请
//! 求题型装配与整课题库同源的形状契约。off 臂与基线逐字节一致（单测钉
//! 住——u10 面自身；w04 的回合同干避免清单是两臂共用的附加段，见下）。
//! w04 回合同干池：变式装配把**本回合已落盘题面**（题库题 + 已生成变式，
//! 按回合收集）以「避免与以下题面重复」清单附给变式提示词（软约束，两臂
//! 同款）；**不加硬门**——重复照出，只记读数 `variant_same_stem_hits`
//! （冒烟 quiz 读数行透出；同干判定复用防复用池的相似度函数与阈值）。
//! 变式不落 `learning_activities`（课时内容面零污染：课时练习与教
//! 新结算的题量口径不被检测题改写），判分底随回合行落盘。作答呈现跨节点
//! 交错（learnhub 同款：同节点题不相邻，确定性槽位轮转）。
//!
//! # 校准（q3；learnhub CalibrationPoint 同形）
//!
//! complete 时逐题落一个校准点（作答时点该题卡的 FSRS 预测可提取性 vs
//! 实际对错；变式/无卡 = `None` 不入预测均值）随 `report_json` 落盘——
//! 零新存储；[`quiz_calibration`] 跨回合回放，按预测 R 五百分点分桶聚合
//! 实际正确率（与复习侧 `MemoryHealthStats.calibration` 同构，#89 归因
//! 读面的 quiz 数据源；读数面非门禁）。

use std::collections::HashMap;

use super::progress::{attempt_not_skipped_sql, evaluate};
use super::*;
use crate::conflict;

use crate::models::{
    QuizCalibrationPoint, QuizGradeFeedback, QuizRoundNodeReport, QuizRoundQuestionView,
    QuizRoundReport, QuizRoundView,
};
use crate::settle::{Settlement, SettlementBasis, QUIZ_QUESTION_BUDGET, QUIZ_TRIGGER_SETTLEMENTS};

/// 回合行文档代际（x09）：plan/answers/report 三载荷共享一个行级版本。
const QUIZ_ROUND_DOC_VERSION: i64 = 1;

/// 回合三态形态规则（原迁移 084 的三条表级 CHECK，ADR-0015 移到写路径）：
/// - active：finished/answers/report/earned 全空；
/// - completed：四者全在（走完结算）；
/// - abandoned：finished 在，其余三空（放弃零结算零作答面）。
/// 未知 status 同样拒绝（写严格，枚举集单源在 Rust）。
fn validate_round_shape(
    status: &str,
    finished_at: Option<i64>,
    answers_json: Option<&str>,
    report_json: Option<&str>,
    earned_xp: Option<i64>,
) -> Result<(), AppError> {
    let shaped = match status {
        "active" => finished_at.is_none()
            && answers_json.is_none()
            && report_json.is_none()
            && earned_xp.is_none(),
        "completed" => {
            finished_at.is_some()
                && answers_json.is_some()
                && report_json.is_some()
                && earned_xp.is_some()
        }
        "abandoned" => {
            finished_at.is_some()
                && answers_json.is_none()
                && report_json.is_none()
                && earned_xp.is_none()
        }
        _ => false,
    };
    if shaped {
        Ok(())
    } else {
        Err(AppError::BadRequest(format!(
            "quiz round shape is invalid for status '{status}'"
        )))
    }
}

/// 废弃进行中回合的写路径单源（ADR-0017 §4 收尾动作）：abandoned 形态校验
/// （[`validate_round_shape`]，supersede 同款）+ UPDATE 带 `finished_at`。
/// `scoped_user` 为 Some 时按（用户, 课程）键定——quiz_start 的 supersede
/// 流（同用户同课程至多一个 active 的并发地板）；None 时只按课程键定——
/// 课程删除收尾（[`LearningService::delete_course`]，墓碑课的 active 回合
/// 全用户一并废弃）。执行器可接连接池或打开中的事务（删除收尾须在事务内）。
pub(super) async fn abandon_active_rounds<'e, E>(
    executor: E,
    scoped_user: Option<&UserId>,
    course_id: &str,
    now: i64,
) -> Result<u64, AppError>
where
    E: sqlx::Executor<'e, Database = Sqlite>,
{
    let started = std::time::Instant::now();
    let scope = if scoped_user.is_some() {
        "user"
    } else {
        "course"
    };
    tracing::info!(
        target: "nomifun_learning",
        course = course_id,
        scope,
        "quiz rounds abandon start"
    );
    if let Err(error) = validate_round_shape("abandoned", Some(now), None, None, None) {
        tracing::warn!(
            target: "nomifun_learning",
            course = course_id,
            scope,
            result = "failed",
            elapsed_ms = started.elapsed().as_millis() as u64,
            error = %error,
            "quiz rounds abandon failed"
        );
        return Err(error);
    }
    let sql = if scoped_user.is_some() {
        "UPDATE learning_quiz_rounds SET status = 'abandoned', finished_at = ? \
         WHERE user_id = ? AND course_id = ? AND status = 'active'"
    } else {
        "UPDATE learning_quiz_rounds SET status = 'abandoned', finished_at = ? \
         WHERE course_id = ? AND status = 'active'"
    };
    let mut query = sqlx::query(sql).bind(now);
    if let Some(user_id) = scoped_user {
        query = query.bind(user_id.as_str());
    }
    let result = match query.bind(course_id).execute(executor).await.map_err(internal) {
        Ok(result) => result,
        Err(error) => {
            tracing::warn!(
                target: "nomifun_learning",
                course = course_id,
                scope,
                result = "failed",
                elapsed_ms = started.elapsed().as_millis() as u64,
                error = %error,
                "quiz rounds abandon failed"
            );
            return Err(error);
        }
    };
    let rows_affected = result.rows_affected();
    tracing::info!(
        target: "nomifun_learning",
        course = course_id,
        scope,
        rows_affected,
        elapsed_ms = started.elapsed().as_millis() as u64,
        "quiz rounds abandoned"
    );
    Ok(rows_affected)
}

/// 选题快照行（plan_json 元素；kind 是审计面快照，判分与定价都以题源现行
/// 为准——单源）。`origin`/`variant` 为 q3 增量，serde default 容 q2 时代
/// 旧档（缺省 = bank 题库旧题）。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct QuizPlanItem {
    node: String,
    node_name: String,
    activity: String,
    kind: String,
    #[serde(default)]
    origin: QuizItemOrigin,
    #[serde(default)]
    variant: Option<VariantPayload>,
}

/// 题源（q3）：bank 题库旧题 / variant 本场生成变式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
enum QuizItemOrigin {
    Bank,
    Variant,
}

impl Default for QuizItemOrigin {
    fn default() -> Self {
        Self::Bank
    }
}

/// 变式的判分底与呈现面（仅 variant 题携带；config_json 与
/// `learning_activities.config_json` 同形——StoredActivityConfig）。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
struct VariantPayload {
    prompt: String,
    options: Vec<String>,
    matches: Vec<String>,
    config_json: String,
}

/// 候选节点的弱项读数（账面回放派生；见模块文档「弱先七档」）。
#[derive(Debug, Default)]
pub(super) struct NodeSignal {
    /// 候选节点（lesson ULID；ULID 兜底破平键）。
    pub(super) node: String,
    escalated: bool,
    /// 节点真保留率 `Σ(review−lapse) / Σreview`；`None` = 无推进样本。
    retention: Option<f64>,
    /// 推进样本量与失误量（保留率的分子分母原料）。
    review_total: i64,
    lapse_total: i64,
    /// Σ 失误（lapses 档）。
    lapses: i64,
    /// 节点卡最小 FSRS 预测可提取性；`None` = 无卡可预测。
    min_r: Option<f64>,
    /// 最近触及时点（作答/推进最大时戳）；`None` = 从未触及。
    /// sq3：skipped attempt 不刷新触及——跳过不是作答。
    pub(super) touch_ms: Option<i64>,
}

struct QuizStartOutcome {
    view: QuizRoundView,
    variants: usize,
    superseded: u64,
}

struct QuizCompleteOutcome {
    report: QuizRoundReport,
    recorded: usize,
    absorbed: usize,
}

/// quiz 选题专用题型清单（sf12 R-b）：库存单源仍挂
/// [`OBJECTIVE_KIND_SQL_LIST`]（教新 XP 比例、题目管理列表共用——原地删
/// matching 会改含 matching 题课时的 XP 金额、让存量 matching 题从题目
/// 管理消失），quiz 面在运行时按注册表（`review_eligible`）过滤 deprecated
/// （首例 matching）。种卡清单含 classify、此处不含的既有漂移不在本票
/// 处置（map §十 R13 另票裁决）——解析按清单字面，不补不删。
fn quiz_kind_sql_list() -> String {
    OBJECTIVE_KIND_SQL_LIST
        .split(',')
        .filter_map(|piece| {
            let kind = piece.trim().trim_matches('\'');
            if kind.is_empty() {
                return None;
            }
            match ActivityKind::try_from(kind) {
                Ok(kind) if kind.review_eligible() => Some(format!("'{}'", kind.as_str())),
                _ => None,
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod quiz_kind_list_tests {
    use super::*;

    #[test]
    fn quiz_kind_list_drops_deprecated_and_keeps_objective_inventory() {
        let list = quiz_kind_sql_list();
        assert!(list.contains("'single_choice'"), "{list}");
        assert!(list.contains("'ordering'"), "{list}");
        assert!(
            !list.contains("matching"),
            "退役 matching 不得进 quiz 清单: {list}"
        );
        assert_eq!(
            list.matches('\'').count() / 2,
            6,
            "清单字面 = 客观 7 类 − matching: {list}"
        );
    }
}

impl LearningService {
    /// 开测（q2 载体 + q3 质量增量）：due 门 → 弱先选题 → 变体生成 →
    /// 既有 active 回合 supersede → 落回合行 → 脱敏投影（跨节点交错）。
    pub async fn quiz_start(
        &self,
        user_id: &UserId,
        course_id: &LearningCourseId,
    ) -> Result<QuizRoundView, AppError> {
        let started = std::time::Instant::now();
        tracing::info!(
            target: "nomifun_learning",
            course = course_id.as_str(),
            "quiz round start start"
        );
        let mut due_passed: Option<bool> = None;
        match self.quiz_start_inner(user_id, course_id, &mut due_passed).await {
            Ok(outcome) => {
                tracing::info!(
                    target: "nomifun_learning",
                    course = course_id.as_str(),
                    round = outcome.view.round_id.as_str(),
                    due = true,
                    questions = outcome.view.questions.len(),
                    variants = outcome.variants,
                    superseded = outcome.superseded,
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    "quiz round started"
                );
                Ok(outcome.view)
            }
            Err(error) => {
                let details_kind = conflict::error_kind(&error);
                let result = if error.is_conflict() {
                    "conflict"
                } else {
                    "failed"
                };
                tracing::warn!(
                    target: "nomifun_learning",
                    course = course_id.as_str(),
                    due = due_passed,
                    result,
                    details.kind = details_kind.as_deref(),
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    error = %error,
                    "quiz round start failed"
                );
                Err(error)
            }
        }
    }

    async fn quiz_start_inner(
        &self,
        user_id: &UserId,
        course_id: &LearningCourseId,
        due_passed: &mut Option<bool>,
    ) -> Result<QuizStartOutcome, AppError> {
        // 归档课不触发检测（ADR-0017/聚合 overview 同口径）：直连 start 也
        // 明确 409，而不是靠 due=false 落成"not due"的含糊冲突。
        match self.course_liveness(course_id).await? {
            super::learning_graph::CourseLiveness::Live => {}
            super::learning_graph::CourseLiveness::Missing => {
                return Err(AppError::NotFound(format!("learning course {course_id}")));
            }
            super::learning_graph::CourseLiveness::Archived => {
                *due_passed = Some(false);
                return Err(conflict::conflict(
                    "课程已归档，恢复后可继续",
                    conflict::COURSE_ARCHIVED,
                ));
            }
        }
        let progress = self.quiz_progress(user_id, course_id).await?;
        *due_passed = Some(progress.due);
        if !progress.due {
            // 报文格式不变（CLI smoke 运行期断言 `quiz not due: N/K`）；原因码
            // 与 N/K 数值走 details（前端填「满 K 次」槽位，不再抠报文）。
            return Err(conflict::conflict_with(
                format!(
                    "quiz not due: {}/{} settlements since last quiz",
                    progress.settled_count, progress.trigger_count
                ),
                conflict::QUIZ_NOT_DUE,
                &[
                    ("settled", progress.settled_count),
                    ("trigger", progress.trigger_count),
                ],
            ));
        }
        let now = now_ms();
        let nodes = self.quiz_settled_nodes(user_id, course_id.as_str()).await?;
        // 弱先排序（确定性全序）+ 预算 clamp（弱先序前者先装）。
        let settings = self.scheduler_settings().await;
        let mut signals = self
            .covered_node_signals(user_id, &nodes, now, &settings)
            .await?;
        signals.sort_by(|a, b| {
            b.escalated
                .cmp(&a.escalated)
                .then_with(|| ascending_option(&a.retention, &b.retention))
                .then_with(|| b.lapses.cmp(&a.lapses))
                .then_with(|| ascending_option(&a.min_r, &b.min_r))
                .then_with(|| stalest_first(&a.touch_ms, &b.touch_ms))
                .then_with(|| a.node.cmp(&b.node))
        });
        let selected: Vec<String> = signals
            .iter()
            .take(QUIZ_QUESTION_BUDGET)
            .map(|signal| signal.node.clone())
            .collect();
        let enrollment_id: Option<String> = sqlx::query_scalar(
            "SELECT enrollment_id FROM learning_enrollments \
             WHERE user_id = ? AND course_id = ?",
        )
        .bind(user_id.as_str())
        .bind(course_id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?;
        let headline: (String, String) = sqlx::query_as(
            "SELECT c.title, m.title FROM learning_courses c \
             JOIN learning_modules m ON m.course_id = c.course_id WHERE m.course_id = ?",
        )
        .bind(course_id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?
        .ok_or_else(|| AppError::NotFound(format!("learning course {course_id}")))?;
        let (course_title, module_title) = headline;
        // 变式站（q3）：管线 completer（观测档案随 Archiving 挂载走）；
        // 缺席（测试/CLI）= 全部节点只出旧题，不阻断回合。
        let completer = self
            .course_completer
            .read()
            .map_err(|_| AppError::Internal("learning course completer lock poisoned".into()))?
            .clone();

        // 选题：每覆盖节点 1 道 objective 旧题（LRU）+ 1 道变式（尽力）。
        let mut node_plans: Vec<(Vec<QuizPlanItem>, Vec<QuizRoundQuestionView>)> = Vec::new();
        // w04 回合同干题面池：本回合已落盘题面（题库题 + 已生成变式，按
        // 回合收集序）——以「避免与以下题面重复」清单附给后续变式提示词；
        // 命中不加硬门，只记 `variant_same_stem_hits` 读数（见变式装配处）。
        let mut round_stems: Vec<String> = Vec::new();
        // sf12 R-b 选题活性：quiz 专用题型清单（OBJECTIVE_KIND_SQL_LIST 运行
        // 时过滤 deprecated，见 quiz_kind_sql_list）+ 题级活性谓词。
        let quiz_kinds = quiz_kind_sql_list();
        for node in &selected {
            let rows = sqlx::query(&format!(
                "SELECT a.activity_id, a.kind, a.prompt, a.config_json, l.title AS node_title, \
                        l.summary AS node_summary, l.content_generated, \
                        (SELECT MAX(at.created_at) FROM learning_attempts at \
                          WHERE at.activity_id = a.activity_id \
                            AND at.enrollment_id = ?) AS last_attempt, \
                        (SELECT MAX(e.created_at) FROM learning_review_events e \
                          JOIN learning_review_items i ON i.review_item_id = e.item_id \
                         WHERE i.activity_id = a.activity_id AND e.user_id = ?) AS last_reviewed \
                 FROM learning_activities a \
                 JOIN learning_lessons l ON l.lesson_id = a.lesson_id \
                 WHERE a.lesson_id = ? AND a.kind IN ({quiz_kinds}) \
                   AND NOT EXISTS (SELECT 1 FROM learning_review_items r \
                                    WHERE r.activity_id = a.activity_id AND r.enrollment_id = ? \
                                      AND (r.archived_at IS NOT NULL \
                                           OR r.edit_pending_at IS NOT NULL))"
            ))
            .bind(enrollment_id.as_deref().unwrap_or_default())
            .bind(user_id.as_str())
            .bind(node)
            .bind(enrollment_id.as_deref().unwrap_or_default())
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
            // LRU：从未出过（两流皆空）最先；其后越久未出越前；全平 =
            // activity_id 序（确定性破平）。Option 的自然序恰合：None <
            // Some(旧) < Some(新)。
            let row = rows.iter().min_by(|a, b| {
                let shown = |r: &sqlx::sqlite::SqliteRow| -> Option<i64> {
                    let attempt: Option<i64> = r.try_get("last_attempt").unwrap_or(None);
                    let reviewed: Option<i64> = r.try_get("last_reviewed").unwrap_or(None);
                    attempt.or(reviewed)
                };
                shown(a).cmp(&shown(b)).then_with(|| {
                    a.try_get::<String, _>("activity_id")
                        .unwrap_or_default()
                        .cmp(&b.try_get::<String, _>("activity_id").unwrap_or_default())
                })
            });
            let Some(row) = row else {
                // 无题可选的节点跳过（如实缩减覆盖面）。
                continue;
            };
            let activity_id: String = row.try_get("activity_id").map_err(internal)?;
            let kind_text: String = row.try_get("kind").map_err(internal)?;
            let kind = ActivityKind::try_from(kind_text.as_str()).map_err(AppError::Internal)?;
            let prompt: String = row.try_get("prompt").map_err(internal)?;
            // 题库题随选随入回合池（先于本节点变式装配——变式也要避它）。
            round_stems.push(prompt.clone());
            let node_name: String = row.try_get("node_title").map_err(internal)?;
            let node_summary: String = row.try_get("node_summary").map_err(internal)?;
            let content_generated: bool = row
                .try_get::<i64, _>("content_generated")
                .map_err(internal)?
                != 0;
            let config: StoredActivityConfig = serde_json::from_str(
                &row.try_get::<String, _>("config_json").map_err(internal)?,
            )
            .map_err(|error| AppError::Internal(format!("activity config: {error}")))?;
            let lesson_id = parse_id::<LearningLessonId>(node.clone())?;
            let mut plan_items = vec![QuizPlanItem {
                node: node.clone(),
                node_name: node_name.clone(),
                activity: activity_id.clone(),
                kind: kind.as_str().to_owned(),
                origin: QuizItemOrigin::Bank,
                variant: None,
            }];
            let mut views = vec![QuizRoundQuestionView {
                activity_id: parse_id(activity_id.clone())?,
                kind,
                prompt: prompt.clone(),
                options: config.options.clone(),
                matches: config.matches.clone(),
                node_id: lesson_id.clone(),
                node_name: node_name.clone(),
                // e5 消解案的取数面：题面难度随 config_json 下发（装配面从
                // 节点 teaches 档位铸值）；存量行 None 容错。
                difficulty: config.difficulty,
            }];

            // 变式（q3）：同型换皮 + 防复用池；失败如实跳过（只出旧题）。
            if let Some(completer) = completer.as_ref() {
                if matches!(kind, ActivityKind::Matching) {
                    tracing::debug!(
                        target: "nomifun_learning",
                        node = %node,
                        "quiz variant skipped: matching kind has no variant generator"
                    );
                } else if let Some(variant) = self
                    .generate_quiz_variant(
                        completer.as_ref(),
                        node,
                        &kind,
                        &prompt,
                        &course_title,
                        &module_title,
                        &node_name,
                        &node_summary,
                        content_generated,
                        // 变式与旧题同考点同节点（e5）：继承旧题的铸值难度，
                        // 本场回合内 tier 口径一致。
                        config.difficulty,
                        // w04 回合同干池：本回合已落盘题面清单（软约束入提示
                        // 词 + 同干读数；不含本变式自身）。
                        &round_stems,
                    )
                    .await
                {
                    // 变式题面落盘即入回合池（后续节点的变式避它）。
                    round_stems.push(variant.prompt.clone());
                    let variant_activity = LearningActivityId::new();
                    plan_items.push(QuizPlanItem {
                        node: node.clone(),
                        node_name: node_name.clone(),
                        activity: variant_activity.to_string(),
                        kind: variant.kind.as_str().to_owned(),
                        origin: QuizItemOrigin::Variant,
                        variant: Some(variant.payload),
                    });
                    views.push(QuizRoundQuestionView {
                        activity_id: variant_activity,
                        kind: variant.kind,
                        prompt: variant.prompt,
                        options: variant.options,
                        matches: variant.matches,
                        node_id: lesson_id,
                        node_name,
                        difficulty: variant.difficulty,
                    });
                }
            }
            node_plans.push((plan_items, views));
        }
        let plan: Vec<QuizPlanItem> = node_plans
            .iter()
            .flat_map(|(items, _)| items.iter().cloned())
            .collect();
        if plan.is_empty() {
            // sf11 R-a：空计划（纯阅读课全零题 / 混合课零题节点占满预算）
            // 先落一笔 `quiz-skipped` 顺延事件再回 409——否则触发计数只有
            // `quiz-completed` 能复位、start 恒 409，徽章永挂（死环）。事件
            // 形态（票面订正节）：Trimmed 恰 0（条款放行、0 值不过桥）、
            // node_id 空、course_id 必填，anchor = 课程×末位已结算节点——
            // 相邻窗口节点集不相交（node-completed 每节点恰一笔），末位天
            // 然不同，同日多次顺延与跨日均不撞，`INSERT OR IGNORE` 不吞第
            // 二笔。写点走 sf7 的 [`LearningService::record_settlement`]（单
            // 条独立写，无需事务包裹；`phase="in_tx"` 日志面照常）。传输形
            // 态保留 409 + 原因码（sf5），前端按码分支不自动关窗。due 门
            // 保证窗口 ≥ K 笔，`nodes.last()` 实为必现；理论缺席时退回裸
            // 409（行为与顺延前逐字一致）。
            if let Some(last_node) = nodes.last() {
                let settlement = Settlement {
                    earned_xp: 0,
                    xp_bonus: 0,
                    basis: SettlementBasis::Trimmed,
                    ratio: None,
                };
                let anchor = format!("quiz-skip:{}:{last_node}", course_id.as_str());
                self.record_settlement(
                    &self.pool,
                    user_id,
                    course_id.as_str(),
                    None,
                    "quiz-skipped",
                    &settlement,
                    "quiz-skip",
                    &anchor,
                    now,
                )
                .await?;
            }
            return Err(conflict::conflict(
                "quiz due but no covered node has objective questions",
                conflict::QUIZ_NO_QUESTIONS,
            ));
        }
        // 跨节点交错（learnhub 同款：第 1 槽全体节点 → 第 2 槽……同节点题
        // 不相邻；确定性）。plan 与投影同序（单一顺序源）。
        let max_slots = node_plans
            .iter()
            .map(|(items, _)| items.len())
            .max()
            .unwrap_or(0);
        let mut ordered_plan: Vec<QuizPlanItem> = Vec::new();
        let mut ordered_views: Vec<QuizRoundQuestionView> = Vec::new();
        for slot in 0..max_slots {
            for (items, views) in &node_plans {
                if let Some(item) = items.get(slot) {
                    ordered_plan.push(item.clone());
                }
                if let Some(view) = views.get(slot) {
                    ordered_views.push(view.clone());
                }
            }
        }

        // supersede：既有 active 回合标 abandoned（重开 = 新回合；被取代
        // 回合的作答/结算零痕迹是合法态——learnhub「重启即弃」同义）。
        // 废弃写路径单源在 [`abandon_active_rounds`]（t3：删除收尾同用）。
        let superseded =
            abandon_active_rounds(&self.pool, Some(user_id), course_id.as_str(), now).await?;
        let round_id = generate_id();
        let plan_json = serde_json::to_string(&ordered_plan)
            .map_err(|error| AppError::Internal(format!("quiz plan: {error}")))?;
        validate_round_shape("active", None, None, None, None)?;
        let inserted = sqlx::query(
            "INSERT INTO learning_quiz_rounds \
             (round_id, user_id, course_id, started_at, status, doc_version, plan_json) \
             VALUES (?, ?, ?, ?, 'active', ?, ?)",
        )
        .bind(&round_id)
        .bind(user_id.as_str())
        .bind(course_id.as_str())
        .bind(now)
        .bind(QUIZ_ROUND_DOC_VERSION)
        .bind(&plan_json)
        .execute(&self.pool)
        .await;
        if let Err(error) = inserted {
            // 部分唯一索引 idx_learning_quiz_rounds_active：并发 start 竞速
            // 落败方如实 Conflict（赢方回合在场）。
            if error
                .as_database_error()
                .is_some_and(|e| e.is_unique_violation())
            {
                return Err(AppError::Conflict(format!(
                    "an active quiz round already exists for course {course_id}"
                )));
            }
            return Err(internal(error));
        }
        let variants = ordered_plan
            .iter()
            .filter(|item| matches!(item.origin, QuizItemOrigin::Variant))
            .count();
        Ok(QuizStartOutcome {
            view: QuizRoundView {
                round_id,
                course_id: course_id.clone(),
                status: "active".into(),
                settled_count: progress.settled_count,
                trigger_count: QUIZ_TRIGGER_SETTLEMENTS,
                budget: QUIZ_QUESTION_BUDGET,
                questions: ordered_views,
            },
            variants,
            superseded,
        })
    }

    /// 逐题判分（纯读零落账；结算在 complete 全卷面）：题必须在回合计划内，
    /// 回合必须 active；判底随反馈下发（判分已定）。变式判分走 plan 内的
    /// 判分底（不查 `learning_activities`）。
    pub async fn quiz_grade(
        &self,
        user_id: &UserId,
        course_id: &LearningCourseId,
        round_id: &str,
        activity_id: &str,
        response: &Value,
    ) -> Result<QuizGradeFeedback, AppError> {
        let started = std::time::Instant::now();
        let feedback_result = self
            .quiz_grade_inner(user_id, course_id, round_id, activity_id, response)
            .await;
        // sf9：判分纯读零落账——每题一行 debug（sf5 409 的 details.kind 若
        // 在手也一并记字段，不做额外映射）。
        match &feedback_result {
            Ok(feedback) => {
                tracing::debug!(
                    target: "nomifun_learning",
                    course = course_id.as_str(),
                    round = round_id,
                    activity = activity_id,
                    correct = feedback.correct,
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    "quiz round graded"
                );
            }
            Err(error) => {
                let details_kind = conflict::error_kind(error);
                let result = if error.is_conflict() {
                    "conflict"
                } else {
                    "failed"
                };
                tracing::warn!(
                    target: "nomifun_learning",
                    course = course_id.as_str(),
                    round = round_id,
                    activity = activity_id,
                    result,
                    details.kind = details_kind.as_deref(),
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    error = %error,
                    "quiz round grade failed"
                );
            }
        }
        feedback_result
    }

    async fn quiz_grade_inner(
        &self,
        user_id: &UserId,
        course_id: &LearningCourseId,
        round_id: &str,
        activity_id: &str,
        response: &Value,
    ) -> Result<QuizGradeFeedback, AppError> {
        let plan = self.load_round_plan(user_id, course_id, round_id).await?;
        let item = plan
            .iter()
            .find(|item| item.activity == activity_id)
            .ok_or_else(|| {
                AppError::BadRequest(format!(
                    "activity {activity_id} is not part of quiz round {round_id}"
                ))
            })?;
        let (kind, config) = self.item_kind_and_config(item).await?;
        // 逐项结果（pf1）是练习/复习作答面的增量；检测卷判分面维持
        // 对错 + 揭底形状，不透出逐项。
        let (score, explanation, _) = evaluate(kind, &config, response)?;
        Ok(QuizGradeFeedback {
            activity_id: parse_id(activity_id.to_owned())?,
            correct: score >= 1.0,
            answer: config.answer,
            explanation,
            evidence: config.evidence,
        })
    }

    /// 全卷结算（q2 收口 + q3 校准）：逐覆盖节点 `settle_quiz` → 一笔
    /// `quiz-completed` 落 `learning_xp_events`（anchor 幂等 + 同日折叠）→
    /// 逐题校准点与回合行落盘（首写为终）。逐节点账与回合行同一事务，
    /// companion 桥在 commit 之后逐笔兑现（sf7）。作答必满（quiz 必作答，
    /// 测量语义）。
    pub async fn quiz_complete(
        &self,
        user_id: &UserId,
        course_id: &LearningCourseId,
        round_id: &str,
        answers: &HashMap<String, Value>,
    ) -> Result<QuizRoundReport, AppError> {
        let started = std::time::Instant::now();
        tracing::info!(
            target: "nomifun_learning",
            course = course_id.as_str(),
            round = round_id,
            answered = answers.len(),
            "quiz round settlement start"
        );
        match self
            .quiz_complete_inner(user_id, course_id, round_id, answers)
            .await
        {
            Ok(outcome) => {
                tracing::info!(
                    target: "nomifun_learning",
                    course = course_id.as_str(),
                    round = round_id,
                    nodes = outcome.report.covered.len(),
                    recorded = outcome.recorded,
                    absorbed = outcome.absorbed,
                    earned_total = outcome.report.earned_xp,
                    transition = "active->completed",
                    phase = "post_commit",
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    "quiz round settlement finished"
                );
                Ok(outcome.report)
            }
            Err(error) => {
                let details_kind = conflict::error_kind(&error);
                let result = if error.is_conflict() {
                    "conflict"
                } else {
                    "failed"
                };
                tracing::warn!(
                    target: "nomifun_learning",
                    course = course_id.as_str(),
                    round = round_id,
                    transition = "none",
                    result,
                    details.kind = details_kind.as_deref(),
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    error = %error,
                    "quiz round settlement failed"
                );
                Err(error)
            }
        }
    }

    async fn quiz_complete_inner(
        &self,
        user_id: &UserId,
        course_id: &LearningCourseId,
        round_id: &str,
        answers: &HashMap<String, Value>,
    ) -> Result<QuizCompleteOutcome, AppError> {
        let now = now_ms();
        let (status, plan_json) = self.load_round_row(user_id, course_id, round_id).await?;
        if status != "active" {
            return Err(conflict::conflict(
                format!("quiz round {round_id} is already {status} (first write wins)"),
                conflict::QUIZ_ROUND_SUPERSEDED,
            ));
        }
        let plan: Vec<QuizPlanItem> = serde_json::from_str(&plan_json)
            .map_err(|error| AppError::Internal(format!("quiz plan: {error}")))?;
        for item in &plan {
            if !answers.contains_key(&item.activity) {
                return Err(AppError::BadRequest(format!(
                    "quiz requires an answer for activity {} (measurement: all planned questions are answered)",
                    item.activity
                )));
            }
        }

        // 判分底批量面（bank 题的题卡状态——校准点的预测侧；变式无卡）。
        let settings = self.scheduler_settings().await;
        let card_states = self
            .card_states_for_activities(
                user_id,
                &plan.iter().map(|i| i.activity.clone()).collect::<Vec<_>>(),
            )
            .await?;

        // 逐题判分（题源现行为准），按节点聚合（保计划序 = 弱先序）。
        struct NodeAgg {
            node_name: String,
            kinds: Vec<ActivityKind>,
            correct: i64,
            answered: i64,
            points: Vec<QuizCalibrationPoint>,
        }
        let mut order: Vec<String> = Vec::new();
        let mut by_node: HashMap<String, NodeAgg> = HashMap::new();
        for item in &plan {
            let (kind, config) = self.item_kind_and_config(item).await?;
            let (score, _, _) = evaluate(kind, &config, &answers[&item.activity])?;
            let correct = score >= 1.0;
            // 校准点（q3）：作答时点该题卡的预测可提取性（变式/无卡 =
            // None，不入预测均值——learnhub CalibrationPoint 同形）。
            let predicted_r = match card_states.get(&item.activity) {
                Some((stability_days, Some(last_reviewed_at))) => predicted_retrievability(
                    *stability_days,
                    days_elapsed_between(*last_reviewed_at, now, settings.tz_offset_minutes),
                    &settings,
                ),
                _ => None,
            };
            let agg = by_node.entry(item.node.clone()).or_insert_with(|| {
                order.push(item.node.clone());
                NodeAgg {
                    node_name: item.node_name.clone(),
                    kinds: Vec::new(),
                    correct: 0,
                    answered: 0,
                    points: Vec::new(),
                }
            });
            agg.kinds.push(kind);
            agg.answered += 1;
            agg.correct += i64::from(correct);
            agg.points.push(QuizCalibrationPoint {
                activity_id: parse_id(item.activity.clone())?,
                correct,
                predicted_r,
            });
        }

        // 逐覆盖节点结算：同日折叠（anchor 在场 = coverage 保持不重复计薪）。
        // 时区读取在任何事务之前（sf7：事务内不走 pool）。
        let tz_offset_minutes = self.tz_offset_minutes().await;
        let day = review_day_number(now, tz_offset_minutes);
        // 逐节点落账与回合行同一事务（sf7 R-b）：此前逐节点各自提交、最后才
        // 改回合行——中途失败留半卷账（触发计数按最后一次检测事件清零，
        // 未覆盖节点不再进候选）。现在任一笔账或回合行写失败则整卷回滚；
        // 「新入账还是被锚吸收」以 INSERT OR IGNORE 的 rows_affected 为唯一
        // 判据。首句即写（INSERT OR IGNORE 也是写语句），deferred 事务不经历
        // 先读后写的快照升级。
        let mut transaction = self.pool.begin().await.map_err(internal)?;
        let mut covered = Vec::new();
        let mut earned_total = 0i64;
        let mut recorded = 0usize;
        let mut absorbed = 0usize;
        let mut grants = Vec::new();
        for node in &order {
            let agg = &by_node[node];
            let anchor = format!("quiz:{}:{node}:{day}", course_id.as_str());
            let settlement = Settlement::settle_quiz(&agg.kinds, agg.correct, agg.answered)
                .map_err(|message| AppError::Internal(format!("quiz settlement: {message}")))?;
            let outcome = self
                .record_settlement(
                    &mut *transaction,
                    user_id,
                    course_id.as_str(),
                    Some(node),
                    "quiz-completed",
                    &settlement,
                    "quiz",
                    &anchor,
                    now,
                )
                .await?;
            let earned_xp = match outcome {
                // 折叠：coverage 保持、earned 空（不重复计薪）。
                SettlementOutcome::Absorbed => {
                    absorbed += 1;
                    None
                }
                SettlementOutcome::Recorded { earned_xp, grant } => {
                    recorded += 1;
                    grants.extend(grant);
                    Some(earned_xp)
                }
            };
            earned_total += earned_xp.unwrap_or(0);
            covered.push(QuizRoundNodeReport {
                node_id: parse_id(node.clone())?,
                node_name: agg.node_name.clone(),
                answered: agg.answered,
                correct: agg.correct,
                earned_xp,
                questions: agg.points.clone(),
            });
        }

        // 首写为终：只有 active → completed 的单向转移；并发落败方拿
        // Conflict，其整笔事务随 Drop 回滚（账本零残留、不过桥）。
        let report_json = serde_json::to_string(&covered)
            .map_err(|error| AppError::Internal(format!("quiz report: {error}")))?;
        let answers_json = serde_json::to_string(answers)
            .map_err(|error| AppError::Internal(format!("quiz answers: {error}")))?;
        validate_round_shape(
            "completed",
            Some(now),
            Some(&answers_json),
            Some(&report_json),
            Some(earned_total),
        )?;
        let result = sqlx::query(
            "UPDATE learning_quiz_rounds SET status = 'completed', finished_at = ?, \
             answers_json = ?, report_json = ?, earned_xp = ? \
             WHERE round_id = ? AND status = 'active'",
        )
        .bind(now)
        .bind(&answers_json)
        .bind(&report_json)
        .bind(earned_total)
        .bind(round_id)
        .execute(&mut *transaction)
        .await
        .map_err(settlement_db_error)?;
        if result.rows_affected() == 0 {
            return Err(conflict::conflict(
                format!("quiz round {round_id} is already completed (first write wins)"),
                conflict::QUIZ_ROUND_SUPERSEDED,
            ));
        }
        transaction.commit().await.map_err(internal)?;
        // companion 桥在 commit 之后（sf7）：桥写另一个库，回滚后 companion
        // 已入账会双记；桥失败不回滚学习账。
        for grant in &grants {
            self.bridge_grant(grant).await;
        }
        Ok(QuizCompleteOutcome {
            report: QuizRoundReport {
                round_id: round_id.to_owned(),
                course_id: course_id.clone(),
                earned_xp: earned_total,
                covered,
            },
            recorded,
            absorbed,
        })
    }

    /// 校准读面（q3，读数面非门禁）：该用户全部 completed 回合的校准点
    /// 回放，按预测 R 五百分点分桶聚合实际正确率（与复习侧
    /// `MemoryHealthStats.calibration` 同构；无样本 = 空表，不造假数据）。
    pub async fn quiz_calibration(
        &self,
        user_id: &UserId,
    ) -> Result<Vec<MemoryCalibrationBin>, AppError> {
        let rows: Vec<(i64, String)> = sqlx::query_as(
            "SELECT doc_version, report_json FROM learning_quiz_rounds \
             WHERE user_id = ? AND status = 'completed' ORDER BY id",
        )
        .bind(user_id.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        struct Point {
            correct: bool,
            r: f64,
        }
        let mut points: Vec<Point> = Vec::new();
        for (doc_version, report_json) in rows {
            // 统计面：未知代际显式跳过并告警（禁止猜形）。
            if doc_version != QUIZ_ROUND_DOC_VERSION {
                tracing::warn!(
                    doc_version,
                    "quiz round doc version unsupported; calibration skips this round"
                );
                continue;
            }
            // 宽松读面：只取校准点（旧档/异形行如实跳过，读数面不 fail loud）。
            let Ok(covered) = serde_json::from_str::<Vec<StoredRoundReport>>(&report_json) else {
                continue;
            };
            for node in covered {
                for point in node.questions {
                    if let Some(r) = point.predicted_r {
                        points.push(Point {
                            correct: point.correct,
                            r,
                        });
                    }
                }
            }
        }
        struct Bin {
            predicted: f64,
            correct: i64,
            count: i64,
        }
        let mut bins: HashMap<i64, Bin> = HashMap::new();
        for point in &points {
            let bucket = recall_bucket(point.r);
            let bin = bins.entry(bucket).or_insert(Bin {
                predicted: 0.0,
                correct: 0,
                count: 0,
            });
            bin.predicted += point.r;
            bin.correct += i64::from(point.correct);
            bin.count += 1;
        }
        let mut calibration: Vec<MemoryCalibrationBin> = bins
            .into_iter()
            .map(|(bucket, bin)| MemoryCalibrationBin {
                bucket,
                min: bucket as f64 / 20.0,
                max: (bucket + 1) as f64 / 20.0,
                predicted: bin.predicted / bin.count as f64,
                actual: Some(bin.correct as f64 / bin.count as f64),
                count: bin.count,
            })
            .collect();
        calibration.sort_by_key(|bin| bin.bucket);
        Ok(calibration)
    }

    // ------------------------------------------------------------- 内部件

    /// 弱先信号的账面回放（零新存储；七档见模块文档）。
    /// sq3：作答面触及流剔 skipped attempt——跳过不是作答，不刷新节点触及。
    pub(super) async fn covered_node_signals(
        &self,
        user_id: &UserId,
        nodes: &[String],
        now: i64,
        settings: &SchedulerSettings,
    ) -> Result<Vec<NodeSignal>, AppError> {
        let mut signals: HashMap<String, NodeSignal> = nodes
            .iter()
            .map(|node| {
                (
                    node.clone(),
                    NodeSignal {
                        node: node.clone(),
                        ..NodeSignal::default()
                    },
                )
            })
            .collect();
        if nodes.is_empty() {
            return Ok(signals.into_values().collect());
        }
        let placeholders = vec!["?"; nodes.len()].join(", ");
        // 题卡面：lapses / 保留率样本 / 预测 R / 最近推进评分（escalation）。
        let card_sql = format!(
            "SELECT a.lesson_id AS node, r.review_count, r.lapse_count, \
                    r.stability_days, r.last_reviewed_at, \
                    (SELECT log.rating FROM learning_review_log log \
                      WHERE log.source = 'course' AND log.item_id = r.review_item_id \
                        AND log.rating_source IN ('auto', 'self') \
                      ORDER BY log.created_at DESC, log.log_id DESC LIMIT 1) AS last_rating \
             FROM learning_review_items r \
             JOIN learning_enrollments e ON e.enrollment_id = r.enrollment_id \
             JOIN learning_activities a ON a.activity_id = r.activity_id \
             WHERE e.user_id = ? AND r.archived_at IS NULL \
               AND a.lesson_id IN ({placeholders})"
        );
        let mut card_query = sqlx::query(&card_sql).bind(user_id.as_str());
        for node in nodes {
            card_query = card_query.bind(node);
        }
        for row in card_query
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?
        {
            let node: String = row.try_get("node").map_err(internal)?;
            let review_count: i64 = row.try_get("review_count").map_err(internal)?;
            let lapse_count: i64 = row.try_get("lapse_count").map_err(internal)?;
            let stability_days: f64 = row.try_get("stability_days").map_err(internal)?;
            let last_reviewed_at: Option<i64> =
                row.try_get("last_reviewed_at").map_err(internal)?;
            let last_rating: Option<i64> = row.try_get("last_rating").map_err(internal)?;
            let Some(signal) = signals.get_mut(&node) else {
                continue;
            };
            if last_rating == Some(1) {
                signal.escalated = true;
            }
            signal.review_total += review_count;
            signal.lapse_total += lapse_count;
            signal.lapses += lapse_count;
            if stability_days > 0.0 {
                if let Some(last) = last_reviewed_at {
                    if let Some(r) = predicted_retrievability(
                        stability_days,
                        days_elapsed_between(last, now, settings.tz_offset_minutes),
                        settings,
                    ) {
                        signal.min_r = Some(signal.min_r.map_or(r, |current| current.min(r)));
                    }
                }
            }
            if let Some(last) = last_reviewed_at {
                signal.touch_ms = Some(signal.touch_ms.map_or(last, |current| current.max(last)));
            }
        }
        // 作答面：最近触及（attempts 流）。sq3：跳过标记行剔出触及流。
        let not_skipped = attempt_not_skipped_sql("at");
        let attempt_sql = format!(
            "SELECT a.lesson_id AS node, MAX(at.created_at) AS last_attempt \
             FROM learning_attempts at \
             JOIN learning_activities a ON a.activity_id = at.activity_id \
             WHERE at.enrollment_id IN \
               (SELECT enrollment_id FROM learning_enrollments WHERE user_id = ?) \
               AND a.lesson_id IN ({placeholders}) AND {not_skipped} \
             GROUP BY a.lesson_id"
        );
        let mut attempt_query = sqlx::query(&attempt_sql).bind(user_id.as_str());
        for node in nodes {
            attempt_query = attempt_query.bind(node);
        }
        for row in attempt_query
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?
        {
            let node: String = row.try_get("node").map_err(internal)?;
            let last_attempt: Option<i64> = row.try_get("last_attempt").map_err(internal)?;
            if let (Some(signal), Some(last)) = (signals.get_mut(&node), last_attempt) {
                signal.touch_ms = Some(signal.touch_ms.map_or(last, |current| current.max(last)));
            }
        }
        // 保留率聚合：Σ(review−lapse)/Σreview（无推进样本 = None 不进档）。
        for signal in signals.values_mut() {
            if signal.review_total > 0 {
                signal.retention = Some(
                    (signal.review_total - signal.lapse_total).max(0) as f64
                        / signal.review_total as f64,
                );
            }
        }
        Ok(signals.into_values().collect())
    }

    /// 变式生成（q3）：同型换皮（要求原文点名旧题面 + 防复用池 = 节点全部
    /// 既有题面），质量门 = 课时加题引擎既有 validator（形状 + 新颖性 +
    /// 可判分；u10 on 臂追证据逐字核）。w04：`round_stems` = 本回合已落盘
    /// 题面池——以「避免与以下题面重复」清单附给提示词（两臂同款软约束），
    /// 生成结果同干命中只记读数 `variant_same_stem_hits` 不加硬门。Err（含
    /// completer 缺席的上游）= None 如实跳过；u10 on 臂正文缺席同样如实跳
    /// 过（读数留痕，回合照常）。
    #[allow(clippy::too_many_arguments)]
    async fn generate_quiz_variant(
        &self,
        completer: &dyn crate::completer::LearningCompleter,
        node: &str,
        kind: &ActivityKind,
        bank_prompt: &str,
        course_title: &str,
        module_title: &str,
        node_name: &str,
        node_summary: &str,
        // u10 判底：节点正文是否已生成（on 臂缺席 = 跳过变式，不造证据）。
        content_generated: bool,
        // e5：旧题的铸值难度，变式判分底原样继承（同考点同档）。
        bank_difficulty: Option<u8>,
        // w04：本回合已落盘题面池（题库题 + 先前变式；不含本变式自身）。
        round_stems: &[String],
    ) -> Option<GeneratedVariant> {
        // 判底装配（u10 on 臂）：有已生成课时正文才让模型写「逐字证据」；
        // 缺席 = 如实跳过（该节点只出旧题——不造证据随判分下发学习者），
        // 读数 `variants_skipped_no_document` 留痕，回合不阻断。off 臂 =
        // 基线形状（focus 伪装学习者提示 + document = 节点摘要，逐字节）。
        // w04 回合同干避免清单两臂同款附加（空池 = 零附加）。
        let round_avoid_block = round_stem_avoidance_block(round_stems);
        let (focus, variant_instruction, document) = if variant_v2_enabled() {
            let Some(document) = variant_document(content_generated, node_summary) else {
                crate::generation::variant_readings::record_skipped_no_document();
                tracing::info!(target: "nomifun_learning", node = %node,
                    "quiz variant skipped: lesson body not generated (no document to ground on)");
                return None;
            };
            (
                String::new(),
                format!("{}{round_avoid_block}", variant_drill_instruction(bank_prompt)),
                document,
            )
        } else {
            (
                format!(
                    "Quiz variant drill: test the same knowledge point as this existing \
                     question from a fresh angle (new surface, same concept, judgeable answer): \
                     \"{bank_prompt}\"{round_avoid_block}"
                ),
                String::new(),
                node_summary.to_owned(),
            )
        };
        let existing = match self.existing_lesson_questions(
            &LearningLessonId::parse(node).ok()?,
        )
        .await
        {
            Ok(existing) => existing,
            Err(error) => {
                tracing::warn!(target: "nomifun_learning", node = %node, error = %error,
                    "quiz variant skipped: anti-reuse pool unavailable");
                return None;
            }
        };
        match generate_lesson_activity(
            completer,
            None,
            *kind,
            &focus,
            course_title,
            module_title,
            node_name,
            &document,
            // excerpt 留空：变式判底 = 课时正文（document）本身。
            "",
            &existing,
            &variant_instruction,
            // 变式路径：证据逐字核保留（on 臂违约 → 重试 → 耗尽 = 如实跳过
            // + 读数留痕，不阻断回合）。
            true,
        )
        .await
        {
            Ok(pack) => {
                // w04 回合同干读数（软约束出口）：命中不加硬门——重复照出，
                // 只留痕（`variant_same_stem_hits`，冒烟读数行透出）。
                if let Some((_, score)) = round_same_stem_hit(&pack.prompt, round_stems) {
                    crate::generation::variant_readings::record_same_stem_hit();
                    tracing::info!(target: "nomifun_learning", node = %node, score = %score,
                        "quiz variant stem duplicates a round question (recorded, not gated)");
                }
                let config = variant_stored_config(&pack, bank_difficulty);
                let config_json = serde_json::to_string(&config).ok()?;
                tracing::info!(target: "nomifun_learning", node = %node,
                    kind = %pack.kind.as_str(), "quiz variant generated");
                Some(GeneratedVariant {
                    kind: pack.kind,
                    prompt: pack.prompt.clone(),
                    options: pack.options,
                    matches: config.matches.clone(),
                    difficulty: config.difficulty,
                    payload: VariantPayload {
                        prompt: pack.prompt,
                        options: config.options.clone(),
                        matches: config.matches.clone(),
                        config_json,
                    },
                })
            }
            Err(error) => {
                tracing::warn!(target: "nomifun_learning", node = %node, error = %error,
                    "quiz variant generation failed; node keeps its bank question only");
                None
            }
        }
    }

    /// 题源的判分输入（bank = DB 现行；variant = plan 内判分底）。
    async fn item_kind_and_config(
        &self,
        item: &QuizPlanItem,
    ) -> Result<(ActivityKind, StoredActivityConfig), AppError> {
        match item.origin {
            QuizItemOrigin::Variant => {
                let payload = item.variant.as_ref().ok_or_else(|| {
                    AppError::Internal(format!(
                        "quiz variant {} missing its payload (plan defect)",
                        item.activity
                    ))
                })?;
                let config: StoredActivityConfig = serde_json::from_str(&payload.config_json)
                    .map_err(|error| AppError::Internal(format!("variant config: {error}")))?;
                let kind = ActivityKind::try_from(item.kind.as_str()).map_err(AppError::Internal)?;
                Ok((kind, config))
            }
            QuizItemOrigin::Bank => {
                let row = sqlx::query(
                    "SELECT kind, config_json FROM learning_activities WHERE activity_id = ?",
                )
                .bind(&item.activity)
                .fetch_optional(&self.pool)
                .await
                .map_err(internal)?
                .ok_or_else(|| {
                    AppError::NotFound(format!("learning activity {}", item.activity))
                })?;
                let kind_text: String = row.try_get("kind").map_err(internal)?;
                let kind =
                    ActivityKind::try_from(kind_text.as_str()).map_err(AppError::Internal)?;
                let config: StoredActivityConfig = serde_json::from_str(
                    &row.try_get::<String, _>("config_json").map_err(internal)?,
                )
                .map_err(|error| AppError::Internal(format!("activity config: {error}")))?;
                Ok((kind, config))
            }
        }
    }

    /// bank 题的题卡状态（校准点预测侧；activity_id → (stability, last)）。
    async fn card_states_for_activities(
        &self,
        user_id: &UserId,
        activities: &[String],
    ) -> Result<HashMap<String, (f64, Option<i64>)>, AppError> {
        let mut states = HashMap::new();
        if activities.is_empty() {
            return Ok(states);
        }
        let placeholders = vec!["?"; activities.len()].join(", ");
        let sql = format!(
            "SELECT r.activity_id, r.stability_days, r.last_reviewed_at \
             FROM learning_review_items r \
             JOIN learning_enrollments e ON e.enrollment_id = r.enrollment_id \
             WHERE e.user_id = ? AND r.archived_at IS NULL \
               AND r.activity_id IN ({placeholders})"
        );
        let mut query = sqlx::query(&sql).bind(user_id.as_str());
        for activity in activities {
            query = query.bind(activity);
        }
        for row in query.fetch_all(&self.pool).await.map_err(internal)? {
            let activity_id: String = row.try_get("activity_id").map_err(internal)?;
            let stability_days: f64 = row.try_get("stability_days").map_err(internal)?;
            let last_reviewed_at: Option<i64> =
                row.try_get("last_reviewed_at").map_err(internal)?;
            states.insert(activity_id, (stability_days, last_reviewed_at));
        }
        Ok(states)
    }

    /// 读回合计划（grade 用；回合必须 active——终态回合不再判分）。
    async fn load_round_plan(
        &self,
        user_id: &UserId,
        course_id: &LearningCourseId,
        round_id: &str,
    ) -> Result<Vec<QuizPlanItem>, AppError> {
        let (status, plan_json) = self.load_round_row(user_id, course_id, round_id).await?;
        if status != "active" {
            return Err(conflict::conflict(
                format!("quiz round {round_id} is {status}; grading needs an active round"),
                conflict::QUIZ_ROUND_SUPERSEDED,
            ));
        }
        serde_json::from_str(&plan_json)
            .map_err(|error| AppError::Internal(format!("quiz plan: {error}")))
    }

    /// 读回合行（用户×课程×回合三键；不属于该用户/课程 = NotFound）。
    async fn load_round_row(
        &self,
        user_id: &UserId,
        course_id: &LearningCourseId,
        round_id: &str,
    ) -> Result<(String, String), AppError> {
        let row = sqlx::query(
            "SELECT status, plan_json, doc_version FROM learning_quiz_rounds \
             WHERE round_id = ? AND user_id = ? AND course_id = ?",
        )
        .bind(round_id)
        .bind(user_id.as_str())
        .bind(course_id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?
        .ok_or_else(|| AppError::NotFound(format!("quiz round {round_id}")))?;
        let doc_version: i64 = row.try_get("doc_version").map_err(internal)?;
        // 活动状态面：未知代际报错（错误优于静默半解析）。
        if doc_version != QUIZ_ROUND_DOC_VERSION {
            return Err(AppError::Internal(format!(
                "quiz round doc v{doc_version} unsupported"
            )));
        }
        let status: String = row.try_get("status").map_err(internal)?;
        let plan_json: String = row.try_get("plan_json").map_err(internal)?;
        Ok((status, plan_json))
    }
}

/// Option 的升序比较（`Some` 在前升序、`None` 落后——弱信号有值者优先）。
/// u10 变式判底（on 臂纯函数）：已生成课时正文（content_generated 且摘要
/// 非空）才装配 document；缺席 = None——调用方如实跳过变式（不造逐字证
/// 据）并记 `variants_skipped_no_document` 读数。off 臂不走此装配。
fn variant_document(content_generated: bool, summary: &str) -> Option<String> {
    if content_generated && !summary.trim().is_empty() {
        Some(summary.to_owned())
    } else {
        None
    }
}

/// u10 变式指令独立段（on 臂纯函数）：「同考点/换皮/可判分/逐字证据」四项
/// 硬性要求放进独立指令段（不再冒充学习者提示）；原文点名旧题面作为换皮
/// 锚。尾部不带换行（装配面统一补）。
fn variant_drill_instruction(bank_prompt: &str) -> String {
    format!(
        "Variant drill instructions (hard requirements for this question, not a \
         learner preference):\n\
         - Test the SAME knowledge point as this existing question from a fresh angle \
         (new surface, same concept, judgeable answer): \"{bank_prompt}\"\n\
         - The new question must stay grounded in the finished lesson document above \
         and must not repeat or closely resemble any existing question.\n\
         - The \"evidence\" field must quote the finished lesson document \
         word-for-word (never paraphrase, never invent one)."
    )
}

/// w04 回合同干避免清单（纯函数）：本回合已落盘题面以「避免与以下题面重
/// 复」清单附给变式提示词——**软约束**（模型可见面；机械硬门仍在节点级防
/// 复用池）。空池（回合首题）= 空串零附加。清单逐行带引号原文，便于模型
/// 逐字对照。
fn round_stem_avoidance_block(round_stems: &[String]) -> String {
    if round_stems.is_empty() {
        return String::new();
    }
    let mut block = String::from(
        "\nAvoid duplicating any question stem already used in this quiz round \
         (do not produce a question that matches or closely paraphrases any of \
         the following):\n",
    );
    for stem in round_stems {
        block.push_str(&format!("- \"{}\"\n", stem.trim()));
    }
    block
}

/// w04 回合同干判定（纯函数）：复用防复用池的相似度函数
/// （[`crate::learning_graph::defnear::stem_similarity`]，同一阈值）对新变
/// 式题面对回合级池判一次，返回最佳命中（平手取先入池者——确定性）。与
/// 题面防雷同门不同：**不加硬门**（命中照常采纳），也不走
/// `similarity_hit`（那会顺带记 qb_readings——冒烟读数行的门计数保持单
/// 源）；本判定只喂 `variant_same_stem_hits` 读数。
fn round_same_stem_hit<'a>(prompt: &str, pool: &'a [String]) -> Option<(&'a str, f64)> {
    if crate::generation::normalize_prompt(prompt).is_empty() {
        return None;
    }
    let mut best: Option<(&str, f64)> = None;
    for candidate in pool {
        if crate::generation::normalize_prompt(candidate).is_empty() {
            continue;
        }
        let score = crate::learning_graph::defnear::stem_similarity(prompt, candidate);
        if score >= crate::learning_graph::defnear::STEM_SIMILARITY_THRESHOLD
            && best.is_none_or(|(_, best_score)| score > best_score)
        {
            best = Some((candidate.as_str(), score));
        }
    }
    best
}

/// u10 变式判分底铸形（机械项）：tol 透传 pack.tol——数值题容差不再静默
/// 回落 1e-9（舍入答案几乎必判错）；难度继承与空白证据修剪语义不变。
fn variant_stored_config(
    pack: &crate::models::ActivityPack,
    bank_difficulty: Option<u8>,
) -> StoredActivityConfig {
    StoredActivityConfig {
        options: pack.options.clone(),
        answer: pack.answer.clone(),
        explanation: pack.explanation.clone(),
        distractors: pack.distractors.clone(),
        tol: pack.tol,
        // 变式与原题同型：matching 右列候选 / classify 类别集合（pf2）随
        // 候选管道照带（其余题型为空）。
        matches: super::lesson::pairing_candidates(pack),
        difficulty: bank_difficulty,
        evidence: pack
            .evidence
            .as_deref()
            .map(str::trim)
            .filter(|evidence| !evidence.is_empty())
            .map(str::to_owned),
    }
}

/// Option 的升序比较（`Some` 在前升序、`None` 落后——弱信号有值者优先）。
fn ascending_option(a: &Option<f64>, b: &Option<f64>) -> std::cmp::Ordering {
    match (a, b) {
        (Some(x), Some(y)) => x.partial_cmp(y).unwrap_or(std::cmp::Ordering::Equal),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    }
}

/// 触及时点的陈旧序：从未触及（`None`）视作最陈旧排最前，其后越旧越前。
fn stalest_first(a: &Option<i64>, b: &Option<i64>) -> std::cmp::Ordering {
    match (a, b) {
        (None, None) => std::cmp::Ordering::Equal,
        (None, Some(_)) => std::cmp::Ordering::Less,
        (Some(_), None) => std::cmp::Ordering::Greater,
        (Some(x), Some(y)) => x.cmp(y),
    }
}

struct GeneratedVariant {
    kind: ActivityKind,
    prompt: String,
    options: Vec<String>,
    matches: Vec<String>,
    /// 继承旧题的铸值难度（e5），投影面随变式题下发。
    difficulty: Option<u8>,
    payload: VariantPayload,
}

/// 存储侧 report_json 的宽松读形（校准回放只取逐题点；q2 时代无 questions
/// 字段的行照读）。
#[derive(serde::Deserialize)]
struct StoredRoundReport {
    #[serde(default)]
    questions: Vec<StoredCalibrationPoint>,
}

#[derive(serde::Deserialize)]
struct StoredCalibrationPoint {
    correct: bool,
    predicted_r: Option<f64>,
}

#[cfg(test)]
mod tests {
    use super::validate_round_shape;
    use crate::models::ActivityKind;

    /// 三条形态规则（原 084 表级 CHECK）逐条钉住：合法三态 + 非法三样。
    #[test]
    fn round_shape_rules_cover_three_terminal_states() {
        assert!(validate_round_shape("active", None, None, None, None).is_ok());
        assert!(
            validate_round_shape("completed", Some(2), Some("{}"), Some("[]"), Some(3)).is_ok()
        );
        assert!(validate_round_shape("abandoned", Some(2), None, None, None).is_ok());

        // completed 缺作答/对账 → 拒绝。
        assert!(validate_round_shape("completed", Some(2), None, Some("[]"), Some(3)).is_err());
        // abandoned 带结算 → 拒绝。
        assert!(validate_round_shape("abandoned", Some(2), None, None, Some(3)).is_err());
        // 未知 status → 拒绝（写严格）。
        assert!(validate_round_shape("fetched", None, None, None, None).is_err());
        // active 带结算面 → 拒绝。
        assert!(validate_round_shape("active", None, None, None, Some(3)).is_err());
    }

    // ── u10：变式判底装配 / 指令独立段 / tol 透传（纯函数面）──

    /// 判底（on 臂）：已生成课时正文才装配 document；未生成或空摘要 =
    /// None（调用方如实跳过变式并记 `variants_skipped_no_document`——不造
    /// 逐字证据随判分下发）。
    #[test]
    fn variant_document_requires_a_generated_non_empty_body() {
        assert_eq!(
            super::variant_document(true, "波动率的离散度量正文。").as_deref(),
            Some("波动率的离散度量正文。")
        );
        assert!(super::variant_document(false, "正文未生成时的占位。").is_none());
        assert!(super::variant_document(true, "   ").is_none());
        assert!(super::variant_document(false, "").is_none());
    }

    /// 指令独立段：要求段头声明这是硬性指令而非学习者偏好，原文点名旧题
    /// 面（同考点换皮的锚），并保留可判分与逐字证据的要求词。
    #[test]
    fn variant_drill_instruction_names_the_bank_question_as_a_requirement() {
        let instruction = super::variant_drill_instruction("What is 6 + 6?");
        assert!(instruction.contains("Variant drill instructions"));
        assert!(instruction.contains("not a learner preference"));
        assert!(instruction.contains("\"What is 6 + 6?\""));
        assert!(instruction.contains("judgeable"));
        assert!(instruction.contains("word-for-word"));
    }

    /// tol 透传（机械项）：pack.tol 原样进变式判分底——数值题容差不再静默
    /// 回落 1e-9（舍入答案几乎必判错）；无 tol = None（缺省语义不变）。
    /// 难度继承与空白证据修剪语义不变。
    #[test]
    fn variant_stored_config_passes_tol_through() {
        let pack = |tol: Option<f64>, evidence: Option<&str>| crate::models::ActivityPack {
            kind: ActivityKind::Numeric,
            prompt: "σ of the series?".into(),
            options: vec![],
            answer: serde_json::json!(3.16),
            explanation: "sqrt of mean square".into(),
            distractors: vec![],
            tol,
            categories: Vec::new(),
            section_key: None,
            difficulty: None,
            evidence: evidence.map(str::to_owned),
        };
        let config = super::variant_stored_config(&pack(Some(0.05), Some(" quote ")), Some(2));
        assert_eq!(config.tol, Some(0.05), "tol 必须透传（不再回落 1e-9）");
        assert_eq!(config.difficulty, Some(2), "旧题铸值难度原样继承");
        assert_eq!(config.evidence.as_deref(), Some("quote"), "空白证据修剪语义不变");
        let config = super::variant_stored_config(&pack(None, None), None);
        assert_eq!(config.tol, None, "无 tol = None（缺省语义不变）");
        assert_eq!(config.evidence, None);
        assert!(config.matches.is_empty());
    }

    // ── w04：回合同干题面池（避免清单 + 同干读数，纯函数面）──

    /// 避免清单装配：空池 = 零附加（回合首题不带清单）；非空池 = 固定句式
    /// + 逐行带引号题面（软约束出口——清单只在提示词面，门在节点级防复用池）。
    #[test]
    fn round_stem_avoidance_block_lists_round_prompts_and_empty_pool_adds_nothing() {
        assert_eq!(super::round_stem_avoidance_block(&[]), String::new());
        let block = super::round_stem_avoidance_block(&[
            "What is 6 + 6?".to_owned(),
            "  极限的定义是什么？  ".to_owned(),
        ]);
        assert!(block.contains("quiz round"), "清单句点名回合范围：{block}");
        assert!(block.contains("- \"What is 6 + 6?\""), "题库题入清单：{block}");
        assert!(
            block.contains("- \"极限的定义是什么？\""),
            "题面 trim 后入清单（不带池外空白）：{block}"
        );
    }

    /// 同干判定：换数题命中（复用防复用池同款阈值）；异考法不误伤；同干
    /// 命中取池内最佳（多命中时分数最高者胜）。
    #[test]
    fn round_same_stem_hit_detects_renumbered_stem_and_spares_new_angles() {
        let existing = "小明有3个苹果，又买了5个，现在一共有多少个苹果？";
        let renumbered = "小明有4个苹果，又买了6个，现在一共有多少个苹果？";
        let pool = vec![existing.to_owned()];
        let (hit, score) =
            super::round_same_stem_hit(renumbered, &pool).expect("换数题同干命中");
        assert_eq!(hit, existing);
        assert!(
            score >= crate::learning_graph::defnear::STEM_SIMILARITY_THRESHOLD,
            "命中分过阈值：{score:.3}"
        );
        let pool = vec!["极限的定义是什么？".to_owned()];
        assert!(
            super::round_same_stem_hit("用极限证明函数在一点连续需要哪些步骤？", &pool).is_none(),
            "异考法不命中（判回打回能力不削弱）"
        );
        assert!(super::round_same_stem_hit("   ", &pool).is_none(), "空题面不判");
        // 多命中取最佳：换数题（高分）压过弱近邻（低分命中）。
        let pool = vec![
            "用极限证明函数在一点连续需要哪些步骤？".to_owned(),
            "小明有5个苹果，又买了6个，现在一共有多少个苹果？".to_owned(),
        ];
        let (hit, _) = super::round_same_stem_hit(renumbered, &pool).expect("多命中取最佳");
        assert!(
            hit.contains("小明有5个苹果"),
            "最佳命中 = 分最高者：{hit}"
        );
    }

    /// 同干读数：进程内累计（冒烟读数行透出的 `variant_same_stem_hits`）。
    /// 读数是进程全局态——本测只取**增量**断言（不 reset，不与并行测试的
    /// reset/record 互相踩）。
    #[test]
    fn variant_readings_same_stem_hits_accumulate_as_a_delta() {
        let before = crate::generation::variant_readings::snapshot().same_stem_hits;
        let pool = ["小明有3个苹果，又买了5个，现在一共有多少个苹果？".to_owned()];
        let hit = super::round_same_stem_hit(
            "小明有4个苹果，又买了6个，现在一共有多少个苹果？",
            &pool,
        );
        assert!(hit.is_some(), "前置：换数题确实同干命中");
        crate::generation::variant_readings::record_same_stem_hit();
        assert_eq!(
            crate::generation::variant_readings::snapshot().same_stem_hits,
            before + 1,
            "一次同干命中 = 读数 +1"
        );
    }
}
