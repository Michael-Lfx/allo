//! Fail-closed scope verification for direct Worker card-resume execution.
//!
//! Canonical `Home` and `Project` Workers always resolve their scope through
//! [`super::worker_scope`]. Historical `SessionOrigin::Unknown` Workers are
//! never globally exempted: they are admitted ONLY when a real persisted
//! interactive card resolution is staged on the Worker and every persisted
//! ownership, account/route, directory, origin/receipt, scope, and version
//! invariant agrees with disk and live state.

use std::path::{Path, PathBuf};

use flowy_agent_core::types::{MessageSource, Role};
use flowy_agent_core::{
    AcceptanceQueue, CorrectionStatus, Engine, PendingCard,
    PendingCardResolution, ScopedFileEditLock, SessionOrigin, SessionRecord,
    SessionRole, SubmissionAttribution, TurnScope,
};
use flowy_agent_store::{IntakeKind, ReceiptId, RouterTaskScope, SessionId};

use crate::delivery::hash_bytes;
use crate::handle::guards::{normalize_cwd_key, session_working_directory};
use crate::handle::router::space_state::{
    active_router_exists_on_disk, canonical_context_scope_key,
    lookup_turn_workspace_scope, recover_card_resume_turn_scope,
};
use crate::handle::sessions::validate_bound_workspace_dir;
use crate::handle::target_scope::{
    rel_paths_equal, revalidate_target_lock, workspace_roots_equal,
};
use crate::handle::work::LEGACY_CARD_RESUME_SCOPE_PREFIX;
use crate::handle::{AgentRuntime, lock};
use crate::route_identity::{
    SessionRouteStatus, is_valid_canonical_route_key, route_keys_match,
};
use crate::verify::BriefContract;

const CHANGED: &str = "notice.target_changed_reselect";
const STORAGE_FAILED: &str = "notice.session_storage_failed";
const ROUTE_CONFIRM_REQUIRED: &str = "notice.route_confirmation_required";

pub(super) struct DirectWorkerScopeInput<'a> {
    pub(super) engine: &'a Engine,
    pub(super) worker: &'a SessionRecord,
    pub(super) cwd: &'a Path,
    pub(super) cwd_key: &'a str,
    pub(super) prompt_source: &'a MessageSource,
    pub(super) turn_dispatch_receipt_id: Option<&'a str>,
    pub(super) turn_attribution: &'a SubmissionAttribution,
    pub(super) pre_resolved_contract: Option<&'a BriefContract>,
}

struct LiveSnapshot {
    worker_bound_workspace: Option<PathBuf>,
    worker_session_workspace: Option<PathBuf>,
    worker_route_key: Option<String>,
    parent_bound_workspace: Option<PathBuf>,
    parent_route_key: Option<String>,
}

struct VerifiedWorkspace<'a> {
    worker_ws: Option<PathBuf>,
    parent_ws: Option<PathBuf>,
    target_lock: Option<&'a ScopedFileEditLock>,
}

pub(super) fn resolve_direct_worker_scope(
    runtime: &AgentRuntime,
    input: DirectWorkerScopeInput<'_>,
) -> Result<RouterTaskScope, &'static str> {
    if input.worker.origin != SessionOrigin::Unknown {
        return super::worker_scope(input.worker);
    }
    let (root_id, card_id, staged) = verify_staged_card_resume(&input)?;
    let (parent, live) = verify_parent_and_live(runtime, &input, root_id)?;
    verify_route(runtime, input.worker, &parent, &live)?;
    let ws = verify_workspace_and_target_lock(
        &runtime.state.root,
        &input,
        &parent,
        &live,
        staged,
    )?;
    let origin_id =
        resolve_origin_id(&input, &parent, staged, ws.target_lock, card_id)?;
    let (receipt_expected_ver, receipt_intake_scope) = verify_dispatch_receipt(
        runtime,
        &input,
        &parent,
        origin_id.as_deref(),
    )?;
    verify_task_version_and_contract(
        runtime,
        &input,
        staged,
        receipt_expected_ver,
    )?;
    let scope_key = derive_persisted_scope_key(
        &runtime.state.root,
        &input,
        &parent,
        &ws,
        origin_id.as_deref(),
    )?;
    if receipt_intake_scope
        .as_deref()
        .is_some_and(|key| key != scope_key.as_str())
    {
        return Err(CHANGED);
    }
    Ok(RouterTaskScope {
        root_session_id: parent.id,
        scope_key,
    })
}

fn verify_staged_card_resume<'a>(
    input: &DirectWorkerScopeInput<'a>,
) -> Result<(&'a str, &'a str, &'a PendingCardResolution), &'static str> {
    let worker = input.worker;
    if worker.role != SessionRole::Worker || worker.archived {
        return Err(CHANGED);
    }
    let root_id = non_empty(worker.root_session_id.as_deref())
        .filter(|id| *id != worker.id)
        .ok_or(CHANGED)?;
    if !opt_compatible(
        Some(root_id),
        input.turn_attribution.router_session_id.as_deref(),
    ) {
        return Err(CHANGED);
    }
    let card_id = non_empty(
        input
            .turn_attribution
            .dispatch_identity
            .as_deref()
            .and_then(|identity| identity.strip_prefix("resume:")),
    )
    .ok_or(CHANGED)?;
    if !worker.consumed_card_resolutions.contains(card_id)
        || worker
            .pending_cards
            .iter()
            .any(|card| card.card_id() == card_id)
    {
        return Err(CHANGED);
    }
    let staged = worker
        .pending_card_resolutions
        .iter()
        .rev()
        .chain(worker.pending_card_resolution.iter())
        .find(|entry| entry.card.card_id() == card_id)
        .ok_or(CHANGED)?;
    match &staged.card {
        PendingCard::Disambiguation {
            options,
            allow_multi,
            dispatch_receipt_id,
            ..
        } if input.pre_resolved_contract.is_some()
            && !staged.selected_object_ids.is_empty()
            && (*allow_multi || staged.selected_object_ids.len() == 1)
            && staged.selected_object_ids.iter().all(|chosen| {
                options.iter().any(|opt| opt.object_id == *chosen)
            })
            && non_empty(dispatch_receipt_id.as_deref())
                == non_empty(input.turn_dispatch_receipt_id) => {}
        PendingCard::ToolApproval { .. } | PendingCard::ScopeConfirm { .. }
            if matches!(input.prompt_source, MessageSource::CardResume)
                && input.pre_resolved_contract.is_none() => {}
        _ => return Err(CHANGED),
    }
    Ok((root_id, card_id, staged))
}

fn verify_parent_and_live(
    runtime: &AgentRuntime,
    input: &DirectWorkerScopeInput<'_>,
    root_id: &str,
) -> Result<(SessionRecord, LiveSnapshot), &'static str> {
    let worker = input.worker;
    let parent = input.engine.session(root_id).ok_or(CHANGED)?;
    if parent.role != SessionRole::Router
        || parent.root_session_id.is_some()
        || parent.archived
        || !active_router_exists_on_disk(&runtime.state.root, root_id)
        || runtime.state.artifact_store.get().is_some_and(|store| {
            store.has_active_deletion_plan(root_id)
                || store.has_active_deletion_plan(&worker.id)
        })
    {
        return Err(CHANGED);
    }
    let snapshot = {
        let live = lock(&runtime.state.live);
        let (Some(live_worker), Some(live_parent)) =
            (live.get(&worker.id), live.get(root_id))
        else {
            drop(live);
            return Err(CHANGED);
        };
        if live_worker.role != SessionRole::Worker
            || live_worker.archived
            || live_worker.origin != worker.origin
            || live_worker.root_session_id.as_deref() != Some(root_id)
            || live_parent.role != SessionRole::Router
            || live_parent.archived
            || live_parent.origin != parent.origin
            || live_parent.root_session_id.is_some()
        {
            drop(live);
            return Err(CHANGED);
        }
        let snapshot = LiveSnapshot {
            worker_bound_workspace: live_worker.bound_workspace_root(),
            worker_session_workspace: live_worker
                .session_workspace
                .as_ref()
                .map(|ws| ws.root.clone()),
            worker_route_key: live_worker.last_route_key.clone(),
            parent_bound_workspace: live_parent.bound_workspace_root(),
            parent_route_key: live_parent.last_route_key.clone(),
        };
        drop(live);
        snapshot
    };
    Ok((parent, snapshot))
}

fn verify_route(
    runtime: &AgentRuntime,
    worker: &SessionRecord,
    parent: &SessionRecord,
    live: &LiveSnapshot,
) -> Result<(), &'static str> {
    let status = runtime.session_route_status(&worker.id);
    if let Some(notice) = status.rejection_notice() {
        return Err(notice);
    }
    let worker_key = consistent_route_key(
        worker.last_route_key.as_deref(),
        live.worker_route_key.as_deref(),
    )?;
    let parent_key = consistent_route_key(
        parent.last_route_key.as_deref(),
        live.parent_route_key.as_deref(),
    )?;
    if !opt_compatible(worker_key, parent_key) {
        return Err(ROUTE_CONFIRM_REQUIRED);
    }
    if let (
        Some(w_key),
        SessionRouteStatus::Matched { route_key }
        | SessionRouteStatus::NewSession { route_key },
    ) = (worker_key, &status)
        && !route_keys_match(Some(w_key), Some(route_key))
    {
        return Err(ROUTE_CONFIRM_REQUIRED);
    }
    Ok(())
}

fn consistent_route_key<'a>(
    persisted: Option<&'a str>,
    live: Option<&'a str>,
) -> Result<Option<&'a str>, &'static str> {
    let (persisted, live) = (non_empty(persisted), non_empty(live));
    if !opt_compatible(persisted, live) {
        return Err(ROUTE_CONFIRM_REQUIRED);
    }
    let resolved = persisted.or(live);
    if resolved.is_some_and(|key| !is_valid_canonical_route_key(key)) {
        return Err(ROUTE_CONFIRM_REQUIRED);
    }
    Ok(resolved)
}

fn verify_workspace_and_target_lock<'a>(
    store_root: &Path,
    input: &DirectWorkerScopeInput<'a>,
    parent: &SessionRecord,
    live: &LiveSnapshot,
    staged: &'a PendingCardResolution,
) -> Result<VerifiedWorkspace<'a>, &'static str> {
    let worker_ws = input
        .worker
        .workspace
        .as_ref()
        .map(|ws| validate_bound_workspace_dir(&ws.root))
        .transpose()?;
    let expected_cwd = worker_ws
        .clone()
        .unwrap_or_else(|| session_working_directory(store_root, None));
    if !workspace_roots_equal(&expected_cwd, input.cwd)
        || normalize_cwd_key(&expected_cwd) != input.cwd_key
        || [
            live.worker_bound_workspace.as_deref(),
            live.worker_session_workspace.as_deref(),
        ]
        .into_iter()
        .flatten()
        .any(|p| {
            worker_ws
                .as_deref()
                .is_none_or(|ws| !workspace_roots_equal(p, ws))
        })
    {
        return Err(CHANGED);
    }
    if let Some(live_parent_ws) = live.parent_bound_workspace.as_deref()
        && parent
            .workspace
            .as_ref()
            .is_none_or(|pw| !workspace_roots_equal(&pw.root, live_parent_ws))
    {
        return Err(CHANGED);
    }
    let parent_ws = match &parent.origin {
        SessionOrigin::Home => None,
        SessionOrigin::Project { .. } => {
            let ws = parent
                .workspace
                .as_ref()
                .ok_or("project.folder_unavailable")?;
            Some(validate_bound_workspace_dir(&ws.root)?)
        }
        SessionOrigin::Unknown => parent
            .workspace
            .as_ref()
            .map(|ws| validate_bound_workspace_dir(&ws.root))
            .transpose()?,
    };
    let target_lock = match (
        input.worker.scoped_target_lock.as_ref(),
        staged.scoped_target_lock.as_ref(),
    ) {
        (Some(a), Some(b))
            if workspace_roots_equal(&a.workspace_root, &b.workspace_root)
                && rel_paths_equal(&a.rel_path, &b.rel_path)
                && a.expected_sha256
                    .eq_ignore_ascii_case(&b.expected_sha256)
                && non_empty(a.project_id.as_deref())
                    == non_empty(b.project_id.as_deref())
                && opt_compatible(
                    a.origin_message_id.as_deref(),
                    b.origin_message_id.as_deref(),
                ) =>
        {
            Some(a)
        }
        (Some(_), Some(_)) => return Err(CHANGED),
        (a, b) => a.or(b),
    };
    if let Some(tl) = target_lock {
        revalidate_target_lock(tl)?;
        if worker_ws
            .as_deref()
            .is_none_or(|ws| !workspace_roots_equal(ws, &tl.workspace_root))
        {
            return Err(CHANGED);
        }
    }
    Ok(VerifiedWorkspace {
        worker_ws,
        parent_ws,
        target_lock,
    })
}

fn resolve_origin_id(
    input: &DirectWorkerScopeInput<'_>,
    parent: &SessionRecord,
    staged: &PendingCardResolution,
    target_lock: Option<&ScopedFileEditLock>,
    card_id: &str,
) -> Result<Option<String>, &'static str> {
    let mut resolved: Option<&str> = None;
    for candidate in [
        staged.origin_message_id.as_deref(),
        input.turn_attribution.origin_message_id.as_deref(),
        input.worker.card_origins.get(card_id).map(String::as_str),
        parent.card_origins.get(card_id).map(String::as_str),
        target_lock.and_then(|tl| tl.origin_message_id.as_deref()),
    ] {
        let Some(clean) = non_empty(candidate) else {
            continue;
        };
        if resolved.is_some_and(|existing| existing != clean) {
            return Err(CHANGED);
        }
        resolved = Some(clean);
    }
    if let Some(oid) = resolved
        && parent
            .messages
            .iter()
            .find(|msg| msg.id == oid)
            .is_some_and(|msg| msg.role != Role::User)
    {
        return Err(CHANGED);
    }
    Ok(resolved.map(str::to_owned))
}

fn verify_dispatch_receipt(
    runtime: &AgentRuntime,
    input: &DirectWorkerScopeInput<'_>,
    parent: &SessionRecord,
    origin_id: Option<&str>,
) -> Result<(Option<u32>, Option<String>), &'static str> {
    let worker = input.worker;
    let Some(rid) = non_empty(input.turn_dispatch_receipt_id) else {
        return Ok((None, None));
    };
    let receipt = AcceptanceQueue::new(runtime.state.root.clone())
        .get(rid)
        .map_err(|_| STORAGE_FAILED)?
        .ok_or(CHANGED)?;
    let receipt_worker = receipt
        .target_session_id
        .as_deref()
        .or(receipt.session_hint.as_deref());
    if receipt.dead
        || receipt.cancelled
        || receipt.quarantined
        || receipt.needs_verification
        || receipt_worker != Some(worker.id.as_str())
        || receipt.router_session_id.as_deref() != Some(parent.id.as_str())
        || !opt_compatible(origin_id, receipt.origin_message_id.as_deref())
    {
        return Err(CHANGED);
    }
    if let Some(attr) = worker.receipt_attributions.get(rid)
        && (!opt_compatible(
            Some(parent.id.as_str()),
            attr.router_session_id.as_deref(),
        ) || !opt_compatible(origin_id, attr.origin_message_id.as_deref()))
    {
        return Err(CHANGED);
    }
    if let Some(rec) = parent
        .dispatch_requests
        .values()
        .find(|entry| entry.receipt_id == rid)
        && (rec.worker_id != worker.id
            || !opt_compatible(origin_id, rec.origin_message_id.as_deref()))
    {
        return Err(CHANGED);
    }
    let Some(store) = runtime
        .state
        .work_pool
        .existing_runtime_store()
        .map_err(|_| STORAGE_FAILED)?
    else {
        return Ok((receipt.expected_task_version, None));
    };
    let parsed_id = ReceiptId::new(rid).map_err(|_| CHANGED)?;
    let Some(row) = store.get_intake(&parsed_id).map_err(|_| STORAGE_FAILED)?
    else {
        return Ok((receipt.expected_task_version, None));
    };
    if row.kind != IntakeKind::Work
        || row.root_session_id != parent.id
        || row.session_id.as_ref().map(SessionId::as_str)
            != Some(worker.id.as_str())
        || row.is_legacy_work_scope()
        || row.scope_key.trim().is_empty()
        || row.scope_key == "user_input"
    {
        return Err(CHANGED);
    }
    let ctrl = store
        .get_session_control_state(&row.root_session_id, &row.scope_key)
        .map_err(|_| STORAGE_FAILED)?;
    if row.stop_epoch < ctrl.stop_epoch || row.auth_epoch < ctrl.auth_epoch {
        return Err(CHANGED);
    }
    Ok((receipt.expected_task_version, Some(row.scope_key)))
}

fn verify_task_version_and_contract(
    runtime: &AgentRuntime,
    input: &DirectWorkerScopeInput<'_>,
    staged: &PendingCardResolution,
    receipt_expected_version: Option<u32>,
) -> Result<(), &'static str> {
    let worker = input.worker;
    let cur_ver = worker.current_task_version();
    let live_ver = lock(&runtime.state.worker_task_versions)
        .get(&worker.id)
        .copied();
    if live_ver.is_some_and(|v| v > cur_ver) {
        return Err(CHANGED);
    }
    let clean_receipt_id = non_empty(input.turn_dispatch_receipt_id);
    if worker.revision_ledger.iter().any(|entry| {
        !entry.cancelled_by_user
            && (entry.status == CorrectionStatus::Registered
                || entry.target_version > cur_ver
                || (entry.status == CorrectionStatus::ReceiptEnqueued
                    && non_empty(entry.receipt_id.as_deref())
                        != clean_receipt_id))
    }) {
        return Err(CHANGED);
    }
    verify_contract_version(
        worker,
        staged,
        input.pre_resolved_contract,
        cur_ver,
        receipt_expected_version,
    )
}

const fn verify_contract_version(
    worker: &SessionRecord,
    staged: &PendingCardResolution,
    pre_resolved_contract: Option<&BriefContract>,
    cur_ver: u32,
    receipt_expected_version: Option<u32>,
) -> Result<(), &'static str> {
    let Some(resolved) = pre_resolved_contract else {
        if let (Some(active_v), Some(wc)) =
            (worker.active_task_version, worker.work_contract.as_ref())
            && active_v > wc.revision
        {
            return Err(CHANGED);
        }
        if let Some(exp) = receipt_expected_version
            && ((cur_ver > 0 && exp != cur_ver)
                || matches!(worker.active_task_version, Some(v) if exp != v))
        {
            return Err(CHANGED);
        }
        return Ok(());
    };
    let expected_rev = if resolved.revision == 0 {
        1
    } else {
        resolved.revision
    };
    let Some(active) = worker.work_contract.as_ref() else {
        return Err(CHANGED);
    };
    if active.revision != expected_rev
        || cur_ver > expected_rev
        || matches!(worker.active_task_version, Some(v) if v > expected_rev)
        || matches!(receipt_expected_version, Some(exp) if exp > expected_rev)
    {
        return Err(CHANGED);
    }
    if let Some(prev) = staged.previous_contract.as_ref()
        && (prev.revision.saturating_add(1) != expected_rev
            || matches!(receipt_expected_version, Some(exp) if exp < prev.revision))
    {
        return Err(CHANGED);
    }
    Ok(())
}

fn derive_persisted_scope_key(
    store_root: &Path,
    input: &DirectWorkerScopeInput<'_>,
    parent: &SessionRecord,
    ws: &VerifiedWorkspace<'_>,
    origin_id: Option<&str>,
) -> Result<String, &'static str> {
    let (recovered_scope, origin_key) =
        resolve_origin_scope(store_root, parent, origin_id)?;

    let authoritative_project = match (&parent.origin, &recovered_scope) {
        (SessionOrigin::Project { .. }, _) => {
            let root = ws.parent_ws.as_deref().ok_or(CHANGED)?;
            let key = canonical_context_scope_key(&parent.origin, Some(root))
                .ok_or(CHANGED)?;
            if origin_key.as_deref().is_some_and(|k| k != key.as_str()) {
                return Err(CHANGED);
            }
            Some((root, key))
        }
        (_, Some(scope))
            if matches!(scope.origin, SessionOrigin::Project { .. }) =>
        {
            let root = scope.workspace.as_ref().ok_or(CHANGED)?.root.as_path();
            let key = origin_key.as_deref().ok_or(CHANGED)?.to_owned();
            Some((root, key))
        }
        _ => None,
    };
    if let Some((project_root, key)) = authoritative_project {
        if ws
            .worker_ws
            .as_deref()
            .is_none_or(|w| !workspace_roots_equal(w, project_root))
            || ws
                .parent_ws
                .as_deref()
                .is_some_and(|p| !workspace_roots_equal(p, project_root))
        {
            return Err(CHANGED);
        }
        if let Some(tl) = ws.target_lock
            && let Some(pid) = non_empty(tl.project_id.as_deref())
            && canonical_context_scope_key(
                &SessionOrigin::Project {
                    project_id: Some(pid.to_owned()),
                },
                Some(&tl.workspace_root),
            )
            .as_deref()
                != Some(key.as_str())
        {
            return Err(CHANGED);
        }
        return Ok(key);
    }

    // Hash-only `turn_context_scopes` without durable `TurnScope`: only
    // `"home"` is self-describing; opaque `project:v1:...` hashes lack
    // authoritative path/project evidence and fail closed.
    if origin_key.as_deref().is_some_and(|k| k != "home") {
        return Err(CHANGED);
    }
    if origin_key.as_deref() == Some("home")
        || parent.origin == SessionOrigin::Home
    {
        if ws.parent_ws.is_some() || ws.target_lock.is_some() {
            return Err(CHANGED);
        }
        if let Some(worker_ws) = ws.worker_ws.as_deref()
            && !workspace_roots_equal(
                worker_ws,
                &store_root
                    .join("sessions")
                    .join("workspaces")
                    .join(&input.worker.id),
            )
        {
            return Err(CHANGED);
        }
        return Ok("home".to_owned());
    }

    match (ws.parent_ws.as_deref(), ws.worker_ws.as_deref()) {
        (None, None) => {}
        (Some(p), Some(w)) if workspace_roots_equal(p, w) => {}
        _ => return Err(CHANGED),
    }
    let digest = hash_bytes(
        format!(
            "root:{}\0worker:{}\0cwd:{}",
            parent.id,
            input.worker.id,
            normalize_cwd_key(input.cwd)
        )
        .as_bytes(),
    );
    Ok(format!("{LEGACY_CARD_RESUME_SCOPE_PREFIX}{digest}"))
}

fn resolve_origin_scope(
    store_root: &Path,
    parent: &SessionRecord,
    origin_id: Option<&str>,
) -> Result<(Option<TurnScope>, Option<String>), &'static str> {
    let Some(oid) = origin_id else {
        return Ok((None, None));
    };
    let recorded_hash = parent
        .messages
        .iter()
        .find(|msg| msg.id == oid)
        .and_then(|msg| non_empty(msg.turn_id.as_deref()))
        .and_then(|tid| parent.turn_context_scopes.get(tid))
        .or_else(|| parent.turn_context_scopes.get(oid))
        .and_then(|raw| non_empty(Some(raw.as_str())));
    let has_scope = parent.submission_scopes.contains_key(oid)
        || lookup_turn_workspace_scope(store_root, &parent.id, None, Some(oid))
            .is_some();
    if !has_scope {
        return Ok((None, recorded_hash.map(str::to_owned)));
    }
    let scope = recover_card_resume_turn_scope(store_root, parent, Some(oid))
        .map_err(|_| CHANGED)?
        .ok_or(CHANGED)?;
    let key = canonical_context_scope_key(
        &scope.origin,
        scope.workspace.as_ref().map(|w| w.root.as_path()),
    )
    .ok_or(CHANGED)?;
    if recorded_hash.is_some_and(|ctx_key| ctx_key != key.as_str()) {
        return Err(CHANGED);
    }
    Ok((Some(scope), Some(key)))
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|entry| !entry.is_empty())
}

fn opt_compatible(a: Option<&str>, b: Option<&str>) -> bool {
    match (non_empty(a), non_empty(b)) {
        (Some(first), Some(second)) => first == second,
        _ => true,
    }
}
