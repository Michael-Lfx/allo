//! Sidebar session preview extraction and verification/artifact card line folding.

use crate::handle::{ChatLine, Path, VerificationIssue, title};

/// Maximum Unicode scalar characters kept in a sidebar session preview.
const PREVIEW_MAX_CHARS: usize = 56;

/// Returns `true` for internal host-generated control/event prompts that must
/// never leak into search results, sidebar previews, or auto-title prompts.
pub(in crate::handle) fn is_internal_control_line_text(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed.starts_with("[WorkEventBatch]")
        || trimmed.starts_with("[CardChoiceConfirmed]")
        || trimmed.starts_with("[ToolApproved]")
        || trimmed.starts_with("[ToolDenied]")
        || trimmed.starts_with("[UserApproved]")
        || trimmed.starts_with("[UserDenied]")
}

pub(in crate::handle) fn extract_session_preview(
    lines: &[ChatLine],
) -> Option<String> {
    let mut saw_later_process = false;
    let raw = lines.iter().rev().find_map(|line| match line {
        ChatLine::Reasoning { .. }
        | ChatLine::ToolCall { .. }
        | ChatLine::Tool { .. }
        | ChatLine::ToolResult { .. } => {
            saw_later_process = true;
            None
        }
        ChatLine::Assistant { text, .. } => {
            let trimmed = text.trim();
            (!trimmed.is_empty() && !saw_later_process).then_some(trimmed)
        }
        ChatLine::AutomationResult { text, meta } => {
            if saw_later_process {
                return None;
            }
            let trimmed = text.trim();
            if trimmed.is_empty() {
                meta.as_deref()
                    .map(|m| m.title.trim())
                    .filter(|s| !s.is_empty())
            } else {
                Some(trimmed)
            }
        }
        ChatLine::User { text, .. } => {
            let trimmed = text.trim();
            saw_later_process = false;
            (!trimmed.is_empty() && !is_internal_control_line_text(trimmed))
                .then_some(trimmed)
        }
        _ => None,
    })?;
    let collapsed = title::strip_markdown_inline(raw);
    if collapsed.is_empty() {
        return None;
    }
    let mut chars = collapsed.chars();
    let head: String = chars.by_ref().take(PREVIEW_MAX_CHARS).collect();
    if chars.next().is_some() {
        Some(format!("{head}\u{2026}"))
    } else {
        Some(head)
    }
}

pub(super) fn append_missing_artifacts(
    lines: &mut Vec<ChatLine>,
    ids: &[String],
) {
    for id in ids {
        if !lines.iter().any(|line| {
            matches!(line, ChatLine::Artifact { artifact_id } if artifact_id == id)
        }) {
            lines.push(ChatLine::Artifact {
                artifact_id: id.clone(),
            });
        }
    }
}

pub(super) fn sync_verification_overrides_with_index(
    lines: &mut [ChatLine],
    overrides: &crate::delivery::OverrideIndex,
) {
    for line in lines {
        if let ChatLine::Verification {
            report_id,
            artifact_path,
            artifact_hash,
            override_used,
            ..
        } = line
            && !*override_used
            && (!report_id.is_empty() || !artifact_hash.is_empty())
            && overrides.report_was_overridden(
                report_id,
                artifact_path,
                artifact_hash,
            )
        {
            *override_used = true;
        }
    }
}

/// Keep only the latest verification conclusion card per normalized artifact
/// path so a fixed & passing re-verification supersedes earlier failed cards.
pub(in crate::handle) fn upsert_verification_line(
    lines: &mut Vec<ChatLine>,
    card: ChatLine,
) {
    if let ChatLine::Verification { artifact_path, .. } = &card {
        let key = crate::delivery::artifact_key(Path::new(artifact_path));
        lines.retain(|existing| match existing {
            ChatLine::Verification {
                artifact_path: existing_path,
                ..
            } => crate::delivery::artifact_key(Path::new(existing_path)) != key,
            _ => true,
        });
    }
    lines.push(card);
}

/// Move the current turn's verification conclusion cards right before trailing
/// artifact cards so the verification receipt stays paired with the deliverable
/// in the viewport without needing to scroll past a long assistant summary.
pub(in crate::handle) fn promote_latest_turn_verifications(
    lines: &mut Vec<ChatLine>,
) {
    let start = lines
        .iter()
        .rposition(|line| matches!(line, ChatLine::User { .. }))
        .map_or(0, |index| index + 1);
    let mut verifications = Vec::new();
    let mut kept = Vec::with_capacity(lines.len().saturating_sub(start));
    for line in lines.drain(start..) {
        if matches!(line, ChatLine::Verification { .. }) {
            upsert_verification_line(&mut verifications, line);
        } else {
            kept.push(line);
        }
    }
    let insert_at = kept
        .iter()
        .rposition(|line| {
            !matches!(
                line,
                ChatLine::Artifact { .. } | ChatLine::TaskReceipt { .. }
            )
        })
        .map_or(0, |index| index + 1);
    let tail = kept.split_off(insert_at);
    lines.extend(kept);
    lines.extend(verifications);
    lines.extend(tail);
}

pub(super) fn parse_verification_line(
    text: &str,
    gate: Option<&crate::delivery::DeliveryStore>,
) -> Option<ChatLine> {
    let overrides = gate.and_then(|store| store.override_index().ok());
    parse_verification_line_with_index(text, overrides.as_ref())
}

pub(in crate::handle) fn parse_verification_line_with_index(
    text: &str,
    overrides: Option<&crate::delivery::OverrideIndex>,
) -> Option<ChatLine> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let ok = value.get("ok")?.as_bool()?;
    let artifact_path = value
        .get("artifact")
        .and_then(serde_json::Value::as_str)?
        .to_owned();
    let report_id = value
        .get("report_id")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let artifact_hash = value
        .get("artifact_hash")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let semantic_hint = value
        .get("semantic_hint")
        .and_then(serde_json::Value::as_str)
        .filter(|hint| !hint.trim().is_empty())
        .map(str::to_owned);
    let issues = value
        .get("issues")
        .and_then(serde_json::Value::as_array)
        .map_or_else(Vec::new, |items| {
            items
                .iter()
                .filter_map(|item| {
                    Some(VerificationIssue {
                        code: item
                            .get("code")
                            .and_then(serde_json::Value::as_str)?
                            .to_owned(),
                        field: item
                            .get("field")
                            .and_then(serde_json::Value::as_str)?
                            .to_owned(),
                    })
                })
                .collect::<Vec<_>>()
        });
    let provenance_warnings = value
        .get("provenance_warnings")
        .and_then(serde_json::Value::as_array)
        .map_or_else(Vec::new, |items| {
            items
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|tag| !tag.is_empty())
                .map(str::to_owned)
                .collect::<Vec<_>>()
        });
    let override_used = (!report_id.is_empty() || !artifact_hash.is_empty())
        && overrides.is_some_and(|index| {
            index.report_was_overridden(
                &report_id,
                &artifact_path,
                &artifact_hash,
            )
        });
    Some(ChatLine::Verification {
        report_id,
        artifact_path,
        artifact_hash,
        ok,
        issues,
        semantic_hint,
        override_used,
        provenance_warnings,
        source_session_id: None,
    })
}
