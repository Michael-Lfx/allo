//! Read-only session state, telemetry, workspace, and capability queries.
//!
//! Pure query facade on `AgentHandle` (plus `project_session_invocations` and
//! `reported_context_from_record`); performs zero durable mutations and
//! preserves the existing read-only `live` / `engine` / `config` lock order.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::Ordering;

use flowy_agent_core::{
    BranchHeartbeat, InvocationTelemetryKind, InvocationTelemetryRecord,
    MAX_SESSION_TELEMETRY_RECORDS, PendingCard, SessionOrigin, SessionRecord,
    SessionRole, SessionTurnUsageIndex, StopHandoffManifest, TurnScope,
    TurnUsageRuntimeContext, count_flowy_llm_calls_by_turn,
    types::{ContentBlock, Message, MessageSource, Role},
};

use super::{
    AgentHandle, AgentRuntime, AgentWorkspace, ChatLine, LiveSessionState,
    ReportedContextUsage, SessionInvocationRecord, TurnStatus,
    extract_session_preview, lock, now_ms, observer,
    turn_usage_index_for_record,
};

fn project_session_invocations(
    messages: &[Message],
) -> Vec<SessionInvocationRecord> {
    let mut records = Vec::new();
    let mut call_index_by_id: HashMap<&str, usize> = HashMap::new();
    let mut current_turn: Option<usize> = None;

    for message in messages {
        if message.role == Role::User
            && matches!(message.source, MessageSource::User)
        {
            current_turn = Some(current_turn.map_or(0, |turn| turn + 1));
        }
        let turn_index = current_turn.unwrap_or(0);
        for block in &message.content {
            match block {
                ContentBlock::ToolCall {
                    id,
                    name,
                    arguments,
                } => {
                    let idx = records.len();
                    records.push(SessionInvocationRecord {
                        turn_index,
                        tool_call_id: id.clone(),
                        tool_name: name.clone(),
                        arguments_json: arguments.clone(),
                        output: None,
                        is_error: false,
                    });
                    if !id.is_empty() {
                        call_index_by_id.insert(id.as_str(), idx);
                    }
                }
                ContentBlock::ToolResult {
                    tool_call_id,
                    content,
                    is_error,
                    ..
                } => {
                    let output = content
                        .iter()
                        .filter_map(ContentBlock::as_text)
                        .collect::<Vec<_>>()
                        .join("\n");
                    let errored = is_error.unwrap_or(false)
                        && !observer::is_suspension_control_signal(&output);
                    if let Some(&idx) =
                        call_index_by_id.get(tool_call_id.as_str())
                    {
                        records[idx].output = Some(output);
                        records[idx].is_error = errored;
                    }
                }
                ContentBlock::Text { .. }
                | ContentBlock::Reasoning { .. }
                | ContentBlock::Image { .. } => {}
            }
        }
    }
    records
}

pub(super) fn reported_context_from_record(
    rec: &InvocationTelemetryRecord,
) -> Option<ReportedContextUsage> {
    if rec.kind != InvocationTelemetryKind::LlmCall || rec.is_sidecar {
        return None;
    }
    let total_input_tokens = rec.input_tokens.filter(|&n| n > 0)?;
    Some(ReportedContextUsage {
        total_input_tokens,
        output_tokens: rec.output_tokens.unwrap_or(0),
        cache_read_tokens: rec
            .cache_read_tokens
            .filter(|&n| n > 0)
            .map(|n| n.min(total_input_tokens)),
        cache_write_tokens: rec.cache_write_tokens.filter(|&n| n > 0),
    })
}

impl AgentRuntime {
    pub(super) fn active_session_id(&self) -> Option<String> {
        lock(&self.state.active).clone()
    }

    pub(super) fn context_generation(&self) -> u64 {
        self.state.context_generation.load(Ordering::Acquire)
    }

    pub(super) fn active_context_scope_key(&self) -> Option<String> {
        let active = self.active_session_id();
        let (origin, live_workspace) = match active {
            Some(id) => lock(&self.state.live)
                .get(&id)
                .map_or((SessionOrigin::Unknown, None), |session| {
                    (session.origin.clone(), session.workspace.clone())
                }),
            None => (SessionOrigin::Home, None),
        };
        // Directory-bound drafts have no legacy project ID. Only an explicit
        // project origin makes such a directory part of the active scope.
        let project_draft = matches!(
            *lock(&self.state.origin_for_new_sessions),
            SessionOrigin::Project { .. }
        );
        let draft = lock(&self.state.workspace_for_new_sessions)
            .clone()
            .filter(|ws| project_draft || !ws.project_id.trim().is_empty());
        let scope = match origin {
            SessionOrigin::Unknown => return None,
            SessionOrigin::Project { project_id } => {
                let ws = live_workspace?;
                TurnScope::project(project_id, ws.root)
            }
            SessionOrigin::Home => {
                let project_ws = live_workspace
                    .filter(|ws| !ws.project_id.trim().is_empty())
                    .or(draft);
                match project_ws {
                    Some(ws) => {
                        TurnScope::project(Some(ws.project_id), ws.root)
                    }
                    None => TurnScope::home(),
                }
            }
        };
        super::router::space_state::canonical_context_scope_key(
            &scope.origin,
            scope.workspace.as_ref().map(|ws| ws.root.as_path()),
        )
    }
}

impl AgentHandle {
    pub fn active_session_id(&self) -> Option<String> {
        self.inner.active_session_id()
    }

    /// Returns the IDs of sessions whose turn is currently running.
    #[must_use]
    pub fn busy_session_ids(&self) -> Vec<String> {
        let live = lock(&self.inner.state.live);
        let mut ids: Vec<(u64, String)> = live
            .iter()
            .filter(|(_, session)| session.status.is_busy())
            .map(|(id, session)| (session.updated_at, id.clone()))
            .collect();
        drop(live);
        ids.sort_by_key(|(updated_at, _)| std::cmp::Reverse(*updated_at));
        ids.into_iter().map(|(_, id)| id).collect()
    }

    /// Number of sessions currently executing a turn.
    #[must_use]
    pub fn running_session_count(&self) -> usize {
        lock(&self.inner.state.live)
            .values()
            .filter(|session| session.status.is_busy())
            .count()
    }

    /// Returns a compact single-line preview of the latest user or assistant
    /// message in `session_id`, if any.
    #[must_use]
    pub fn session_preview(&self, session_id: &str) -> Option<String> {
        lock(&self.inner.state.live)
            .get(session_id)
            .and_then(|session| {
                extract_session_preview(&session.projection.lines)
            })
    }

    /// Returns `true` when `session_id` (or any owned child Worker when
    /// `session_id` is a [`SessionRole::Router`]) has an unsettled failed
    /// verification gate in its latest turn, a pending card, a `Partial` latest
    /// submission, or a turn/delivery error awaiting user attention.
    #[must_use]
    pub fn session_needs_attention(&self, session_id: &str) -> bool {
        !self.session_attention_items(session_id).is_empty()
    }

    /// Returns `true` when `session_id` (or any owned child Worker when
    /// `session_id` is a [`SessionRole::Router`]) has an actionable
    /// persisted [`PendingCard`] waiting for user input.
    #[must_use]
    pub fn session_has_pending_cards(&self, session_id: &str) -> bool {
        let Some(engine) = lock(&self.inner.engine).clone() else {
            return false;
        };
        if engine
            .with_session(session_id, |rec| !rec.pending_cards.is_empty())
            .unwrap_or(false)
        {
            return true;
        }
        if self.inner.session_role(session_id) == SessionRole::Router {
            return engine.child_session_ids(session_id).iter().any(|child| {
                engine
                    .with_session(child, |rec| !rec.pending_cards.is_empty())
                    .unwrap_or(false)
            });
        }
        false
    }

    /// Returns the live [`TurnStatus`] of `session_id` in O(1) without disk I/O
    /// or cloning session history.
    #[must_use]
    pub fn session_status(&self, session_id: &str) -> TurnStatus {
        lock(&self.inner.state.live)
            .get(session_id)
            .map_or(TurnStatus::Idle, |session| session.status.clone())
    }

    /// Returns the projected lines of `session_id` so UI inspectors can
    /// render localized progress without mixing presentation copy into the
    /// agent layer.
    #[must_use]
    pub fn session_lines(&self, session_id: &str) -> Vec<ChatLine> {
        let Some((mut rows, role)) = lock(&self.inner.state.live)
            .get(session_id)
            .map(|session| (session.projection.lines.clone(), session.role))
        else {
            return Vec::new();
        };
        if role == SessionRole::Router {
            self.append_projected_question_results(session_id, &mut rows);
            self.append_pending_router_followups(session_id, &mut rows);
        }
        rows
    }

    /// Returns persisted interactive cards awaiting user resolution on
    /// `session_id` (disambiguation or tool-approval gates).
    #[must_use]
    pub fn session_pending_cards(&self, session_id: &str) -> Vec<PendingCard> {
        let engine = lock(&self.inner.engine).clone();
        engine
            .as_ref()
            .and_then(|engine| {
                engine.with_session(session_id, |rec| rec.pending_cards.clone())
            })
            .unwrap_or_default()
    }

    /// Read-only in-memory projection of every tool call recorded in
    /// `session_id`'s engine messages, pairing raw JSON arguments with its
    /// matching tool result (zero disk I/O).
    #[must_use]
    pub fn session_invocation_records(
        &self,
        session_id: &str,
    ) -> Vec<SessionInvocationRecord> {
        let engine = lock(&self.inner.engine).clone();
        engine
            .as_ref()
            .and_then(|engine| {
                engine.with_session(session_id, |rec| {
                    project_session_invocations(&rec.messages)
                })
            })
            .unwrap_or_default()
    }

    /// Lock-free monotonic counter incremented whenever live telemetry arrives.
    #[must_use]
    pub fn telemetry_revision(&self) -> u64 {
        self.inner.state.telemetry_revision.load(Ordering::Acquire)
    }

    /// Read-only in-memory telemetry for `session_id` combining persisted
    /// `Engine` records with any in-flight live turn tail (zero disk I/O).
    #[must_use]
    pub fn session_telemetry_records(
        &self,
        session_id: &str,
    ) -> Vec<InvocationTelemetryRecord> {
        let engine = lock(&self.inner.engine).clone();
        let mut records = engine
            .as_ref()
            .and_then(|engine| {
                engine.with_session(session_id, |rec| rec.telemetry.clone())
            })
            .unwrap_or_default();
        let live_tail = lock(&self.inner.state.live_telemetry)
            .get(session_id)
            .cloned()
            .unwrap_or_default();
        if !live_tail.is_empty() {
            records.extend(live_tail);
            if records.len() > MAX_SESSION_TELEMETRY_RECORDS {
                let overflow = records.len() - MAX_SESSION_TELEMETRY_RECORDS;
                records.drain(..overflow);
            }
        }
        records
    }

    /// Latest provider-reported context usage (`LlmCall` with
    /// `input_tokens > 0`) for `session_id` alone (isolated per Router and per
    /// Child Worker, zero disk I/O, zero `Vec` cloning).
    #[must_use]
    pub fn latest_reported_context_usage(
        &self,
        session_id: &str,
    ) -> Option<ReportedContextUsage> {
        let live_hit = lock(&self.inner.state.live_telemetry)
            .get(session_id)
            .and_then(|records| {
                records.iter().rev().find_map(reported_context_from_record)
            });
        if live_hit.is_some() {
            return live_hit;
        }
        let engine = lock(&self.inner.engine).clone()?;
        engine
            .with_session(session_id, |rec| {
                rec.telemetry
                    .iter()
                    .rev()
                    .find_map(reported_context_from_record)
            })
            .flatten()
    }

    /// Returns the most recent persisted [`StopHandoffManifest`] recorded for
    /// `session_id` after cancellation cleanup settled, if any.
    #[must_use]
    pub fn session_stop_handoff(
        &self,
        session_id: &str,
    ) -> Option<StopHandoffManifest> {
        let engine = lock(&self.inner.engine).clone();
        engine.as_ref().and_then(|engine| {
            engine.with_session(session_id, |rec| rec.last_stop_handoff.clone())
        })?
    }

    /// Returns the latest honest 3-part execution heartbeat for `session_id`.
    #[must_use]
    pub fn session_heartbeat(
        &self,
        session_id: &str,
    ) -> Option<BranchHeartbeat> {
        lock(&self.inner.state.live)
            .get(session_id)
            .and_then(|session| session.heartbeat.clone())
    }

    /// Returns persisted `turn_id` coverage for `session_id` (aggregating
    /// owned child Worker sessions when `session_id` is a `Router`) so the
    /// Single-Session Board can query `/credits/usageByTurn` honestly.
    #[must_use]
    pub fn session_turn_usage_index(
        &self,
        session_id: &str,
    ) -> SessionTurnUsageIndex {
        let engine = lock(&self.inner.engine).clone();
        let Some(engine) = engine else {
            return SessionTurnUsageIndex::default();
        };
        let mut title_in_flight_ids = HashSet::new();
        let mut busy_live_ids = HashSet::new();
        {
            let live = lock(&self.inner.state.live);
            for (id, session) in live.iter() {
                if id != session_id
                    && session.root_session_id.as_deref() != Some(session_id)
                {
                    continue;
                }
                if session.status.is_busy() {
                    busy_live_ids.insert(id.clone());
                }
                if session.auto_title_in_flight {
                    title_in_flight_ids.insert(id.clone());
                }
            }
        }
        let mut live_llm_calls: HashMap<String, BTreeMap<String, usize>> =
            HashMap::new();
        for (id, records) in lock(&self.inner.state.live_telemetry).iter() {
            let counts = count_flowy_llm_calls_by_turn(records);
            if !counts.is_empty() {
                live_llm_calls.insert(id.clone(), counts);
            }
        }
        engine.with_sessions_snapshot(|sessions, active_ids| {
            let Some(root) = sessions.iter().find(|rec| rec.id == session_id)
            else {
                return SessionTurnUsageIndex::default();
            };
            let children: Vec<&SessionRecord> =
                if root.role == SessionRole::Router {
                    sessions
                        .iter()
                        .filter(|rec| {
                            rec.role == SessionRole::Worker
                                && rec.root_session_id.as_deref()
                                    == Some(session_id)
                        })
                        .collect()
                } else {
                    Vec::new()
                };
            let merged_active_ids: HashSet<String> = active_ids
                .iter()
                .chain(busy_live_ids.iter())
                .cloned()
                .collect();
            turn_usage_index_for_record(
                root,
                &children,
                TurnUsageRuntimeContext {
                    active_session_ids: Some(&merged_active_ids),
                    title_in_flight_session_ids: Some(&title_in_flight_ids),
                    live_llm_calls_by_session: Some(&live_llm_calls),
                },
            )
        })
    }

    /// Memory-only selection revision, including empty Home/Project contexts.
    pub fn context_generation(&self) -> u64 {
        self.inner.context_generation()
    }

    /// Return the active session's workspace, or the context for the next
    /// session when no session is active.
    #[must_use]
    pub fn active_workspace(&self) -> Option<AgentWorkspace> {
        let active = lock(&self.inner.state.active).clone();
        if let Some(id) = active {
            return lock(&self.inner.state.live)
                .get(&id)
                .and_then(|session| session.workspace.clone());
        }
        lock(&self.inner.state.workspace_for_new_sessions).clone()
    }

    /// Canonical outbound context key for the user's current UI space. Home
    /// resolves to `home`; a project resolves only from its explicit id and
    /// bound root; unknown/unattributed sessions return `None` (fail closed).
    /// Used by presentation-only filters so project A tasks never appear in
    /// project B's chat top bar or suppress B's unread notifications.
    #[must_use]
    pub fn active_context_scope_key(&self) -> Option<String> {
        self.inner.active_context_scope_key()
    }

    /// Return the external local folder bound to the active session, or the
    /// draft folder configured for the next new session when none is active.
    /// Managed `SessionOrigin::Home` sandboxes always return `None`.
    #[must_use]
    pub fn active_bound_workspace(&self) -> Option<PathBuf> {
        let active = lock(&self.inner.state.active).clone();
        if let Some(id) = active {
            return lock(&self.inner.state.live)
                .get(&id)
                .and_then(LiveSessionState::bound_workspace_root);
        }
        lock(&self.inner.state.workspace_for_new_sessions)
            .as_ref()
            .map(|ws| ws.root.clone())
    }

    /// Return the external local folder explicitly bound to `session_id`, if
    /// any. Managed `SessionOrigin::Home` sandboxes always return `None`.
    #[must_use]
    pub fn session_bound_workspace(&self, session_id: &str) -> Option<PathBuf> {
        lock(&self.inner.state.live)
            .get(session_id)
            .and_then(LiveSessionState::bound_workspace_root)
    }

    /// Return the persisted origin of `session_id` (`Home`, `Project`, or
    /// `Unknown`) so handoff paths can fail closed when a `Project` session
    /// lacks a bound workspace directory.
    #[must_use]
    pub fn session_origin(&self, session_id: &str) -> Option<SessionOrigin> {
        lock(&self.inner.state.live)
            .get(session_id)
            .map(|session| session.origin.clone())
    }

    pub fn has_messages(&self) -> bool {
        let active = lock(&self.inner.state.active).clone();
        active.is_some_and(|id| {
            lock(&self.inner.state.live)
                .get(&id)
                .is_some_and(|session| !session.projection.lines.is_empty())
        })
    }

    pub fn lines(&self) -> Vec<ChatLine> {
        self.chat_history().rows
    }

    pub fn turn_status(&self) -> TurnStatus {
        let active = lock(&self.inner.state.active).clone();
        active
            .and_then(|id| {
                lock(&self.inner.state.live)
                    .get(&id)
                    .map(|session| session.status.clone())
            })
            .unwrap_or_default()
    }

    pub fn working_elapsed_secs(&self) -> Option<u64> {
        let active = lock(&self.inner.state.active).clone();
        let started = active.and_then(|id| {
            lock(&self.inner.state.live)
                .get(&id)
                .and_then(|session| session.turn_started_at)
        })?;
        Some(now_ms().saturating_sub(started) / 1000)
    }

    pub fn session_title(&self) -> String {
        let active = lock(&self.inner.state.active).clone();
        active
            .and_then(|id| {
                lock(&self.inner.state.live)
                    .get(&id)
                    .map(|session| session.title.clone())
            })
            .unwrap_or_default()
    }

    /// Whether the configured provider requires the cloud catalog before running.
    #[must_use]
    pub fn requires_cloud_ready(&self) -> bool {
        lock(&self.inner.config).requires_cloud_ready()
    }

    /// Whether the handle has an actionable model route (or local test echo).
    #[must_use]
    pub fn can_run_turns(&self) -> bool {
        self.inner.can_run_turns()
    }

    /// Whether the active LLM configuration supports multimodal image input.
    #[must_use]
    pub fn active_llm_supports_vision(&self) -> bool {
        lock(&self.inner.config).effective_supports_vision()
    }

    /// Resolve the top-level root conversation ID for `session_id` (returns
    /// parent Router ID for a child `Worker`, or `session_id` itself otherwise).
    #[must_use]
    pub fn root_session_id(&self, session_id: &str) -> String {
        self.inner.root_session_id_for(session_id)
    }

    /// Whether any live session is currently running a turn or reaping a
    /// cancelled turn's child processes.
    ///
    /// Draining the acceptance queue is a level condition over the whole
    /// handle: a receipt must not start while another session is still
    /// running or reaping, even if the user is looking at an idle one.
    #[must_use]
    pub fn has_busy_session(&self) -> bool {
        self.inner.has_busy_session()
    }
}
