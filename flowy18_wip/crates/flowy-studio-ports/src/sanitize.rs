//! Public-facing tool-stage classification, progress/error sanitization,
//! and localized three-part heartbeat formatting.

use flowy_agent::BranchHeartbeat;

pub fn public_tool_stage_key(raw: &str) -> Option<&'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    let head = lower.split([':', ' ', '\t', '(', '/']).next().unwrap_or("");
    match head {
        "read_file" | "glob" | "grep" | "list_dir" | "find_files"
        | "tool_search" | "query_work_status" => {
            Some("chat.progress_searching_workspace")
        }
        "write_file" | "edit_file" | "create_deck" => {
            Some("chat.progress_updating_files")
        }
        "verify_deck" | "verify_artifact" => {
            Some("chat.progress_checking_deliverables")
        }
        "publish_file" => Some("chat.status_saving_files"),
        "web_search" | "web_fetch" | "fetch_url" => {
            Some("chat.progress_fetching_web")
        }
        "powershell" | "bash" | "shell" | "curl" => {
            if lower.contains("http://")
                || lower.contains("https://")
                || lower.contains("curl")
                || lower.contains("invoke-webrequest")
                || lower.contains("invoke-restmethod")
                || lower.contains("fetch")
            {
                Some("chat.progress_fetching_web")
            } else {
                Some("chat.progress_running_task")
            }
        }
        "dispatch_work" | "control_work" | "manage_work" => {
            Some("chat.bg_task_running")
        }
        "ask_user_choice" => Some("chat.status_waiting_for_user"),
        _ if lower.contains("http://") || lower.contains("https://") => {
            Some("chat.progress_fetching_web")
        }
        _ if lower.contains("sessions/workspaces/w-")
            || lower.contains("sessions\\workspaces\\w-")
            || head.starts_with("w-")
            || head.starts_with("rcpt-")
            || head.starts_with("pt-") =>
        {
            Some("chat.progress_running_task")
        }
        _ => None,
    }
}

fn observer_action_i18n_key(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "thinking" | "reasoning" => Some("chat.thinking"),
        "writing" | "evaluating tool evidence" => Some("chat.status_running"),
        "saving_files" => Some("chat.status_saving_files"),
        "waiting_for_user" => Some("chat.status_waiting_for_user"),
        "stopping" => Some("chat.status_stopping"),
        _ => None,
    }
}

pub fn sanitize_public_progress_segment(
    raw: &str,
    t: &dyn Fn(&str) -> String,
) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let clean_name = trimmed.strip_suffix(" (error)").unwrap_or(trimmed).trim();
    if let Some(key) = observer_action_i18n_key(clean_name)
        .or_else(|| public_tool_stage_key(clean_name))
    {
        let localized = t(key);
        let localized = localized.trim();
        return (!localized.is_empty()).then(|| localized.to_owned());
    }
    let dejargoned = flowy_agent::sanitize_user_facing_text(clean_name);
    let safe = crate::redact_trace_text(dejargoned.trim());
    let safe = safe.trim();
    if safe.is_empty()
        || safe.starts_with("w-")
        || safe.starts_with("rcpt-")
        || safe.starts_with("pt-")
    {
        None
    } else {
        Some(safe.to_owned())
    }
}

pub fn sanitize_public_error_summary(
    raw: &str,
    t: &dyn Fn(&str) -> String,
) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return t("chat.error_retry_generic");
    }
    if trimmed.starts_with("USER_CHOICE_REQUIRED:") {
        return t("chat.status_waiting_for_user");
    }
    if trimmed.starts_with("TOOL_APPROVAL_REQUIRED:") {
        return t("board.state_needs_approval");
    }
    if trimmed.starts_with("chat.")
        || trimmed.starts_with("notice.")
        || trimmed.starts_with("board.")
    {
        return t(trimmed);
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.contains("max_tool_turns_reached")
        || lower.contains("max tool turn")
    {
        return t("chat.error_turn_limit_reached");
    }
    if lower.contains("same_error_circuit_breaker") {
        return t("chat.error_retry_generic");
    }
    if lower.contains("timed out")
        || lower.contains("timeout")
        || lower.contains("deadline elapsed")
    {
        return t("chat.error_retry_timeout");
    }
    if lower.contains("error sending request")
        || lower.contains("connection refused")
        || lower.contains("connection reset")
        || lower.contains("dns")
        || lower.contains("network")
        || lower.contains("unreachable")
        || lower.contains("unexpected eof")
        || lower.contains("broken pipe")
        || lower.contains("429")
        || lower.contains("502")
        || lower.contains("503")
        || lower.contains("504")
        || lower.contains("rate limit")
    {
        return t("chat.error_retry_network");
    }
    if lower.contains("powershell")
        || lower.contains("bash:")
        || lower.contains("sessions/workspaces/")
        || lower.contains("sessions\\workspaces\\")
        || lower.contains("unknown tool")
        || lower.contains("unknown_tool")
        || lower.contains("tool_not_allowed")
        || lower.contains("object_ownership_denied")
        || lower.contains("artifact_not_accessible")
        || lower.contains("artifact_read_disallowed")
        || lower.contains("invalid_args")
        || lower.contains("permission denied")
        || lower.contains("permission_denied")
        || lower.contains("sandbox")
        || lower.contains("c:\\")
        || lower.contains("/users/")
        || lower.contains("/tmp/")
        || lower.contains("panicked at")
        || lower.contains("stack backtrace")
        || lower.contains("exit code")
        || lower.contains("router_not_found")
        || lower.contains("the work failed")
        || lower.contains("the run's work was removed")
        || lower.contains("agent unavailable")
        || lower.contains("engine unavailable")
        || lower.starts_with("w-")
        || lower.starts_with("rcpt-")
        || lower.starts_with("pt-")
    {
        return t("chat.error_retry_generic");
    }
    let cleaned = flowy_agent::sanitize_user_facing_text(trimmed);
    let safe = crate::redact_trace_text(cleaned.trim());
    let final_msg = safe.trim();
    if final_msg.is_empty() {
        t("chat.error_retry_generic")
    } else {
        final_msg.to_owned()
    }
}

/// Formats the current action of a live [`BranchHeartbeat`] into one localized
/// status phrase using existing locale keys (never leaking raw English
/// observer literals, tool names, or sandbox paths).
#[must_use]
pub fn localize_heartbeat_action(
    heartbeat: &BranchHeartbeat,
    t: &dyn Fn(&str) -> String,
) -> Option<String> {
    let action = heartbeat.current_action.trim();
    if action.is_empty() {
        if heartbeat.awaiting_evidence {
            let waiting = t("card.heartbeat_waiting");
            let waiting = waiting.trim();
            return (!waiting.is_empty()).then(|| waiting.to_owned());
        }
        return None;
    }
    if action.eq_ignore_ascii_case("evaluating tool evidence") {
        let status = t("chat.status_running");
        if let Some(safe) = heartbeat
            .last_completed
            .as_deref()
            .and_then(|last| sanitize_public_progress_segment(last, t))
        {
            return Some(format!("{safe} \u{00b7} {status}"));
        }
        return Some(status);
    }
    if let Some(key) = observer_action_i18n_key(action) {
        return Some(t(key));
    }
    sanitize_public_progress_segment(action, t)
        .map(|safe| format!("{safe} \u{00b7} {}", t("chat.status_running")))
}

/// Formats a live [`BranchHeartbeat`] for multi-work pills and rows using
/// localized observer actions (and omitting raw English `next_check_hint`,
/// internal tool names, and sandbox paths).
#[must_use]
pub fn format_heartbeat_line_localized(
    heartbeat: &BranchHeartbeat,
    t: &dyn Fn(&str) -> String,
) -> Option<String> {
    let action = localize_heartbeat_action(heartbeat, t);
    let last = (heartbeat.current_action.trim() != "evaluating tool evidence")
        .then(|| {
            heartbeat
                .last_completed
                .as_deref()
                .and_then(|last| sanitize_public_progress_segment(last, t))
        })
        .flatten();
    match (last, action) {
        (Some(last), Some(action)) if last != action => {
            Some(format!("{last} \u{00b7} {action}"))
        }
        (Some(last), _) => Some(last),
        (None, action) => action,
    }
}

/// Whether `text` starts with a known Studio/Board/Chat i18n key prefix.
#[must_use]
pub fn is_known_i18n_key(text: &str) -> bool {
    text.starts_with("chat.")
        || text.starts_with("notice.")
        || text.starts_with("board.")
}

fn sanitize_line_if_key(
    line: &str,
    t: &dyn Fn(&str) -> String,
) -> Option<String> {
    let lt = line.trim();
    if let Some(fname) = lt.strip_prefix("chat.full_text_truncated_open_file:")
    {
        Some(
            t("chat.full_text_truncated_open_file")
                .replace("{name}", fname.trim()),
        )
    } else if is_known_i18n_key(lt) && lt.split_whitespace().count() == 1 {
        Some(t(lt))
    } else {
        None
    }
}

/// Sanitize default user-facing assistant bubbles by localizing leaked i18n keys
/// or suspension control tokens and stripping internal runtime jargon/IDs.
#[must_use]
pub fn sanitize_user_facing_bubble(
    text: &str,
    t: &dyn Fn(&str) -> String,
) -> String {
    let trimmed = text.trim();
    if trimmed.starts_with("USER_CHOICE_REQUIRED:") {
        return t("chat.status_waiting_for_user");
    }
    if trimmed.starts_with("TOOL_APPROVAL_REQUIRED:") {
        return t("board.state_needs_approval");
    }
    if let Some(single) = sanitize_line_if_key(trimmed, t) {
        return single;
    }
    if text.lines().any(|l| sanitize_line_if_key(l, t).is_some()) {
        return text
            .lines()
            .map(|l| {
                sanitize_line_if_key(l, t).unwrap_or_else(|| {
                    flowy_agent::sanitize_user_facing_text(l)
                })
            })
            .collect::<Vec<_>>()
            .join("\n");
    }
    flowy_agent::sanitize_user_facing_text(text)
}

/// Sanitize and redact user-facing summary/preview text.
///
/// Strips leaked i18n keys, suspension tokens, raw Markdown markers, runtime
/// jargon, and secrets before rendering in Board cards, Notification Center
/// rows, or Dock previews.
#[must_use]
pub fn sanitize_user_facing_summary(
    raw: &str,
    t: &dyn Fn(&str) -> String,
) -> String {
    let bubble = sanitize_user_facing_bubble(raw, t);
    let plain = flowy_agent::strip_markdown_inline(&bubble);
    crate::redact_trace_text(&plain)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_public_progress_segment_localizes_observer_action_literals() {
        let zh_t = |key: &str| -> String {
            match key {
                "chat.thinking" => "思考中".to_owned(),
                "chat.status_running" => "处理中".to_owned(),
                "chat.status_saving_files" => "正在保存文件".to_owned(),
                "chat.status_waiting_for_user" => "等待你确认".to_owned(),
                "chat.status_stopping" => "正在停止".to_owned(),
                "chat.progress_running_task" => "正在执行任务".to_owned(),
                other => other.to_owned(),
            }
        };

        for (raw, expected) in [
            ("evaluating tool evidence", "处理中"),
            ("Evaluating Tool Evidence", "处理中"),
            ("evaluating tool evidence (error)", "处理中"),
            ("thinking", "思考中"),
            ("reasoning", "思考中"),
            ("writing", "处理中"),
            ("saving_files", "正在保存文件"),
            ("waiting_for_user", "等待你确认"),
            ("stopping", "正在停止"),
        ] {
            let actual = sanitize_public_progress_segment(raw, &zh_t);
            assert_eq!(
                actual.as_deref(),
                Some(expected),
                "observer literal {raw:?} must localize without leaking English"
            );
        }

        // Non-observer human text is preserved; internal IDs map to localized task label; blanks return None.
        assert_eq!(
            sanitize_public_progress_segment("整理季度数据", &zh_t).as_deref(),
            Some("整理季度数据")
        );
        assert_eq!(
            sanitize_public_progress_segment("w-1796968009050001", &zh_t)
                .as_deref(),
            Some("正在执行任务")
        );
        assert_eq!(sanitize_public_progress_segment("   ", &zh_t), None);
    }
}
