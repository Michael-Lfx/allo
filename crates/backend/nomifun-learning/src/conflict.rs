//! 学习域 409 原因码（sf5 R-a）：`details.kind` 的单源。
//!
//! 学习域的 `AppError::Conflict` 承载十来种语义（已归档 / 未配置 / 未到期 /
//! 已取消…），线缆上只有 status 409——前端只能一律显示「任务进行中」。这里
//! 给首批被误报的语义各配一个稳定原因码，经
//! [`AppError::conflict_with_details`] 走既有 `details` 通道出 HTTP 体。前端
//! 的映射表在 `ui/src/renderer/pages/learning/utils.ts`（两边的码串必须一致）。
//!
//! 线缆面只多一个 `details`：status 仍 409、code 仍 `CONFLICT`、报文逐字
//! 不变（CLI smoke 有运行期断言）。**Display 不变只保护按报文判定的落点**
//! （`error.to_string().contains(CANCELLED_MESSAGE)` 之类）；按**变体**判定
//! 的落点必须用 [`AppError::is_conflict`] 或同时点名两个变体——否则带原因码
//! 的冲突会落进通配臂：[`crate::generation::attempt`] 会把取消当成数据性
//! 失败送进重试环，维护回合会漏记 `skipped_busy`。
//!
//! 首批不加码（保持裸 `Conflict`，`details` 恒 `None`，前端走 status 兜底）：
//! 忙（`already running`——「409 即忙」恰好正确，`isGenerationConflict`
//! 依赖报文逐字）、并发竞速（回合唯一索引落败 / 复习种卡并发 / 结算并发
//! 写）、课程重名、课时状态前置（未生成 / 手改练习段…）、概念登记与别名、
//! 已会声明通道关闭。

use nomifun_common::AppError;

/// 用户取消了生成（报文 [`crate::service::CANCELLED_MESSAGE`]）。
pub(crate) const GENERATION_CANCELLED: &str = "generation.cancelled";
/// 检测未到期；`details` 另带 `settled` / `trigger` 两个数值。
pub(crate) const QUIZ_NOT_DUE: &str = "quiz.not_due";
/// 检测到期，但覆盖节点没有一道客观题。
pub(crate) const QUIZ_NO_QUESTIONS: &str = "quiz.no_questions";
/// 检测回合已被终态写定（首写为终）或已被新一轮取代。
pub(crate) const QUIZ_ROUND_SUPERSEDED: &str = "quiz.round_superseded";
/// 课时已学完，不能再置跳过。
pub(crate) const LESSON_ALREADY_SETTLED: &str = "lesson.already_settled";
/// 课程已归档（或已删除），恢复后才能继续。
pub(crate) const COURSE_ARCHIVED: &str = "course.archived";
/// 课程还没有知识结构快照，先生成结构。
pub(crate) const COURSE_NO_STRUCTURE: &str = "course.no_structure";
/// 所需能力未配置：引擎 / 判分 / 知识库 / 结构化输出通道。
pub(crate) const CAPABILITY_NOT_CONFIGURED: &str = "capability.not_configured";
/// 课时任务在后台运行，暂不支持远程取消。
pub(crate) const LESSON_CANCEL_NOT_SUPPORTED: &str = "lesson.cancel_not_supported";

/// 带原因码的 409。报文、status、code、Display 与裸 `Conflict` 逐字相同。
pub(crate) fn conflict(message: impl Into<String>, kind: &str) -> AppError {
    AppError::conflict_with_details(message, serde_json::json!({ "kind": kind }))
}

/// 同 [`conflict`]，`details` 另带若干数值字段（与 `kind` 平级）。
pub(crate) fn conflict_with(
    message: impl Into<String>,
    kind: &str,
    fields: &[(&str, i64)],
) -> AppError {
    let mut details = serde_json::Map::new();
    details.insert("kind".to_owned(), serde_json::Value::String(kind.to_owned()));
    for (name, value) in fields {
        details.insert((*name).to_owned(), serde_json::json!(value));
    }
    AppError::conflict_with_details(message, serde_json::Value::Object(details))
}

/// 用户取消：学习侧全部取消落点共用（报文单源 [`crate::service::CANCELLED_MESSAGE`]）。
pub(crate) fn cancelled() -> AppError {
    conflict(crate::service::CANCELLED_MESSAGE, GENERATION_CANCELLED)
}

/// 提取 sf5 409 原因码（`details.kind`），供结构化日志直接记录，不做额外映射。
pub(crate) fn error_kind(error: &AppError) -> Option<String> {
    error
        .error_details()
        .and_then(|details| {
            details
                .get("kind")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 原因码互不相同、形如 `<族>.<情形>`——它们是前后端之间的线缆契约。
    #[test]
    fn reason_codes_are_unique_and_dotted() {
        let all = [
            GENERATION_CANCELLED,
            QUIZ_NOT_DUE,
            QUIZ_NO_QUESTIONS,
            QUIZ_ROUND_SUPERSEDED,
            LESSON_ALREADY_SETTLED,
            COURSE_ARCHIVED,
            COURSE_NO_STRUCTURE,
            CAPABILITY_NOT_CONFIGURED,
            LESSON_CANCEL_NOT_SUPPORTED,
        ];
        let mut sorted = all.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), all.len(), "原因码不得重复");
        for kind in all {
            let (family, case) = kind.split_once('.').expect("族.情形");
            assert!(!family.is_empty() && !case.is_empty(), "{kind}");
            assert!(
                kind.chars().all(|c| c.is_ascii_lowercase() || c == '.' || c == '_'),
                "码串只允许小写字母、点、下划线: {kind}"
            );
        }
    }

    /// 构造器的线缆面：`details` 恰为 `{kind}`（或 `{kind, …数值}`），其余与
    /// 裸 `Conflict` 相同。
    #[test]
    fn constructors_carry_the_kind_and_nothing_else_on_the_wire() {
        let plain = conflict("课程已归档", COURSE_ARCHIVED);
        assert_eq!(plain.error_details(), Some(serde_json::json!({ "kind": COURSE_ARCHIVED })));
        assert_eq!(plain.to_string(), "Conflict: 课程已归档");
        assert_eq!(plain.error_code(), "CONFLICT");

        let detailed = conflict_with("quiz not due: 2/6", QUIZ_NOT_DUE, &[("settled", 2), ("trigger", 6)]);
        assert_eq!(
            detailed.error_details(),
            Some(serde_json::json!({ "kind": QUIZ_NOT_DUE, "settled": 2, "trigger": 6 }))
        );
        assert_eq!(detailed.to_string(), "Conflict: quiz not due: 2/6");

        let cancelled = cancelled();
        assert_eq!(
            cancelled.error_details(),
            Some(serde_json::json!({ "kind": GENERATION_CANCELLED }))
        );
        assert_eq!(
            cancelled.to_string(),
            format!("Conflict: {}", crate::service::CANCELLED_MESSAGE)
        );
    }
}
