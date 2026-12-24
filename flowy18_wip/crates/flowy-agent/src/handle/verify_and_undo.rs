//! Live verification freshness summaries and host-only verified mutation rollback.

use std::path::PathBuf;
use std::sync::Arc;

use flowy_agent_core::{SessionRole, types::Role};

use super::workspace_lock::WorkspaceAccessMode;
use super::{
    AgentHandle, VerifiedSummaryContext, VerifiedUndoTarget, lock, work,
};

impl AgentHandle {
    /// Returns the latest four-state deterministic [`flowy_agent_store::VerifyReportRecord`]
    /// for `session_id` (or its child Workers when `session_id` is a Router),
    /// running live 1-byte disk & WAL freshness verification via `verify_report_freshness`.
    #[must_use]
    pub fn latest_verify_summary(
        &self,
        session_id: &str,
    ) -> Option<flowy_agent_store::VerifyReportRecord> {
        self.latest_verify_summary_context(session_id)
            .map(|ctx| ctx.report)
    }

    /// Returns the live freshness-checked verification report along with its
    /// resolved artifact path and active user-side rollback anchors for Studio UI.
    #[must_use]
    pub fn latest_verify_summary_context(
        &self,
        session_id: &str,
    ) -> Option<VerifiedSummaryContext> {
        let rt_store = match self.inner.state.work_pool.existing_runtime_store()
        {
            Ok(Some(store)) => store,
            Ok(None) => return None,
            Err(err) => {
                tracing::error!(
                    target: "flowy.storage",
                    error = %err,
                    "failed to open runtime store while loading verify summary"
                );
                self.inner.state.report_storage_error();
                return None;
            }
        };
        let candidate_sessions = self.owned_session_scope(session_id)?;
        let hints = self.owned_verify_hints(&candidate_sessions);
        let task_ids = self.owned_task_ids_for_sessions(
            &rt_store,
            &candidate_sessions,
            &hints,
        );
        self.resolve_verify_summary_context(
            &rt_store,
            &candidate_sessions,
            &hints,
            &task_ids,
            None,
        )
    }

    /// Returns both the live freshness-checked verification summary and all
    /// active session undo anchors in a single pass, resolving owned task IDs
    /// and loading each task's `mutation_wal` rows once per refresh.
    #[must_use]
    pub fn latest_verify_summary_and_undo_targets(
        &self,
        session_id: &str,
    ) -> (Option<VerifiedSummaryContext>, Vec<VerifiedUndoTarget>) {
        let rt_store = match self.inner.state.work_pool.existing_runtime_store()
        {
            Ok(Some(store)) => store,
            Ok(None) => return (None, Vec::new()),
            Err(err) => {
                tracing::error!(
                    target: "flowy.storage",
                    error = %err,
                    "failed to open runtime store while loading verify summary and undo targets"
                );
                self.inner.state.report_storage_error();
                return (None, Vec::new());
            }
        };
        let Some(candidate_sessions) = self.owned_session_scope(session_id)
        else {
            return (None, Vec::new());
        };
        let hints = self.owned_verify_hints(&candidate_sessions);
        let task_ids = self.owned_task_ids_for_sessions(
            &rt_store,
            &candidate_sessions,
            &hints,
        );
        let task_wals: Vec<work::TaskWalEntries> = task_ids
            .iter()
            .filter_map(|tid| {
                rt_store
                    .list_mutation_wal(tid)
                    .ok()
                    .map(|entries| (tid.clone(), entries))
            })
            .collect();
        let summary = self.resolve_verify_summary_context(
            &rt_store,
            &candidate_sessions,
            &hints,
            &task_ids,
            Some(&task_wals),
        );
        let undo_targets =
            work::collect_latest_session_undo_targets_from_wals(&task_wals);
        (summary, undo_targets)
    }

    fn resolve_verify_summary_context(
        &self,
        rt_store: &flowy_agent_store::RuntimeStore,
        candidate_sessions: &[String],
        hints: &[work::LatestVerifyRef],
        task_ids: &[flowy_agent_store::TaskId],
        preloaded_wals: Option<&[work::TaskWalEntries]>,
    ) -> Option<VerifiedSummaryContext> {
        let record =
            rt_store.latest_verify_report_for_tasks(task_ids).ok()??;
        let matching_hint = hints
            .iter()
            .find(|h| h.run_id == record.run_id || h.task_id == record.task_id);
        let workspace_root =
            matching_hint.map(|h| h.workspace_root.clone()).or_else(|| {
                self.resolve_owned_workspace_root_for_task(
                    rt_store,
                    candidate_sessions,
                    record.task_id.as_str(),
                )
            });
        let artifact_path = work::resolve_report_artifact_path(
            rt_store,
            &record,
            workspace_root.as_deref(),
            matching_hint.map(|h| h.artifact_path.as_path()),
        )?;
        let fresh_verdict = work::evaluate_live_freshness(
            rt_store,
            workspace_root.as_deref(),
            &record,
            &artifact_path,
        );
        let fresh_report = match fresh_verdict {
            crate::verify::report_binding::FreshnessVerdict::FreshPassed(r)
            | crate::verify::report_binding::FreshnessVerdict::FreshNotPassed(
                r,
            )
            | crate::verify::report_binding::FreshnessVerdict::Stale {
                report: r,
                ..
            } => r,
        };
        let undo_targets = preloaded_wals
            .and_then(|wals| {
                wals.iter().find(|(tid, _)| *tid == fresh_report.task_id)
            })
            .map_or_else(
                || {
                    work::collect_undo_targets_for_task(
                        rt_store,
                        &fresh_report.task_id,
                    )
                },
                |(_, entries)| {
                    work::collect_undo_targets_from_wal(
                        &fresh_report.task_id,
                        entries,
                    )
                },
            );
        Some(VerifiedSummaryContext {
            report: fresh_report,
            artifact_path,
            undo_targets,
        })
    }

    /// Lists active host-side undo anchors from `RuntimeStore`'s `mutation_wal`
    /// for `session_id` (and its owned child Workers when `session_id` is a
    /// Router), including non-Office files (`.md`, `.txt`, code) that do not
    /// have an Office `VerifyReportRecord`.
    #[must_use]
    pub fn latest_session_undo_targets(
        &self,
        session_id: &str,
    ) -> Vec<VerifiedUndoTarget> {
        let rt_store = match self.inner.state.work_pool.existing_runtime_store()
        {
            Ok(Some(store)) => store,
            Ok(None) => return Vec::new(),
            Err(err) => {
                tracing::error!(
                    target: "flowy.storage",
                    error = %err,
                    "failed to open runtime store while loading session undo targets"
                );
                self.inner.state.report_storage_error();
                return Vec::new();
            }
        };
        let Some(candidate_sessions) = self.owned_session_scope(session_id)
        else {
            return Vec::new();
        };
        let hints = self.owned_verify_hints(&candidate_sessions);
        let task_ids = self.owned_task_ids_for_sessions(
            &rt_store,
            &candidate_sessions,
            &hints,
        );
        work::collect_latest_session_undo_targets(&rt_store, &task_ids)
    }

    /// Host/user-only rollback of verified file mutations back to `target_wal_seq`.
    ///
    /// Strictly invoked by explicit human UI commands — NEVER registered as a
    /// model-callable tool. Verifies `session_id` ownership of `task_id`, rejects
    /// concurrent busy turns, acquires an exclusive RAII workspace Write lease
    /// across rollback and freshness sync, and reuses the single shared
    /// `Arc<RuntimeStore>`.
    pub fn undo_verified_mutation(
        &self,
        session_id: &str,
        task_id: &str,
        target_wal_seq: u64,
    ) -> Result<flowy_agent_store::RollbackReport, String> {
        self.undo_verified_mutation_inner(
            session_id,
            task_id,
            target_wal_seq,
            false,
        )
    }

    /// Host/user-only explicit conflict-preserving rollback.
    ///
    /// Saves a non-destructive sibling backup copy of any externally modified
    /// or unverified `Prepared` file before restoring its pre-image.
    pub fn undo_verified_mutation_preserving_conflicts(
        &self,
        session_id: &str,
        task_id: &str,
        target_wal_seq: u64,
    ) -> Result<flowy_agent_store::RollbackReport, String> {
        self.undo_verified_mutation_inner(
            session_id,
            task_id,
            target_wal_seq,
            true,
        )
    }

    fn undo_verified_mutation_inner(
        &self,
        session_id: &str,
        task_id: &str,
        target_wal_seq: u64,
        preserve_conflicts: bool,
    ) -> Result<flowy_agent_store::RollbackReport, String> {
        let session_id = session_id.trim();
        let candidate_sessions =
            self.owned_session_scope(session_id).ok_or_else(|| {
                format!(
                    "UNDO_SESSION_UNKNOWN: session '{session_id}' does not exist"
                )
            })?;
        let tid = flowy_agent_store::TaskId::new(task_id)
            .map_err(|e| format!("UNDO_INVALID_TASK_ID: {e}"))?;
        let rt_store = self
            .inner
            .state
            .work_pool
            .runtime_store()
            .map_err(str::to_owned)?;
        let hints = self.owned_verify_hints(&candidate_sessions);
        let owned_tasks = self.owned_task_ids_for_sessions(
            &rt_store,
            &candidate_sessions,
            &hints,
        );
        if !owned_tasks.contains(&tid) {
            return Err(format!(
                "UNDO_TASK_NOT_OWNED: task '{task_id}' does not belong to session '{session_id}'"
            ));
        }
        let busy_ids = self.busy_session_ids();
        if candidate_sessions.iter().any(|sid| {
            self.session_status(sid).is_busy()
                || busy_ids.iter().any(|b| b == sid)
        }) {
            return Err(format!(
                "UNDO_SESSION_BUSY: cannot undo while session '{session_id}' or its child work is active"
            ));
        }
        let workspace_root = self
            .resolve_owned_workspace_root_for_task(
                &rt_store,
                &candidate_sessions,
                task_id,
            )
            .ok_or_else(|| {
                format!(
                    "cannot resolve workspace root for rollback task '{task_id}'"
                )
            })?;
        let write_lease = self
            .inner
            .state
            .workspace_locks
            .try_acquire(
                &workspace_root,
                WorkspaceAccessMode::Write,
                session_id,
            )
            .ok_or_else(|| {
                format!(
                    "UNDO_WORKSPACE_BUSY: workspace '{}' has an active lock",
                    workspace_root.display()
                )
            })?;
        // Hold non-blocking exclusive Level-1 `<db>-writer.lock` across
        // explicit rollback and verification freshness sync so concurrent live
        // writers and boot recovery are strictly mutually excluded.
        let writer_guard = rt_store
            .try_lock_writer_exclusive()
            .map_err(|e| format!("UNDO_WRITER_LOCK_FAILED: {e}"))?
            .ok_or_else(|| {
                "UNDO_WRITER_BUSY: another write or recovery operation is in progress"
                    .to_owned()
            })?;
        let result = if preserve_conflicts {
            work::execute_verified_rollback_preserving_conflicts(
                Arc::clone(&rt_store),
                &workspace_root,
                task_id,
                target_wal_seq,
                &writer_guard,
            )
        } else {
            work::execute_verified_rollback(
                Arc::clone(&rt_store),
                &workspace_root,
                task_id,
                target_wal_seq,
                &writer_guard,
            )
        };
        // Reconcile persisted verification freshness even when a multi-step
        // rollback fails closed mid-plan after rolling back earlier WAL steps.
        if let Ok(verify_recs) = rt_store.list_verify_reports_for_task(&tid) {
            for verify_rec in verify_recs {
                let hinted_path = hints
                    .iter()
                    .find(|h| h.run_id == verify_rec.run_id)
                    .map(|h| h.artifact_path.clone());
                if let Some(artifact_path) = work::resolve_report_artifact_path(
                    &rt_store,
                    &verify_rec,
                    Some(&workspace_root),
                    hinted_path.as_deref(),
                ) {
                    let _ = work::evaluate_live_freshness(
                        &rt_store,
                        Some(&workspace_root),
                        &verify_rec,
                        &artifact_path,
                    );
                }
            }
        }
        drop(writer_guard);
        drop(write_lease);
        if result.is_ok() {
            let extra_roots = {
                let eng = lock(&self.inner.engine).clone();
                work::collect_host_workspace_roots(
                    &self.inner.state,
                    eng.as_deref(),
                )
            };
            work::run_post_undo_housekeeping(
                &rt_store,
                &workspace_root,
                &extra_roots,
            );
        }
        self.inner.state.stream_changed(session_id);
        let root_id = self.root_session_id(session_id);
        if root_id != session_id {
            self.inner.state.stream_changed(&root_id);
        }
        result
    }

    fn owned_session_scope(&self, session_id: &str) -> Option<Vec<String>> {
        let trimmed = session_id.trim();
        if trimmed.is_empty() {
            return None;
        }
        let exists_in_live = lock(&self.inner.state.live).contains_key(trimmed);
        let exists_in_engine = lock(&self.inner.engine)
            .as_ref()
            .is_some_and(|eng| eng.session(trimmed).is_some());
        if !exists_in_live && !exists_in_engine {
            return None;
        }
        let mut candidate_sessions = vec![trimmed.to_owned()];
        if self.session_role(trimmed) == SessionRole::Router {
            for child in self.child_works(trimmed) {
                if !candidate_sessions.contains(&child.work_id) {
                    candidate_sessions.push(child.work_id);
                }
            }
        }
        Some(candidate_sessions)
    }

    fn owned_verify_hints(
        &self,
        candidate_sessions: &[String],
    ) -> Vec<work::LatestVerifyRef> {
        let guard = lock(&self.inner.state.latest_verify_refs);
        candidate_sessions
            .iter()
            .filter_map(|sid| guard.get(sid).cloned())
            .collect()
    }

    fn owned_task_ids_for_sessions(
        &self,
        rt_store: &flowy_agent_store::RuntimeStore,
        candidate_sessions: &[String],
        hints: &[work::LatestVerifyRef],
    ) -> Vec<flowy_agent_store::TaskId> {
        let mut task_ids: Vec<flowy_agent_store::TaskId> = Vec::new();
        let mut push_tid = |tid: flowy_agent_store::TaskId| {
            if !task_ids.contains(&tid) {
                task_ids.push(tid);
            }
        };
        for hint in hints {
            push_tid(hint.task_id.clone());
        }
        let engine = lock(&self.inner.engine).clone();
        for sid in candidate_sessions {
            if let Ok(ids) = rt_store.list_task_ids_for_session(sid) {
                for tid in ids {
                    push_tid(tid);
                }
            }
            if let Some(ref eng) = engine
                && let Some(rec) = eng.session(sid)
            {
                for msg in rec.messages.iter().rev() {
                    if msg.role == Role::User {
                        if !msg.id.is_empty()
                            && let Ok(tid) =
                                flowy_agent_store::TaskId::new(&msg.id)
                        {
                            push_tid(tid);
                        }
                        if let Some(turn_id) = msg.turn_id.as_deref()
                            && !turn_id.is_empty()
                            && let Ok(tid) = flowy_agent_store::TaskId::new(
                                format!("turn-{turn_id}"),
                            )
                        {
                            push_tid(tid);
                        }
                    }
                }
            }
        }
        task_ids
    }

    fn resolve_owned_workspace_root_for_task(
        &self,
        rt_store: &flowy_agent_store::RuntimeStore,
        candidate_sessions: &[String],
        task_id: &str,
    ) -> Option<PathBuf> {
        if let Some(hint) = self
            .owned_verify_hints(candidate_sessions)
            .into_iter()
            .find(|h| h.task_id.as_str() == task_id)
        {
            return Some(hint.workspace_root);
        }
        if let Ok(tid) = flowy_agent_store::TaskId::new(task_id)
            && let Ok(Some(item)) = rt_store.get_work_item(&tid)
            && candidate_sessions
                .iter()
                .any(|s| s == item.session_id.as_str())
            && let Some(scope_id) = item.task_scope_id.as_ref()
            && let Ok(Some(scope)) = rt_store.get_task_scope(scope_id)
            && !scope.root_locator.trim().is_empty()
        {
            return Some(PathBuf::from(scope.root_locator));
        }
        let lookup_session_ws = |sid: &str| -> Option<PathBuf> {
            lock(&self.inner.state.live)
                .get(sid)
                .and_then(|live| {
                    live.session_workspace
                        .as_ref()
                        .map(|ws| ws.root.clone())
                        .or_else(|| {
                            live.workspace.as_ref().map(|ws| ws.root.clone())
                        })
                })
                .or_else(|| {
                    lock(&self.inner.engine)
                        .clone()?
                        .session(sid)?
                        .workspace
                        .map(|ws| ws.root)
                })
        };
        if let Ok(tid) = flowy_agent_store::TaskId::new(task_id)
            && let Ok(Some(item)) = rt_store.get_work_item(&tid)
            && candidate_sessions
                .iter()
                .any(|s| s == item.session_id.as_str())
            && let Some(ws) = lookup_session_ws(item.session_id.as_str())
        {
            return Some(ws);
        }
        for sid in candidate_sessions {
            if let Some(ws) = lookup_session_ws(sid) {
                return Some(ws);
            }
        }
        None
    }
}
