//! Persistent session CRUD, child-session topology, submission metadata,
//! and message ledger mutations for `Engine`.
//!
//! Does not manage run fences, cancellation, or Router/Worker coordination
//! queues.

use super::{ChildDeleteSummary, Engine, now_ms};
use crate::session::{
    DeliveryCommit, SessionOrigin, SessionRecord, SessionRole,
    SessionWorkspace, SubmissionOutcome, TrackedObject, TurnState,
    WorkAccessMode, WorkContract,
};
use crate::types::Message;

impl Engine {
    pub fn set_active(&self, id: Option<String>) -> std::io::Result<()> {
        let mut inner = self.lock_inner();
        inner.index.active = id;
        let saved = self.persist_manifest_locked(&inner);
        drop(inner);
        saved
    }

    /// Create an empty session and persist its record.
    pub fn create_session(&self, id: String, now: u64) -> std::io::Result<()> {
        self.insert_session(SessionRecord {
            id,
            updated_at: now,
            ..SessionRecord::default()
        })
    }

    /// Create a session with explicit, durable origin/workspace metadata.
    pub fn create_session_with_metadata(
        &self,
        id: String,
        now: u64,
        origin: SessionOrigin,
        workspace: Option<SessionWorkspace>,
    ) -> std::io::Result<()> {
        self.insert_session(SessionRecord {
            id,
            updated_at: now,
            origin,
            workspace,
            ..SessionRecord::default()
        })
    }

    /// Create a session with explicit Router/Worker role, root binding, and
    /// immutable workspace access mode.
    #[expect(
        clippy::too_many_arguments,
        reason = "explicit Router/Worker session constructor persists all immutable creation-time fields in one atomic write"
    )]
    pub fn create_session_with_role(
        &self,
        id: String,
        now: u64,
        origin: SessionOrigin,
        workspace: Option<SessionWorkspace>,
        role: SessionRole,
        root_session_id: Option<String>,
        access_mode: WorkAccessMode,
    ) -> std::io::Result<()> {
        self.insert_session(SessionRecord {
            id,
            updated_at: now,
            origin,
            workspace,
            role,
            root_session_id,
            access_mode,
            ..SessionRecord::default()
        })
    }

    /// All durable Worker sessions owned by `root_id`, ordered by `updated_at`
    /// descending (matching the underlying session index order).
    #[must_use]
    pub fn child_sessions(&self, root_id: &str) -> Vec<SessionRecord> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .index
            .sessions
            .iter()
            .filter(|rec| {
                rec.role == SessionRole::Worker
                    && rec.root_session_id.as_deref() == Some(root_id)
            })
            .cloned()
            .collect()
    }

    /// Sorted IDs of all durable Worker sessions owned by `root_id`, avoiding
    /// cloning full [`SessionRecord`] histories on hot projection paths.
    #[must_use]
    pub fn child_session_ids(&self, root_id: &str) -> Vec<String> {
        let mut ids: Vec<String> = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .index
            .sessions
            .iter()
            .filter(|rec| {
                rec.role == SessionRole::Worker
                    && rec.root_session_id.as_deref() == Some(root_id)
            })
            .map(|rec| rec.id.clone())
            .collect();
        ids.sort();
        ids
    }

    /// Finds the first durable Worker session owned by `root_id` (in index
    /// order) whose `WorkContract` tracks `object_id`, returning `(child_id,
    /// tracked_object, confirmed_facts)` without cloning sibling `messages` or
    /// histories.
    #[must_use]
    #[expect(
        clippy::type_complexity,
        reason = "preserves the explicit 3-tuple child object projection signature for callers"
    )]
    pub fn find_child_tracked_object(
        &self,
        root_id: &str,
        object_id: &str,
    ) -> Option<(String, TrackedObject, Vec<(String, String)>)> {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let found = inner
            .index
            .sessions
            .iter()
            .filter(|rec| {
                rec.role == SessionRole::Worker
                    && rec.root_session_id.as_deref() == Some(root_id)
            })
            .find_map(|child| {
                let wc = child.work_contract.as_ref()?;
                let obj = wc.find_object(object_id)?;
                let facts = wc
                    .confirmed_facts_for(object_id)
                    .into_iter()
                    .collect::<Vec<_>>();
                Some((child.id.clone(), obj.clone(), facts))
            });
        drop(inner);
        found
    }

    /// Returns lightweight deletion summaries for all durable Worker sessions
    /// owned by `root_id` without cloning full `messages` or event vectors.
    #[must_use]
    pub fn child_delete_summaries(
        &self,
        root_id: &str,
    ) -> Vec<ChildDeleteSummary> {
        let inner = self
            .inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let summaries = inner
            .index
            .sessions
            .iter()
            .filter(|rec| {
                rec.role == SessionRole::Worker
                    && rec.root_session_id.as_deref() == Some(root_id)
            })
            .map(|child| {
                let mut artifact_ids = Vec::new();
                let mut submission_ids =
                    Vec::with_capacity(child.delivery_commits.len());
                for commit in &child.delivery_commits {
                    artifact_ids.extend(commit.artifact_ids.iter().cloned());
                    submission_ids.push(commit.submission_id.clone());
                }
                ChildDeleteSummary {
                    id: child.id.clone(),
                    is_busy: child.status.is_busy(),
                    artifact_ids,
                    submission_ids,
                }
            })
            .collect();
        drop(inner);
        summaries
    }

    /// Persist origin/workspace metadata on an existing session.
    pub fn set_session_origin_workspace(
        &self,
        id: &str,
        origin: SessionOrigin,
        workspace: Option<SessionWorkspace>,
    ) -> std::io::Result<()> {
        let mut inner = self.lock_inner();
        let record = inner.index.get_mut(id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {id} not found"),
            )
        })?;
        record.origin = origin;
        record.workspace = workspace;
        let saved = self.persist_session_locked(&inner, id);
        drop(inner);
        saved
    }

    /// Persist the active versioned work contract for a session and optionally
    /// record its revision for a specific submission.
    pub fn set_session_work_contract(
        &self,
        id: &str,
        contract: WorkContract,
        submission_id: Option<&str>,
    ) -> std::io::Result<()> {
        let mut inner = self.lock_inner();
        let record = inner.index.get_mut(id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {id} not found"),
            )
        })?;
        if let Some(sub_id) = submission_id {
            record
                .submission_revisions
                .insert(sub_id.to_owned(), contract.revision);
        }
        record.work_contract = Some(contract);
        let saved = self.persist_session_locked(&inner, id);
        drop(inner);
        saved
    }

    /// Record the capability predicate for a worker. `None` clears it.
    ///
    /// An empty session gains a contract only when a capability is declared.
    /// Existing deliverables stay as they are.
    pub fn note_goal_capability(
        &self,
        id: &str,
        capability: Option<&str>,
    ) -> std::io::Result<()> {
        let cleaned = capability.map(str::trim).filter(|name| !name.is_empty());
        let mut inner = self.lock_inner();
        let record = inner.index.get_mut(id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {id} not found"),
            )
        })?;
        match (record.work_contract.as_mut(), cleaned) {
            (Some(contract), capability) => {
                contract.goal_capability = capability.map(str::to_owned);
            }
            (None, Some(name)) => {
                record.work_contract = Some(WorkContract {
                    goal_capability: Some(name.to_owned()),
                    ..WorkContract::default()
                });
            }
            (None, None) => return Ok(()),
        }
        let saved = self.persist_session_locked(&inner, id);
        drop(inner);
        saved
    }

    /// Record the contract revision for an auxiliary submission (such as an
    /// explicit override delivery or conversation auto-import) without changing
    /// the session's active `work_contract`.
    pub fn record_submission_revision(
        &self,
        id: &str,
        submission_id: &str,
        revision: u32,
    ) -> std::io::Result<()> {
        let mut inner = self.lock_inner();
        let record = inner.index.get_mut(id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {id} not found"),
            )
        })?;
        record
            .submission_revisions
            .insert(submission_id.to_owned(), revision);
        let saved = self.persist_session_locked(&inner, id);
        drop(inner);
        saved
    }

    /// Persist a submission outcome directly (for example after an explicit
    /// user override completes a previously partial work revision).
    pub fn set_submission_outcome(
        &self,
        id: &str,
        submission_id: &str,
        outcome: SubmissionOutcome,
    ) -> std::io::Result<()> {
        let mut inner = self.lock_inner();
        let record = inner.index.get_mut(id).ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {id} not found"),
            )
        })?;
        record
            .submission_outcomes
            .insert(submission_id.to_owned(), outcome);
        let saved = self.persist_session_locked(&inner, id);
        drop(inner);
        saved
    }

    /// Atomically settle a durably-failed session when a user cancel arrives
    /// during the host's deferred-terminal window: preserves any parked
    /// `pending_cards` (returning `TurnState::WaitingForUser` for a `Router`
    /// with parked cards, otherwise `TurnState::Stopped`), marks `submission_id`
    /// `Aborted` if unset or `Failed`, and rolls back both mutations on I/O error.
    pub fn settle_deferred_error_cancel(
        &self,
        id: &str,
        submission_id: Option<&str>,
    ) -> std::io::Result<Option<TurnState>> {
        let mut inner = self.lock_inner();
        let Some(record) = inner.index.get_mut(id) else {
            return Ok(None);
        };
        if !matches!(record.status, TurnState::Error { .. }) {
            return Ok(None);
        }
        let next_status = if record.role == SessionRole::Router
            && !record.pending_cards.is_empty()
        {
            TurnState::WaitingForUser
        } else {
            TurnState::Stopped
        };
        let prev_status = record.status.clone();
        let prev_updated = record.updated_at;
        let prev_outcome = submission_id.and_then(|sub| {
            matches!(
                record.submission_outcomes.get(sub),
                None | Some(SubmissionOutcome::Failed { .. })
            )
            .then(|| {
                (
                    sub.to_owned(),
                    record
                        .submission_outcomes
                        .insert(sub.to_owned(), SubmissionOutcome::Aborted),
                )
            })
        });
        record.status = next_status.clone();
        record.updated_at = now_ms();
        if let Err(error) = self.persist_session_locked(&inner, id) {
            if let Some(record) = inner.index.get_mut(id) {
                record.status = prev_status;
                record.updated_at = prev_updated;
                if let Some((sub, prior)) = prev_outcome {
                    match prior {
                        Some(old) => {
                            record.submission_outcomes.insert(sub, old);
                        }
                        None => {
                            record.submission_outcomes.remove(&sub);
                        }
                    }
                }
            }
            drop(inner);
            return Err(error);
        }
        drop(inner);
        Ok(Some(next_status))
    }

    /// Insert or replace one durable session record.
    pub fn insert_session(&self, record: SessionRecord) -> std::io::Result<()> {
        let session_id = record.id.clone();
        let mut inner = self.lock_inner();
        inner.index.upsert(record);
        let saved = self.compact_session_locked(&inner, &session_id);
        drop(inner);
        saved
    }

    /// Appends sidecar telemetry entries (e.g. auto-title LLM calls bound to `T#1`)
    /// onto one persisted session and flushes the session ledger atomically.
    pub fn append_session_telemetry(
        &self,
        id: &str,
        entries: Vec<crate::InvocationTelemetryRecord>,
    ) -> std::io::Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        let mut inner = self.lock_inner();
        let prev = {
            let record = inner.index.get_mut(id).ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("session {id} not found"),
                )
            })?;
            let prev = record.telemetry.clone();
            record.append_telemetry(entries.clone());
            prev
        };
        let saved = crate::session::SessionIndex::append_session_telemetry(
            &self.root, id, entries,
        );
        if saved.is_ok() {
            self.note_direct_append_locked(&inner, id);
        } else if let Some(record) = inner.index.get_mut(id) {
            record.telemetry = prev;
        }
        drop(inner);
        saved
    }

    /// Update the durable title of one session.
    ///
    /// Titles are UI-facing metadata but live in the structured history too, so
    /// an index rebuild can restore the model-generated title instead of a
    /// fallback.
    pub fn set_session_title(
        &self,
        id: &str,
        title: String,
        titled: bool,
    ) -> std::io::Result<()> {
        let mut inner = self.lock_inner();
        let (prev_title, prev_titled, prev_snapshots) = {
            let record = inner.index.get_mut(id).ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("session {id} not found"),
                )
            })?;
            let prev_title = record.title.clone();
            let prev_titled = record.titled;
            let prev_snapshots: Vec<String> = record
                .delivery_commits
                .iter()
                .map(|commit| commit.origin_title_snapshot.clone())
                .collect();
            for commit in &mut record.delivery_commits {
                commit.origin_title_snapshot.clone_from(&title);
            }
            record.title = title;
            record.titled = titled;
            (prev_title, prev_titled, prev_snapshots)
        };
        let saved = self.persist_session_locked(&inner, id);
        if let Err(error) = saved {
            if let Some(record) = inner.index.get_mut(id) {
                record.title = prev_title;
                record.titled = prev_titled;
                for (commit, prev) in
                    record.delivery_commits.iter_mut().zip(prev_snapshots)
                {
                    commit.origin_title_snapshot = prev;
                }
            }
            return Err(error);
        }
        drop(inner);
        Ok(())
    }

    /// Persist the canonical non-secret `last_route_key` for one session
    /// without altering `updated_at`, rolling back in-memory state if disk
    /// persistence fails.
    pub fn set_session_last_route_key(
        &self,
        id: &str,
        last_route_key: Option<String>,
    ) -> std::io::Result<()> {
        let mut inner = self.lock_inner();
        let prev = {
            let record = inner.index.get_mut(id).ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("session {id} not found"),
                )
            })?;
            if record.last_route_key == last_route_key {
                return Ok(());
            }
            let prev = record.last_route_key.clone();
            record.last_route_key = last_route_key;
            prev
        };
        let saved = self.persist_session_locked(&inner, id);
        if let Err(error) = saved {
            if let Some(record) = inner.index.get_mut(id) {
                record.last_route_key = prev;
            }
            return Err(error);
        }
        drop(inner);
        Ok(())
    }

    /// Persist the optional root-session `matter_id` binding for dialogue
    /// memory filtering without altering `updated_at`, rolling back in-memory
    /// state if disk persistence fails. Hidden `SessionRole::Worker` sessions
    /// are rejected.
    pub fn set_session_matter_id(
        &self,
        id: &str,
        matter_id: Option<String>,
    ) -> std::io::Result<()> {
        if let Some(ref mid) = matter_id
            && (mid.trim().is_empty()
                || mid.trim() != mid
                || mid.contains('\0'))
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid matter_id",
            ));
        }
        let mut inner = self.lock_inner();
        let prev = {
            let record = inner.index.get_mut(id).ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("session {id} not found"),
                )
            })?;
            if record.role == SessionRole::Worker {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "cannot bind matter_id on worker session",
                ));
            }
            if record.matter_id == matter_id {
                return Ok(());
            }
            let prev = record.matter_id.clone();
            record.matter_id = matter_id;
            prev
        };
        let saved = self.persist_session_locked(&inner, id);
        if let Err(error) = saved {
            if let Some(record) = inner.index.get_mut(id) {
                record.matter_id = prev;
            }
            return Err(error);
        }
        drop(inner);
        Ok(())
    }

    /// Persist the explicitly chosen root-session `permission_mode` without
    /// altering `updated_at`, rolling back in-memory state if disk persistence
    /// fails. Hidden `SessionRole::Worker` sessions are rejected.
    pub fn set_session_permission_mode(
        &self,
        id: &str,
        mode: crate::session::PermissionMode,
    ) -> std::io::Result<()> {
        let normalized = mode.normalized();
        let mut inner = self.lock_inner();
        let prev = {
            let record = inner.index.get_mut(id).ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("session {id} not found"),
                )
            })?;
            if record.role == SessionRole::Worker {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "cannot set permission_mode on worker session",
                ));
            }
            if record.permission_mode.normalized() == normalized {
                return Ok(());
            }
            let prev = record.permission_mode;
            record.permission_mode = normalized;
            prev
        };
        let saved = self.persist_session_locked(&inner, id);
        if let Err(error) = saved {
            if let Some(record) = inner.index.get_mut(id) {
                record.permission_mode = prev;
            }
            return Err(error);
        }
        drop(inner);
        Ok(())
    }

    /// Persist the user-pinned flag for one session without altering its
    /// activity timestamp (`updated_at`), rolling back in-memory state if disk
    /// persistence fails.
    pub fn set_session_pinned(
        &self,
        id: &str,
        pinned: bool,
    ) -> std::io::Result<()> {
        let mut inner = self.lock_inner();
        let prev = {
            let record = inner.index.get_mut(id).ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("session {id} not found"),
                )
            })?;
            let prev = record.pinned;
            record.pinned = pinned;
            prev
        };
        let saved = self.persist_session_locked(&inner, id);
        if let Err(error) = saved {
            if let Some(record) = inner.index.get_mut(id) {
                record.pinned = prev;
            }
            return Err(error);
        }
        drop(inner);
        Ok(())
    }

    /// Persist the user-archived flag for one session without altering its
    /// activity timestamp (`updated_at`), rolling back in-memory state if disk
    /// persistence fails.
    pub fn set_session_archived(
        &self,
        id: &str,
        archived: bool,
    ) -> std::io::Result<()> {
        let mut inner = self.lock_inner();
        let prev = {
            let record = inner.index.get_mut(id).ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("session {id} not found"),
                )
            })?;
            let prev = record.archived;
            record.archived = archived;
            prev
        };
        let saved =
            self.persist_archive_transition_locked(&inner, id, prev, archived);
        if let Err(error) = saved {
            if let Some(record) = inner.index.get_mut(id) {
                record.archived = prev;
            }
            return Err(error);
        }
        drop(inner);
        Ok(())
    }

    /// Persist one host-derived delivery commit. Repeated calls with the same
    /// commit are idempotent; a different commit for the same submission
    /// replaces the previous receipt set.
    pub fn record_delivery_commit(
        &self,
        commit: &DeliveryCommit,
    ) -> std::io::Result<()> {
        let mut inner = self.lock_inner();
        let record =
            inner.index.get_mut(&commit.session_id).ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    format!("session {} not found", commit.session_id),
                )
            })?;
        if record
            .delivery_commits
            .iter()
            .any(|existing| existing == commit)
        {
            return Ok(());
        }
        let previous = record.delivery_commits.clone();
        record
            .delivery_commits
            .retain(|existing| existing.submission_id != commit.submission_id);
        record.delivery_commits.push(commit.clone());
        let saved = self.persist_session_locked(&inner, &commit.session_id);
        if let Err(error) = saved {
            if let Some(record) = inner.index.get_mut(&commit.session_id) {
                record.delivery_commits = previous;
            }
            return Err(error);
        }
        drop(inner);
        Ok(())
    }

    /// Appends one message to a session's model history without running a
    /// turn. A message whose id is already present is not added twice
    /// (`Ok(false)`). While the session is running a turn it is refused with
    /// `WouldBlock`, so the message never lands inside a reply being written.
    /// The append is rolled back if the index cannot be saved.
    pub fn append_message(
        &self,
        session_id: &str,
        message: Message,
    ) -> std::io::Result<bool> {
        self.append_message_with_scope(session_id, message, None)
    }

    /// Appends a standalone message and, when `context_scope` is provided,
    /// atomically records its canonical scope attribution in
    /// `SessionRecord::turn_context_scopes` so later scoped turns can see it
    /// only within the matching scope.
    pub fn append_message_with_scope(
        &self,
        session_id: &str,
        message: Message,
        context_scope: Option<&str>,
    ) -> std::io::Result<bool> {
        let mut inner = self.lock_inner();
        let Some(record) = inner.index.get_mut(session_id) else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("session {session_id} not found"),
            ));
        };
        if record.status == TurnState::Running {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "session is running a turn",
            ));
        }
        if record
            .messages
            .iter()
            .any(|existing| existing.id == message.id)
        {
            return Ok(false);
        }
        let normalized_scope = context_scope
            .map(str::trim)
            .filter(|scope| !scope.is_empty())
            .map(str::to_owned);
        let scope_key = message
            .turn_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .unwrap_or(message.id.as_str())
            .to_owned();
        let previous_scope = normalized_scope.as_ref().and_then(|scope| {
            record
                .turn_context_scopes
                .insert(scope_key.clone(), scope.clone())
        });
        record.messages.push(message.clone());
        let saved = if normalized_scope.is_some() {
            self.persist_session_locked(&inner, session_id)
        } else {
            let res = crate::session::SessionIndex::append_session_message(
                &self.root, session_id, &message,
            );
            if res.is_ok() {
                self.note_direct_append_locked(&inner, session_id);
            }
            res
        };
        if let Err(error) = saved {
            if let Some(record) = inner.index.get_mut(session_id) {
                record.messages.pop();
                if normalized_scope.is_some() {
                    if let Some(prev) = previous_scope {
                        record.turn_context_scopes.insert(scope_key, prev);
                    } else {
                        record.turn_context_scopes.remove(&scope_key);
                    }
                }
            }
            return Err(error);
        }
        drop(inner);
        Ok(true)
    }

    pub fn remove_session(&self, id: &str) -> std::io::Result<bool> {
        let mut inner = self.lock_inner();
        if inner.finalizing.contains(id) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "delivery is being finalized",
            ));
        }
        let before = inner.index.clone();
        let removed = inner.index.remove(id).is_some();
        if removed
            && let Err(error) = crate::session::SessionIndex::remove_session_log(
                &self.root,
                id,
                inner.index.active.as_deref(),
            )
        {
            // A failed delete is not a source-deletion confirmation, and a
            // later unrelated save must not silently complete it.
            inner.index = before;
            return Err(error);
        }
        if removed {
            self.clear_session_cursor(id);
        }
        if let Some(fence) = inner.fences.remove(id) {
            fence.cancel_active();
        }
        drop(inner);
        Ok(removed)
    }

    /// Clears all durable pending Router follow-up queues and staged pending
    /// card resolutions across sessions on a service/account switch boundary
    /// so re-login or destination confirmation never auto-revives stale work.
    pub fn clear_all_pending_service_switch_queues(
        &self,
    ) -> std::io::Result<usize> {
        let mut inner = self.lock_inner();
        let target_ids: Vec<String> = inner
            .index
            .sessions
            .iter()
            .filter(|rec| {
                !rec.pending_router_followups.is_empty()
                    || rec.pending_card_resolution.is_some()
                    || !rec.pending_card_resolutions.is_empty()
            })
            .map(|rec| rec.id.clone())
            .collect();
        let mut cleared = 0usize;
        for id in target_ids {
            let Some(record) = inner.index.get_mut(&id) else {
                continue;
            };
            let prev_followups =
                std::mem::take(&mut record.pending_router_followups);
            let prev_single = record.pending_card_resolution.take();
            let prev_multi =
                std::mem::take(&mut record.pending_card_resolutions);
            if let Err(error) = self.persist_session_locked(&inner, &id) {
                if let Some(record) = inner.index.get_mut(&id) {
                    record.pending_router_followups = prev_followups;
                    record.pending_card_resolution = prev_single;
                    record.pending_card_resolutions = prev_multi;
                }
                drop(inner);
                return Err(error);
            }
            cleared += 1;
        }
        drop(inner);
        Ok(cleared)
    }
}
