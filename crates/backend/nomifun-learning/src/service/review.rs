use super::*;

impl LearningService {

    /// Due reviews for the user's review queue. When `course_ids` are given,
    /// the queue is scoped to those courses and admits every queued review
    /// item (not only due ones) so a dedicated course-review session can
    /// serve cards the learner still has pending. Custom questions never
    /// belong to a course and are excluded from course-scoped queues.
    ///
    /// `due_only` narrows a course-scoped queue to items whose due time has
    /// passed; the main review entry always uses it. `orphan` adds
    /// learner-authored questions that belong to no course; with an empty
    /// `course_ids` list it restricts the queue to those questions only.
    /// `tags` keeps only items whose question itself carries at least one of
    /// the given tag names.
    ///
    /// `node_ids` (u9 R2) narrows the queue to the given lesson nodes — the
    /// scoped weak-node review session fetches exactly the supplier set and
    /// never hands out the whole queue. It implies a course scope (custom
    /// questions belong to no node and are excluded), while remaining
    /// course-agnostic on its own so cross-course supplier nodes stay
    /// reachable (the soft gate ranks suppliers across courses).
    pub async fn due_reviews(
        &self,
        user_id: &UserId,
        limit: i64,
        course_ids: &[LearningCourseId],
        due_only: bool,
        orphan: bool,
        tags: &[String],
        node_ids: &[LearningLessonId],
    ) -> Result<Vec<DueReview>, AppError> {
        let limit = limit.clamp(1, 100);
        let now = now_ms();
        let settings = self.scheduler_settings().await;
        // Ranking quality: the forgettability order is computed over a wider
        // due-ordered window than the requested page, then truncated.
        let fetch_limit = (limit * 4).min(500);
        // 安排面收窄（前瞻可行动面，ADR-0017 单源口径）：只服务现存且启用
        // 的课程——已归档（enabled = 0）与已删除（墓碑）的课程卡都不再出队
        // （共享片段 COURSE_ARRANGEMENT_JOIN 收编）；回望历史面不过筛。已出
        // 卡的单卡入口（review_entry）不在此列，作答提交不因归档失败。
        // pf5 注册表派生：review_eligible=false 的题型（首例 deprecated
        // matching）不再出队——排除清单从 ActivityKind::ALL × capability
        // 方法派生（不手写题型串）。种卡面已同步跳过 deprecated（消费点
        // ⑥），本闸兜住 pf5 前已种下的存量卡（行保留、账本零触碰，只是不
        // 出队）；自拟题（custom questions）不在本查询的 activities join
        // 面上，不受注册表约束。
        let review_ineligible_sql = ActivityKind::ALL
            .iter()
            .filter(|kind| !kind.review_eligible())
            .map(|kind| format!("'{}'", kind.as_str()))
            .collect::<Vec<_>>()
            .join(", ");
        let base = format!(
            "SELECT r.review_item_id, r.enrollment_id, e.course_id, c.title AS course_title, \
                    r.activity_id, a.kind, a.prompt, a.config_json, \
                    l.title AS lesson_title, m.title AS module_title, \
                    r.due_at, r.stability_days, r.difficulty, r.review_count, r.lapse_count, \
                    r.last_reviewed_at, r.edit_pending_at, r.edit_note \
             FROM learning_review_items r \
             JOIN learning_enrollments e ON e.enrollment_id = r.enrollment_id \
             {COURSE_ARRANGEMENT_JOIN} \
             JOIN learning_activities a ON a.activity_id = r.activity_id \
             JOIN learning_lessons l ON l.lesson_id = a.lesson_id \
             JOIN learning_modules m ON m.module_id = l.module_id \
             WHERE e.user_id = ? AND r.archived_at IS NULL AND r.edit_pending_at IS NULL \
             AND a.kind NOT IN ({review_ineligible_sql})"
        );
        // Course reviews: scoped by one or more courses (all queued, or due
        // only when requested), by lesson nodes (u9 weak-set sessions), or
        // by tag names attached to the question. A pure orphan queue skips
        // course reviews entirely.
        let rows = if orphan && course_ids.is_empty() && node_ids.is_empty() {
            Vec::new()
        } else {
            let mut sql = base;
            if !course_ids.is_empty() {
                let placeholders = vec!["?"; course_ids.len()].join(", ");
                sql.push_str(&format!(" AND e.course_id IN ({placeholders})"));
            }
            if !node_ids.is_empty() {
                let placeholders = vec!["?"; node_ids.len()].join(", ");
                sql.push_str(&format!(" AND l.lesson_id IN ({placeholders})"));
            }
            if due_only {
                sql.push_str(" AND r.due_at <= ?");
            }
            if !tags.is_empty() {
                let placeholders = vec!["?"; tags.len()].join(", ");
                sql.push_str(&format!(
                    " AND EXISTS (SELECT 1 FROM learning_question_tags qt \
                     JOIN learning_tags lt ON lt.tag_id = qt.tag_id \
                     WHERE qt.question_id = r.activity_id AND qt.source = 'course' \
                     AND lt.name IN ({placeholders}))"
                ));
            }
            sql.push_str(" ORDER BY r.due_at, r.review_item_id LIMIT ?");
            let mut query = sqlx::query(&sql).bind(user_id.as_str());
            for course_id in course_ids {
                query = query.bind(course_id.as_str());
            }
            for node_id in node_ids {
                query = query.bind(node_id.as_str());
            }
            if due_only {
                query = query.bind(now);
            }
            for tag in tags {
                query = query.bind(tag);
            }
            query.bind(fetch_limit).fetch_all(&self.pool).await.map_err(internal)?
        };
        // Each row is one review item = one question card: the item's own
        // activity is the card's question, so every question (including
        // fill-in-the-blank) joins the queue with its own schedule.
        let mut reviews = Vec::new();
        for row in rows {
            let review_id: LearningReviewItemId =
                parse_id(row.try_get("review_item_id").map_err(internal)?)?;
            let enrollment_id: LearningEnrollmentId =
                parse_id(row.try_get("enrollment_id").map_err(internal)?)?;
            let activity_id: LearningActivityId =
                parse_id(row.try_get("activity_id").map_err(internal)?)?;
            let kind_text: String = row.try_get("kind").map_err(internal)?;
            let config: StoredActivityConfig = serde_json::from_str(
                &row.try_get::<String, _>("config_json").map_err(internal)?,
            )
            .map_err(internal)?;
            let course_id: Option<String> = row.try_get("course_id").map_err(internal)?;
            reviews.push(DueReview {
                id: review_id,
                source: ReviewSource::Course,
                enrollment_id: Some(enrollment_id),
                course_id: match &course_id {
                    Some(value) => Some(parse_id(value.clone())?),
                    None => None,
                },
                course_title: row.try_get("course_title").map_err(internal)?,
                module_title: Some(row.try_get("module_title").map_err(internal)?),
                lesson_title: Some(row.try_get("lesson_title").map_err(internal)?),
                question: ReviewQuestion {
                    activity_id: Some(activity_id),
                    kind: ActivityKind::try_from(kind_text.as_str())
                        .map_err(|message| AppError::BadRequest(message))?,
                    prompt: row.try_get("prompt").map_err(internal)?,
                    options: config.options,
                    matches: config.matches,
                },
                due_at: row.try_get("due_at").map_err(internal)?,
                stability_days: row.try_get("stability_days").map_err(internal)?,
                difficulty: row.try_get("difficulty").map_err(internal)?,
                review_count: row.try_get("review_count").map_err(internal)?,
                lapse_count: row.try_get("lapse_count").map_err(internal)?,
                r: compute_card_r(
                    row.try_get("review_count").map_err(internal)?,
                    row.try_get("stability_days").map_err(internal)?,
                    row.try_get("last_reviewed_at").map_err(internal)?,
                    now,
                    &settings,
                ),
                edit_pending: row
                    .try_get::<Option<i64>, _>("edit_pending_at")
                    .map_err(internal)?
                    .is_some(),
                edit_note: row.try_get("edit_note").map_err(internal)?,
            });
        }
        // Learner-authored custom questions carry their own schedule and join
        // the same queue without any course context. They are excluded when
        // specific courses or nodes are selected without the orphan flag; a
        // node scope implies exclusion for the same reason — custom questions
        // belong to no lesson, so they can never match a weak-node set. The
        // orphan filter alone or together with courses adds exactly those
        // questions.
        if (orphan || course_ids.is_empty()) && node_ids.is_empty() {
            let mut sql = String::from(
                "SELECT q.custom_question_id, q.kind, q.prompt, q.config_json, q.due_at, \
                        q.stability_days, q.difficulty, q.review_count, q.lapse_count, \
                        q.last_reviewed_at, q.edit_pending_at, q.edit_note \
                 FROM learning_custom_questions q \
                 WHERE q.user_id = ? AND q.due_at <= ? AND q.archived_at IS NULL AND q.edit_pending_at IS NULL",
            );
            if !tags.is_empty() {
                let placeholders = vec!["?"; tags.len()].join(", ");
                sql.push_str(&format!(
                    " AND EXISTS (SELECT 1 FROM learning_question_tags qt \
                     JOIN learning_tags lt ON lt.tag_id = qt.tag_id \
                     WHERE qt.question_id = q.custom_question_id AND qt.source = 'custom' \
                       AND lt.name IN ({placeholders}))"
                ));
            }
            sql.push_str(" ORDER BY q.due_at, q.custom_question_id LIMIT ?");
            let mut query = sqlx::query(&sql).bind(user_id.as_str()).bind(now);
            for tag in tags {
                query = query.bind(tag);
            }
            let custom_rows = query
                .bind(fetch_limit)
                .fetch_all(&self.pool)
                .await
                .map_err(internal)?;
            for row in custom_rows {
                let config: StoredActivityConfig = serde_json::from_str(
                    &row.try_get::<String, _>("config_json").map_err(internal)?,
                )
                .map_err(internal)?;
                let kind_text: String = row.try_get("kind").map_err(internal)?;
                reviews.push(DueReview {
                    id: parse_id(row.try_get::<String, _>("custom_question_id").map_err(internal)?)?,
                    source: ReviewSource::Custom,
                    enrollment_id: None,
                    course_id: None,
                    course_title: None,
                    module_title: None,
                    lesson_title: None,
                    question: ReviewQuestion {
                        activity_id: None,
                        kind: ActivityKind::try_from(kind_text.as_str())
                            .map_err(|message| AppError::BadRequest(message))?,
                        prompt: row.try_get("prompt").map_err(internal)?,
                        options: config.options,
                        matches: config.matches,
                    },
                    due_at: row.try_get("due_at").map_err(internal)?,
                    stability_days: row.try_get("stability_days").map_err(internal)?,
                    difficulty: row.try_get("difficulty").map_err(internal)?,
                    review_count: row.try_get("review_count").map_err(internal)?,
                    lapse_count: row.try_get("lapse_count").map_err(internal)?,
                    r: compute_card_r(
                        row.try_get("review_count").map_err(internal)?,
                        row.try_get("stability_days").map_err(internal)?,
                        row.try_get("last_reviewed_at").map_err(internal)?,
                        now,
                        &settings,
                    ),
                    edit_pending: row
                        .try_get::<Option<i64>, _>("edit_pending_at")
                        .map_err(internal)?
                        .is_some(),
                    edit_note: row.try_get("edit_note").map_err(internal)?,
                });
            }
        }
        // Forgettability ranking: ascending predicted-recall buckets of five
        // percentage points (most-at-risk first), easier cards first inside
        // a bucket, then due time and item id as stable tiebreakers. Cards
        // without a memory state sort last.
        let bucket = |r: Option<f64>| r.map_or(i64::MAX, recall_bucket);
        reviews.sort_by(|a, b| {
            bucket(a.r)
                .cmp(&bucket(b.r))
                .then_with(|| {
                    a.difficulty
                        .partial_cmp(&b.difficulty)
                        .unwrap_or(Ordering::Equal)
                })
                .then_with(|| a.due_at.cmp(&b.due_at))
                .then_with(|| a.id.cmp(&b.id))
        });
        reviews.truncate(limit as usize);
        Ok(reviews)
    }

    /// Management view over every review item of the user, enriched with
    /// course context and the objective activity used for review.
    /// Items whose course row was deleted stay listed as orphans.
    pub async fn question_entries(
        &self,
        user_id: &UserId,
        course_id: Option<&LearningCourseId>,
        state: Option<&str>,
        search: Option<&str>,
    ) -> Result<Vec<QuestionEntry>, AppError> {
        let now = now_ms();
        let search = search.map(|value| value.trim().to_lowercase());
        let mut entries = Vec::new();

        // Course questions: one row per objective activity, enriched with the
        // review item when one exists for this enrollment.
        // Rows without an item are `unlearned`: the lesson was never
        // completed, so nothing entered the review queue yet. A row whose own
        // lesson is not completed yet is also `unlearned` even when the
        // activity already has a review item: the review queue only admits
        // questions seeded by their completed lesson, so showing a
        // due/scheduled state here would make the counts disagree with the
        // queue.
        let base = format!("SELECT a.activity_id, a.kind, a.prompt, a.config_json, \
                           e.course_id, c.title AS course_title, \
                           p.status AS lesson_status, \
                           ri.review_item_id, ri.due_at, ri.stability_days, ri.difficulty, \
                           ri.review_count, ri.lapse_count, ri.last_reviewed_at, ri.updated_at, \
                           ri.archived_at, ri.edit_pending_at, ri.edit_note \
                    FROM learning_activities a \
                    JOIN learning_lessons l ON l.lesson_id = a.lesson_id \
                    JOIN learning_modules m ON m.module_id = l.module_id \
                    JOIN learning_enrollments e ON e.course_id = m.course_id AND e.user_id = ? \
                    LEFT JOIN learning_courses c ON c.course_id = e.course_id \
                    LEFT JOIN learning_lesson_progress p \
                      ON p.lesson_id = a.lesson_id AND p.enrollment_id = e.enrollment_id \
                    LEFT JOIN learning_review_items ri \
                      ON ri.enrollment_id = e.enrollment_id AND ri.activity_id = a.activity_id \
                    WHERE a.kind IN ({OBJECTIVE_KIND_SQL_LIST})");
        let rows = match course_id {
            Some(course_id) => sqlx::query(&format!("{base} AND e.course_id = ? LIMIT 1000"))
                .bind(user_id.as_str())
                .bind(course_id.as_str())
                .fetch_all(&self.pool)
                .await,
            None => sqlx::query(&format!("{base} LIMIT 1000"))
                .bind(user_id.as_str())
                .fetch_all(&self.pool)
                .await,
        }
        .map_err(internal)?;
        let mut course_ids_for_tags = Vec::with_capacity(rows.len());
        for row in rows {
            let review_item_id: Option<String> =
                row.try_get("review_item_id").map_err(internal)?;
            let review_count: i64 = row
                .try_get::<Option<i64>, _>("review_count")
                .map_err(internal)?
                .unwrap_or(0);
            let due_at: Option<i64> = row.try_get("due_at").map_err(internal)?;
            // Aligned with the review queue: only questions whose own lesson is
            // completed can be served, so anything else stays `unlearned`.
            let lesson_completed =
                row.try_get::<Option<String>, _>("lesson_status")
                    .map_err(internal)?
                    .as_deref()
                    == Some("completed");
            let archived = row
                .try_get::<Option<i64>, _>("archived_at")
                .map_err(internal)?
                .is_some();
            let edit_pending = row
                .try_get::<Option<i64>, _>("edit_pending_at")
                .map_err(internal)?
                .is_some();
            let entry_state = if archived {
                "archived"
            } else if review_item_id.is_none() || !lesson_completed {
                "unlearned"
            } else if review_count == 0 {
                "new"
            } else if due_at.is_some_and(|value| value <= now) {
                "due"
            } else {
                "scheduled"
            };
            // "edit_pending" is a cross-cutting filter: keep any state as long
            // as the card carries a pending edit intent.
            if let Some(filter) = &state {
                if *filter == "edit_pending" {
                    if !edit_pending {
                        continue;
                    }
                } else if *filter != entry_state {
                    continue;
                }
            }
            let kind_text: String = row.try_get("kind").map_err(internal)?;
            let prompt: String = row.try_get("prompt").map_err(internal)?;
            if let Some(keyword) = &search {
                if !prompt.to_lowercase().contains(keyword) {
                    continue;
                }
            }
            let config: StoredActivityConfig = serde_json::from_str(
                &row.try_get::<String, _>("config_json").map_err(internal)?,
            )
            .map_err(internal)?;
            let course_id_raw: Option<String> = row.try_get("course_id").map_err(internal)?;
            let activity_id: String = row.try_get("activity_id").map_err(internal)?;
            course_ids_for_tags.push(activity_id.clone());
            entries.push(QuestionEntry {
                source: ReviewSource::Course,
                question_id: activity_id,
                review_item_id: match review_item_id {
                    Some(value) => Some(parse_id(value)?),
                    None => None,
                },
                state: entry_state.to_string(),
                course_id: match course_id_raw {
                    Some(value) => Some(parse_id(value)?),
                    None => None,
                },
                course_title: row.try_get("course_title").map_err(internal)?,
                question_kind: Some(
                    ActivityKind::try_from(kind_text.as_str())
                        .map_err(|message| AppError::BadRequest(message))?,
                ),
                prompt: Some(prompt),
                options: config.options.clone(),
                answer: Some(config.answer.clone()),
                distractors: config.distractors.clone(),
                explanation: Some(config.explanation.clone()),
                due_at,
                overdue: due_at.is_some_and(|value| value <= now),
                stability_days: row
                    .try_get::<Option<f64>, _>("stability_days")
                    .map_err(internal)?
                    .unwrap_or(0.0),
                difficulty: row
                    .try_get::<Option<f64>, _>("difficulty")
                    .map_err(internal)?
                    .unwrap_or(5.0),
                review_count,
                lapse_count: row
                    .try_get::<Option<i64>, _>("lapse_count")
                    .map_err(internal)?
                    .unwrap_or(0),
                last_reviewed_at: row.try_get("last_reviewed_at").map_err(internal)?,
                updated_at: row
                    .try_get::<Option<i64>, _>("updated_at")
                    .map_err(internal)?
                    .unwrap_or(0),
                tags: Vec::new(),
                edit_pending: row
                    .try_get::<Option<i64>, _>("edit_pending_at")
                    .map_err(internal)?
                    .is_some(),
                edit_note: row.try_get("edit_note").map_err(internal)?,
            });
        }
        if !course_ids_for_tags.is_empty() {
            let tag_ids: Vec<&str> =
                course_ids_for_tags.iter().map(String::as_str).collect();
            let tags_by_question =
                self.question_tags_for("course", &tag_ids).await?;
            for entry in &mut entries {
                if let Some(tags) = tags_by_question.get(&entry.question_id) {
                    entry.tags = tags.clone();
                }
            }
        }

        // Learner-authored custom questions; they are never course-scoped.
        if course_id.is_none() {
            let custom_rows = sqlx::query(
                "SELECT q.custom_question_id, q.kind, q.prompt, q.config_json, q.due_at, \
                        q.stability_days, q.difficulty, q.review_count, q.lapse_count, \
                        q.last_reviewed_at, q.updated_at, \
                        q.archived_at, q.edit_pending_at, q.edit_note \
                 FROM learning_custom_questions q \
                 WHERE q.user_id = ? LIMIT 500",
            )
            .bind(user_id.as_str())
            .fetch_all(&self.pool)
            .await
            .map_err(internal)?;
            let mut custom_ids_for_tags = Vec::new();
            for row in custom_rows {
                let review_count: i64 = row.try_get("review_count").map_err(internal)?;
                let due_at: i64 = row.try_get("due_at").map_err(internal)?;
                let archived = row
                    .try_get::<Option<i64>, _>("archived_at")
                    .map_err(internal)?
                    .is_some();
                let edit_pending = row
                    .try_get::<Option<i64>, _>("edit_pending_at")
                    .map_err(internal)?
                    .is_some();
                let entry_state = if archived {
                    "archived"
                } else if review_count == 0 {
                    "new"
                } else if due_at <= now {
                    "due"
                } else {
                    "scheduled"
                };
                // "edit_pending" is a cross-cutting filter: keep any state as
                // long as the card carries a pending edit intent.
                if let Some(filter) = &state {
                    if *filter == "edit_pending" {
                        if !edit_pending {
                            continue;
                        }
                    } else if *filter != entry_state {
                        continue;
                    }
                }
                let kind_text: String = row.try_get("kind").map_err(internal)?;
                let prompt: String = row.try_get("prompt").map_err(internal)?;
                if let Some(keyword) = &search {
                    if !prompt.to_lowercase().contains(keyword) {
                        continue;
                    }
                }
                let config: StoredActivityConfig = serde_json::from_str(
                    &row.try_get::<String, _>("config_json").map_err(internal)?,
                )
                .map_err(internal)?;
                let custom_id: String = row
                    .try_get::<String, _>("custom_question_id")
                    .map_err(internal)?;
                custom_ids_for_tags.push(custom_id.clone());
                entries.push(QuestionEntry {
                    source: ReviewSource::Custom,
                    question_id: custom_id,
                    review_item_id: None,
                    state: entry_state.to_string(),
                    course_id: None,
                    course_title: None,
                    question_kind: Some(
                        ActivityKind::try_from(kind_text.as_str())
                            .map_err(|message| AppError::BadRequest(message))?,
                    ),
                    prompt: Some(prompt),
                    options: config.options.clone(),
                    answer: Some(config.answer.clone()),
                    distractors: config.distractors.clone(),
                    explanation: Some(config.explanation.clone()),
                    due_at: Some(due_at),
                    overdue: due_at <= now,
                    stability_days: row.try_get("stability_days").map_err(internal)?,
                    difficulty: row.try_get("difficulty").map_err(internal)?,
                    review_count,
                    lapse_count: row.try_get("lapse_count").map_err(internal)?,
                    last_reviewed_at: row.try_get("last_reviewed_at").map_err(internal)?,
                    updated_at: row.try_get("updated_at").map_err(internal)?,
                    tags: Vec::new(),
                    edit_pending: row
                        .try_get::<Option<i64>, _>("edit_pending_at")
                        .map_err(internal)?
                        .is_some(),
                    edit_note: row.try_get("edit_note").map_err(internal)?,
                });
            }
            if !custom_ids_for_tags.is_empty() {
                let tag_ids: Vec<&str> =
                    custom_ids_for_tags.iter().map(String::as_str).collect();
                let tags_by_question =
                    self.question_tags_for("custom", &tag_ids).await?;
                for entry in &mut entries {
                    if let Some(tags) = tags_by_question.get(&entry.question_id) {
                        entry.tags = tags.clone();
                    }
                }
            }
        }

        // Queued rows first (nearest deadline at the top); unlearned rows
        // trail the list regardless of any seeded review item.
        entries.sort_by(|left, right| {
            let left_queued = left.state != "unlearned";
            let right_queued = right.state != "unlearned";
            match (left_queued, right_queued) {
                (true, true) => right.due_at.cmp(&left.due_at),
                (true, false) => Ordering::Less,
                (false, true) => Ordering::Greater,
                (false, false) => Ordering::Equal,
            }
        });
        entries.truncate(500);
        Ok(entries)
    }

    /// Edits the objective activity behind a managed question. Ownership is
    /// checked through the course hierarchy; the answer payload is validated
    /// against the activity kind so `evaluate` keeps working.
    pub async fn update_question(
        &self,
        activity_id: &LearningActivityId,
        user_id: &UserId,
        request: UpdateQuestionRequest,
    ) -> Result<(), AppError> {
        let row = sqlx::query(
            "SELECT a.kind \
             FROM learning_activities a \
             JOIN learning_lessons l ON l.lesson_id = a.lesson_id \
             JOIN learning_modules m ON m.module_id = l.module_id \
             JOIN learning_enrollments e ON e.course_id = m.course_id AND e.user_id = ? \
             WHERE a.activity_id = ?",
        )
        .bind(user_id.as_str())
        .bind(activity_id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?
        .ok_or_else(|| AppError::NotFound(format!("editable activity {activity_id}")))?;
        let kind_text: String = row.try_get("kind").map_err(internal)?;
        let kind = ActivityKind::try_from(kind_text.as_str())
            .map_err(|message| AppError::BadRequest(message))?;
        let (prompt, mut config) = validate_question_payload(
            kind,
            &request.prompt,
            &request.options,
            &request.answer,
            &request.explanation,
            &request.distractors,
        )?;
        // 手工编辑面没有 evidence 字段：保留原回引（t2 证据不随编辑抹除）。
        config.evidence = sqlx::query_scalar::<_, String>(
            "SELECT config_json FROM learning_activities WHERE activity_id = ?",
        )
        .bind(activity_id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?
        .and_then(|config_json| serde_json::from_str::<StoredActivityConfig>(&config_json).ok())
        .and_then(|stored| stored.evidence);
        sqlx::query("UPDATE learning_activities SET prompt = ?, config_json = ? WHERE activity_id = ?")
            .bind(prompt)
            .bind(serde_json::to_string(&config).map_err(internal)?)
            .bind(activity_id.as_str())
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        // Saving the edit means the pending intent is fulfilled: clear the
        // "edit me later" flag on every review item behind this activity.
        sqlx::query(
            "UPDATE learning_review_items SET edit_pending_at = NULL, edit_note = NULL \
             WHERE activity_id = ? \
             AND enrollment_id IN (SELECT enrollment_id FROM learning_enrollments WHERE user_id = ?)",
        )
        .bind(activity_id.as_str())
        .bind(user_id.as_str())
        .execute(&self.pool)
        .await
        .map_err(internal)?;
        Ok(())
    }

    /// Deletes a single review item without touching mastery or attempts.
    pub async fn delete_review_item(
        &self,
        review_id: &LearningReviewItemId,
        user_id: &UserId,
    ) -> Result<(), AppError> {
        let result = sqlx::query(
            "DELETE FROM learning_review_items WHERE review_item_id = ? \
             AND enrollment_id IN (SELECT enrollment_id FROM learning_enrollments WHERE user_id = ?)",
        )
        .bind(review_id.as_str())
        .bind(user_id.as_str())
        .execute(&self.pool)
        .await
        .map_err(internal)?;
        if result.rows_affected() == 0 {
            return Err(AppError::NotFound(format!("review item {review_id}")));
        }
        Ok(())
    }

    /// Archives a course review item: the FSRS data stays intact but the card
    /// leaves the review queue and due counts until unarchived.
    pub async fn archive_review_item(
        &self,
        review_id: &LearningReviewItemId,
        user_id: &UserId,
    ) -> Result<(), AppError> {
        self.set_review_item_archived(review_id, user_id, true).await
    }

    /// Brings an archived course review item back into the queue. Its due
    /// time is untouched, so a card archived while overdue resurfaces
    /// immediately after unarchiving.
    pub async fn unarchive_review_item(
        &self,
        review_id: &LearningReviewItemId,
        user_id: &UserId,
    ) -> Result<(), AppError> {
        self.set_review_item_archived(review_id, user_id, false).await
    }

    async fn set_review_item_archived(
        &self,
        review_id: &LearningReviewItemId,
        user_id: &UserId,
        archived: bool,
    ) -> Result<(), AppError> {
        let now = now_ms();
        let result = sqlx::query(
            "UPDATE learning_review_items SET archived_at = ?, updated_at = ? \
             WHERE review_item_id = ? \
             AND enrollment_id IN (SELECT enrollment_id FROM learning_enrollments WHERE user_id = ?)",
        )
        .bind(if archived { Some(now) } else { None })
        .bind(now)
        .bind(review_id.as_str())
        .bind(user_id.as_str())
        .execute(&self.pool)
        .await
        .map_err(internal)?;
        if result.rows_affected() == 0 {
            return Err(AppError::NotFound(format!("review item {review_id}")));
        }
        Ok(())
    }

    /// Marks a course review card as "edit me later" with an optional note;
    /// the schedule is untouched so the review flow is not interrupted.
    /// A blank note is stored as NULL.
    pub async fn mark_review_edit_pending(
        &self,
        review_id: &LearningReviewItemId,
        user_id: &UserId,
        note: Option<String>,
    ) -> Result<(), AppError> {
        let result = sqlx::query(
            "UPDATE learning_review_items SET edit_pending_at = ?, edit_note = ?, updated_at = ? \
             WHERE review_item_id = ? \
             AND enrollment_id IN (SELECT enrollment_id FROM learning_enrollments WHERE user_id = ?)",
        )
        .bind(now_ms())
        .bind(note.filter(|value| !value.trim().is_empty()))
        .bind(now_ms())
        .bind(review_id.as_str())
        .bind(user_id.as_str())
        .execute(&self.pool)
        .await
        .map_err(internal)?;
        if result.rows_affected() == 0 {
            return Err(AppError::NotFound(format!("review item {review_id}")));
        }
        Ok(())
    }

    /// Marks a learner-authored question as "edit me later"; see
    /// `mark_review_edit_pending` for semantics.
    pub async fn mark_custom_edit_pending(
        &self,
        question_id: &str,
        user_id: &UserId,
        note: Option<String>,
    ) -> Result<(), AppError> {
        let result = sqlx::query(
            "UPDATE learning_custom_questions \
             SET edit_pending_at = ?, edit_note = ?, updated_at = ? \
             WHERE custom_question_id = ? AND user_id = ?",
        )
        .bind(now_ms())
        .bind(note.filter(|value| !value.trim().is_empty()))
        .bind(now_ms())
        .bind(question_id)
        .bind(user_id.as_str())
        .execute(&self.pool)
        .await
        .map_err(internal)?;
        if result.rows_affected() == 0 {
            return Err(AppError::NotFound(format!("custom question {question_id}")));
        }
        Ok(())
    }

    /// Full question entry behind a course review item, including the stored
    /// answer. Used to open the shared edit dialog from the review session;
    /// mirrors the state computation of `question_entries`.
    pub async fn review_question_entry(
        &self,
        review_id: &LearningReviewItemId,
        user_id: &UserId,
    ) -> Result<QuestionEntry, AppError> {
        let row = sqlx::query(
            "SELECT a.activity_id, a.kind, a.prompt, a.config_json, \
                    e.course_id, c.title AS course_title, \
                    p.status AS lesson_status, \
                    r.review_item_id, r.due_at, r.stability_days, r.difficulty, \
                    r.review_count, r.lapse_count, r.last_reviewed_at, r.updated_at, r.archived_at, \
                    r.edit_pending_at, r.edit_note \
             FROM learning_review_items r \
             JOIN learning_enrollments e ON e.enrollment_id = r.enrollment_id \
             LEFT JOIN learning_courses c ON c.course_id = e.course_id \
             JOIN learning_activities a ON a.activity_id = r.activity_id \
             LEFT JOIN learning_lesson_progress p \
               ON p.lesson_id = a.lesson_id AND p.enrollment_id = e.enrollment_id \
             WHERE r.review_item_id = ? AND e.user_id = ?",
        )
        .bind(review_id.as_str())
        .bind(user_id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?
        .ok_or_else(|| AppError::NotFound(format!("review item {review_id}")))?;
        let kind_text: String = row.try_get("kind").map_err(internal)?;
        let config: StoredActivityConfig = serde_json::from_str(
            &row.try_get::<String, _>("config_json").map_err(internal)?,
        )
        .map_err(internal)?;
        let review_item_id: String = row.try_get("review_item_id").map_err(internal)?;
        let due_at: Option<i64> = row.try_get("due_at").map_err(internal)?;
        let review_count: i64 = row.try_get("review_count").map_err(internal)?;
        let lesson_completed = row
            .try_get::<Option<String>, _>("lesson_status")
            .map_err(internal)?
            .as_deref()
            == Some("completed");
        let archived = row
            .try_get::<Option<i64>, _>("archived_at")
            .map_err(internal)?
            .is_some();
        let state = if archived {
            "archived"
        } else if !lesson_completed {
            "unlearned"
        } else if review_count == 0 {
            "new"
        } else if due_at.is_some_and(|value| value <= now_ms()) {
            "due"
        } else {
            "scheduled"
        };
        let course_id: Option<String> = row.try_get("course_id").map_err(internal)?;
        Ok(QuestionEntry {
            source: ReviewSource::Course,
            question_id: row.try_get("activity_id").map_err(internal)?,
            review_item_id: Some(parse_id(review_item_id)?),
            state: state.to_string(),
            course_id: match course_id {
                Some(value) => Some(parse_id(value)?),
                None => None,
            },
            course_title: row.try_get("course_title").map_err(internal)?,
            question_kind: Some(
                ActivityKind::try_from(kind_text.as_str())
                    .map_err(|message| AppError::BadRequest(message))?,
            ),
            prompt: Some(row.try_get("prompt").map_err(internal)?),
            options: config.options.clone(),
            answer: Some(config.answer.clone()),
            distractors: config.distractors.clone(),
            explanation: Some(config.explanation.clone()),
            due_at,
            overdue: due_at.is_some_and(|value| value <= now_ms()),
            stability_days: row.try_get("stability_days").map_err(internal)?,
            difficulty: row.try_get("difficulty").map_err(internal)?,
            review_count,
            lapse_count: row.try_get("lapse_count").map_err(internal)?,
            last_reviewed_at: row.try_get("last_reviewed_at").map_err(internal)?,
            updated_at: row.try_get("updated_at").map_err(internal)?,
            tags: Vec::new(),
            edit_pending: row
                .try_get::<Option<i64>, _>("edit_pending_at")
                .map_err(internal)?
                .is_some(),
            edit_note: row.try_get("edit_note").map_err(internal)?,
        })
    }

    /// Creates a learner-authored question with its own FSRS schedule. It is
    /// due immediately so it joins the review queue right away.
    pub async fn create_custom_question(
        &self,
        user_id: &UserId,
        request: CreateCustomQuestionRequest,
    ) -> Result<String, AppError> {
        if !matches!(
            request.kind,
            ActivityKind::SingleChoice
            | ActivityKind::TrueFalse
            | ActivityKind::FillInBlank
            | ActivityKind::MultiChoice
            | ActivityKind::Numeric
            | ActivityKind::Ordering
            | ActivityKind::Matching
        ) {
            return Err(AppError::BadRequest(
                "custom questions do not support AI-graded kinds".into(),
            ));
        }
        let (prompt, config) = validate_question_payload(
            request.kind,
            &request.prompt,
            &request.options,
            &request.answer,
            &request.explanation,
            &request.distractors,
        )?;
        let question_id = LearningReviewItemId::new().into_string();
        let now = now_ms();
        let due_at = first_review_due_at(now, self.tz_offset_minutes().await);
        sqlx::query(
            "INSERT INTO learning_custom_questions \
             (custom_question_id, user_id, kind, prompt, config_json, \
              due_at, stability_days, difficulty, review_count, lapse_count, \
              last_reviewed_at, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, 0, 5.0, 0, 0, NULL, ?, ?)",
        )
        .bind(&question_id)
        .bind(user_id.as_str())
        .bind(request.kind.as_str())
        .bind(prompt)
        .bind(serde_json::to_string(&config).map_err(internal)?)
        .bind(due_at)
        .bind(now)
        .bind(now)
        .execute(&self.pool)
        .await
        .map_err(internal)?;
        Ok(question_id)
    }

    /// Edits a learner-authored question; ownership is enforced per user.
    pub async fn update_custom_question(
        &self,
        question_id: &str,
        user_id: &UserId,
        request: UpdateQuestionRequest,
    ) -> Result<(), AppError> {
        let row = sqlx::query(
            "SELECT kind FROM learning_custom_questions \
             WHERE custom_question_id = ? AND user_id = ?",
        )
        .bind(question_id)
        .bind(user_id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?
        .ok_or_else(|| AppError::NotFound(format!("custom question {question_id}")))?;
        let kind_text: String = row.try_get("kind").map_err(internal)?;
        let kind = ActivityKind::try_from(kind_text.as_str())
            .map_err(|message| AppError::BadRequest(message))?;
        let (prompt, config) = validate_question_payload(
            kind,
            &request.prompt,
            &request.options,
            &request.answer,
            &request.explanation,
            &request.distractors,
        )?;
        sqlx::query(
            "UPDATE learning_custom_questions SET prompt = ?, config_json = ?, \
             edit_pending_at = NULL, edit_note = NULL, updated_at = ? \
             WHERE custom_question_id = ? AND user_id = ?",
        )
        .bind(prompt)
        .bind(serde_json::to_string(&config).map_err(internal)?)
        .bind(now_ms())
        .bind(question_id)
        .bind(user_id.as_str())
        .execute(&self.pool)
        .await
        .map_err(internal)?;
        Ok(())
    }

    /// Deletes a learner-authored question together with its schedule and
    /// tag links.
    pub async fn delete_custom_question(
        &self,
        question_id: &str,
        user_id: &UserId,
    ) -> Result<(), AppError> {
        let mut transaction = self.pool.begin().await.map_err(internal)?;
        sqlx::query(
            "DELETE FROM learning_question_tags \
             WHERE question_id = ? AND source = 'custom'",
        )
        .bind(question_id)
        .execute(&mut *transaction)
        .await
        .map_err(internal)?;
        let result = sqlx::query(
            "DELETE FROM learning_custom_questions \
             WHERE custom_question_id = ? AND user_id = ?",
        )
        .bind(question_id)
        .bind(user_id.as_str())
        .execute(&mut *transaction)
        .await
        .map_err(internal)?;
        if result.rows_affected() == 0 {
            return Err(AppError::NotFound(format!("custom question {question_id}")));
        }
        transaction.commit().await.map_err(internal)?;
        Ok(())
    }

    /// Archives a learner-authored question: the card leaves the review queue
    /// and due counts but keeps its FSRS schedule and tag links until
    /// unarchived.
    pub async fn archive_custom_question(
        &self,
        question_id: &str,
        user_id: &UserId,
    ) -> Result<(), AppError> {
        self.set_custom_question_archived(question_id, user_id, true)
            .await
    }

    /// Brings an archived learner-authored question back into the queue.
    pub async fn unarchive_custom_question(
        &self,
        question_id: &str,
        user_id: &UserId,
    ) -> Result<(), AppError> {
        self.set_custom_question_archived(question_id, user_id, false)
            .await
    }

    async fn set_custom_question_archived(
        &self,
        question_id: &str,
        user_id: &UserId,
        archived: bool,
    ) -> Result<(), AppError> {
        let now = now_ms();
        let result = sqlx::query(
            "UPDATE learning_custom_questions SET archived_at = ?, updated_at = ? \
             WHERE custom_question_id = ? AND user_id = ?",
        )
        .bind(if archived { Some(now) } else { None })
        .bind(now)
        .bind(question_id)
        .bind(user_id.as_str())
        .execute(&self.pool)
        .await
        .map_err(internal)?;
        if result.rows_affected() == 0 {
            return Err(AppError::NotFound(format!("custom question {question_id}")));
        }
        Ok(())
    }

    /// Full entry of a learner-authored question, including the stored
    /// answer. Used to open the shared edit dialog from the review session.
    pub async fn custom_question_entry(
        &self,
        question_id: &str,
        user_id: &UserId,
    ) -> Result<QuestionEntry, AppError> {
        let row = sqlx::query(
            "SELECT q.custom_question_id, q.kind, q.prompt, q.config_json, q.due_at, \
                    q.stability_days, q.difficulty, q.review_count, q.lapse_count, \
                    q.last_reviewed_at, q.updated_at, \
                    q.archived_at, q.edit_pending_at, q.edit_note \
             FROM learning_custom_questions q \
             WHERE q.custom_question_id = ? AND q.user_id = ?",
        )
        .bind(question_id)
        .bind(user_id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?
        .ok_or_else(|| AppError::NotFound(format!("custom question {question_id}")))?;
        let kind_text: String = row.try_get("kind").map_err(internal)?;
        let config: StoredActivityConfig = serde_json::from_str(
            &row.try_get::<String, _>("config_json").map_err(internal)?,
        )
        .map_err(internal)?;
        let due_at: i64 = row.try_get("due_at").map_err(internal)?;
        let review_count: i64 = row.try_get("review_count").map_err(internal)?;
        let archived = row
            .try_get::<Option<i64>, _>("archived_at")
            .map_err(internal)?
            .is_some();
        let state = if archived {
            "archived"
        } else if review_count == 0 {
            "new"
        } else if due_at <= now_ms() {
            "due"
        } else {
            "scheduled"
        };
        Ok(QuestionEntry {
            source: ReviewSource::Custom,
            question_id: row.try_get("custom_question_id").map_err(internal)?,
            review_item_id: None,
            state: state.to_string(),
            course_id: None,
            course_title: None,
            question_kind: Some(
                ActivityKind::try_from(kind_text.as_str())
                    .map_err(|message| AppError::BadRequest(message))?,
            ),
            prompt: Some(row.try_get("prompt").map_err(internal)?),
            options: config.options.clone(),
            answer: Some(config.answer.clone()),
            distractors: config.distractors.clone(),
            explanation: Some(config.explanation.clone()),
            due_at: Some(due_at),
            overdue: due_at <= now_ms(),
            stability_days: row.try_get("stability_days").map_err(internal)?,
            difficulty: row.try_get("difficulty").map_err(internal)?,
            review_count,
            lapse_count: row.try_get("lapse_count").map_err(internal)?,
            last_reviewed_at: row.try_get("last_reviewed_at").map_err(internal)?,
            updated_at: row.try_get("updated_at").map_err(internal)?,
            tags: Vec::new(),
            edit_pending: row
                .try_get::<Option<i64>, _>("edit_pending_at")
                .map_err(internal)?
                .is_some(),
            edit_note: row.try_get("edit_note").map_err(internal)?,
        })
    }

    /// Answers a custom question. Correctness is judged server-side; a wrong
    /// or forgotten answer is automatically rated `again`.
    pub async fn answer_custom_review(
        &self,
        question_id: &str,
        user_id: &UserId,
        response: Value,
        forgot: bool,
    ) -> Result<ReviewAnswerResult, AppError> {
        let started = std::time::Instant::now();
        tracing::info!(
            target: "nomifun_learning",
            item = question_id,
            source = "custom",
            forgot,
            "review answer start"
        );
        match self
            .answer_custom_review_inner(question_id, user_id, response, forgot)
            .await
        {
            Ok(outcome) => {
                let elapsed_ms = started.elapsed().as_millis() as u64;
                if outcome.gate_blocked {
                    tracing::warn!(
                        target: "nomifun_learning",
                        item = question_id,
                        source = "custom",
                        correct = outcome.answer.correct,
                        forgot,
                        advanced = false,
                        settlement = "none",
                        result = "gate_blocked",
                        elapsed_ms,
                        "review answer finished"
                    );
                } else {
                    tracing::info!(
                        target: "nomifun_learning",
                        item = question_id,
                        source = "custom",
                        correct = outcome.answer.correct,
                        forgot,
                        advanced = outcome.answer.advanced,
                        rating = outcome.rating,
                        settlement = outcome.settlement,
                        result = if outcome.answer.correct { "answered" } else { "auto_lapsed" },
                        elapsed_ms,
                        "review answer finished"
                    );
                }
                Ok(outcome.answer)
            }
            Err(error) => {
                let details_kind = crate::conflict::error_kind(&error);
                tracing::warn!(
                    target: "nomifun_learning",
                    item = question_id,
                    source = "custom",
                    forgot,
                    result = "failed",
                    details.kind = details_kind.as_deref(),
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    error = %error,
                    "review answer failed"
                );
                Err(error)
            }
        }
    }

    async fn answer_custom_review_inner(
        &self,
        question_id: &str,
        user_id: &UserId,
        response: Value,
        forgot: bool,
    ) -> Result<ReviewAnswerOutcome, AppError> {
        let row = sqlx::query(
            "SELECT kind, config_json, due_at FROM learning_custom_questions \
             WHERE custom_question_id = ? AND user_id = ?",
        )
        .bind(question_id)
        .bind(user_id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?
        .ok_or_else(|| AppError::NotFound(format!("custom question {question_id}")))?;
        let kind_text: String = row.try_get("kind").map_err(internal)?;
        let kind = ActivityKind::try_from(kind_text.as_str())
            .map_err(|message| AppError::BadRequest(message))?;
        let config: StoredActivityConfig = serde_json::from_str(
            &row.try_get::<String, _>("config_json").map_err(internal)?,
        )
        .map_err(internal)?;
        let due_at: i64 = row.try_get("due_at").map_err(internal)?;
        let (feedback, correct, item_results) = if forgot {
            let feedback = if config.explanation.is_empty() {
                "Review the material before retrieving this question again.".to_string()
            } else {
                config.explanation.clone()
            };
            (feedback, false, Vec::new())
        } else {
            let (score, feedback, item_results) = evaluate(kind, &config, &response)?;
            (feedback, score >= 0.6, item_results)
        };
        let now = now_ms();
        let settings = self.scheduler_settings().await;
        let allowed = self
            .push_allowed(
                ReviewSource::Custom,
                question_id,
                due_at,
                now,
                &settings,
            )
            .await?;
        let (rated, settlement_label, rating_label) = if correct {
            (None, "none", None)
        } else {
            let (result, settlement) = self
                .rate_custom_inner(question_id, user_id, ReviewRating::Again, "auto")
                .await?;
            // A gate-blocked lapse reports no rating result: the schedule
            // did not move.
            let advanced = result.advanced;
            (
                advanced.then_some(result),
                settlement,
                advanced.then_some(rating_text(ReviewRating::Again)),
            )
        };
        // Answered reviews (including auto-rated lapses) count toward the
        // daily check-in regardless of the outcome — gate-blocked repeats
        // do not. j05 作答流水：同课程路径的完整作答锚（elapsed 缺席 = NULL）。
        if allowed {
            sqlx::query(
                "INSERT INTO learning_review_events \
                 (event_id, user_id, source, item_id, created_at, elapsed_ms, response, \
                  session_id, forgot, predicted) \
                 VALUES (?, ?, 'custom', ?, ?, NULL, ?, NULL, ?, NULL)",
            )
            .bind(generate_id())
            .bind(user_id.as_str())
            .bind(question_id)
            .bind(now_ms())
            .bind(serde_json::to_string(if forgot { &Value::Null } else { &response }).map_err(internal)?)
            .bind(i64::from(forgot))
            .execute(&self.pool)
            .await
            .map_err(internal)?;
        }
        Ok(ReviewAnswerOutcome {
            answer: ReviewAnswerResult {
                correct,
                feedback,
                correct_answer: if correct {
                    None
                } else {
                    Some(config.answer.clone())
                },
                rated,
                advanced: !correct && allowed,
                item_results,
            },
            course_id: None,
            lesson_id: None,
            gate_blocked: !allowed,
            rating: rating_label,
            settlement: settlement_label,
            earned_xp: None,
        })
    }

    /// Applies an FSRS rating to a custom question's own schedule row.
    pub async fn rate_custom_review(
        &self,
        question_id: &str,
        user_id: &UserId,
        rating: ReviewRating,
    ) -> Result<ReviewResult, AppError> {
        let (result, _) = self
            .rate_custom_inner(question_id, user_id, rating, "self")
            .await?;
        Ok(result)
    }

    /// Rating entry with the log's rating source: `self` for learner
    /// self-ratings, `auto` when the answer flow drives a lapse.
    async fn rate_custom_inner(
        &self,
        question_id: &str,
        user_id: &UserId,
        rating: ReviewRating,
        rating_source: &str,
    ) -> Result<(ReviewResult, &'static str), AppError> {
        let started = std::time::Instant::now();
        let rating_label = rating_text(rating);
        tracing::info!(
            target: "nomifun_learning",
            item = question_id,
            source = "custom",
            rating = rating_label,
            rating_source,
            "review push start"
        );
        match self
            .rate_custom_inner_body(question_id, user_id, rating, rating_source)
            .await
        {
            Ok(outcome) => {
                let elapsed_ms = started.elapsed().as_millis() as u64;
                if outcome.result.advanced {
                    tracing::info!(
                        target: "nomifun_learning",
                        item = question_id,
                        source = "custom",
                        rating = rating_label,
                        rating_source,
                        advanced = true,
                        settlement = outcome.settlement,
                        earned_xp = outcome.earned_xp,
                        phase = "post_commit",
                        result = "advanced",
                        elapsed_ms,
                        "review push finished"
                    );
                } else {
                    tracing::warn!(
                        target: "nomifun_learning",
                        item = question_id,
                        source = "custom",
                        rating = rating_label,
                        rating_source,
                        advanced = false,
                        settlement = "none",
                        result = "gate_blocked",
                        elapsed_ms,
                        "review push finished"
                    );
                }
                Ok((outcome.result, outcome.settlement))
            }
            Err(error) => {
                let details_kind = crate::conflict::error_kind(&error);
                tracing::warn!(
                    target: "nomifun_learning",
                    item = question_id,
                    source = "custom",
                    rating = rating_label,
                    rating_source,
                    result = "failed",
                    details.kind = details_kind.as_deref(),
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    error = %error,
                    "review push failed"
                );
                Err(error)
            }
        }
    }

    async fn rate_custom_inner_body(
        &self,
        question_id: &str,
        user_id: &UserId,
        rating: ReviewRating,
        rating_source: &str,
    ) -> Result<ReviewPushOutcome, AppError> {
        let row = sqlx::query(
            "SELECT due_at, stability_days, difficulty, review_count, lapse_count, \
                    last_reviewed_at, kind \
             FROM learning_custom_questions \
             WHERE custom_question_id = ? AND user_id = ?",
        )
        .bind(question_id)
        .bind(user_id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?
        .ok_or_else(|| AppError::NotFound(format!("custom question {question_id}")))?;
        let due_at: i64 = row.try_get("due_at").map_err(internal)?;
        let lapse_count: i64 = row.try_get("lapse_count").map_err(internal)?;
        let kind_text: String = row.try_get("kind").map_err(internal)?;
        let kind = ActivityKind::try_from(kind_text.as_str())
            .map_err(|message| AppError::BadRequest(message))?;
        let snapshot = PushSnapshot {
            review_count: row.try_get("review_count").map_err(internal)?,
            stability_days: row.try_get("stability_days").map_err(internal)?,
            difficulty: row.try_get("difficulty").map_err(internal)?,
            last_reviewed_at: row.try_get("last_reviewed_at").map_err(internal)?,
        };
        let now = now_ms();
        let settings = self.scheduler_settings().await;
        if !self
            .push_allowed(
                ReviewSource::Custom,
                question_id,
                due_at,
                now,
                &settings,
            )
            .await?
        {
            return Ok(ReviewPushOutcome {
                result: ReviewResult {
                    id: question_id.to_string(),
                    due_at,
                    stability_days: snapshot.stability_days,
                    difficulty: snapshot.difficulty,
                    review_count: snapshot.review_count,
                    lapse_count,
                    advanced: false,
                },
                course_id: None,
                lesson_id: None,
                settlement: "none",
                earned_xp: None,
            });
        }
        let next = schedule_review(
            now,
            snapshot.stability_days,
            snapshot.difficulty,
            snapshot.review_count,
            lapse_count,
            snapshot.last_reviewed_at,
            rating,
            &settings,
        )?;
        let mut transaction = self.pool.begin().await.map_err(internal)?;
        sqlx::query(
            "UPDATE learning_custom_questions SET due_at = ?, stability_days = ?, \
             difficulty = ?, review_count = ?, lapse_count = ?, last_reviewed_at = ?, \
             updated_at = ? WHERE custom_question_id = ? AND user_id = ?",
        )
        .bind(next.due_at)
        .bind(next.stability_days)
        .bind(next.difficulty)
        .bind(next.review_count)
        .bind(next.lapse_count)
        .bind(now)
        .bind(now)
        .bind(question_id)
        .bind(user_id.as_str())
        .execute(&mut *transaction)
        .await
        .map_err(internal)?;
        record_review_log(
            &mut *transaction,
            user_id,
            ReviewSource::Custom,
            question_id,
            rating,
            rating_source,
            &snapshot,
            now,
            &settings,
        )
        .await?;
        // 复习线 XP 结算（自建题无课程归属，锚 custom 段）：真实推进即一笔。
        // 与 FSRS 推进同一事务（sf7 R-c）——账本写失败则调度与日志一并回滚。
        let settlement = self
            .settle_review_push(
                user_id,
                ReviewSource::Custom,
                question_id,
                kind,
                None,
                None,
                rating != ReviewRating::Again,
                now,
                settings.tz_offset_minutes,
                &mut transaction,
            )
            .await?;
        let settlement_label = settlement.label();
        let earned_xp = settlement.earned_xp();
        let pending_grant = settlement.into_grant();
        transaction.commit().await.map_err(internal)?;
        // companion 桥在 commit 之后（sf7）：桥写另一个库，回滚后 companion
        // 已入账会双记；桥失败不回滚学习账。
        if let Some(grant) = pending_grant {
            self.bridge_grant(&grant).await;
        }
        Ok(ReviewPushOutcome {
            result: ReviewResult {
                id: question_id.to_string(),
                due_at: next.due_at,
                stability_days: next.stability_days,
                difficulty: next.difficulty,
                review_count: next.review_count,
                lapse_count: next.lapse_count,
                advanced: true,
            },
            course_id: None,
            lesson_id: None,
            settlement: settlement_label,
            earned_xp,
        })
    }

    /// Postpones a due custom question by one day without counting it.
    pub async fn skip_custom_review(
        &self,
        question_id: &str,
        user_id: &UserId,
    ) -> Result<ReviewResult, AppError> {
        let row = sqlx::query(
            "SELECT due_at, stability_days, difficulty, review_count, lapse_count \
             FROM learning_custom_questions \
             WHERE custom_question_id = ? AND user_id = ?",
        )
        .bind(question_id)
        .bind(user_id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?
        .ok_or_else(|| AppError::NotFound(format!("custom question {question_id}")))?;
        let due_at: i64 = row.try_get("due_at").map_err(internal)?;
        let postponed = now_ms().max(due_at).saturating_add(SKIP_DELAY_MS);
        sqlx::query(
            "UPDATE learning_custom_questions SET due_at = ?, updated_at = ? \
             WHERE custom_question_id = ? AND user_id = ?",
        )
        .bind(postponed)
        .bind(now_ms())
        .bind(question_id)
        .bind(user_id.as_str())
        .execute(&self.pool)
        .await
        .map_err(internal)?;
        Ok(ReviewResult {
            id: question_id.to_string(),
            due_at: postponed,
            stability_days: row.try_get("stability_days").map_err(internal)?,
            difficulty: row.try_get("difficulty").map_err(internal)?,
            review_count: row.try_get("review_count").map_err(internal)?,
            lapse_count: row.try_get("lapse_count").map_err(internal)?,
            advanced: false,
        })
    }

    pub async fn rate_review(
        &self,
        review_id: &LearningReviewItemId,
        user_id: &UserId,
        rating: ReviewRating,
    ) -> Result<ReviewResult, AppError> {
        let started = std::time::Instant::now();
        let rating_label = rating_text(rating);
        tracing::info!(
            target: "nomifun_learning",
            item = review_id.as_str(),
            source = "course",
            rating = rating_label,
            rating_source = "self",
            "review push start"
        );
        match self.rate_review_inner(review_id, user_id, rating).await {
            Ok(outcome) => {
                let elapsed_ms = started.elapsed().as_millis() as u64;
                if outcome.result.advanced {
                    tracing::info!(
                        target: "nomifun_learning",
                        course = outcome.course_id.as_deref(),
                        lesson = outcome.lesson_id.as_deref(),
                        item = review_id.as_str(),
                        source = "course",
                        rating = rating_label,
                        rating_source = "self",
                        advanced = true,
                        settlement = outcome.settlement,
                        earned_xp = outcome.earned_xp,
                        phase = "post_commit",
                        result = "advanced",
                        elapsed_ms,
                        "review push finished"
                    );
                } else {
                    tracing::warn!(
                        target: "nomifun_learning",
                        course = outcome.course_id.as_deref(),
                        lesson = outcome.lesson_id.as_deref(),
                        item = review_id.as_str(),
                        source = "course",
                        rating = rating_label,
                        rating_source = "self",
                        advanced = false,
                        settlement = "none",
                        result = "gate_blocked",
                        elapsed_ms,
                        "review push finished"
                    );
                }
                Ok(outcome.result)
            }
            Err(error) => {
                let details_kind = crate::conflict::error_kind(&error);
                tracing::warn!(
                    target: "nomifun_learning",
                    item = review_id.as_str(),
                    source = "course",
                    rating = rating_label,
                    rating_source = "self",
                    result = "failed",
                    details.kind = details_kind.as_deref(),
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    error = %error,
                    "review push failed"
                );
                Err(error)
            }
        }
    }

    async fn rate_review_inner(
        &self,
        review_id: &LearningReviewItemId,
        user_id: &UserId,
        rating: ReviewRating,
    ) -> Result<ReviewPushOutcome, AppError> {
        let row = sqlx::query(
            "SELECT r.due_at, r.stability_days, r.difficulty, \
                    r.review_count, r.lapse_count, r.last_reviewed_at, \
                    a.kind, e.course_id, l.lesson_id \
             FROM learning_review_items r \
             JOIN learning_enrollments e ON e.enrollment_id = r.enrollment_id \
             JOIN learning_activities a ON a.activity_id = r.activity_id \
             JOIN learning_lessons l ON l.lesson_id = a.lesson_id \
             WHERE r.review_item_id = ? AND e.user_id = ?",
        )
        .bind(review_id.as_str())
        .bind(user_id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?
        .ok_or_else(|| AppError::NotFound(format!("review item {review_id}")))?;
        let due_at: i64 = row.try_get("due_at").map_err(internal)?;
        let lapse_count: i64 = row.try_get("lapse_count").map_err(internal)?;
        let course_id: LearningCourseId = parse_id(row.try_get("course_id").map_err(internal)?)?;
        let lesson_id: LearningLessonId = parse_id(row.try_get("lesson_id").map_err(internal)?)?;
        let kind_text: String = row.try_get("kind").map_err(internal)?;
        let kind = ActivityKind::try_from(kind_text.as_str()).map_err(AppError::Internal)?;
        let snapshot = PushSnapshot {
            review_count: row.try_get("review_count").map_err(internal)?,
            stability_days: row.try_get("stability_days").map_err(internal)?,
            difficulty: row.try_get("difficulty").map_err(internal)?,
            last_reviewed_at: row.try_get("last_reviewed_at").map_err(internal)?,
        };
        let now = now_ms();
        let settings = self.scheduler_settings().await;
        if !self
            .push_allowed(
                ReviewSource::Course,
                review_id.as_str(),
                due_at,
                now,
                &settings,
            )
            .await?
        {
            // Stale repeat: report the untouched schedule and log nothing.
            return Ok(ReviewPushOutcome {
                result: ReviewResult {
                    id: review_id.to_string(),
                    due_at,
                    stability_days: snapshot.stability_days,
                    difficulty: snapshot.difficulty,
                    review_count: snapshot.review_count,
                    lapse_count,
                    advanced: false,
                },
                course_id: Some(course_id.as_str().to_owned()),
                lesson_id: Some(lesson_id.as_str().to_owned()),
                settlement: "none",
                earned_xp: None,
            });
        }
        let next = schedule_review(
            now,
            snapshot.stability_days,
            snapshot.difficulty,
            snapshot.review_count,
            lapse_count,
            snapshot.last_reviewed_at,
            rating,
            &settings,
        )?;
        let mut transaction = self.pool.begin().await.map_err(internal)?;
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
        .execute(&mut *transaction)
        .await
        .map_err(internal)?;
        record_review_log(
            &mut *transaction,
            user_id,
            ReviewSource::Course,
            review_id.as_str(),
            rating,
            "self",
            &snapshot,
            now,
            &settings,
        )
        .await?;
        // 复习线 XP 结算：真实推进即一笔（自评 again = 承认遗忘 0 分，
        // hard/good/easy = 全对）。与 FSRS 推进同一事务（sf7 R-c）——账本
        // 写失败则调度与日志一并回滚。
        let settlement = self
            .settle_review_push(
                user_id,
                ReviewSource::Course,
                review_id.as_str(),
                kind,
                Some(&course_id),
                Some(&lesson_id),
                rating != ReviewRating::Again,
                now,
                settings.tz_offset_minutes,
                &mut transaction,
            )
            .await?;
        let settlement_label = settlement.label();
        let earned_xp = settlement.earned_xp();
        let pending_grant = settlement.into_grant();
        transaction.commit().await.map_err(internal)?;
        // companion 桥在 commit 之后（sf7）：桥写另一个库，回滚后 companion
        // 已入账会双记；桥失败不回滚学习账。
        if let Some(grant) = pending_grant {
            self.bridge_grant(&grant).await;
        }
        Ok(ReviewPushOutcome {
            result: ReviewResult {
                id: review_id.to_string(),
                due_at: next.due_at,
                stability_days: next.stability_days,
                difficulty: next.difficulty,
                review_count: next.review_count,
                lapse_count: next.lapse_count,
                advanced: true,
            },
            course_id: Some(course_id.as_str().to_owned()),
            lesson_id: Some(lesson_id.as_str().to_owned()),
            settlement: settlement_label,
            earned_xp,
        })
    }

    /// Postpones a due review without counting it: the memory state stays
    /// untouched and the item simply becomes due again tomorrow.
    pub async fn skip_review(
        &self,
        review_id: &LearningReviewItemId,
        user_id: &UserId,
    ) -> Result<ReviewResult, AppError> {
        let row = sqlx::query(
            "SELECT r.stability_days, r.difficulty, r.review_count, r.lapse_count \
             FROM learning_review_items r \
             JOIN learning_enrollments e ON e.enrollment_id = r.enrollment_id \
             WHERE r.review_item_id = ? AND e.user_id = ?",
        )
        .bind(review_id.as_str())
        .bind(user_id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?
        .ok_or_else(|| AppError::NotFound(format!("review item {review_id}")))?;
        let now = now_ms();
        let due_at = now.saturating_add(SKIP_DELAY_MS);
        sqlx::query(
            "UPDATE learning_review_items SET due_at = ?, updated_at = ? \
             WHERE review_item_id = ?",
        )
        .bind(due_at)
        .bind(now)
        .bind(review_id.as_str())
        .execute(&self.pool)
        .await
        .map_err(internal)?;
        Ok(ReviewResult {
            id: review_id.to_string(),
            due_at,
            stability_days: row.try_get("stability_days").map_err(internal)?,
            difficulty: row.try_get("difficulty").map_err(internal)?,
            review_count: row.try_get("review_count").map_err(internal)?,
            lapse_count: row.try_get("lapse_count").map_err(internal)?,
            advanced: false,
        })
    }

    /// Answers the question attached to a due review. Each item carries its
    /// own activity, so the question is loaded straight from the item. A wrong
    /// answer (or an admitted lapse via `forgot`) is immediately rated `again`
    /// (schedule rescheduled); a correct answer only records the
    /// attempt and waits for a self-rating via `rate_review`.
    pub async fn answer_review(
        &self,
        review_id: &LearningReviewItemId,
        user_id: &UserId,
        response: Value,
        forgot: bool,
        elapsed_ms_answer: Option<i64>,
    ) -> Result<ReviewAnswerResult, AppError> {
        let started = std::time::Instant::now();
        tracing::info!(
            target: "nomifun_learning",
            item = review_id.as_str(),
            source = "course",
            forgot,
            "review answer start"
        );
        match self
            .answer_review_inner(review_id, user_id, response, forgot, elapsed_ms_answer)
            .await
        {
            Ok(outcome) => {
                let elapsed_ms = started.elapsed().as_millis() as u64;
                if outcome.gate_blocked {
                    tracing::warn!(
                        target: "nomifun_learning",
                        course = outcome.course_id.as_deref(),
                        lesson = outcome.lesson_id.as_deref(),
                        item = review_id.as_str(),
                        source = "course",
                        correct = outcome.answer.correct,
                        forgot,
                        advanced = false,
                        settlement = "none",
                        result = "gate_blocked",
                        elapsed_ms,
                        "review answer finished"
                    );
                } else {
                    tracing::info!(
                        target: "nomifun_learning",
                        course = outcome.course_id.as_deref(),
                        lesson = outcome.lesson_id.as_deref(),
                        item = review_id.as_str(),
                        source = "course",
                        correct = outcome.answer.correct,
                        forgot,
                        advanced = outcome.answer.advanced,
                        rating = outcome.rating,
                        settlement = outcome.settlement,
                        earned_xp = outcome.earned_xp,
                        phase = outcome.answer.advanced.then_some("post_commit"),
                        result = if outcome.answer.correct { "answered" } else { "auto_lapsed" },
                        elapsed_ms,
                        "review answer finished"
                    );
                }
                Ok(outcome.answer)
            }
            Err(error) => {
                let details_kind = crate::conflict::error_kind(&error);
                tracing::warn!(
                    target: "nomifun_learning",
                    item = review_id.as_str(),
                    source = "course",
                    forgot,
                    result = "failed",
                    details.kind = details_kind.as_deref(),
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    error = %error,
                    "review answer failed"
                );
                Err(error)
            }
        }
    }

    async fn answer_review_inner(
        &self,
        review_id: &LearningReviewItemId,
        user_id: &UserId,
        response: Value,
        forgot: bool,
        elapsed_ms_answer: Option<i64>,
    ) -> Result<ReviewAnswerOutcome, AppError> {
        let row = sqlx::query(
            "SELECT r.enrollment_id, r.activity_id, r.due_at, r.stability_days, \
                    r.difficulty, r.review_count, r.lapse_count, r.last_reviewed_at, \
                    a.kind, a.config_json, e.course_id, l.lesson_id \
             FROM learning_review_items r \
             JOIN learning_enrollments e ON e.enrollment_id = r.enrollment_id \
             JOIN learning_activities a ON a.activity_id = r.activity_id \
             JOIN learning_lessons l ON l.lesson_id = a.lesson_id \
             WHERE r.review_item_id = ? AND e.user_id = ?",
        )
        .bind(review_id.as_str())
        .bind(user_id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?
        .ok_or_else(|| AppError::NotFound(format!("review item {review_id}")))?;
        let enrollment_id: LearningEnrollmentId =
            parse_id(row.try_get("enrollment_id").map_err(internal)?)?;
        let activity_id: LearningActivityId =
            parse_id(row.try_get("activity_id").map_err(internal)?)?;
        let course_id: LearningCourseId = parse_id(row.try_get("course_id").map_err(internal)?)?;
        let lesson_id: LearningLessonId = parse_id(row.try_get("lesson_id").map_err(internal)?)?;
        let due_at: i64 = row.try_get("due_at").map_err(internal)?;
        let snapshot = PushSnapshot {
            review_count: row.try_get("review_count").map_err(internal)?,
            stability_days: row.try_get("stability_days").map_err(internal)?,
            difficulty: row.try_get("difficulty").map_err(internal)?,
            last_reviewed_at: row.try_get("last_reviewed_at").map_err(internal)?,
        };
        let kind_text: String = row.try_get("kind").map_err(internal)?;
        let kind = ActivityKind::try_from(kind_text.as_str()).map_err(AppError::Internal)?;
        let config: StoredActivityConfig = serde_json::from_str(
            &row.try_get::<String, _>("config_json").map_err(internal)?,
        )
        .map_err(internal)?;
        // `forgot` skips grading entirely: learners must never be forced to
        // guess, so the lapse is recorded with the revealed answer instead.
        let (score, feedback, correct, item_results) = if forgot {
            let feedback = if config.explanation.is_empty() {
                "Review the source material before retrieving this question again.".to_string()
            } else {
                config.explanation.clone()
            };
            (0.0, feedback, false, Vec::new())
        } else {
            let (score, feedback, item_results) = evaluate(kind, &config, &response)?;
            (score, feedback, score >= 0.6, item_results)
        };
        let attempt_id = LearningAttemptId::new();
        let now = now_ms();
        let settings = self.scheduler_settings().await;
        let allowed = self
            .push_allowed(
                ReviewSource::Course,
                review_id.as_str(),
                due_at,
                now,
                &settings,
            )
            .await?;
        let mut transaction = self.pool.begin().await.map_err(internal)?;
        sqlx::query(
            "INSERT INTO learning_attempts \
             (attempt_id, enrollment_id, activity_id, response_json, score, passed, feedback, \
              elapsed_ms, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(attempt_id.as_str())
        .bind(enrollment_id.as_str())
        .bind(activity_id.as_str())
        .bind(
            crate::envelope::write_envelope(
                crate::envelope::ATTEMPT_RESPONSE_SCHEMA_VERSION,
                &crate::envelope::ResponseDoc {
                    response: if forgot { Value::Null } else { response.clone() },
                },
            )
            .map_err(internal)?,
        )
        .bind(score)
        .bind(correct)
        .bind(&feedback)
        .bind(elapsed_ms_answer)
        .bind(now)
        .execute(&mut *transaction)
        .await
        .map_err(internal)?;
        // Every answered review counts toward the daily check-in, so the
        // event lands in the same transaction as the attempt — but a stale
        // repeat blocked by the gate is not review work, so it does not.
        // j05 作答流水：行内带完整作答锚（elapsed/response/forgot；session
        // 锚待 g4 会话实体，暂 NULL）。`predicted` 列预留给**学习者作答前
        // 的自预测**（learnhub #105 Will/Wont/Unsure，随复习 UI 落地接入）
        // ——FSRS 预测住复习日志快照 r_pred，不在此重复。
        if allowed {
            sqlx::query(
                "INSERT INTO learning_review_events \
                 (event_id, user_id, source, item_id, created_at, elapsed_ms, response, \
                  session_id, forgot, predicted) \
                 VALUES (?, ?, 'course', ?, ?, ?, ?, NULL, ?, NULL)",
            )
            .bind(generate_id())
            .bind(user_id.as_str())
            .bind(review_id.as_str())
            .bind(now)
            .bind(elapsed_ms_answer)
            .bind(serde_json::to_string(if forgot { &Value::Null } else { &response }).map_err(internal)?)
            .bind(i64::from(forgot))
            .execute(&mut *transaction)
            .await
            .map_err(internal)?;
        }
        let rated = if correct {
            None
        } else if allowed {
            update_mastery_and_review(
                &mut transaction,
                review_id,
                ReviewRating::Again,
                now,
                &settings,
            )
            .await?;
            record_review_log(
                &mut *transaction,
                user_id,
                ReviewSource::Course,
                review_id.as_str(),
                ReviewRating::Again,
                "auto",
                &snapshot,
                now,
                &settings,
            )
            .await?;
            let updated = sqlx::query(
                "SELECT due_at, stability_days, difficulty, review_count, lapse_count \
                 FROM learning_review_items WHERE review_item_id = ?",
            )
            .bind(review_id.as_str())
            .fetch_one(&mut *transaction)
            .await
            .map_err(internal)?;
            Some(ReviewResult {
                id: review_id.to_string(),
                due_at: updated.try_get("due_at").map_err(internal)?,
                stability_days: updated.try_get("stability_days").map_err(internal)?,
                difficulty: updated.try_get("difficulty").map_err(internal)?,
                review_count: updated.try_get("review_count").map_err(internal)?,
                lapse_count: updated.try_get("lapse_count").map_err(internal)?,
                advanced: true,
            })
        } else {
            None
        };
        // 复习线 XP 结算：真实推进（auto-lapse 分支）在账本侧记一笔 0 分
        // partial（锚 = 课程×卡×学习日）；0 值不过 companion 桥。与 FSRS 推进
        // 同一事务（sf7 R-c）——账本写失败则作答、调度与日志一并回滚。
        let settlement = if rated.as_ref().is_some_and(|result| result.advanced) {
            Some(
                self.settle_review_push(
                    user_id,
                    ReviewSource::Course,
                    review_id.as_str(),
                    kind,
                    Some(&course_id),
                    Some(&lesson_id),
                    correct,
                    now,
                    settings.tz_offset_minutes,
                    &mut transaction,
                )
                .await?,
            )
        } else {
            None
        };
        let settlement_label = settlement.as_ref().map(|outcome| outcome.label());
        let earned_xp = settlement.as_ref().and_then(|outcome| outcome.earned_xp());
        let pending_grant = settlement.and_then(|outcome| outcome.into_grant());
        transaction.commit().await.map_err(internal)?;
        // companion 桥在 commit 之后（sf7）：桥写另一个库，回滚后 companion
        // 已入账会双记；桥失败不回滚学习账。
        if let Some(grant) = pending_grant {
            self.bridge_grant(&grant).await;
        }
        let auto_rating = if rated.as_ref().is_some_and(|result| result.advanced) {
            Some(rating_text(ReviewRating::Again))
        } else {
            None
        };
        Ok(ReviewAnswerOutcome {
            answer: ReviewAnswerResult {
                correct,
                feedback,
                correct_answer: if correct {
                    None
                } else {
                    Some(config.answer.clone())
                },
                rated,
                advanced: !correct && allowed,
                item_results,
            },
            course_id: Some(course_id.as_str().to_owned()),
            lesson_id: Some(lesson_id.as_str().to_owned()),
            gate_blocked: !allowed,
            rating: auto_rating,
            settlement: settlement_label.unwrap_or("none"),
            earned_xp,
        })
    }

}

/// Pre-push memory state of one card, feeding both the due-ness gate's
/// day semantics and the review-log row written on a real advance.
struct PushSnapshot {
    review_count: i64,
    stability_days: f64,
    difficulty: f64,
    last_reviewed_at: Option<i64>,
}

/// sf9 推进写口（rate_review / rate_custom_inner）的出口读数。
struct ReviewPushOutcome {
    result: ReviewResult,
    course_id: Option<String>,
    lesson_id: Option<String>,
    settlement: &'static str,
    earned_xp: Option<i64>,
}

/// sf9 作答写口（answer_review / answer_custom_review）的出口读数。
struct ReviewAnswerOutcome {
    answer: ReviewAnswerResult,
    course_id: Option<String>,
    lesson_id: Option<String>,
    gate_blocked: bool,
    rating: Option<&'static str>,
    settlement: &'static str,
    earned_xp: Option<i64>,
}

/// 评分的小写字符串形态（结构化日志字段；线缆枚举不在日志面复用）。
fn rating_text(rating: ReviewRating) -> &'static str {
    match rating {
        ReviewRating::Again => "again",
        ReviewRating::Hard => "hard",
        ReviewRating::Good => "good",
        ReviewRating::Easy => "easy",
    }
}

/// Predicted recall for the queue ranking: `None` for cards that never
/// carried a memory state, else FSRS retrievability at `now`.
fn compute_card_r(
    review_count: i64,
    stability_days: f64,
    last_reviewed_at: Option<i64>,
    now: i64,
    settings: &SchedulerSettings,
) -> Option<f64> {
    if review_count <= 0 {
        return None;
    }
    let elapsed = days_elapsed_between(
        last_reviewed_at.unwrap_or(now),
        now,
        settings.tz_offset_minutes,
    );
    predicted_retrievability(stability_days, elapsed, settings)
}

fn source_text(source: ReviewSource) -> &'static str {
    match source {
        ReviewSource::Course => "course",
        ReviewSource::Custom => "custom",
    }
}

impl LearningService {
    /// Due-ness gate: a push is allowed when the card is actually due, or
    /// when the current review day carries no real push of it yet (early
    /// review of a course card that is not due today still advances once).
    /// Only the stale repeat — already pushed today and no longer due — is
    /// blocked: the attempt is still recorded for accuracy and diagnostics,
    /// but the schedule, the review log and the daily check-in are untouched.
    /// This deliberately diverges from learnhub's one-push-per-day gate:
    /// allo keeps sub-day relearning steps, so a same-day re-advance of a
    /// resurfaced card is a legitimate review, not grinding (CONTEXT.md
    /// "Review Queue").
    async fn push_allowed(
        &self,
        source: ReviewSource,
        item_id: &str,
        due_at: i64,
        now: i64,
        settings: &SchedulerSettings,
    ) -> Result<bool, AppError> {
        if due_at <= now {
            return Ok(true);
        }
        let review_day = review_day_number(now, settings.tz_offset_minutes);
        let hit: Option<i8> = sqlx::query_scalar(
            "SELECT 1 FROM learning_review_log \
             WHERE source = ? AND item_id = ? AND review_day = ? \
             AND rating_source != 'synthetic' LIMIT 1",
        )
        .bind(source_text(source))
        .bind(item_id)
        .bind(review_day)
        .fetch_optional(&self.pool)
        .await
        .map_err(internal)?;
        Ok(hit.is_none())
    }
}

/// Appends the review-log row for one real advance of a card: rating and
/// source, review-day granular elapsed days, the pre-push memory snapshot
/// and the FSRS recall prediction. Seeding writes synthetic rows elsewhere.
async fn record_review_log(
    executor: impl sqlx::Executor<'_, Database = Sqlite>,
    user_id: &UserId,
    source: ReviewSource,
    item_id: &str,
    rating: ReviewRating,
    rating_source: &str,
    snapshot: &PushSnapshot,
    now: i64,
    settings: &SchedulerSettings,
) -> Result<(), AppError> {
    let (elapsed_days, stability_before, difficulty_before, r_pred) = if snapshot.review_count > 0
    {
        let elapsed = days_elapsed_between(
            snapshot.last_reviewed_at.unwrap_or(now),
            now,
            settings.tz_offset_minutes,
        );
        (
            i64::from(elapsed),
            Some(snapshot.stability_days),
            Some(snapshot.difficulty),
            predicted_retrievability(snapshot.stability_days, elapsed, settings),
        )
    } else {
        (0, None, None, None)
    };
    sqlx::query(
        "INSERT INTO learning_review_log \
         (log_id, user_id, source, item_id, rating, rating_source, elapsed_days, \
          stability_before, difficulty_before, r_pred, review_day, created_at, algo) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(generate_id())
    .bind(user_id.as_str())
    .bind(source_text(source))
    .bind(item_id)
    .bind(rating.fsrs_value())
    .bind(rating_source)
    .bind(elapsed_days)
    .bind(stability_before)
    .bind(difficulty_before)
    .bind(r_pred)
    .bind(review_day_number(now, settings.tz_offset_minutes))
    .bind(now)
    .bind(crate::scheduler::FSRS_ALGO)
    .execute(executor)
    .await
    .map_err(internal)?;
    Ok(())
}

/// Skipping a due review defers it by a full day without rating it.
const SKIP_DELAY_MS: i64 = 86_400_000;

