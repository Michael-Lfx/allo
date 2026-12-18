//! Child Worker ownership checks, cross-root object isolation, target scoping, and idempotent dispatch lookup.

use std::collections::{BTreeMap, BTreeSet};

use flowy_agent_core::{
    AcceptanceQueue, DependencyMode, DispatchRecord, Engine, SessionRecord,
    SessionRole, SubmissionAttribution, WorkAccessMode, WorkDependencySpec,
};

use super::{ChildWorkState, DispatchWorkRequest, DispatchWorkResult};
use crate::handle::{
    AgentRuntime, ScopedFileEditLock, WorkspaceTargetCandidate,
};

/// Verify that `worker_id` exists, has [`SessionRole::Worker`], and belongs to
/// `router_id` (enforcing strict cross-root isolation).
pub(in crate::handle) fn verify_child_ownership(
    engine: &Engine,
    router_id: &str,
    worker_id: &str,
) -> Result<SessionRecord, &'static str> {
    let Some(worker) = engine.session(worker_id) else {
        return Err("WORK_NOT_FOUND");
    };
    if worker.role != SessionRole::Worker
        || worker.root_session_id.as_deref() != Some(router_id)
    {
        return Err("WORK_OWNERSHIP_DENIED");
    }
    Ok(worker)
}

/// Map every `object_id` in `object_ids` to its owning child Worker under
/// `router_id`, rejecting unknown or cross-root object IDs fail-closed.
fn resolve_owned_objects(
    engine: &Engine,
    router_id: &str,
    object_ids: &[String],
) -> Result<BTreeMap<String, String>, &'static str> {
    if object_ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let children = engine.child_sessions(router_id);
    let mut owners = BTreeMap::new();
    for oid in object_ids {
        let owner = children.iter().find_map(|child| {
            child
                .work_contract
                .as_ref()
                .and_then(|wc| wc.find_object(oid))
                .map(|_| child.id.clone())
        });
        let Some(worker_id) = owner else {
            return Err("OBJECT_OWNERSHIP_DENIED");
        };
        owners.insert(oid.clone(), worker_id);
    }
    Ok(owners)
}

/// Locate which `(session_id, effective_root_id)` owns `object_id` anywhere in
/// the engine so `ask_user_choice` can reject foreign-root object references.
pub(super) fn find_object_owner_globally(
    engine: &Engine,
    object_id: &str,
) -> Option<(String, String)> {
    engine.with_sessions(|records| {
        records.iter().find_map(|rec| {
            rec.work_contract
                .as_ref()
                .and_then(|wc| wc.find_object(object_id))
                .map(|_| {
                    (rec.id.clone(), rec.effective_root_session_id().to_owned())
                })
        })
    })
}

pub(super) fn validate_dependency_spec(
    engine: &Engine,
    router_id: &str,
    target_worker_id: Option<&str>,
    dep: &WorkDependencySpec,
) -> Result<(), &'static str> {
    if dep.depends_on_work_id.trim().is_empty() {
        return Err("INVALID_ARGS");
    }
    if dep.mode == DependencyMode::PinnedVersion
        && dep.pinned_version.is_none_or(|v| v == 0)
    {
        return Err("INVALID_ARGS");
    }
    if dep.mode == DependencyMode::CurrentValid && dep.pinned_version.is_some()
    {
        return Err("INVALID_ARGS");
    }
    verify_child_ownership(engine, router_id, &dep.depends_on_work_id)?;
    if let Some(worker_id) = target_worker_id {
        if worker_id == dep.depends_on_work_id {
            return Err("INVALID_ARGS");
        }
        let mut cur = dep.depends_on_work_id.clone();
        for _ in 0..32 {
            let Some(rec) = engine.session(&cur) else {
                break;
            };
            let Some(next_dep) = rec.dependency else {
                break;
            };
            if next_dep.depends_on_work_id == worker_id {
                return Err("INVALID_ARGS");
            }
            cur = next_dep.depends_on_work_id;
        }
    }
    Ok(())
}

pub(super) fn resolve_dispatch_target_scope(
    engine: &Engine,
    router_id: &str,
    parent: &SessionRecord,
    req: &DispatchWorkRequest,
    brief: &str,
    origin_message_id: Option<&str>,
) -> Result<(Option<String>, Option<ScopedFileEditLock>), &'static str> {
    // Resolve optional `target_object_ids`: supports both Worker contract objects
    // (`obj-...`) and confirmed workspace target candidates (`file:...`).
    let candidate_ids: Vec<String> = req
        .target_object_ids
        .iter()
        .filter(|oid| crate::handle::target_scope::is_candidate_id(oid))
        .cloned()
        .collect();
    let contract_object_ids: Vec<String> = req
        .target_object_ids
        .iter()
        .filter(|oid| !crate::handle::target_scope::is_candidate_id(oid))
        .cloned()
        .collect();
    if !candidate_ids.is_empty() && !contract_object_ids.is_empty() {
        return Err("MIXED_TARGET_OBJECTS");
    }
    let object_owners =
        resolve_owned_objects(engine, router_id, &contract_object_ids)?;
    let mut effective_target = req.target_work_id.clone();
    if req.automation_turn_scope.is_some() && !candidate_ids.is_empty() {
        return Err("INVALID_TARGET_CANDIDATE");
    }
    if !object_owners.is_empty() {
        let unique_workers: BTreeSet<&str> =
            object_owners.values().map(String::as_str).collect();
        if unique_workers.len() > 1 {
            return Err("MULTIPLE_TARGET_WORKERS");
        }
        if let Some(&owner_ref) = unique_workers.iter().next() {
            let owner = owner_ref.to_owned();
            if let Some(explicit) = effective_target.as_deref()
                && explicit != owner
            {
                return Err("TARGET_WORK_OBJECT_MISMATCH");
            }
            effective_target = Some(owner);
        }
    }

    let mut resolved_target_lock: Option<ScopedFileEditLock> = None;
    if !candidate_ids.is_empty() {
        if candidate_ids.len() > 1 {
            return Err("MULTIPLE_TARGET_OBJECTS");
        }
        let chosen_id = &candidate_ids[0];
        let cand = parent
            .target_candidates
            .get(chosen_id)
            .cloned()
            .ok_or("INVALID_TARGET_CANDIDATE")?;
        // A confirmed dispatch scope owns its target root. The Router record's
        // current window may already point at another project with an
        // identical path/content hash and must never supply this lock root.
        let bound_scope = req
            .explicit_dispatch_turn_scope
            .as_ref()
            .or(req.automation_turn_scope.as_ref());
        let ws_root = match bound_scope {
            Some(scope) => scope.workspace.as_ref().map(|w| w.root.clone()),
            None => parent.workspace.as_ref().map(|w| w.root.clone()),
        }
        .or_else(|| {
            engine
                .child_sessions(router_id)
                .into_iter()
                .find_map(|child| {
                    child
                        .target_candidates
                        .contains_key(chosen_id)
                        .then(|| {
                            child.workspace.as_ref().map(|w| w.root.clone())
                        })
                        .flatten()
                })
        })
        .ok_or("TARGET_CHANGED_RESELECT")?;
        let current =
            crate::handle::target_scope::verify_workspace_regular_file(
                &ws_root,
                &cand.rel_path,
                origin_message_id,
            )
            .map_err(|_| "TARGET_CHANGED_RESELECT")?;
        if !current.sha256.eq_ignore_ascii_case(&cand.sha256) {
            return Err("TARGET_CHANGED_RESELECT");
        }
        if expected_files_conflict_with_single_target(
            &ws_root,
            &cand.rel_path,
            &req.expected_files,
        ) {
            return Err("TARGET_LOCK_CONFLICTS_WITH_EXPECTED_FILES");
        }
        resolved_target_lock = Some(ScopedFileEditLock {
            rel_path: cand.rel_path,
            expected_sha256: cand.sha256,
            workspace_root: ws_root,
            card_id: None,
            origin_message_id: origin_message_id.map(str::to_owned),
        });
    } else if req.requested_mode != Some(WorkAccessMode::ReadOnly) {
        if let Some(automation_scope) = req.automation_turn_scope.as_ref() {
            // Background automation is independent from the Router's active
            // chat turn: never reuse its locks, candidates or directory scan.
            if effective_target.is_none()
                && let Some(ws_root) = automation_scope
                    .workspace
                    .as_ref()
                    .map(|ws| ws.root.as_path())
            {
                let bare_names =
                    crate::handle::target_scope::extract_bare_filenames(brief);
                let combined = crate::handle::target_scope::scan_workspace_candidates_for_names(
                    ws_root,
                    &bare_names,
                    None,
                );
                if crate::handle::target_scope::find_ambiguous_candidate_group(
                    &combined,
                    Some(brief),
                )
                .is_some()
                {
                    return Err("AMBIGUOUS_TARGET_REQUIRES_CHOICE");
                }
            }
        } else if let Some(existing_lock) = origin_message_id
            .and_then(|oid| parent.resolved_target_locks.get(oid))
        {
            crate::handle::target_scope::revalidate_target_lock(existing_lock)
                .map_err(|_| "TARGET_CHANGED_RESELECT")?;
            resolved_target_lock = Some(existing_lock.clone());
        } else if effective_target.is_none() {
            let origin_prompt = origin_message_id
                .and_then(|oid| parent.messages.iter().find(|m| m.id == oid))
                .map_or_default(flowy_agent_core::Message::text);
            let check_text = format!("{origin_prompt}\n{brief}");
            let bare_names =
                crate::handle::target_scope::extract_bare_filenames(
                    &check_text,
                );
            let mut combined: Vec<WorkspaceTargetCandidate> = if let Some(ws) =
                parent.workspace.as_ref()
            {
                crate::handle::target_scope::scan_workspace_candidates_for_names(
                    &ws.root,
                    &bare_names,
                    origin_message_id,
                )
            } else {
                Vec::new()
            };
            for cand in parent.target_candidates.values() {
                if (origin_message_id.is_none()
                    || cand.origin_message_id.as_deref() == origin_message_id)
                    && !combined.iter().any(|c| {
                        crate::handle::target_scope::rel_paths_equal(
                            &c.rel_path,
                            &cand.rel_path,
                        )
                    })
                {
                    combined.push(cand.clone());
                }
            }
            if let Some((_basename, group)) =
                crate::handle::target_scope::find_ambiguous_candidate_group(
                    &combined,
                    Some(&check_text),
                )
            {
                let _ = engine.record_target_candidates(router_id, group);
                return Err("AMBIGUOUS_TARGET_REQUIRES_CHOICE");
            }
        }
    }
    Ok((effective_target, resolved_target_lock))
}

fn expected_files_conflict_with_single_target(
    ws_root: &std::path::Path,
    cand_rel_path: &str,
    expected_files: &[String],
) -> bool {
    if expected_files.is_empty() {
        return false;
    }
    let locked_abs = ws_root.join(cand_rel_path);
    let locked_str = locked_abs.to_string_lossy();
    expected_files.iter().any(|entry| {
        let trimmed = entry.trim();
        if trimmed.is_empty() {
            return false;
        }
        let candidate_path = std::path::Path::new(trimmed);
        let expected_abs = if candidate_path.is_absolute() {
            candidate_path.to_path_buf()
        } else {
            ws_root.join(candidate_path)
        };
        let expected_str = expected_abs.to_string_lossy();
        !flowy_agent_store::wal_paths_match(&locked_str, &expected_str)
    })
}

impl AgentRuntime {
    /// Check whether an explicit `request_id` or durable `dispatch_identity`
    /// already exists on `router_id` (consulting both `SessionRecord::dispatch_requests`
    /// and the `AcceptanceQueue` journal so crashes between receipt acceptance
    /// and dispatch ledger recording still deduplicate idempotently).
    pub(in crate::handle) fn lookup_idempotent_dispatch(
        &self,
        engine: &Engine,
        router_id: &str,
        request_id: Option<&str>,
        dispatch_identity: Option<&str>,
        fingerprint: &str,
        fallback_access_mode: Option<WorkAccessMode>,
    ) -> Result<Option<DispatchWorkResult>, &'static str> {
        let req_id = request_id.map(str::trim).filter(|s| !s.is_empty());
        if let Some(req_id) = req_id
            && let Some(existing) =
                engine.lookup_dispatch_request(router_id, req_id)
        {
            if existing.fingerprint != fingerprint {
                return Err("IDEMPOTENCY_CONFLICT");
            }
            let access_mode = fallback_access_mode.unwrap_or_else(|| {
                engine
                    .with_session(&existing.worker_id, |r| r.access_mode)
                    .unwrap_or(WorkAccessMode::ReadWrite)
            });
            let status = self
                .child_works(router_id)
                .into_iter()
                .find(|w| w.work_id == existing.worker_id)
                .map_or_else(
                    || ChildWorkState::Queued.as_str().to_owned(),
                    |w| w.state.as_str().to_owned(),
                );
            return Ok(Some(DispatchWorkResult {
                work_id: existing.worker_id,
                receipt_id: existing.receipt_id,
                status,
                access_mode,
                deduplicated: true,
            }));
        }
        if dispatch_identity.is_some() || req_id.is_some() {
            let queue = AcceptanceQueue::new(self.state.root.clone());
            if let Ok(Some(existing)) = queue.find_by_dispatch_identity(
                router_id,
                dispatch_identity,
                req_id,
            ) && let Some(wid) = existing
                .target_session_id
                .as_deref()
                .or(existing.session_hint.as_deref())
                && let Ok(worker) =
                    verify_child_ownership(engine, router_id, wid)
            {
                if existing
                    .dispatch_fingerprint
                    .as_deref()
                    .is_some_and(|fp| fp != fingerprint)
                {
                    return Err("IDEMPOTENCY_CONFLICT");
                }
                if let Some(req_id) = req_id {
                    let _ = engine.record_dispatch_request(
                        router_id,
                        DispatchRecord {
                            request_id: req_id.to_owned(),
                            fingerprint: existing
                                .dispatch_fingerprint
                                .clone()
                                .unwrap_or_else(|| fingerprint.to_owned()),
                            worker_id: worker.id.clone(),
                            receipt_id: existing.id.clone(),
                            origin_message_id: existing
                                .origin_message_id
                                .clone(),
                            dispatch_identity: existing
                                .dispatch_identity
                                .clone(),
                            created_at_ms: existing.created_at_ms,
                        },
                    );
                }
                let _ = engine.record_worker_receipt_attribution(
                    &worker.id,
                    &existing.id,
                    SubmissionAttribution {
                        router_session_id: existing
                            .router_session_id
                            .clone()
                            .or_else(|| Some(router_id.to_owned())),
                        origin_message_id: existing.origin_message_id.clone(),
                        dispatch_identity: existing.dispatch_identity.clone(),
                        receipt_id: Some(existing.id.clone()),
                        attempt_id: None,
                    },
                );
                let access_mode =
                    fallback_access_mode.unwrap_or(worker.access_mode);
                let status = self
                    .child_works(router_id)
                    .into_iter()
                    .find(|w| w.work_id == worker.id)
                    .map_or_else(
                        || ChildWorkState::Queued.as_str().to_owned(),
                        |w| w.state.as_str().to_owned(),
                    );
                return Ok(Some(DispatchWorkResult {
                    work_id: worker.id,
                    receipt_id: existing.id,
                    status,
                    access_mode,
                    deduplicated: true,
                }));
            }
        }
        Ok(None)
    }
}
