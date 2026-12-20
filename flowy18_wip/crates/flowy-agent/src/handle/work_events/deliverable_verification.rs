//! Origin-turn matching, Worker submission deliverable verification, and evidence extraction.

use flowy_agent_core::{
    Message, MessageSource, QuestionResultRecord, Role, SessionRecord,
};

use crate::handle::ChatLine;

use super::inbox::last_assistant_text;

/// Whether `message` projects as a visible `ChatLine::User` row on disk/UI.
#[must_use]
pub(in crate::handle) fn is_visible_user_prompt(message: &Message) -> bool {
    if message.role != Role::User
        || !matches!(message.source, MessageSource::User)
    {
        return false;
    }
    match message.display_text.as_deref() {
        Some(display) => !display.is_empty(),
        None => !message.text().is_empty(),
    }
}

/// Canonical list of user-question origins in display order on a Router session.
pub(in crate::handle) fn visible_user_message_origins(
    record: &SessionRecord,
) -> Vec<String> {
    record
        .messages
        .iter()
        .filter(|m| is_visible_user_prompt(m))
        .map(|m| {
            record
                .submission_attributions
                .get(&m.id)
                .and_then(|a| a.origin_message_id.clone())
                .unwrap_or_else(|| m.id.clone())
        })
        .collect()
}

/// Whether `origin_message_id` resolves to an existing visible user turn on
/// `router_rec` (matching `attention::build_origin_turn_index`).
#[must_use]
pub(in crate::handle) fn origin_resolves_to_visible_user_turn(
    router_rec: &SessionRecord,
    origin_message_id: Option<&str>,
) -> bool {
    let Some(origin) = origin_message_id.filter(|s| !s.is_empty()) else {
        return false;
    };
    router_rec.messages.iter().any(|msg| {
        is_visible_user_prompt(msg)
            && (msg.id == origin
                || router_rec
                    .submission_attributions
                    .get(&msg.id)
                    .and_then(|a| a.origin_message_id.as_deref())
                    == Some(origin))
    })
}

/// Whether a persisted [`QuestionResultRecord`] may be projected into chat or
/// marked `delivered_to_chat` on `router_rec`.
///
/// Persisted pre-S2 records (`legacy_fallback == true`) remain visible once at
/// session level; post-S2 records require an `origin_message_id` that resolves
/// to an existing visible user message on `router_rec`.
#[must_use]
pub(in crate::handle) fn is_result_deliverable_to_chat(
    router_rec: &SessionRecord,
    record: &QuestionResultRecord,
) -> bool {
    record.legacy_fallback
        || origin_resolves_to_visible_user_turn(
            router_rec,
            record.origin_message_id.as_deref(),
        )
}

pub(super) fn has_later_visible_user(
    router_rec: &SessionRecord,
    origin: Option<&str>,
) -> bool {
    let Some(origin) = origin else {
        return false;
    };
    let origins = visible_user_message_origins(router_rec);
    origins
        .iter()
        .position(|id| id == origin)
        .is_some_and(|idx| idx + 1 < origins.len())
}

pub(super) fn is_control_signal_text(trimmed: &str) -> bool {
    trimmed.starts_with("USER_CHOICE_REQUIRED:")
        || trimmed.starts_with("TOOL_APPROVAL_REQUIRED:")
}

pub(super) fn submission_message_slice<'a>(
    messages: &'a [Message],
    submission_id: Option<&str>,
) -> &'a [Message] {
    match submission_id {
        Some(sub) => {
            if let Some(start) = messages
                .iter()
                .rposition(|m| m.role == Role::User && m.id == sub)
            {
                let end = messages[start + 1..]
                    .iter()
                    .position(|m| {
                        m.role == Role::User
                            && m.id.starts_with("submission-")
                            && m.id != sub
                    })
                    .map_or(messages.len(), |rel| start + 1 + rel);
                &messages[start..end]
            } else {
                &[][..]
            }
        }
        None => messages,
    }
}

pub(super) fn confirmed_final_assistant_body(
    slice: &[Message],
    live_lines: Option<&[ChatLine]>,
    allow_live_fallback: bool,
) -> Option<String> {
    let last_tool_idx = slice.iter().rposition(|m| {
        matches!(m.source, MessageSource::Tool { .. })
            || m.content.iter().any(|b| {
                matches!(
                    b,
                    flowy_agent_core::ContentBlock::ToolCall { .. }
                        | flowy_agent_core::ContentBlock::ToolResult { .. }
                )
            })
    });
    let tail_slice = &slice[last_tool_idx.map_or(0, |idx| idx + 1)..];
    let mut body = tail_slice
        .iter()
        .rev()
        .filter(|m| {
            m.role == Role::Assistant
                && !m.content.iter().any(|b| {
                    matches!(b, flowy_agent_core::ContentBlock::ToolCall { .. })
                })
        })
        .map(flowy_agent_core::Message::text)
        .map(|t| t.trim().to_owned())
        .find(|t| !t.is_empty() && !is_control_signal_text(t));

    if body.is_none() && allow_live_fallback {
        body = live_lines.and_then(|lines| {
            let last_live_tool = lines.iter().rposition(|l| {
                matches!(
                    l,
                    ChatLine::ToolCall { .. }
                        | ChatLine::ToolResult { .. }
                        | ChatLine::Tool { .. }
                )
            });
            last_assistant_text(&lines[last_live_tool.map_or(0, |i| i + 1)..])
                .map(|t| t.trim().to_owned())
                .filter(|t| !t.is_empty() && !is_control_signal_text(t))
        });
    }
    body
}

#[derive(Clone, Debug, Default)]
pub(in crate::handle) struct VerifiedDeliverables {
    pub(in crate::handle) delivered_artifact_ids: Vec<String>,
    pub(in crate::handle) matched_artifact_ids: Vec<String>,
    pub(in crate::handle) missing_items: Vec<String>,
    pub(in crate::handle) corrupt_or_unreadable_ids: Vec<String>,
}

pub(in crate::handle) const fn available_delivery(
    item: &crate::artifact_store::ArtifactRecord,
) -> bool {
    item.available
        && !item.corrupt
        && matches!(
            item.manifest.publication_state,
            crate::artifact_store::PublicationState::Committed
        )
        && !item.manifest.superseded
        && item.preference.trashed_at_ms.is_none()
}

pub(in crate::handle) fn formal_delivery_pair(
    item: &crate::artifact_store::ArtifactRecord,
) -> Option<(&str, &str)> {
    let manifest = &item.manifest;
    let receipt = &manifest.receipt;
    let name = if receipt.display_name.trim().is_empty() {
        &manifest.original_basename
    } else {
        &receipt.display_name
    };
    let key = receipt.delivery_key.as_str();
    if flowy_agent_core::is_scratch_deliverable_name(name, key)
        || flowy_agent_core::is_scratch_deliverable_name(
            &manifest.source_relative_path,
            "",
        )
    {
        return None;
    }
    Some((name, key))
}

/// Strictly verify committed deliverables scoped to `target_sub` (or active
/// revision when `target_sub` is omitted), checking store availability,
/// `PublicationState::Committed`, `!superseded`, payload digest readability,
/// scratch exclusion, and `WorkContract.required_items` matching.
pub(in crate::handle) fn verify_submission_deliverables(
    worker_rec: &SessionRecord,
    store: Option<&crate::artifact_store::ArtifactStore>,
    target_sub: Option<&str>,
    target_rev: Option<u32>,
    scope_to_active_version: bool,
    verify_payload: bool,
) -> VerifiedDeliverables {
    verify_submission_deliverables_with_lookup(
        worker_rec,
        store.map(crate::handle::ArtifactLookup::Live),
        target_sub,
        target_rev,
        scope_to_active_version,
        verify_payload,
    )
}

pub(in crate::handle) fn verify_submission_deliverables_with_lookup(
    worker_rec: &SessionRecord,
    artifacts: Option<crate::handle::ArtifactLookup<'_>>,
    target_sub: Option<&str>,
    target_rev: Option<u32>,
    scope_to_active_version: bool,
    verify_payload: bool,
) -> VerifiedDeliverables {
    let slice = submission_message_slice(&worker_rec.messages, target_sub);
    let sub_tool_call_ids: std::collections::BTreeSet<&str> = target_sub
        .map_or_default(|_| {
            slice
                .iter()
                .flat_map(|m| m.content.iter())
                .filter_map(|b| match b {
                    flowy_agent_core::ContentBlock::ToolCall { id, .. } => {
                        Some(id.as_str())
                    }
                    _ => None,
                })
                .collect()
        });

    let mut verified_entries: Vec<(String, String, String)> = Vec::new();
    let mut corrupt_or_unreadable_ids = Vec::new();
    let mut seen_ids = std::collections::BTreeSet::new();

    for commit in &worker_rec.delivery_commits {
        if !commit.completed_successfully || commit.session_id != worker_rec.id
        {
            continue;
        }
        let matches_scope = if let Some(sub) = target_sub {
            commit.submission_id == sub
                || (worker_rec.submission_revisions.get(sub)
                    == worker_rec
                        .submission_revisions
                        .get(&commit.submission_id)
                    && !sub_tool_call_ids.is_empty()
                    && artifacts.is_some_and(|lookup| {
                        commit.artifact_ids.iter().any(|aid| {
                            lookup.get(aid).is_some_and(|rec| {
                                rec.manifest.conversation_import
                                    && sub_tool_call_ids.contains(
                                        rec.manifest
                                            .receipt
                                            .tool_call_id
                                            .as_str(),
                                    )
                            })
                        })
                    }))
        } else if scope_to_active_version && let Some(rev) = target_rev {
            worker_rec
                .submission_revisions
                .get(&commit.submission_id)
                .copied()
                == Some(rev)
                || (rev == 1 && worker_rec.submission_revisions.is_empty())
        } else {
            true
        };
        if !matches_scope {
            continue;
        }
        for aid in &commit.artifact_ids {
            if !seen_ids.insert(aid.clone()) {
                continue;
            }
            let Some(lookup) = artifacts else {
                verified_entries.push((
                    aid.clone(),
                    String::new(),
                    String::new(),
                ));
                continue;
            };
            let Some(rec) = lookup.get(aid) else {
                corrupt_or_unreadable_ids.push(aid.clone());
                continue;
            };
            if rec.manifest.receipt.session_id != worker_rec.id
                || rec.manifest.receipt.submission_id != commit.submission_id
                || !available_delivery(&rec)
                || (verify_payload && !lookup.payload_readable(aid))
            {
                corrupt_or_unreadable_ids.push(aid.clone());
                continue;
            }
            if let Some((name, key)) = formal_delivery_pair(&rec) {
                verified_entries.push((
                    aid.clone(),
                    name.to_owned(),
                    key.to_owned(),
                ));
            }
        }
    }

    let non_scratch_required: Vec<flowy_agent_core::RequiredDeliverable> =
        worker_rec
            .work_contract
            .as_ref()
            .map_or_else(Vec::new, |wc| {
                wc.required_items
                    .iter()
                    .filter(|item| {
                        !flowy_agent_core::is_scratch_deliverable_name(
                            item.filename.as_deref().unwrap_or(""),
                            "",
                        )
                    })
                    .cloned()
                    .collect()
            });

    if non_scratch_required.is_empty() {
        let matched: Vec<String> =
            verified_entries.into_iter().map(|(id, _, _)| id).collect();
        return VerifiedDeliverables {
            delivered_artifact_ids: matched.clone(),
            matched_artifact_ids: matched,
            missing_items: Vec::new(),
            corrupt_or_unreadable_ids,
        };
    }

    let contract_for_check = flowy_agent_core::WorkContract {
        required_items: non_scratch_required,
        ..flowy_agent_core::WorkContract::default()
    };
    let mut matched_artifact_ids = Vec::new();
    let mut matched_pairs: Vec<(String, String)> = Vec::new();
    for (aid, fname, dkey) in verified_entries {
        if artifacts.is_none()
            || contract_for_check
                .missing_deliverables(&[(&fname, &dkey)])
                .len()
                < contract_for_check.required_items.len()
        {
            matched_artifact_ids.push(aid);
            if !fname.is_empty() || !dkey.is_empty() {
                matched_pairs.push((fname, dkey));
            }
        }
    }
    let pair_refs: Vec<(&str, &str)> = matched_pairs
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let missing_items = contract_for_check.missing_deliverables(&pair_refs);
    VerifiedDeliverables {
        delivered_artifact_ids: matched_artifact_ids.clone(),
        matched_artifact_ids,
        missing_items,
        corrupt_or_unreadable_ids,
    }
}

/// Extract the settled Worker's output strictly scoped to `submission_id` so
/// earlier or later revisions on the same Worker never cross-contaminate.
pub(in crate::handle) fn extract_worker_submission_output(
    worker_rec: &SessionRecord,
    live_lines: Option<&[ChatLine]>,
    submission_id: Option<&str>,
) -> Option<(String, Vec<String>)> {
    extract_worker_submission_output_verified(
        worker_rec,
        None,
        live_lines,
        submission_id,
    )
    .map(|(body, v)| (body, v.matched_artifact_ids))
}

fn extract_worker_submission_output_verified(
    worker_rec: &SessionRecord,
    store: Option<&crate::artifact_store::ArtifactStore>,
    live_lines: Option<&[ChatLine]>,
    submission_id: Option<&str>,
) -> Option<(String, VerifiedDeliverables)> {
    let slice = submission_message_slice(&worker_rec.messages, submission_id);
    let body = confirmed_final_assistant_body(
        slice,
        live_lines,
        submission_id.is_none(),
    );
    let verified = verify_submission_deliverables(
        worker_rec,
        store,
        submission_id,
        None,
        false,
        true,
    );
    let text = body.unwrap_or_default();
    if text.is_empty() && verified.matched_artifact_ids.is_empty() {
        None
    } else {
        Some((text, verified))
    }
}

/// Extract verifiable source URLs, timestamps, and explicit missing items.
pub(in crate::handle) fn extract_result_evidence(
    body: &str,
) -> (Vec<String>, Option<String>, Vec<String>) {
    let mut sources = Vec::new();
    for raw in body.split_whitespace() {
        let mut candidate = raw.trim_matches(|ch: char| {
            matches!(
                ch,
                '(' | ')'
                    | '（'
                    | '）'
                    | '['
                    | ']'
                    | '。'
                    | '，'
                    | ','
                    | ';'
                    | '；'
                    | '"'
                    | '\''
            )
        });
        if let Some(pos) = candidate
            .find("http://")
            .or_else(|| candidate.find("https://"))
        {
            candidate = &candidate[pos..];
            let trimmed = candidate.trim_end_matches(|ch: char| {
                matches!(ch, ')' | '）' | '。' | '，' | ',' | '；' | ';')
            });
            if !trimmed.is_empty() && !sources.iter().any(|s| s == trimmed) {
                sources.push(trimmed.to_owned());
            }
        }
    }
    let data_timestamp = extract_tagged_value(
        body,
        &[
            "截至：",
            "截至:",
            "数据时点：",
            "数据时点:",
            "As of:",
            "Timestamp:",
        ],
    );
    (sources, data_timestamp, explicit_missing_items(body))
}

// Only a current list or the existing evidence footer can declare a gap.
// Preserve the original labels for reconciliation, including punctuation.
pub(super) fn explicit_missing_items(body: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut fence = None;
    let mut quote_next = false;
    for line in body.lines().map(str::trim) {
        let quoted = std::mem::take(&mut quote_next);
        if let Some(marker) =
            ["```", "~~~"].into_iter().find(|&m| line.starts_with(m))
        {
            if fence == Some(marker) {
                fence = None;
            } else if fence.is_none() {
                fence = Some(marker);
            }
            continue;
        }
        if fence.is_some() || quoted || line.starts_with('>') {
            continue;
        }
        if let Some((header, content)) = line.split_once([':', '：'])
            && matches!(
                header.trim(),
                "引用历史" | "历史引用" | "引用" | "示例" | "Example" | "Quote"
            )
        {
            quote_next = content.trim().is_empty();
            continue;
        }
        let Some(list) = missing_list(line) else {
            continue;
        };
        for item in list.split(['、', ',', '，']).map(str::trim) {
            let label = item.trim_end_matches(['.', '。']);
            if matches!(label, "" | "无" | "暂无" | "已补齐")
                || label.eq_ignore_ascii_case("none")
                || label.ends_with("（已补齐）")
                || label.ends_with("(已补齐)")
                || items.iter().any(|seen| seen == item)
            {
                continue;
            }
            items.push(item.to_owned());
        }
    }
    items
}

fn missing_list(line: &str) -> Option<&str> {
    let (prefix, list) = [
        "缺项：",
        "缺项:",
        "未获取到：",
        "未获取到:",
        "Missing:",
        "missing:",
    ]
    .into_iter()
    .find_map(|tag| line.split_once(tag))?;
    let list = list.split([';', '；']).next()?;
    // Keep a terminal full stop in the original evidence. Only cut off a
    // following sentence, just as for a non-terminal English period.
    let list = list
        .split_once('。')
        .filter(|(_, rest)| !rest.trim().is_empty())
        .map_or(list, |(items, _)| items);
    // An English sentence boundary ends the list, a filename extension does not.
    let list = list.split_once(". ").map_or(list, |(items, _)| items);
    if prefix.is_empty()
        || prefix.trim_end().ends_with(['。', ';', '；', ',', '，'])
        || prefix.ends_with(". ")
    {
        return Some(list);
    }
    let metadata = prefix.ends_with(char::is_whitespace)
        && prefix
            .split_once("来源：")
            .is_some_and(|(_, data)| data.contains("截至："));
    if prefix == "数据不足（" || metadata {
        return Some(list.strip_suffix('）').unwrap_or(list));
    }
    None
}

fn extract_tagged_value(text: &str, tags: &[&str]) -> Option<String> {
    for tag in tags {
        if let Some(pos) = text.find(tag) {
            let after = text[pos + tag.len()..].trim_start();
            let value: String = after
                .chars()
                .take_while(|&ch| {
                    !matches!(ch, '\n' | '\r' | '）' | ')' | '；' | ';')
                })
                .collect();
            let stop_tags =
                ["来源：", "来源:", "截至：", "截至:", "缺项：", "缺项:"];
            let mut clipped = value.trim().to_owned();
            for st in stop_tags {
                if let Some(idx) = clipped.find(st) {
                    clipped = clipped[..idx].trim().to_owned();
                }
            }
            if !clipped.is_empty() {
                return Some(clipped);
            }
        }
    }
    None
}
