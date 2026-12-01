use super::*;

use crate::settle::{
    validate_settlement, Settlement, DEFAULT_DAILY_XP_GOAL, QUIZ_TRIGGER_SETTLEMENTS,
};

/// companion 桥接缝（j05，二轮 g1「统一账」）：学习结算落账后把净入账同步
/// 授予 companion 账户。实现方（组合根）负责事件 id 幂等去重与 companion
/// 归属解析；**companion 写失败不回滚学习账**——`learning_xp_events` 是学习
/// 线真相，companion 余额允许滞后。缺省（测试/CLI/无伙伴花名册）无桥，只落
/// 学习账。
#[async_trait::async_trait]
pub trait CompanionXpSink: Send + Sync {
    /// 幂等授予一笔已落账结算的净入账；`Ok` = 已受理（含"重复事件忽略"）。
    async fn grant_learning_xp(&self, event_id: &str, delta_xp: i64) -> Result<(), AppError>;
}

/// 提交后待过桥的 companion 授予（sf7）：[`LearningService::record_settlement`]
/// 在事务内**新入账且净入账非零**时交还调用方；调用方必须在事务 commit
/// **之后**经 [`LearningService::bridge_grant`] 过桥。桥写的是另一个库
/// （companion `memory.db`）——回滚后 companion 已入账、重试用新
/// `generate_id()` 会双记，所以过桥义务绝不进事务。
#[derive(Debug)]
pub(super) struct PendingGrant {
    event_id: String,
    delta_xp: i64,
}

/// 账本写在调用方事务内的生效方式（[`LearningService::record_settlement`]
/// 的返回）。
#[derive(Debug)]
pub(super) enum SettlementOutcome {
    /// 幂等锚已存在：重复结算（重复完成 / 同卡同日重推 / 同日折叠）被
    /// 吸收——零写入、零过桥义务。
    Absorbed,
    /// 新入账：`earned_xp` 如实携带（0 值事件也落账、不过桥）；`grant` 仅在
    /// 净入账非零时存在。
    Recorded {
        earned_xp: i64,
        grant: Option<PendingGrant>,
    },
}

impl SettlementOutcome {
    /// 折叠成过桥义务：锚吸收与新入账的 0 值事件都是 `None`。
    pub(super) fn into_grant(self) -> Option<PendingGrant> {
        match self {
            Self::Absorbed => None,
            Self::Recorded { grant, .. } => grant,
        }
    }

    /// 结构化日志用结果标签。
    pub(super) fn label(&self) -> &'static str {
        match self {
            Self::Absorbed => "absorbed",
            Self::Recorded { .. } => "recorded",
        }
    }

    /// 新入账的净值；被锚吸收时为 `None`。
    pub(super) fn earned_xp(&self) -> Option<i64> {
        match self {
            Self::Absorbed => None,
            Self::Recorded { earned_xp, .. } => Some(*earned_xp),
        }
    }
}

/// `SQLITE_BUSY_SNAPSHOT` 的扩展结果码（`SQLITE_BUSY | (2 << 8)`；sqlx 的
/// `DatabaseError::code` 给的就是扩展码）。
const SQLITE_BUSY_SNAPSHOT: &str = "517";

/// 结算链事务内的 DB 错误映射（sf7 R4）：三条结算链都是 deferred 事务，
/// 事务内先读后写、其间另有连接提交会得 `SQLITE_BUSY_SNAPSHOT`——busy
/// handler 对它不生效，即时失败。这不是数据性失败，重试即可：映射成可
/// 重试的 409（Conflict）而非 500；不引入 `BEGIN IMMEDIATE`（全仓零使用
/// 的新模式）。其它数据库错误照旧 `internal`。当前三条链的事务首句都是
/// 写语句（见各调用点），正常路径到不了这个错——映射挂在账本写点与回合
/// 行写点上作安全网：将来若有人把读挪到它们前面，落败方拿到的是可重试
/// 的 409 而不是 500。
pub(super) fn settlement_db_error(error: sqlx::Error) -> AppError {
    let busy_snapshot = error
        .as_database_error()
        .and_then(|database_error| database_error.code())
        .is_some_and(|code| code == SQLITE_BUSY_SNAPSHOT);
    if busy_snapshot {
        return AppError::Conflict(
            "learning settlement lost a concurrent write; retry".into(),
        );
    }
    internal(error)
}

impl LearningService {

    /// 注入 companion 桥（组合根接线，接线期一次性）。缺省无桥。
    pub fn set_companion_xp_sink(&self, sink: Arc<dyn CompanionXpSink>) {
        *self
            .companion_xp_sink
            .write()
            .expect("learning companion xp sink lock poisoned") = Some(sink);
    }

    /// 教新线结算（node-completed）：课时（图节点即课时）完成。基数 = est
    /// 分钟（j01 命名：DB 列保留 `estimated_minutes`）；授予阶梯按本课时的
    /// 客观题作答事实（distinct activity 口径：有作答 = answered，有通过
    /// 作答 = passed）。幂等锚 `node:{lesson_id}`（节点一次性事实——重复
    /// 完成不重复结算，重学员走复习线计价）。全部读写走调用方的事务
    /// （sf7：与进度行、种卡同生共死）；返回提交后的过桥义务。
    pub(super) async fn settle_node_completed(
        &self,
        user_id: &UserId,
        lesson_id: &LearningLessonId,
        now: i64,
        transaction: &mut Transaction<'_, Sqlite>,
    ) -> Result<SettlementOutcome, AppError> {
        let row = sqlx::query(
            "SELECT l.estimated_minutes, m.course_id \
             FROM learning_lessons l \
             JOIN learning_modules m ON m.module_id = l.module_id \
             WHERE l.lesson_id = ?",
        )
        .bind(lesson_id.as_str())
        .fetch_optional(&mut **transaction)
        .await
        .map_err(internal)?
        .ok_or_else(|| AppError::NotFound(format!("lesson {lesson_id}")))?;
        let base_est: i64 = row.try_get("estimated_minutes").map_err(internal)?;
        let course_id: String = row.try_get("course_id").map_err(internal)?;
        let enrollment_id: Option<String> = sqlx::query_scalar(
            "SELECT enrollment_id FROM learning_enrollments \
             WHERE user_id = ? AND course_id = ?",
        )
        .bind(user_id.as_str())
        .bind(&course_id)
        .fetch_optional(&mut **transaction)
        .await
        .map_err(internal)?;
        // 客观题总数只看课时；作答数按报名口径（无报名 = 零作答）。
        // n4 D6 对称修复：分子分母同筛客观题——AI-graded 题型（开放题/
        // reflection）双侧剔除出 node XP ratio。修复前 answered/passed
        // 子查询不过滤题型：开放题 passed 抬分子不进分母，ratio 被虚抬
        // （Trimmed 可被抬成 Full）。行为变化记 n5 对照卡。
        let total_questions: i64 = sqlx::query_scalar(&format!(
            "SELECT COUNT(*) FROM learning_activities \
             WHERE lesson_id = ? AND kind IN ({OBJECTIVE_KIND_SQL_LIST})"
        ))
        .bind(lesson_id.as_str())
        .fetch_one(&mut **transaction)
        .await
        .map_err(internal)?;
        let (answered, passed) = match &enrollment_id {
            Some(enrollment_id) => {
                let answered: i64 = sqlx::query_scalar(&format!(
                    "SELECT COUNT(DISTINCT activity_id) FROM learning_attempts \
                     WHERE enrollment_id = ? AND activity_id IN \
                       (SELECT activity_id FROM learning_activities \
                         WHERE lesson_id = ? AND kind IN ({OBJECTIVE_KIND_SQL_LIST}))"
                ))
                .bind(enrollment_id)
                .bind(lesson_id.as_str())
                .fetch_one(&mut **transaction)
                .await
                .map_err(internal)?;
                let passed: i64 = sqlx::query_scalar(&format!(
                    "SELECT COUNT(DISTINCT activity_id) FROM learning_attempts \
                     WHERE enrollment_id = ? AND passed = 1 AND activity_id IN \
                       (SELECT activity_id FROM learning_activities \
                         WHERE lesson_id = ? AND kind IN ({OBJECTIVE_KIND_SQL_LIST}))"
                ))
                .bind(enrollment_id)
                .bind(lesson_id.as_str())
                .fetch_one(&mut **transaction)
                .await
                .map_err(internal)?;
                (answered, passed)
            }
            None => (0, 0),
        };
        let settlement = Settlement::settle_node(base_est, total_questions, answered, passed);
        self.record_settlement(
            &mut **transaction,
            user_id,
            &course_id,
            Some(lesson_id.as_str()),
            "node-completed",
            &settlement,
            "lesson-progress",
            &format!("node:{lesson_id}"),
            now,
        )
        .await
    }

    /// 复习线结算（review-completed）：一次真实推进（调度面确实移动）。
    /// 基数 = max(题型当量, REVIEW_MIN_MINUTES)；授予按作答得分（自评 again
    /// = 承认遗忘 0 分）。幂等锚 `review:{course|custom}:{item_id}:{学习日}`
    /// ——同卡同学习日只结算一笔（推送门折叠保证同日只推进一次，锚兜底）。
    /// 账本写入走调用方的事务（sf7：与 FSRS 推进同生共死）；返回提交后的
    /// 过桥义务。
    pub(super) async fn settle_review_push(
        &self,
        user_id: &UserId,
        source: ReviewSource,
        item_id: &str,
        kind: ActivityKind,
        course_id: Option<&LearningCourseId>,
        node_id: Option<&LearningLessonId>,
        correct: bool,
        now: i64,
        tz_offset_minutes: i32,
        transaction: &mut Transaction<'_, Sqlite>,
    ) -> Result<SettlementOutcome, AppError> {
        let settlement = Settlement::settle_review(kind, if correct { 1.0 } else { 0.0 });
        let course_segment = match course_id {
            Some(course_id) => course_id.to_string(),
            None => "custom".to_string(),
        };
        let anchor = format!(
            "review:{course_segment}:{item_id}:{}",
            review_day_number(now, tz_offset_minutes)
        );
        self.record_settlement(
            &mut **transaction,
            user_id,
            course_id.map(|id| id.as_str()).unwrap_or_default(),
            node_id.map(|id| id.as_str()),
            "review-completed",
            &settlement,
            match source {
                ReviewSource::Course => "review-course",
                ReviewSource::Custom => "review-custom",
            },
            &anchor,
            now,
        )
        .await
    }

    /// 账本的唯一写点（sf7 事务化）：条款先入（违约即错误，绝不写表），
    /// INSERT OR IGNORE 兜幂等锚。接受执行器——调用方把自己的事务传进来，
    /// 账本写入随调用方的事务同生共死；`rows_affected()` 就是「新入账还是
    /// 被锚吸收」的唯一判据。**本函数不过桥**：净入账非零的新入账以
    /// [`PendingGrant`] 交还，由调用方在 commit 之后兑现。
    pub(super) async fn record_settlement<'e, E>(
        &self,
        executor: E,
        user_id: &UserId,
        course_id: &str,
        node_id: Option<&str>,
        kind: &str,
        settlement: &Settlement,
        origin: &str,
        anchor: &str,
        now: i64,
    ) -> Result<SettlementOutcome, AppError>
    where
        E: sqlx::Executor<'e, Database = Sqlite>,
    {
        let started = std::time::Instant::now();
        let course_field = (!course_id.is_empty()).then_some(course_id);
        tracing::info!(
            target: "nomifun_learning",
            phase = "in_tx",
            kind,
            origin,
            anchor,
            course = course_field,
            node = node_id,
            "xp settlement start"
        );
        if let Err(message) = validate_settlement(kind, settlement) {
            let error = AppError::Internal(format!("settlement clause: {message}"));
            tracing::warn!(
                target: "nomifun_learning",
                phase = "in_tx",
                kind,
                origin,
                anchor,
                course = course_field,
                node = node_id,
                earned_xp = settlement.earned_xp,
                xp_bonus = settlement.xp_bonus,
                basis = settlement.basis.as_str(),
                result = "failed",
                elapsed_ms = started.elapsed().as_millis() as u64,
                error = %error,
                "xp settlement failed"
            );
            return Err(error);
        }
        let event_id = generate_id();
        let result = match sqlx::query(
            "INSERT OR IGNORE INTO learning_xp_events \
             (event_id, user_id, ts, course_id, node_id, kind, earned_xp, xp_bonus, \
              basis, ratio, origin, anchor) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&event_id)
        .bind(user_id.as_str())
        .bind(now)
        .bind(course_field)
        .bind(node_id)
        .bind(kind)
        .bind(settlement.earned_xp)
        .bind(settlement.xp_bonus)
        .bind(settlement.basis.as_str())
        .bind(settlement.ratio)
        .bind(origin)
        .bind(anchor)
        .execute(executor)
        .await
        .map_err(settlement_db_error)
        {
            Ok(result) => result,
            Err(error) => {
                let details_kind = crate::conflict::error_kind(&error);
                tracing::warn!(
                    target: "nomifun_learning",
                    phase = "in_tx",
                    kind,
                    origin,
                    anchor,
                    course = course_field,
                    node = node_id,
                    earned_xp = settlement.earned_xp,
                    xp_bonus = settlement.xp_bonus,
                    basis = settlement.basis.as_str(),
                    result = "failed",
                    details.kind = details_kind.as_deref(),
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    error = %error,
                    "xp settlement failed"
                );
                return Err(error);
            }
        };
        if result.rows_affected() == 0 {
            // 幂等锚已存在：重复结算（重复完成/同卡同日重推）锚吸收为 info，
            // 事务相位同标 in_tx。
            tracing::info!(
                target: "nomifun_learning",
                phase = "in_tx",
                kind,
                origin,
                anchor,
                course = course_field,
                node = node_id,
                earned_xp = settlement.earned_xp,
                xp_bonus = settlement.xp_bonus,
                basis = settlement.basis.as_str(),
                result = "absorbed",
                elapsed_ms = started.elapsed().as_millis() as u64,
                "xp settlement finished"
            );
            return Ok(SettlementOutcome::Absorbed);
        }
        let has_grant = settlement.earned_xp != 0;
        tracing::info!(
            target: "nomifun_learning",
            phase = "in_tx",
            event_id = %event_id,
            kind,
            origin,
            anchor,
            course = course_field,
            node = node_id,
            earned_xp = settlement.earned_xp,
            xp_bonus = settlement.xp_bonus,
            basis = settlement.basis.as_str(),
            result = "recorded",
            has_grant,
            elapsed_ms = started.elapsed().as_millis() as u64,
            "xp settlement finished"
        );
        Ok(SettlementOutcome::Recorded {
            earned_xp: settlement.earned_xp,
            // 0 值事件只落账不过桥。
            grant: has_grant.then(|| PendingGrant {
                event_id,
                delta_xp: settlement.earned_xp,
            }),
        })
    }

    /// Best-effort 桥调用（**只能在事务 commit 之后**，见
    /// [`PendingGrant`]）；无桥（测试/CLI）或有桥失败都只记日志——
    /// 「桥失败不回滚学习账」：`learning_xp_events` 是学习线真相，companion
    /// 余额允许滞后。
    pub(super) async fn bridge_grant(&self, grant: &PendingGrant) {
        let sink = self
            .companion_xp_sink
            .read()
            .ok()
            .and_then(|guard| guard.clone());
        let Some(sink) = sink else {
            return;
        };
        let started = std::time::Instant::now();
        match sink.grant_learning_xp(&grant.event_id, grant.delta_xp).await {
            Ok(()) => {
                tracing::info!(
                    target: "nomifun_learning",
                    phase = "post_commit",
                    event_id = %grant.event_id,
                    delta_xp = grant.delta_xp,
                    result = "granted",
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    "companion xp bridge grant finished"
                );
            }
            Err(error) => {
                let details_kind = crate::conflict::error_kind(&error);
                tracing::warn!(
                    target: "nomifun_learning",
                    phase = "post_commit",
                    event_id = %grant.event_id,
                    delta_xp = grant.delta_xp,
                    result = "failed",
                    details.kind = details_kind.as_deref(),
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    error = %error,
                    "companion xp bridge grant failed; learning ledger stays authoritative"
                );
            }
        }
    }

    /// 日 XP 目标（应用设置 `learning.dailyXpGoal`，缺省 40；写侧拒绝
    /// 1..=1000 之外，读侧越界值回退缺省）。
    pub(super) async fn daily_xp_goal(&self) -> i64 {
        let Ok(row) = sqlx::query_scalar::<_, String>(
            "SELECT value FROM client_preferences WHERE key = 'learning.dailyXpGoal'",
        )
        .fetch_optional(&self.pool)
        .await
        else {
            return DEFAULT_DAILY_XP_GOAL;
        };
        match row {
            Some(value) => serde_json::from_str::<Value>(&value)
                .ok()
                .and_then(|parsed| parsed.as_i64())
                .filter(|goal| (1..=1000).contains(goal))
                .unwrap_or(DEFAULT_DAILY_XP_GOAL),
            None => DEFAULT_DAILY_XP_GOAL,
        }
    }

    /// XP 读数（两把尺同源回放、互不换算）：今日 XP + 日目标（努力尺），
    /// 结算节点/总节点/剩余 est/ETA（进度尺，现存且启用、剔 skipped 同筛
    /// ——c1：f2 课程卡分母决议补齐消费面，跳过可逆、unskip 回尺）。纯
    /// 投影，零新状态——ETA 绝不回写。
    pub async fn xp_reading(&self, user_id: &UserId) -> Result<XpReading, AppError> {
        let now = now_ms();
        let tz_offset_minutes = self.tz_offset_minutes().await;
        let review_day = review_day_number(now, tz_offset_minutes);
        let day_start = review_day_start_utc(now, tz_offset_minutes);
        // 回望面：保留墓碑课贡献，不过滤（ADR-0017）。
        let today_xp: i64 = sqlx::query_scalar(
            "SELECT COALESCE(SUM(earned_xp), 0) FROM learning_xp_events \
             WHERE user_id = ? AND ts >= ?",
        )
        .bind(user_id.as_str())
        .bind(day_start)
        .fetch_one(&self.pool)
        .await
        .map_err(internal)?;
        let goal = self.daily_xp_goal().await;

        // 进度尺：分子分母同筛「现存且启用，剔 skipped」（ADR-0017 前瞻面
        // 共享口径 + c1/f2 分母决议：已归档 enabled = 0 与已删除墓碑的
        // 课程都不进尺，当前被跳过的课时不进分母也不计剩余；历史面日历
        // 不过筛）。进度行按报名归属过滤（enrollment → user）——与课程卡
        // f2 skipped 子查询同形状，多用户库下他人进度不越尺。「现存且
        // 启用」段收编共享片段 COURSE_ARRANGEMENT_JOIN（单源实现，报名行
        // 别名 `e` 恰合片段依赖；谓词随片段落 JOIN ON，内连接与 WHERE
        // 等价）。
        let enabled_scope = format!(
            "SELECT e.course_id FROM learning_enrollments e \
             {COURSE_ARRANGEMENT_JOIN} \
             WHERE e.user_id = ?"
        );
        let skipped_clause = skipped_not_settled_clause("p");
        let skipped_scope = format!(
            "SELECT p.lesson_id \
             {SKIPPED_LESSON_FILTER} \
             WHERE e.user_id = ? AND p.status = 'skipped' \
               {skipped_clause}"
        );
        let total_nodes: i64 = sqlx::query_scalar(&format!(
            "SELECT COUNT(*) FROM learning_lessons l \
             JOIN learning_modules m ON m.module_id = l.module_id \
             WHERE m.course_id IN ({enabled_scope}) \
               AND l.lesson_id NOT IN ({skipped_scope})"
        ))
        .bind(user_id.as_str())
        .bind(user_id.as_str())
        .bind(user_id.as_str())
        .fetch_one(&self.pool)
        .await
        .map_err(internal)?;
        let settled_nodes: i64 = sqlx::query_scalar(&format!(
            "SELECT COUNT(DISTINCT node_id) FROM learning_xp_events \
             WHERE user_id = ? AND kind = 'node-completed' \
               AND node_id IS NOT NULL \
               AND course_id IN ({enabled_scope}) \
               AND node_id NOT IN ({skipped_scope})"
        ))
        .bind(user_id.as_str())
        .bind(user_id.as_str())
        .bind(user_id.as_str())
        .bind(user_id.as_str())
        .fetch_one(&self.pool)
        .await
        .map_err(internal)?;
        let remaining_est: i64 = sqlx::query_scalar(&format!(
            "SELECT COALESCE(SUM(l.estimated_minutes), 0) FROM learning_lessons l \
             JOIN learning_modules m ON m.module_id = l.module_id \
             WHERE m.course_id IN ({enabled_scope}) \
               AND l.lesson_id NOT IN ({skipped_scope}) \
               AND l.lesson_id NOT IN (SELECT node_id FROM learning_xp_events \
                 WHERE user_id = ? AND kind = 'node-completed' AND node_id IS NOT NULL)"
        ))
        .bind(user_id.as_str())
        .bind(user_id.as_str())
        .bind(user_id.as_str())
        .bind(user_id.as_str())
        .fetch_one(&self.pool)
        .await
        .map_err(internal)?;

        // ETA：过去 7 个学习日的日均 XP 为步伐（同量纲：1 XP = 1 est 分钟），
        // pace_xp 照实透出供前端披露步伐基数。步伐近零（周 XP 低于地板）
        // 时 eta_days 如实返回 null——巨大天数不直出（2026-11-17 真机实证：
        // 周 XP ≈ 16 直出 191 天），由前端降级为「暂无步伐」；绝不回写。
        let pace_window_start = day_start - 6 * 86_400_000;
        let week_xp: i64 = sqlx::query_scalar(
            "SELECT COALESCE(SUM(earned_xp), 0) FROM learning_xp_events \
             WHERE user_id = ? AND ts >= ?",
        )
        .bind(user_id.as_str())
        .bind(pace_window_start)
        .fetch_one(&self.pool)
        .await
        .map_err(internal)?;
        let pace = week_xp as f64 / 7.0;
        let pace_xp = pace.round() as i64;
        let eta_days = if remaining_est <= 0 {
            // 学完（有课且无剩余）= 0 天；空账（无课）没有 ETA 可言。
            (total_nodes > 0).then_some(0)
        } else if week_xp < XP_PACE_MIN_WEEK_XP {
            // 低步伐（含零步伐）：天数直出只会是几十上百天的噪声 → null。
            None
        } else {
            Some((remaining_est as f64 / pace).ceil() as i64)
        };

        Ok(XpReading {
            review_day,
            today_xp,
            goal,
            goal_achieved: today_xp >= goal,
            settled_nodes,
            total_nodes,
            remaining_est,
            eta_days,
            pace_xp,
        })
    }

    /// XP 日历：恒 `weeks × 7` 桶含零桶、末桶 = 今日（学习日 02:00 翻转），
    /// 负账如实出桶，不过课程筛。
    pub async fn xp_calendar(
        &self,
        user_id: &UserId,
        weeks: i64,
    ) -> Result<XpCalendar, AppError> {
        let weeks = weeks.clamp(1, 53);
        let now = now_ms();
        let tz_offset_minutes = self.tz_offset_minutes().await;
        let today = review_day_number(now, tz_offset_minutes);
        let bucket_count = weeks * 7;
        // 拉取覆盖整个窗口（外加一天缓冲吸收 02:00 翻转）的事件，按学习日
        // 聚合净入账。
        let window_start = review_day_start_utc(now, tz_offset_minutes)
            - i64::from(bucket_count - 1) * 86_400_000
            - 86_400_000;
        let rows = sqlx::query(
            "SELECT earned_xp, ts FROM learning_xp_events \
             WHERE user_id = ? AND ts >= ? ORDER BY ts",
        )
        .bind(user_id.as_str())
        .bind(window_start)
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        let mut by_day: HashMap<i64, i64> = HashMap::new();
        for row in rows {
            let earned_xp: i64 = row.try_get("earned_xp").map_err(internal)?;
            let ts: i64 = row.try_get("ts").map_err(internal)?;
            *by_day
                .entry(review_day_number(ts, tz_offset_minutes))
                .or_insert(0) += earned_xp;
        }
        let days = (0..bucket_count)
            .map(|offset| {
                let review_day = shift_review_day(today, offset + 1 - bucket_count);
                XpCalendarDay {
                    review_day,
                    xp: by_day.get(&review_day).copied().unwrap_or(0),
                }
            })
            .collect();
        Ok(XpCalendar {
            weeks,
            tz_offset: tz_offset_minutes,
            days,
        })
    }

    /// quiz 触发计数（q1 纯读投影，零新存储）：N = 距该课程**上次
    /// quiz 结算**之后的 `node-completed` 数（learnhub
    /// `settlements_since_last_quiz` 同语义——追加序为权威，账本 rowid 序
    /// 即追加序；复习/quiz 账不推进触发进度，quiz 结算或空计划顺延
    /// （sf11 R-b：`quiz-skipped` 同款复位）即清零重新积累）。
    /// 票面 COUNT 差公式（node − quiz）只在「每次积累满 K 必 quiz」的纪律
    /// 性使用下与本语义一致；quiz 后不满 K 的场景差公式会误报 due，故取
    /// 参考实码语义。
    pub(super) async fn quiz_settled_count(
        &self,
        user_id: &UserId,
        course_id: &str,
    ) -> Result<i64, AppError> {
        Ok(self.quiz_settled_nodes(user_id, course_id).await?.len() as i64)
    }

    /// quiz 触发节点清单（q2 选题输入）：与 [`Self::quiz_settled_count`]
    /// 同语义，返回**追加序**（先学先测）的节点 id——q2 载体按它出题。
    pub(super) async fn quiz_settled_nodes(
        &self,
        user_id: &UserId,
        course_id: &str,
    ) -> Result<Vec<String>, AppError> {
        let rows: Vec<String> = sqlx::query_scalar(&format!(
            "SELECT e.node_id FROM learning_xp_events e \
             WHERE e.user_id = ? AND e.course_id = ? AND e.kind = 'node-completed' \
             {QUIZ_SETTLED_SINCE_LAST_QUIZ} \
             ORDER BY e.rowid",
        ))
        .bind(user_id.as_str())
        .bind(course_id)
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        Ok(rows)
    }

    /// 每课程 N/K 读数（`GET /courses/{id}/quiz/progress`；读数面非门禁）。
    /// 课程不在（未建或已删墓碑）= NotFound；归档课保留读数但 `due=false`
    /// （恢复后按自然时间回来，与聚合 overview 的启用态口径一致）。
    pub async fn quiz_progress(
        &self,
        user_id: &UserId,
        course_id: &LearningCourseId,
    ) -> Result<QuizProgressView, AppError> {
        let liveness = self.course_liveness(course_id).await?;
        if liveness == super::learning_graph::CourseLiveness::Missing {
            return Err(AppError::NotFound(format!("learning course {course_id}")));
        }
        let settled_count = self
            .quiz_settled_count(user_id, course_id.as_str())
            .await?;
        let (trigger_count, due) = quiz_reading(settled_count);
        Ok(QuizProgressView {
            settled_count,
            trigger_count,
            due: due && liveness == super::learning_graph::CourseLiveness::Live,
        })
    }

    /// 首页检测聚合（u7，`GET /api/learning/quiz/overview`；读数面非门禁）：
    /// 启用未删且 settled_count > 0 的课程列表，due 优先、课程名次之；
    /// 无符合课程返回空数组。触发口径与 [`Self::quiz_progress`] 逐字同源——
    /// [`Self::quiz_settled_nodes`] 的 NOT EXISTS 语义原样上移进 WHERE，再
    /// 按课程聚合成单条 SQL（一次扫描出全列表，免逐课程往返）；课程筛走
    /// 「现存且启用」段（deleted_at IS NULL AND enabled = 1，review.rs
    /// due_reviews 同口径）。形态无关：聚合不读 course_kind。
    /// settled_count = 命中行数（COUNT(*)，非 DISTINCT——与
    /// quiz_settled_count 的清单 len 同语义）。
    pub async fn quiz_overview(
        &self,
        user_id: &UserId,
    ) -> Result<Vec<QuizOverviewCourse>, AppError> {
        let rows = sqlx::query(&format!(
            "SELECT e.course_id, c.title, COUNT(*) AS settled_count \
             FROM learning_xp_events e \
             JOIN learning_courses c ON c.course_id = e.course_id \
               AND c.deleted_at IS NULL AND c.enabled = 1 \
             WHERE e.user_id = ? AND e.kind = 'node-completed' \
             {QUIZ_SETTLED_SINCE_LAST_QUIZ} \
             GROUP BY e.course_id, c.title",
        ))
        .bind(user_id.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(internal)?;
        let mut courses = Vec::with_capacity(rows.len());
        for row in rows {
            let settled_count: i64 = row.try_get("settled_count").map_err(internal)?;
            let (trigger_count, due) = quiz_reading(settled_count);
            courses.push(QuizOverviewCourse {
                course_id: parse_id(row.try_get::<String, _>("course_id").map_err(internal)?)?,
                title: row.try_get("title").map_err(internal)?,
                settled_count,
                trigger_count,
                due,
            });
        }
        // due 优先、课程名次之（Rust 端排序：字节序 UTF-8，与断言同源可钉）。
        courses.sort_by(|a, b| b.due.cmp(&a.due).then_with(|| a.title.cmp(&b.title)));
        Ok(courses)
    }
}

/// quiz 触发口径共享 SQL 片段（u6 修复消重）：「距上次 quiz 结算之后的
/// node-completed」判定——[`LearningService::quiz_settled_nodes`] 与
/// [`LearningService::quiz_overview`] 原本各写一份逐字相同的 NOT EXISTS
/// 段，抽共享 const 保证改一处即两处；插值前后 SQL 逐字节等价（parity
/// 测试不动）。
///
/// sf11 R-b：复位事件扩为 `kind IN ('quiz-completed','quiz-skipped')`——
/// 空计划顺延（quiz.rs 空计划分支落的 `quiz-skipped`）也要清零重新积累，
/// 否则纯阅读课 start 恒 409、触发计数永不复位、徽章永挂。其余账本读面
/// 逐面核实无需改：`xp_reading` / 日历 / 打卡 / 课程卡是 SUM 或
/// node-completed 计数——顺延事件 Trimmed 恰 0，SUM 加 0、日历 0 值不
/// 显色、不进节点面；校准读回合表不读账本；跳过置位认 node-completed 且
/// node_id 精确匹配，顺延事件 node_id 空不误伤。**迁移 `070` 的「kind
/// 三线」注释因此过时**（迁移文件校验和不可改）——第四线 `quiz-skipped`
/// （Trimmed 恰 0、anchor `quiz-skip:{course}:{node}`、node_id 空）以本
/// 注释为记录。
const QUIZ_SETTLED_SINCE_LAST_QUIZ: &str = "AND e.node_id IS NOT NULL \
   AND NOT EXISTS (SELECT 1 FROM learning_xp_events q \
     WHERE q.user_id = e.user_id AND q.course_id = e.course_id \
       AND q.kind IN ('quiz-completed', 'quiz-skipped') AND q.rowid > e.rowid)";

/// ETA 步伐地板（c1/R-d，起步值待校准）：近 7 个学习日 XP 总和低于此值 =
/// 无有效学习节奏（日均 < 5 XP，约为缺省日目标 40 的 1/8、不足半条最小
/// 课时 est 10 的结算）——此时「剩 est ÷ 日均」直出只会是几十上百天的
/// 噪声（2026-11-17 真机实证：周 XP ≈ 16 → 直出 191 天），eta_days 返回
/// null 由前端降级为「暂无步伐」。pace_xp 披露不受地板影响（照实透出）。
const XP_PACE_MIN_WEEK_XP: i64 = 35;

/// N/K 读数公共段（u6 修复消重）：trigger_count 恒等于触发阈值常量、
/// due = settled ≥ 阈值——quiz_progress 与 quiz_overview 两处同源赋值。
fn quiz_reading(settled_count: i64) -> (i64, bool) {
    (
        QUIZ_TRIGGER_SETTLEMENTS,
        settled_count >= QUIZ_TRIGGER_SETTLEMENTS,
    )
}

/// 学习日（YYYYMMDD）平移 `delta` 天（真实日历运算，跨月跨年正确）。
fn shift_review_day(review_day: i64, delta: i64) -> i64 {
    let date = chrono::NaiveDate::from_ymd_opt(
        (review_day / 10_000) as i32,
        ((review_day / 100) % 100) as u32,
        (review_day % 100) as u32,
    )
    .and_then(|date| date.checked_add_signed(chrono::Duration::days(delta)));
    match date {
        Some(date) => {
            i64::from(date.year()) * 10_000 + i64::from(date.month()) * 100 + i64::from(date.day())
        }
        // 窗口越出日历表示（理论不可达：53 周 ≈ 一年）：原样返回。
        None => review_day,
    }
}
