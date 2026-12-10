//! Deliverable anchor summary formatting, prompt scope/proposal cues, and clause target matching.

use std::collections::BTreeMap;

use flowy_agent_core::{FactStatus, TrackedObject, TrackedObjectKind};

use super::super::contract::{
    contains_deck_role_word, extract_date_fact, extract_quote_fact,
};

pub(super) fn format_anchor_summary(
    obj: &TrackedObject,
    session_facts: &BTreeMap<String, String>,
) -> String {
    let mut parts = Vec::new();
    let label = match obj.filename.as_deref() {
        Some(name) => name.to_owned(),
        None if obj.kind == TrackedObjectKind::Record => {
            "会议记录归档".to_owned()
        }
        None if obj.extension.eq_ignore_ascii_case("xlsx") => {
            "报价表 (*.xlsx)".to_owned()
        }
        None => format!("*.{}", obj.extension),
    };
    parts.push(label);
    let effective_date = obj
        .overrides
        .get("date")
        .filter(|entry| entry.status == FactStatus::Confirmed)
        .map(|entry| entry.value.as_str())
        .or_else(|| session_facts.get("date").map(String::as_str));
    if let Some(date) = effective_date {
        parts.push(date.to_owned());
    }
    let effective_quote = obj
        .overrides
        .get("quote")
        .filter(|entry| entry.status == FactStatus::Confirmed)
        .map(|entry| entry.value.as_str())
        .or_else(|| session_facts.get("quote").map(String::as_str));
    if let Some(quote) = effective_quote {
        parts.push(quote.to_owned());
    }
    parts.join(" · ")
}

pub(super) fn refresh_anchor_summaries(
    objects: &mut [TrackedObject],
    session_facts: &BTreeMap<String, String>,
) {
    for obj in objects {
        if obj.kind == TrackedObjectKind::Deliverable {
            obj.anchor_summary = format_anchor_summary(obj, session_facts);
        }
    }
}

/// Detect whether `prompt` records a meeting note / pending proposal rather
/// than an authoritative update to formal deliverables.
#[must_use]
pub(super) fn is_proposal_or_record_prompt(prompt: &str) -> bool {
    let lower = prompt.to_ascii_lowercase();
    let strong_pending = [
        "尚待确认",
        "待确认",
        "暂未确认",
        "尚未确认",
        "未确认",
        "先别改正式文件",
        "别改正式文件",
        "不改正式文件",
        "先不改",
        "暂不修改",
        "可考虑",
        "pending confirmation",
        "do not modify",
        "don't modify",
    ]
    .iter()
    .any(|cue| lower.contains(cue));
    if strong_pending {
        return true;
    }
    let archival_note = [
        "会议记录",
        "会议纪要",
        "纪要归档",
        "归档记录",
        "先归档",
        "口头说",
        "口头提到",
        "仅记录",
        "先记一下",
        "记一下",
        "meeting note",
        "meeting minutes",
    ]
    .iter()
    .any(|cue| lower.contains(cue));
    let explicit_confirm =
        ["正式改", "已确认", "确认改", "立即更新", "confirmed"]
            .iter()
            .any(|cue| lower.contains(cue));
    archival_note && !explicit_confirm
}

pub(super) fn has_all_objects_scope_cue(prompt: &str) -> bool {
    let lower = prompt.to_ascii_lowercase();
    [
        "全部",
        "所有",
        "都改",
        "一起改",
        "同步改",
        "同步更新",
        "统一改",
        "all files",
        "all deliverables",
        "both ",
    ]
    .iter()
    .any(|cue| lower.contains(cue))
}

pub(super) fn has_demonstrative_ambiguity_cue(prompt: &str) -> bool {
    let lower = prompt.to_ascii_lowercase();
    [
        "刚才那份",
        "刚刚那份",
        "前面那份",
        "上面那份",
        "那份",
        "这份",
        "那个",
        "这个",
        "that one",
        "this one",
        "the previous one",
        "the last one",
    ]
    .iter()
    .any(|cue| lower.contains(cue))
}

pub(super) fn split_clauses(prompt: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0_usize;
    let chars: Vec<(usize, char)> = prompt.char_indices().collect();
    for idx in 0..chars.len() {
        let (byte_pos, ch) = chars[idx];
        let is_split = matches!(ch, '，' | '。' | '；' | ';' | '\n')
            || (ch == ','
                && !chars
                    .get(idx + 1)
                    .is_some_and(|(_, next)| next.is_ascii_digit()));
        if is_split {
            let slice = prompt[start..byte_pos].trim();
            if !slice.is_empty() {
                out.push(slice);
            }
            start = byte_pos + ch.len_utf8();
        }
    }
    let tail = prompt[start..].trim();
    if !tail.is_empty() {
        out.push(tail);
    }
    out
}

pub(super) fn match_clause_deliverables(
    clause: &str,
    objects: &[TrackedObject],
) -> Vec<String> {
    let lower = clause.to_ascii_lowercase();
    let mut matched = Vec::new();
    // 1. Exact filename or filename stem match.
    for obj in objects {
        if obj.kind != TrackedObjectKind::Deliverable {
            continue;
        }
        if let Some(name) = obj.filename.as_deref() {
            let name_lower = name.to_ascii_lowercase();
            let stem = name
                .rsplit_once('.')
                .map_or(name, |(s, _)| s)
                .to_ascii_lowercase();
            if lower.contains(&name_lower)
                || (!stem.is_empty()
                    && stem.chars().count() >= 3
                    && lower.contains(&stem))
            {
                matched.push(obj.object_id.clone());
            }
        }
    }
    if !matched.is_empty() {
        return matched;
    }
    // Never hijack an explicit all-objects clause via a loose role word.
    if has_all_objects_scope_cue(clause) {
        return matched;
    }
    // 2. Role/extension cue only when it identifies a unique deliverable of that format.
    let role_ext = if clause.contains("报价表")
        || lower.contains("excel")
        || lower.contains(".xlsx")
    {
        Some("xlsx")
    } else if lower.contains("word") || lower.contains(".docx") {
        Some("docx")
    } else if contains_deck_role_word(clause) {
        Some("pptx")
    } else {
        None
    };
    if let Some(ext) = role_ext {
        let candidates: Vec<&TrackedObject> = objects
            .iter()
            .filter(|obj| {
                obj.kind == TrackedObjectKind::Deliverable
                    && obj.extension.eq_ignore_ascii_case(ext)
            })
            .collect();
        if candidates.len() == 1 {
            matched.push(candidates[0].object_id.clone());
        }
    }
    matched
}

pub(super) fn clause_is_untouched_marker(clause: &str) -> bool {
    let lower = clause.to_ascii_lowercase();
    let has_value = extract_date_fact(clause).is_some()
        || extract_quote_fact(clause).is_some();
    if has_value {
        return false;
    }
    [
        "不动",
        "保持原样",
        "不用改",
        "不改",
        "unchanged",
        "leave as is",
    ]
    .iter()
    .any(|cue| lower.contains(cue))
}
