//! Child Worker ownership checks, cross-root object isolation, target scoping, and idempotent dispatch lookup.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use flowy_agent_core::{
    AcceptanceQueue, DependencyMode, DispatchRecord, Engine, SessionOrigin,
    SessionRecord, SessionRole, SubmissionAttribution, TurnScope,
    WorkAccessMode, WorkDependencySpec,
};

use super::space_state;
use super::{ChildWorkState, DispatchWorkRequest, DispatchWorkResult};
use crate::handle::target_scope::{
    rel_paths_equal, scan_workspace_candidates_for_names_in_project,
    verify_workspace_regular_file_in_project, workspace_roots_equal,
};
use crate::handle::{
    AgentRuntime, AgentWorkspace, ScopedFileEditLock, WorkspaceTargetCandidate,
};

/// Single-source effective workspace/origin scope resolved before preflight,
/// candidate scanning, disambiguation, target locking, and new-Worker creation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::handle) struct EffectiveDispatchScope {
    pub(in crate::handle) origin: SessionOrigin,
    pub(in crate::handle) workspace: Option<AgentWorkspace>,
    /// True when the scope came from an admitted `TurnScope`, a host-confirmed
    /// target lock, or durable per-turn provenance instead of the legacy static
    /// parent record. Only unconfirmed legacy scopes re-validate the parent.
    pub(in crate::handle) confirmed_scope: bool,
}

impl EffectiveDispatchScope {
    fn from_turn_scope(scope: &TurnScope) -> Self {
        let workspace = match (&scope.origin, &scope.workspace) {
            (SessionOrigin::Project { project_id }, Some(ws)) => {
                Some(AgentWorkspace {
                    project_id: project_id.clone().unwrap_or_default(),
                    root: ws.root.clone(),
                })
            }
            _ => None,
        };
        Self {
            origin: scope.origin.clone(),
            workspace,
            confirmed_scope: true,
        }
    }

    pub(in crate::handle) fn project_id(&self) -> Option<String> {
        match &self.origin {
            SessionOrigin::Project { project_id } => project_id
                .clone()
                .filter(|id| !id.trim().is_empty())
                .or_else(|| {
                    self.workspace
                        .as_ref()
                        .map(|ws| ws.project_id.trim())
                        .filter(|id| !id.is_empty())
                        .map(str::to_owned)
                }),
            _ => None,
        }
    }

    pub(in crate::handle) fn project_id_for_root(
        &self,
        root: &Path,
    ) -> Option<String> {
        if !matches!(self.origin, SessionOrigin::Project { .. }) {
            return None;
        }
        self.workspace
            .as_ref()
            .filter(|ws| workspace_roots_equal(&ws.root, root))
            .and_then(|_| self.project_id())
    }
}

fn unique_child_candidate_root(
    engine: &Engine,
    parent_id: &str,
    chosen_id: &str,
    required_origin: Option<&SessionOrigin>,
) -> Option<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    for child in engine.child_sessions(parent_id) {
        if !child.target_candidates.contains_key(chosen_id) {
            continue;
        }
        if let Some(required) = required_origin
            && &child.origin != required
        {
            continue;
        }
        let Some(ws) = child.workspace.as_ref() else {
            continue;
        };
        if !roots
            .iter()
            .any(|root| workspace_roots_equal(root, &ws.root))
        {
            roots.push(ws.root.clone());
        }
    }
    if roots.len() == 1 {
        roots.into_iter().next()
    } else {
        None
    }
}

/// Resolve the originating workspace directory of a `file:...` candidate using
/// only its own durable provenance:
/// 1. The persisted `workspace_root` recorded when the candidate was issued.
/// 2. The candidate's own `origin_message_id` turn scope (persisted or memory),
///    or explicitly compatible child-owned candidate provenance for legacy
///    records only.
///
/// Missing provenance or ambiguous legacy child matches fail closed (`None`);
/// never borrow the caller's current project, the Router's mutable window or
/// `parent.workspace`.
pub(in crate::handle) fn resolve_candidate_workspace_root(
    engine: &Engine,
    state_root: &Path,
    parent: &SessionRecord,
    chosen_id: &str,
    cand: &WorkspaceTargetCandidate,
) -> Option<PathBuf> {
    if let Some(root) = cand.workspace_root.as_ref() {
        return Some(root.clone());
    }
    if let Some(origin) = cand
        .origin_message_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        let scope = space_state::lookup_turn_workspace_scope_with_record(
            state_root,
            parent,
            None,
            Some(origin),
        )?;
        match &scope.origin {
            SessionOrigin::Project { .. } => {
                return scope.workspace.map(|ws| ws.root);
            }
            SessionOrigin::Home => {
                return unique_child_candidate_root(
                    engine,
                    &parent.id,
                    chosen_id,
                    Some(&scope.origin),
                );
            }
            SessionOrigin::Unknown => return None,
        }
    }
    unique_child_candidate_root(engine, &parent.id, chosen_id, None)
}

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

/// Conservative fallback for callers that predate `requires_existing_project`.
/// Require both a local referent and an operation on existing content.
pub(super) fn needs_local_project(brief: &str) -> bool {
    let lower = brief.to_ascii_lowercase();
    let has = |terms: &[&str]| terms.iter().any(|s| lower.contains(s));
    let has_local_reference = |terms: &[&str]| {
        let word = |ch: char| ch.is_ascii_alphanumeric() || ch == '_';
        terms.iter().any(|term| {
            if !term.is_ascii() {
                return lower.contains(term);
            }
            lower.match_indices(term).any(|(i, _)| {
                !lower[..i].ends_with(word)
                    && !lower[i + term.len()..].starts_with(word)
            })
        })
    };
    has_local_reference(&[
        "当前工作区",
        "当前项目",
        "这个项目",
        "现有项目",
        "已有项目",
        "当前仓库",
        "这个仓库",
        "现有代码库",
        "本地项目",
        "当前代码库",
        "当前目录",
        "current workspace",
        "current project",
        "this project",
        "existing project",
        "current repo",
        "this repo",
        "current repository",
        "this repository",
        "existing codebase",
        "current codebase",
    ]) && has(&[
        "扫描",
        "检查",
        "查看",
        "分析",
        "审查",
        "审阅",
        "读取",
        "看一下",
        "看看",
        "排查",
        "定位",
        "梳理",
        "列出",
        "重构",
        "修复",
        "glob",
        "grep",
        "scan ",
        "inspect ",
        "review ",
        "analyze ",
        "analyse ",
        "audit ",
        "refactor ",
        "debug ",
        "list files",
        "read the code",
    ]) && !has(&[
        "https://",
        "http://",
        "git clone",
        "从零开始",
        "从头创建",
        "from scratch",
    ])
}

pub(super) fn resolve_dispatch_target_scope(
    engine: &Engine,
    state_root: &Path,
    parent: &SessionRecord,
    effective_scope: &EffectiveDispatchScope,
    req: &DispatchWorkRequest,
    brief: &str,
    origin_message_id: Option<&str>,
) -> Result<(Option<String>, Option<ScopedFileEditLock>), &'static str> {
    let router_id = parent.id.as_str();
    let is_automation = req.automation_turn_scope.is_some();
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
    if is_automation && !candidate_ids.is_empty() {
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
        let ws_root = resolve_candidate_workspace_root(
            engine, state_root, parent, chosen_id, &cand,
        )
        .ok_or("INVALID_TARGET_CANDIDATE")?;
        if let Some(existing_target) = effective_target.as_deref() {
            let worker =
                verify_child_ownership(engine, router_id, existing_target)?;
            let worker_root = worker
                .workspace
                .as_ref()
                .map(|w| w.root.as_path())
                .ok_or("TARGET_WORK_OBJECT_MISMATCH")?;
            if !workspace_roots_equal(worker_root, &ws_root) {
                return Err("TARGET_WORK_OBJECT_MISMATCH");
            }
        }
        let authorized_ws = effective_scope.workspace.as_ref().filter(|_| {
            matches!(effective_scope.origin, SessionOrigin::Project { .. })
        });
        let confirmed_lock = origin_message_id
            .and_then(|oid| parent.resolved_target_locks.get(oid));
        if let Some(existing_lock) = confirmed_lock {
            if !workspace_roots_equal(&ws_root, &existing_lock.workspace_root)
                || !rel_paths_equal(&cand.rel_path, &existing_lock.rel_path)
                || !cand
                    .sha256
                    .eq_ignore_ascii_case(&existing_lock.expected_sha256)
            {
                return Err("INVALID_TARGET_CANDIDATE");
            }
            if let Some(authorized_ws) = authorized_ws
                && !workspace_roots_equal(&ws_root, &authorized_ws.root)
            {
                return Err("INVALID_TARGET_CANDIDATE");
            }
        } else {
            let authorized_ws =
                authorized_ws.ok_or("INVALID_TARGET_CANDIDATE")?;
            if !workspace_roots_equal(&ws_root, &authorized_ws.root) {
                return Err("INVALID_TARGET_CANDIDATE");
            }
        }
        let safe_root = crate::handle::validate_bound_workspace_dir(&ws_root)?;
        let scope_pid = effective_scope.project_id_for_root(&safe_root);
        let lock_pid = confirmed_lock
            .and_then(|l| l.project_id.as_deref())
            .map(str::trim)
            .filter(|id| !id.is_empty());
        let cand_pid = cand
            .project_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty());
        if let (Some(cand_pid), Some(expected)) =
            (cand_pid, lock_pid.or(scope_pid.as_deref()))
            && cand_pid != expected
        {
            return Err("INVALID_TARGET_CANDIDATE");
        }
        if let (Some(lock_pid), Some(scope_pid)) =
            (lock_pid, scope_pid.as_deref())
            && lock_pid != scope_pid
        {
            return Err("INVALID_TARGET_CANDIDATE");
        }
        let resolved_project_id = lock_pid
            .map(str::to_owned)
            .or(scope_pid)
            .or_else(|| cand_pid.map(str::to_owned));
        let current = verify_workspace_regular_file_in_project(
            &safe_root,
            resolved_project_id.as_deref(),
            &cand.rel_path,
            origin_message_id,
        )
        .map_err(|_| "TARGET_CHANGED_RESELECT")?;
        if !current.sha256.eq_ignore_ascii_case(&cand.sha256) {
            return Err("TARGET_CHANGED_RESELECT");
        }
        if expected_files_conflict_with_single_target(
            &safe_root,
            &cand.rel_path,
            &req.expected_files,
        ) {
            return Err("TARGET_LOCK_CONFLICTS_WITH_EXPECTED_FILES");
        }
        resolved_target_lock = Some(ScopedFileEditLock {
            rel_path: cand.rel_path,
            expected_sha256: cand.sha256,
            workspace_root: safe_root,
            project_id: resolved_project_id,
            card_id: confirmed_lock.and_then(|l| l.card_id.clone()),
            origin_message_id: origin_message_id.map(str::to_owned),
        });
    } else if req.requested_mode != Some(WorkAccessMode::ReadOnly) {
        if is_automation {
            // Background automation is independent from the Router's active
            // chat turn: never reuse its locks, candidates or directory scan.
            if effective_target.is_none()
                && let Some(ws) =
                    effective_scope.workspace.as_ref().filter(|_| {
                        matches!(
                            effective_scope.origin,
                            SessionOrigin::Project { .. }
                        )
                    })
            {
                let ws_root =
                    crate::handle::validate_bound_workspace_dir(&ws.root)?;
                let scope_pid = effective_scope.project_id();
                let bare_names =
                    crate::handle::target_scope::extract_bare_filenames(brief);
                let combined = scan_workspace_candidates_for_names_in_project(
                    &ws_root,
                    scope_pid.as_deref(),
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
            let authorized_ws = effective_scope
                .workspace
                .as_ref()
                .filter(|_| {
                    matches!(
                        effective_scope.origin,
                        SessionOrigin::Project { .. }
                    )
                })
                .ok_or("INVALID_TARGET_CANDIDATE")?;
            if !workspace_roots_equal(
                &authorized_ws.root,
                &existing_lock.workspace_root,
            ) {
                return Err("INVALID_TARGET_CANDIDATE");
            }
            if let (Some(scope_pid), Some(lock_pid)) = (
                effective_scope.project_id(),
                existing_lock
                    .project_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|id| !id.is_empty()),
            ) && scope_pid.as_str() != lock_pid
            {
                return Err("INVALID_TARGET_CANDIDATE");
            }
            match crate::handle::target_scope::revalidate_target_lock(
                existing_lock,
            ) {
                Ok(()) => {}
                Err("project.folder_unavailable") => {
                    return Err("project.folder_unavailable");
                }
                Err(_) => return Err("TARGET_CHANGED_RESELECT"),
            }
            if expected_files_conflict_with_single_target(
                &existing_lock.workspace_root,
                &existing_lock.rel_path,
                &req.expected_files,
            ) {
                return Err("TARGET_LOCK_CONFLICTS_WITH_EXPECTED_FILES");
            }
            resolved_target_lock = Some(existing_lock.clone());
        } else if effective_target.is_none() {
            let (SessionOrigin::Project { .. }, Some(ws)) =
                (&effective_scope.origin, effective_scope.workspace.as_ref())
            else {
                return Ok((effective_target, resolved_target_lock));
            };
            let safe_root =
                crate::handle::validate_bound_workspace_dir(&ws.root)?;
            let scope_project_id = effective_scope.project_id();
            let origin_prompt = origin_message_id
                .and_then(|oid| parent.messages.iter().find(|m| m.id == oid))
                .map_or_default(flowy_agent_core::Message::text);
            let check_text = format!("{origin_prompt}\n{brief}");
            let bare_names =
                crate::handle::target_scope::extract_bare_filenames(
                    &check_text,
                );
            let mut combined: Vec<WorkspaceTargetCandidate> =
                scan_workspace_candidates_for_names_in_project(
                    &safe_root,
                    scope_project_id.as_deref(),
                    &bare_names,
                    origin_message_id,
                );
            for cand in parent.target_candidates.values() {
                if (origin_message_id.is_none()
                    || cand.origin_message_id.as_deref() == origin_message_id)
                    && let Some(cand_root) = resolve_candidate_workspace_root(
                        engine,
                        state_root,
                        parent,
                        &cand.candidate_id,
                        cand,
                    )
                    && workspace_roots_equal(&cand_root, &safe_root)
                    && !combined
                        .iter()
                        .any(|c| rel_paths_equal(&c.rel_path, &cand.rel_path))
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
    /// Resolve the single authoritative `(origin, workspace)` scope for a
    /// Router turn before preflight, candidate scanning, disambiguation,
    /// target locking, or new-Worker creation.
    ///
    /// A host-admitted `TurnScope` (ordinary user turn, `CardResume` or goal
    /// continuation) is the highest authority. Without one, only durable
    /// original-turn scope, a previously host-confirmed lock, or the legacy
    /// static parent record may supply a scope. The mutable window workspace
    /// and other projects are never consulted.
    pub(in crate::handle) fn resolve_effective_dispatch_scope(
        &self,
        parent: &SessionRecord,
        caller_submission_id: Option<&str>,
        origin_message_id: Option<&str>,
        authoritative_scope: Option<&TurnScope>,
    ) -> EffectiveDispatchScope {
        if let Some(scope) = authoritative_scope {
            return EffectiveDispatchScope::from_turn_scope(scope);
        }
        if let Some(existing_lock) = origin_message_id
            .and_then(|oid| parent.resolved_target_locks.get(oid))
        {
            let root = existing_lock.workspace_root.clone();
            let turn_scope =
                space_state::lookup_turn_workspace_scope_with_record(
                    &self.state.root,
                    parent,
                    caller_submission_id,
                    origin_message_id,
                );
            let matched_turn_scope = turn_scope.filter(|scope| {
                scope
                    .workspace
                    .as_ref()
                    .is_some_and(|ws| workspace_roots_equal(&ws.root, &root))
            });
            let pid = existing_lock
                .project_id
                .clone()
                .filter(|id| !id.trim().is_empty())
                .or_else(|| {
                    matched_turn_scope
                        .as_ref()
                        .and_then(space_state::TurnWorkspaceScope::project_id)
                })
                .or_else(|| match &parent.origin {
                    SessionOrigin::Project { project_id }
                        if parent.workspace.as_ref().is_some_and(|ws| {
                            workspace_roots_equal(&ws.root, &root)
                        }) =>
                    {
                        project_id.clone()
                    }
                    _ => None,
                })
                .map(|id| id.trim().to_owned())
                .filter(|id| !id.is_empty())
                .unwrap_or_default();
            return EffectiveDispatchScope {
                origin: SessionOrigin::Project {
                    project_id: (!pid.is_empty()).then(|| pid.clone()),
                },
                workspace: Some(AgentWorkspace {
                    project_id: pid,
                    root,
                }),
                confirmed_scope: true,
            };
        }
        if let Some(scope) =
            space_state::lookup_turn_workspace_scope_with_record(
                &self.state.root,
                parent,
                caller_submission_id,
                origin_message_id,
            )
        {
            return EffectiveDispatchScope::from_turn_scope(
                &scope.to_turn_scope(),
            );
        }
        match &parent.origin {
            SessionOrigin::Home => EffectiveDispatchScope {
                origin: SessionOrigin::Home,
                workspace: None,
                confirmed_scope: false,
            },
            SessionOrigin::Project { project_id } => {
                let workspace =
                    parent.workspace.as_ref().map(|sw| AgentWorkspace {
                        project_id: project_id
                            .clone()
                            .map(|id| id.trim().to_owned())
                            .filter(|id| !id.is_empty())
                            .unwrap_or_default(),
                        root: sw.root.clone(),
                    });
                EffectiveDispatchScope {
                    origin: parent.origin.clone(),
                    workspace,
                    confirmed_scope: false,
                }
            }
            SessionOrigin::Unknown => EffectiveDispatchScope {
                origin: SessionOrigin::Unknown,
                workspace: None,
                confirmed_scope: false,
            },
        }
    }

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
