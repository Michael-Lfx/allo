//! Live `TurnObserver` callbacks, delivery-state transitions, and turn-boundary settlement.

use crate::handle::approval_gate::TurnBoundaryPolicy;
use crate::handle::{
    AcceptanceQueue, AgentUpdate, Arc, BranchHeartbeat, ChatLine,
    DeliveryCommit, HashMap, HostState, InvocationTelemetryRecord,
    LiveSessionState, LoopOutcome, MAX_SESSION_TELEMETRY_RECORDS, Message,
    PendingCard, SessionRole, StopHandoffManifest, TurnObserver, TurnStatus,
    lock, now_ms, tool_target,
};

use super::artifact_capture::confirm_commit_audit;
use super::file_change_diff::{
    redact_tool_target, take_file_change, timeline_claim_context, tool_arg_key,
};
use super::index_persistence::{persist_index, persist_index_with_status};
use super::message_projection::{
    is_suspension_control_signal, tool_result_display_text,
};
use super::verification_cards::{
    parse_verification_line, promote_latest_turn_verifications,
    upsert_verification_line,
};

pub(in crate::handle) struct UiObserver {
    pub(in crate::handle) state: Arc<HostState>,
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

pub(in crate::handle) fn mark_delivery_failed(
    state: &HostState,
    session_id: &str,
) {
    if let Some(session) = lock(&state.live).get_mut(session_id) {
        mark_live_delivery_failed(session);
    }
    state.stream_changed(session_id);
}

pub(in crate::handle) fn apply_delivery_commit_to_live(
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
                    .entry(crate::handle::artifact_receipt_key(artifact_id))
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
        if self.is_stale_service_epoch(session_id) {
            return;
        }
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
        if self.is_stale_service_epoch(&commit.session_id) {
            return;
        }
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
        if self.is_stale_service_epoch(&commit.session_id) {
            return;
        }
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
        if self.is_stale_service_epoch(session) {
            return;
        }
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
        if self.is_stale_service_epoch(session) {
            return;
        }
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
        if text.is_empty() || self.is_stale_service_epoch(session) {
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
                self.state.bump_search_revision();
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
        if self.is_stale_service_epoch(session) {
            return;
        }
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
        if self.is_stale_service_epoch(session) {
            return;
        }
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
                            crate::handle::verification_receipt_key(
                                report_id,
                                artifact_path,
                            ),
                            rid.clone(),
                        );
                    }
                    upsert_verification_line(&mut live.projection.lines, card);
                    live.projection.mark_structural_mutation();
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
        if self.is_stale_service_epoch(session) {
            return;
        }
        self.clear_active_turn_epoch_if_current(session);
        let suppressed_dep_requeue = outcome == LoopOutcome::Failed
            && lock(&self.state.dependency_requeue_sessions).remove(session);
        let next_status = {
            let mut live = lock(&self.state.live);
            live.get_mut(session).map(|live| {
                live.projection.flush();
                let turn_has_verification = live
                    .projection
                    .lines
                    .iter()
                    .rev()
                    .take_while(|line| !matches!(line, ChatLine::User { .. }))
                    .any(|line| matches!(line, ChatLine::Verification { .. }));
                if turn_has_verification {
                    promote_latest_turn_verifications(
                        &mut live.projection.lines,
                    );
                    live.projection.mark_structural_mutation();
                }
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
        if self.is_stale_service_epoch(session) {
            return;
        }
        let hint = match card {
            PendingCard::ToolApproval { tool_name, .. } => {
                format!("awaiting user approval for {tool_name}")
            }
            PendingCard::Disambiguation { .. } => {
                "awaiting user disambiguation selection".to_owned()
            }
            PendingCard::ScopeConfirm { tool_name, .. } => {
                format!(
                    "awaiting user write-scope confirmation for {tool_name}"
                )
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
        self.state.push_update(AgentUpdate::PendingCardRaised {
            session_id: session.to_owned(),
            card_id: card.card_id().to_owned(),
        });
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
        if self.is_stale_service_epoch(session) {
            return;
        }
        self.clear_active_turn_epoch_if_current(session);
        self.settle_stop_transition(session, false);
    }

    fn stop_settled_waiting_for_user(
        &self,
        session: &str,
        _manifest: &StopHandoffManifest,
    ) {
        if self.is_stale_service_epoch(session) {
            return;
        }
        self.settle_stop_transition(session, true);
    }
    fn turn_messages_committed(&self, session: &str, messages: &[Message]) {
        if messages.is_empty() || self.is_stale_service_epoch(session) {
            return;
        }
        if let Some(live) = lock(&self.state.live).get_mut(session)
            && !live.active_turn_is_internal
        {
            live.projection
                .bind_committed_assistant_message_ids(messages);
            self.state.bump_search_revision();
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
        if self.is_stale_service_epoch(session) {
            return;
        }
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

pub(in crate::handle) fn clear_live_heartbeat(live: &mut LiveSessionState) {
    if let Some(hb) = live.heartbeat.as_mut() {
        hb.current_action.clear();
        hb.next_check_hint = None;
        hb.awaiting_evidence = false;
    }
}

impl UiObserver {
    fn is_stale_service_epoch(&self, session: &str) -> bool {
        let current = self
            .state
            .service_epoch
            .load(std::sync::atomic::Ordering::Acquire);
        lock(&self.state.active_turn_service_epochs)
            .get(session)
            .is_some_and(|&turn_epoch| turn_epoch != current)
    }

    fn clear_active_turn_epoch_if_current(&self, session: &str) {
        let current = self
            .state
            .service_epoch
            .load(std::sync::atomic::Ordering::Acquire);
        let mut epochs = lock(&self.state.active_turn_service_epochs);
        if epochs.get(session) == Some(&current) {
            epochs.remove(session);
        }
    }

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
            TurnBoundaryPolicy {
                clear_denials,
                preserve_pending_approvals: matches!(
                    staged_status,
                    Some(TurnStatus::WaitingForUser)
                ),
            },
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
