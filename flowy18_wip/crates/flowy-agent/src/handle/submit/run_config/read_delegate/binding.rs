//! Bind to the live, first attempt of a single, non-plan project dispatch.
//! Never infer authority from a brief, tool argument, or the Work's directory.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak, atomic::Ordering};

use flowy_agent_core::{
    AcceptanceQueue, AcceptedMessage, CancelToken, ContextReference, Engine,
    MessageSource, ReceiptState, SessionOrigin, SessionRecord, SessionRole,
    SubmissionAttribution, ToolRunContext, WorkerProvenance,
};

use super::{RunConfigBuildInput, material::Material};
use crate::handle::{
    AgentRuntime, HostState, host_state::WorkReadDelegation, lock, now_ms,
    route_gate::ActiveServiceRoute, router::space_state,
    work_events::is_visible_user_prompt,
};

impl HostState {
    // Renewal uncertainty permanently retires only this attempt's child
    // permission. The parent's existing heartbeat policy remains in force.
    pub(in crate::handle) fn observe_work_read_renewal(
        lease: Option<&CancelToken>,
        renewal: &std::io::Result<bool>,
    ) {
        if !matches!(renewal, Ok(true))
            && let Some(lease) = lease
        {
            lease.cancel();
        }
    }

    pub(in crate::handle) fn work_read_lease(
        &self,
        attempt: &str,
    ) -> Option<Arc<CancelToken>> {
        let opt_in = lock(&self.read_delegation).clone()?;
        let leases = lock(&opt_in.leases);
        leases.get(attempt)?.upgrade()
    }
}

pub(super) struct Authority {
    host: Weak<AgentRuntime>,
    engine: Weak<Engine>,
    session_id: String,
    router: String,
    submission_id: String,
    origin: String,
    attribution: SubmissionAttribution,
    cwd: PathBuf,
    project: SessionOrigin,
    selected: Vec<PathBuf>,
    version: u32,
    permission: u64,
    pub(super) grant: Arc<WorkReadDelegation>,
    pub(super) lease: Arc<CancelToken>,
}

fn references(items: &[ContextReference]) -> Vec<&Path> {
    items
        .iter()
        .filter_map(|item| match item {
            ContextReference::WorkspaceFile {
                path,
                is_dir: false,
                ..
            } => Some(path.as_path()),
            _ => None,
        })
        .collect()
}

fn ordinary(worker: &SessionRecord) -> bool {
    worker.role == SessionRole::Worker
        && worker.worker_provenance == WorkerProvenance::Interactive
        && !worker.archived
        && !worker.xlsx_preflight
        && worker.scoped_target_lock.is_none()
        && worker.dependency.is_none()
        && worker.pending_cards.is_empty()
        && matches!(&worker.origin, SessionOrigin::Project { project_id: Some(id) } if !id.trim().is_empty())
}

fn admits_route(host: &AgentRuntime, input: &RunConfigBuildInput<'_>) -> bool {
    let config = input.config;
    let Ok(url) = url::Url::parse(&config.base_url) else {
        return false;
    };
    let local = url
        .host_str()
        .and_then(|s| {
            s.trim_matches(['[', ']']).parse::<std::net::IpAddr>().ok()
        })
        .is_some_and(|ip| ip.is_loopback());
    let known = match &*lock(&host.state.active_route) {
        ActiveServiceRoute::Unconfigured => local,
        ActiveServiceRoute::Configured {
            canonical_key,
            service_epoch,
        } => canonical_key.is_some() && *service_epoch == host.service_epoch(),
    };
    known
        && (url.scheme() == "https" || (local && url.scheme() == "http"))
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && config
            .api_key
            .as_deref()
            .is_some_and(|key| !key.trim().is_empty())
        && !config.provider.trim().is_empty()
        && !config.model.trim().is_empty()
        && config.context_window >= 8192
        && config.max_tokens > 0
}

/// A plan or unrecognized dispatch format must never fall through as ordinary.
fn single(item: &AcceptedMessage) -> bool {
    // Only the ordinary acceptance journal's receipt namespace can enter.
    item.id.starts_with("accepted-")
        && item
            .dispatch_fingerprint
            .as_deref()
            .and_then(|s| s.strip_prefix("dispatch-v2:single:"))
            .and_then(|stamp| stamp.split_once(':'))
            .is_some_and(|(key, payload)| {
                let valid = |part: &str| {
                    part.len() == 64
                        && part.bytes().all(|c| c.is_ascii_hexdigit())
                };
                valid(key) && valid(payload)
            })
}

impl Authority {
    pub(super) fn bind(
        host: &Arc<AgentRuntime>,
        input: &RunConfigBuildInput<'_>,
    ) -> Option<(Self, Vec<Arc<Material>>)> {
        let grant = lock(&host.state.read_delegation).clone()?;
        let worker = input.core_session;
        let claim = input.pending_claim.as_ref()?;
        let root = worker.root_session_id.as_deref()?;
        let attribution = &claim.attribution;
        let origin = attribution.origin_message_id.as_deref()?;
        let submission = format!("submission-{:032x}", input.submission?);
        if !ordinary(worker)
            || !admits_route(host, input)
            || input.is_internal_event_turn
            || input.is_router_announcement
            || input.skip_push_user_line
            || input.preserve_tool_approval
            || !matches!(input.prompt_source, MessageSource::User)
            || input.effective_dep_ctx.is_some()
            || claim.attempts != 1
            || claim.heartbeat_cancel.is_cancelled()
            || claim.session_id != input.id
            || claim.submission_id != submission
            || claim.attempt_id.is_empty()
            || claim.receipt_id.is_empty()
            || attribution.dispatch_identity.as_deref()?.is_empty()
            || attribution.router_session_id.as_deref()? != root
            || attribution.receipt_id.as_ref()? != &claim.receipt_id
            || attribution.attempt_id.as_ref()? != &claim.attempt_id
            || input.turn_attribution != attribution
            || input.turn_dispatch_receipt_id.as_ref()? != &claim.receipt_id
            || worker.workspace.as_ref()?.root != input.cwd
        {
            return None;
        }
        let selected =
            references(&input.effective_submission.as_ref()?.references);
        let context = host.state.router_turn_submission(root, origin)?;
        if selected.is_empty()
            || selected.len() > 8
            || selected != references(&context.context_references)
            || selected
                != references(&claim.structured_submission.as_ref()?.references)
        {
            return None;
        }
        let authority = Self {
            host: Arc::downgrade(host),
            engine: Arc::downgrade(input.engine),
            session_id: input.id.clone(),
            router: root.to_owned(),
            submission_id: submission,
            origin: origin.to_owned(),
            attribution: attribution.clone(),
            cwd: input.cwd.clone(),
            project: worker.origin.clone(),
            selected: selected.iter().map(|file| file.to_path_buf()).collect(),
            version: claim.expected_task_version?,
            permission: host.state.permission_epoch(root),
            grant,
            lease: Arc::new(claim.heartbeat_cancel.child_token()),
        };
        if !authority.current(host, input.engine, false) {
            return None;
        }
        let materials = selected
            .into_iter()
            .map(|file| Material::bind(&input.cwd, file).map(Arc::new))
            .collect::<Option<Vec<_>>>()?;
        {
            let mut leases = lock(&authority.grant.leases);
            leases.retain(|_, token| token.strong_count() != 0);
            leases.insert(
                claim.attempt_id.clone(),
                Arc::downgrade(&authority.lease),
            );
        }
        Some((authority, materials))
    }

    pub(super) fn matches(&self, ctx: &ToolRunContext) -> bool {
        ctx.agent_id.as_ref() == Some(&self.session_id)
            && ctx.project_session_id.as_ref() == Some(&self.router)
            && ctx.submission_id.as_ref() == Some(&self.submission_id)
            && ctx.session_origin == self.project
            && ctx.cwd.as_deref().map(Path::new) == Some(self.cwd.as_path())
            && !ctx.signal.is_cancelled()
    }

    pub(super) fn valid(&self) -> bool {
        if let (Some(host), Some(engine)) =
            (self.host.upgrade(), self.engine.upgrade())
            && self.current(&host, &engine, true)
        {
            return true;
        }
        self.lease.cancel();
        false
    }

    fn current(
        &self,
        host: &AgentRuntime,
        engine: &Engine,
        running: bool,
    ) -> bool {
        let state = &host.state;
        if self.lease.is_cancelled()
            || self.grant.permits.is_closed()
            || state.shutdown_requested.load(Ordering::Acquire)
            || host.service_epoch() != self.grant.service_epoch
            || host.route_revision() != self.grant.route_revision
            || state.permission_epoch(&self.router) != self.permission
            || !host.is_session_route_allowed(&self.session_id)
            || state
                .router_turn_submission(&self.router, &self.origin)
                .is_none_or(|ctx| {
                    !references(&ctx.context_references)
                        .into_iter()
                        .eq(self.selected.iter().map(PathBuf::as_path))
                })
        {
            return false;
        }
        let (Some(router), Some(worker)) = (
            engine.session(&self.router),
            engine.session(&self.session_id),
        ) else {
            return false;
        };
        if !ordinary(&worker)
            || worker.root_session_id.as_ref() != Some(&self.router)
            || worker.origin != self.project
            || worker
                .workspace
                .as_ref()
                .is_none_or(|ws| ws.root != self.cwd)
            || !self.current_origin(state, &router)
        {
            return false;
        }
        let Some(receipt) = self.attribution.receipt_id.as_ref() else {
            return false;
        };
        if running
            && (!engine.is_active(&self.session_id)
                || engine.is_cancelling(&self.session_id)
                || worker.current_task_version() != self.version
                || worker.submission_revisions.get(&self.submission_id)
                    != Some(&self.version)
                || worker.submission_attributions.get(&self.submission_id)
                    != Some(&self.attribution)
                || lock(&state.active_turn_service_epochs)
                    .get(&self.session_id)
                    != Some(&self.grant.service_epoch)
                || !lock(&state.active_claims).get(receipt).is_some_and(|c| {
                    c.attribution == self.attribution
                        && c.session_id == self.session_id
                        && c.submission_id == self.submission_id
                        && !c.heartbeat_cancel.is_cancelled()
                }))
        {
            return false;
        }
        let Ok(items) = AcceptanceQueue::new(state.root.clone()).all() else {
            return false;
        };
        let now = now_ms();
        if items.iter().any(|r| {
            r.id != *receipt
                && (r.target_session_id.as_ref() == Some(&self.session_id)
                    || r.target_session_id.as_ref() == Some(&self.router))
                && matches!(
                    r.state_at(now),
                    ReceiptState::Queued
                        | ReceiptState::Running
                        | ReceiptState::Retrying
                )
        }) {
            return false;
        }
        items.iter().find(|r| &r.id == receipt).is_some_and(|r| {
            single(r)
                // A diagnostic reply (including unavailable) is a successful
                // tool exchange, never proof of the parent's delivery goal.
                && !crate::handle::router::receipt_has_tool_goal(&worker, r, super::TOOL_NAME)
                && r.strict_target
                && r.attempts == 1
                && r.dependency.is_none()
                && r.state_at(now) == ReceiptState::Running
                && !r.needs_verification
                && r.pending_effects.is_empty()
                && r.lease.as_ref().map(|l| &l.attempt_id)
                    == self.attribution.attempt_id.as_ref()
                && r.dispatch_identity == self.attribution.dispatch_identity
                && r.expected_task_version == Some(self.version)
                && r.submission_id.as_ref() == Some(&self.submission_id)
                && r.target_session_id.as_ref() == Some(&self.session_id)
                && r.router_session_id.as_ref() == Some(&self.router)
                && r.origin_message_id.as_ref() == Some(&self.origin)
        })
    }

    fn current_origin(
        &self,
        state: &HostState,
        router: &SessionRecord,
    ) -> bool {
        if router.archived
            || router.role != SessionRole::Router
            || !router.pending_router_followups.is_empty()
            || router
                .messages
                .iter()
                .rev()
                .find(|m| is_visible_user_prompt(m))
                .is_none_or(|m| m.id != self.origin)
            || !matches!(
                space_state::resolve_outbound_fold_boundary(
                    &state.root,
                    &self.router
                ),
                Ok(None)
            )
        {
            return false;
        }
        let Some(scope) = space_state::lookup_turn_workspace_scope_with_record(
            &state.root,
            router,
            None,
            Some(&self.origin),
        ) else {
            return false;
        };
        scope.origin == self.project
            && scope
                .workspace
                .as_ref()
                .is_some_and(|ws| ws.root == self.cwd)
            && space_state::session_record_matches_scope(
                router,
                &space_state::outbound_scope_for_origin(
                    &self.project,
                    Some(&self.cwd),
                ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flowy_agent_core::ScopedFileEditLock;

    #[test]
    fn only_standalone_standard_receipts_can_be_used() {
        let root = tempfile::tempdir().unwrap();
        let mut item = AcceptanceQueue::new(root.path().to_path_buf())
            .accept_strict("worker", "ordinary", Some("req"), 1)
            .unwrap();
        assert!(!single(&item));
        let key = "a".repeat(64);
        for kind in ["step", "final", "unknown", "single"] {
            item.dispatch_fingerprint =
                Some(format!("dispatch-v2:{kind}:{key}:{key}"));
            assert_eq!(single(&item), kind == "single");
        }
        item.id = format!("assignment-{}", item.id);
        assert!(!single(&item));
    }

    #[test]
    fn only_interactive_unrestricted_project_workers_are_eligible() {
        let ordinary_worker = SessionRecord {
            role: SessionRole::Worker,
            origin: SessionOrigin::Project {
                project_id: Some("project".into()),
            },
            worker_provenance: WorkerProvenance::Interactive,
            ..SessionRecord::default()
        };
        assert!(ordinary(&ordinary_worker));
        for provenance in
            [WorkerProvenance::Automation, WorkerProvenance::Unknown]
        {
            assert!(!ordinary(&SessionRecord {
                worker_provenance: provenance,
                ..ordinary_worker.clone()
            }));
        }
        assert!(!ordinary(&SessionRecord {
            role: SessionRole::Router,
            ..ordinary_worker.clone()
        }));
        assert!(!ordinary(&SessionRecord {
            xlsx_preflight: true,
            ..ordinary_worker.clone()
        }));
        assert!(!ordinary(&SessionRecord {
            scoped_target_lock: Some(ScopedFileEditLock {
                rel_path: "a.txt".into(),
                expected_sha256: "a".repeat(64),
                workspace_root: "project".into(),
                project_id: Some("project".into()),
                card_id: None,
                origin_message_id: None,
            }),
            ..ordinary_worker
        }));
    }
}
