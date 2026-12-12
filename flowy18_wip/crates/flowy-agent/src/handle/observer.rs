//! `TurnObserver` projection, history hydration, artifact capture, and verification card folding.

use super::{
    AcceptanceQueue, AgentUpdate, AgentWorkspace, Arc, ArtifactStore, BTreeMap,
    BTreeSet, BranchHeartbeat, CancelToken, ChatLine, ChatProjection,
    ContentBlock, DeliveryCommit, Engine, FileChangeKind, HashMap, HostState,
    IndexRecord, InvocationTelemetryRecord, LiveSessionState, LlmConfig,
    LoopOutcome, MAX_SESSION_TELEMETRY_RECORDS, Message, MessageSource, Mutex,
    Path, PendingCard, ReceiptState, Role, SessionDeletionState, SessionIndex,
    SessionOrigin, SessionRecord, SessionRole, StopHandoffManifest,
    SubmissionOutcome, TITLE_MAX_CHARS, TurnObserver, TurnState, TurnStatus,
    VerificationIssue, complete_text_with_telemetry, lock,
    log_storage_io_error, model_route, now_ms, title, tool_target,
};

/// Maximum Unicode scalar characters kept in a sidebar session preview.
pub(super) const PREVIEW_MAX_CHARS: usize = 56;

/// Returns `true` for internal host-generated control/event prompts that must
/// never leak into search results, sidebar previews, or auto-title prompts.
pub(super) fn is_internal_control_line_text(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed.starts_with("[WorkEventBatch]")
        || trimmed.starts_with("[CardChoiceConfirmed]")
        || trimmed.starts_with("[ToolApproved]")
        || trimmed.starts_with("[ToolDenied]")
        || trimmed.starts_with("[UserApproved]")
        || trimmed.starts_with("[UserDenied]")
}

pub(super) fn extract_session_preview(lines: &[ChatLine]) -> Option<String> {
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

pub(super) struct UiObserver {
    pub(super) state: Arc<HostState>,
}

pub(super) fn mark_live_delivery_failed(session: &mut LiveSessionState) {
    session.status = TurnStatus::DeliveryFailed;
    session.turn_started_at = None;
    if !session.projection.lines.iter().any(|line| {
        matches!(
            line,
            ChatLine::Status { text }
                if text == "chat.status_delivery_failed"
        )
    }) {
        session.projection.lines.push(ChatLine::Status {
            text: "chat.status_delivery_failed".into(),
        });
    }
}

pub(super) fn mark_delivery_failed(state: &HostState, session_id: &str) {
    if let Some(session) = lock(&state.live).get_mut(session_id) {
        mark_live_delivery_failed(session);
    }
    state.stream_changed(session_id);
}

pub(super) fn apply_delivery_commit_to_live(
    state: &HostState,
    commit: &DeliveryCommit,
    explicit_receipt: Option<&str>,
) {
    if let Some(session) = lock(&state.live).get_mut(&commit.session_id) {
        session.projection.flush();
        let receipt_id = explicit_receipt
            .map(str::trim)
            .filter(|rid| !rid.is_empty())
            .map(str::to_owned)
            .or_else(|| session.active_dispatch_receipt_id.clone());
        for artifact_id in &commit.artifact_ids {
            if let Some(rid) = receipt_id.as_ref() {
                session
                    .card_receipts
                    .entry(super::artifact_receipt_key(artifact_id))
                    .or_insert_with(|| rid.clone());
            }
            if !session.projection.lines.iter().any(|line| {
                matches!(
                    line,
                    ChatLine::Artifact { artifact_id: existing }
                        if existing == artifact_id
                )
            }) {
                session.projection.lines.push(ChatLine::Artifact {
                    artifact_id: artifact_id.clone(),
                });
            }
        }
    }
}

impl TurnObserver for UiObserver {
    fn saving_files(&self, session_id: &str) {
        // Durable turn history (including telemetry) already committed before
        // `saving_files`; drop the in-flight tail now and bump revision so
        // cached UI views (including Worker Diagnostics) reconcile immediately.
        let cleared_live_tail = self.state.clear_live_telemetry(session_id);
        if let Some(session) = lock(&self.state.live).get_mut(session_id) {
            session.status = TurnStatus::SavingFiles;
            let hb = session
                .heartbeat
                .get_or_insert_with(BranchHeartbeat::default);
            "saving_files".clone_into(&mut hb.current_action);
            hb.next_check_hint = Some("committing delivery markers".to_owned());
            hb.awaiting_evidence = false;
        }
        self.state.stream_changed(session_id);
        if cleared_live_tail {
            self.notify_root_if_worker(session_id);
        }
    }

    fn delivery_committed(&self, commit: &DeliveryCommit) {
        if let Some(store) = self.state.artifact_store.get() {
            confirm_commit_audit(&self.state.root, store, commit);
        }
        apply_delivery_commit_to_live(&self.state, commit, None);
        if persist_index(&self.state).is_err() {
            self.state.report_storage_error();
        }
        self.state.stream_changed(&commit.session_id);
        self.notify_root_if_worker(&commit.session_id);
        self.state.push_update(AgentUpdate::Artifacts);
    }

    fn delivery_failed(&self, commit: &DeliveryCommit, error: &str) {
        if error.starts_with("DEPENDENCY_SUPERSEDED:") {
            tracing::info!(
                target: "flowy.timeline",
                event = "dependency_commit_superseded",
                session = %commit.session_id,
                submission = %commit.submission_id,
                reason = %error,
                "blocked stale dependent commit before ArtifactStore marker; scheduling clean re-run"
            );
            self.state.mark_dependency_requeue(
                &commit.session_id,
                &commit.submission_id,
            );
            lock(&self.state.dependency_requeue_sessions)
                .insert(commit.session_id.clone());
            if let Some(session) =
                lock(&self.state.live).get_mut(&commit.session_id)
            {
                session.status = TurnStatus::Stopped;
                session.turn_started_at = None;
            }
            self.state.stream_changed(&commit.session_id);
            return;
        }
        tracing::error!(
            target: "flowy.storage",
            operation = "commit delivered artifacts",
            session = %commit.session_id,
            submission = %commit.submission_id,
            error = %error,
            "delivery marker failed"
        );
        if let Some(session) =
            lock(&self.state.live).get_mut(&commit.session_id)
        {
            session.status = TurnStatus::DeliveryFailed;
            session.turn_started_at = None;
        }
        self.state.stream_changed(&commit.session_id);
        self.notify_root_if_worker(&commit.session_id);
    }

    fn text(&self, session: &str, delta: &str) {
        if let Some(live) = lock(&self.state.live).get_mut(session) {
            if live.active_turn_is_internal {
                return;
            }
            live.projection.apply_text(delta);
            if !delta.trim().is_empty() {
                let hb =
                    live.heartbeat.get_or_insert_with(BranchHeartbeat::default);
                if hb.current_action != "writing" {
                    "writing".clone_into(&mut hb.current_action);
                    hb.next_check_hint = None;
                    hb.awaiting_evidence = false;
                }
                live.updated_at = now_ms();
            }
        }
        self.state.stream_changed(session);
    }

    fn reasoning(&self, session: &str, delta: &str) {
        if let Some(live) = lock(&self.state.live).get_mut(session) {
            if live.active_turn_is_internal {
                return;
            }
            live.projection.apply_reasoning(delta);
            let hb =
                live.heartbeat.get_or_insert_with(BranchHeartbeat::default);
            if hb.current_action.is_empty() || hb.current_action == "thinking" {
                "reasoning".clone_into(&mut hb.current_action);
                hb.next_check_hint =
                    Some("awaiting next tool call or response".to_owned());
                hb.awaiting_evidence = true;
            }
        }
        self.state.stream_changed(session);
    }

    fn assistant_text(&self, session: &str, text: &str) {
        if text.is_empty() {
            return;
        }
        if let Some(live) = lock(&self.state.live).get_mut(session) {
            if live.active_turn_is_internal {
                return;
            }
            live.projection.flush();
            let duplicate = matches!(
                live.projection.lines.last(),
                Some(ChatLine::Assistant { text: last, .. }) if last == text
            );
            if !duplicate {
                live.projection.lines.push(ChatLine::Assistant {
                    text: text.to_owned(),
                    message_id: None,
                });
            }
        }
    }

    fn tool_start(
        &self,
        session: &str,
        call_id: &str,
        name: &str,
        args: &serde_json::Value,
    ) {
        let key = tool_arg_key(session, call_id);
        lock(&self.state.tool_started_at)
            .insert(key.clone(), std::time::Instant::now());
        // Only file-writing tools can produce a change row; keep their
        // arguments until the call settles.
        if matches!(name, "write_file" | "edit_file") {
            lock(&self.state.tool_args).insert(key, args.clone());
        }
        let target = tool_target(args);
        let safe_target = redact_tool_target(name, &target, args);
        let (
            receipt_id,
            attempt_id,
            submission_id,
            origin_message_id,
            claim_root_id,
        ) = timeline_claim_context(&self.state, session);
        let mut live_root_id = String::new();
        let mut fallback_receipt_id = String::new();
        if let Some(live) = lock(&self.state.live).get_mut(session) {
            live_root_id = live
                .root_session_id
                .clone()
                .unwrap_or_else(|| session.to_owned());
            fallback_receipt_id =
                live.active_dispatch_receipt_id.clone().unwrap_or_default();
            if !live.active_turn_is_internal {
                live.projection
                    .push_tool_call(name, target.clone(), call_id);
            }
            let hb =
                live.heartbeat.get_or_insert_with(BranchHeartbeat::default);
            hb.current_action = if target.is_empty() {
                name.to_owned()
            } else {
                format!(
                    "{name}: {}",
                    flowy_agent_core::log_preview(&target, 80)
                )
            };
            hb.next_check_hint = Some(format!("awaiting result of {name}"));
            hb.awaiting_evidence = true;
            live.updated_at = now_ms();
        }
        let eff_receipt = if receipt_id.is_empty() {
            fallback_receipt_id
        } else {
            receipt_id
        };
        let eff_root = if claim_root_id.is_empty() {
            live_root_id
        } else {
            claim_root_id
        };
        tracing::info!(
            target: "flowy.timeline",
            event = "tool_start",
            tool = %name,
            call_id = %call_id,
            work_id = %session,
            receipt_id = %eff_receipt,
            attempt_id = %attempt_id,
            submission_id = %submission_id,
            origin_message_id = %origin_message_id,
            root_session_id = %eff_root,
            target = %safe_target,
            "tool execution started"
        );
        self.state.stream_changed(session);
    }

    fn tool_end(
        &self,
        session: &str,
        call_id: &str,
        name: &str,
        text: &str,
        is_error: bool,
    ) {
        let key = tool_arg_key(session, call_id);
        let duration_ms = lock(&self.state.tool_started_at)
            .remove(&key)
            .map_or(0_u64, |started| {
                u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
            });
        // Tool paths may be relative; resolve them against the session working
        // directory so the card can open the real folder later.
        let (cwd, live_root_id, fallback_receipt_id) =
            lock(&self.state.live).get(session).map_or_else(
                || {
                    (
                        self.state.root.join("sessions").join("cwd"),
                        String::new(),
                        String::new(),
                    )
                },
                |live| {
                    let cwd = live
                        .session_workspace
                        .as_ref()
                        .map(|workspace| workspace.root.clone())
                        .or_else(|| {
                            live.workspace
                                .as_ref()
                                .map(|workspace| workspace.root.clone())
                        })
                        .unwrap_or_else(|| {
                            self.state.root.join("sessions").join("cwd")
                        });
                    let root = live
                        .root_session_id
                        .clone()
                        .unwrap_or_else(|| session.to_owned());
                    let rcpt = live
                        .active_dispatch_receipt_id
                        .clone()
                        .unwrap_or_default();
                    (cwd, root, rcpt)
                },
            );
        let effective_is_error =
            is_error && !is_suspension_control_signal(text);
        let (
            claim_receipt_id,
            attempt_id,
            submission_id,
            origin_message_id,
            claim_root_id,
        ) = timeline_claim_context(&self.state, session);
        if !is_suspension_control_signal(text) && !claim_receipt_id.is_empty() {
            let outcome = if is_error {
                flowy_agent_core::EffectOutcome::Unknown
            } else {
                flowy_agent_core::EffectOutcome::Applied
            };
            let _ = AcceptanceQueue::new(self.state.root.clone())
                .record_effect_settled(
                    &claim_receipt_id,
                    &attempt_id,
                    call_id,
                    name,
                    outcome,
                    now_ms(),
                );
        }
        let outcome = if text.contains("CANCELLED") || text.contains("aborted")
        {
            "cancelled"
        } else if text.to_ascii_lowercase().contains("timed out")
            || text.contains("TIMEOUT")
        {
            "timeout"
        } else if effective_is_error {
            "error"
        } else {
            "ok"
        };
        let eff_receipt = if claim_receipt_id.is_empty() {
            fallback_receipt_id
        } else {
            claim_receipt_id
        };
        let eff_root = if claim_root_id.is_empty() {
            live_root_id
        } else {
            claim_root_id
        };
        tracing::info!(
            target: "flowy.timeline",
            event = "tool_end",
            tool = %name,
            call_id = %call_id,
            duration_ms,
            is_error = effective_is_error,
            outcome,
            work_id = %session,
            receipt_id = %eff_receipt,
            attempt_id = %attempt_id,
            submission_id = %submission_id,
            origin_message_id = %origin_message_id,
            root_session_id = %eff_root,
            "tool execution finished"
        );
        let display_text = tool_result_display_text(name, text);
        let verification_line =
            (matches!(name, "verify_deck" | "verify_artifact")
                && !effective_is_error)
                .then(|| {
                    let gate = crate::delivery::DeliveryStore::new(
                        self.state.root.join("delivery"),
                    );
                    parse_verification_line(text, Some(&gate))
                })
                .flatten();
        if let Some(live) = lock(&self.state.live).get_mut(session) {
            if !live.active_turn_is_internal {
                live.projection.finish_tool_call(
                    call_id,
                    &display_text,
                    effective_is_error,
                );
                if let Some(card) = verification_line {
                    if let (
                        Some(rid),
                        ChatLine::Verification {
                            report_id,
                            artifact_path,
                            ..
                        },
                    ) = (live.active_dispatch_receipt_id.as_ref(), &card)
                    {
                        live.card_receipts.insert(
                            super::verification_receipt_key(
                                report_id,
                                artifact_path,
                            ),
                            rid.clone(),
                        );
                    }
                    upsert_verification_line(&mut live.projection.lines, card);
                }
            }
            // Drop the cached arguments either way; a failed call leaves the
            // file untouched, so only settled calls get a change row.
            let change =
                take_file_change(&self.state.tool_args, session, call_id, &cwd);
            if !live.active_turn_is_internal
                && !is_error
                && let Some(change) = change
            {
                live.projection.push_file_change(
                    change.path,
                    change.kind,
                    change.added,
                    change.removed,
                    change.binary,
                );
            }
            let now = now_ms();
            let hb =
                live.heartbeat.get_or_insert_with(BranchHeartbeat::default);
            hb.last_completed = Some(if is_error {
                format!("{name} (error)")
            } else {
                name.to_owned()
            });
            hb.last_completed_at_ms = Some(now);
            "evaluating tool evidence".clone_into(&mut hb.current_action);
            hb.next_check_hint = Some("awaiting next model step".to_owned());
            hb.awaiting_evidence = false;
            live.updated_at = now;
        }
        self.state.stream_changed(session);
    }

    fn finished(&self, session: &str, outcome: LoopOutcome) {
        let suppressed_dep_requeue = outcome == LoopOutcome::Failed
            && lock(&self.state.dependency_requeue_sessions).remove(session);
        let next_status = {
            let mut live = lock(&self.state.live);
            live.get_mut(session).map(|live| {
                live.projection.flush();
                promote_latest_turn_verifications(&mut live.projection.lines);
                let was_internal =
                    std::mem::take(&mut live.active_turn_is_internal);
                let prev_status = live.active_turn_prev_status.take();
                let suppress_internal_error =
                    was_internal && outcome == LoopOutcome::Failed;
                let next_status = if suppressed_dep_requeue {
                    TurnStatus::Stopped
                } else if suppress_internal_error {
                    tracing::warn!(
                        target: "flowy.prompt",
                        stage = "UiObserver::finished",
                        session = %session,
                        "internal announcement turn failed; restoring prior session status"
                    );
                    prev_status.unwrap_or(TurnStatus::Completed)
                } else {
                    match outcome {
                        LoopOutcome::Completed => TurnStatus::Completed,
                        LoopOutcome::Aborted => TurnStatus::Stopped,
                        LoopOutcome::WaitingForUser => {
                            TurnStatus::WaitingForUser
                        }
                        // `delivery_failed` ran before this terminal callback. Keep
                        // the dedicated status so the retry action remains visible.
                        LoopOutcome::Failed
                            if matches!(
                                live.status,
                                TurnStatus::DeliveryFailed
                            ) =>
                        {
                            TurnStatus::DeliveryFailed
                        }
                        // Store an i18n key, never a raw English message: this value
                        // is persisted in the index and may be rendered later.
                        LoopOutcome::Failed => TurnStatus::Error {
                            message: "chat.status_error".into(),
                        },
                    }
                };
                if outcome != LoopOutcome::Completed
                    && !suppress_internal_error
                    && !suppressed_dep_requeue
                {
                    live.projection.lines.push(ChatLine::Status {
                        text: next_status.key().into(),
                    });
                }
                clear_live_heartbeat(live);
                live.turn_started_at = None;
                live.updated_at = now_ms();
                next_status
            })
        };
        self.finish_session_settle(session, next_status, true);
    }

    fn waiting_for_user(&self, session: &str, card: &PendingCard) {
        let hint = match card {
            PendingCard::ToolApproval { tool_name, .. } => {
                format!("awaiting user approval for {tool_name}")
            }
            PendingCard::Disambiguation { .. } => {
                "awaiting user disambiguation selection".to_owned()
            }
        };
        let has_live = {
            let mut live = lock(&self.state.live);
            if let Some(live) = live.get_mut(session) {
                live.projection.flush();
                let already_waiting_line = matches!(
                    live.projection.lines.last(),
                    Some(ChatLine::Status { text })
                        if text == TurnStatus::WaitingForUser.key()
                );
                if !already_waiting_line {
                    live.projection.lines.push(ChatLine::Status {
                        text: TurnStatus::WaitingForUser.key().into(),
                    });
                }
                let hb =
                    live.heartbeat.get_or_insert_with(BranchHeartbeat::default);
                "waiting_for_user".clone_into(&mut hb.current_action);
                hb.next_check_hint = Some(hint);
                hb.awaiting_evidence = true;
                live.turn_started_at = None;
                live.updated_at = now_ms();
                true
            } else {
                false
            }
        };
        self.finish_session_settle(
            session,
            has_live.then_some(TurnStatus::WaitingForUser),
            false,
        );
    }

    fn storage_error(&self, session: &str) {
        tracing::error!(
            target: "flowy.storage",
            operation = "persist structured session history",
            session = %session,
            path = %flowy_agent_core::SessionIndex::path(&self.state.root).display(),
            "agent reported a storage failure"
        );
        self.state.report_storage_error();
    }

    fn stop_settled(&self, session: &str, _manifest: &StopHandoffManifest) {
        self.settle_stop_transition(session, false);
    }

    fn stop_settled_waiting_for_user(
        &self,
        session: &str,
        _manifest: &StopHandoffManifest,
    ) {
        self.settle_stop_transition(session, true);
    }
    fn turn_messages_committed(&self, session: &str, messages: &[Message]) {
        if messages.is_empty() {
            return;
        }
        if let Some(live) = lock(&self.state.live).get_mut(session)
            && !live.active_turn_is_internal
        {
            live.projection
                .bind_committed_assistant_message_ids(messages);
        }
    }

    fn vision_downgraded(
        &self,
        session: &str,
        reason: flowy_agent_core::VisionDowngradeReason,
    ) {
        tracing::info!(
            target: "flowy.prompt",
            stage = "UiObserver::vision_downgraded",
            session = %session,
            ?reason,
            "multimodal turn fell back to Phase 1 text path references"
        );
    }

    fn telemetry(&self, session: &str, record: &InvocationTelemetryRecord) {
        append_live_telemetry(
            &mut lock(&self.state.live_telemetry),
            session,
            record,
        );
        self.state
            .telemetry_revision
            .fetch_add(1, std::sync::atomic::Ordering::Release);
        self.state.stream_changed(session);
        self.notify_root_if_worker(session);
    }
}

fn append_live_telemetry(
    map: &mut HashMap<String, Vec<InvocationTelemetryRecord>>,
    session: &str,
    record: &InvocationTelemetryRecord,
) {
    let entries = map.entry(session.to_owned()).or_default();
    entries.push(record.clone());
    if entries.len() > MAX_SESSION_TELEMETRY_RECORDS {
        let overflow = entries.len() - MAX_SESSION_TELEMETRY_RECORDS;
        entries.drain(..overflow);
    }
}

pub(super) fn clear_live_heartbeat(live: &mut LiveSessionState) {
    if let Some(hb) = live.heartbeat.as_mut() {
        hb.current_action.clear();
        hb.next_check_hint = None;
        hb.awaiting_evidence = false;
    }
}

impl UiObserver {
    fn notify_root_if_worker(&self, session: &str) {
        let root_id = lock(&self.state.live).get(session).and_then(|live| {
            (live.role == SessionRole::Worker)
                .then(|| live.root_session_id.clone())
                .flatten()
        });
        if let Some(root_id) = root_id
            && root_id != session
        {
            self.state.push_update(AgentUpdate::Session { id: root_id });
        }
    }

    fn settle_stop_transition(
        &self,
        session: &str,
        preserve_waiting_for_user: bool,
    ) {
        let should_transition = {
            let mut live = lock(&self.state.live);
            live.get_mut(session).is_some_and(|live| {
                live.projection.flush();
                let transition = matches!(
                    live.status,
                    TurnStatus::Running
                        | TurnStatus::Stopping
                        | TurnStatus::SavingFiles
                );
                if transition && !preserve_waiting_for_user {
                    let already_stopped_line = matches!(
                        live.projection.lines.last(),
                        Some(ChatLine::Status { text })
                            if text == TurnStatus::Stopped.key()
                    );
                    if !already_stopped_line {
                        live.projection.lines.push(ChatLine::Status {
                            text: TurnStatus::Stopped.key().into(),
                        });
                    }
                }
                clear_live_heartbeat(live);
                live.turn_started_at = None;
                live.updated_at = now_ms();
                transition
            })
        };
        let target_status = if preserve_waiting_for_user {
            TurnStatus::WaitingForUser
        } else {
            TurnStatus::Stopped
        };
        self.finish_session_settle(
            session,
            should_transition.then_some(target_status),
            !preserve_waiting_for_user,
        );
    }

    fn finish_session_settle(
        &self,
        session: &str,
        staged_status: Option<TurnStatus>,
        clear_denials: bool,
    ) {
        self.state.approvals.clear_on_turn_boundary(
            session,
            clear_denials,
            matches!(staged_status, Some(TurnStatus::WaitingForUser)),
        );
        self.state.clear_live_telemetry(session);
        lock(&self.state.tool_args)
            .retain(|key, _| !key.starts_with(&format!("{session}\u{1}")));
        // Persist index.json with the target status BEFORE flipping `live.status`
        // out of `Running`, so callers polling `session_status` never observe a
        // terminal status while disk I/O still holds the `RunFence` ticket.
        if persist_index_with_status(
            &self.state,
            staged_status.as_ref().map(|status| (session, status)),
        )
        .is_err()
        {
            self.state.report_storage_error();
        }
        if let Some(status) = staged_status {
            let defer = !matches!(
                status,
                TurnStatus::WaitingForUser | TurnStatus::DeliveryFailed
            ) && self
                .state
                .stage_deferred_terminal_status(session, status.clone());
            if !defer {
                let completed = matches!(status, TurnStatus::Completed);
                if matches!(status, TurnStatus::WaitingForUser) {
                    self.state.clear_deferred_terminal_status(session);
                }
                if let Some(entry) = lock(&self.state.live).get_mut(session) {
                    entry.status = status;
                }
                self.state.push_update(AgentUpdate::Session {
                    id: session.to_owned(),
                });
                self.notify_root_if_worker(session);
                self.state.push_update(AgentUpdate::Sessions);
                if completed {
                    self.state.push_update(AgentUpdate::SessionResultSettled {
                        session_id: session.to_owned(),
                    });
                }
            }
        }
    }
}

/// RAII ownership guard for an in-flight sidecar `generate_title` call.
///
/// Claimed before `RunFence` / deferred-terminal status finishes releasing so
/// `T#1` remains continuously in `active_turn_ids` across the handoff with zero
/// race gap, and unconditionally cleared + notified on every error, cancel, or
/// task-drop exit path.
pub(super) struct AutoTitleClaimGuard {
    state: Arc<HostState>,
    session_id: String,
    armed: bool,
}

impl AutoTitleClaimGuard {
    const fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for AutoTitleClaimGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Some(session) = lock(&self.state.live).get_mut(&self.session_id)
        {
            session.auto_title_in_flight = false;
            if session.auto_title_attempts >= super::MAX_AUTO_TITLE_ATTEMPTS {
                session.auto_title_pending = false;
            }
        }
        self.state.push_update(AgentUpdate::Sessions);
    }
}

pub(super) fn try_claim_auto_title(
    state: &Arc<HostState>,
    id: &str,
    signal: &CancelToken,
) -> Option<AutoTitleClaimGuard> {
    let acquired = {
        let mut live = lock(&state.live);
        live.get_mut(id).is_some_and(|session| {
            if session.role == SessionRole::Worker
                || !session.auto_title_pending
                || session.auto_title_in_flight
                || session.auto_title_attempts >= super::MAX_AUTO_TITLE_ATTEMPTS
                || signal.is_cancelled()
            {
                return false;
            }
            session.auto_title_in_flight = true;
            session.auto_title_attempts =
                session.auto_title_attempts.saturating_add(1);
            true
        })
    };
    acquired.then(|| AutoTitleClaimGuard {
        state: Arc::clone(state),
        session_id: id.to_owned(),
        armed: true,
    })
}

pub(super) fn title_model_route(
    engine: &Engine,
    id: &str,
    config: &LlmConfig,
) -> flowy_agent_core::ModelRoute {
    let mut route = model_route(config);
    route.session_id = Some(id.to_owned());
    // Bind sidecar title billing to T#1 so session credits reconcile 1:1 with
    // FlowyClaw per-turn charges while `claim` keeps T#1 in `active_turn_ids`.
    route.turn_id = engine
        .with_session(id, |rec| rec.first_tracked_turn_id().map(str::to_owned))
        .flatten();
    route
}

pub(super) async fn generate_title(
    engine: Arc<Engine>,
    state: Arc<HostState>,
    config: LlmConfig,
    signal: CancelToken,
    id: String,
    prompt: String,
    mut claim: AutoTitleClaimGuard,
) {
    let prompt: String = prompt.chars().take(2000).collect();
    let route = title_model_route(&engine, &id, &config);
    let (generated, telemetry) = complete_text_with_telemetry(
        Some(format!("title-{id}")),
        title::title_system_prompt(),
        &prompt,
        route,
        config.api_key.clone(),
        signal.clone(),
        0,
    )
    .await;
    if !telemetry.is_empty()
        && engine.append_session_telemetry(&id, telemetry).is_ok()
    {
        state
            .telemetry_revision
            .fetch_add(1, std::sync::atomic::Ordering::Release);
    }
    let title = if signal.is_cancelled() {
        None
    } else {
        generated
            .ok()
            .map(|text| title::clamp_title(&text, TITLE_MAX_CHARS))
            .filter(|text| !text.is_empty())
    };
    let Some(title) = title else {
        // `claim` drops here, clearing `auto_title_in_flight` and pushing
        // `AgentUpdate::Sessions` so T#1 settles cleanly without hanging.
        return;
    };
    // Serialize the title commit with session deletion and manual rename.
    // Once the user renames or deletes the session, this task must not overwrite it.
    let _dispatch = lock(&state.dispatch);
    let still_pending = lock(&state.live)
        .get(&id)
        .is_some_and(|session| session.auto_title_pending);
    if signal.is_cancelled() || !still_pending {
        return;
    }
    if engine.set_session_title(&id, title.clone(), true).is_err() {
        state.report_storage_error();
        return;
    }
    sync_artifact_title(&state, &engine, &id);
    if let Some(session) = lock(&state.live).get_mut(&id) {
        session.title = title;
        session.titled = true;
        session.auto_title_pending = false;
        session.auto_title_in_flight = false;
        session.updated_at = now_ms();
    }
    claim.disarm();
    if persist_index(&state).is_err() {
        state.report_storage_error();
    }
    state.push_update(AgentUpdate::Session { id });
    state.push_update(AgentUpdate::Sessions);
}

pub(super) fn recover_session_deletions(
    store: &ArtifactStore,
    engine: &Engine,
    state: &HostState,
) -> BTreeSet<String> {
    let mut deleted = BTreeSet::new();
    let plans = match store.session_deletions() {
        Ok(plans) => plans,
        Err(error) => {
            log_storage_io_error(
                "load session deletion plans",
                &state.root.join("artifacts"),
                &error,
            );
            state.report_storage_error();
            return deleted;
        }
    };
    for plan in plans {
        let session_exists = engine.session(&plan.session_id).is_some();
        let any_child_missing = plan
            .child_session_ids
            .iter()
            .any(|cid| engine.session(cid).is_none());
        let roll_forward = |deleted: &mut BTreeSet<String>| {
            deleted.insert(plan.session_id.clone());
            for cid in &plan.child_session_ids {
                deleted.insert(cid.clone());
            }
            cancel_receipts_for_sessions(
                state,
                std::iter::once(plan.session_id.as_str())
                    .chain(plan.child_session_ids.iter().map(String::as_str)),
            );
            for cid in &plan.child_session_ids {
                if engine.session(cid).is_some()
                    && let Err(error) = engine.remove_session(cid)
                {
                    log_storage_io_error(
                        "remove child session for cascade deletion",
                        &flowy_agent_core::SessionIndex::path(&state.root),
                        &error,
                    );
                    state.report_storage_error();
                }
            }
            if engine.session(&plan.session_id).is_some()
                && let Err(error) = engine.remove_session(&plan.session_id)
            {
                log_storage_io_error(
                    "remove session for committed deletion",
                    &flowy_agent_core::SessionIndex::path(&state.root),
                    &error,
                );
                state.report_storage_error();
            }
        };
        let result =
            match plan.state {
                SessionDeletionState::Prepared
                    if session_exists && !any_child_missing =>
                {
                    store.cancel_session_deletion(&plan.session_id)
                }
                SessionDeletionState::Prepared => {
                    roll_forward(&mut deleted);
                    store.commit_session_deletion(&plan.session_id).and_then(
                        |()| store.cleanup_session_deletion(&plan.session_id),
                    )
                }
                SessionDeletionState::Committed => {
                    roll_forward(&mut deleted);
                    store.cleanup_session_deletion(&plan.session_id)
                }
            };
        if let Err(error) = result {
            log_storage_io_error(
                "recover session deletion",
                &state.root.join("artifacts"),
                &error,
            );
            state.report_storage_error();
        }
    }
    deleted
}

pub(super) fn cancel_receipts_for_sessions<'a>(
    state: &HostState,
    session_ids: impl IntoIterator<Item = &'a str>,
) -> Vec<String> {
    let targets: BTreeSet<&str> = session_ids.into_iter().collect();
    if targets.is_empty() {
        return Vec::new();
    }
    let queue = AcceptanceQueue::new(state.root.clone());
    let Ok(receipts) = queue.all() else {
        return Vec::new();
    };
    let now = now_ms();
    let mut cancelled = Vec::new();
    for receipt in receipts {
        if receipt.completed_at_ms.is_some()
            || receipt.dead
            || receipt.cancelled
        {
            continue;
        }
        let matches = receipt
            .target_session_id
            .as_deref()
            .is_some_and(|sid| targets.contains(sid))
            || receipt
                .session_hint
                .as_deref()
                .is_some_and(|sid| targets.contains(sid));
        if matches && queue.cancel(&receipt.id, now).unwrap_or(false) {
            state.push_update(AgentUpdate::Receipt {
                id: receipt.id.clone(),
                state: ReceiptState::Cancelled,
            });
            cancelled.push(receipt.id);
        }
    }
    if !cancelled.is_empty() {
        state
            .work_pool
            .cancel_tasks(cancelled.iter().map(String::as_str));
    }
    cancelled
}

pub(super) fn migrate_legacy_source_deletions(
    store: &ArtifactStore,
    engine: &Engine,
    state: &HostState,
) -> BTreeSet<String> {
    let mut deleted = BTreeSet::new();
    let sessions = match store.source_deleted_sessions() {
        Ok(sessions) => sessions,
        Err(error) => {
            log_storage_io_error(
                "load legacy source deletion markers",
                &state.root.join("artifacts"),
                &error,
            );
            state.report_storage_error();
            return deleted;
        }
    };
    for session_id in sessions {
        if engine.session(&session_id).is_some() {
            if let Err(error) = store.clear_source_deleted(&session_id) {
                log_storage_io_error(
                    "clear stale source deletion marker",
                    &state.root.join("artifacts"),
                    &error,
                );
                state.report_storage_error();
            }
            continue;
        }
        deleted.insert(session_id.clone());
        let result = store
            .prepare_session_deletion(&session_id, &[], &[])
            .and_then(|()| store.commit_session_deletion(&session_id))
            .and_then(|()| store.cleanup_session_deletion(&session_id));
        if let Err(error) = result {
            log_storage_io_error(
                "migrate legacy source deletion",
                &state.root.join("artifacts"),
                &error,
            );
            state.report_storage_error();
        }
    }
    deleted
}

pub(super) fn backfill_conversation_artifacts(
    state: &HostState,
    engine: &Engine,
) {
    let Some(store) = state.artifact_store.get().cloned() else {
        return;
    };
    for session in engine.sessions() {
        if !crate::conversation_artifacts::session_supports_import(&session) {
            continue;
        }
        match store.source_deleted(&session.id) {
            Ok(true) => continue,
            Ok(false) => {}
            Err(error) => {
                log_storage_io_error(
                    "read source deletion marker before artifact backfill",
                    &state.root.join("artifacts"),
                    &error,
                );
                state.report_storage_error();
                continue;
            }
        }
        let writes: Vec<_> =
            crate::conversation_artifacts::parse_successful_writes(
                &session.messages,
            )
            .into_iter()
            .filter(|write| {
                !matches!(
                    session.submission_outcomes.get(&write.turn_id),
                    Some(
                        SubmissionOutcome::Failed { .. }
                            | SubmissionOutcome::Aborted
                    )
                )
            })
            .collect();
        if writes.is_empty() {
            continue;
        }
        let contract_revision = session
            .work_contract
            .as_ref()
            .map(|contract| contract.revision.max(1));
        let gate =
            crate::delivery::DeliveryStore::new(state.root.join("delivery"));
        let commits =
            crate::conversation_artifacts::prepare_conversation_artifacts_gated(
                &store,
                Some(&gate),
                &session,
                &writes,
            );
        persist_conversation_commits(
            engine,
            &store,
            state,
            commits,
            contract_revision,
        );
    }
}

pub(super) fn capture_turn_artifacts(
    engine: &Engine,
    state: &HostState,
    session_id: &str,
    submission: Option<u128>,
    pool_task_id: &str,
    expected_write_paths: &[String],
) {
    let Some(submission) = submission else {
        return;
    };
    let Some(session) = engine.session(session_id) else {
        return;
    };
    let turn_id =
        crate::conversation_artifacts::turn_id_for_submission(submission);
    if !session.messages.iter().any(|message| message.id == turn_id) {
        tracing::warn!(
            target: "flowy.storage",
            session = %session_id,
            turn = %turn_id,
            "conversation artifact import could not locate the finished turn"
        );
        return;
    }
    let writes =
        crate::conversation_artifacts::parse_successful_writes_for_turn(
            &session.messages,
            &turn_id,
        );
    let gate = crate::delivery::DeliveryStore::new(state.root.join("delivery"));
    if let Some(workspace) = session.workspace.as_ref()
        && let Some(rt_store) = state.work_pool.existing_runtime_store()
    {
        reconcile_turn_bound_verify_reports(
            &rt_store,
            &gate,
            state,
            &TurnVerifyReconcileInput {
                session: &session,
                workspace_root: &workspace.root,
                pool_task_id,
                writes: &writes,
                expected_write_paths,
            },
        );
    }
    if writes.is_empty() {
        return;
    }
    let Some(store) = state.artifact_store.get().cloned() else {
        state.report_storage_error();
        return;
    };
    let turn_revision = session.submission_revisions.get(&turn_id).copied();
    let commits =
        crate::conversation_artifacts::prepare_conversation_artifacts_gated(
            &store,
            Some(&gate),
            &session,
            &writes,
        );
    if persist_conversation_commits(
        engine,
        &store,
        state,
        commits,
        turn_revision,
    ) {
        super::work::reconcile_partial_work_for_revision(
            engine,
            &store,
            session_id,
            turn_revision,
        );
        state.push_update(AgentUpdate::Artifacts);
    }
}

pub(super) fn persist_conversation_commits(
    engine: &Engine,
    store: &ArtifactStore,
    state: &HostState,
    commits: Vec<DeliveryCommit>,
    contract_revision: Option<u32>,
) -> bool {
    let mut imported = false;
    for commit in commits {
        if let Err(error) = engine.record_delivery_commit(&commit) {
            log_storage_io_error(
                "persist conversation artifact commit",
                &flowy_agent_core::SessionIndex::path(&state.root),
                &error,
            );
            store.record_import_diagnostic(format!(
                "Could not persist artifact commit for {}: {error}",
                commit.session_id
            ));
            state.report_storage_error();
            continue;
        }
        if let Some(revision) = contract_revision {
            let _ = engine.record_submission_revision(
                &commit.session_id,
                &commit.submission_id,
                revision,
            );
        }
        if let Err(error) = store.commit_prepared(&commit) {
            log_storage_io_error(
                "commit conversation artifact",
                &state.root.join("artifacts"),
                &error,
            );
            store.record_import_diagnostic(format!(
                "Could not commit conversation artifact for {}: {error}",
                commit.session_id
            ));
            state.report_storage_error();
            continue;
        }
        confirm_commit_audit(&state.root, store, &commit);
        imported = true;
    }
    imported
}

struct TurnVerifyReconcileInput<'a> {
    session: &'a SessionRecord,
    workspace_root: &'a Path,
    pool_task_id: &'a str,
    writes: &'a [crate::conversation_artifacts::ConversationWrite],
    expected_write_paths: &'a [String],
}

/// Ensures any Office artifact written during this turn has its bound
/// `VerifyReportRecord` freshness synced (catching post-verify writes) and
/// persists a four-state bound report into `RuntimeStore` + `.flowy/reports/`
/// if a legacy `DeliveryStore` report exists without a runtime-store row yet.
fn reconcile_turn_bound_verify_reports(
    rt_store: &flowy_agent_store::RuntimeStore,
    gate: &crate::delivery::DeliveryStore,
    state: &HostState,
    input: &TurnVerifyReconcileInput<'_>,
) {
    let session_id = input.session.id.as_str();
    let workspace_root = input.workspace_root;
    let pool_task_id = input.pool_task_id;
    let hinted = lock(&state.latest_verify_refs)
        .get(session_id)
        .filter(|h| h.task_id.as_str() == pool_task_id)
        .cloned();
    if let Some(hint) = hinted
        && let Ok(Some(record)) = rt_store.get_verify_report(&hint.run_id)
    {
        let _ = super::work::evaluate_live_freshness(
            rt_store,
            Some(&hint.workspace_root),
            &record,
            &hint.artifact_path,
        );
        if let Ok(task_id) = flowy_agent_store::TaskId::new(pool_task_id) {
            audit_expected_office_deliverables_for_bypass(
                rt_store, gate, state, input, &task_id,
            );
        }
        return;
    }
    let Ok(task_id) = flowy_agent_store::TaskId::new(pool_task_id) else {
        return;
    };
    if let Ok(Some(existing)) = rt_store.latest_verify_report_for_task(&task_id)
    {
        if let Some(path) = super::work::resolve_report_artifact_path(
            rt_store,
            &existing,
            Some(workspace_root),
            None,
        ) {
            let _ = super::work::evaluate_live_freshness(
                rt_store,
                Some(workspace_root),
                &existing,
                &path,
            );
        }
        audit_expected_office_deliverables_for_bypass(
            rt_store, gate, state, input, &task_id,
        );
        return;
    }
    for write in input.writes.iter().rev() {
        let candidate = {
            let p = Path::new(&write.raw_path);
            if p.is_absolute() {
                p.to_path_buf()
            } else {
                workspace_root.join(p)
            }
        };
        if !super::work::is_deterministic_office_extension(&candidate) {
            continue;
        }
        let Ok(Some(legacy)) = gate.latest_report(&candidate) else {
            continue;
        };
        let Ok(run_id) = flowy_agent_store::RunId::new(&legacy.id) else {
            continue;
        };
        let outcomes = if legacy.issues.is_empty() {
            vec![flowy_agent_store::NamedCheckOutcome {
                check_name: "delivery_verify".to_owned(),
                outcome: flowy_agent_store::CheckOutcome::Pass,
            }]
        } else {
            legacy
                .issues
                .iter()
                .map(|issue| flowy_agent_store::NamedCheckOutcome {
                    check_name: format!("{}:{}", issue.code, issue.field),
                    outcome: flowy_agent_store::CheckOutcome::Fail {
                        code: issue.code.clone(),
                        detail: issue.field.clone(),
                    },
                })
                .collect()
        };
        if let Ok((persisted, _)) =
            crate::verify::report_binding::persist_live_verify_report(
                rt_store,
                workspace_root,
                &candidate,
                &run_id,
                &task_id,
                outcomes,
                super::work::now_ms_i64(),
            )
        {
            lock(&state.latest_verify_refs).insert(
                session_id.to_owned(),
                super::work::LatestVerifyRef {
                    run_id: persisted.run_id,
                    task_id: persisted.task_id,
                    workspace_root: workspace_root.to_path_buf(),
                    artifact_path: candidate,
                },
            );
            break;
        }
    }
    audit_expected_office_deliverables_for_bypass(
        rt_store, gate, state, input, &task_id,
    );
}

/// Detects expected Office deliverables (`.pptx`/`.docx`/`.xlsx`) that exist
/// on disk inside `workspace_root` (including subdirectory `expected_write_paths`)
/// without a matching controlled `mutation_wal` entry and/or bound
/// `VerifyReportRecord`, logging an audit warning and persisting a fail-closed
/// `CheckOutcome::Fail` report when unverified so shell/script bypasses are
/// never silently treated as verified.
fn audit_expected_office_deliverables_for_bypass(
    rt_store: &flowy_agent_store::RuntimeStore,
    gate: &crate::delivery::DeliveryStore,
    state: &HostState,
    input: &TurnVerifyReconcileInput<'_>,
    task_id: &flowy_agent_store::TaskId,
) {
    let session = input.session;
    let workspace_root = input.workspace_root;
    let mut candidate_rel_paths: Vec<&str> = Vec::new();
    if let Some(contract) = session.work_contract.as_ref() {
        for item in &contract.required_items {
            if let Some(fname) = item
                .filename
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                candidate_rel_paths.push(fname);
            }
        }
    }
    for raw in input.expected_write_paths {
        let trimmed =
            raw.trim().trim_matches(|c| matches!(c, '"' | '\'' | '`'));
        if !trimmed.is_empty() {
            candidate_rel_paths.push(trimmed);
        }
    }
    if candidate_rel_paths.is_empty() {
        return;
    }
    let wal_entries = rt_store.list_mutation_wal(task_id).unwrap_or_default();
    let reports = rt_store
        .list_verify_reports_for_task(task_id)
        .unwrap_or_default();
    let expected_rev = session
        .work_contract
        .as_ref()
        .map(|contract| contract.revision.max(1));
    let mut audited_paths: Vec<std::path::PathBuf> = Vec::new();
    for fname in candidate_rel_paths {
        if !super::guards::confined_to(workspace_root, fname) {
            continue;
        }
        let candidate = workspace_root.join(fname);
        if audited_paths.iter().any(|existing| {
            crate::verify::report_binding::paths_match_normalized(
                existing, &candidate,
            ) || existing == &candidate
        }) {
            continue;
        }
        audited_paths.push(candidate.clone());
        if !super::work::is_deterministic_office_extension(&candidate) {
            continue;
        }
        let Ok(meta) = flowy_core::fs::symlink_metadata(&candidate) else {
            continue;
        };
        if !meta.file_type().is_file()
            || meta.file_type().is_symlink()
            || super::guards::is_windows_reparse_point(&meta)
        {
            continue;
        }
        let has_committed_wal = wal_entries.iter().any(|entry| {
            entry.intent_state == flowy_agent_store::WalIntentState::Committed
                && crate::verify::report_binding::paths_match_normalized(
                    Path::new(&entry.target_path),
                    &candidate,
                )
        });
        let has_verify_report = reports.iter().any(|report| {
            super::work::resolve_report_artifact_path(
                rt_store,
                report,
                Some(workspace_root),
                None,
            )
            .is_some_and(|rep_path| {
                crate::verify::report_binding::paths_match_normalized(
                    &rep_path, &candidate,
                )
            })
        });
        if has_committed_wal && has_verify_report {
            continue;
        }
        let has_legacy_pass = matches!(
            gate.check_for_revision(&candidate, expected_rev),
            Ok(None)
        );
        tracing::warn!(
            target: "flowy.verify",
            event = "office_controlled_channel_bypass",
            session_id = %session.id,
            task_id = %task_id.as_str(),
            path = %candidate.display(),
            has_committed_wal,
            has_verify_report,
            "expected Office deliverable exists on disk without controlled WAL and/or bound verify report"
        );
        if !has_verify_report && !has_legacy_pass {
            let code = if has_committed_wal {
                "OFFICE_UNVERIFIED"
            } else {
                "CONTROLLED_WRITE_BYPASS"
            };
            let run_id_raw = format!("audit-bypass-{}", super::next_stamp());
            if let Ok(run_id) = flowy_agent_store::RunId::new(&run_id_raw)
                && let Ok((persisted, _)) =
                    crate::verify::report_binding::persist_live_verify_report(
                        rt_store,
                        workspace_root,
                        &candidate,
                        &run_id,
                        task_id,
                        vec![flowy_agent_store::NamedCheckOutcome {
                            check_name: "controlled_write_channel".to_owned(),
                            outcome: flowy_agent_store::CheckOutcome::Fail {
                                code: code.to_owned(),
                                detail: format!(
                                    "Office deliverable '{fname}' exists on disk without bound verification report (has_wal={has_committed_wal})"
                                ),
                            },
                        }],
                        super::work::now_ms_i64(),
                    )
            {
                lock(&state.latest_verify_refs).insert(
                    session.id.clone(),
                    super::work::LatestVerifyRef {
                        run_id: persisted.run_id,
                        task_id: persisted.task_id,
                        workspace_root: workspace_root.to_path_buf(),
                        artifact_path: candidate,
                    },
                );
            }
        }
    }
}

/// Confirm `deliver` audit events strictly after `commit`'s Library delivery
/// marker exists on disk. Idempotent across startup recovery and retries.
pub(super) fn confirm_commit_audit(
    root: &Path,
    store: &ArtifactStore,
    commit: &DeliveryCommit,
) {
    if !commit.completed_successfully {
        return;
    }
    let gate = crate::delivery::DeliveryStore::new(root.join("delivery"));
    let now = now_ms();
    for artifact_id in &commit.artifact_ids {
        if let Ok(Some(record)) = store.get(artifact_id) {
            let _ = gate.confirm_delivered_by_hash(
                &record.manifest.receipt.sha256,
                now,
            );
        }
    }
}

pub(super) fn sync_artifact_title(
    state: &HostState,
    engine: &Engine,
    id: &str,
) {
    if let Some(store) = state.artifact_store.get()
        && let Some(record) = engine.session(id)
    {
        let commits: Vec<_> = record
            .delivery_commits
            .into_iter()
            .filter(|commit| {
                (record.dependency.is_none() && commit.dependency.is_none())
                    || store
                        .has_delivery_marker(
                            &commit.session_id,
                            &commit.submission_id,
                        )
                        .unwrap_or(false)
            })
            .collect();
        if let Err(error) = store.recover_commits(&commits) {
            log_storage_io_error(
                "update artifact source title",
                &state.root.join("artifacts"),
                &error,
            );
            state.report_storage_error();
        }
    }
}

pub(super) fn persist_index(state: &HostState) -> Result<(), &'static str> {
    persist_index_with_status(state, None)
}

fn persist_index_with_status(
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

pub(super) fn finish_interrupted_lines(lines: &mut [ChatLine]) {
    for line in lines {
        match line {
            ChatLine::Reasoning { live, .. } => *live = false,
            ChatLine::ToolCall { running, .. } => *running = false,
            _ => {}
        }
    }
}

pub(super) fn ensure_engine_session(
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

pub(super) fn import_engine_sessions(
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
        let artifact_key = super::artifact_receipt_key(artifact_id);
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
                    && let Some(rid) =
                        card_receipts.get(&super::verification_receipt_key(
                            report_id,
                            artifact_path,
                        ))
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

pub(super) fn is_internal_resume_message(message: &Message) -> bool {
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
pub(super) fn restore_existing_history(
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
pub(super) fn upsert_verification_line(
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
pub(super) fn promote_latest_turn_verifications(lines: &mut Vec<ChatLine>) {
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

pub(super) fn parse_verification_line_with_index(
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

pub(super) struct ProjectedMessages {
    pub(super) lines: Vec<ChatLine>,
    pub(super) card_receipts: BTreeMap<String, String>,
    pub(super) active_dispatch_receipt_id: Option<String>,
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
                super::verification_receipt_key(report_id, artifact_path),
                rid.to_owned(),
            );
        }
        lines.push(card);
    }
    for artifact_id in pending_artifacts.drain(..) {
        if let Some(rid) = receipt_id {
            card_receipts
                .entry(super::artifact_receipt_key(&artifact_id))
                .or_insert_with(|| rid.to_owned());
        }
        lines.push(ChatLine::Artifact { artifact_id });
    }
}

pub(super) fn project_messages_with_index(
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
pub(super) fn is_pre_s2_unversioned_worker(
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

pub(super) struct LegacyWorkEventProjection {
    pub(super) turns: BTreeSet<usize>,
    pub(super) reply_ids: BTreeSet<String>,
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
pub(super) fn persisted_legacy_work_event_projection(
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
        if super::work_events::is_visible_user_prompt(message) {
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

    let origin_index = super::attention::build_origin_turn_index(record);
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
            .or_else(|| super::attention::default_origin_message_id(child));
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

fn legacy_work_event_replies(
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

fn session_tool_cwd(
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

fn project_messages_with_legacy(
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

pub(super) fn is_suspension_control_signal(text: &str) -> bool {
    let trimmed = text.trim_start();
    trimmed.starts_with("USER_CHOICE_REQUIRED:")
        || trimmed.starts_with("TOOL_APPROVAL_REQUIRED:")
}

pub(super) fn tool_result_display_text(tool_name: &str, text: &str) -> String {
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

pub(super) fn live_status(state: TurnState) -> TurnStatus {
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

pub(super) fn sync_engine_titles(engine: &Engine, state: &HostState) {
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

pub(super) fn hydrate_engine(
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
                ..SessionRecord::default()
            })
            .is_err()
        {
            state.report_storage_error();
        }
    }
}

pub(super) fn messages_from_lines(
    lines: &[ChatLine],
    config: &LlmConfig,
) -> Vec<Message> {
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

/// Cache key for one tool call: call ids repeat across sessions.
pub(super) fn tool_arg_key(session: &str, call_id: &str) -> String {
    format!("{session}\u{1}{call_id}")
}

pub(super) struct FileChangeDraft {
    pub(super) path: String,
    pub(super) kind: FileChangeKind,
    pub(super) added: u32,
    pub(super) removed: u32,
    pub(super) binary: bool,
}

/// Resolve a tool path against the session directory: `write_file` and
/// `edit_file` accept relative paths and resolve them inside the tool, so the
/// raw argument is what reaches this row.
pub(super) fn resolve_change_path(raw: &str, cwd: &Path) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let path = Path::new(trimmed);
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    };
    Some(absolute.to_string_lossy().into_owned())
}

/// Derive a file-change summary directly from settled `write_file`/`edit_file`
/// tool arguments and the session working directory.
pub(super) fn file_change_from_args(
    value: &serde_json::Value,
    cwd: &Path,
) -> Option<FileChangeDraft> {
    let path = resolve_change_path(value.get("path")?.as_str()?, cwd)?;
    if let (Some(old), Some(new)) = (
        value.get("old_string").and_then(|v| v.as_str()),
        value.get("new_string").and_then(|v| v.as_str()),
    ) {
        let counted = if is_binary(old) || is_binary(new) {
            None
        } else {
            line_delta(old, new)
        };
        let (added, removed) = counted.unwrap_or((0, 0));
        return Some(FileChangeDraft {
            path,
            kind: FileChangeKind::Update,
            added,
            removed,
            binary: counted.is_none(),
        });
    }
    // `write_file` replaces the whole file, so the previous content is not in
    // the arguments; the card reports the written size and no removals.
    let content = value.get("content")?.as_str()?;
    let binary = is_binary(content);
    Some(FileChangeDraft {
        path,
        kind: FileChangeKind::Add,
        added: if binary {
            0
        } else {
            content.lines().count() as u32
        },
        removed: 0,
        binary,
    })
}

/// Build the change row from the cached tool arguments, then drop them.
pub(super) fn take_file_change(
    args: &Mutex<HashMap<String, serde_json::Value>>,
    session: &str,
    call_id: &str,
    cwd: &Path,
) -> Option<FileChangeDraft> {
    let value = lock(args).remove(&tool_arg_key(session, call_id))?;
    file_change_from_args(&value, cwd)
}

/// Content carrying a NUL byte is not text; counting its lines is meaningless.
pub(super) fn is_binary(text: &str) -> bool {
    text.as_bytes().contains(&0)
}

/// Line counts are a hint on the card, so a very large edit is left uncounted
/// instead of spending seconds inside the diff on the turn path.
const MAX_DIFF_BYTES: usize = 200 * 1024;

/// Added and removed line counts for one change; `None` when the edit is too
/// large to count cheaply.
pub(super) fn line_delta(old: &str, new: &str) -> Option<(u32, u32)> {
    if old.len().saturating_add(new.len()) > MAX_DIFF_BYTES {
        return None;
    }
    use similar::{ChangeTag, TextDiff};
    let mut added = 0u32;
    let mut removed = 0u32;
    for change in TextDiff::from_lines(old, new).iter_all_changes() {
        match change.tag() {
            ChangeTag::Insert => added += 1,
            ChangeTag::Delete => removed += 1,
            ChangeTag::Equal => {}
        }
    }
    Some((added, removed))
}

fn timeline_claim_context(
    state: &HostState,
    session: &str,
) -> (String, String, String, String, String) {
    let claim = lock(&state.active_claims)
        .values()
        .find(|c| c.session_id == session)
        .cloned();
    match claim {
        Some(c) => (
            c.receipt_id,
            c.attempt_id,
            c.submission_id,
            c.attribution.origin_message_id.unwrap_or_default(),
            c.attribution.router_session_id.unwrap_or_default(),
        ),
        None => (
            String::new(),
            String::new(),
            String::new(),
            String::new(),
            String::new(),
        ),
    }
}

fn redact_tool_target(
    name: &str,
    target: &str,
    args: &serde_json::Value,
) -> String {
    if matches!(name, "powershell" | "bash") {
        let cmd = args
            .get("command")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        if cmd.contains("http://") || cmd.contains("https://") {
            return "shell_http".to_owned();
        }
        return "shell_local".to_owned();
    }
    // Search terms and fetched URLs are user content; keep them out of the
    // timeline log entirely.
    if matches!(name, "web_search" | "web_fetch") {
        return String::new();
    }
    let trimmed = target.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Some((scheme, rest)) = trimmed.split_once("://") {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        let host_only =
            authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        return format!("{scheme}://{host_only}");
    }
    flowy_agent_core::log_preview(trimmed, 64)
}

#[cfg(test)]
mod redact_tool_target_tests {
    use super::redact_tool_target;
    use serde_json::json;

    #[test]
    fn web_tools_never_log_search_terms_or_urls() {
        let search = json!({ "query": "my private search" });
        assert_eq!(
            redact_tool_target("web_search", "my private search", &search),
            ""
        );
        let fetch = json!({ "url": "https://example.com/a?token=secret" });
        assert_eq!(
            redact_tool_target(
                "web_fetch",
                "https://example.com/a?token=secret",
                &fetch
            ),
            ""
        );
    }

    #[test]
    fn other_tools_keep_their_redacted_targets() {
        let args = json!({ "path": "src/main.rs" });
        assert_eq!(
            redact_tool_target("read_file", "src/main.rs", &args),
            "src/main.rs"
        );
        let url = json!({});
        assert_eq!(
            redact_tool_target("curl", "https://example.com/a?x=1", &url),
            "https://example.com"
        );
    }
}
