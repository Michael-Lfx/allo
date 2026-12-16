//! Deterministic evidence extraction and `<conversation-checkpoint>` rendering.
//!
//! Captures verified human goals, unoverridden explicit constraints,
//! chronological corrections, paired non-preflight historical tool clues, and
//! open errors — never promoting assistant prose, pure trial estimates, failed
//! / missing / preflight tool calls, or unverified delivery claims.

use std::collections::{BTreeSet, HashSet};
use std::fmt::Write as _;

use rpi_agent::AgentMessage;
use rpi_ai::types::{Content, UserContent, UserMessage};

use super::context_compaction::MessageProvenance;
use super::directive_classifier::{
    has_non_final_disclaimer, has_soft_trial_word, is_explicit_constraint,
    is_human_correction,
};
use super::message_codec::log_preview;

const MAX_GOAL_CHARS: usize = 360;
const MAX_CONSTRAINT_ITEMS: usize = 6;
const MAX_CONSTRAINT_CHARS: usize = 180;
const MAX_CORRECTION_ITEMS: usize = 6;
const MAX_CORRECTION_CHARS: usize = 180;
const MAX_FALLBACK_RECENT_ITEMS: usize = 2;
const MAX_OUTCOME_ITEMS: usize = 8;
const MAX_OUTCOME_CHARS: usize = 140;
const MAX_ERROR_ITEMS: usize = 6;
const MAX_ERROR_CHARS: usize = 180;
const MAX_FILE_ITEMS: usize = 64;

pub(super) const CHECKPOINT_OPEN_TAG: &str = "<conversation-checkpoint>";
const CHECKPOINT_CLOSE_TAG: &str = "</conversation-checkpoint>";

struct PendingToolCallMeta {
    id: String,
    name: String,
    target: Option<String>,
    source_target: Option<String>,
    is_excel_validate_only: bool,
}

#[derive(Default)]
struct CheckpointEvidence {
    goal: Option<String>,
    constraints: Vec<(usize, String)>,
    corrections: Vec<(usize, String)>,
    fallback_recent: Vec<(usize, String)>,
    saw_tentative_trial: bool,
    written_files: BTreeSet<String>,
    read_files: BTreeSet<String>,
    tool_outcomes: Vec<String>,
    open_errors: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WriteToolOutcome {
    Written,
    PreflightValidated,
    PreflightBlocked,
    FailedOrMissing,
}

/// Builds a deterministic, tag-neutralized `<conversation-checkpoint>` body
/// from the dropped prefix slice `dropped`.
#[must_use]
pub(super) fn build_evidence_checkpoint(
    dropped: &[AgentMessage],
    provenances: &[MessageProvenance],
    read_only_tools: &HashSet<String>,
) -> String {
    let mut ev = CheckpointEvidence::default();
    let mut pending_calls: Vec<PendingToolCallMeta> = Vec::new();
    let mut human_turn_num = 0_usize;

    for (idx, msg) in dropped.iter().enumerate() {
        let provenance = provenances
            .get(idx)
            .copied()
            .unwrap_or(MessageProvenance::Unknown);
        match msg {
            AgentMessage::User(user) => {
                if !provenance.is_genuine_human() {
                    continue;
                }
                let text = user_message_plain_text(user);
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    continue;
                }
                human_turn_num = human_turn_num.saturating_add(1);
                record_human_turn(&mut ev, human_turn_num, trimmed);
            }
            AgentMessage::Assistant(assistant) => {
                // DM-02: Never promote assistant prose into facts or decisions.
                for block in &assistant.content {
                    if let Content::ToolCall(call) = block {
                        let is_excel_validate_only = matches!(
                            call.name.as_str(),
                            "create_xlsx" | "edit_xlsx"
                        ) && call
                            .arguments
                            .get("validate_only")
                            .and_then(serde_json::Value::as_bool)
                            == Some(true);
                        pending_calls.push(PendingToolCallMeta {
                            id: call.id.clone(),
                            name: call.name.clone(),
                            target: extract_tool_target(
                                &call.name,
                                &call.arguments,
                            ),
                            source_target: extract_source_path(&call.arguments),
                            is_excel_validate_only,
                        });
                    }
                }
            }
            AgentMessage::ToolResult(result) => {
                record_tool_result(
                    &mut ev,
                    &mut pending_calls,
                    result,
                    read_only_tools,
                );
            }
            AgentMessage::Custom(_) => {}
        }
    }

    for written in &ev.written_files {
        ev.read_files.remove(written);
    }

    render_checkpoint(&ev)
}

fn record_human_turn(
    ev: &mut CheckpointEvidence,
    turn_num: usize,
    trimmed: &str,
) {
    let has_disclaimer = has_non_final_disclaimer(trimmed);
    let has_trial = has_disclaimer || has_soft_trial_word(trimmed);
    let is_corr = is_human_correction(trimmed);
    let is_cons = is_explicit_constraint(trimmed);

    if ev.goal.is_none() {
        let goal_line = sanitized_checkpoint_line(trimmed, MAX_GOAL_CHARS);
        ev.goal = Some(format!("[turn #{turn_num}] {goal_line}"));
        if is_cons && (!has_trial || is_corr) {
            push_turn_entry(
                &mut ev.constraints,
                turn_num,
                sanitized_checkpoint_line(trimmed, MAX_CONSTRAINT_CHARS),
            );
        }
        return;
    }

    // Pure tentative trial without explicit correction/confirmation/override:
    // record caution flag only, never promote into constraints or directives.
    if has_trial && !is_corr {
        ev.saw_tentative_trial = true;
        return;
    }

    // Ambiguous hybrid (carries both a non-final disclaimer and correction cue):
    // retain verbatim with turn index and trigger the conflict verification note.
    if has_disclaimer {
        ev.saw_tentative_trial = true;
    }

    if is_cons {
        push_turn_entry(
            &mut ev.constraints,
            turn_num,
            sanitized_checkpoint_line(trimmed, MAX_CONSTRAINT_CHARS),
        );
    }
    if is_corr {
        push_turn_entry(
            &mut ev.corrections,
            turn_num,
            sanitized_checkpoint_line(trimmed, MAX_CORRECTION_CHARS),
        );
    } else if !is_cons {
        push_turn_entry(
            &mut ev.fallback_recent,
            turn_num,
            sanitized_checkpoint_line(trimmed, MAX_CORRECTION_CHARS),
        );
    }
}

fn record_tool_result(
    ev: &mut CheckpointEvidence,
    pending_calls: &mut Vec<PendingToolCallMeta>,
    result: &rpi_ai::types::ToolResultMessage,
    read_only_tools: &HashSet<String>,
) {
    let matched_idx = pending_calls.iter().position(|entry| {
        entry.id == result.tool_call_id
            && (result.tool_name.is_empty() || entry.name == result.tool_name)
    });
    let Some(pos) = matched_idx else {
        if result.is_error {
            let detail = sanitized_checkpoint_line(
                &tool_result_plain_text(result),
                MAX_ERROR_CHARS,
            );
            push_bounded_recent(
                &mut ev.open_errors,
                format!("`{}` error: {detail}", result.tool_name),
                MAX_ERROR_ITEMS,
            );
        }
        return;
    };
    let matched = pending_calls.remove(pos);
    let tool_name = matched.name.as_str();
    let result_text = tool_result_plain_text(result);
    if result.is_error {
        let detail = sanitized_checkpoint_line(&result_text, MAX_ERROR_CHARS);
        push_bounded_recent(
            &mut ev.open_errors,
            format!("`{tool_name}` error: {detail}"),
            MAX_ERROR_ITEMS,
        );
        return;
    }

    match tool_name {
        "write_file" | "edit_file" | "create_deck" | "create_docx"
        | "create_xlsx" | "edit_xlsx" | "write_plan" | "edit_docx"
        | "edit_deck" => {
            if tool_name == "edit_xlsx"
                && let Some(src) = matched.source_target
                && ev.read_files.len() < MAX_FILE_ITEMS
            {
                ev.read_files.insert(src);
            }
            let outcome = classify_write_tool_outcome(
                &result_text,
                matched.is_excel_validate_only
                    || read_only_tools.contains(tool_name),
            );
            match outcome {
                WriteToolOutcome::Written => {
                    if let Some(path) = matched.target
                        && ev.written_files.len() < MAX_FILE_ITEMS
                    {
                        ev.written_files.insert(path);
                    }
                }
                WriteToolOutcome::PreflightValidated => {
                    if let Some(path) = matched.target {
                        push_bounded_recent(
                            &mut ev.tool_outcomes,
                            format!(
                                "`{tool_name}` preflight/validate_only (no write): {path}"
                            ),
                            MAX_OUTCOME_ITEMS,
                        );
                    }
                }
                WriteToolOutcome::PreflightBlocked => {
                    if let Some(path) = matched.target {
                        push_bounded_recent(
                            &mut ev.open_errors,
                            format!(
                                "`{tool_name}` preflight blocked (no write): {path}"
                            ),
                            MAX_ERROR_ITEMS,
                        );
                    }
                }
                WriteToolOutcome::FailedOrMissing => {
                    let label =
                        matched.target.as_deref().unwrap_or("(no path)");
                    let detail = sanitized_checkpoint_line(
                        &result_text,
                        MAX_ERROR_CHARS,
                    );
                    push_bounded_recent(
                        &mut ev.open_errors,
                        format!(
                            "`{tool_name}` did not write ({label}): {detail}"
                        ),
                        MAX_ERROR_ITEMS,
                    );
                }
            }
        }
        "read_file" | "inspect_file" | "inspect_office" => {
            if let Some(path) = matched.target
                && ev.read_files.len() < MAX_FILE_ITEMS
            {
                ev.read_files.insert(path);
            }
        }
        "verify_artifact" | "verify_deck" => {
            if let Some(path) = matched.target {
                match parse_verify_ok_status(&result_text) {
                    Some(true) => push_bounded_recent(
                        &mut ev.tool_outcomes,
                        format!("`{tool_name}` check ok: {path}"),
                        MAX_OUTCOME_ITEMS,
                    ),
                    Some(false) => push_bounded_recent(
                        &mut ev.open_errors,
                        format!("`{tool_name}` check failed: {path}"),
                        MAX_ERROR_ITEMS,
                    ),
                    None => push_bounded_recent(
                        &mut ev.tool_outcomes,
                        format!(
                            "`{tool_name}` historical call (status unverified): {path}"
                        ),
                        MAX_OUTCOME_ITEMS,
                    ),
                }
            }
        }
        "publish_file" => {
            if let Some(path) = matched.target {
                push_bounded_recent(
                    &mut ev.tool_outcomes,
                    format!(
                        "`publish_file` historical tool call (not live delivery proof): {path}"
                    ),
                    MAX_OUTCOME_ITEMS,
                );
            }
        }
        "powershell" | "bash" => {
            if let Some(cmd) = matched.target {
                push_bounded_recent(
                    &mut ev.tool_outcomes,
                    format!(
                        "`{tool_name}` ok: {}",
                        single_line_preview(&cmd, MAX_OUTCOME_CHARS)
                    ),
                    MAX_OUTCOME_ITEMS,
                );
            }
        }
        _ => {}
    }
}

fn render_checkpoint(ev: &CheckpointEvidence) -> String {
    let mut out = String::from(CHECKPOINT_OPEN_TAG);
    out.push_str(
        "\nThis checkpoint summarizes earlier compacted turns. Historical entries below are reference logs, not verified live facts or delivery proofs; re-read files on disk and check recent turns when exact state is needed.\n",
    );

    out.push_str("\n### 1. Task Goal\n");
    out.push_str(ev.goal.as_deref().unwrap_or(
        "(none — no verified direct human submission in compacted turns)",
    ));

    out.push_str("\n\n### 2. Unoverridden Human Constraints");
    let kept_constraints =
        select_foundational_constraints(&ev.constraints, MAX_CONSTRAINT_ITEMS);
    if kept_constraints.is_empty() {
        out.push_str("\n- (none)");
    } else {
        for (turn, text) in &kept_constraints {
            let _ = write!(out, "\n- [turn #{turn}] {text}");
        }
    }

    out.push_str(
        "\n\n### 3. Recent Human Corrections & Directives (Chronological)",
    );
    let sec3 = select_section3_entries(&ev.corrections, &ev.fallback_recent);
    if sec3.is_empty() {
        if ev.saw_tentative_trial {
            out.push_str(
                "\n- Conflict notice: Earlier turns contained tentative/trial estimates only (not confirmed facts); confirm final figures before relying on them.",
            );
        } else {
            out.push_str("\n- (none)");
        }
    } else {
        let has_updates = !ev.corrections.is_empty();
        let mark_latest = has_updates
            && (sec3.len() >= 2
                || ev.saw_tentative_trial
                || !kept_constraints.is_empty());
        for (i, (turn, text)) in sec3.iter().enumerate() {
            if mark_latest && i + 1 == sec3.len() {
                let _ =
                    write!(out, "\n- [turn #{turn}] (latest update) {text}");
            } else {
                let _ = write!(out, "\n- [turn #{turn}] {text}");
            }
        }
        if mark_latest {
            out.push_str(
                "\n- Conflict notice: Newer explicit human directives supersede earlier conflicting values; tentative/trial estimates and assistant prose are not confirmed facts. Verify unresolved conflicts before relying on numbers.",
            );
        } else if ev.saw_tentative_trial {
            out.push_str(
                "\n- Conflict notice: Earlier turns contained tentative/trial estimates only (not confirmed facts); confirm final figures before relying on them.",
            );
        }
    }

    out.push_str(
        "\n\n### 4. Historical File Tool Log (Unverified — Not Live Delivery Proof)\n<historical-file-writes>",
    );
    write_set_list(&mut out, &ev.written_files);
    out.push_str("\n</historical-file-writes>\n<historical-file-reads>");
    write_set_list(&mut out, &ev.read_files);
    out.push_str("\n</historical-file-reads>");

    out.push_str("\n\n### 5. Historical Tool Outcomes & Preflight Checks");
    write_bullet_list(&mut out, &ev.tool_outcomes);

    out.push_str("\n\n### 6. Open Errors & Pending Items");
    for err in &ev.open_errors {
        let _ = write!(out, "\n- {err}");
    }
    out.push_str(
        "\n- Continue from the uncompacted recent turns immediately below.\n",
    );
    out.push_str(CHECKPOINT_CLOSE_TAG);
    out
}

fn classify_write_tool_outcome(
    result_text: &str,
    declared_preflight: bool,
) -> WriteToolOutcome {
    let trimmed = result_text.trim();
    if trimmed.to_ascii_lowercase().starts_with("missing:") {
        return WriteToolOutcome::FailedOrMissing;
    }
    if trimmed.starts_with('{') {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
            if val.get("ok").and_then(serde_json::Value::as_bool) == Some(false)
            {
                return WriteToolOutcome::FailedOrMissing;
            }
            match val.get("status").and_then(serde_json::Value::as_str) {
                Some("missing" | "failed" | "error" | "reconcile") => {
                    return WriteToolOutcome::FailedOrMissing;
                }
                Some("blocked") => return WriteToolOutcome::PreflightBlocked,
                Some("validated") => {
                    return WriteToolOutcome::PreflightValidated;
                }
                _ => {}
            }
            let stage_preflight =
                val.get("stage").and_then(serde_json::Value::as_str)
                    == Some("preflight");
            let side_effect_none =
                val.get("side_effect").and_then(serde_json::Value::as_str)
                    == Some("none");
            if stage_preflight || side_effect_none {
                return WriteToolOutcome::PreflightValidated;
            }
        } else {
            // Fallback for truncated JSON payloads (e.g. >32K tool results).
            let compact = compact_json_ascii(trimmed);
            if compact.contains("\"ok\":false")
                || compact.contains("\"status\":\"missing\"")
                || compact.contains("\"status\":\"failed\"")
                || compact.contains("\"status\":\"error\"")
                || compact.contains("\"status\":\"reconcile\"")
            {
                return WriteToolOutcome::FailedOrMissing;
            }
            if compact.contains("\"status\":\"blocked\"") {
                return WriteToolOutcome::PreflightBlocked;
            }
            if compact.contains("\"stage\":\"preflight\"")
                || compact.contains("\"side_effect\":\"none\"")
                || compact.contains("\"status\":\"validated\"")
            {
                return WriteToolOutcome::PreflightValidated;
            }
        }
    }
    if declared_preflight {
        WriteToolOutcome::PreflightValidated
    } else {
        WriteToolOutcome::Written
    }
}

fn parse_verify_ok_status(result_text: &str) -> Option<bool> {
    let trimmed = result_text.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed) {
        return val.get("ok").and_then(serde_json::Value::as_bool);
    }
    let compact = compact_json_ascii(trimmed);
    if compact.contains("\"ok\":false") {
        Some(false)
    } else if compact.contains("\"ok\":true") {
        Some(true)
    } else {
        None
    }
}

fn compact_json_ascii(text: &str) -> String {
    text.chars()
        .filter(|ch| !ch.is_whitespace())
        .map(|ch| ch.to_ascii_lowercase())
        .collect()
}

fn select_section3_entries(
    corrections: &[(usize, String)],
    fallback_recent: &[(usize, String)],
) -> Vec<(usize, String)> {
    if corrections.is_empty() {
        return tail_slice(fallback_recent, MAX_FALLBACK_RECENT_ITEMS).to_vec();
    }
    let latest_corr_turn = corrections.last().map_or(0, |(turn, _)| *turn);
    let newer_fallback: Vec<(usize, String)> = fallback_recent
        .iter()
        .filter(|(turn, _)| *turn > latest_corr_turn)
        .cloned()
        .collect();
    let kept_newer = tail_slice(&newer_fallback, MAX_FALLBACK_RECENT_ITEMS);
    let corr_budget = MAX_CORRECTION_ITEMS.saturating_sub(kept_newer.len());
    let kept_corr = tail_slice(corrections, corr_budget);
    let mut merged = Vec::with_capacity(kept_corr.len() + kept_newer.len());
    merged.extend_from_slice(kept_corr);
    merged.extend_from_slice(kept_newer);
    merged.sort_by_key(|(turn, _)| *turn);
    merged
}

fn select_foundational_constraints(
    items: &[(usize, String)],
    limit: usize,
) -> Vec<(usize, String)> {
    if items.len() <= limit {
        return items.to_vec();
    }
    let head = limit / 2;
    let tail = limit.saturating_sub(head);
    let mut out = Vec::with_capacity(limit);
    out.extend_from_slice(&items[..head]);
    out.extend_from_slice(&items[items.len().saturating_sub(tail)..]);
    out
}

fn tail_slice<T>(items: &[T], limit: usize) -> &[T] {
    let start = items.len().saturating_sub(limit);
    &items[start..]
}

fn extract_tool_target(
    tool_name: &str,
    args: &serde_json::Value,
) -> Option<String> {
    let raw = match tool_name {
        "powershell" | "bash" => args.get("command"),
        "write_plan" => args
            .get("name")
            .or_else(|| args.get("path"))
            .or_else(|| args.get("file_path")),
        _ => args
            .get("path")
            .or_else(|| args.get("file_path"))
            .or_else(|| args.get("target_path"))
            .or_else(|| args.get("output_path")),
    };
    raw.and_then(serde_json::Value::as_str)
        .map(|s| sanitized_checkpoint_line(s, 260))
        .filter(|s| !s.is_empty())
}

fn extract_source_path(args: &serde_json::Value) -> Option<String> {
    args.get("source_path")
        .and_then(serde_json::Value::as_str)
        .map(|s| sanitized_checkpoint_line(s, 260))
        .filter(|s| !s.is_empty())
}

fn sanitized_checkpoint_line(text: &str, max_chars: usize) -> String {
    let neutralized = text.replace('<', "[").replace('>', "]");
    single_line_preview(&neutralized, max_chars)
}

pub(super) fn user_message_plain_text(user: &UserMessage) -> String {
    match &user.content {
        UserContent::Text(t) => t.clone(),
        UserContent::Blocks(blocks) => blocks
            .iter()
            .filter_map(|b| match b {
                Content::Text(t) => Some(t.text.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

fn tool_result_plain_text(result: &rpi_ai::types::ToolResultMessage) -> String {
    result
        .content
        .iter()
        .filter_map(|b| match b {
            Content::Text(t) => Some(t.text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn single_line_preview(text: &str, max_chars: usize) -> String {
    let collapsed: String =
        text.split_whitespace().collect::<Vec<_>>().join(" ");
    log_preview(&collapsed, max_chars)
}

fn push_turn_entry(
    list: &mut Vec<(usize, String)>,
    turn_num: usize,
    item: String,
) {
    if !item.is_empty()
        && !list
            .iter()
            .any(|(turn, existing)| *turn == turn_num && existing == &item)
    {
        list.push((turn_num, item));
    }
}

fn push_bounded_recent(list: &mut Vec<String>, item: String, max_len: usize) {
    if item.is_empty() || list.contains(&item) {
        return;
    }
    if list.len() >= max_len {
        list.remove(0);
    }
    list.push(item);
}

fn write_bullet_list(out: &mut String, items: &[String]) {
    if items.is_empty() {
        out.push_str("\n- (none)");
        return;
    }
    for item in items {
        let _ = write!(out, "\n- {item}");
    }
}

fn write_set_list(out: &mut String, items: &BTreeSet<String>) {
    if items.is_empty() {
        out.push_str("\n- (none)");
        return;
    }
    for item in items {
        let _ = write!(out, "\n- {item}");
    }
}

#[cfg(test)]
mod tests {
    use super::push_turn_entry;

    #[test]
    fn push_turn_entry_retains_cross_turn_repeats_and_dedups_same_turn() {
        let mut entries = Vec::new();
        push_turn_entry(&mut entries, 11, String::new());
        push_turn_entry(&mut entries, 11, "32 万含税".to_owned());
        push_turn_entry(&mut entries, 11, "32 万含税".to_owned());
        push_turn_entry(&mut entries, 12, "33 万含税".to_owned());
        push_turn_entry(&mut entries, 13, "32 万含税".to_owned());
        assert_eq!(
            entries,
            vec![
                (11, "32 万含税".to_owned()),
                (12, "33 万含税".to_owned()),
                (13, "32 万含税".to_owned()),
            ]
        );
    }
}
