//! User-facing text sanitization and question-result evidence rendering.

use flowy_agent_core::QuestionResultRecord;

use super::deliverable_verification::{
    explicit_missing_items, is_control_signal_text,
};

fn is_generated_work_id(token: &str) -> bool {
    let Some(rest) = token.strip_prefix("w-") else {
        return false;
    };
    rest.len() >= 10 && rest.bytes().all(|b| b.is_ascii_digit())
}

fn trim_matched_empty_parens(
    out: &mut String,
    text: &str,
    mut idx: usize,
) -> usize {
    if out.ends_with('(') && text[idx..].starts_with(')') {
        out.pop();
        idx += 1;
    } else if out.ends_with('（') && text[idx..].starts_with('）') {
        out.pop();
        idx += '）'.len_utf8();
    }
    idx
}

fn strip_prefixed_token(
    text: &str,
    prefix: &str,
    min_tail_len: usize,
    is_tail: impl Fn(u8) -> bool,
) -> Option<usize> {
    if !text.starts_with(prefix) {
        return None;
    }
    let bytes = text.as_bytes();
    let mut end = prefix.len();
    while end < bytes.len() && is_tail(bytes[end]) {
        end += 1;
    }
    if end.saturating_sub(prefix.len()) >= min_tail_len
        && !bytes
            .get(end)
            .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
    {
        Some(end)
    } else {
        None
    }
}

fn match_sandbox_workspace_prefix(text: &str) -> Option<usize> {
    let lower = text.to_ascii_lowercase();
    let needle = if lower.contains("sessions/workspaces/") {
        "sessions/workspaces/"
    } else if lower.contains("sessions\\workspaces\\") {
        "sessions\\workspaces\\"
    } else {
        return None;
    };
    let bytes = text.as_bytes();
    let starts_abs = (bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'\\' | b'/'))
        || bytes[0] == b'/';
    if !starts_abs {
        return None;
    }
    let marker = lower.find(needle)?;
    // Never cross whitespace, quotes, or URL delimiters before `sessions/...`.
    if lower[..marker].chars().any(|c| {
        c.is_whitespace()
            || matches!(c, '"' | '\'' | '`' | '(' | ')' | '（' | '）')
    }) {
        return None;
    }
    let after_root = marker + needle.len();
    let rest = &text[after_root..];
    let sep_pos = rest.find(['/', '\\'])?;
    if sep_pos == 0 || rest[..sep_pos].chars().any(char::is_whitespace) {
        return None;
    }
    Some(after_root + sep_pos + 1)
}

fn strip_generated_work_ids(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0_usize;
    while i < bytes.len() {
        if let Some(advance) = match_sandbox_workspace_prefix(&text[i..])
            && !out.as_bytes().last().is_some_and(|b| {
                b.is_ascii_alphanumeric() || *b == b':' || *b == b'_'
            })
        {
            i += advance;
            continue;
        }
        for kw in ["work_id", "receipt_id", "submission_id"] {
            if text[i..].starts_with(kw) {
                let mut cursor = i + kw.len();
                while cursor < bytes.len()
                    && matches!(bytes[cursor], b' ' | b':' | b'=')
                {
                    cursor += 1;
                }
                let matched_end =
                    strip_prefixed_token(&text[cursor..], "w-", 10, |b| {
                        b.is_ascii_digit()
                    })
                    .or_else(|| {
                        strip_prefixed_token(&text[cursor..], "rcpt-", 8, |b| {
                            b.is_ascii_hexdigit() || b == b'-'
                        })
                    })
                    .or_else(|| {
                        strip_prefixed_token(
                            &text[cursor..],
                            "submission-",
                            16,
                            |b| b.is_ascii_hexdigit(),
                        )
                    })
                    .map(|rel| cursor + rel);
                if let Some(end) = matched_end {
                    while out.ends_with(' ') {
                        out.pop();
                    }
                    i = trim_matched_empty_parens(&mut out, text, end);
                    cursor = usize::MAX;
                }
                if cursor == usize::MAX {
                    break;
                }
            }
        }
        if i >= bytes.len() {
            break;
        }
        let prev_is_word = out
            .as_bytes()
            .last()
            .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_');
        if !prev_is_word
            && let Some(rel_end) =
                strip_prefixed_token(&text[i..], "w-", 10, |b| {
                    b.is_ascii_digit()
                })
                .or_else(|| {
                    strip_prefixed_token(&text[i..], "rcpt-", 8, |b| {
                        b.is_ascii_hexdigit() || b == b'-'
                    })
                })
                .or_else(|| {
                    strip_prefixed_token(&text[i..], "submission-", 16, |b| {
                        b.is_ascii_hexdigit()
                    })
                })
        {
            while out.ends_with(' ') {
                out.pop();
            }
            i = trim_matched_empty_parens(&mut out, text, i + rel_end);
            continue;
        }
        if let Some(ch) = text[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn sanitize_prose_segment(segment: &str) -> String {
    let mut kept_lines = Vec::new();
    for raw_line in segment.lines() {
        let trimmed = raw_line.trim();
        if is_control_signal_text(trimmed) {
            continue;
        }
        let raw_line = trimmed
            .strip_prefix("TARGET_SCOPE_TOO_BROAD:")
            .map_or(raw_line, str::trim_start);
        let replaced = raw_line
            .replace("[WorkEventBatch]", "")
            .replace("[ChildWorksReadOnlySnapshot]", "")
            .replace("[WorkerCapabilities]", "")
            .replace("（`notice.target_scope_too_broad`）", "")
            .replace("(`notice.target_scope_too_broad`)", "")
            .replace("`notice.target_scope_too_broad`", "")
            .replace("notice.target_scope_too_broad", "")
            .replace("派个后台 Worker", "安排后台任务")
            .replace("派个后台Worker", "安排后台任务")
            .replace("派个 Worker", "安排任务")
            .replace("派个Worker", "安排任务")
            .replace("再派 Worker", "再安排")
            .replace("再派Worker", "再安排")
            .replace("后台 Worker", "后台任务")
            .replace("后台Worker", "后台任务")
            .replace("background Worker", "background task")
            .replace("background worker", "background task")
            .replace("Worker session", "background task");
        let stripped = strip_generated_work_ids(&replaced);
        let stripped = if stripped.contains("Worker")
            && !stripped.contains("Service Worker")
            && !stripped.contains("Web Worker")
        {
            stripped.replace("Worker", "后台任务")
        } else {
            stripped
        };
        let cleaned = if stripped == raw_line {
            raw_line.to_owned()
        } else {
            stripped.replace("  ", " ").trim_end().to_owned()
        };
        if !raw_line.trim().is_empty() && cleaned.trim().is_empty() {
            continue;
        }
        kept_lines.push(cleaned);
    }
    kept_lines.join("\n").trim().to_owned()
}

/// Remove leaked internal execution identifiers, role jargon, and control
/// tokens from user-facing assistant text while leaving fenced code blocks
/// and surrounding fence-separating newlines intact.
#[must_use]
pub fn sanitize_user_facing_text(text: &str) -> String {
    let mut out = String::new();
    let chunks: Vec<&str> = text.split("```").collect();
    let last_idx = chunks.len().saturating_sub(1);
    for (idx, chunk) in chunks.into_iter().enumerate() {
        if idx > 0 {
            out.push_str("```");
        }
        if idx % 2 == 1 {
            out.push_str(chunk);
        } else {
            let leading_nl_count = if idx > 0 {
                chunk
                    .chars()
                    .take_while(|c| matches!(*c, '\r' | '\n'))
                    .filter(|c| *c == '\n')
                    .count()
            } else {
                0
            };
            let trailing_nl_count = if idx < last_idx {
                chunk
                    .chars()
                    .rev()
                    .take_while(|c| matches!(*c, '\r' | '\n'))
                    .filter(|c| *c == '\n')
                    .count()
            } else {
                0
            };
            let cleaned = sanitize_prose_segment(chunk);
            if !cleaned.is_empty() {
                for _ in 0..leading_nl_count {
                    out.push('\n');
                }
                out.push_str(&cleaned);
            }
            for _ in 0..trailing_nl_count {
                out.push('\n');
            }
        }
    }
    out.trim().to_owned()
}

fn format_evidence_footer(
    body_text: &str,
    sources: &[String],
    data_timestamp: Option<&str>,
    missing_items: &[String],
    artifact_count: usize,
    missing_label: &str,
) -> Vec<String> {
    let mut extras = Vec::new();
    let missing_sources: Vec<String> = sources
        .iter()
        .map(|s| sanitize_user_facing_text(s.trim()))
        .filter(|s| !s.is_empty() && !body_text.contains(s.as_str()))
        .collect();
    if !missing_sources.is_empty() {
        extras.push(format!("来源：{}", missing_sources.join("、")));
    }
    if let Some(ts) = data_timestamp {
        let clean_ts = sanitize_user_facing_text(ts.trim());
        if !clean_ts.is_empty() && !body_text.contains(&clean_ts) {
            extras.push(format!("数据时点：{clean_ts}"));
        }
    }
    // A filename in a title or a success claim is not a missing-item notice.
    let mut unmentioned_missing = Vec::new();
    if !missing_items.is_empty() {
        let reported = explicit_missing_items(body_text);
        for item in missing_items {
            let clean = sanitize_user_facing_text(item.trim());
            if !clean.is_empty()
                && !reported.iter().any(|seen| {
                    seen == &clean
                        || seen.trim_end_matches(['.', '。']) == clean
                })
                && !unmentioned_missing.contains(&clean)
            {
                unmentioned_missing.push(clean);
            }
        }
    }
    if !unmentioned_missing.is_empty() {
        extras.push(format!(
            "{missing_label}：{}",
            unmentioned_missing.join("、")
        ));
    }
    if body_text.trim().is_empty() && artifact_count > 0 {
        extras.push(format!("已交付 {artifact_count} 份文件。"));
    }
    extras
}

#[must_use]
pub(in crate::handle) fn render_question_result_text(
    rec: &QuestionResultRecord,
) -> String {
    if rec.result_key.starts_with("paste:") {
        return rec.body.replace("\r\n", "\n").trim().to_owned();
    }
    let body = sanitize_user_facing_text(rec.body.trim());
    let clean_title = sanitize_user_facing_text(rec.worker_title.trim());
    let title = clean_title.trim();
    let mut base = if title.is_empty()
        || is_generated_work_id(title)
        || body.starts_with(&format!("**{title}**"))
    {
        body
    } else if body.is_empty() {
        format!("**{title}**")
    } else {
        format!("**{title}**\n\n{body}")
    };
    let extras = format_evidence_footer(
        &base,
        &rec.sources,
        rec.data_timestamp.as_deref(),
        &rec.missing_items,
        rec.artifact_ids.len(),
        "缺项",
    );
    if !extras.is_empty() {
        if !base.trim().is_empty() {
            base.push_str("\n\n");
        }
        base.push_str(&extras.join("\n"));
    }
    base
}

/// Render an authoritative synthesized summary anchored to a group of committed
/// `QuestionResultRecord` entries sharing one `origin_message_id`, preserving any
/// underlying sources, timestamps, missing items, or artifact counts omitted by
/// the summary prose.
#[must_use]
pub(in crate::handle) fn render_origin_group_text(
    summary_body: &str,
    records: &[&QuestionResultRecord],
) -> String {
    let mut base = sanitize_user_facing_text(summary_body.trim());
    let mut all_sources = Vec::new();
    let mut latest_ts: Option<String> = None;
    let mut all_missing = Vec::new();
    let mut total_artifacts = 0_usize;
    for rec in records {
        for s in &rec.sources {
            if !all_sources.contains(s) {
                all_sources.push(s.clone());
            }
        }
        if let Some(ts) = &rec.data_timestamp {
            latest_ts = Some(ts.clone());
        }
        // Settlement already merged explicit data gaps with missing files.
        // Re-parsing the original prose would revive resolved warnings.
        for m in &rec.missing_items {
            if !all_missing.contains(m) {
                all_missing.push(m.clone());
            }
        }
        total_artifacts += rec.artifact_ids.len();
    }
    let extras = format_evidence_footer(
        &base,
        &all_sources,
        latest_ts.as_deref(),
        &all_missing,
        total_artifacts,
        // A later reply may address an earlier member's gap. Preserve the
        // receipt without claiming that the group still needs the same input.
        if records.iter().any(|r| r.missing_items.is_empty()) {
            "成员提交时的缺项"
        } else {
            "缺项"
        },
    );
    if !extras.is_empty() {
        if !base.trim().is_empty() {
            base.push_str("\n\n");
        }
        base.push_str(&extras.join("\n"));
    }
    base
}

#[cfg(test)]
mod report_tests;
