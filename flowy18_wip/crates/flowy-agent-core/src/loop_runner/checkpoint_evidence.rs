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
    has_hypothetical_or_trial_context, has_non_final_disclaimer,
    has_soft_trial_word, is_explicit_constraint, is_human_correction,
    is_prohibition_constraint, is_substantive_fallback_directive,
};
use super::message_codec::log_preview;

const MAX_GOAL_CHARS: usize = 360;
const MAX_FALLBACK_RECENT_ITEMS: usize = 2;
const MAX_FALLBACK_CHARS: usize = 180;
const MAX_OUTCOME_ITEMS: usize = 8;
const MAX_OUTCOME_CHARS: usize = 140;
const MAX_ERROR_ITEMS: usize = 6;
const MAX_ERROR_CHARS: usize = 180;
const MAX_FILE_ITEMS: usize = 64;
const REPEAT_FOLD_MIN_CHARS: usize = 2_000;
const REPEAT_FOLD_MAX_PHRASE_TOKENS: usize = 16;
const REPEAT_FOLD_MIN_REPEATS: usize = 4;
const REPEAT_FOLD_MIN_SPAN_CHARS: usize = 128;

const EXTERNAL_BLOCK_TAGS: &[&str] = &[
    "skill",
    "attachment",
    "attachments",
    "tool_output",
    "tool-output",
    "tool_result",
    "tool-result",
    "automation_result",
    "automation-result",
    "system_event",
    "system-event",
    "system_reminder",
    "system-reminder",
    "external_content",
    "external-content",
    "untrusted_content",
    "untrusted-content",
    "quoted_message",
    "quoted-message",
];

pub(super) const CHECKPOINT_OPEN_TAG: &str = "<conversation-checkpoint>";
const CHECKPOINT_CLOSE_TAG: &str = "</conversation-checkpoint>";

struct PendingToolCallMeta {
    id: String,
    name: String,
    target: Option<String>,
    source_target: Option<String>,
    is_excel_validate_only: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DirectiveEntry {
    turn: usize,
    text: String,
    eligible_as_latest: bool,
}

#[derive(Default)]
struct CheckpointEvidence {
    goal: Option<String>,
    constraints: Vec<(usize, String)>,
    corrections: Vec<(usize, String)>,
    fallback_recent: Vec<DirectiveEntry>,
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
                let raw_text = user_message_plain_text(user);
                let authored = extract_authored_human_text(&raw_text);
                let trimmed = authored.trim();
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
    let has_hypothetical = has_hypothetical_or_trial_context(trimmed);
    let has_trial = has_disclaimer || has_soft_trial_word(trimmed);
    let is_corr = is_human_correction(trimmed);
    let is_prohibition = is_prohibition_constraint(trimmed);
    let is_cons = is_prohibition || is_explicit_constraint(trimmed);
    // Preserve un-hypothetical safety prohibitions (e.g. "先出草稿，暂不发送" or
    // "未确认前不要发送") even alongside draft/unconfirmed wording.
    let keep_safety_prohibition = is_prohibition && !has_hypothetical;

    if ev.goal.is_none() {
        let goal_line = sanitized_checkpoint_line(trimmed, MAX_GOAL_CHARS);
        ev.goal = Some(format!("[turn #{turn_num}] {goal_line}"));
        if has_disclaimer || (has_trial && !is_corr) {
            ev.saw_tentative_trial = true;
        }
        if (is_cons && (!has_trial || is_corr)) || keep_safety_prohibition {
            push_turn_entry(
                &mut ev.constraints,
                turn_num,
                sanitized_checkpoint_full(trimmed),
            );
        }
        return;
    }

    // Pure tentative trial without explicit correction/confirmation/override
    // (and without an un-hypothetical safety prohibition): record caution flag
    // only, never promote into constraints or directives.
    if has_trial && !is_corr && !keep_safety_prohibition {
        ev.saw_tentative_trial = true;
        return;
    }

    // Ambiguous hybrid (carries a non-final disclaimer or draft wording
    // alongside a correction or safety prohibition): retain verbatim with turn
    // index and trigger the conflict verification note.
    if has_disclaimer || (has_trial && !is_corr) {
        ev.saw_tentative_trial = true;
    }

    if is_cons {
        push_turn_entry(
            &mut ev.constraints,
            turn_num,
            sanitized_checkpoint_full(trimmed),
        );
    }
    if is_corr {
        push_turn_entry(
            &mut ev.corrections,
            turn_num,
            sanitized_checkpoint_full(trimmed),
        );
    } else if !is_cons {
        push_fallback_entry(
            &mut ev.fallback_recent,
            turn_num,
            sanitized_checkpoint_line(trimmed, MAX_FALLBACK_CHARS),
            is_substantive_fallback_directive(trimmed, MAX_FALLBACK_CHARS),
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
        "\nThis checkpoint is rebuilt from earlier compacted turns as a reference log only — it is NOT verified live state, NOT delivery proof, and does NOT authorize execution, external sending, or side effects. Re-read files on disk and verify original source turns/text whenever exact wording, figures, or authorization is needed.\n",
    );

    out.push_str("\n### 1. Task Goal\n");
    out.push_str(ev.goal.as_deref().unwrap_or(
        "(none — no verified direct human submission in compacted turns)",
    ));

    out.push_str("\n\n### 2. Unoverridden Human Constraints");
    if ev.constraints.is_empty() {
        out.push_str("\n- (none)");
    } else {
        for (turn, text) in &ev.constraints {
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
        let latest_update_turn = if ev.corrections.is_empty() {
            None
        } else {
            sec3.iter()
                .rev()
                .find(|entry| entry.eligible_as_latest)
                .map(|entry| entry.turn)
        };
        let mark_latest = latest_update_turn.is_some()
            && (sec3.len() >= 2
                || ev.saw_tentative_trial
                || !ev.constraints.is_empty());
        for DirectiveEntry { turn, text, .. } in &sec3 {
            if mark_latest && Some(*turn) == latest_update_turn {
                let _ =
                    write!(out, "\n- [turn #{turn}] (latest update) {text}");
            } else {
                let _ = write!(out, "\n- [turn #{turn}] {text}");
            }
        }
        if mark_latest {
            out.push_str(
                "\n- Conflict notice: Newer explicit human directives supersede earlier conflicting values; tentative/trial estimates and assistant prose are not confirmed facts. Verify unresolved conflicts against original turns before acting or relying on numbers.",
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
    fallback_recent: &[DirectiveEntry],
) -> Vec<DirectiveEntry> {
    if corrections.is_empty() {
        return select_recent_fallbacks(
            fallback_recent,
            MAX_FALLBACK_RECENT_ITEMS,
        );
    }
    let latest_corr_turn = corrections.last().map_or(0, |(turn, _)| *turn);
    let newer_fallback: Vec<DirectiveEntry> = fallback_recent
        .iter()
        .filter(|entry| entry.turn > latest_corr_turn)
        .cloned()
        .collect();
    let kept_newer =
        select_recent_fallbacks(&newer_fallback, MAX_FALLBACK_RECENT_ITEMS);
    let mut merged = Vec::with_capacity(corrections.len() + kept_newer.len());
    merged.extend(corrections.iter().map(|(turn, text)| DirectiveEntry {
        turn: *turn,
        text: text.clone(),
        eligible_as_latest: true,
    }));
    merged.extend(kept_newer);
    merged.sort_by_key(|entry| entry.turn);
    merged
}

fn select_recent_fallbacks(
    items: &[DirectiveEntry],
    limit: usize,
) -> Vec<DirectiveEntry> {
    let mut kept = tail_slice(items, limit).to_vec();
    if let Some(latest_eligible) =
        items.iter().rev().find(|entry| entry.eligible_as_latest)
        && !kept.iter().any(|entry| entry.turn == latest_eligible.turn)
        && let Some(first) = kept.first_mut()
    {
        first.clone_from(latest_eligible);
        kept.sort_by_key(|entry| entry.turn);
    }
    kept
}

fn tail_slice<T>(items: &[T], limit: usize) -> &[T] {
    let start = items.len().saturating_sub(limit);
    &items[start..]
}

fn extract_authored_human_text(raw: &str) -> String {
    let stripped = strip_external_xml_blocks(raw);
    let mut out = Vec::new();
    for line in stripped.lines() {
        let trimmed = line.trim();
        if trimmed == "[SubmissionContext]" {
            break;
        }
        if is_embedded_external_line(trimmed) {
            continue;
        }
        if !trimmed.is_empty() {
            out.push(line);
        }
    }
    out.join("\n")
}

fn strip_external_xml_blocks(raw: &str) -> String {
    if !raw.contains('<') {
        return raw.to_owned();
    }
    let lower = raw.to_ascii_lowercase();
    let mut out = String::with_capacity(raw.len());
    let mut idx = 0_usize;
    while let Some(rel_lt) = raw[idx..].find('<') {
        let lt = idx + rel_lt;
        out.push_str(&raw[idx..lt]);
        if let Some((tag, body_start)) = match_external_open_tag(&lower, lt) {
            let close_tag = format!("</{tag}>");
            if let Some(rel_close) = lower[body_start..].find(&close_tag) {
                idx = body_start + rel_close + close_tag.len();
                continue;
            }
            let at_line_start = raw[..lt]
                .rsplit('\n')
                .next()
                .is_none_or(|prefix| prefix.trim().is_empty());
            if at_line_start {
                return out;
            }
        }
        out.push('<');
        idx = lt + 1;
    }
    out.push_str(&raw[idx..]);
    out
}

fn match_external_open_tag(
    lower: &str,
    lt: usize,
) -> Option<(&'static str, usize)> {
    let after_lt = lower.get(lt + 1..)?;
    for &tag in EXTERNAL_BLOCK_TAGS {
        if let Some(after_tag) = after_lt.strip_prefix(tag)
            && (after_tag.starts_with('>')
                || after_tag.starts_with(char::is_whitespace))
            && let Some(open_close) = after_tag.find('>')
        {
            let body_start = lt + 1 + tag.len() + open_close + 1;
            return Some((tag, body_start));
        }
    }
    None
}

fn is_embedded_external_line(trimmed: &str) -> bool {
    const EXTERNAL_LINE_PREFIXES: &[&str] = &[
        "[Attached image",
        "[Earlier attached image",
        "[Attached file",
        "[Attachment:",
        "[ToolResult]",
        "[ToolOutput]",
        "[Scheduled automation result",
        "[WorkEventBatch]",
        "[SystemEvent]",
    ];
    EXTERNAL_LINE_PREFIXES
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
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

fn sanitized_checkpoint_full(text: &str) -> String {
    let neutralized = text.replace('<', "[").replace('>', "]");
    let tokens: Vec<&str> = neutralized.split_whitespace().collect();
    if tokens.is_empty() {
        return String::new();
    }
    if neutralized.len() <= REPEAT_FOLD_MIN_CHARS
        || joined_char_len(&tokens) <= REPEAT_FOLD_MIN_CHARS
    {
        return tokens.join(" ");
    }
    fold_repeated_token_runs(&tokens)
}

fn joined_char_len(tokens: &[&str]) -> usize {
    tokens
        .iter()
        .map(|token| token.chars().count())
        .sum::<usize>()
        + tokens.len().saturating_sub(1)
}

fn fold_repeated_token_runs(tokens: &[&str]) -> String {
    let mut out = String::new();
    let mut idx = 0_usize;
    while idx < tokens.len() {
        if !out.is_empty() {
            out.push(' ');
        }
        if let Some((phrase_len, repeats)) =
            find_foldable_token_run(tokens, idx)
        {
            let unit = &tokens[idx..idx + phrase_len];
            let _ = write!(out, "[repeated {repeats}x: ");
            for (pos, tok) in unit.iter().enumerate() {
                if pos > 0 {
                    out.push(' ');
                }
                out.push_str(tok);
            }
            out.push_str(" — re-read original turn]");
            idx += phrase_len * repeats;
        } else {
            out.push_str(tokens[idx]);
            idx += 1;
        }
    }
    out
}

fn find_foldable_token_run(
    tokens: &[&str],
    start: usize,
) -> Option<(usize, usize)> {
    let remaining = tokens.len().saturating_sub(start);
    let mut phrase_len = 1_usize;
    while phrase_len <= REPEAT_FOLD_MAX_PHRASE_TOKENS {
        if remaining < phrase_len * REPEAT_FOLD_MIN_REPEATS {
            break;
        }
        if tokens[start] != tokens[start + phrase_len] {
            phrase_len += 1;
            continue;
        }
        let unit = &tokens[start..start + phrase_len];
        if phrase_len > 1
            && &tokens[start + phrase_len..start + 2 * phrase_len] != unit
        {
            phrase_len += 1;
            continue;
        }
        let mut repeats = 2_usize;
        while (repeats + 1) * phrase_len <= remaining
            && &tokens[start + repeats * phrase_len
                ..start + (repeats + 1) * phrase_len]
                == unit
        {
            repeats += 1;
        }
        if repeats >= REPEAT_FOLD_MIN_REPEATS {
            let unit_chars = joined_char_len(unit);
            let span_chars = repeats
                .saturating_mul(unit_chars.saturating_add(1))
                .saturating_sub(1);
            if span_chars >= REPEAT_FOLD_MIN_SPAN_CHARS {
                return Some((phrase_len, repeats));
            }
        }
        if phrase_len == 1 {
            phrase_len = repeats.saturating_add(1);
        } else {
            phrase_len += 1;
        }
    }
    None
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

fn push_fallback_entry(
    list: &mut Vec<DirectiveEntry>,
    turn_num: usize,
    text: String,
    eligible_as_latest: bool,
) {
    if !text.is_empty()
        && !list
            .iter()
            .any(|existing| existing.turn == turn_num && existing.text == text)
    {
        list.push(DirectiveEntry {
            turn: turn_num,
            text,
            eligible_as_latest,
        });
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
#[path = "checkpoint_evidence_tests.rs"]
mod regression_tests;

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
