//! Host service route identity gate, monotonic runtime service epoch, and
//! service-switch cancellation / state invalidation for [`AgentHandle`].

use std::sync::atomic::Ordering;

use flowy_agent_core::{Engine, ReceiptState, types::CancelToken};

use crate::config::LlmConfig;
use crate::route_identity::{
    ServiceRouteDescriptor, SessionRouteStatus, route_keys_match,
};

use super::observer::persist_index;
use super::{AgentHandle, AgentRuntime, TaskTarget, lock};

/// Active host service destination state stored on [`super::HostState`].
#[derive(Clone, Debug, Default)]
pub(super) enum ActiveServiceRoute {
    /// No explicit host service route has been configured (headless unit-test default).
    #[default]
    Unconfigured,
    /// Host explicitly configured (or disconnected) the active service route.
    /// `canonical_key == None` means disconnected / unverified and blocks ALL outbound calls.
    Configured { canonical_key: Option<String> },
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
        self.state
            .service_epoch
            .fetch_add(1, Ordering::AcqRel)
            .wrapping_add(1)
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
        let current_key = match &*lock(&self.state.active_route) {
            ActiveServiceRoute::Unconfigured => {
                return SessionRouteStatus::Unconfigured;
            }
            ActiveServiceRoute::Configured { canonical_key, .. } => {
                match canonical_key.clone() {
                    Some(key) => key,
                    None => return SessionRouteStatus::DestinationUnverified,
                }
            }
        };

        let root_id = self.root_session_id_for(session_id);
        let current_epoch = self.service_epoch();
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
            current_route_key: current_key,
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

    fn clear_session_runtime_state_locked(&self) {
        lock(&self.inner.state.confirmed_session_routes).clear();
        self.inner.state.approvals.clear_all();
        lock(&self.inner.state.router_inboxes).clear();
        lock(&self.inner.state.router_turn_submissions).clear();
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

    fn set_service_route_inner(
        &self,
        route: Option<ServiceRouteDescriptor>,
        bump_on_switch: bool,
    ) -> Option<String> {
        let next_key = route
            .as_ref()
            .and_then(|desc| desc.canonical_route_key().ok());
        let switched_from_verified = {
            // Serialize route transitions against `submit_message_targeted` so
            // no in-flight submit can read the previous route/epoch and start
            // a turn after we finish enumerating busy sessions.
            let dispatch = lock(&self.inner.state.dispatch);
            let (key_changed, switched_from_verified) = {
                let mut active = lock(&self.inner.state.active_route);
                let prev_key = match &*active {
                    ActiveServiceRoute::Unconfigured => None,
                    ActiveServiceRoute::Configured {
                        canonical_key, ..
                    } => canonical_key.clone(),
                };
                let switched = prev_key.is_some() && prev_key != next_key;
                let changed = prev_key != next_key
                    || matches!(&*active, ActiveServiceRoute::Unconfigured);
                *active = ActiveServiceRoute::Configured {
                    canonical_key: next_key.clone(),
                };
                drop(active);
                (changed, switched)
            };
            if key_changed {
                if bump_on_switch && switched_from_verified {
                    let _ = self.inner.bump_service_epoch();
                    self.clear_session_runtime_state_locked();
                } else {
                    lock(&self.inner.state.confirmed_session_routes).clear();
                    let mut live = lock(&self.inner.state.live);
                    for session in live.values_mut() {
                        session.created_in_service_epoch = None;
                    }
                }
            }
            drop(dispatch);
            bump_on_switch && switched_from_verified
        };
        if switched_from_verified {
            self.cancel_active_sessions_and_receipts();
        }
        next_key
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
        self.set_service_route_inner(route, true)
    }

    /// Atomically updates the host service route identity BEFORE applying
    /// `config`, so any post-config drain/resume schedulers evaluate against
    /// the new route and never auto-dispatch unconfirmed sessions.
    pub fn apply_config_with_route(
        &self,
        config: LlmConfig,
        route: Option<ServiceRouteDescriptor>,
    ) -> Result<(), &'static str> {
        let _ = self.set_service_route(route);
        self.apply_config(config)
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
            let dispatch = lock(&self.inner.state.dispatch);
            let epoch = self.inner.bump_service_epoch();
            *lock(&self.inner.state.active_route) =
                ActiveServiceRoute::Configured {
                    canonical_key: None,
                };
            self.clear_session_runtime_state_locked();
            let _ = self.apply_config(disconnected);
            drop(dispatch);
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

    /// Explicitly confirms continuing `session_id` on the currently active
    /// verified destination for the current service epoch.
    ///
    /// Confirmation NEVER auto-revives prior automations, queued receipts,
    /// cleared approvals, or pending follow-ups.
    pub fn confirm_session_route(
        &self,
        session_id: &str,
    ) -> Result<String, &'static str> {
        let current_key = match &*lock(&self.inner.state.active_route) {
            ActiveServiceRoute::Unconfigured => {
                return Err("notice.route_identity_unverified");
            }
            ActiveServiceRoute::Configured { canonical_key, .. } => {
                canonical_key
                    .clone()
                    .ok_or("notice.route_identity_unverified")?
            }
        };
        let root_id = self.inner.root_session_id_for(session_id);
        let service_epoch = self.inner.service_epoch();
        lock(&self.inner.state.confirmed_session_routes).insert(
            root_id,
            ConfirmedSessionRoute {
                route_key: current_key.clone(),
                service_epoch,
            },
        );
        Ok(current_key)
    }
}
