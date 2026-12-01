use super::*;
use super::open_judge::OpenJudgeInput;
use crate::conflict;

/// 课时进度的四态形态规则（原迁移 048 的表级 CHECK，ADR-0015 移到写路径）：
/// not_started 双空、in_progress 有起点无终点、completed 双全、skipped 无终点
/// （保留既有 in_progress 起点历史）。
fn validate_progress_shape(
    status: LessonStatus,
    started_at: Option<i64>,
    completed_at: Option<i64>,
) -> Result<(), AppError> {
    let shaped = match status {
        LessonStatus::NotStarted => started_at.is_none() && completed_at.is_none(),
        LessonStatus::InProgress => started_at.is_some() && completed_at.is_none(),
        LessonStatus::Completed => started_at.is_some() && completed_at.is_some(),
        LessonStatus::Skipped => completed_at.is_none(),
    };
    if shaped {
        Ok(())
    } else {
        Err(AppError::BadRequest(format!(
            "lesson progress shape is invalid for status '{}'",
            status.as_str()
        )))
    }
}

/// 跳过标记（sq3 R-a）：AI 批改题的响应载体 `{"skipped":true}`。落库面
/// 以 response_json 内的 marker 为准（信封 `$.response.skipped`，零迁移），
/// 消费面剔除统一走 [`attempt_not_skipped_sql`] 同一谓词。
pub(super) fn response_marks_skipped(response: &Value) -> bool {
    response.get("skipped").and_then(Value::as_bool) == Some(true)
}

/// 跳过 attempt 的固定反馈文案（落库面；前端按 skipped 态渲染双语说明，
/// 不渲染本字段——它是账本可读性 prose，不是学习者面文案）。
const SKIPPED_ATTEMPT_FEEDBACK: &str =
    "Skipped: this open question was not graded and is excluded from \
     weak-set/XP/memory accounting.";

/// 消费面剔除谓词（sq3 R-a 消费清单）：`alias` 是 learning_attempts 的
/// SQL 别名。skipped attempt（response marker 命中）不进任何作答统计——
/// 跳过 ≠ 作答 ≠ 失败。`json_extract` 对无 marker 行返回 NULL，
/// `COALESCE(…, 0) = 0` 保证历史行/普通作答行恒通过（`NOT (… = 1)` 会被
/// NULL 吞行，不可用）。
pub(super) fn attempt_not_skipped_sql(alias: &str) -> String {
    format!(
        "COALESCE(json_extract({alias}.response_json, '$.response.skipped'), 0) = 0"
    )
}

struct LessonProgressOutcome {
    result: &'static str,
    idempotent: bool,
    seeded: Option<usize>,
    settlement: Option<&'static str>,
    earned_xp: Option<i64>,
}

impl LearningService {

    pub async fn update_lesson_progress(
        &self,
        lesson_id: &LearningLessonId,
        user_id: &UserId,
        status: LessonStatus,
    ) -> Result<(), AppError> {
        let started = std::time::Instant::now();
        tracing::info!(
            target: "nomifun_learning",
            lesson = lesson_id.as_str(),
            status = status.as_str(),
            "lesson progress update start"
        );
        let mut course_id: Option<String> = None;
        match self
            .update_lesson_progress_inner(lesson_id, user_id, status, &mut course_id)
            .await
        {
            Ok(outcome) => {
                let elapsed_ms = started.elapsed().as_millis() as u64;
                let phase = (status == LessonStatus::Completed).then_some("post_commit");
                if outcome.idempotent {
                    tracing::warn!(
                        target: "nomifun_learning",
                        course = course_id.as_deref(),
                        lesson = lesson_id.as_str(),
                        status = status.as_str(),
                        result = outcome.result,
                        idempotent = true,
                        seeded = outcome.seeded,
                        settlement = outcome.settlement,
                        earned_xp = outcome.earned_xp,
                        phase,
                        elapsed_ms,
                        "lesson progress update finished"
                    );
                } else {
                    tracing::info!(
                        target: "nomifun_learning",
                        course = course_id.as_deref(),
                        lesson = lesson_id.as_str(),
                        status = status.as_str(),
                        result = outcome.result,
                        seeded = outcome.seeded,
                        settlement = outcome.settlement,
                        earned_xp = outcome.earned_xp,
                        phase,
                        elapsed_ms,
                        "lesson progress update finished"
                    );
                }
                Ok(())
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
                    course = course_id.as_deref(),
                    lesson = lesson_id.as_str(),
                    status = status.as_str(),
                    result,
                    details.kind = details_kind.as_deref(),
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    error = %error,
                    "lesson progress update failed"
                );
                Err(error)
            }
        }
    }

    async fn update_lesson_progress_inner(
        &self,
        lesson_id: &LearningLessonId,
        user_id: &UserId,
        status: LessonStatus,
        course_id_out: &mut Option<String>,
    ) -> Result<LessonProgressOutcome, AppError> {
        let enrollment_row: Option<(String, String)> = sqlx::query_as(
            "SELECT e.enrollment_id, e.course_id FROM learning_enrollments e \
             JOIN learning_modules m ON m.course_id = e.course_id \
             JOIN learning_lessons l ON l.module_id = m.module_id \
             WHERE e.user_id = ? AND l.lesson_id = ?",
        )
        .bind(user_id.as_str())
        .bind(lesson_id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?;
        let enrollment_id = match enrollment_row {
            Some((enrollment_id, course_id)) => {
                *course_id_out = Some(course_id);
                enrollment_id
            }
            // First progress write joins implicitly: progress rows are
            // grouped under the enrollment, so create it on demand.
            None => {
                let course_id: String = sqlx::query_scalar(
                    "SELECT m.course_id FROM learning_modules m \
                     JOIN learning_lessons l ON l.module_id = m.module_id \
                     WHERE l.lesson_id = ?",
                )
                .bind(lesson_id.as_str())
                .fetch_one(&self.pool)
                .await
                .map_err(internal)?;
                *course_id_out = Some(course_id.clone());
                let enrollment =
                    self.ensure_enrollment(&parse_id(course_id)?, user_id).await?;
                enrollment.as_str().to_owned()
            }
        };
        let existing_row: Option<(Option<i64>, String)> = sqlx::query_as(
            "SELECT started_at, status FROM learning_lesson_progress \
             WHERE enrollment_id = ? AND lesson_id = ?",
        )
        .bind(&enrollment_id)
        .bind(lesson_id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?;
        let (existing_started, previous_status) = match existing_row {
            Some((started_at, prev_status)) => (started_at, Some(prev_status)),
            None => (None, None),
        };
        // 已结算/已完成的课时不可再置跳过（pg4：跳过 = 自报已会且未学；
        // 已学完再置位是语义矛盾，也是「已学完 + 已跳过」双计的入口）。
        // 撤销跳过（Skipped → NotStarted）不受限；存量重叠走读侧自愈。
        if matches!(status, LessonStatus::Skipped) {
            let settled: Option<i64> = sqlx::query_scalar(
                "SELECT 1 FROM learning_xp_events \
                 WHERE user_id = ? AND node_id = ? AND kind = 'node-completed' LIMIT 1",
            )
            .bind(user_id.as_str())
            .bind(lesson_id.as_str())
            .fetch_optional(&self.pool)
            .await
            .map_err(internal)?;
            if previous_status.as_deref() == Some("completed") || settled.is_some() {
                return Err(conflict::conflict(
                    "这个课时已经学完，不需要跳过",
                    conflict::LESSON_ALREADY_SETTLED,
                ));
            }
        }
        let now = now_ms();
        let (started_at, completed_at) = match status {
            LessonStatus::NotStarted => (None, None),
            LessonStatus::InProgress => (Some(existing_started.unwrap_or(now)), None),
            LessonStatus::Completed => (Some(existing_started.unwrap_or(now)), Some(now)),
            // 跳过不伪造开始时间也不写 completed_at（CHECK 要求 skipped 的
            // completed_at 为 NULL）：保留已有的 in_progress 历史即可。
            LessonStatus::Skipped => (existing_started, None),
        };
        validate_progress_shape(status, started_at, completed_at)?;
        // 时区读取必须在 begin 之前（sf7）：事务内经 `&self.pool` 再取一条
        // 连接——单连接池会空等 acquire_timeout（默认 30s）后被
        // `tz_offset_minutes` 吞掉回默认值；生产 5 连接读旧快照无害，但
        // 事务内不走 pool 是硬规矩。
        let completing = status == LessonStatus::Completed;
        let tz_offset_minutes = if completing {
            Some(self.tz_offset_minutes().await)
        } else {
            None
        };
        // 课时完成三段——进度行、种卡、教新线账本——同一事务（sf7 R-a）：
        // 任一段失败三段皆不落（此前三段分立，中途失败留「已完成但无卡无
        // XP」半态）。首句即写，deferred 事务不经历先读后写的快照升级。
        let mut transaction = self.pool.begin().await.map_err(internal)?;
        sqlx::query(
            "INSERT INTO learning_lesson_progress \
             (enrollment_id, lesson_id, status, started_at, completed_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?) \
             ON CONFLICT(enrollment_id, lesson_id) DO UPDATE SET \
               status = excluded.status, started_at = excluded.started_at, \
               completed_at = excluded.completed_at, updated_at = excluded.updated_at",
        )
        .bind(&enrollment_id)
        .bind(lesson_id.as_str())
        .bind(status.as_str())
        .bind(started_at)
        .bind(completed_at)
        .bind(now)
        .execute(&mut *transaction)
        .await
        .map_err(internal)?;
        let (seeded, settlement_label, earned_xp, pending_grant) = match tz_offset_minutes {
            Some(tz_offset_minutes) => {
                // Completing a lesson admits its objective questions into the
                // review queue: seed one item per question due on the next review
                // day (idempotent).
                let enrollment = parse_id::<LearningEnrollmentId>(enrollment_id.clone())?;
                let seeded = seed_lesson_review_items(
                    &mut transaction,
                    &enrollment,
                    lesson_id,
                    now,
                    tz_offset_minutes,
                )
                .await?;
                // 教新线 XP 结算（j05，幂等锚 = 节点一次性）：完成即按 est 计价
                // 入 `learning_xp_events`，重复完成被锚吸收（不重复结算）。
                let outcome = self
                    .settle_node_completed(user_id, lesson_id, now, &mut transaction)
                    .await?;
                let label = outcome.label();
                let earned_xp = outcome.earned_xp();
                (Some(seeded), Some(label), earned_xp, outcome.into_grant())
            }
            None => (None, None, None, None),
        };
        transaction.commit().await.map_err(internal)?;
        // companion 桥在 commit 之后（sf7）：桥写另一个库，回滚后 companion
        // 已入账会双记；桥失败不回滚学习账。锚吸收 / 0 值 = 无过桥义务。
        if let Some(grant) = pending_grant {
            self.bridge_grant(&grant).await;
        }
        // 生长钩子（best-effort，ADR-0009 Amendment 1）：完成与跳过同为
        // satisfied，都会使就绪存量 −1——水位降到触发线以下就在后台补货。
        if matches!(status, LessonStatus::Completed | LessonStatus::Skipped) {
            self.maybe_kick_growth(user_id, lesson_id).await;
        }
        let idempotent = previous_status.as_deref() == Some(status.as_str())
            || (previous_status.is_none() && status == LessonStatus::NotStarted);
        let result = match status {
            LessonStatus::Completed => "completed",
            LessonStatus::Skipped => "skipped",
            LessonStatus::InProgress => "in_progress",
            LessonStatus::NotStarted if previous_status.as_deref() == Some("skipped") => {
                "unskipped"
            }
            LessonStatus::NotStarted => "reset",
        };
        Ok(LessonProgressOutcome {
            result,
            idempotent,
            seeded,
            settlement: settlement_label,
            earned_xp,
        })
    }

    pub async fn submit_attempt(
        &self,
        activity_id: &LearningActivityId,
        user_id: &UserId,
        response: Value,
        provider_id: Option<ProviderId>,
        model: Option<String>,
    ) -> Result<AttemptResult, AppError> {
        let row = sqlx::query(
            "SELECT a.kind, a.prompt, a.config_json, m.course_id, \
                    l.title AS lesson_title, l.summary AS lesson_summary \
             FROM learning_activities a \
             JOIN learning_lessons l ON l.lesson_id = a.lesson_id \
             JOIN learning_modules m ON m.module_id = l.module_id \
             WHERE a.activity_id = ?",
        )
        .bind(activity_id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?
        .ok_or_else(|| AppError::NotFound(format!("learning activity {activity_id}")))?;
        let kind_text: String = row.try_get("kind").map_err(internal)?;
        let kind = ActivityKind::try_from(kind_text.as_str()).map_err(AppError::Internal)?;
        let activity_prompt: String = row.try_get("prompt").map_err(internal)?;
        let config: StoredActivityConfig = serde_json::from_str(
            &row.try_get::<String, _>("config_json").map_err(internal)?,
        )
        .map_err(internal)?;
        // First attempt joins implicitly: attempts are grouped under the
        // enrollment, so create it on demand instead of requiring a join step.
        let course_id: LearningCourseId = parse_id(row.try_get("course_id").map_err(internal)?)?;
        let enrollment_id = self.ensure_enrollment(&course_id, user_id).await?;
        // AI-graded answers (reflection 0-1, open_question 0-10) are graded
        // by the LLM: the question itself plus its explanation (the
        // grounding, n4 D1(a)) and its lesson's title/summary ground the
        // grading prompt. AI grading is authoritative — the empty-answer
        // rejection is enforced here by the rule-based evaluator, and any
        // grading failure (unconfigured completer, call error, exhausted
        // retry budget, unparseable reply) surfaces as an error to the
        // learner. The old silent fallback passed every non-empty answer
        // with a score of 1.0, hiding grading failures behind a fake
        // success.
        // 跳过语义（sq3 R-a）：`{"skipped":true}` 只对 AI 批改题成立——
        // 客观题是防刷门语义（作答即判分，无跳过面），API 面自守不依赖
        // 前端自觉。跳过 = 零 LLM 调用、零判分，落库 score=0.0/passed=0
        // + response marker + 固定反馈（schema 零迁移）；消费面（薄弱集/
        // XP/记忆）按 marker 剔除。
        if response_marks_skipped(&response) && !kind.is_ai_graded() {
            return Err(AppError::BadRequest(format!(
                "{} questions do not accept the skipped marker",
                kind.as_str()
            )));
        }
        let skipped = kind.is_ai_graded() && response_marks_skipped(&response);
        let (score, feedback, missing_points, item_results) = if skipped {
            (0.0, SKIPPED_ATTEMPT_FEEDBACK.to_owned(), Vec::new(), Vec::new())
        } else if kind.is_ai_graded() {
            let answer = response.as_str().map(str::trim).unwrap_or_default();
            if answer.is_empty() {
                // Always rejected: the evaluator errors on empty responses.
                evaluate(kind, &config, &response)
                    .map(|(score, feedback, items)| (score, feedback, Vec::new(), items))?
            } else {
                let lesson_title: String = row.try_get("lesson_title").map_err(internal)?;
                let lesson_summary: String = row.try_get("lesson_summary").map_err(internal)?;
                if crate::switches::open_judge_enabled() {
                    // 新评审链（n5）：重试环 + 超时 + thinking json 通道 +
                    // 判底/缺失要点契约（机制面开关臂 on，缺省）。
                    let input = OpenJudgeInput {
                        kind,
                        prompt: &activity_prompt,
                        answer,
                        lesson_title: &lesson_title,
                        lesson_summary: &lesson_summary,
                        explanation: Some(&config.explanation),
                    };
                    // AI 批改是整体判分语义，无逐项（pf1）：item_results 恒空。
                    self.judge_answer(input, provider_id.as_ref(), model.as_deref())
                        .await
                        .map(|(score, feedback, missing)| (score, feedback, missing, Vec::new()))?
                } else {
                    // 旧路径对照臂（`NOMI_LEARNING_OPEN_JUDGE=off`）：单次
                    // 裸调、无重试无超时、`{score,feedback}` 两键解析、
                    // missing_points 语义缺席（恒空）。
                    let input = OpenJudgeInput {
                        kind,
                        prompt: &activity_prompt,
                        answer,
                        lesson_title: &lesson_title,
                        lesson_summary: &lesson_summary,
                        // 旧臂 (None, None) 保形：判底槽不装配，prompt 逐
                        // 字节保持旧形。
                        explanation: None,
                    };
                    let (score, feedback) = self
                        .grade_open_answer(input, provider_id.as_ref(), model.as_deref())
                        .await?;
                    (score, feedback, Vec::new(), Vec::new())
                }
            }
        } else {
            let (score, feedback, item_results) = evaluate(kind, &config, &response)?;
            (score, feedback, Vec::new(), item_results)
        };
        let passed = score >= 0.6;
        let attempt_id = LearningAttemptId::new();
        let now = now_ms();
        let mut transaction = self.pool.begin().await.map_err(internal)?;
        sqlx::query(
            "INSERT INTO learning_attempts \
             (attempt_id, enrollment_id, activity_id, response_json, score, passed, feedback, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(attempt_id.as_str())
        .bind(enrollment_id.as_str())
        .bind(activity_id.as_str())
        .bind(
            crate::envelope::write_envelope(
                crate::envelope::ATTEMPT_RESPONSE_SCHEMA_VERSION,
                &crate::envelope::ResponseDoc {
                    response: response.clone(),
                },
            )
            .map_err(internal)?,
        )
        .bind(score)
        .bind(passed)
        .bind(&feedback)
        .bind(now)
        .execute(&mut *transaction)
        .await
        .map_err(internal)?;
        transaction.commit().await.map_err(internal)?;

        Ok(AttemptResult {
            id: attempt_id,
            score,
            passed,
            feedback,
            // missing_points 走 API 层不落库（n4 D5/票面：零迁移）。
            missing_points,
            // 逐项结果（pf1）同走 API 层不落库：判分即产出，随提交响应
            // 透传；AI 批改题恒空，attempt 表零迁移。
            item_results,
            // 跳过语义（sq3）：响应面随 marker 透出，前端据此渲染已跳过态。
            skipped,
        })
    }

    /// LLM-grades an open answer (reflection 0-1, open_question 0-10) against
    /// the question itself and its lesson's topic (title + summary) — the
    /// LEGACY single-shot arm, kept verbatim as the mechanism-face
    /// comparison arm (`NOMI_LEARNING_OPEN_JUDGE=off`); the default arm is
    /// [`Self::judge_answer`] (retry ring + timeout + thinking json channel
    /// + grounding/missing-points contract). Grading input arrives as an
    /// [`OpenJudgeInput`] (Data Clumps 收口，评审裁定); the legacy
    /// `(None, None)` prompt shape (no grounding slot, no retry-feedback
    /// slot) is preserved verbatim. The model sees the exercise prompt, the
    /// learner's answer and the lesson context; it must reply with strict
    /// JSON `{ "score": f64, "feedback": string }`. open_question scores are
    /// reported on a 0-10 scale and normalized to 0-1 here (≥6 passes).
    /// Every failure (no completer, call error, unparseable reply) returns
    /// `Err` and is surfaced to the learner — AI grading is authoritative,
    /// so a broken grader must never masquerade as a passing answer.
    async fn grade_open_answer(
        &self,
        input: OpenJudgeInput<'_>,
        provider_id: Option<&ProviderId>,
        model: Option<&str>,
    ) -> Result<(f64, String), AppError> {
        let completer = self
            .course_completer
            .read()
            .map_err(|_| AppError::Internal("learning course completer lock poisoned".into()))?
            .clone()
            .ok_or_else(|| {
                conflict::conflict(
                    "AI answer grading is not configured",
                    conflict::CAPABILITY_NOT_CONFIGURED,
                )
            })?;
        let system = if input.kind == ActivityKind::OpenQuestion {
            OPEN_QUESTION_GRADING_SYSTEM
        } else {
            REFLECTION_GRADING_SYSTEM
        };
        // (None, None) = 旧臂不装配判底槽与回灌槽，prompt 逐字节保持旧形。
        let user = build_open_grading_prompt(
            input.kind,
            input.prompt,
            input.answer,
            input.lesson_title,
            input.lesson_summary,
            None,
            None,
        );
        let raw = completer
            .complete(
                provider_id.zip(model).map(|(id, model)| (id.as_str(), model)),
                system,
                &user,
                crate::generation::REFLECTION_GRADING_MAX_TOKENS,
            )
            .await?;
        let (score, feedback) = parse_open_grading(&raw)?;
        // open_question arrives on a 0-10 scale; normalize to 0-1 so
        // attempt storage stays on the shared scale (0.6 = pass).
        let normalized = if input.kind == ActivityKind::OpenQuestion {
            score / 10.0
        } else {
            score
        };
        Ok((normalized.clamp(0.0, 1.0), feedback))
    }

}

/// System prompt for AI reflection grading (LEGACY off-arm, kept verbatim
/// for `NOMI_LEARNING_OPEN_JUDGE=off`; the on-arm system lives in
/// service/open_judge.rs with the grounding semantics and the
/// missing_points contract): the model judges correctness and completeness
/// against the question itself and its lesson's topic, and replies with
/// strict JSON.
const REFLECTION_GRADING_SYSTEM: &str = r#"You are a strict but encouraging learning coach grading a learner's reflection answer for a course exercise.

Score the answer from 0.0 to 1.0 (0.6 is passing):
- Correctness: does the answer address what the question asks?
- Completeness: does it cover the key points the question is about?

Reply with ONLY one JSON object matching this shape:
{
  "score": 0.75,
  "feedback": "markdown text"
}
Rules:
- score must be a number between 0.0 and 1.0.
- feedback must be Markdown with two parts: (1) an evaluation of the answer, (2) concrete improvement suggestions.
- Write the feedback in the same language as the learner's answer.
- Output JSON only, without Markdown fences or commentary."#;

/// System prompt for AI open-question grading (LEGACY off-arm, kept
/// verbatim for `NOMI_LEARNING_OPEN_JUDGE=off`; the on-arm system lives in
/// service/open_judge.rs): a comprehensive-application question scored on a
/// 0-10 scale (≥6 passes), graded on lesson-topic coverage rather than a
/// single sub-point.
const OPEN_QUESTION_GRADING_SYSTEM: &str = r#"You are a strict but encouraging learning coach grading a learner's open-ended answer to a comprehensive course question.

Score the answer from 0.0 to 10.0 (6.0 is passing):
- Correctness: are the claims aligned with what the question asks, in the context of its lesson topic?
- Completeness: does the answer assemble the key points into a working whole?
- Application: does it show the learner can use the ideas, not just recite them?

Reply with ONLY one JSON object matching this shape:
{
  "score": 6.5,
  "feedback": "markdown text"
}
Rules:
- score must be a number between 0.0 and 10.0.
- feedback must be non-empty Markdown that helps the learner improve: what the answer conveys or misses against the expected key points, and how to close the gap.
- Write the feedback in the same language as the learner's answer.
- Output JSON only, without Markdown fences or commentary."#;

/// 存量题 explanation 为空的判底装配容错占位（n4 D1(a)：explanation 非空
/// 必填是生成期契约，历史行可能为空——空判底显式声明「以课时上下文为准」，
/// 评审不因判底缺席而哑火）。
pub(super) const EMPTY_GROUNDING_TEXT: &str = "(无：以课时上下文为准)";

/// Builds the user message for AI answer grading: the exercise prompt, the
/// learner's answer and the owning lesson's topic (title + summary) —
/// grading is grounded in the question and the lesson, never in a concept
/// list (ADR-0009: the per-course concept system is retired).
///
/// `explanation`（判底槽，n4 D1(a)）：`Some(text)` 装配题目自己的
/// explanation（空串装配 [`EMPTY_GROUNDING_TEXT`] 容错占位）；`None` =
/// 旧对照臂，不装配判底槽（prompt 逐字节保持旧形）。`retry_feedback`
/// （回灌槽，n4 D2 重试环）：`Some(reason)` 携带上一轮被拒原因；
/// `None` = 首轮/旧臂。
pub(super) fn build_open_grading_prompt(
    kind: ActivityKind,
    prompt: &str,
    answer: &str,
    lesson_title: &str,
    lesson_summary: &str,
    explanation: Option<&str>,
    retry_feedback: Option<&str>,
) -> String {
    let framing = if kind == ActivityKind::OpenQuestion {
        "Comprehensive question covering the whole lesson (score on the 0-10 scale):"
    } else {
        "Exercise prompt:"
    };
    let lesson_context = if lesson_summary.trim().is_empty() {
        format!("Lesson topic: {lesson_title}")
    } else {
        format!("Lesson topic: {lesson_title}\nLesson summary: {lesson_summary}")
    };
    let grounding_section = match explanation {
        None => String::new(),
        Some(text) => {
            let grounding = if text.trim().is_empty() {
                EMPTY_GROUNDING_TEXT
            } else {
                text
            };
            format!(
                "\n\nGrounding (the question's own explanation — what a correct answer must convey):\n{grounding}"
            )
        }
    };
    let retry_section = match retry_feedback {
        None => String::new(),
        Some(reason) => format!(
            "\n\nYour previous reply was rejected: {reason}\nFix the reported problem and reply again with ONLY the JSON object."
        ),
    };
    format!(
        "{framing}\n{prompt}\n\nLearner's answer:\n{answer}\n\n{lesson_context}{grounding_section}{retry_section}"
    )
}

/// Parses the strict-JSON grading reply into `(score, feedback)`. Extraction
/// reuses the generation parser so the habitual model mistakes — Markdown
/// fences, prose around the object, escaping errors, trailing commas — do
/// not silently drop the learner onto rule-based grading. Any shape
/// deviation returns `Err` so the caller degrades to rule-based grading.
fn parse_open_grading(raw: &str) -> Result<(f64, String), AppError> {
    #[derive(serde::Deserialize)]
    struct GradingReply {
        score: f64,
        feedback: String,
    }
    let reply: GradingReply = crate::generation::parse_json_object(raw).map_err(|error| {
        AppError::Internal(format!("unparseable answer grading reply: {error}"))
    })?;
    Ok((reply.score, reply.feedback))
}

/// Rule-based judge for objective kinds. Returns `(score, feedback,
/// item_results)` where `item_results` is the per-item correctness the
/// judge already knows, aligned with the kind's response shape (pf1):
/// matching per left-column row, ordering per position, and a single
/// element for the single-result kinds (choice/true_false/fill/numeric/
/// multi_choice whole-set). AI-graded kinds carry no items (empty vec) —
/// their grading is holistic. Shape errors surface as `Err` as before.
pub(super) fn evaluate(
    kind: ActivityKind,
    config: &StoredActivityConfig,
    response: &Value,
) -> Result<(f64, String, Vec<bool>), AppError> {
    // AI-graded kinds never enter this rule-based evaluator with a
    // meaningful score: reflection is graded by `grade_reflection`, and the
    // empty-response rejection for both AI-graded kinds is enforced here.
    if kind.is_ai_graded() {
        let correct = response
            .as_str()
            .is_some_and(|value| !value.trim().is_empty());
        if !correct {
            return Err(AppError::BadRequest(format!(
                "{} response must not be empty",
                kind.as_str()
            )));
        }
        // Unreachable in production: callers route AI-graded kinds to the
        // completer first and only fall back here for the empty check.
        return Ok((1.0, config.explanation.clone(), Vec::new()));
    }
    // Per-item correctness (pf1): judged positionally against the stored
    // answer. Positions past the stored answer are wrong (malformed shape
    // stays a binary 0 without panicking). Shared by the ordering / matching
    // / classify arms — one helper, one semantics (whole-correct = same
    // length AND every position equal).
    let positional_matches = |got: &[Value], want: &[Value]| -> (bool, Vec<bool>) {
        let item_results: Vec<bool> = got
            .iter()
            .enumerate()
            .map(|(index, item)| {
                want.get(index)
                    .is_some_and(|expected| item.as_str() == expected.as_str())
            })
            .collect();
        let correct = got.len() == want.len() && item_results.iter().all(|ok| *ok);
        (correct, item_results)
    };
    let (correct, item_results) = match kind {
        ActivityKind::SingleChoice => {
            let correct = response.as_str() == config.answer.as_str();
            (correct, vec![correct])
        }
        ActivityKind::TrueFalse => {
            let correct = response.as_bool() == config.answer.as_bool();
            (correct, vec![correct])
        }
        ActivityKind::Reflection | ActivityKind::OpenQuestion => unreachable!(
            "AI-graded kinds are handled above"
        ),
        ActivityKind::FillInBlank => {
            let Some(answer) = response.as_str().map(str::trim) else {
                return Err(AppError::BadRequest(
                    "fill_in_blank response must be a string".into(),
                ));
            };
            if answer.is_empty() {
                return Err(AppError::BadRequest(
                    "fill_in_blank response must not be empty".into(),
                ));
            }
            let correct = config.answer.as_array().is_some_and(|accepted| {
                accepted.iter().any(|candidate| {
                    candidate
                        .as_str()
                        .is_some_and(|text| text.trim().eq_ignore_ascii_case(answer))
                })
            });
            (correct, vec![correct])
        }
        // Order-insensitive selection: every picked option must be part of
        // the stored answer and every stored answer picked (exact set match).
        // Whole-set semantics → a single element (pf1 minimal shape).
        ActivityKind::MultiChoice => {
            let Some(picked) = response.as_array() else {
                return Err(AppError::BadRequest(
                    "multi_choice response must be an array of options".into(),
                ));
            };
            let Some(expected) = config.answer.as_array() else {
                return Err(AppError::Internal(
                    "multi_choice activity has a malformed stored answer".into(),
                ));
            };
            let normalize = |values: &[Value]| -> std::collections::HashSet<String> {
                values
                    .iter()
                    .filter_map(|value| value.as_str().map(|text| text.trim().to_owned()))
                    .collect()
            };
            let correct = normalize(picked) == normalize(expected);
            (correct, vec![correct])
        }
        // |response − answer| ≤ tol (tiny epsilon when tol is absent so
        // decimal answers are not punished for float representation).
        ActivityKind::Numeric => {
            let Some(value) = response.as_f64() else {
                return Err(AppError::BadRequest(
                    "numeric response must be a number".into(),
                ));
            };
            let Some(expected) = config.answer.as_f64() else {
                return Err(AppError::Internal(
                    "numeric activity has a malformed stored answer".into(),
                ));
            };
            let tol = config.tol.unwrap_or(1e-9).max(1e-9);
            let correct = (value - expected).abs() <= tol;
            (correct, vec![correct])
        }
        // Sequence equality over the presented items (the UI shuffles
        // `options` for display; the response is the learner's order).
        // Per-position correctness (pf1): which slot is misplaced is visible.
        ActivityKind::Ordering => {
            let Some(sequence) = response.as_array() else {
                return Err(AppError::BadRequest(
                    "ordering response must be an array of items in order".into(),
                ));
            };
            let Some(expected) = config.answer.as_array() else {
                return Err(AppError::Internal(
                    "ordering activity has a malformed stored answer".into(),
                ));
            };
            let (correct, item_results) = positional_matches(sequence, expected);
            (correct, item_results)
        }
        // Right-column values aligned with the left column (options).
        // Per-row correctness (pf1): which row is mismatched is visible.
        ActivityKind::Matching => {
            let Some(alignment) = response.as_array() else {
                return Err(AppError::BadRequest(
                    "matching response must be an array aligned with the left column".into(),
                ));
            };
            let Some(expected) = config.answer.as_array() else {
                return Err(AppError::Internal(
                    "matching activity has a malformed stored answer".into(),
                ));
            };
            let (correct, item_results) = positional_matches(alignment, expected);
            (correct, item_results)
        }
        // classify（pf2 判别题）：逐对象类别精确比对——类别是短规范标签
        // （校验闸已断近重复空间），逐位置比对公平。逐对象结果（pf1）：哪
        // 个对象归错类可见，与 matching 同构。
        ActivityKind::Classify => {
            let Some(alignment) = response.as_array() else {
                return Err(AppError::BadRequest(
                    "classify response must be an array aligned with the objects".into(),
                ));
            };
            let Some(expected) = config.answer.as_array() else {
                return Err(AppError::Internal(
                    "classify activity has a malformed stored answer".into(),
                ));
            };
            let (correct, item_results) = positional_matches(alignment, expected);
            (correct, item_results)
        }
    };
    let score = if correct { 1.0 } else { 0.0 };
    let feedback = if correct {
        config.explanation.clone()
    } else if config.explanation.is_empty() {
        "Try again and retrieve the governing concept before answering.".into()
    } else {
        config.explanation.clone()
    };
    Ok((score, feedback, item_results))
}

/// Rates a review item `again` on a wrong/forgotten answer: reschedules the
/// item (FSRS only — per-course mastery states are retired, ADR-0009). Items
/// only exist after their lesson was completed, so the row is guaranteed to
/// be present.
pub(super) async fn update_mastery_and_review(
    transaction: &mut Transaction<'_, Sqlite>,
    review_id: &LearningReviewItemId,
    rating: ReviewRating,
    now: i64,
    settings: &SchedulerSettings,
) -> Result<(), AppError> {
    let current = sqlx::query(
        "SELECT stability_days, difficulty, review_count, lapse_count, last_reviewed_at \
         FROM learning_review_items WHERE review_item_id = ?",
    )
    .bind(review_id.as_str())
    .fetch_one(&mut **transaction)
    .await
    .map_err(internal)?;
    let next = schedule_review(
        now,
        current.try_get("stability_days").map_err(internal)?,
        current.try_get("difficulty").map_err(internal)?,
        current.try_get("review_count").map_err(internal)?,
        current.try_get("lapse_count").map_err(internal)?,
        current.try_get("last_reviewed_at").map_err(internal)?,
        rating,
        settings,
    )?;
    sqlx::query(
        "UPDATE learning_review_items SET due_at = ?, stability_days = ?, difficulty = ?, \
         review_count = ?, lapse_count = ?, last_reviewed_at = ?, updated_at = ? \
         WHERE review_item_id = ?",
    )
    .bind(next.due_at)
    .bind(next.stability_days)
    .bind(next.difficulty)
    .bind(next.review_count)
    .bind(next.lapse_count)
    .bind(now)
    .bind(now)
    .bind(review_id.as_str())
    .execute(&mut **transaction)
    .await
    .map_err(internal)?;
    Ok(())
}

/// Creates one review item per objective question of a lesson when the learner
/// completes it, due on the next review day. Each question carries its own
/// memory curve. Existing items keep their schedule untouched.
/// pf5 注册表派生（消费点⑥）：`review_eligible=false` 的 deprecated 活动
/// （首例 matching）不种卡——给永不抽出的活动种卡 = due 徽标虚高 + 死卡堆
/// 积。客观题轨不变（AI 批改题仍不入队列）；清单从 ActivityKind::ALL ×
/// capability 方法派生，不手写题型串。
async fn seed_lesson_review_items(
    transaction: &mut Transaction<'_, Sqlite>,
    enrollment_id: &LearningEnrollmentId,
    lesson_id: &LearningLessonId,
    now: i64,
    tz_offset_minutes: i32,
) -> Result<usize, AppError> {
    let reviewable_sql = ActivityKind::ALL
        .iter()
        .filter(|kind| kind.is_objective() && kind.review_eligible())
        .map(|kind| format!("'{}'", kind.as_str()))
        .collect::<Vec<_>>()
        .join(", ");
    let activity_ids: Vec<String> = sqlx::query_scalar(&format!(
        "SELECT activity_id FROM learning_activities \
         WHERE lesson_id = ? AND kind IN ({reviewable_sql}) \
         ORDER BY position, activity_id"
    ))
    .bind(lesson_id.as_str())
    .fetch_all(&mut **transaction)
    .await
    .map_err(internal)?;
    let mut seeded = 0usize;
    for activity_id in activity_ids {
        if ensure_review_item(transaction, enrollment_id, &activity_id, now, tz_offset_minutes)
            .await?
        {
            seeded += 1;
        }
    }
    Ok(seeded)
}

/// Creates the initial review item for one objective question, due at the
/// start of the next review day (02:00 local). Existing items keep their
/// schedule untouched: in-course attempts never reschedule, only the review
/// queue does. 种卡幂等显式化（三轮 t3）：已存在 = 跳过（幂等）；插入冲突
/// （并发种卡的 UNIQUE(enrollment_id, activity_id) 违约）= fail loud 而非
/// 静默吞掉——种卡是一次性事实，静默重置会污染调度。返回本次是否新建了卡。
pub(super) async fn ensure_review_item(
    transaction: &mut Transaction<'_, Sqlite>,
    enrollment_id: &LearningEnrollmentId,
    activity_id: &str,
    now: i64,
    tz_offset_minutes: i32,
) -> Result<bool, AppError> {
    let exists: Option<String> = sqlx::query_scalar(
        "SELECT review_item_id FROM learning_review_items \
         WHERE enrollment_id = ? AND activity_id = ?",
    )
    .bind(enrollment_id.as_str())
    .bind(activity_id)
    .fetch_optional(&mut **transaction)
    .await
    .map_err(internal)?;
    if exists.is_some() {
        return Ok(false);
    }
    let review_item_id = LearningReviewItemId::new().into_string();
    let inserted = sqlx::query(
        "INSERT INTO learning_review_items \
         (review_item_id, enrollment_id, activity_id, due_at, stability_days, difficulty, \
          review_count, lapse_count, last_reviewed_at, updated_at) \
         VALUES (?, ?, ?, ?, 0, 5.0, 0, 0, NULL, ?)",
    )
    .bind(&review_item_id)
    .bind(enrollment_id.as_str())
    .bind(activity_id)
    .bind(first_review_due_at(now, tz_offset_minutes))
    .bind(now)
    .execute(&mut **transaction)
    .await;
    if let Err(error) = inserted {
        // 并发种卡撞 UNIQUE：显式冲突错误（fail loud），不伪装成功也不重置。
        if error
            .as_database_error()
            .is_some_and(|db| db.message().contains("UNIQUE"))
        {
            return Err(AppError::Conflict(format!(
                "review item for activity {activity_id} already exists (concurrent seeding)"
            )));
        }
        return Err(internal(error));
    }
    // Synthetic marker row: the card exists from this moment, but seeding
    // is not an answer — it never counts as a push, and memory statistics
    // and optimizer training exclude it (review log rating_source rules).
    let user_id: String = sqlx::query_scalar(
        "SELECT user_id FROM learning_enrollments WHERE enrollment_id = ?",
    )
    .bind(enrollment_id.as_str())
    .fetch_one(&mut **transaction)
    .await
    .map_err(internal)?;
    sqlx::query(
        "INSERT INTO learning_review_log \
         (log_id, user_id, source, item_id, rating, rating_source, elapsed_days, \
          stability_before, difficulty_before, r_pred, review_day, created_at, algo) \
         VALUES (?, ?, 'course', ?, 0, 'synthetic', 0, NULL, NULL, NULL, ?, ?, NULL)",
    )
    .bind(generate_id())
    .bind(&user_id)
    .bind(&review_item_id)
    .bind(review_day_number(now, tz_offset_minutes))
    .bind(now)
    .execute(&mut **transaction)
    .await
    .map_err(internal)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::validate_progress_shape;
    use crate::models::LessonStatus;

    /// 四态形态规则（原 048 表级 CHECK）逐条钉住：合法四态 + 非法四样。
    #[test]
    fn progress_shape_rules_cover_four_lesson_states() {
        assert!(validate_progress_shape(LessonStatus::NotStarted, None, None).is_ok());
        assert!(validate_progress_shape(LessonStatus::InProgress, Some(1), None).is_ok());
        assert!(validate_progress_shape(LessonStatus::Completed, Some(1), Some(2)).is_ok());
        assert!(validate_progress_shape(LessonStatus::Skipped, None, None).is_ok());
        assert!(validate_progress_shape(LessonStatus::Skipped, Some(1), None).is_ok());

        assert!(validate_progress_shape(LessonStatus::NotStarted, Some(1), None).is_err());
        assert!(validate_progress_shape(LessonStatus::InProgress, None, None).is_err());
        assert!(validate_progress_shape(LessonStatus::Completed, Some(1), None).is_err());
        assert!(validate_progress_shape(LessonStatus::Skipped, Some(1), Some(2)).is_err());
    }
}
