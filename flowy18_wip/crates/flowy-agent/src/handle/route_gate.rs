//! Host service route identity gate, monotonic runtime service epoch, and
//! service-switch cancellation / state invalidation for [`AgentHandle`].

use std::sync::Arc;
use std::sync::atomic::Ordering;

use flowy_agent_core::{
    Engine, EngineConfig, ReceiptState, types::CancelToken,
};

use crate::config::LlmConfig;
use crate::route_identity::{
    RouteConfirmationToken, ServiceRouteDescriptor, SessionRouteStatus,
    route_keys_match,
};

use super::guards::ensure_tool_cwd;
use super::observer::persist_index;
use super::{AgentHandle, AgentRuntime, TaskTarget, engine_config, lock};

/// Active host service destination state stored on [`super::HostState`].
#[derive(Clone, Debug, Default)]
pub(super) enum ActiveServiceRoute {
    /// No explicit host service route has been configured (headless unit-test default).
    #[default]
    Unconfigured,
    /// Host explicitly configured (or disconnected) the active service route.
    /// `canonical_key == None` means disconnected / unverified and blocks ALL outbound calls.
    Configured {
        canonical_key: Option<String>,
        service_epoch: u64,
    },
}

/// Whether a config install preserves the current host route or atomically
/// publishes a new (or cleared) route descriptor alongside the config.
pub(super) enum RouteConfigUpdate {
    KeepCurrent,
    Set(Option<ServiceRouteDescriptor>),
}

enum RouteKeyUpdate {
    KeepCurrent,
    Set(Option<String>),
}

/// Explicit per-session confirmation bound to one canonical destination and
/// runtime service epoch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ConfirmedSessionRoute {
    pub(super) route_key: String,
    pub(super) service_epoch: u64,
}

impl AgentRuntime {
    #[must_use]
    pub(in crate::handle) fn service_epoch(&self) -> u64 {
        self.state.service_epoch.load(Ordering::Acquire)
    }

    pub(in crate::handle) fn bump_service_epoch(&self) -> u64 {
        self.state.clear_all_session_permissions();
        let next = self
            .state
            .service_epoch
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1);
        self.state.bump_search_revision();
        next
    }

    #[must_use]
    pub(in crate::handle) fn route_revision(&self) -> u64 {
        self.state.route_revision.load(Ordering::Acquire)
    }

    pub(in crate::handle) fn bump_route_revision(&self) -> u64 {
        let next = self
            .state
            .route_revision
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1);
        self.state.bump_search_revision();
        next
    }

    #[must_use]
    pub(in crate::handle) fn can_send_new_session_route(&self) -> bool {
        match &*lock(&self.state.active_route) {
            ActiveServiceRoute::Unconfigured => true,
            ActiveServiceRoute::Configured { canonical_key, .. } => {
                canonical_key.is_some()
            }
        }
    }

    /// Evaluates whether `session_id` (resolved to its owning root session) is
    /// permitted to make outbound requests under the active service route.
    #[must_use]
    pub(in crate::handle) fn session_route_status(
        &self,
        session_id: &str,
    ) -> SessionRouteStatus {
        // Read `canonical_key` and `service_epoch` from the same
        // `ActiveServiceRoute` snapshot so callers never observe a torn
        // `(new_key, old_epoch)` or `(old_key, new_epoch)` pair.
        let (current_key, current_epoch) =
            match &*lock(&self.state.active_route) {
                ActiveServiceRoute::Unconfigured => {
                    return SessionRouteStatus::Unconfigured;
                }
                ActiveServiceRoute::Configured {
                    canonical_key,
                    service_epoch,
                } => match canonical_key.clone() {
                    Some(key) => (key, *service_epoch),
                    None => return SessionRouteStatus::DestinationUnverified,
                },
            };

        let root_id = self.root_session_id_for(session_id);
        let (live_route_key, created_in_epoch, has_live_lines) = lock(
            &self.state.live,
        )
        .get(&root_id)
        .map_or((None, None, false), |session| {
            (
                session.last_route_key.clone(),
                session.created_in_service_epoch,
                !session.projection.lines.is_empty(),
            )
        });
        let (engine_route_key, engine_has_messages) = lock(&self.engine)
            .clone()
            .and_then(|eng| {
                eng.with_session(&root_id, |rec| {
                    (rec.last_route_key.clone(), !rec.messages.is_empty())
                })
            })
            .unwrap_or((None, false));

        let saved_route_key = engine_route_key.or(live_route_key);
        let has_prior_history = engine_has_messages || has_live_lines;

        if route_keys_match(saved_route_key.as_deref(), Some(&current_key)) {
            return SessionRouteStatus::Matched {
                route_key: current_key,
            };
        }
        if saved_route_key.is_none()
            && created_in_epoch == Some(current_epoch)
            && !has_prior_history
        {
            return SessionRouteStatus::NewSession {
                route_key: current_key,
            };
        }
        let confirmed_now = lock(&self.state.confirmed_session_routes)
            .get(&root_id)
            .is_some_and(|entry| {
                entry.service_epoch == current_epoch
                    && route_keys_match(
                        Some(&entry.route_key),
                        Some(&current_key),
                    )
            });
        if confirmed_now {
            return SessionRouteStatus::Confirmed {
                route_key: current_key,
            };
        }
        SessionRouteStatus::ConfirmationRequired {
            saved_route_key,
            confirmation: RouteConfirmationToken {
                session_id: session_id.to_owned(),
                current_route_key: current_key,
                service_epoch: current_epoch,
            },
        }
    }

    /// Checks whether `session_id` may execute an outbound request right now,
    /// returning `Ok(Some(canonical_route_key))` when a verified route is
    /// configured, `Ok(None)` when unconfigured, or the notice key blocking
    /// execution (`notice.route_confirmation_required` /
    /// `notice.route_identity_unverified`).
    pub(in crate::handle) fn ensure_session_route_allowed(
        &self,
        session_id: &str,
    ) -> Result<Option<String>, &'static str> {
        match self.session_route_status(session_id) {
            SessionRouteStatus::Unconfigured => Ok(None),
            SessionRouteStatus::Matched { route_key }
            | SessionRouteStatus::NewSession { route_key }
            | SessionRouteStatus::Confirmed { route_key } => {
                Ok(Some(route_key))
            }
            SessionRouteStatus::ConfirmationRequired { .. } => {
                Err("notice.route_confirmation_required")
            }
            SessionRouteStatus::DestinationUnverified => {
                Err("notice.route_identity_unverified")
            }
        }
    }

    #[must_use]
    pub(in crate::handle) fn is_session_route_allowed(
        &self,
        session_id: &str,
    ) -> bool {
        self.ensure_session_route_allowed(session_id).is_ok()
    }

    /// Persists `route_key` onto the owning root session (and child worker when
    /// applicable) in both `Engine` JSONL and `index.json`.
    pub(in crate::handle) fn persist_session_route_key(
        &self,
        engine: &Engine,
        session_id: &str,
        route_key: &str,
    ) -> Result<(), &'static str> {
        let root_id = self.root_session_id_for(session_id);
        let key_opt = Some(route_key.to_owned());
        engine
            .set_session_last_route_key(&root_id, key_opt.clone())
            .map_err(|_| "notice.session_storage_failed")?;
        if session_id != root_id && engine.session(session_id).is_some() {
            let _ =
                engine.set_session_last_route_key(session_id, key_opt.clone());
        }
        {
            let mut live = lock(&self.state.live);
            if let Some(root) = live.get_mut(&root_id) {
                root.last_route_key.clone_from(&key_opt);
            }
            if session_id != root_id
                && let Some(child) = live.get_mut(session_id)
            {
                child.last_route_key = key_opt;
            }
        }
        if persist_index(&self.state).is_err() {
            self.state.report_storage_error();
        }
        Ok(())
    }

    #[must_use]
    pub(in crate::handle) fn session_last_route_key(
        &self,
        session_id: &str,
    ) -> Option<String> {
        let root_id = self.root_session_id_for(session_id);
        let from_engine = lock(&self.engine)
            .clone()
            .and_then(|eng| {
                eng.with_session(&root_id, |rec| rec.last_route_key.clone())
            })
            .flatten();
        from_engine.or_else(|| {
            lock(&self.state.live)
                .get(&root_id)
                .and_then(|session| session.last_route_key.clone())
        })
    }
}

impl AgentHandle {
    /// Current monotonic runtime service epoch (incremented on every sign-out
    /// or account/service switch to reject late callbacks from prior epochs).
    #[must_use]
    pub fn service_epoch(&self) -> u64 {
        self.inner.service_epoch()
    }

    /// Monotonic route revision incremented on every service route transition
    /// (including initial verification, disconnect, account switch, or sign-out).
    #[must_use]
    pub fn route_revision(&self) -> u64 {
        self.inner.route_revision()
    }

    fn clear_session_runtime_state_locked(&self) {
        lock(&self.inner.state.confirmed_session_routes).clear();
        self.inner.state.approvals.clear_all();
        lock(&self.inner.state.router_inboxes).clear();
        lock(&self.inner.state.router_turn_submissions).clear();
        lock(&self.inner.state.direct_user_provenance).clear_all();
        self.inner.state.isolated_qa.cancel_all();
        {
            let mut live = lock(&self.inner.state.live);
            for session in live.values_mut() {
                session.title_signal.cancel();
                session.title_signal = CancelToken::new();
                session.auto_title_pending = false;
                session.auto_title_in_flight = false;
                session.created_in_service_epoch = None;
            }
        }
        if let Some(engine) = lock(&self.inner.engine).clone()
            && engine.clear_all_pending_service_switch_queues().is_err()
        {
            self.inner.state.report_storage_error();
        }
    }

    fn cancel_active_sessions_and_receipts(&self) {
        let mut busy = self.busy_session_ids();
        if busy.is_empty()
            && let Some(active) = self.active_session_id()
        {
            busy.push(active);
        }
        for session_id in busy {
            let _ = self.cancel_task(TaskTarget::Session(session_id));
        }
        for (receipt, state) in self.visible_acceptances() {
            if matches!(
                state,
                ReceiptState::Queued
                    | ReceiptState::Running
                    | ReceiptState::Retrying
            ) {
                let _ = self.cancel_task(TaskTarget::Receipt(receipt.id));
            }
        }
    }

    /// Publishes `next_key` into `active_route` while caller holds
    /// `state.dispatch`.
    ///
    /// Returns `true` when switching away from a verified route bumped
    /// `service_epoch` and requires `clear_session_runtime_state_locked()`
    /// before releasing `state.dispatch` plus post-unlock cancellation.
    fn publish_active_route_locked(
        &self,
        next_key: Option<String>,
        bump_on_switch: bool,
    ) -> bool {
        let prev_state = lock(&self.inner.state.active_route).clone();
        let prev_key = match &prev_state {
            ActiveServiceRoute::Unconfigured => None,
            ActiveServiceRoute::Configured { canonical_key, .. } => {
                canonical_key.clone()
            }
        };
        let switched = prev_key.is_some() && prev_key != next_key;
        let changed = prev_key != next_key
            || matches!(prev_state, ActiveServiceRoute::Unconfigured);
        if changed && !(bump_on_switch && switched) {
            // Invalidate pre-existing confirmations and new-session exemptions
            // BEFORE publishing the new key so concurrent readers outside
            // `dispatch` never observe a fail-open window.
            lock(&self.inner.state.confirmed_session_routes).clear();
            lock(&self.inner.state.direct_user_provenance).clear_all();
            let mut live = lock(&self.inner.state.live);
            for session in live.values_mut() {
                session.created_in_service_epoch = None;
            }
        }
        {
            let mut active = lock(&self.inner.state.active_route);
            let service_epoch = if changed && bump_on_switch && switched {
                self.inner.bump_service_epoch()
            } else {
                self.inner.service_epoch()
            };
            if changed {
                let _ = self.inner.bump_route_revision();
            }
            *active = ActiveServiceRoute::Configured {
                canonical_key: next_key,
                service_epoch,
            };
        }
        if changed {
            self.inner.state.isolated_qa.cancel_all();
        }
        changed && bump_on_switch && switched
    }

    /// Infallibly commits an optional route transition together with `config`
    /// (and optional `EngineConfig`) while caller holds `state.dispatch`.
    fn commit_route_and_config_locked(
        &self,
        config: LlmConfig,
        engine_update: Option<(Arc<Engine>, EngineConfig)>,
        route_update: RouteKeyUpdate,
    ) -> bool {
        self.inner.state.revoke_work_reads();
        let switched = match route_update {
            RouteKeyUpdate::KeepCurrent => false,
            RouteKeyUpdate::Set(next_key) => {
                self.publish_active_route_locked(next_key, true)
            }
        };
        if let Some((engine, next_engine_cfg)) = engine_update {
            engine.set_config(next_engine_cfg);
        }
        *lock(&self.inner.config) = config;
        if switched {
            self.clear_session_runtime_state_locked();
        }
        switched
    }

    /// Three-phase atomic config + optional route install:
    /// 1. Pure preparation outside locks (no state mutation).
    /// 2. Validation + atomic consistent publish of BOTH route and config
    ///    inside the single `state.dispatch` boundary (any failure returns
    ///    early leaving old config, old route, epoch, and runtime state intact).
    /// 3. Post-publish cancellations, prewarm, and background drain/schedulers
    ///    strictly after releasing `state.dispatch`.
    pub(super) fn apply_config_and_route(
        &self,
        config: LlmConfig,
        route_update: RouteConfigUpdate,
    ) -> Result<(), &'static str> {
        let runnable = config.can_run_turns();
        let next_route_key = match route_update {
            RouteConfigUpdate::KeepCurrent => RouteKeyUpdate::KeepCurrent,
            RouteConfigUpdate::Set(opt) => RouteKeyUpdate::Set(
                opt.as_ref()
                    .and_then(|desc| desc.canonical_route_key().ok()),
            ),
        };

        let (schedule_background, cancel_in_flight) = {
            let _dispatch = lock(&self.inner.state.dispatch);

            let initializing = lock(&self.inner.state.initializing);
            if *lock(&self.inner.state.load_failed) {
                return Err("notice.session_storage_failed");
            }
            if *initializing {
                let switched = self.commit_route_and_config_locked(
                    config,
                    None,
                    next_route_key,
                );
                drop(initializing);
                (false, switched)
            } else {
                drop(initializing);
                let Some(engine) = lock(&self.inner.engine).clone() else {
                    return Err("notice.agent_failed");
                };
                let cwd = ensure_tool_cwd(&self.inner.state.root);
                let next_engine_cfg =
                    engine_config(&config, &cwd, &self.inner.state.root);
                let switched = self.commit_route_and_config_locked(
                    config,
                    Some((engine, next_engine_cfg)),
                    next_route_key,
                );
                (runnable, switched)
            }
        };

        if cancel_in_flight {
            self.cancel_active_sessions_and_receipts();
        }
        self.prewarm_connection();
        if schedule_background {
            if self.inner.state.autonomous_drain.load(Ordering::Acquire) {
                self.inner.kick_autonomous_drain();
            }
            self.inner.schedule_pending_card_resolutions();
            self.inner.schedule_pending_router_followups();
        }
        Ok(())
    }

    /// Installs or clears the active host [`ServiceRouteDescriptor`], returning
    /// the resulting canonical route key (`None` when disconnected or
    /// unverified). Any change in canonical route key immediately invalidates
    /// prior session confirmations and pre-existing new-session exemptions,
    /// and switching away from a verified route advances `service_epoch`,
    /// clears durable pending follow-ups/card resolutions, and cancels
    /// in-flight work.
    pub fn set_service_route(
        &self,
        route: Option<ServiceRouteDescriptor>,
    ) -> Option<String> {
        let next_key = route
            .as_ref()
            .and_then(|desc| desc.canonical_route_key().ok());
        let cancel_in_flight = {
            let _dispatch = lock(&self.inner.state.dispatch);
            let switched =
                self.publish_active_route_locked(next_key.clone(), true);
            if switched {
                self.clear_session_runtime_state_locked();
            }
            switched
        };
        if cancel_in_flight {
            self.cancel_active_sessions_and_receipts();
        }
        next_key
    }

    /// Atomically validates and publishes both `config` and `route` inside one
    /// `state.dispatch` boundary before triggering any post-publish drain or
    /// resume schedulers. Any validation failure preserves the previous config
    /// and route intact.
    pub fn apply_config_with_route(
        &self,
        config: LlmConfig,
        route: Option<ServiceRouteDescriptor>,
    ) -> Result<(), &'static str> {
        self.apply_config_and_route(config, RouteConfigUpdate::Set(route))
    }

    /// Advances the runtime service epoch, invalidates the active route and
    /// all prior session confirmations, clears in-memory approvals/inboxes and
    /// durable pending follow-ups/card resolutions, cancels in-flight
    /// auto-titles, applies `disconnected`, and cancels all running sessions
    /// and non-terminal receipts.
    ///
    /// Local session history on disk is preserved intact.
    pub fn prepare_for_service_switch(&self, disconnected: LlmConfig) -> u64 {
        let next_epoch = {
            let _dispatch = lock(&self.inner.state.dispatch);
            let epoch = {
                let mut active = lock(&self.inner.state.active_route);
                let epoch = self.inner.bump_service_epoch();
                let _ = self.inner.bump_route_revision();
                *active = ActiveServiceRoute::Configured {
                    canonical_key: None,
                    service_epoch: epoch,
                };
                epoch
            };
            let engine = lock(&self.inner.engine).clone();
            if let Some(engine) = engine {
                let cwd = ensure_tool_cwd(&self.inner.state.root);
                engine.set_config(engine_config(
                    &disconnected,
                    &cwd,
                    &self.inner.state.root,
                ));
            }
            self.inner.state.revoke_work_reads();
            *lock(&self.inner.config) = disconnected;
            self.clear_session_runtime_state_locked();
            epoch
        };
        self.cancel_active_sessions_and_receipts();
        next_epoch
    }

    /// Evaluates the current outbound route status for `session_id`.
    #[must_use]
    pub fn session_route_status(&self, session_id: &str) -> SessionRouteStatus {
        self.inner.session_route_status(session_id)
    }

    /// Whether a brand-new draft session may currently send outbound requests.
    #[must_use]
    pub fn can_send_new_session_route(&self) -> bool {
        self.inner.can_send_new_session_route()
    }

    /// Persisted or projected `last_route_key` for `session_id` (resolved to
    /// its owning root session).
    #[must_use]
    pub fn session_last_route_key(&self, session_id: &str) -> Option<String> {
        self.inner.session_last_route_key(session_id)
    }

    /// Explicitly confirms continuing the session bound to `token` under the
    /// exact `(session_id, current_route_key, service_epoch)` snapshot shown to
    /// the user, re-verified under the same `state.dispatch` boundary used for
    /// route switching.
    ///
    /// Rejects stale or mismatched snapshots (session switch, `B -> C`,
    /// `B -> C -> B`, destination unverified, or session no longer requiring
    /// confirmation) without recording confirmation.
    ///
    /// Confirmation NEVER auto-revives prior automations, queued receipts,
    /// cleared approvals, or pending follow-ups.
    pub fn confirm_session_route(
        &self,
        token: &RouteConfirmationToken,
    ) -> Result<String, &'static str> {
        let _dispatch = lock(&self.inner.state.dispatch);
        let session_exists = lock(&self.inner.state.live)
            .contains_key(&token.session_id)
            || lock(&self.inner.engine)
                .clone()
                .is_some_and(|eng| eng.session(&token.session_id).is_some());
        if !session_exists {
            return Err("notice.agent_failed");
        }
        match self.inner.session_route_status(&token.session_id) {
            SessionRouteStatus::ConfirmationRequired {
                confirmation: live,
                ..
            } => {
                if live.session_id != token.session_id
                    || live.service_epoch != token.service_epoch
                    || !route_keys_match(
                        Some(&live.current_route_key),
                        Some(&token.current_route_key),
                    )
                {
                    return Err("notice.route_confirmation_required");
                }
                let root_id = self.inner.root_session_id_for(&token.session_id);
                lock(&self.inner.state.confirmed_session_routes).insert(
                    root_id.clone(),
                    ConfirmedSessionRoute {
                        route_key: live.current_route_key.clone(),
                        service_epoch: live.service_epoch,
                    },
                );
                self.retry_interrupted_messages(root_id);
                Ok(live.current_route_key)
            }
            SessionRouteStatus::Unconfigured
            | SessionRouteStatus::DestinationUnverified => {
                Err("notice.route_identity_unverified")
            }
            SessionRouteStatus::Matched { .. }
            | SessionRouteStatus::NewSession { .. }
            | SessionRouteStatus::Confirmed { .. } => {
                Err("notice.route_confirmation_required")
            }
        }
    }

    /// Simulates a persistent storage load failure in cross-crate integration
    /// tests so host/UI config-install failure handling can be verified cleanly.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_load_failed_for_test(&self, failed: bool) {
        *lock(&self.inner.state.load_failed) = failed;
    }
}
