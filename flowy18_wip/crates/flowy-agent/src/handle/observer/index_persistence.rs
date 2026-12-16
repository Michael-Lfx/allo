//! Session index persistence (`index.json`) and cold-boot `Engine` hydration helpers.

use crate::handle::{
    ChatLine, ContentBlock, Engine, HostState, IndexRecord, LlmConfig, Message,
    MessageSource, Role, SessionIndex, SessionRecord, SessionRole, TurnState,
    TurnStatus, lock,
};

use super::artifact_capture::sync_artifact_title;

pub(in crate::handle) fn persist_index(
    state: &HostState,
) -> Result<(), &'static str> {
    persist_index_with_status(state, None)
}

pub(super) fn persist_index_with_status(
    state: &HostState,
    status_override: Option<(&str, &TurnStatus)>,
) -> Result<(), &'static str> {
    if *lock(&state.load_failed) {
        return Err("notice.session_storage_failed");
    }
    // Serialize snapshots and replacements without holding the read model
    // mutex while the filesystem syncs, so UI reads remain memory-only.
    let _write = lock(&state.index_write);
    let live = lock(&state.live);
    let mut sessions: Vec<IndexRecord> = live
        .iter()
        .map(|(id, session)| IndexRecord {
            id: id.clone(),
            title: session.title.clone(),
            updated_at: session.updated_at,
            lines: session.projection.lines.clone(),
            status: match status_override {
                Some((target_id, status)) if id == target_id => status.clone(),
                _ => session.status.clone(),
            },
            titled: session.titled,
            workspace: session.workspace.clone(),
            origin: session.origin.clone(),
            session_workspace: session.session_workspace.clone(),
            pinned: session.pinned,
            archived: session.archived,
            role: session.role,
            root_session_id: session.root_session_id.clone(),
            access_mode: session.access_mode,
            card_receipts: session.card_receipts.clone(),
            active_dispatch_receipt_id: session
                .active_dispatch_receipt_id
                .clone(),
            last_route_key: session.last_route_key.clone(),
            matter_id: if session.role == SessionRole::Worker {
                None
            } else {
                session.matter_id.clone()
            },
        })
        .collect();
    sessions.sort_by_key(|row| std::cmp::Reverse(row.updated_at));
    drop(live);
    let active = lock(&state.active).clone();
    let index = SessionIndex {
        active,
        sessions,
        ..SessionIndex::default()
    };
    index
        .save(&state.root)
        .map_err(|_| "notice.session_storage_failed")
}

pub(in crate::handle) fn finish_interrupted_lines(lines: &mut [ChatLine]) {
    for line in lines {
        match line {
            ChatLine::Reasoning { live, .. } => *live = false,
            ChatLine::ToolCall { running, .. } => *running = false,
            _ => {}
        }
    }
}

pub(in crate::handle) fn ensure_engine_session(
    engine: &Engine,
    id: &str,
) -> std::io::Result<()> {
    if engine.session(id).is_none() {
        engine.insert_session(SessionRecord {
            id: id.to_owned(),
            ..SessionRecord::default()
        })?;
    }
    Ok(())
}

pub(in crate::handle) fn live_status(state: TurnState) -> TurnStatus {
    match state {
        TurnState::Idle => TurnStatus::Idle,
        TurnState::WaitingForUser => TurnStatus::WaitingForUser,
        TurnState::Running | TurnState::Stopping | TurnState::Stopped => {
            TurnStatus::Stopped
        }
        TurnState::Completed => TurnStatus::Completed,
        TurnState::Error { message } => TurnStatus::Error { message },
    }
}

pub(in crate::handle) fn sync_engine_titles(
    engine: &Engine,
    state: &HostState,
) {
    let live = lock(&state.live);
    for (id, session) in live.iter() {
        if session.title.is_empty() {
            continue;
        }
        let Some(record) = engine.session(id) else {
            continue;
        };
        if record.title == session.title && record.titled == session.titled {
            continue;
        }
        if engine
            .set_session_title(id, session.title.clone(), session.titled)
            .is_ok()
        {
            sync_artifact_title(state, engine, id);
        } else {
            state.report_storage_error();
        }
    }
}

pub(in crate::handle) fn hydrate_engine(
    engine: &Engine,
    state: &HostState,
    config: &LlmConfig,
) {
    let known: std::collections::HashSet<String> = engine
        .sessions()
        .into_iter()
        .map(|record| record.id)
        .collect();
    let live = lock(&state.live);
    for (id, session) in live.iter() {
        if known.contains(id) {
            continue;
        }
        if engine
            .insert_session(SessionRecord {
                id: id.clone(),
                title: session.title.clone(),
                titled: session.titled,
                updated_at: session.updated_at,
                status: TurnState::Stopped,
                messages: messages_from_lines(
                    &session.projection.lines,
                    config,
                ),
                todos: Vec::new(),
                origin: session.origin.clone(),
                workspace: session.session_workspace.clone().or_else(|| {
                    session
                        .bound_workspace_root()
                        .map(|root| flowy_agent_core::SessionWorkspace { root })
                }),
                delivery_commits: Vec::new(),
                pinned: session.pinned,
                archived: session.archived,
                role: session.role,
                root_session_id: session.root_session_id.clone(),
                access_mode: session.access_mode,
                last_route_key: session.last_route_key.clone(),
                matter_id: if session.role == SessionRole::Worker {
                    None
                } else {
                    session.matter_id.clone()
                },
                ..SessionRecord::default()
            })
            .is_err()
        {
            state.report_storage_error();
        }
    }
}

fn messages_from_lines(lines: &[ChatLine], config: &LlmConfig) -> Vec<Message> {
    let mut messages = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        match line {
            ChatLine::User {
                text,
                message_id,
                submission,
            } if !text.is_empty() => {
                let model_text = submission
                    .as_ref()
                    .map(|sub| sub.text.trim())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(text.as_str())
                    .to_owned();
                let display_text = submission
                    .as_ref()
                    .and_then(|sub| sub.display_text.clone())
                    .or_else(|| (model_text != *text).then(|| text.clone()));
                messages.push(Message {
                    id: message_id
                        .clone()
                        .unwrap_or_else(|| format!("legacy-u-{index}")),
                    role: Role::User,
                    content: vec![ContentBlock::text(model_text)],
                    source: MessageSource::User,
                    display_text,
                    dispatch_receipt_id: None,
                    turn_id: None,
                    submission: submission.clone().map(|sub| *sub),
                });
            }
            ChatLine::Assistant { text, message_id } => {
                messages.push(Message {
                    id: message_id
                        .clone()
                        .unwrap_or_else(|| format!("legacy-a-{index}")),
                    role: Role::Assistant,
                    content: vec![ContentBlock::text(text.clone())],
                    source: MessageSource::Model {
                        provider: config.provider.clone(),
                        model: config.model.clone(),
                    },
                    display_text: None,
                    dispatch_receipt_id: None,
                    turn_id: None,
                    submission: None,
                });
            }
            _ => {}
        }
    }
    messages
}
