//! Cold-boot `Engine` session import, history reconciliation, and pending card restoration.

use super::legacy_tool_results::backfill_tool_result_ids;
use crate::handle::{
    AgentWorkspace, ArtifactStore, BTreeMap, BTreeSet, CancelToken, ChatLine,
    ChatProjection, Engine, HostState, LiveSessionState, Message,
    MessageSource, Path, PendingCard, Role, SessionOrigin, SessionRecord,
    TITLE_MAX_CHARS, TurnState, TurnStatus, lock, title,
};

use super::index_persistence::live_status;
use super::live_callbacks::mark_live_delivery_failed;
use super::message_projection::{
    legacy_work_event_replies, project_messages_with_index,
    project_messages_with_legacy, session_tool_cwd,
};
use super::verification_cards::{
    append_missing_artifacts, is_internal_control_line_text,
    sync_verification_overrides_with_index,
};

#[expect(
    clippy::significant_drop_tightening,
    reason = "imports all engine sessions atomically under one state.live lock"
)]
pub(in crate::handle) fn import_engine_sessions(
    engine: &Engine,
    state: &HostState,
    deleted_sessions: &BTreeSet<String>,
) {
    let records = engine.sessions();
    let store = state.artifact_store.get();
    let committed = store
        .and_then(|store| store.committed_ids().ok())
        .unwrap_or_default();
    let delivery_gate =
        crate::delivery::DeliveryStore::new(state.root.join("delivery"));
    let override_index = delivery_gate.override_index().ok();
    let mut live = lock(&state.live);
    for record in records {
        if deleted_sessions.contains(&record.id) {
            continue;
        }
        let allowed = record
            .delivery_commits
            .iter()
            .flat_map(|commit| &commit.artifact_ids)
            .filter(|id| committed.contains(*id))
            .cloned()
            .collect::<BTreeSet<_>>();
        let override_artifacts: Vec<String> = record
            .delivery_commits
            .iter()
            .filter(|commit| {
                commit.completed_successfully
                    && commit.submission_id.starts_with("submission-override-")
            })
            .flat_map(|commit| &commit.artifact_ids)
            .filter(|id| allowed.contains(*id))
            .cloned()
            .collect();
        let pending_delivery = record
            .delivery_commits
            .iter()
            .filter(|commit| commit.completed_successfully)
            .flat_map(|commit| &commit.artifact_ids)
            .any(|id| !committed.contains(id));
        let legacy_replies = legacy_work_event_replies(Some(engine), &record);
        if let Some(existing) = live.get_mut(&record.id) {
            let session_cwd = session_tool_cwd(
                &record,
                existing.workspace.as_ref(),
                &state.root,
            );
            existing.origin = record.origin.clone();
            existing.session_workspace.clone_from(&record.workspace);
            existing.pinned = record.pinned;
            existing.archived = record.archived;
            existing.role = record.role;
            existing.root_session_id.clone_from(&record.root_session_id);
            existing.access_mode = record.access_mode;
            existing.matter_id =
                if record.role == flowy_agent_core::SessionRole::Worker {
                    None
                } else {
                    record.matter_id.clone()
                };
            let existing_ids = existing
                .projection
                .lines
                .iter()
                .filter_map(|line| {
                    if let ChatLine::Artifact { artifact_id } = line {
                        Some(artifact_id.clone())
                    } else {
                        None
                    }
                })
                .collect::<BTreeSet<_>>();
            if existing_ids != allowed {
                let mut projected = project_messages_with_legacy(
                    &record.messages,
                    &allowed,
                    override_index.as_ref(),
                    None,
                    Some(&legacy_replies),
                    Some(session_cwd.as_path()),
                );
                append_missing_artifacts(
                    &mut projected.lines,
                    &override_artifacts,
                );
                bind_override_artifact_receipts(
                    &projected.lines,
                    &mut projected.card_receipts,
                    &override_artifacts,
                    store,
                    projected.active_dispatch_receipt_id.as_deref(),
                );
                projected.lines.extend(
                    existing
                        .projection
                        .lines
                        .iter()
                        .filter(|line| {
                            matches!(line, ChatLine::TaskReceipt { .. })
                        })
                        .cloned(),
                );
                existing.projection =
                    ChatProjection::from_lines(projected.lines);
                existing.card_receipts = projected.card_receipts;
                existing.active_dispatch_receipt_id =
                    projected.active_dispatch_receipt_id;
                existing.status = live_status(record.status.clone());
                existing.updated_at = record.updated_at;
            } else if existing.card_receipts.is_empty()
                && record
                    .messages
                    .iter()
                    .any(|m| m.dispatch_receipt_id.is_some())
            {
                let mut projected = project_messages_with_index(
                    &record.messages,
                    &allowed,
                    override_index.as_ref(),
                    None,
                );
                bind_override_artifact_receipts(
                    &projected.lines,
                    &mut projected.card_receipts,
                    &override_artifacts,
                    store,
                    projected.active_dispatch_receipt_id.as_deref(),
                );
                existing.card_receipts = projected.card_receipts;
                if existing.active_dispatch_receipt_id.is_none() {
                    existing.active_dispatch_receipt_id =
                        projected.active_dispatch_receipt_id;
                }
            }
            let durable_status = record.status.clone();
            let durable_updated_at = record.updated_at;
            let pending_disambig = record.pending_cards.clone();
            let card_origins = record.card_origins.clone();
            let history_msgs = record.messages.clone();
            restore_existing_history_with_replies(
                existing,
                record,
                &allowed,
                override_index.as_ref(),
                &legacy_replies,
                Some(session_cwd.as_path()),
            );
            sync_pending_disambiguation_lines(
                &mut existing.projection.lines,
                &history_msgs,
                &pending_disambig,
                &card_origins,
                false,
            );
            if let Some(index) = &override_index {
                sync_verification_overrides_with_index(
                    &mut existing.projection.lines,
                    index,
                );
            }
            append_missing_artifacts(
                &mut existing.projection.lines,
                &override_artifacts,
            );
            existing.projection.mark_structural_mutation();
            bind_override_artifact_receipts(
                &existing.projection.lines,
                &mut existing.card_receipts,
                &override_artifacts,
                store,
                existing.active_dispatch_receipt_id.as_deref(),
            );
            if pending_delivery {
                mark_live_delivery_failed(existing);
            } else if durable_status == TurnState::WaitingForUser {
                existing.status = TurnStatus::WaitingForUser;
            } else if existing.status != TurnStatus::DeliveryFailed {
                // Reconcile stale `index.json` cache status against
                // authoritative `history.json` (e.g. crash between
                // `settle_deferred_error_cancel` and `persist_index`) without
                // clobbering host-only `DeliveryFailed` or an unmatched later
                // user rerun already guarded by `restore_existing_history`.
                match durable_status {
                    err @ TurnState::Error { .. }
                        if !matches!(
                            existing.status,
                            TurnStatus::Error { .. }
                        ) && (existing.status
                            == TurnStatus::WaitingForUser
                            || durable_updated_at >= existing.updated_at) =>
                    {
                        existing.status = live_status(err);
                        existing.updated_at =
                            existing.updated_at.max(durable_updated_at);
                    }
                    TurnState::Stopped
                        if existing.status != TurnStatus::Stopped
                            && (existing.status
                                == TurnStatus::WaitingForUser
                                || durable_updated_at
                                    >= existing.updated_at) =>
                    {
                        if matches!(existing.status, TurnStatus::Error { .. })
                            && let Some(ChatLine::Status { text }) =
                                existing.projection.lines.last_mut()
                            && text.as_str() == existing.status.key()
                        {
                            TurnStatus::Stopped.key().clone_into(text);
                            existing.projection.mark_structural_mutation();
                        }
                        existing.status = TurnStatus::Stopped;
                        existing.updated_at =
                            existing.updated_at.max(durable_updated_at);
                    }
                    TurnState::Completed
                        if matches!(
                            existing.status,
                            TurnStatus::Error { .. }
                                | TurnStatus::Stopped
                                | TurnStatus::WaitingForUser
                        ) && !existing.projection.lines.iter().any(
                            |line| matches!(line, ChatLine::User { .. }),
                        ) && durable_updated_at >= existing.updated_at =>
                    {
                        existing.status = TurnStatus::Completed;
                        existing.updated_at =
                            existing.updated_at.max(durable_updated_at);
                    }
                    _ => {}
                }
            }
            continue;
        }
        let session_cwd = session_tool_cwd(&record, None, &state.root);
        let mut projected = project_messages_with_legacy(
            &record.messages,
            &allowed,
            override_index.as_ref(),
            None,
            Some(&legacy_replies),
            Some(session_cwd.as_path()),
        );
        sync_pending_disambiguation_lines(
            &mut projected.lines,
            &record.messages,
            &record.pending_cards,
            &record.card_origins,
            record.status == TurnState::WaitingForUser,
        );
        append_missing_artifacts(&mut projected.lines, &override_artifacts);
        bind_override_artifact_receipts(
            &projected.lines,
            &mut projected.card_receipts,
            &override_artifacts,
            store,
            projected.active_dispatch_receipt_id.as_deref(),
        );
        let title = if record.title.is_empty() {
            projected
                .lines
                .iter()
                .find_map(|line| match line {
                    ChatLine::User { text, .. }
                        if !is_internal_control_line_text(text) =>
                    {
                        Some(title::fallback_title(text, TITLE_MAX_CHARS))
                    }
                    _ => None,
                })
                .unwrap_or_default()
        } else {
            record.title.clone()
        };
        let titled = record.titled || !title.is_empty();
        let status = if pending_delivery {
            TurnStatus::DeliveryFailed
        } else {
            live_status(record.status)
        };
        live.insert(
            record.id.clone(),
            LiveSessionState {
                projection: ChatProjection::from_lines(projected.lines),
                title,
                titled,
                pinned: record.pinned,
                archived: record.archived,
                auto_title_pending: false,
                auto_title_in_flight: false,
                auto_title_attempts: 0,
                title_signal: CancelToken::new(),
                status,
                updated_at: record.updated_at,
                turn_started_at: None,
                workspace: match &record.origin {
                    SessionOrigin::Project { project_id } => record
                        .workspace
                        .as_ref()
                        .map(|workspace| AgentWorkspace {
                            project_id: project_id.clone().unwrap_or_default(),
                            root: workspace.root.clone(),
                        }),
                    SessionOrigin::Home | SessionOrigin::Unknown => None,
                },
                origin: record.origin,
                session_workspace: record.workspace,
                heartbeat: None,
                role: record.role,
                root_session_id: record.root_session_id,
                access_mode: record.access_mode,
                active_turn_is_internal: false,
                active_turn_prev_status: None,
                card_receipts: projected.card_receipts,
                active_dispatch_receipt_id: projected
                    .active_dispatch_receipt_id,
                last_route_key: record.last_route_key,
                matter_id: if record.role
                    == flowy_agent_core::SessionRole::Worker
                {
                    None
                } else {
                    record.matter_id
                },
                created_in_service_epoch: None,
            },
        );
    }
}

fn bind_override_artifact_receipts(
    lines: &[ChatLine],
    card_receipts: &mut BTreeMap<String, String>,
    override_artifacts: &[String],
    store: Option<&ArtifactStore>,
    fallback_receipt: Option<&str>,
) {
    for artifact_id in override_artifacts {
        let artifact_key = crate::handle::artifact_receipt_key(artifact_id);
        if card_receipts.contains_key(&artifact_key) {
            continue;
        }
        let sha256 = store
            .and_then(|s| s.get(artifact_id).ok().flatten())
            .map(|record| record.manifest.receipt.sha256);
        let matched = sha256.as_deref().and_then(|hash| {
            let mut unflagged_match = None;
            for line in lines {
                if let ChatLine::Verification {
                    report_id,
                    artifact_path,
                    artifact_hash,
                    override_used,
                    ..
                } = line
                    && artifact_hash == hash
                    && let Some(rid) = card_receipts.get(
                        &crate::handle::verification_receipt_key(
                            report_id,
                            artifact_path,
                        ),
                    )
                {
                    if *override_used {
                        return Some(rid.as_str());
                    }
                    if unflagged_match.is_none() {
                        unflagged_match = Some(rid.as_str());
                    }
                }
            }
            unflagged_match
        });
        if let Some(rid) = matched.or(fallback_receipt) {
            card_receipts.insert(artifact_key, rid.to_owned());
        }
    }
}

pub(in crate::handle) fn is_internal_resume_message(message: &Message) -> bool {
    message.role == Role::User
        && (matches!(
            message.source,
            MessageSource::CardResume
                | MessageSource::SystemEvent { .. }
                | MessageSource::AutomationResult(..)
                | MessageSource::Reminder { .. }
        ) || (matches!(message.source, MessageSource::User)
            && message.display_text.as_deref() == Some("")))
}

#[cfg(test)]
pub(in crate::handle) fn restore_existing_history(
    existing: &mut LiveSessionState,
    record: SessionRecord,
    allowed: &BTreeSet<String>,
    overrides: Option<&crate::delivery::OverrideIndex>,
) {
    let legacy_replies = legacy_work_event_replies(None, &record);
    let cwd = record
        .workspace
        .as_ref()
        .map(|ws| ws.root.clone())
        .or_else(|| existing.workspace.as_ref().map(|ws| ws.root.clone()));
    restore_existing_history_with_replies(
        existing,
        record,
        allowed,
        overrides,
        &legacy_replies,
        cwd.as_deref(),
    );
}

fn restore_existing_history_with_replies(
    existing: &mut LiveSessionState,
    record: SessionRecord,
    allowed: &BTreeSet<String>,
    overrides: Option<&crate::delivery::OverrideIndex>,
    legacy_replies: &BTreeSet<String>,
    cwd: Option<&Path>,
) {
    let lines = &mut existing.projection.lines;
    backfill_tool_result_ids(lines, &record.messages);
    let visible_rows: Vec<(usize, String)> = lines
        .iter()
        .enumerate()
        .filter_map(|(index, line)| {
            if let ChatLine::User { text, .. } = line {
                Some((index, text.clone()))
            } else {
                None
            }
        })
        .collect();
    let mut visible_pos = 0;
    let mut matched_turns: Vec<(usize, usize)> = Vec::new();
    let mut latest = None;
    for (index, message) in
        record.messages.iter().enumerate().filter(|(_, message)| {
            message.role == Role::User
                && matches!(message.source, MessageSource::User)
                && !is_internal_resume_message(message)
        })
    {
        let display = message
            .display_text
            .clone()
            .unwrap_or_else(|| message.text());
        match visible_rows.get(visible_pos) {
            Some((row, text)) if *text == display => {
                if let Some(ChatLine::User {
                    message_id: line_msg_id,
                    submission: line_submission,
                    ..
                }) = lines.get_mut(*row)
                {
                    if line_msg_id.is_none() {
                        *line_msg_id = Some(message.id.clone());
                    }
                    if line_submission.is_none()
                        && let Some(sub) = &message.submission
                    {
                        *line_submission = Some(Box::new(sub.clone()));
                    }
                }
                matched_turns.push((*row, index));
                visible_pos += 1;
                latest = Some((*row, index));
            }
            None if message.id.starts_with("submission-") => {
                let recovered = project_messages_with_legacy(
                    &record.messages[index..],
                    allowed,
                    overrides,
                    None,
                    Some(legacy_replies),
                    cwd,
                );
                lines.extend(recovered.lines);
                existing.card_receipts.extend(recovered.card_receipts);
                existing.active_dispatch_receipt_id =
                    recovered.active_dispatch_receipt_id;
                existing.status = live_status(record.status);
                existing.updated_at = record.updated_at;
                return;
            }
            _ => {
                backfill_matched_assistant_ids(
                    lines,
                    &record.messages,
                    &matched_turns,
                );
                return;
            }
        }
    }
    backfill_matched_assistant_ids(lines, &record.messages, &matched_turns);
    // The completed turn can reach disk before the UI index. Match both
    // prompt sequences so an older reply cannot complete a later rerun.
    let Some((row, index)) = latest else {
        return;
    };
    if visible_pos < visible_rows.len()
        || !matches!(
            existing.status,
            TurnStatus::Stopped
                | TurnStatus::WaitingForUser
                | TurnStatus::Error { .. }
        )
        || record.status != TurnState::Completed
        || record.updated_at < existing.updated_at
    {
        return;
    }

    let previous = lines.split_off(row + 1);
    let mut timings = previous
        .iter()
        .filter_map(|line| match line {
            ChatLine::Reasoning {
                text,
                duration_secs,
                ..
            } => Some((text, *duration_secs)),
            _ => None,
        })
        .peekable();
    let initial_receipt = record.messages[index]
        .dispatch_receipt_id
        .as_deref()
        .map(str::trim)
        .filter(|rid| !rid.is_empty())
        .map(str::to_owned);
    let mut recovered = project_messages_with_legacy(
        &record.messages[index + 1..],
        allowed,
        overrides,
        initial_receipt,
        Some(legacy_replies),
        cwd,
    );
    for line in &mut recovered.lines {
        if let ChatLine::Reasoning {
            text,
            duration_secs,
            ..
        } = line
            && let Some((_, elapsed)) =
                timings.next_if(|(saved, _)| *saved == text)
        {
            *duration_secs = elapsed;
        }
    }
    let mut unmatched_recovered_reminders: Vec<&ChatLine> = recovered
        .lines
        .iter()
        .filter(|line| matches!(line, ChatLine::Reminder { .. }))
        .collect();
    let preserved_ui_lines: Vec<ChatLine> = previous
        .into_iter()
        .filter(|line| match line {
            ChatLine::TaskReceipt { .. } => true,
            ChatLine::Reminder { .. } => {
                if let Some(pos) = unmatched_recovered_reminders
                    .iter()
                    .position(|recovered_line| *recovered_line == line)
                {
                    unmatched_recovered_reminders.swap_remove(pos);
                    false
                } else {
                    true
                }
            }
            _ => false,
        })
        .collect();
    lines.extend(recovered.lines);
    // Task receipts belong to the UI and have no structured message; mid-turn
    // reminders may also have reached index.json before history.json settled.
    lines.extend(preserved_ui_lines);
    existing.card_receipts.extend(recovered.card_receipts);
    existing.active_dispatch_receipt_id = recovered.active_dispatch_receipt_id;
    existing.status = TurnStatus::Completed;
    existing.updated_at = record.updated_at;
}

fn backfill_matched_assistant_ids(
    lines: &mut [ChatLine],
    messages: &[Message],
    matched_turns: &[(usize, usize)],
) {
    for (i, &(r0, m0)) in matched_turns.iter().enumerate() {
        let r1 = matched_turns.get(i + 1).map_or(lines.len(), |&(r, _)| r);
        let m1 = matched_turns.get(i + 1).map_or(messages.len(), |&(_, m)| m);
        if r0 + 1 < r1 && m0 + 1 < m1 {
            crate::projection::bind_assistant_message_ids(
                &mut lines[r0 + 1..r1],
                &messages[m0 + 1..m1],
                true,
            );
        }
    }
}

fn sync_pending_disambiguation_lines(
    lines: &mut Vec<ChatLine>,
    messages: &[Message],
    pending_cards: &[PendingCard],
    card_origins: &BTreeMap<String, String>,
    append_waiting_status: bool,
) {
    for card in pending_cards {
        let PendingCard::Disambiguation {
            card_id,
            prompt,
            submission,
            ..
        } = card
        else {
            continue;
        };
        let origin_id = card_origins
            .get(card_id)
            .cloned()
            .or_else(|| card_id.strip_prefix("disambig-").map(str::to_owned));
        let Some(origin_id) = origin_id else {
            continue;
        };
        if messages.iter().any(|msg| msg.id == origin_id) {
            continue;
        }
        let display = submission
            .as_ref()
            .and_then(|sub| sub.display_text.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(prompt.as_str())
            .to_owned();
        if display.is_empty() {
            continue;
        }
        let mut matched = false;
        for line in lines.iter_mut().rev() {
            if let ChatLine::User {
                text,
                message_id,
                submission: line_sub,
            } = line
                && (message_id.as_deref() == Some(origin_id.as_str())
                    || (message_id.is_none() && *text == display))
            {
                if message_id.is_none() {
                    *message_id = Some(origin_id.clone());
                }
                if line_sub.is_none()
                    && let Some(sub) = submission
                {
                    *line_sub = Some(sub.clone());
                }
                matched = true;
                break;
            }
        }
        if !matched {
            lines.push(ChatLine::User {
                text: display,
                message_id: Some(origin_id),
                submission: submission.clone(),
            });
            if append_waiting_status
                && !matches!(
                    lines.last(),
                    Some(ChatLine::Status { text })
                        if text == TurnStatus::WaitingForUser.key()
                )
            {
                lines.push(ChatLine::Status {
                    text: TurnStatus::WaitingForUser.key().into(),
                });
            }
        }
    }
}
