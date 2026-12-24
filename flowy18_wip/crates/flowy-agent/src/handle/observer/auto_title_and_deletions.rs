//! Sidecar auto-title generation and crash-recoverable cascade session deletion.

use std::sync::Weak;
use std::sync::atomic::Ordering;

use flowy_agent_core::ThinkingLevel;

use crate::handle::{
    AcceptanceQueue, AgentRuntime, AgentUpdate, Arc, ArtifactStore, BTreeSet,
    CancelToken, Engine, HostState, LlmConfig, ReceiptState,
    SessionDeletionState, SessionRole, TITLE_MAX_CHARS,
    complete_text_with_telemetry, lock, log_storage_io_error, model_route,
    now_ms, title,
};

use super::artifact_capture::sync_artifact_title;
use super::index_persistence::persist_index;

/// RAII ownership guard for an in-flight sidecar `generate_title` call.
///
/// Claimed before `RunFence` / deferred-terminal status finishes releasing so
/// `T#1` remains continuously in `active_turn_ids` across the handoff with zero
/// race gap, and unconditionally cleared + notified on every error, cancel, or
/// task-drop exit path.
pub(in crate::handle) struct AutoTitleClaimGuard {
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
            if session.auto_title_attempts
                >= crate::handle::MAX_AUTO_TITLE_ATTEMPTS
            {
                session.auto_title_pending = false;
            }
        }
        self.state.push_update(AgentUpdate::Sessions);
    }
}

/// The persistent main conversation has no generated title. An unreadable
/// binding must not trigger a speculative model request.
pub(in crate::handle) fn allows_auto_title(
    state: &HostState,
    id: &str,
) -> bool {
    crate::handle::router::space_state::load_space_doc(&state.root)
        .is_ok_and(|doc| doc.primary_router_id.as_deref() != Some(id))
}

pub(in crate::handle) fn try_claim_auto_title_in_epoch(
    harness: &AgentRuntime,
    id: &str,
    signal: &CancelToken,
    expected_epoch: u64,
) -> Option<AutoTitleClaimGuard> {
    if harness.service_epoch() != expected_epoch
        || !harness.is_session_route_allowed(id)
    {
        return None;
    }
    try_claim_auto_title(&harness.state, id, signal)
}

pub(in crate::handle) fn try_claim_auto_title(
    state: &Arc<HostState>,
    id: &str,
    signal: &CancelToken,
) -> Option<AutoTitleClaimGuard> {
    if !allows_auto_title(state, id) {
        return None;
    }
    let acquired = {
        let mut live = lock(&state.live);
        live.get_mut(id).is_some_and(|session| {
            if session.role == SessionRole::Worker
                || !session.auto_title_pending
                || session.auto_title_in_flight
                || session.auto_title_attempts
                    >= crate::handle::MAX_AUTO_TITLE_ATTEMPTS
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

pub(in crate::handle) fn title_model_route(
    engine: &Engine,
    id: &str,
    config: &LlmConfig,
) -> flowy_agent_core::ModelRoute {
    let mut route = model_route(config);
    route.session_id = Some(id.to_owned());
    // Title generation is a one-line summary; never spend hidden reasoning on it.
    route.thinking = Some(ThinkingLevel::Off);
    // Bind sidecar title billing to T#1 so session credits reconcile 1:1 with
    // FlowyClaw per-turn charges while `claim` keeps T#1 in `active_turn_ids`.
    route.turn_id = engine
        .with_session(id, |rec| rec.first_tracked_turn_id().map(str::to_owned))
        .flatten();
    route
}

pub(in crate::handle) struct AutoTitleRequest {
    pub(in crate::handle) weak_harness: Weak<AgentRuntime>,
    pub(in crate::handle) engine: Arc<Engine>,
    pub(in crate::handle) state: Arc<HostState>,
    pub(in crate::handle) config: LlmConfig,
    pub(in crate::handle) signal: CancelToken,
    pub(in crate::handle) id: String,
    pub(in crate::handle) prompt: String,
    pub(in crate::handle) expected_epoch: u64,
}

pub(in crate::handle) async fn generate_title(
    req: AutoTitleRequest,
    mut claim: AutoTitleClaimGuard,
) {
    let AutoTitleRequest {
        weak_harness,
        engine,
        state,
        config,
        signal,
        id,
        prompt,
        expected_epoch,
    } = req;
    if state.service_epoch.load(Ordering::Acquire) != expected_epoch {
        claim.disarm();
        return;
    }
    if !weak_harness
        .upgrade()
        .is_some_and(|harness| harness.is_session_route_allowed(&id))
    {
        return;
    }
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
    if state.service_epoch.load(Ordering::Acquire) != expected_epoch {
        claim.disarm();
        return;
    }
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
    // Serialize the title commit with session deletion, manual rename, and
    // service-switch epoch bumps.
    let _dispatch = lock(&state.dispatch);
    if state.service_epoch.load(Ordering::Acquire) != expected_epoch {
        claim.disarm();
        return;
    }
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

pub(in crate::handle) fn recover_session_deletions(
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
            lock(&state.direct_user_provenance)
                .remove_session(&plan.session_id);
        };
        let result = match plan.state {
            SessionDeletionState::Prepared
                if session_exists && !any_child_missing =>
            {
                store.cancel_session_deletion(&plan.session_id)
            }
            // A pre-upgrade host may have committed the artifact plan
            // without retiring tasks. Both operations are idempotent.
            SessionDeletionState::Prepared
            | SessionDeletionState::Committed => {
                roll_forward(&mut deleted);
                state
                    .commit_session_deletion(store, &plan.session_id)
                    .and_then(|()| {
                        store.cleanup_session_deletion(&plan.session_id)
                    })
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

pub(in crate::handle) fn cancel_receipts_for_sessions<'a>(
    state: &HostState,
    session_ids: impl IntoIterator<Item = &'a str>,
) -> Vec<String> {
    state
        .try_cancel_receipts_for_sessions(session_ids)
        .unwrap_or_else(|_| {
            state.report_storage_error();
            Vec::new()
        })
}

impl HostState {
    pub(in crate::handle) fn try_cancel_receipts_for_sessions<'a>(
        &self,
        session_ids: impl IntoIterator<Item = &'a str>,
    ) -> Result<Vec<String>, &'static str> {
        let state = self;
        let targets: BTreeSet<&str> = session_ids.into_iter().collect();
        if targets.is_empty() {
            return Ok(Vec::new());
        }
        let queue = AcceptanceQueue::new(state.root.clone());
        let receipts =
            queue.all().map_err(|_| "notice.session_storage_failed")?;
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
            if matches {
                cancelled.push(receipt.id);
            }
        }
        if cancelled.is_empty() {
            return Ok(cancelled);
        }
        state
            .work_pool
            .cancel_tasks(cancelled.iter().map(String::as_str))
            .map_err(|_| "notice.session_storage_failed")?;
        let mut confirmed = Vec::new();
        for id in cancelled {
            if queue
                .cancel(&id, now)
                .map_err(|_| "notice.session_storage_failed")?
            {
                state.push_update(AgentUpdate::Receipt {
                    id: id.clone(),
                    state: ReceiptState::Cancelled,
                });
                confirmed.push(id);
            }
        }
        Ok(confirmed)
    }
}

pub(in crate::handle) fn migrate_legacy_source_deletions(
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
            .and_then(|()| state.commit_session_deletion(store, &session_id))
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
