//! Durable message-to-`ChatLine` projection and pre-S2 legacy work-event compatibility.

use crate::handle::{
    AgentWorkspace, BTreeMap, BTreeSet, ChatLine, ChatProjection, ContentBlock,
    Engine, HashMap, Message, MessageSource, Path, Role, SessionRecord,
    SessionRole, SubmissionOutcome, TurnState, tool_target,
};

use super::file_change_diff::file_change_from_args;
use super::history_restore::is_internal_resume_message;
use super::verification_cards::{
    parse_verification_line_with_index, upsert_verification_line,
};

pub(in crate::handle) struct ProjectedMessages {
    pub(in crate::handle) lines: Vec<ChatLine>,
    pub(in crate::handle) card_receipts: BTreeMap<String, String>,
    pub(in crate::handle) active_dispatch_receipt_id: Option<String>,
}

fn flush_pending_cards(
    lines: &mut Vec<ChatLine>,
    card_receipts: &mut BTreeMap<String, String>,
    pending_verifications: &mut Vec<ChatLine>,
    pending_artifacts: &mut Vec<String>,
    receipt_id: Option<&str>,
) {
    for card in pending_verifications.drain(..) {
        if let (
            Some(rid),
            ChatLine::Verification {
                report_id,
                artifact_path,
                ..
            },
        ) = (receipt_id, &card)
        {
            card_receipts.insert(
                crate::handle::verification_receipt_key(
                    report_id,
                    artifact_path,
                ),
                rid.to_owned(),
            );
        }
        lines.push(card);
    }
    for artifact_id in pending_artifacts.drain(..) {
        if let Some(rid) = receipt_id {
            card_receipts
                .entry(crate::handle::artifact_receipt_key(&artifact_id))
                .or_insert_with(|| rid.to_owned());
        }
        lines.push(ChatLine::Artifact { artifact_id });
    }
}

pub(in crate::handle) fn project_messages_with_index(
    messages: &[Message],
    allowed: &BTreeSet<String>,
    overrides: Option<&crate::delivery::OverrideIndex>,
    initial_receipt: Option<String>,
) -> ProjectedMessages {
    project_messages_with_legacy(
        messages,
        allowed,
        overrides,
        initial_receipt,
        None,
        None,
    )
}

/// Whether `child` is a persisted pre-S2 unversioned Worker without Round 2
/// versioning metadata or any `QuestionResultRecord` on `router`.
fn is_pre_s2_unversioned_worker(
    router: &SessionRecord,
    child: &SessionRecord,
) -> bool {
    child.active_task_version.is_none()
        && child.revision_ledger.is_empty()
        && !router
            .question_results
            .iter()
            .any(|result| result.worker_id == child.id)
}

fn worker_is_settled_for_legacy_compat(child: &SessionRecord) -> bool {
    child.pending_cards.is_empty()
        && (child.status == TurnState::Completed
            || !child.delivery_commits.is_empty()
            || child.submission_outcomes.values().any(|outcome| {
                matches!(
                    outcome,
                    SubmissionOutcome::Completed
                        | SubmissionOutcome::Partial { .. }
                )
            }))
}

pub(in crate::handle) struct LegacyWorkEventProjection {
    pub(in crate::handle) turns: BTreeSet<usize>,
    pub(in crate::handle) reply_ids: BTreeSet<String>,
}

/// Shared single-source-of-truth detector for persisted pre-S2 `work_event_batch`
/// assistant replies used by both `observer.rs` hydration and `mod.rs`
/// `legacy_empty_results_compat` classification so they never drift.
///
/// A turn qualifies ONLY when:
/// 1. `record` is a Router session and the turn is not covered by any
///    non-legacy `QuestionResultRecord` anchored to it;
/// 2. the turn actually dispatched work (`dispatch_work`) and maps to one or
///    more child Workers owned by `record`;
/// 3. every child Worker mapped to that turn is a settled, pre-S2 unversioned
///    Worker (`active_task_version.is_none() && revision_ledger.is_empty()`)
///    with no `QuestionResultRecord` on `record`.
///
/// Direct-answer turns (zero child Workers) and post-S2 turns never qualify,
/// preventing late post-S2 `[WorkEventBatch]` syntheses from leaking into a
/// subsequent direct-answer turn across cold restart.
pub(in crate::handle) fn persisted_legacy_work_event_projection(
    engine: Option<&Engine>,
    record: &SessionRecord,
) -> LegacyWorkEventProjection {
    let mut out = LegacyWorkEventProjection {
        turns: BTreeSet::new(),
        reply_ids: BTreeSet::new(),
    };
    if record.role != SessionRole::Router {
        return out;
    }
    let Some(engine) = engine else {
        return out;
    };

    let mut turn: Option<usize> = None;
    let mut in_batch = false;
    let mut turn_has_dispatch: BTreeSet<usize> = BTreeSet::new();
    let mut dispatch_call_ids: BTreeSet<&str> = BTreeSet::new();
    let mut message_work_turns: HashMap<String, usize> = HashMap::new();
    let mut candidates: Vec<(usize, String)> = Vec::new();

    for message in &record.messages {
        if crate::handle::work_events::is_visible_user_prompt(message) {
            turn = Some(turn.map_or(0, |index| index + 1));
        }
        if message.role == Role::User
            && !matches!(message.source, MessageSource::Tool { .. })
        {
            in_batch = matches!(
                &message.source,
                MessageSource::SystemEvent { event_kind }
                    if event_kind == "work_event_batch"
            );
        }
        let Some(turn_idx) = turn else {
            continue;
        };
        match message.role {
            Role::Assistant => {
                let mut has_tool_call = false;
                let mut has_text = false;
                for block in &message.content {
                    match block {
                        ContentBlock::ToolCall { id, name, .. } => {
                            has_tool_call = true;
                            if name == "dispatch_work" {
                                turn_has_dispatch.insert(turn_idx);
                                dispatch_call_ids.insert(id.as_str());
                            }
                        }
                        ContentBlock::Text { text }
                            if !text.trim().is_empty() =>
                        {
                            has_text = true;
                        }
                        _ => {}
                    }
                }
                if in_batch && !has_tool_call && has_text {
                    candidates.push((turn_idx, message.id.clone()));
                }
            }
            Role::User => {
                let tool_is_dispatch = matches!(
                    &message.source,
                    MessageSource::Tool { tool } if tool == "dispatch_work"
                );
                for block in &message.content {
                    if let ContentBlock::ToolResult {
                        tool_call_id,
                        content,
                        is_error,
                        ..
                    } = block
                        && !is_error.unwrap_or(false)
                        && (tool_is_dispatch
                            || dispatch_call_ids
                                .contains(tool_call_id.as_str()))
                    {
                        let text = content
                            .iter()
                            .filter_map(ContentBlock::as_text)
                            .collect::<Vec<_>>()
                            .join("\n");
                        if let Ok(val) =
                            serde_json::from_str::<serde_json::Value>(&text)
                            && let Some(work_id) = val
                                .get("work_id")
                                .and_then(serde_json::Value::as_str)
                            && !work_id.is_empty()
                        {
                            message_work_turns
                                .insert(work_id.to_owned(), turn_idx);
                        }
                    }
                }
            }
            Role::System => {}
        }
    }

    if candidates.is_empty() {
        return out;
    }

    let origin_index =
        crate::handle::attention::build_origin_turn_index(record);
    let covered_turns: BTreeSet<usize> = record
        .question_results
        .iter()
        .filter(|result| !result.legacy_fallback)
        .filter_map(|result| result.origin_message_id.as_deref())
        .filter_map(|origin| origin_index.origin_to_turn.get(origin).copied())
        .collect();

    let children = engine.child_sessions(&record.id);
    let mut workers_by_turn: HashMap<usize, Vec<&SessionRecord>> =
        HashMap::new();
    for child in &children {
        let origin_opt = record
            .dispatch_requests
            .values()
            .find(|dispatch| dispatch.worker_id == child.id)
            .and_then(|dispatch| dispatch.origin_message_id.clone())
            .or_else(|| {
                crate::handle::attention::default_origin_message_id(child)
            });
        let turn_opt = origin_opt
            .as_deref()
            .and_then(|origin| origin_index.origin_to_turn.get(origin).copied())
            .or_else(|| message_work_turns.get(&child.id).copied());
        if let Some(t) = turn_opt {
            workers_by_turn.entry(t).or_default().push(child);
        }
    }

    for (turn_idx, msg_id) in candidates {
        if covered_turns.contains(&turn_idx)
            || !turn_has_dispatch.contains(&turn_idx)
        {
            continue;
        }
        let Some(turn_workers) = workers_by_turn.get(&turn_idx) else {
            continue;
        };
        if turn_workers.is_empty()
            || !turn_workers.iter().all(|child| {
                is_pre_s2_unversioned_worker(record, child)
                    && worker_is_settled_for_legacy_compat(child)
            })
        {
            continue;
        }
        out.turns.insert(turn_idx);
        out.reply_ids.insert(msg_id);
    }

    out
}

pub(super) fn legacy_work_event_replies(
    engine: Option<&Engine>,
    record: &SessionRecord,
) -> BTreeSet<String> {
    let mut ids: BTreeSet<String> = record
        .question_results
        .iter()
        .filter(|result| result.delivered_via_router_message)
        .filter_map(|result| result.delivered_router_message_id.clone())
        .collect();
    ids.extend(
        persisted_legacy_work_event_projection(engine, record).reply_ids,
    );
    ids
}

pub(super) fn session_tool_cwd(
    record: &SessionRecord,
    fallback_workspace: Option<&AgentWorkspace>,
    root: &Path,
) -> std::path::PathBuf {
    if let Some(workspace) = &record.workspace {
        workspace.root.clone()
    } else if let Some(workspace) = fallback_workspace {
        workspace.root.clone()
    } else {
        root.join("sessions").join("cwd")
    }
}

fn format_reconstructed_automation_result(
    raw: &str,
    meta: Option<&flowy_agent_core::AutomationResultMetadata>,
) -> String {
    const PREFIX: &str = "[Scheduled automation result]\n";
    if let Some(rest) = raw.strip_prefix(PREFIX)
        && let Some((header, persisted_body)) = rest.split_once("\n\n")
    {
        let body = meta
            .and_then(|m| m.full_body.as_deref())
            .unwrap_or(persisted_body);
        return if meta.is_some() {
            body.to_owned()
        } else {
            format!("**{header}**\n\n{body}")
        };
    }
    if let Some(full_body) = meta.and_then(|m| m.full_body.as_deref()) {
        return full_body.to_owned();
    }
    raw.to_owned()
}

pub(super) fn project_messages_with_legacy(
    messages: &[Message],
    allowed: &BTreeSet<String>,
    overrides: Option<&crate::delivery::OverrideIndex>,
    initial_receipt: Option<String>,
    legacy_router_reply_ids: Option<&BTreeSet<String>>,
    cwd: Option<&Path>,
) -> ProjectedMessages {
    let mut lines = Vec::new();
    let mut card_receipts = BTreeMap::new();
    let mut in_work_event_batch = false;
    let mut current_receipt = initial_receipt
        .as_deref()
        .map(str::trim)
        .filter(|rid| !rid.is_empty())
        .map(str::to_owned);
    let mut pending_verifications = Vec::new();
    let mut pending_artifacts = Vec::new();
    let mut pending_file_tool_args: HashMap<String, serde_json::Value> =
        HashMap::new();
    for message in messages {
        match message.role {
            Role::System => {}
            Role::User => {
                if !matches!(message.source, MessageSource::Tool { .. }) {
                    in_work_event_batch = matches!(
                        &message.source,
                        MessageSource::SystemEvent { event_kind }
                        if event_kind == "work_event_batch"
                    );
                }
                if matches!(message.source, MessageSource::User)
                    && !is_internal_resume_message(message)
                {
                    flush_pending_cards(
                        &mut lines,
                        &mut card_receipts,
                        &mut pending_verifications,
                        &mut pending_artifacts,
                        current_receipt.as_deref(),
                    );
                    current_receipt = message
                        .dispatch_receipt_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|rid| !rid.is_empty())
                        .map(str::to_owned);
                }
                match &message.source {
                    MessageSource::AutomationResult(meta) => {
                        flush_pending_cards(
                            &mut lines,
                            &mut card_receipts,
                            &mut pending_verifications,
                            &mut pending_artifacts,
                            current_receipt.as_deref(),
                        );
                        let text = format_reconstructed_automation_result(
                            &message.text(),
                            Some(meta),
                        );
                        let mut line_meta = meta.clone();
                        line_meta.full_body = None;
                        lines.push(ChatLine::AutomationResult {
                            text,
                            meta: Some(line_meta),
                        });
                    }
                    MessageSource::SystemEvent { event_kind }
                        if event_kind == "automation_result" =>
                    {
                        flush_pending_cards(
                            &mut lines,
                            &mut card_receipts,
                            &mut pending_verifications,
                            &mut pending_artifacts,
                            current_receipt.as_deref(),
                        );
                        let text = format_reconstructed_automation_result(
                            &message.text(),
                            None,
                        );
                        lines.push(ChatLine::AutomationResult {
                            text,
                            meta: None,
                        });
                    }
                    MessageSource::Reminder { title, .. } => {
                        flush_pending_cards(
                            &mut lines,
                            &mut card_receipts,
                            &mut pending_verifications,
                            &mut pending_artifacts,
                            current_receipt.as_deref(),
                        );
                        lines.push(ChatLine::Reminder {
                            title: title.clone(),
                            text: message.text(),
                        });
                    }
                    MessageSource::SystemEvent { .. } => {}
                    _ => {
                        let text = message
                            .display_text
                            .clone()
                            .unwrap_or_else(|| message.text());
                        if !text.is_empty() {
                            lines.push(ChatLine::User {
                                text,
                                message_id: Some(message.id.clone()),
                                submission: if matches!(
                                    message.source,
                                    MessageSource::User
                                ) {
                                    message.submission.clone().map(Box::new)
                                } else {
                                    None
                                },
                            });
                        }
                    }
                }
                let tool_name = match &message.source {
                    MessageSource::Tool { tool } => Some(tool.as_str()),
                    _ => None,
                };
                for block in &message.content {
                    if let ContentBlock::ToolResult {
                        tool_call_id,
                        content,
                        is_error,
                        artifact,
                    } = block
                    {
                        let file_args =
                            pending_file_tool_args.remove(tool_call_id);
                        let text = content
                            .iter()
                            .filter_map(ContentBlock::as_text)
                            .collect::<Vec<_>>()
                            .join("\n");
                        let errored = is_error.unwrap_or(false)
                            && !is_suspension_control_signal(&text);
                        lines.push(ChatLine::ToolResult {
                            call_id: tool_call_id.clone(),
                            text: tool_result_display_text(
                                tool_name.unwrap_or_default(),
                                &text,
                            ),
                            is_error: errored,
                        });
                        if !in_work_event_batch
                            && !is_error.unwrap_or(false)
                            && let (Some(cwd_path), Some(args_val)) =
                                (cwd, file_args)
                            && let Some(change) =
                                file_change_from_args(&args_val, cwd_path)
                        {
                            ChatProjection::push_file_change_into(
                                &mut lines,
                                change.path,
                                change.kind,
                                change.added,
                                change.removed,
                                change.binary,
                            );
                        }
                        if matches!(
                            tool_name,
                            Some("verify_deck" | "verify_artifact")
                        ) && !errored
                            && let Some(card) =
                                parse_verification_line_with_index(
                                    &text, overrides,
                                )
                        {
                            upsert_verification_line(
                                &mut pending_verifications,
                                card,
                            );
                        }
                        if let Some(receipt) = artifact
                            && allowed.contains(&receipt.artifact_id)
                            && !pending_artifacts.contains(&receipt.artifact_id)
                        {
                            pending_artifacts.push(receipt.artifact_id.clone());
                        }
                    }
                }
            }
            Role::Assistant => {
                if in_work_event_batch
                    && legacy_router_reply_ids.is_some_and(|allowed_ids| {
                        !allowed_ids.contains(&message.id)
                    })
                {
                    continue;
                }
                for block in &message.content {
                    match block {
                        ContentBlock::Text { text } => {
                            if !text.is_empty() {
                                lines.push(ChatLine::Assistant {
                                    text: text.clone(),
                                    message_id: Some(message.id.clone()),
                                });
                            }
                        }
                        ContentBlock::Reasoning { text } => {
                            lines.push(ChatLine::Reasoning {
                                text: text.clone(),
                                duration_secs: 0,
                                live: false,
                            });
                        }
                        ContentBlock::Image { .. } => {}
                        ContentBlock::ToolCall {
                            id,
                            name,
                            arguments,
                        } => {
                            let arguments = serde_json::from_str(arguments)
                                .unwrap_or(serde_json::Value::Null);
                            if !in_work_event_batch
                                && matches!(
                                    name.as_str(),
                                    "write_file" | "edit_file"
                                )
                            {
                                pending_file_tool_args
                                    .insert(id.clone(), arguments.clone());
                            }
                            lines.push(ChatLine::ToolCall {
                                name: name.clone(),
                                target: tool_target(&arguments),
                                call_id: id.clone(),
                                running: false,
                            });
                        }
                        ContentBlock::ToolResult {
                            tool_call_id,
                            content,
                            is_error,
                            ..
                        } => {
                            let file_args =
                                pending_file_tool_args.remove(tool_call_id);
                            let text = content
                                .iter()
                                .filter_map(ContentBlock::as_text)
                                .collect::<Vec<_>>()
                                .join("\n");
                            let tool_name = match &message.source {
                                MessageSource::Tool { tool } => tool.as_str(),
                                _ => "",
                            };
                            let errored = is_error.unwrap_or(false)
                                && !is_suspension_control_signal(&text);
                            lines.push(ChatLine::ToolResult {
                                call_id: tool_call_id.clone(),
                                text: tool_result_display_text(
                                    tool_name, &text,
                                ),
                                is_error: errored,
                            });
                            if !in_work_event_batch
                                && !is_error.unwrap_or(false)
                                && let (Some(cwd_path), Some(args_val)) =
                                    (cwd, file_args)
                                && let Some(change) =
                                    file_change_from_args(&args_val, cwd_path)
                            {
                                ChatProjection::push_file_change_into(
                                    &mut lines,
                                    change.path,
                                    change.kind,
                                    change.added,
                                    change.removed,
                                    change.binary,
                                );
                            }
                            if matches!(
                                tool_name,
                                "verify_deck" | "verify_artifact"
                            ) && !errored
                                && let Some(card) =
                                    parse_verification_line_with_index(
                                        &text, overrides,
                                    )
                            {
                                upsert_verification_line(
                                    &mut pending_verifications,
                                    card,
                                );
                            }
                        }
                    }
                }
            }
        }
    }
    flush_pending_cards(
        &mut lines,
        &mut card_receipts,
        &mut pending_verifications,
        &mut pending_artifacts,
        current_receipt.as_deref(),
    );
    ProjectedMessages {
        lines,
        card_receipts,
        active_dispatch_receipt_id: current_receipt,
    }
}

pub(in crate::handle) fn is_suspension_control_signal(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with("USER_CHOICE_REQUIRED:")
        || trimmed.starts_with("TOOL_APPROVAL_REQUIRED:")
}

pub(in crate::handle) fn tool_result_display_text(
    tool_name: &str,
    text: &str,
) -> String {
    if is_suspension_control_signal(text) {
        return "chat.status_waiting_for_user".to_owned();
    }
    if tool_name == "publish_file"
        && let Ok(value) = serde_json::from_str::<serde_json::Value>(text)
        && let Some(key) = value.get("ui_key").and_then(|value| value.as_str())
        && key.starts_with("chat.publish.")
    {
        return key.to_owned();
    }
    if matches!(tool_name, "verify_deck" | "verify_artifact")
        && let Ok(value) = serde_json::from_str::<serde_json::Value>(text)
        && let Some(summary) =
            value.get("summary").and_then(|value| value.as_str())
        && !summary.is_empty()
    {
        return summary.to_owned();
    }
    text.to_owned()
}
