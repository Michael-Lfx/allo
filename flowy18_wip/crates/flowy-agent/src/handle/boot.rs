//! Agent startup initialization, skill loading, crash recovery, and session restoration.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use flowy_agent_core::{
    AcceptanceQueue, CorrectionStatus, DispatchOrigin, DispatchRecord, Engine,
    ReceiptState, SessionRole, SubmissionAttribution, TurnObserver, TurnState,
    types::CancelToken,
};
use flowy_skills::{cleanup_staging, load_installed, seed_official};

use super::guards::ensure_tool_cwd;
use super::observer::{
    UiObserver, backfill_conversation_artifacts, confirm_commit_audit,
    finish_interrupted_lines, hydrate_engine, import_engine_sessions,
    mark_delivery_failed, migrate_legacy_source_deletions, persist_index,
    recover_session_deletions, sync_engine_titles,
};
use super::queue::{
    push_reconciled_receipt_updates, reconcile_committed_acceptances,
};
use super::{
    AgentHandle, AgentUpdate, ArtifactStore, ChatLine, ChatProjection,
    LiveSessionState, LlmConfig, SessionIndex, TurnStatus, engine_config, lock,
    log_storage_io_error, now_ms,
};

impl AgentHandle {
    pub(super) fn initialize(&self) {
        if let Err(err) =
            self.inner.state.work_pool.acquire_execution_authority()
        {
            tracing::error!(
                target: "flowy.storage",
                root = %self.inner.state.root.display(),
                error = %err,
                "failed to acquire unique execution host authority at boot; failing closed"
            );
            let mut initializing = lock(&self.inner.state.initializing);
            *lock(&self.inner.state.load_failed) = true;
            self.inner.state.report_storage_error();
            self.inner.state.push_update(AgentUpdate::Initialized);
            *initializing = false;
            drop(initializing);
            return;
        }
        self.reload_skills();
        let artifact_root = self.inner.state.root.join("artifacts");
        match ArtifactStore::open(artifact_root.clone()) {
            Ok(store) => {
                let _ = self.inner.state.artifact_store.set(store);
            }
            Err(error) => {
                log_storage_io_error(
                    "open artifact store",
                    &artifact_root,
                    &error,
                );
            }
        }
        let config = lock(&self.inner.config).clone();
        let sandbox = flowy_agent_core::tools::detect_sandbox_availability();
        tracing::info!(
            target: "flowy.sandbox",
            status = sandbox.telemetry_label(),
            enforced = sandbox.is_enforced(),
            "host sandbox posture probed at boot"
        );
        let boot_receipts = self.boot(config);
        // History is fully loaded and recovered before this point. Keep the
        // library in its existing loading state until the backfill finishes so
        // the UI never flashes an empty catalog first.
        let engine = lock(&self.inner.engine).clone();
        if let Some(engine) = &engine {
            backfill_conversation_artifacts(&self.inner.state, engine);
        }
        // A catalog refresh may have arrived while history was being read.
        // Apply its latest route before making initialization observable.
        let cwd = ensure_tool_cwd(&self.inner.state.root);
        {
            let mut initializing = lock(&self.inner.state.initializing);
            let config = lock(&self.inner.config).clone();
            if let Some(engine) = engine {
                engine.set_config(engine_config(
                    &config,
                    &cwd,
                    &self.inner.state.root,
                ));
            }
            // Enqueue readiness updates before clearing `initializing` so no
            // observer polling `is_initializing() == false` can drain before
            // `AgentUpdate::Initialized` is queued.
            self.inner.state.push_update(AgentUpdate::Initialized);
            self.inner.state.push_update(AgentUpdate::Sessions);
            self.inner.state.push_update(AgentUpdate::Skills);
            self.inner.state.push_update(AgentUpdate::Artifacts);
            *initializing = false;
        }
        push_reconciled_receipt_updates(&self.inner.state, boot_receipts);
        let load_failed = *lock(&self.inner.state.load_failed);
        if !load_failed {
            if self.inner.state.autonomous_drain.load(Ordering::Acquire) {
                self.inner.kick_autonomous_drain();
            }
            self.inner.schedule_pending_card_resolutions();
            self.inner.schedule_pending_router_followups();
        }
        tracing::debug!(
            target: "flowy.boot",
            stage = "AgentHandle::with_config",
            "done"
        );
    }

    fn reload_skills(&self) {
        let root = &self.inner.state.root;
        cleanup_staging(root);
        if let Err(error) = seed_official(root) {
            tracing::warn!(
                target: "flowy.skills",
                error = %error,
                "official skill seed failed"
            );
        }
        match load_installed(root) {
            Ok(catalog) => {
                for failure in &catalog.failures {
                    tracing::warn!(
                        target: "flowy.skills",
                        error = %failure,
                        "installed skill could not be loaded"
                    );
                }
                *lock(&self.inner.skills.catalog) = catalog.skills.into();
            }
            Err(error) => {
                tracing::warn!(
                    target: "flowy.skills",
                    error = %error,
                    "installed skill catalog load failed"
                );
                *lock(&self.inner.skills.catalog) = Arc::default();
            }
        }
    }

    pub(super) fn boot(
        &self,
        config: LlmConfig,
    ) -> Vec<(String, ReceiptState)> {
        tracing::debug!(
            target: "flowy.boot",
            stage = "AgentHandle::boot",
            "enter"
        );
        let state = Arc::clone(&self.inner.state);
        let mut index_unsupported = false;
        let index = match SessionIndex::load(&state.root) {
            Ok(index) => index,
            Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
                // Keep the damaged file, but do not let it lock the whole app.
                if let Err(recovery_error) =
                    quarantine_index(&state.root, "corrupt")
                {
                    log_storage_io_error(
                        "quarantine corrupt session index",
                        &SessionIndex::path(&state.root),
                        &recovery_error,
                    );
                    *lock(&state.load_failed) = true;
                    state.report_storage_error();
                    return Vec::new();
                }
                state.report_storage_error();
                SessionIndex::default()
            }
            Err(error) if error.kind() == std::io::ErrorKind::Unsupported => {
                // Defer cache rebuild until `history.json` opens cleanly: if
                // `history.json` is also too new (or absent), fail closed and
                // leave both files untouched.
                index_unsupported = true;
                SessionIndex::default()
            }
            Err(error) => {
                log_storage_io_error(
                    "open session index",
                    &SessionIndex::path(&state.root),
                    &error,
                );
                *lock(&state.load_failed) = true;
                state.report_storage_error();
                return Vec::new();
            }
        };
        let observer: Arc<dyn TurnObserver> = Arc::new(UiObserver {
            state: Arc::clone(&state),
        });
        let tool_cwd = ensure_tool_cwd(&state.root);
        let engine = match Engine::open(
            state.root.clone(),
            engine_config(&config, &tool_cwd, &state.root),
            Arc::clone(&observer),
        ) {
            Ok(engine) => Arc::new(engine),
            Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
                // A damaged history file must not hide a usable index.
                *lock(&state.history_unavailable) = true;
                if let Err(recovery_error) =
                    recover_corrupt_history(&state.root)
                {
                    log_storage_io_error(
                        "quarantine corrupt structured history",
                        &flowy_agent_core::SessionIndex::path(&state.root),
                        &recovery_error,
                    );
                    *lock(&state.load_failed) = true;
                    state.report_storage_error();
                    return Vec::new();
                }
                state.report_storage_error();
                match Engine::open(
                    state.root.clone(),
                    engine_config(&config, &tool_cwd, &state.root),
                    observer,
                ) {
                    Ok(engine) => Arc::new(engine),
                    Err(error) => {
                        log_storage_io_error(
                            "reopen structured history after recovery",
                            &flowy_agent_core::SessionIndex::path(&state.root),
                            &error,
                        );
                        *lock(&state.load_failed) = true;
                        state.report_storage_error();
                        return Vec::new();
                    }
                }
            }
            Err(error) => {
                log_storage_io_error(
                    "open structured history",
                    &flowy_agent_core::SessionIndex::path(&state.root),
                    &error,
                );
                *lock(&state.load_failed) = true;
                state.report_storage_error();
                return Vec::new();
            }
        };
        if index_unsupported {
            if !flowy_core::fs::exists(flowy_agent_core::SessionIndex::path(
                &state.root,
            ))
            .unwrap_or(false)
            {
                *lock(&state.load_failed) = true;
                state.report_storage_error();
                return Vec::new();
            }
            if let Err(recovery_error) =
                quarantine_index(&state.root, "unsupported")
            {
                log_storage_io_error(
                    "backup unsupported session index",
                    &SessionIndex::path(&state.root),
                    &recovery_error,
                );
                *lock(&state.load_failed) = true;
                state.report_storage_error();
                return Vec::new();
            }
            state.report_storage_error();
        }
        let deleted_sessions = if let Some(store) = state.artifact_store.get() {
            let mut deleted = recover_session_deletions(store, &engine, &state);
            deleted.extend(migrate_legacy_source_deletions(
                store, &engine, &state,
            ));
            deleted
        } else {
            BTreeSet::new()
        };
        let pruned_archived: BTreeSet<&str> = engine
            .pruned_archived_ids()
            .iter()
            .map(String::as_str)
            .collect();
        let SessionIndex {
            active, sessions, ..
        } = index;
        {
            let mut live = lock(&state.live);
            for record in sessions {
                if deleted_sessions.contains(&record.id)
                    || pruned_archived.contains(record.id.as_str())
                {
                    continue;
                }
                let source_deleted =
                    state.artifact_store.get().is_some_and(|store| match store
                        .source_deleted(&record.id)
                    {
                        Ok(deleted) => deleted,
                        Err(error) => {
                            log_storage_io_error(
                                "read source deletion marker",
                                &state.root.join("artifacts"),
                                &error,
                            );
                            false
                        }
                    });
                if engine.session(&record.id).is_none()
                    && (source_deleted
                        || (record.archived
                            && !*lock(&state.history_unavailable)
                            && flowy_core::fs::exists(
                                flowy_agent_core::SessionIndex::path(
                                    &state.root,
                                ),
                            )
                            .unwrap_or(false)))
                {
                    continue;
                }
                let mut status = record.status;
                let mut lines = record.lines;
                if status.is_busy() {
                    status = TurnStatus::Stopped;
                    finish_interrupted_lines(&mut lines);
                }
                let last_route_key = record.last_route_key.or_else(|| {
                    engine
                        .with_session(&record.id, |rec| {
                            rec.last_route_key.clone()
                        })
                        .flatten()
                });
                let matter_id = if record.role == SessionRole::Worker {
                    None
                } else {
                    engine
                        .with_session(&record.id, |rec| rec.matter_id.clone())
                        .unwrap_or(record.matter_id)
                };
                live.insert(
                    record.id,
                    LiveSessionState {
                        projection: ChatProjection::from_lines(lines),
                        title: record.title,
                        titled: record.titled,
                        pinned: record.pinned,
                        archived: record.archived,
                        auto_title_pending: false,
                        auto_title_in_flight: false,
                        auto_title_attempts: 0,
                        title_signal: CancelToken::new(),
                        status,
                        updated_at: record.updated_at,
                        turn_started_at: None,
                        workspace: record.workspace,
                        origin: record.origin,
                        session_workspace: record.session_workspace,
                        heartbeat: None,
                        role: record.role,
                        root_session_id: record.root_session_id,
                        access_mode: record.access_mode,
                        active_turn_is_internal: false,
                        active_turn_prev_status: None,
                        card_receipts: record.card_receipts,
                        active_dispatch_receipt_id: record
                            .active_dispatch_receipt_id,
                        last_route_key,
                        matter_id,
                        created_in_service_epoch: None,
                    },
                );
            }
            drop(live);
            let active =
                active.filter(|id| !pruned_archived.contains(id.as_str()));
            let active_workspace = active.as_ref().and_then(|id| {
                lock(&state.live)
                    .get(id)
                    .and_then(|session| session.workspace.clone())
            });
            *lock(&state.active) = active;
            *lock(&state.workspace_for_new_sessions) = active_workspace;
        }
        // If the UI index was lost or quarantined, rebuild the visible sessions
        // from the structured history instead of hiding them.
        if let Some(store) = state.artifact_store.get() {
            let mut commits = Vec::new();
            let mut recovery_ok = !*lock(&state.history_unavailable);
            for session in engine.sessions() {
                match super::work::recover_session_deliveries(
                    &engine, &state, store, &session, None,
                ) {
                    Ok(()) => {
                        for commit in &session.delivery_commits {
                            confirm_commit_audit(&state.root, store, commit);
                        }
                        if let Some(live) =
                            lock(&state.live).get_mut(&session.id)
                            && matches!(live.status, TurnStatus::DeliveryFailed)
                        {
                            live.status = TurnStatus::Completed;
                            let before = live.projection.lines.len();
                            live.projection.lines.retain(|line| {
                                !matches!(
                                    line,
                                    ChatLine::Status { text }
                                        if text == "chat.status_delivery_failed"
                                )
                            });
                            if live.projection.lines.len() != before {
                                live.projection.mark_structural_mutation();
                            }
                        }
                    }
                    Err(error) => {
                        log_storage_io_error(
                            "recover delivered artifacts",
                            &state.root.join("artifacts"),
                            &error,
                        );
                        recovery_ok = false;
                        mark_delivery_failed(&state, &session.id);
                        state.report_storage_error();
                    }
                }
                commits.extend(session.delivery_commits);
            }
            // This runs before the engine is published to callers, so there
            // are no active runs whose staging files could be removed.
            if let Err(error) = store.cleanup_uncommitted(&commits, recovery_ok)
            {
                log_storage_io_error(
                    "clean up uncommitted artifacts",
                    &state.root.join("artifacts"),
                    &error,
                );
                state.report_storage_error();
            }
        } else {
            tracing::error!(
                target: "flowy.storage",
                operation = "open artifact store",
                root = %state.root.join("artifacts").display(),
                "artifact store unavailable"
            );
            state.report_storage_error();
        }
        for rec in engine.sessions() {
            let staged_opt = rec
                .pending_card_resolution
                .clone()
                .or_else(|| rec.pending_card_resolutions.first().cloned());
            if staged_opt.is_some() {
                let mut candidates = Vec::new();
                if let Some(single) = rec.pending_card_resolution {
                    candidates.push(single);
                }
                candidates.extend(rec.pending_card_resolutions);
                let any_blocked = candidates.iter().any(|staged| {
                    !(config.can_run_turns()
                        && config.uses_live()
                        && matches!(
                            staged.card,
                            flowy_agent_core::PendingCard::Disambiguation { .. }
                        )
                        && !staged.selected_object_ids.is_empty())
                });
                if any_blocked
                    && engine.restore_pending_card_resolution(&rec.id).is_err()
                {
                    state.report_storage_error();
                }
            }
        }
        import_engine_sessions(&engine, &state, &deleted_sessions);
        // A crash leaves the old status in the file; persist the repaired view.
        let index_persisted = if persist_index(&state) == Ok(()) {
            true
        } else {
            state.report_storage_error();
            false
        };
        if index_persisted {
            if !deleted_sessions.is_empty()
                && let Err(error) =
                    crate::session_attachments::cleanup_session_attachments(
                        &state.root,
                        deleted_sessions.iter().map(String::as_str),
                    )
            {
                log_storage_io_error(
                    "clean up recovered session attachments",
                    &state.root.join(
                        crate::session_attachments::SESSION_ATTACHMENTS_DIR,
                    ),
                    &error,
                );
                state.report_storage_error();
            }
            if let Some(store) = state.artifact_store.get() {
                for session_id in &deleted_sessions {
                    if let Err(error) =
                        store.complete_session_deletion(session_id)
                    {
                        log_storage_io_error(
                            "complete recovered session deletion",
                            &state.root.join("artifacts"),
                            &error,
                        );
                        state.report_storage_error();
                    }
                }
            }
        }
        hydrate_engine(&engine, &state, &config);
        sync_engine_titles(&engine, &state);
        let mut awaiting_result = BTreeSet::new();
        // Desktop is single-instance: any remaining unexpired lease belongs to
        // a crashed predecessor process and must transition immediately to
        // Retrying rather than falsely displaying Running until lease expiry,
        // EXCEPT sessions intentionally parked in WaitingForUser / pending_cards.
        let mut waiting_sessions: BTreeSet<String> = engine
            .sessions()
            .into_iter()
            .filter(|rec| {
                rec.status == TurnState::WaitingForUser
                    || !rec.pending_cards.is_empty()
            })
            .map(|rec| rec.id)
            .collect();
        // Gate ALL boot-time `AcceptanceQueue` lease releases, `work_queue`
        // mutations, rollback resumption, and `Prepared` recovery behind
        // non-blocking exclusive `<db>-writer.lock` BEFORE touching any lease
        // or queue row so a live peer writer is never disturbed.
        enum BootWriterLock {
            NoStore,
            Acquired(flowy_agent_store::WriterExclusiveGuard),
            DeferredWouldBlock,
            UnsafeSkipped,
        }
        let boot_writer_lock = match state.work_pool.existing_runtime_store() {
            Ok(Some(rt_store)) => match rt_store.try_lock_writer_exclusive() {
                Ok(Some(guard)) => BootWriterLock::Acquired(guard),
                Ok(None) => {
                    state.work_pool.mark_boot_recovery_deferred();
                    tracing::warn!(
                        target: "flowy.storage",
                        "deferring boot lease release and recovery because another writer holds runtime.sqlite-writer.lock"
                    );
                    BootWriterLock::DeferredWouldBlock
                }
                Err(err) => {
                    tracing::warn!(
                        target: "flowy.storage",
                        error = %err,
                        "skipping boot lease release and recovery because runtime.sqlite-writer.lock could not be verified safely"
                    );
                    BootWriterLock::UnsafeSkipped
                }
            },
            Ok(None) => BootWriterLock::NoStore,
            Err(err) => {
                tracing::error!(
                    target: "flowy.storage",
                    root = %state.root.display(),
                    error = %err,
                    "existing runtime store failed open probe at boot; failing closed"
                );
                *lock(&state.load_failed) = true;
                state.report_storage_error();
                BootWriterLock::UnsafeSkipped
            }
        };
        let deferred_boot_recovery =
            matches!(boot_writer_lock, BootWriterLock::DeferredWouldBlock);
        let boot_queue = AcceptanceQueue::new(state.root.clone());
        let mut receipt_updates = Vec::new();
        if matches!(
            boot_writer_lock,
            BootWriterLock::NoStore | BootWriterLock::Acquired(_)
        ) {
            receipt_updates.extend(reconcile_committed_acceptances(
                &state,
                &engine,
                &[],
                &mut awaiting_result,
            ));
            receipt_updates.extend(reconcile_boot_acceptance_leases(
                &state,
                &awaiting_result,
                &mut waiting_sessions,
            ));
        }
        // Crash/offline Router recovery: project any committed Worker conclusions
        // whose queue work settled before announcement/UI index write.
        // Fail closed when boot detected a corrupt/unreadable runtime store so
        // startup never mutates sessions, receipts, or work_queue against bad storage.
        if !*lock(&state.load_failed) {
            let active_receipt_ids: BTreeSet<String> = boot_queue
                .all()
                .unwrap_or_default()
                .into_iter()
                .filter(|r| {
                    r.completed_at_ms.is_none() && !r.cancelled && !r.dead
                })
                .map(|r| r.id)
                .collect();
            for rec in engine.sessions() {
                if rec.role != SessionRole::Router
                    || rec.question_results.is_empty()
                {
                    continue;
                }
                let keys: Vec<String> = rec
                    .question_results
                    .iter()
                    .filter(|item| {
                        !item.delivered_via_router_message
                            && !item.delivered_to_chat
                            && super::work_events::is_result_deliverable_to_chat(
                                &rec, item,
                            )
                            && super::router_tasks::settlement::current_update(
                                &state, &engine, &item.worker_id, item.submission_id.as_deref(),
                                Some(&item.result_key),
                            )
                            && item.receipt_id.as_deref().is_none_or(|rid| {
                                !active_receipt_ids.contains(rid)
                            })
                    })
                    .map(|item| item.result_key.clone())
                    .collect();
                if !keys.is_empty()
                    && engine
                        .mark_question_results_delivered(
                            &rec.id, &keys, false, None,
                        )
                        .is_ok()
                {
                    state.stream_changed(&rec.id);
                }
            }
        }
        // Deterministically clean up any empty Worker left behind by a crash
        // between worker creation and `accept_strict` receipt enqueue, and
        // ensure durable `pending_router_followups` are projected cleanly.
        if !*lock(&state.load_failed) {
            let all_receipts = AcceptanceQueue::new(state.root.clone())
                .all()
                .unwrap_or_default();
            let mut removed_any = false;
            for rec in engine.sessions() {
                if rec.role == SessionRole::Worker
                    && rec.messages.is_empty()
                    && rec.delivery_commits.is_empty()
                    && rec.pending_cards.is_empty()
                    && rec.work_contract.is_none()
                    && rec.revision_ledger.is_empty()
                    && rec.active_task_version.is_none()
                {
                    let has_live_receipt = all_receipts.iter().any(|r| {
                        r.completed_at_ms.is_none()
                            && !r.cancelled
                            && !r.dead
                            && r.target_session_id
                                .as_deref()
                                .or(r.session_hint.as_deref())
                                == Some(rec.id.as_str())
                    });
                    if !has_live_receipt {
                        let _ = engine.remove_session(&rec.id);
                        if let Some(root_id) = rec.root_session_id.as_deref() {
                            let _ = engine.remove_dispatch_requests_for_worker(
                                root_id, &rec.id,
                            );
                        }
                        lock(&state.live).remove(&rec.id);
                        removed_any = true;
                    }
                }
            }
            if removed_any {
                let _ = persist_index(&state);
            }
            // Recover any durably registered task corrections interrupted
            // between cancellation and receipt enqueue BEFORE drain starts, and
            // warm up `state.worker_task_versions`.
            let mut recovered_receipts = all_receipts;
            let worker_sessions: Vec<_> = engine
                .sessions()
                .into_iter()
                .filter(|rec| rec.role == SessionRole::Worker)
                .collect();
            {
                let mut versions = lock(&state.worker_task_versions);
                for rec in &worker_sessions {
                    let ver = rec.current_task_version();
                    if ver > 0 {
                        versions.insert(rec.id.clone(), ver);
                    }
                }
            }
            {
                let boot_q = AcceptanceQueue::new(state.root.clone());
                for rec in worker_sessions {
                    let ver = rec.current_task_version();
                    if let Some(pending_corr) = rec
                        .revision_ledger
                        .iter()
                        .rfind(|c| {
                            c.status == CorrectionStatus::Registered
                                && c.receipt_id.is_none()
                                && c.target_version == ver
                        })
                        .cloned()
                    {
                        if let Err(error) =
                            super::queue::ensure_work_effects_settled(
                                &state.root,
                                &rec.id,
                            )
                        {
                            if error == "notice.session_storage_failed" {
                                state.report_storage_error();
                            }
                            continue;
                        }
                        let req_id_opt =
                            (!pending_corr.correction_id.starts_with("corr-"))
                                .then_some(pending_corr.correction_id.as_str());
                        let existing_idx =
                            recovered_receipts.iter().position(|r| {
                                r.target_session_id
                                    .as_deref()
                                    .or(r.session_hint.as_deref())
                                    == Some(rec.id.as_str())
                                    && r.expected_task_version
                                        == Some(pending_corr.target_version)
                                    && r.dispatch_request_id
                                        .as_deref()
                                        .is_none_or(|id| {
                                            id == pending_corr.correction_id
                                        })
                                    && (r.dispatch_fingerprint.as_deref()
                                        == Some(
                                            pending_corr.fingerprint.as_str(),
                                        )
                                        || (pending_corr
                                            .fingerprint
                                            .is_empty()
                                            && r.text == pending_corr.brief))
                            });
                        if let Some(idx) = existing_idx {
                            let update = reconcile_existing_correction_receipt(
                                &state,
                                &engine,
                                &boot_q,
                                &rec,
                                &pending_corr.correction_id,
                                &recovered_receipts[idx],
                            );
                            if matches!(
                                &update,
                                Some((_, ReceiptState::Cancelled))
                            ) {
                                recovered_receipts[idx].cancelled = true;
                            }
                            receipt_updates.extend(update);
                        } else {
                            let disp_id =
                                req_id_opt.map(|r| format!("req:{r}"));
                            let dependency =
                                super::work::revision_source_dependency(
                                    &rec,
                                    &pending_corr,
                                    &recovered_receipts,
                                );
                            if let Ok(receipt) = boot_q
                                .accept_strict_with_origin(
                                    &rec.id,
                                    &pending_corr.brief,
                                    req_id_opt,
                                    DispatchOrigin {
                                        router_session_id: rec
                                            .root_session_id
                                            .clone(),
                                        origin_message_id: pending_corr
                                            .origin_message_id
                                            .clone(),
                                        dispatch_identity: disp_id,
                                        dispatch_fingerprint: (!pending_corr
                                            .fingerprint
                                            .is_empty())
                                        .then(|| {
                                            pending_corr.fingerprint.clone()
                                        }),
                                        expected_task_version: Some(
                                            pending_corr.target_version,
                                        ),
                                        expected_deliverables: pending_corr
                                            .pending_contract
                                            .as_ref()
                                            .or(rec.work_contract.as_ref())
                                            .map_or_default(|contract| {
                                                contract.required_items.clone()
                                            }),
                                        expected_write_paths: pending_corr
                                            .write_paths
                                            .clone()
                                            .unwrap_or_default(),
                                        dependency,
                                    },
                                    now_ms(),
                                )
                            {
                                if state
                                    .work_pool
                                    .enqueue_worker(&receipt, &rec)
                                    .is_err()
                                {
                                    let _ = boot_queue
                                        .cancel(&receipt.id, now_ms());
                                    state.report_storage_error();
                                    continue;
                                }
                                let _ = engine.mark_work_correction_enqueued(
                                    &rec.id,
                                    &pending_corr.correction_id,
                                    &receipt.id,
                                );
                                receipt_updates.push((
                                    receipt.id.clone(),
                                    ReceiptState::Queued,
                                ));
                                recovered_receipts.push(receipt);
                            }
                        }
                    }
                }
            }
            let all_receipts = recovered_receipts;
            // Gate orphaned `work_queue` `running` reconciliation, rollback plan
            // resumption, unmutated `Prepared` tail recovery, and cross-root GC
            // behind a non-blocking exclusive `<db>-writer.lock` so a live peer
            // writer or explicit undo is never disturbed.
            let (queued_acceptance_ids, _) =
                super::work::WorkPoolCoordinator::classify_receipts_for_orphan_reconcile(
                    &all_receipts,
                    &waiting_sessions,
                );
            if let BootWriterLock::Acquired(exclusive_guard) = boot_writer_lock
            {
                super::work::run_boot_recovery_with_guard(
                    &state,
                    &engine,
                    &queued_acceptance_ids,
                    exclusive_guard,
                );
            }
            // Reconcile receipt-level origin/dispatch lineage into Router
            // `dispatch_requests` and Worker `receipt_attributions` so crash
            // interruption between receipt acceptance and ledger persistence is
            // healed deterministically at startup before any turn drains.
            for receipt in &all_receipts {
                if receipt.cancelled {
                    continue;
                }
                let Some(router_id) = receipt.router_session_id.as_deref()
                else {
                    continue;
                };
                let Some(worker_id) = receipt
                    .target_session_id
                    .as_deref()
                    .or(receipt.session_hint.as_deref())
                else {
                    continue;
                };
                let valid_pair = engine
                    .with_session(router_id, |r| r.role == SessionRole::Router)
                    .unwrap_or(false)
                    && engine
                        .with_session(worker_id, |w| {
                            w.role == SessionRole::Worker
                                && w.root_session_id.as_deref()
                                    == Some(router_id)
                        })
                        .unwrap_or(false);
                if !valid_pair {
                    continue;
                }
                if let Some(req_id) = receipt.dispatch_request_id.as_deref()
                    && engine
                        .lookup_dispatch_request(router_id, req_id)
                        .is_none()
                    && let Some(fp) = receipt.dispatch_fingerprint.as_deref()
                {
                    let _ = engine.record_dispatch_request(
                        router_id,
                        DispatchRecord {
                            request_id: req_id.to_owned(),
                            fingerprint: fp.to_owned(),
                            worker_id: worker_id.to_owned(),
                            receipt_id: receipt.id.clone(),
                            origin_message_id: receipt
                                .origin_message_id
                                .clone(),
                            dispatch_identity: receipt
                                .dispatch_identity
                                .clone(),
                            created_at_ms: receipt.created_at_ms,
                        },
                    );
                }
                let _ = engine.record_worker_receipt_attribution(
                    worker_id,
                    &receipt.id,
                    SubmissionAttribution {
                        router_session_id: Some(router_id.to_owned()),
                        origin_message_id: receipt.origin_message_id.clone(),
                        dispatch_identity: receipt.dispatch_identity.clone(),
                        receipt_id: Some(receipt.id.clone()),
                        attempt_id: None,
                    },
                );
            }
        }
        if let Ok(unresolved) =
            crate::delivery::DeliveryStore::new(state.root.join("delivery"))
                .in_doubt_deliveries()
        {
            for item in unresolved {
                tracing::warn!(
                    target: "flowy.delivery",
                    delivery_id = %item.delivery_id,
                    artifact_hash = %item.artifact_hash,
                    artifact_path = %item.artifact_path,
                    "unresolved deliver_intent detected at startup"
                );
            }
        }
        {
            // Publish the restored modes together with the engine. A sign-out
            // or service switch during background loading takes precedence.
            let _dispatch = lock(&state.dispatch);
            if self.inner.service_epoch()
                == super::HostState::INITIAL_SERVICE_EPOCH
            {
                engine.with_sessions(|records| {
                    for record in records {
                        if record.role != SessionRole::Worker
                            && record.permission_mode.is_full_access()
                        {
                            state.set_runtime_permission_mode(
                                &record.id,
                                record.permission_mode,
                            );
                        }
                    }
                });
            }
            *lock(&self.inner.engine) = Some(engine);
        }
        if deferred_boot_recovery {
            spawn_deferred_boot_recovery_retry(Arc::downgrade(&self.inner));
        }
        tracing::debug!(
            target: "flowy.boot",
            stage = "AgentHandle::boot",
            sessions = lock(&state.live).len(),
            "done"
        );
        receipt_updates
    }
}

fn reconcile_boot_acceptance_leases(
    state: &super::HostState,
    awaiting_result: &BTreeSet<String>,
    waiting_sessions: &mut BTreeSet<String>,
) -> Vec<(String, ReceiptState)> {
    enum NonLegacyOrphanDisposition {
        StoppedOrRevoked,
        CrashedAttempt,
    }

    let mut receipt_updates = Vec::new();
    let now = now_ms();
    let now_i64 = i64::try_from(now).unwrap_or(i64::MAX);

    let mut unresolved_sql_op_receipts = BTreeSet::new();
    let mut orphaned_non_legacy_work: std::collections::HashMap<
        String,
        NonLegacyOrphanDisposition,
    > = std::collections::HashMap::new();
    match state.work_pool.existing_runtime_store() {
        Ok(Some(rt_store)) => {
            let snapshot = match rt_store.query_intake_after_restart(now_i64) {
                Ok(snapshot) => snapshot,
                Err(err) => {
                    tracing::error!(
                        target: "flowy.storage",
                        error = %err,
                        "skipping boot acceptance lease release fail-closed: failed to query unified_intake restart snapshot"
                    );
                    state.report_storage_error();
                    return receipt_updates;
                }
            };
            // Snapshot in-process active Work slots AFTER querying SQLite so a
            // live concurrent slot during deferred boot recovery is never
            // misclassified as a predecessor orphan.
            let active_work_ids = state.work_pool.active_slot_task_ids();
            for op in &snapshot.unresolved_external_ops {
                unresolved_sql_op_receipts
                    .insert(op.receipt_id.as_str().to_owned());
            }
            let control_by_scope: std::collections::HashMap<
                (&str, &str),
                (u64, u64),
            > = snapshot
                .control_states
                .iter()
                .map(|c| {
                    (
                        (c.root_session_id.as_str(), c.scope_key.as_str()),
                        (c.stop_epoch, c.auth_epoch),
                    )
                })
                .collect();
            for row in &snapshot.active_or_pending {
                if row.status
                    == flowy_agent_store::IntakeStatus::NeedsVerification
                {
                    unresolved_sql_op_receipts
                        .insert(row.receipt_id.as_str().to_owned());
                    continue;
                }
                if row.kind != flowy_agent_store::IntakeKind::Work
                    || !matches!(
                        row.status,
                        flowy_agent_store::IntakeStatus::Claimed
                            | flowy_agent_store::IntakeStatus::Running
                    )
                    || row.is_legacy_work_scope()
                    || active_work_ids.contains(row.receipt_id.as_str())
                    || awaiting_result.contains(row.receipt_id.as_str())
                {
                    continue;
                }
                let stopped_or_revoked = control_by_scope
                    .get(&(
                        row.root_session_id.as_str(),
                        row.scope_key.as_str(),
                    ))
                    .is_some_and(|&(stop_epoch, auth_epoch)| {
                        row.stop_epoch < stop_epoch
                            || row.auth_epoch < auth_epoch
                    });
                let disposition = if stopped_or_revoked {
                    NonLegacyOrphanDisposition::StoppedOrRevoked
                } else {
                    NonLegacyOrphanDisposition::CrashedAttempt
                };
                orphaned_non_legacy_work
                    .insert(row.receipt_id.as_str().to_owned(), disposition);
            }
        }
        Ok(None) => {}
        Err(err) => {
            tracing::error!(
                target: "flowy.storage",
                error = %err,
                "skipping boot acceptance lease release fail-closed: runtime store open failed"
            );
            state.report_storage_error();
            return receipt_updates;
        }
    }

    let boot_queue = AcceptanceQueue::new(state.root.clone());
    let boot_verifier = lock(&state.external_effect_verifier).clone();
    if let Ok(all_boot_receipts) = boot_queue.all() {
        for receipt in all_boot_receipts {
            if receipt.completed_at_ms.is_some()
                || receipt.cancelled
                || receipt.needs_verification
            {
                continue;
            }
            if awaiting_result.contains(&receipt.id) {
                if let Some(sid) = receipt.target_session_id {
                    waiting_sessions.insert(sid);
                }
                continue;
            }
            let target_sid = receipt
                .target_session_id
                .as_deref()
                .or(receipt.session_hint.as_deref())
                .map(str::to_owned);
            if unresolved_sql_op_receipts.contains(&receipt.id) {
                if let Some(sid) = target_sid {
                    waiting_sessions.insert(sid);
                }
                match boot_queue.bury_needs_verification(
                    &receipt.id,
                    "unresolved_external_op_after_crash",
                    now,
                ) {
                    Ok(true) => {
                        receipt_updates.push((receipt.id, ReceiptState::Dead));
                    }
                    Ok(false) => {}
                    Err(err) => {
                        tracing::error!(
                            target: "flowy.storage",
                            receipt_id = %receipt.id,
                            error = %err,
                            "failed to bury receipt with unresolved SQLite external op at boot"
                        );
                        state.report_storage_error();
                    }
                }
                continue;
            }
            if !receipt.pending_effects.is_empty() {
                match flowy_agent_core::evaluate_retry_safety(
                    receipt.last_error.as_deref(),
                    None,
                    &receipt.pending_effects,
                    boot_verifier.as_ref(),
                ) {
                    flowy_agent_core::RetrySafetyDecision::AlreadyAppliedSettled {
                        ..
                    } => {
                        if boot_queue
                            .resolve_dead_verified_complete(&receipt.id, now)
                            .unwrap_or(false)
                        {
                            state.work_pool.settle_task_status(
                                &receipt.id,
                                flowy_agent_store::WorkQueueStatus::Completed,
                            );
                            receipt_updates
                                .push((receipt.id, ReceiptState::Completed));
                        }
                        continue;
                    }
                    flowy_agent_core::RetrySafetyDecision::NeedsVerification {
                        reason,
                        ..
                    } => {
                        if let Some(sid) = target_sid {
                            waiting_sessions.insert(sid);
                        }
                        if boot_queue
                            .bury_needs_verification(&receipt.id, &reason, now)
                            .unwrap_or(false)
                        {
                            state.work_pool.settle_task_status(
                                &receipt.id,
                                flowy_agent_store::WorkQueueStatus::Failed,
                            );
                            receipt_updates
                                .push((receipt.id, ReceiptState::Dead));
                        }
                        continue;
                    }
                    _ => {}
                }
            }
            if !receipt.is_assignment()
                && !receipt.dead
                && !target_sid
                    .as_deref()
                    .is_some_and(|sid| waiting_sessions.contains(sid))
                && let Some(disposition) =
                    orphaned_non_legacy_work.get(&receipt.id)
            {
                match disposition {
                    NonLegacyOrphanDisposition::StoppedOrRevoked => {
                        match boot_queue.cancel(&receipt.id, now) {
                            Ok(true) => {
                                receipt_updates.push((
                                    receipt.id,
                                    ReceiptState::Cancelled,
                                ));
                            }
                            Ok(false) => {}
                            Err(err) => {
                                if let Some(sid) = target_sid {
                                    waiting_sessions.insert(sid);
                                }
                                tracing::error!(
                                    target: "flowy.storage",
                                    receipt_id = %receipt.id,
                                    error = %err,
                                    "failed to cancel stopped/revoked orphaned work receipt at boot"
                                );
                                state.report_storage_error();
                            }
                        }
                    }
                    NonLegacyOrphanDisposition::CrashedAttempt => {
                        let bury_result = if let Some(lease) = &receipt.lease {
                            boot_queue.give_up_with_note(
                                &receipt.id,
                                &lease.attempt_id,
                                flowy_agent_core::RetryBlockNote {
                                    failure_class:
                                        flowy_agent_core::FailureClass::Transient,
                                    needs_verification: false,
                                    error:
                                        "orphaned_running_attempt_reconciled"
                                            .to_owned(),
                                },
                                now,
                            )
                        } else {
                            if let Some(sid) = target_sid.clone() {
                                waiting_sessions.insert(sid);
                            }
                            boot_queue.bury_needs_verification(
                                &receipt.id,
                                "orphaned_running_attempt_reconciled",
                                now,
                            )
                        };
                        match bury_result {
                            Ok(true) => {
                                receipt_updates
                                    .push((receipt.id, ReceiptState::Dead));
                            }
                            Ok(false) => {}
                            Err(err) => {
                                if let Some(sid) = target_sid {
                                    waiting_sessions.insert(sid);
                                }
                                tracing::error!(
                                    target: "flowy.storage",
                                    receipt_id = %receipt.id,
                                    error = %err,
                                    "failed to settle orphaned non-legacy work receipt at boot"
                                );
                                state.report_storage_error();
                            }
                        }
                    }
                }
            }
        }
    }
    if let Ok(released_ids) =
        boot_queue.release_uncommitted_leases_except(now_ms(), waiting_sessions)
    {
        for id in released_ids {
            state.work_pool.settle_task_status(
                &id,
                flowy_agent_store::WorkQueueStatus::Queued,
            );
            receipt_updates.push((id, ReceiptState::Retrying));
        }
    }
    receipt_updates
}

fn spawn_deferred_boot_recovery_retry(
    weak_inner: std::sync::Weak<super::AgentRuntime>,
) {
    let Some(inner) = weak_inner.upgrade() else {
        return;
    };
    let runtime = inner.runtime.clone();
    drop(inner);
    runtime.spawn(async move {
        const FAST_BACKOFF_MS: [u64; 10] =
            [25, 25, 50, 100, 200, 500, 500, 500, 1_000, 1_000];
        const STEADY_INTERVAL_MS: u64 = 2_000;
        let mut attempt = 0_usize;
        loop {
            let delay_ms = FAST_BACKOFF_MS
                .get(attempt)
                .copied()
                .unwrap_or(STEADY_INTERVAL_MS);
            if attempt == FAST_BACKOFF_MS.len() {
                tracing::warn!(
                    target: "flowy.storage",
                    "deferred boot recovery still waiting for runtime.sqlite-writer.lock; continuing steady 2s polling"
                );
            }
            attempt = attempt.saturating_add(1);
            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
            let Some(inner) = weak_inner.upgrade() else {
                return;
            };
            if inner.state.shutdown_requested.load(Ordering::Acquire)
                || !inner.state.work_pool.is_boot_recovery_deferred()
            {
                return;
            }
            let Some(engine) = lock(&inner.engine).clone() else {
                return;
            };
            let state = Arc::clone(&inner.state);
            let step = tokio::task::spawn_blocking(move || {
                let rt_store = match state.work_pool.existing_runtime_store() {
                    Ok(Some(store)) => store,
                    Ok(None) => {
                        state.work_pool.clear_boot_recovery_deferred();
                        return Ok((true, Vec::new()));
                    }
                    Err(err) => {
                        tracing::error!(
                            target: "flowy.storage",
                            error = %err,
                            "aborting deferred boot recovery retry because runtime store open failed"
                        );
                        *lock(&state.load_failed) = true;
                        state.report_storage_error();
                        return Ok((true, Vec::new()));
                    }
                };
                match rt_store.try_lock_writer_exclusive() {
                    Ok(Some(guard)) => {
                        let (updates, queued_ids) = {
                            let _drain = lock(&state.accept_drain);
                            let mut awaiting = BTreeSet::new();
                            let mut waiting: BTreeSet<String> = engine
                                .sessions()
                                .into_iter()
                                .filter(|rec| {
                                    rec.status == TurnState::WaitingForUser
                                        || !rec.pending_cards.is_empty()
                                })
                                .map(|rec| rec.id)
                                .collect();
                            let live_attempts: Vec<(String, String)> = {
                                let claims = lock(&state.active_claims);
                                for (rid, claim) in claims.iter() {
                                    awaiting.insert(rid.clone());
                                    waiting.insert(claim.session_id.clone());
                                }
                                claims
                                    .iter()
                                    .map(|(rid, claim)| {
                                        (rid.clone(), claim.attempt_id.clone())
                                    })
                                    .collect()
                            };
                            let mut updates = reconcile_committed_acceptances(
                                &state,
                                &engine,
                                &live_attempts,
                                &mut awaiting,
                            );
                            updates.extend(reconcile_boot_acceptance_leases(
                                &state,
                                &awaiting,
                                &mut waiting,
                            ));
                            let all_deferred_receipts =
                                AcceptanceQueue::new(state.root.clone())
                                    .all()
                                    .unwrap_or_default();
                            let (queued_ids, _) =
                                super::work::WorkPoolCoordinator::classify_receipts_for_orphan_reconcile(
                                    &all_deferred_receipts,
                                    &waiting,
                                );
                            (updates, queued_ids)
                        };
                        super::work::run_boot_recovery_with_guard(
                            &state,
                            &engine,
                            &queued_ids,
                            guard,
                        );
                        state.work_pool.clear_boot_recovery_deferred();
                        Ok((true, updates))
                    }
                    Ok(None) => Ok((false, Vec::new())),
                    Err(err) => {
                        tracing::warn!(
                            target: "flowy.storage",
                            error = %err,
                            "aborting deferred boot recovery retry because runtime.sqlite-writer.lock is unsafe"
                        );
                        state.work_pool.clear_boot_recovery_deferred();
                        Err(())
                    }
                }
            })
            .await;
            match step {
                Ok(Ok((true, updates))) => {
                    if !updates.is_empty() {
                        push_reconciled_receipt_updates(&inner.state, updates);
                        if inner.state.autonomous_drain.load(Ordering::Acquire)
                        {
                            inner.kick_autonomous_drain();
                        }
                    }
                    return;
                }
                Ok(Ok((false, _))) => {}
                Ok(Err(())) | Err(_) => return,
            }
        }
    });
}

fn recover_corrupt_history(root: &Path) -> std::io::Result<()> {
    flowy_agent_core::SessionIndex::quarantine_corrupt_storage(root)
}

enum ExistingCorrectionIntakeAction {
    LinkEnqueued { newly_enqueued: bool },
    CancelStopped { cancel_intake: bool },
    FailClosed { storage_error: bool },
}

const fn is_unstarted_queued_receipt(
    receipt: &flowy_agent_core::AcceptedMessage,
) -> bool {
    !receipt.cancelled
        && receipt.completed_at_ms.is_none()
        && !receipt.dead
        && !receipt.quarantined
        && !receipt.needs_verification
        && receipt.attempts == 0
        && receipt.taken_at_ms.is_none()
        && receipt.available_at_ms.is_none()
        && receipt.lease.is_none()
        && receipt.last_attempt_id.is_none()
        && receipt.submission_id.is_none()
        && receipt.pending_effects.is_empty()
        && receipt.failure_class.is_none()
}

fn verified_correction_receipt_scope(
    engine: &Engine,
    worker: &flowy_agent_core::SessionRecord,
    receipt: &flowy_agent_core::AcceptedMessage,
) -> Option<(String, String)> {
    if worker.role != SessionRole::Worker
        || worker.archived
        || !receipt.strict_target
        || receipt.is_assignment()
        || receipt.target_session_id.as_deref() != Some(worker.id.as_str())
        || receipt
            .session_hint
            .as_deref()
            .is_some_and(|hint| hint != worker.id.as_str())
        || (matches!(
            worker.origin,
            flowy_agent_core::SessionOrigin::Project { .. }
        ) && worker.workspace.is_none())
    {
        return None;
    }
    let root_id = worker.root_session_id.as_deref()?;
    if receipt.router_session_id.as_deref() != Some(root_id) {
        return None;
    }
    let valid_router = engine
        .with_session(root_id, |parent| {
            parent.role == SessionRole::Router && !parent.archived
        })
        .unwrap_or(false);
    if !valid_router {
        return None;
    }
    let scope_key = super::router::space_state::canonical_context_scope_key(
        &worker.origin,
        worker.workspace.as_ref().map(|ws| ws.root.as_path()),
    )?;
    Some((root_id.to_owned(), scope_key))
}

fn classify_existing_correction_intake(
    row: &flowy_agent_store::IntakeRecord,
    ctrl: &flowy_agent_store::SessionControlRecord,
    root_id: &str,
    scope_key: &str,
    worker_id: &str,
    expected_goal_rev: u64,
) -> ExistingCorrectionIntakeAction {
    let matches_worker = row.kind == flowy_agent_store::IntakeKind::Work
        && row.assignment_id.is_none()
        && row.root_session_id == root_id
        && row.scope_key == scope_key
        && row
            .session_id
            .as_ref()
            .map(flowy_agent_store::SessionId::as_str)
            == Some(worker_id)
        && row.goal_rev == expected_goal_rev;
    if !matches_worker {
        return ExistingCorrectionIntakeAction::FailClosed {
            storage_error: true,
        };
    }
    match row.status {
        flowy_agent_store::IntakeStatus::Queued => {
            if row.stop_epoch < ctrl.stop_epoch
                || row.auth_epoch < ctrl.auth_epoch
            {
                ExistingCorrectionIntakeAction::CancelStopped {
                    cancel_intake: true,
                }
            } else {
                ExistingCorrectionIntakeAction::LinkEnqueued {
                    newly_enqueued: false,
                }
            }
        }
        flowy_agent_store::IntakeStatus::Cancelled => {
            ExistingCorrectionIntakeAction::CancelStopped {
                cancel_intake: false,
            }
        }
        _ => ExistingCorrectionIntakeAction::FailClosed {
            storage_error: true,
        },
    }
}

fn ensure_existing_correction_intake(
    state: &super::HostState,
    engine: &Engine,
    worker: &flowy_agent_core::SessionRecord,
    receipt: &flowy_agent_core::AcceptedMessage,
) -> ExistingCorrectionIntakeAction {
    let Some((root_id, scope_key)) =
        verified_correction_receipt_scope(engine, worker, receipt)
    else {
        return ExistingCorrectionIntakeAction::FailClosed {
            storage_error: false,
        };
    };
    let Ok(rid) = flowy_agent_store::ReceiptId::new(receipt.id.as_str()) else {
        return ExistingCorrectionIntakeAction::FailClosed {
            storage_error: true,
        };
    };
    let Ok(Some(rt_store)) = state.work_pool.existing_runtime_store() else {
        return ExistingCorrectionIntakeAction::FailClosed {
            storage_error: true,
        };
    };
    let Ok(existing_intake) = rt_store.get_intake(&rid) else {
        return ExistingCorrectionIntakeAction::FailClosed {
            storage_error: true,
        };
    };
    let Ok(ctrl) = rt_store.get_session_control_state(&root_id, &scope_key)
    else {
        return ExistingCorrectionIntakeAction::FailClosed {
            storage_error: true,
        };
    };
    let expected_goal_rev =
        u64::from(receipt.expected_task_version.unwrap_or(1).max(1));
    if let Some(row) = existing_intake {
        return classify_existing_correction_intake(
            &row,
            &ctrl,
            &root_id,
            &scope_key,
            &worker.id,
            expected_goal_rev,
        );
    }
    let created_at_ms =
        i64::try_from(receipt.created_at_ms).unwrap_or(i64::MAX);
    let stopped_after_create = ctrl.stop_epoch > 0
        && ctrl
            .last_stop_at_ms
            .is_none_or(|stop_at| stop_at >= created_at_ms);
    let auth_revoked_after_create =
        ctrl.auth_epoch > 1 && ctrl.updated_at_ms >= created_at_ms;
    if stopped_after_create || auth_revoked_after_create {
        return ExistingCorrectionIntakeAction::CancelStopped {
            cancel_intake: false,
        };
    }
    match state.work_pool.enqueue_worker(receipt, worker) {
        Ok(()) => ExistingCorrectionIntakeAction::LinkEnqueued {
            newly_enqueued: true,
        },
        Err(err) => {
            tracing::warn!(
                target: "flowy.storage",
                receipt_id = %receipt.id,
                worker_id = %worker.id,
                error = %err,
                "failed to backfill unified_intake for recovered correction receipt"
            );
            ExistingCorrectionIntakeAction::FailClosed {
                storage_error: true,
            }
        }
    }
}

fn reconcile_existing_correction_receipt(
    state: &super::HostState,
    engine: &Engine,
    boot_q: &AcceptanceQueue,
    worker: &flowy_agent_core::SessionRecord,
    correction_id: &str,
    receipt: &flowy_agent_core::AcceptedMessage,
) -> Option<(String, ReceiptState)> {
    if receipt.is_assignment()
        || receipt
            .router_session_id
            .as_deref()
            .is_some_and(|router_id| {
                worker.root_session_id.as_deref() != Some(router_id)
            })
    {
        return None;
    }
    if receipt.cancelled {
        if engine
            .cancel_work_correction(&worker.id, correction_id)
            .is_err()
        {
            state.report_storage_error();
        }
        return None;
    }
    if !is_unstarted_queued_receipt(receipt) {
        if engine
            .mark_work_correction_enqueued(
                &worker.id,
                correction_id,
                &receipt.id,
            )
            .is_err()
        {
            state.report_storage_error();
        }
        return None;
    }
    match ensure_existing_correction_intake(state, engine, worker, receipt) {
        ExistingCorrectionIntakeAction::LinkEnqueued { newly_enqueued } => {
            if engine
                .mark_work_correction_enqueued(
                    &worker.id,
                    correction_id,
                    &receipt.id,
                )
                .is_err()
            {
                state.report_storage_error();
                if newly_enqueued
                    && matches!(boot_q.cancel(&receipt.id, now_ms()), Ok(true))
                {
                    state.work_pool.settle_task_status(
                        &receipt.id,
                        flowy_agent_store::WorkQueueStatus::Cancelled,
                    );
                    return Some((receipt.id.clone(), ReceiptState::Cancelled));
                }
                return None;
            }
            newly_enqueued.then(|| (receipt.id.clone(), ReceiptState::Queued))
        }
        ExistingCorrectionIntakeAction::CancelStopped { cancel_intake } => {
            if cancel_intake
                && state.work_pool.cancel_tasks([receipt.id.as_str()]).is_err()
            {
                state.report_storage_error();
                return None;
            }
            let Ok(cancelled_receipt) = boot_q.cancel(&receipt.id, now_ms())
            else {
                state.report_storage_error();
                return None;
            };
            if engine
                .cancel_work_correction(&worker.id, correction_id)
                .is_err()
            {
                state.report_storage_error();
            }
            cancelled_receipt
                .then(|| (receipt.id.clone(), ReceiptState::Cancelled))
        }
        ExistingCorrectionIntakeAction::FailClosed { storage_error } => {
            if storage_error {
                state.report_storage_error();
            }
            None
        }
    }
}

fn quarantine_index(root: &Path, tag: &str) -> std::io::Result<()> {
    let path = SessionIndex::path(root);
    if !flowy_core::fs::exists(&path).unwrap_or(false) {
        return Ok(());
    }
    let backup = path.with_file_name(format!("index.{tag}-{}.json", now_ms()));
    flowy_core::fs::rename(&path, &backup)
}
