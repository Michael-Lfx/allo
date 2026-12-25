//! Session listing, creation, active selection, metadata updates (rename/pin/archive), workspace validation, and local full-text search.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::Ordering;

use flowy_agent_core::{
    AcceptanceQueue, BranchHeartbeat, MessageSource, PendingRouterFollowup,
    SessionOrigin, SessionRecord, SessionRole, TurnScope, WorkAccessMode,
};

use super::observer::{
    self, ensure_engine_session, extract_session_preview, persist_index,
};
use super::router::{
    ChildLiveView, ChildWorkState, build_child_works_from_records,
    live_lines_verification_passed, space_state,
};
use super::{
    AgentHandle, AgentRuntime, AgentUpdate, AgentWorkspace, ChatHistoryAnchor,
    ChatHistoryRowKind, ChatLine, FoldSectionOutcome, FoldState,
    FollowupScopeBlockReason, MessageSearchHit, PreciseSearchResults,
    PrimaryRouterStatus, SessionSearchHit, SessionSummary, TITLE_MAX_CHARS,
    TurnStatus, WorkSearchHit, lock, log_storage_io_error, title,
};

impl AgentHandle {
    pub fn list_sessions(&self) -> Vec<SessionSummary> {
        let (persisted_modes, effective_modes) = self.permission_indexes();
        let live = lock(&self.inner.state.live);
        let mut rows: Vec<SessionSummary> = live
            .iter()
            .filter(|(_, session)| session.role != SessionRole::Worker)
            .map(|(id, session)| SessionSummary {
                id: id.clone(),
                title: session.title.clone(),
                updated_at: session.updated_at,
                project_id: session.legacy_project_id(),
                workspace_root: session.bound_workspace_root(),
                pinned: session.pinned,
                archived: session.archived,
                permission_mode: persisted_modes
                    .get(id)
                    .copied()
                    .unwrap_or(flowy_agent_core::PermissionMode::Auto),
                effective_permission_mode: effective_modes
                    .get(id)
                    .copied()
                    .unwrap_or(flowy_agent_core::PermissionMode::Auto),
            })
            .collect();
        drop(live);
        rows.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
        });
        rows
    }

    /// Manually rename a session, persisting atomically to both `history.json`
    /// and `index.json` (rolling back on error) and locking out any subsequent
    /// automatic title overwrite. Direct metadata mutation on hidden internal
    /// `SessionRole::Worker` sessions is rejected.
    pub fn rename_session(
        &self,
        session_id: &str,
        new_title: &str,
    ) -> Result<(), &'static str> {
        let cleaned = title::clamp_manual_title(new_title, TITLE_MAX_CHARS);
        if cleaned.is_empty() {
            return Err("chat.rename_empty");
        }
        let _dispatch = lock(&self.inner.state.dispatch);
        let engine = lock(&self.inner.engine)
            .clone()
            .ok_or("notice.agent_failed")?;
        let previous = lock(&self.inner.state.live)
            .get(session_id)
            .map(|session| {
                if session.role == SessionRole::Worker {
                    return Err("notice.agent_failed");
                }
                session.title_signal.cancel();
                Ok((
                    session.title.clone(),
                    session.titled,
                    session.auto_title_pending,
                    session.auto_title_in_flight,
                ))
            })
            .ok_or("notice.session_storage_failed")??;
        ensure_engine_session(&engine, session_id)
            .and_then(|()| {
                engine.set_session_title(session_id, cleaned.clone(), true)
            })
            .map_err(|error| {
                log_storage_io_error(
                    "rename session",
                    &flowy_agent_core::SessionIndex::path(
                        &self.inner.state.root,
                    ),
                    &error,
                );
                self.inner.state.report_storage_error();
                "notice.session_storage_failed"
            })?;
        if let Some(session) = lock(&self.inner.state.live).get_mut(session_id)
        {
            session.title = cleaned;
            session.titled = true;
            session.auto_title_pending = false;
            session.auto_title_in_flight = false;
        }
        if let Err(err) = persist_index(&self.inner.state) {
            let (old_title, old_titled, old_pending, old_in_flight) = previous;
            if let Some(session) =
                lock(&self.inner.state.live).get_mut(session_id)
            {
                session.title.clone_from(&old_title);
                session.titled = old_titled;
                session.auto_title_pending = old_pending;
                session.auto_title_in_flight = old_in_flight;
            }
            let _ = engine.set_session_title(session_id, old_title, old_titled);
            self.inner.state.report_storage_error();
            return Err(err);
        }
        observer::sync_artifact_title(&self.inner.state, &engine, session_id);
        self.inner.state.push_update(AgentUpdate::Session {
            id: session_id.to_owned(),
        });
        self.inner.state.push_update(AgentUpdate::Sessions);
        Ok(())
    }

    /// Returns persisted and process-local permission modes for one session.
    ///
    /// Missing records and unknown persisted values are `Auto`.
    #[must_use]
    pub fn session_permission_view(
        &self,
        session_id: &str,
    ) -> (
        flowy_agent_core::PermissionMode,
        flowy_agent_core::PermissionMode,
    ) {
        let persisted = lock(&self.inner.engine)
            .as_ref()
            .and_then(|engine| {
                engine.with_session(session_id, |record| {
                    record.permission_mode.normalized()
                })
            })
            .unwrap_or(flowy_agent_core::PermissionMode::Auto);
        (
            persisted,
            self.inner.state.effective_permission_mode(session_id),
        )
    }

    pub(super) fn permission_indexes(
        &self,
    ) -> (
        HashMap<String, flowy_agent_core::PermissionMode>,
        HashMap<String, flowy_agent_core::PermissionMode>,
    ) {
        let engine = lock(&self.inner.engine).clone();
        self.permission_indexes_from(engine.as_deref())
    }

    pub(super) fn permission_indexes_from(
        &self,
        engine: Option<&flowy_agent_core::Engine>,
    ) -> (
        HashMap<String, flowy_agent_core::PermissionMode>,
        HashMap<String, flowy_agent_core::PermissionMode>,
    ) {
        let persisted = engine.map_or_default(|engine| {
            engine.with_sessions(|records| {
                records
                    .iter()
                    .filter_map(|record| {
                        let mode = record.permission_mode.normalized();
                        mode.is_full_access().then(|| (record.id.clone(), mode))
                    })
                    .collect()
            })
        });
        let effective = lock(&self.inner.state.session_permissions)
            .iter()
            .filter_map(|(id, runtime)| {
                let mode = runtime.effective_mode.normalized();
                mode.is_full_access().then(|| (id.clone(), mode))
            })
            .collect();
        (persisted, effective)
    }

    /// Returns the live process-local effective permission mode for one root
    /// session (restored at startup, cleared on service switch or sign-out).
    #[must_use]
    pub fn session_effective_permission_mode(
        &self,
        root_session_id: &str,
    ) -> flowy_agent_core::PermissionMode {
        self.inner.state.effective_permission_mode(root_session_id)
    }

    /// Returns the monotonic permission epoch for one root session.
    #[must_use]
    pub fn session_permission_epoch(&self, root_session_id: &str) -> u64 {
        self.inner.state.permission_epoch(root_session_id)
    }

    /// Updates the permission mode on a root session (`Router` or `Standard`).
    ///
    /// Tightening to `Auto` takes effect immediately in memory, bumps
    /// `permission_epoch`, revokes ephemeral grants and external folder grants
    /// for the root and all child Workers while preserving `denied_tool_turns`
    /// and pending cards. Escalating to `FullAccess` takes effect only after
    /// durable metadata persistence succeeds.
    pub fn set_session_permission_mode(
        &self,
        session_id: &str,
        mode: flowy_agent_core::PermissionMode,
    ) -> Result<flowy_agent_core::PermissionMode, &'static str> {
        let normalized = mode.normalized();
        let _dispatch = lock(&self.inner.state.dispatch);
        let engine = lock(&self.inner.engine)
            .clone()
            .ok_or("notice.agent_failed")?;
        let child_ids: Vec<String> = {
            let live = lock(&self.inner.state.live);
            let Some(session) = live.get(session_id) else {
                return Err("notice.session_storage_failed");
            };
            if session.role == SessionRole::Worker {
                return Err("notice.agent_failed");
            }
            live.iter()
                .filter(|(_, child)| {
                    child.root_session_id.as_deref() == Some(session_id)
                })
                .map(|(id, _)| id.clone())
                .collect()
        };

        if !normalized.is_full_access() {
            self.inner
                .state
                .set_runtime_permission_mode(session_id, normalized);
            self.inner
                .state
                .approvals
                .revoke_ephemeral_grants(session_id, &child_ids);
            let persist_res = ensure_engine_session(&engine, session_id)
                .and_then(|()| {
                    engine.set_session_permission_mode(session_id, normalized)
                });
            self.inner.state.push_update(AgentUpdate::Session {
                id: session_id.to_owned(),
            });
            self.inner.state.push_update(AgentUpdate::Sessions);
            if let Err(error) = persist_res {
                log_storage_io_error(
                    "set session permission mode",
                    &flowy_agent_core::SessionIndex::path(
                        &self.inner.state.root,
                    ),
                    &error,
                );
                self.inner.state.report_storage_error();
                return Err("notice.session_storage_failed");
            }
            return Ok(normalized);
        }

        ensure_engine_session(&engine, session_id)
            .and_then(|()| {
                engine.set_session_permission_mode(session_id, normalized)
            })
            .map_err(|error| {
                log_storage_io_error(
                    "set session permission mode",
                    &flowy_agent_core::SessionIndex::path(
                        &self.inner.state.root,
                    ),
                    &error,
                );
                self.inner.state.report_storage_error();
                "notice.session_storage_failed"
            })?;
        self.inner
            .state
            .set_runtime_permission_mode(session_id, normalized);
        self.inner.state.push_update(AgentUpdate::Session {
            id: session_id.to_owned(),
        });
        self.inner.state.push_update(AgentUpdate::Sessions);
        Ok(normalized)
    }

    /// Pin or unpin a session durably across both `history.json` and
    /// `index.json` (rolling back on error) without changing its activity
    /// timestamp. Direct metadata mutation on hidden internal
    /// `SessionRole::Worker` sessions is rejected.
    pub fn set_session_pinned(
        &self,
        session_id: &str,
        pinned: bool,
    ) -> Result<(), &'static str> {
        let _dispatch = lock(&self.inner.state.dispatch);
        let engine = lock(&self.inner.engine)
            .clone()
            .ok_or("notice.agent_failed")?;
        let old_pinned = lock(&self.inner.state.live)
            .get(session_id)
            .map(|session| {
                if session.role == SessionRole::Worker {
                    return Err("notice.agent_failed");
                }
                Ok(session.pinned)
            })
            .ok_or("notice.session_storage_failed")??;
        ensure_engine_session(&engine, session_id)
            .and_then(|()| engine.set_session_pinned(session_id, pinned))
            .map_err(|error| {
                log_storage_io_error(
                    "set session pinned",
                    &flowy_agent_core::SessionIndex::path(
                        &self.inner.state.root,
                    ),
                    &error,
                );
                self.inner.state.report_storage_error();
                "notice.session_storage_failed"
            })?;
        if let Some(session) = lock(&self.inner.state.live).get_mut(session_id)
        {
            session.pinned = pinned;
        }
        if let Err(err) = persist_index(&self.inner.state) {
            if let Some(session) =
                lock(&self.inner.state.live).get_mut(session_id)
            {
                session.pinned = old_pinned;
            }
            let _ = engine.set_session_pinned(session_id, old_pinned);
            self.inner.state.report_storage_error();
            return Err(err);
        }
        self.inner.state.push_update(AgentUpdate::Session {
            id: session_id.to_owned(),
        });
        self.inner.state.push_update(AgentUpdate::Sessions);
        Ok(())
    }

    /// Snapshot of session IDs currently holding non-terminal receipts in
    /// `AcceptanceQueue` (loaded once per scan to avoid O(N) disk reads).
    pub(super) fn pending_receipt_session_ids(&self) -> BTreeSet<String> {
        AcceptanceQueue::new(self.inner.state.root.clone())
            .all()
            .unwrap_or_default()
            .into_iter()
            .filter(|receipt| {
                receipt.completed_at_ms.is_none()
                    && !receipt.cancelled
                    && !receipt.dead
            })
            .filter_map(|receipt| {
                receipt.target_session_id.or(receipt.session_hint)
            })
            .collect()
    }

    /// Single source of truth for whether a root session or any member of its
    /// family currently has live, claimed, engine-active, queued-receipt,
    /// pending-followup, or router-inbox work in flight.
    pub(super) fn session_family_has_inflight_work(
        &self,
        engine: &flowy_agent_core::Engine,
        root_id: &str,
        family_ids: &BTreeSet<String>,
        pending_receipt_sessions: &BTreeSet<String>,
    ) -> bool {
        let has_pending_followups = engine
            .with_session(root_id, |rec| {
                !rec.pending_router_followups.is_empty()
            })
            .unwrap_or(false);
        if has_pending_followups {
            return true;
        }
        let any_live_busy = {
            let live = lock(&self.inner.state.live);
            family_ids.iter().any(|member| {
                live.get(member).is_some_and(|s| s.status.is_busy())
            })
        };
        if any_live_busy {
            return true;
        }
        let any_claimed = lock(&self.inner.state.active_claims)
            .values()
            .any(|claim| family_ids.contains(&claim.session_id));
        if any_claimed {
            return true;
        }
        if family_ids.iter().any(|member| engine.is_active(member)) {
            return true;
        }
        if family_ids
            .iter()
            .any(|member| pending_receipt_sessions.contains(member))
        {
            return true;
        }
        lock(&self.inner.state.router_inboxes)
            .get(root_id)
            .is_some_and(|inbox| {
                inbox.announcement_in_flight
                    || (self
                        .inner
                        .state
                        .autonomous_drain
                        .load(std::sync::atomic::Ordering::Acquire)
                        && (inbox.flush_scheduled || !inbox.events.is_empty()))
            })
    }

    /// Archive or unarchive a session durably across both `history.json` and
    /// `index.json` (rolling back on error) without deleting history or
    /// artifacts. Active/running sessions — including any Router whose child
    /// Workers are active, hold `active_claims`, or have non-terminal queued
    /// receipts — cannot be archived until settled so background workers and
    /// directory leases are never hidden from view. Direct metadata mutation on
    /// hidden internal `SessionRole::Worker` sessions is rejected.
    pub fn set_session_archived(
        &self,
        session_id: &str,
        archived: bool,
    ) -> Result<(), &'static str> {
        let _dispatch = lock(&self.inner.state.dispatch);
        let engine = lock(&self.inner.engine)
            .clone()
            .ok_or("notice.agent_failed")?;
        let mut family_ids: BTreeSet<String> =
            std::iter::once(session_id.to_owned())
                .chain(engine.child_session_ids(session_id))
                .collect();
        let old_archived = {
            let live = lock(&self.inner.state.live);
            let Some(session) = live.get(session_id) else {
                return Err("notice.session_storage_failed");
            };
            if session.role == SessionRole::Worker {
                return Err("notice.agent_failed");
            }
            let prev = session.archived;
            if archived {
                for (cid, child) in live.iter() {
                    if child.root_session_id.as_deref() == Some(session_id) {
                        family_ids.insert(cid.clone());
                    }
                }
            }
            drop(live);
            if archived {
                for member in &family_ids {
                    self.inner.settle_finishing_fence(&engine, member);
                }
                let pending_receipts = self.pending_receipt_session_ids();
                if self.session_family_has_inflight_work(
                    &engine,
                    session_id,
                    &family_ids,
                    &pending_receipts,
                ) {
                    return Err("notice.agent_busy");
                }
            }
            prev
        };
        ensure_engine_session(&engine, session_id)
            .and_then(|()| engine.set_session_archived(session_id, archived))
            .map_err(|error| {
                log_storage_io_error(
                    "set session archived",
                    &flowy_agent_core::SessionIndex::path(
                        &self.inner.state.root,
                    ),
                    &error,
                );
                self.inner.state.report_storage_error();
                "notice.session_storage_failed"
            })?;
        let cleared_active = if archived {
            let mut active = lock(&self.inner.state.active);
            if active.as_deref() == Some(session_id) {
                active.take()
            } else {
                None
            }
        } else {
            None
        };
        if let Some(session) = lock(&self.inner.state.live).get_mut(session_id)
        {
            session.archived = archived;
        }
        if let Err(err) = persist_index(&self.inner.state) {
            if let Some(session) =
                lock(&self.inner.state.live).get_mut(session_id)
            {
                session.archived = old_archived;
            }
            if let Some(prev_active) = cleared_active {
                *lock(&self.inner.state.active) = Some(prev_active);
            }
            let _ = engine.set_session_archived(session_id, old_archived);
            self.inner.state.report_storage_error();
            return Err(err);
        }
        self.inner.state.push_update(AgentUpdate::Session {
            id: session_id.to_owned(),
        });
        self.inner.state.push_update(AgentUpdate::Sessions);
        Ok(())
    }

    /// Zero-dependency in-memory search across redacted session titles and
    /// projected message lines. Empty queries return the most recent active
    /// top-level sessions (`Standard` and `Router`). Hidden internal
    /// `SessionRole::Worker` sessions are never returned directly: non-empty
    /// matches inside a Worker fold their redacted snippet and score into the
    /// owning top-level Router (deduplicated by `root_session_id`), while
    /// internal `SystemEvent` / `CardResume` control rows are skipped.
    #[must_use]
    pub fn search_sessions(
        &self,
        query: &str,
        limit: usize,
    ) -> Vec<SessionSearchHit> {
        self.search_sessions_excluding_roots(query, limit, &HashSet::new())
    }

    /// Variant of [`Self::search_sessions`] that skips top-level roots already
    /// covered by precise work/message hits, avoiding redundant scans of child
    /// Workers whose owning Router would be filtered out anyway.
    #[must_use]
    pub fn search_sessions_excluding_roots(
        &self,
        query: &str,
        limit: usize,
        excluded_roots: &HashSet<String>,
    ) -> Vec<SessionSearchHit> {
        if limit == 0 {
            return Vec::new();
        }
        self.inner
            .state
            .search_sessions_calls
            .fetch_add(1, Ordering::Relaxed);
        let tokens: Vec<String> = query
            .split_whitespace()
            .map(str::to_lowercase)
            .filter(|t| !t.is_empty())
            .collect();
        let full_query = tokens.join(" ");
        let live = lock(&self.inner.state.live);
        if tokens.is_empty() {
            let mut hits: Vec<SessionSearchHit> = live
                .iter()
                .filter(|(id, session)| {
                    session.role != SessionRole::Worker
                        && !session.archived
                        && !excluded_roots.contains(*id)
                })
                .map(|(id, session)| {
                    let project_id = session.legacy_project_id();
                    let workspace_root = session.bound_workspace_root();
                    let safe_title = title::redact_search_text(&session.title);
                    let score = if session.pinned { 20 } else { 10 };
                    let safe_preview =
                        extract_session_preview(&session.projection.lines)
                            .map(|text| title::redact_search_text(&text));
                    SessionSearchHit {
                        session_id: id.clone(),
                        title: safe_title,
                        project_id,
                        workspace_root,
                        updated_at: session.updated_at,
                        pinned: session.pinned,
                        archived: session.archived,
                        snippet: safe_preview,
                        score,
                    }
                })
                .collect();
            drop(live);
            hits.sort_by(|a, b| {
                b.score
                    .cmp(&a.score)
                    .then_with(|| b.updated_at.cmp(&a.updated_at))
            });
            hits.truncate(limit);
            return hits;
        }

        let has_uncovered_root = live.iter().any(|(id, session)| {
            session.role != SessionRole::Worker && !excluded_roots.contains(id)
        });
        if !has_uncovered_root {
            drop(live);
            return Vec::new();
        }

        let path_tokens: Vec<String> =
            tokens.iter().map(|tok| tok.replace('\\', "/")).collect();
        let path_full_query = full_query.replace('\\', "/");

        // `(hit, has_matched_snippet)` keyed by top-level session ID.
        let mut by_root: HashMap<String, (SessionSearchHit, bool)> =
            HashMap::new();

        // Pass 1: score visible top-level sessions (`Standard` | `Router`).
        for (id, session) in live.iter() {
            if session.role == SessionRole::Worker
                || excluded_roots.contains(id)
            {
                continue;
            }
            let project_id = session.legacy_project_id();
            let workspace_root = session.bound_workspace_root();
            let safe_title = title::redact_search_text(&session.title);
            let title_lower = safe_title.to_lowercase();
            let mut best_score = score_text_match(
                &title_lower,
                &tokens,
                &full_query,
                120,
                95,
                75,
                45,
            );
            if let Some(root) = workspace_root.as_deref() {
                let clean_root = crate::local_path::strip_verbatim_prefix(root);
                let ws_path_lower = clean_root
                    .to_string_lossy()
                    .replace('\\', "/")
                    .to_lowercase();
                let ws_path_score = score_text_match(
                    &ws_path_lower,
                    &path_tokens,
                    &path_full_query,
                    95,
                    80,
                    65,
                    35,
                );
                let ws_leaf_score = clean_root
                    .file_name()
                    .and_then(|name| name.to_str())
                    .map(str::to_lowercase)
                    .map_or(0, |leaf| {
                        score_text_match(
                            &leaf,
                            &path_tokens,
                            &path_full_query,
                            110,
                            90,
                            70,
                            40,
                        )
                    });
                best_score = best_score.max(ws_path_score).max(ws_leaf_score);
            }
            let (body_score, body_snippet) = score_projected_lines(
                &session.projection.lines,
                &title_lower,
                &tokens,
                best_score,
            );
            self.inner.state.search_lines_scanned.fetch_add(
                session.projection.lines.len() as u64,
                Ordering::Relaxed,
            );
            best_score = best_score.max(body_score);
            if best_score == 0 {
                continue;
            }
            if !session.archived {
                best_score += 10;
            }
            if session.pinned {
                best_score += 5;
            }
            let has_match_snippet = body_snippet.is_some();
            let snippet = body_snippet.or_else(|| {
                extract_session_preview(&session.projection.lines)
                    .map(|text| title::redact_search_text(&text))
            });
            by_root.insert(
                id.clone(),
                (
                    SessionSearchHit {
                        session_id: id.clone(),
                        title: safe_title,
                        project_id,
                        workspace_root,
                        updated_at: session.updated_at,
                        pinned: session.pinned,
                        archived: session.archived,
                        snippet,
                        score: best_score,
                    },
                    has_match_snippet,
                ),
            );
        }

        // Pass 2: fold hidden `Worker` body matches into their owning `Router`.
        for session in live.values() {
            if session.role != SessionRole::Worker {
                continue;
            }
            let Some(root_id) = session.root_session_id.as_deref() else {
                continue;
            };
            if excluded_roots.contains(root_id) {
                continue;
            }
            let Some(parent) = live.get(root_id) else {
                continue;
            };
            if parent.role == SessionRole::Worker {
                continue;
            }
            let parent_safe_title = title::redact_search_text(&parent.title);
            let parent_title_lower = parent_safe_title.to_lowercase();
            let (body_score, body_snippet) = score_projected_lines(
                &session.projection.lines,
                &parent_title_lower,
                &tokens,
                0,
            );
            self.inner.state.search_lines_scanned.fetch_add(
                session.projection.lines.len() as u64,
                Ordering::Relaxed,
            );
            if body_score == 0 {
                continue;
            }
            let mut folded_score = body_score;
            if !parent.archived {
                folded_score += 10;
            }
            if parent.pinned {
                folded_score += 5;
            }
            if let Some((existing, has_match)) = by_root.get_mut(root_id) {
                if folded_score > existing.score {
                    existing.score = folded_score;
                    if body_snippet.is_some() {
                        existing.snippet = body_snippet;
                        *has_match = true;
                    }
                } else if !*has_match && body_snippet.is_some() {
                    existing.snippet = body_snippet;
                    *has_match = true;
                }
                existing.updated_at =
                    existing.updated_at.max(session.updated_at);
            } else {
                let project_id = parent.legacy_project_id();
                let workspace_root = parent.bound_workspace_root();
                let snippet = body_snippet.or_else(|| {
                    extract_session_preview(&parent.projection.lines)
                        .map(|text| title::redact_search_text(&text))
                });
                by_root.insert(
                    root_id.to_owned(),
                    (
                        SessionSearchHit {
                            session_id: root_id.to_owned(),
                            title: parent_safe_title,
                            project_id,
                            workspace_root,
                            updated_at: parent
                                .updated_at
                                .max(session.updated_at),
                            pinned: parent.pinned,
                            archived: parent.archived,
                            snippet,
                            score: folded_score,
                        },
                        true,
                    ),
                );
            }
        }
        drop(live);
        let mut hits: Vec<SessionSearchHit> =
            by_root.into_values().map(|(hit, _)| hit).collect();
        hits.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
        });
        hits.truncate(limit);
        hits
    }

    /// Searches Works and individual messages without collapsing distinct
    /// targets onto their `root_session_id` (`D08` / `R06`).
    ///
    /// Keeps [`Self::search_sessions`] unchanged for legacy callers. Redacts
    /// titles, snippets, and object labels before matching; hides internal
    /// `SystemEvent` / `CardResume` / `Reminder` rows and control prefixes;
    /// never exposes internal `SessionOrigin::Home` sandbox paths.
    #[must_use]
    pub fn search_precise(
        &self,
        query: &str,
        work_limit: usize,
        message_limit: usize,
        state_labels: &[(ChildWorkState, &str)],
    ) -> PreciseSearchResults {
        self.inner
            .search_precise_with_scope(
                query,
                work_limit,
                message_limit,
                state_labels,
                None,
            )
            .results
    }
}

/// Optional host-enforced pre-truncation filter for Router `search_history`.
pub(in crate::handle) struct PreciseSearchScope<'a> {
    pub(in crate::handle) allowed_sessions: &'a HashSet<String>,
    pub(in crate::handle) required_scope_key: &'a str,
    pub(in crate::handle) exclude_submission_id: Option<&'a str>,
}

/// Host-scoped search result pairing matched hits with whether any projected
/// rows lacked a verifiable message ID and were omitted fail-closed.
pub(in crate::handle) struct ScopedPreciseSearchResults {
    pub(in crate::handle) results: PreciseSearchResults,
    pub(in crate::handle) omitted_unverified_id_rows: bool,
}

impl AgentRuntime {
    #[must_use]
    pub(in crate::handle) fn search_precise_with_scope(
        &self,
        query: &str,
        work_limit: usize,
        message_limit: usize,
        state_labels: &[(ChildWorkState, &str)],
        scope: Option<&PreciseSearchScope<'_>>,
    ) -> ScopedPreciseSearchResults {
        if work_limit == 0 && message_limit == 0 {
            return ScopedPreciseSearchResults {
                results: PreciseSearchResults::default(),
                omitted_unverified_id_rows: false,
            };
        }
        self.state
            .search_precise_calls
            .fetch_add(1, Ordering::Relaxed);
        let tokens: Vec<String> = query
            .split_whitespace()
            .map(str::to_lowercase)
            .filter(|tok| !tok.is_empty())
            .collect();
        let full_query = tokens.join(" ");
        let path_tokens: Vec<String> =
            tokens.iter().map(|tok| tok.replace('\\', "/")).collect();
        let path_full_query = full_query.replace('\\', "/");

        let state_labels_lower: Vec<(ChildWorkState, String)> = state_labels
            .iter()
            .filter_map(|&(state, label)| {
                let lowered = label.trim().to_lowercase();
                (!lowered.is_empty()).then_some((state, lowered))
            })
            .collect();

        let (any_state_standalone_match, token_can_match_state) =
            if !tokens.is_empty() && work_limit > 0 {
                precompute_state_match_capabilities(
                    &tokens,
                    &full_query,
                    &state_labels_lower,
                )
            } else {
                (false, Vec::new())
            };

        struct WorkerLiveSnap {
            root_session_id: String,
            status: TurnStatus,
            heartbeat: Option<BranchHeartbeat>,
            title: String,
            updated_at: u64,
            verified_passed: Option<bool>,
            workspace_root: Option<PathBuf>,
            body_score: u32,
            body_snippet: Option<String>,
            preview: Option<String>,
        }

        let query_tokens = PreciseQueryTokens {
            tokens: &tokens,
            full_query: &full_query,
            path_tokens: &path_tokens,
            path_full_query: &path_full_query,
            state_labels_lower: &state_labels_lower,
        };

        let mut valid_roots: HashSet<String> = HashSet::new();
        let mut worker_live: HashMap<String, WorkerLiveSnap> = HashMap::new();
        let mut candidates: Vec<CandidateMessage> = Vec::new();
        let mut candidate_sessions: HashSet<String> = HashSet::new();
        let mut unverified_id_sessions: HashSet<(String, String)> =
            HashSet::new();
        let store = self.state.artifact_store.get();

        // Keep `state.live` strictly lock-only (zero `fs::exists` / disk I/O
        // inside the mutex). Deletion-plan filtering runs immediately after drop.
        {
            let live = lock(&self.state.live);
            for (id, session) in live.iter() {
                if session.role != SessionRole::Worker
                    && scope.is_none_or(|s| s.allowed_sessions.contains(id))
                {
                    valid_roots.insert(id.clone());
                }
            }
            let empty_query_worker_ids: Option<HashSet<String>> = if tokens
                .is_empty()
                && work_limit > 0
            {
                let mut recent: Vec<(u64, &str)> = live
                    .iter()
                    .filter_map(|(id, session)| {
                        (session.role == SessionRole::Worker
                            && scope.is_none_or(|s| {
                                s.allowed_sessions.contains(id)
                            })
                            && session.root_session_id.as_deref().is_some_and(
                                |root_id| valid_roots.contains(root_id),
                            ))
                        .then_some((session.updated_at, id.as_str()))
                    })
                    .collect();
                let cap = work_limit.saturating_add(16);
                if recent.len() > cap {
                    recent.select_nth_unstable_by(cap, |a, b| {
                        b.0.cmp(&a.0).then_with(|| a.1.cmp(b.1))
                    });
                    recent.truncate(cap);
                }
                Some(recent.into_iter().map(|(_, id)| id.to_owned()).collect())
            } else {
                None
            };

            let mut scanned_lines = 0_u64;
            for (id, session) in live.iter() {
                if scope.is_some_and(|s| !s.allowed_sessions.contains(id)) {
                    continue;
                }
                if session.role == SessionRole::Worker {
                    let Some(root_id) = session.root_session_id.as_deref()
                    else {
                        continue;
                    };
                    if !valid_roots.contains(root_id) {
                        continue;
                    }
                    let check_worker = work_limit > 0
                        && empty_query_worker_ids
                            .as_ref()
                            .is_none_or(|keep| keep.contains(id));
                    let collect_messages =
                        !tokens.is_empty() && message_limit > 0;
                    if !check_worker && !collect_messages {
                        continue;
                    }
                    let safe_title = title::redact_search_text(&session.title);
                    if tokens.is_empty() {
                        if check_worker {
                            let preview = extract_session_preview(
                                &session.projection.lines,
                            )
                            .map(|text| title::redact_search_text(&text));
                            worker_live.insert(
                                id.clone(),
                                WorkerLiveSnap {
                                    root_session_id: root_id.to_owned(),
                                    status: session.status.clone(),
                                    heartbeat: session.heartbeat.clone(),
                                    title: session.title.clone(),
                                    updated_at: session.updated_at,
                                    verified_passed:
                                        live_lines_verification_passed(
                                            &session.projection.lines,
                                        ),
                                    workspace_root: session
                                        .bound_workspace_root(),
                                    body_score: 0,
                                    body_snippet: None,
                                    preview,
                                },
                            );
                        }
                        continue;
                    }

                    let title_lower = safe_title.to_lowercase();
                    scanned_lines += session.projection.lines.len() as u64;
                    let before_candidates = candidates.len();
                    let (body_score, body_snippet, saw_unverified_id_row) =
                        scan_worker_lines_fused(
                            &MessageScanSession {
                                session_id: id,
                                root_session_id: root_id,
                                work_id: Some(id),
                                session_title: &safe_title,
                                updated_at: session.updated_at,
                                lines: &session.projection.lines,
                                exclude_submission_id: scope
                                    .and_then(|s| s.exclude_submission_id),
                            },
                            &title_lower,
                            &query_tokens,
                            check_worker,
                            collect_messages,
                            &mut candidates,
                        );
                    if saw_unverified_id_row {
                        unverified_id_sessions
                            .insert((id.clone(), root_id.to_owned()));
                    }
                    if candidates.len() > before_candidates {
                        candidate_sessions.insert(id.clone());
                    }
                    if check_worker {
                        let workspace_root = session.bound_workspace_root();
                        let live_candidate = any_state_standalone_match
                            || body_score > 0
                            || session.title.is_empty()
                            || worker_live_fields_can_match(
                                &title_lower,
                                workspace_root.as_deref(),
                                &query_tokens,
                                &token_can_match_state,
                            );
                        if live_candidate {
                            let preview = extract_session_preview(
                                &session.projection.lines,
                            )
                            .map(|text| title::redact_search_text(&text));
                            worker_live.insert(
                                id.clone(),
                                WorkerLiveSnap {
                                    root_session_id: root_id.to_owned(),
                                    status: session.status.clone(),
                                    heartbeat: session.heartbeat.clone(),
                                    title: session.title.clone(),
                                    updated_at: session.updated_at,
                                    verified_passed:
                                        live_lines_verification_passed(
                                            &session.projection.lines,
                                        ),
                                    workspace_root,
                                    body_score,
                                    body_snippet,
                                    preview,
                                },
                            );
                        }
                    }
                } else if !tokens.is_empty()
                    && message_limit > 0
                    && valid_roots.contains(id)
                {
                    let safe_title = title::redact_search_text(&session.title);
                    scanned_lines += session.projection.lines.len() as u64;
                    let before = candidates.len();
                    if collect_message_candidates(
                        &MessageScanSession {
                            session_id: id,
                            root_session_id: id,
                            work_id: None,
                            session_title: &safe_title,
                            updated_at: session.updated_at,
                            lines: &session.projection.lines,
                            exclude_submission_id: scope
                                .and_then(|s| s.exclude_submission_id),
                        },
                        &query_tokens,
                        &mut candidates,
                    ) {
                        unverified_id_sessions.insert((id.clone(), id.clone()));
                    }
                    if candidates.len() > before {
                        candidate_sessions.insert(id.clone());
                    }
                }
            }
            drop(live);
            if scanned_lines > 0 {
                self.state
                    .search_lines_scanned
                    .fetch_add(scanned_lines, Ordering::Relaxed);
            }
        }

        let deleted_ids = if let Some(store) = store {
            self.state
                .search_deletion_plan_fs_checks
                .fetch_add(1, Ordering::Relaxed);
            store.active_deletion_plan_ids()
        } else {
            HashSet::new()
        };
        if !deleted_ids.is_empty() {
            valid_roots.retain(|id| !deleted_ids.contains(id));
            worker_live.retain(|id, snap| {
                !deleted_ids.contains(id)
                    && valid_roots.contains(&snap.root_session_id)
            });
            candidates.retain(|cand| {
                !deleted_ids.contains(&cand.session_id)
                    && valid_roots.contains(&cand.root_session_id)
            });
            candidate_sessions.retain(|id| !deleted_ids.contains(id));
            unverified_id_sessions.retain(|(sid, root_id)| {
                !deleted_ids.contains(sid) && valid_roots.contains(root_id)
            });
        }

        let mut work_hits: Vec<WorkSearchHit> = Vec::new();
        let mut hidden_ids: HashMap<String, HashSet<String>> = HashMap::new();
        let mut scoped_visibility: HashMap<
            String,
            super::router::history::VisibleMessageFilter,
        > = HashMap::new();
        let mut matched_worker_records: Vec<SessionRecord> = Vec::new();
        let mut object_only_ids: Vec<String> = Vec::new();
        let mut active_ids_snapshot: HashSet<String> = HashSet::new();

        let engine = lock(&self.engine).clone();
        if let Some(engine) = engine {
            let check_objects = work_limit > 0 && !tokens.is_empty();
            engine.with_sessions_snapshot(|records, active_ids| {
                if work_limit > 0 {
                    active_ids_snapshot.clone_from(active_ids);
                    for rec in records {
                        if rec.role != SessionRole::Worker {
                            continue;
                        }
                        if scope
                            .is_some_and(|s| !s.allowed_sessions.contains(&rec.id))
                        {
                            continue;
                        }
                        if deleted_ids.contains(&rec.id) {
                            continue;
                        }
                        let Some(root_id) = rec.root_session_id.as_deref()
                        else {
                            continue;
                        };
                        if !valid_roots.contains(root_id) {
                            continue;
                        }
                        if worker_live.contains_key(&rec.id) {
                            matched_worker_records.push(rec.clone());
                        } else if check_objects
                            && rec.work_contract.as_ref().is_some_and(|wc| {
                                !wc.objects.is_empty()
                                    && objects_match_any_token(
                                        &wc.objects,
                                        &tokens,
                                    )
                            })
                        {
                            object_only_ids.push(rec.id.clone());
                            matched_worker_records.push(rec.clone());
                        }
                    }
                }
                if !candidate_sessions.is_empty() {
                    for rec in records {
                        if !candidate_sessions.contains(&rec.id) {
                            continue;
                        }
                        if let Some(sc) = scope {
                            scoped_visibility.insert(
                                rec.id.clone(),
                                super::router::history::visible_message_filter_for_record(
                                    rec,
                                    sc.required_scope_key,
                                    sc.exclude_submission_id,
                                ),
                            );
                            continue;
                        }
                        let mut excluded: HashSet<String> = HashSet::new();
                        for msg in &rec.messages {
                            if matches!(
                                msg.source,
                                MessageSource::SystemEvent { .. }
                                    | MessageSource::CardResume
                                    | MessageSource::Reminder { .. }
                            ) {
                                excluded.insert(msg.id.clone());
                            }
                        }
                        if !excluded.is_empty() {
                            hidden_ids.insert(rec.id.clone(), excluded);
                        }
                    }
                }
            });
        }

        if !object_only_ids.is_empty() {
            let live = lock(&self.state.live);
            for wid in &object_only_ids {
                if let Some(session) = live.get(wid)
                    && let Some(root_id) = session.root_session_id.as_deref()
                    && valid_roots.contains(root_id)
                {
                    let preview =
                        extract_session_preview(&session.projection.lines)
                            .map(|text| title::redact_search_text(&text));
                    worker_live.insert(
                        wid.clone(),
                        WorkerLiveSnap {
                            root_session_id: root_id.to_owned(),
                            status: session.status.clone(),
                            heartbeat: session.heartbeat.clone(),
                            title: session.title.clone(),
                            updated_at: session.updated_at,
                            verified_passed: live_lines_verification_passed(
                                &session.projection.lines,
                            ),
                            workspace_root: session.bound_workspace_root(),
                            body_score: 0,
                            body_snippet: None,
                            preview,
                        },
                    );
                }
            }
        }

        if !matched_worker_records.is_empty() {
            let all_receipts = AcceptanceQueue::new(self.state.root.clone())
                .all()
                .unwrap_or_default();
            let overrides = crate::delivery::DeliveryStore::new(
                self.state.root.join("delivery"),
            )
            .override_index()
            .ok();
            let receipts_by_owner =
                super::index_receipts_by_owner(&all_receipts);
            let needed_artifact_ids: BTreeSet<String> = matched_worker_records
                .iter()
                .flat_map(|rec| &rec.delivery_commits)
                .flat_map(|commit| commit.artifact_ids.iter().cloned())
                .collect();
            let artifact_snapshot = store.map(|s| {
                s.snapshot_committed_records_for(Some(&needed_artifact_ids))
                    .map_or_default(|(_, records)| records)
            });

            let mut by_root: HashMap<&str, Vec<&SessionRecord>> =
                HashMap::new();
            for rec in &matched_worker_records {
                if !worker_live.contains_key(&rec.id) {
                    continue;
                }
                if let Some(root_id) = rec.root_session_id.as_deref() {
                    by_root.entry(root_id).or_default().push(rec);
                }
            }
            for (root_id, children) in by_root {
                self.state
                    .search_workers_materialized
                    .fetch_add(children.len() as u64, Ordering::Relaxed);
                // Search uses the formal state and title only.
                let summaries = build_child_works_from_records(
                    (root_id, &[]),
                    &children,
                    &receipts_by_owner,
                    artifact_snapshot
                        .as_ref()
                        .map(super::ArtifactLookup::Snapshot),
                    overrides.as_ref(),
                    &active_ids_snapshot,
                    |wid| {
                        worker_live.get(wid).map(|snap| ChildLiveView {
                            status: &snap.status,
                            heartbeat: snap.heartbeat.as_ref(),
                            title: &snap.title,
                            updated_at: snap.updated_at,
                            verified_passed: snap.verified_passed,
                        })
                    },
                );
                for summary in summaries {
                    let Some(snap) = worker_live.get(&summary.work_id) else {
                        continue;
                    };
                    let safe_title = title::redact_search_text(&summary.title);
                    let safe_ws = snap.workspace_root.clone();
                    if tokens.is_empty() {
                        work_hits.push(WorkSearchHit {
                            work_id: summary.work_id,
                            root_session_id: summary.root_session_id,
                            title: safe_title,
                            state: summary.state,
                            updated_at: summary.updated_at,
                            workspace_root: safe_ws,
                            snippet: snap.preview.clone(),
                            score: 10,
                        });
                        continue;
                    }
                    if let Some((score, snippet)) = score_work_summary(
                        &WorkScoreInput {
                            safe_title: &safe_title,
                            state: summary.state,
                            workspace_root: safe_ws.as_deref(),
                            objects: &summary.objects,
                            body_score: snap.body_score,
                            body_snippet: snap.body_snippet.as_deref(),
                            preview: snap.preview.as_deref(),
                        },
                        &query_tokens,
                    ) {
                        work_hits.push(WorkSearchHit {
                            work_id: summary.work_id,
                            root_session_id: summary.root_session_id,
                            title: safe_title,
                            state: summary.state,
                            updated_at: summary.updated_at,
                            workspace_root: safe_ws,
                            snippet,
                            score,
                        });
                    }
                }
            }
        }

        if tokens.is_empty() {
            work_hits.sort_by(|a, b| {
                b.updated_at
                    .cmp(&a.updated_at)
                    .then_with(|| a.work_id.cmp(&b.work_id))
            });
        } else {
            work_hits.sort_by(|a, b| {
                b.score
                    .cmp(&a.score)
                    .then_with(|| b.updated_at.cmp(&a.updated_at))
                    .then_with(|| a.work_id.cmp(&b.work_id))
            });
        }
        work_hits.truncate(work_limit);

        let needs_space_doc =
            candidates.iter().any(|cand| cand.work_id.is_none());
        let space_doc = needs_space_doc.then(|| {
            space_state::load_space_doc(&self.state.root).unwrap_or_default()
        });

        let mut boundaries_cache: HashMap<String, Vec<super::FoldBoundary>> =
            HashMap::new();
        let mut omitted_unverified_id_rows =
            scope.is_some() && !unverified_id_sessions.is_empty();
        let mut message_hits: Vec<MessageSearchHit> = Vec::new();
        for mut cand in candidates {
            if scope.is_some() {
                let Some(vis) = scoped_visibility.get(&cand.session_id) else {
                    continue;
                };
                let Some(raw_id) = cand
                    .raw_message_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                else {
                    omitted_unverified_id_rows = true;
                    continue;
                };
                let Some(resolved_id) =
                    vis.resolve_allowed_message_id(Some(raw_id))
                else {
                    continue;
                };
                cand.raw_message_id = Some(resolved_id);
            } else if let Some(raw_id) = cand.raw_message_id.as_deref()
                && hidden_ids
                    .get(&cand.session_id)
                    .is_some_and(|set| set.contains(raw_id))
            {
                continue;
            }
            let (in_folded_section, fold_boundary_id) =
                if cand.work_id.is_none() {
                    let boundaries = boundaries_cache
                        .entry(cand.session_id.clone())
                        .or_insert_with(|| {
                            space_doc.as_ref().map_or_else(Vec::new, |doc| {
                                doc.boundaries_for(&cand.session_id)
                            })
                        });
                    space_state::fold_boundary_for_turn(
                        boundaries,
                        cand.turn_index,
                        cand.owning_user_turn_id.as_deref(),
                    )
                    .map_or((false, None), |bid| (true, Some(bid.to_owned())))
                } else {
                    (false, None)
                };
            let (message_id, anchor) = match cand.raw_message_id {
                Some(raw_id) if !raw_id.is_empty() => (
                    raw_id.clone(),
                    ChatHistoryAnchor::Message {
                        kind: Some(cand.row_kind),
                        id: raw_id,
                    },
                ),
                _ => (
                    format!("turn:{}", cand.turn_index),
                    ChatHistoryAnchor::TurnIndex(cand.turn_index),
                ),
            };
            message_hits.push(MessageSearchHit {
                session_id: cand.session_id,
                root_session_id: cand.root_session_id,
                work_id: cand.work_id,
                session_title: cand.session_title,
                message_id,
                row_kind: cand.row_kind,
                turn_index: cand.turn_index,
                anchor,
                in_folded_section,
                fold_boundary_id,
                updated_at: cand.updated_at,
                snippet: cand.snippet,
                score: cand.score,
            });
        }
        message_hits.sort_by(|a, b| {
            b.score
                .cmp(&a.score)
                .then_with(|| b.updated_at.cmp(&a.updated_at))
                .then_with(|| a.session_id.cmp(&b.session_id))
                .then_with(|| a.turn_index.cmp(&b.turn_index))
                .then_with(|| a.message_id.cmp(&b.message_id))
        });
        message_hits.truncate(message_limit);

        ScopedPreciseSearchResults {
            results: PreciseSearchResults {
                works: work_hits,
                messages: message_hits,
            },
            omitted_unverified_id_rows,
        }
    }
}

impl AgentHandle {
    /// Monotonic revision bumped whenever sessions, messages, artifacts,
    /// skills, or fold boundaries change, allowing Quick Search caches to
    /// validate freshness in a single atomic load.
    #[must_use]
    pub fn search_revision(&self) -> u64 {
        self.inner.state.search_revision.load(Ordering::Acquire)
    }

    /// Test-only hook that emits one streaming delta update through the same
    /// `HostState::stream_changed` path used by `UiObserver::text/reasoning`
    /// and telemetry callbacks, without writing a committed message.
    #[cfg(any(test, feature = "test-support"))]
    pub fn simulate_stream_delta_for_test(&self, session_id: &str) {
        self.inner.state.stream_changed(session_id);
    }

    /// Feed an actual model text callback through the live projection and update queue.
    #[cfg(any(test, feature = "test-support"))]
    pub fn simulate_text_delta_for_test(&self, session_id: &str, delta: &str) {
        use super::TurnObserver as _;
        super::observer::UiObserver {
            state: std::sync::Arc::clone(&self.inner.state),
        }
        .text(session_id, delta);
    }

    /// Returns cumulative search invocation and workload counters.
    #[must_use]
    pub fn search_stats(&self) -> super::SearchStatsSnapshot {
        let st = &self.inner.state;
        super::SearchStatsSnapshot {
            precise_calls: st.search_precise_calls.load(Ordering::Relaxed),
            session_calls: st.search_sessions_calls.load(Ordering::Relaxed),
            deletion_plan_fs_checks: st
                .search_deletion_plan_fs_checks
                .load(Ordering::Relaxed),
            workers_materialized: st
                .search_workers_materialized
                .load(Ordering::Relaxed),
            lines_scanned: st.search_lines_scanned.load(Ordering::Relaxed),
        }
    }

    /// Resets cumulative search workload counters to zero.
    pub fn reset_search_stats(&self) {
        let st = &self.inner.state;
        st.search_precise_calls.store(0, Ordering::Relaxed);
        st.search_sessions_calls.store(0, Ordering::Relaxed);
        st.search_deletion_plan_fs_checks
            .store(0, Ordering::Relaxed);
        st.search_workers_materialized.store(0, Ordering::Relaxed);
        st.search_lines_scanned.store(0, Ordering::Relaxed);
    }

    /// Returns the currently bound personal-space primary Router ID without
    /// modifying disk state.
    #[must_use]
    pub fn primary_router_id(&self) -> Option<String> {
        match self.primary_router_status() {
            PrimaryRouterStatus::Bound { router_id } => Some(router_id),
            PrimaryRouterStatus::Unbound
            | PrimaryRouterStatus::LegacyMultiRoot { .. } => None,
        }
    }

    /// Read-only resolution status of the single persistent personal-space
    /// primary Router (`R01`).
    #[must_use]
    pub fn primary_router_status(&self) -> PrimaryRouterStatus {
        let Ok(doc) = space_state::load_space_doc(&self.inner.state.root)
        else {
            return PrimaryRouterStatus::Unbound;
        };
        let live = lock(&self.inner.state.live);
        space_state::evaluate_primary_router_status(
            &self.inner.state.root,
            &live,
            &doc,
        )
    }

    /// Returns or atomically binds the single persistent personal-space
    /// primary Router under both `dispatch` and the cross-window
    /// `router_space.lock` file (`R01`).
    ///
    /// Fails closed without splicing, deleting, or claiming when two or more
    /// legacy non-Worker roots exist without a binding.
    pub fn ensure_primary_router_session(
        &self,
    ) -> Result<String, &'static str> {
        if self.is_initializing() {
            return Err("library.loading");
        }
        let state = &self.inner.state;
        if *lock(&state.load_failed) {
            return Err("notice.session_storage_failed");
        }
        // Keep the global order lease → dispatch.
        let lease = space_state::acquire_primary_transaction_lease(&state.root)
            .map_err(|error| {
                let key = space_state::primary_lease_error_key(&error);
                if key != "notice.agent_busy" {
                    state.report_storage_error();
                }
                key
            })?;
        let dispatch = lock(&state.dispatch);
        let engine = lock(&self.inner.engine)
            .clone()
            .ok_or("notice.agent_failed")?;
        let prepared = self.inner.prepare_primary_router_locked_with_lease(
            &engine, true, false, false, lease,
        )?;
        if prepared.created_fresh {
            *lock(&state.workspace_for_new_sessions) = None;
            *lock(&state.origin_for_new_sessions) = SessionOrigin::Home;
        }
        drop(dispatch);
        if let Some(notify_id) = prepared.notify_fold_router {
            state.push_update(AgentUpdate::Session { id: notify_id });
        }
        self.inner.wake_plans();
        Ok(prepared.router_id)
    }

    /// Reads the durable section-fold state for `root_session_id` without
    /// acquiring `Engine` or `router_space.lock` (reconciliation happens on
    /// turn settlement and submission boundaries, never on read/UI refresh).
    #[must_use]
    pub fn fold_state(&self, root_session_id: &str) -> FoldState {
        space_state::read_fold_state(&self.inner.state, root_session_id)
    }

    /// Records a durable section-fold boundary at the latest visible user turn
    /// of `root_session_id`, or registers a pending fold intent when the
    /// Router's own non-internal turn is currently running (`R04`/`R05`).
    pub fn request_fold_section(
        &self,
        root_session_id: &str,
    ) -> Result<FoldSectionOutcome, &'static str> {
        if self.is_initializing() {
            return Err("library.loading");
        }
        let state = &self.inner.state;
        if *lock(&state.load_failed) {
            return Err("notice.session_storage_failed");
        }
        let dispatch = lock(&state.dispatch);
        let engine = lock(&self.inner.engine)
            .clone()
            .ok_or("notice.agent_failed")?;
        let outcome = space_state::request_fold_section_for_router(
            state,
            &engine,
            root_session_id,
        );
        if matches!(
            outcome,
            Ok(FoldSectionOutcome::Folded { .. }
                | FoldSectionOutcome::ScheduledForActiveTurn { .. })
        ) {
            state.bump_search_revision();
        }
        drop(dispatch);
        outcome
    }
}

struct PreciseQueryTokens<'a> {
    tokens: &'a [String],
    full_query: &'a str,
    path_tokens: &'a [String],
    path_full_query: &'a str,
    state_labels_lower: &'a [(ChildWorkState, String)],
}

struct MessageScanSession<'a> {
    session_id: &'a str,
    root_session_id: &'a str,
    work_id: Option<&'a str>,
    session_title: &'a str,
    updated_at: u64,
    lines: &'a [ChatLine],
    exclude_submission_id: Option<&'a str>,
}

struct CandidateMessage {
    session_id: String,
    root_session_id: String,
    work_id: Option<String>,
    session_title: String,
    raw_message_id: Option<String>,
    row_kind: ChatHistoryRowKind,
    turn_index: usize,
    owning_user_turn_id: Option<String>,
    updated_at: u64,
    snippet: String,
    score: u32,
}

struct WorkScoreInput<'a> {
    safe_title: &'a str,
    state: ChildWorkState,
    workspace_root: Option<&'a std::path::Path>,
    objects: &'a [flowy_agent_core::TrackedObject],
    body_score: u32,
    body_snippet: Option<&'a str>,
    preview: Option<&'a str>,
}

const ALL_CHILD_WORK_STATES: [ChildWorkState; 13] = [
    ChildWorkState::Running,
    ChildWorkState::Verifying,
    ChildWorkState::Stopping,
    ChildWorkState::AwaitingApproval,
    ChildWorkState::NeedsVerification,
    ChildWorkState::Retrying,
    ChildWorkState::Queued,
    ChildWorkState::Failed,
    ChildWorkState::Stopped,
    ChildWorkState::Partial,
    ChildWorkState::Delivered,
    ChildWorkState::Completed,
    ChildWorkState::Idle,
];

fn precompute_state_match_capabilities(
    tokens: &[String],
    full_query: &str,
    state_labels_lower: &[(ChildWorkState, String)],
) -> (bool, Vec<bool>) {
    let mut any_standalone = false;
    let mut token_hits = vec![false; tokens.len()];
    for state in ALL_CHILD_WORK_STATES {
        let canonical = state.as_str();
        let spaced = canonical.replace('_', " ");
        let mut haystack = format!("{canonical} {spaced}");
        for (st, label) in state_labels_lower {
            if *st == state {
                haystack.push(' ');
                haystack.push_str(label);
            }
        }
        if !any_standalone
            && score_text_match(&haystack, tokens, full_query, 100, 85, 70, 0)
                > 0
        {
            any_standalone = true;
        }
        for (idx, tok) in tokens.iter().enumerate() {
            if !token_hits[idx] && haystack.contains(tok.as_str()) {
                token_hits[idx] = true;
            }
        }
    }
    (any_standalone, token_hits)
}

fn worker_live_fields_can_match(
    title_lower: &str,
    workspace_root: Option<&std::path::Path>,
    query: &PreciseQueryTokens<'_>,
    token_can_match_state: &[bool],
) -> bool {
    if score_text_match(
        title_lower,
        query.tokens,
        query.full_query,
        120,
        95,
        75,
        45,
    ) > 0
    {
        return true;
    }
    let ws_lower = if let Some(root) = workspace_root {
        let clean_root = crate::local_path::strip_verbatim_prefix(root);
        let ws_path_lower = clean_root
            .to_string_lossy()
            .replace('\\', "/")
            .to_lowercase();
        if score_text_match(
            &ws_path_lower,
            query.path_tokens,
            query.path_full_query,
            95,
            80,
            65,
            35,
        ) > 0
        {
            return true;
        }
        let leaf_hit = clean_root
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_lowercase)
            .is_some_and(|leaf| {
                score_text_match(
                    &leaf,
                    query.path_tokens,
                    query.path_full_query,
                    110,
                    90,
                    70,
                    40,
                ) > 0
            });
        if leaf_hit {
            return true;
        }
        ws_path_lower
    } else {
        String::new()
    };
    query.tokens.iter().enumerate().all(|(idx, tok)| {
        token_can_match_state.get(idx).copied().unwrap_or(false)
            || title_lower.contains(tok.as_str())
            || ws_lower.contains(tok.as_str())
    })
}

fn objects_match_any_token(
    objects: &[flowy_agent_core::TrackedObject],
    tokens: &[String],
) -> bool {
    for tracked in objects {
        let label = title::redact_search_text(&tracked.display_label());
        let filename = tracked
            .filename
            .as_deref()
            .map_or_default(title::redact_search_text);
        let combined = format!("{label} {filename} {}", tracked.extension);
        let lower = combined.to_lowercase();
        if tokens.iter().any(|tok| lower.contains(tok.as_str())) {
            return true;
        }
    }
    false
}

/// Single-pass Worker line scan computing both Work body score/snippet (latest
/// matching row wins, matching reverse-order semantics) and message candidates.
fn scan_worker_lines_fused(
    scan: &MessageScanSession<'_>,
    title_lower: &str,
    query: &PreciseQueryTokens<'_>,
    score_body: bool,
    collect_messages: bool,
    out: &mut Vec<CandidateMessage>,
) -> (u32, Option<String>, bool) {
    let mut best_body_score = 0_u32;
    let mut best_body_snippet: Option<String> = None;
    let mut saw_unverified_id_row = false;
    let mut next_turn = 0_usize;
    let mut current_turn: Option<usize> = None;
    let mut owning_user_turn_id: Option<String> = None;

    for line in scan.lines {
        if let ChatLine::User { message_id, .. } = line {
            let turn = next_turn;
            next_turn = next_turn.saturating_add(1);
            current_turn = Some(turn);
            owning_user_turn_id = Some(space_state::stable_user_turn_id(
                message_id.as_deref(),
                turn,
            ));
        }
        if scan
            .exclude_submission_id
            .is_some_and(|sub| owning_user_turn_id.as_deref() == Some(sub))
        {
            continue;
        }
        let (row_kind, raw_text, raw_message_id) = match line {
            ChatLine::User {
                text, message_id, ..
            } => {
                if space_state::is_internal_hidden_line_text(text) {
                    continue;
                }
                (
                    ChatHistoryRowKind::User,
                    text.as_str(),
                    message_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|id| !id.is_empty())
                        .map(str::to_owned),
                )
            }
            ChatLine::Assistant {
                text, message_id, ..
            } => (
                ChatHistoryRowKind::Assistant,
                text.as_str(),
                message_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                    .map(str::to_owned),
            ),
            ChatLine::AutomationResult { text, .. } => {
                if space_state::is_internal_hidden_line_text(text) {
                    continue;
                }
                (ChatHistoryRowKind::AutomationResult, text.as_str(), None)
            }
            _ => continue,
        };
        let cleaned =
            title::redact_search_text(&title::strip_markdown_inline(raw_text));
        if cleaned.is_empty() {
            continue;
        }
        if collect_messages
            && raw_message_id.is_none()
            && !space_state::is_internal_hidden_line_text(raw_text)
        {
            saw_unverified_id_row = true;
        }
        let lower = cleaned.to_lowercase();
        let all_in_line =
            query.tokens.iter().all(|tok| lower.contains(tok.as_str()));
        if all_in_line {
            let snippet = extract_match_snippet(&cleaned, &query.tokens[0]);
            if score_body {
                best_body_score = 55;
                best_body_snippet = Some(snippet.clone());
            }
            if collect_messages {
                let score = if lower == query.full_query {
                    110
                } else if lower.contains(query.full_query) {
                    85
                } else {
                    65
                };
                out.push(CandidateMessage {
                    session_id: scan.session_id.to_owned(),
                    root_session_id: scan.root_session_id.to_owned(),
                    work_id: scan.work_id.map(str::to_owned),
                    session_title: scan.session_title.to_owned(),
                    raw_message_id,
                    row_kind,
                    turn_index: current_turn.unwrap_or(0),
                    owning_user_turn_id: owning_user_turn_id.clone(),
                    updated_at: scan.updated_at,
                    snippet,
                    score,
                });
            }
        } else if score_body
            && best_body_score < 55
            && query.tokens.iter().all(|tok| {
                title_lower.contains(tok.as_str())
                    || lower.contains(tok.as_str())
            })
        {
            let first_tok = query
                .tokens
                .iter()
                .find(|tok| lower.contains(tok.as_str()))
                .map_or(query.tokens[0].as_str(), String::as_str);
            best_body_snippet =
                Some(extract_match_snippet(&cleaned, first_tok));
            best_body_score = 40;
        }
    }

    (best_body_score, best_body_snippet, saw_unverified_id_row)
}

fn collect_message_candidates(
    scan: &MessageScanSession<'_>,
    query: &PreciseQueryTokens<'_>,
    out: &mut Vec<CandidateMessage>,
) -> bool {
    let mut saw_unverified_id_row = false;
    let mut next_turn = 0_usize;
    let mut current_turn: Option<usize> = None;
    let mut owning_user_turn_id: Option<String> = None;
    for line in scan.lines {
        if let ChatLine::User { message_id, .. } = line {
            let turn = next_turn;
            next_turn = next_turn.saturating_add(1);
            current_turn = Some(turn);
            owning_user_turn_id = Some(space_state::stable_user_turn_id(
                message_id.as_deref(),
                turn,
            ));
        }
        if scan
            .exclude_submission_id
            .is_some_and(|sub| owning_user_turn_id.as_deref() == Some(sub))
        {
            continue;
        }
        let (row_kind, raw_text, raw_message_id) = match line {
            ChatLine::User {
                text, message_id, ..
            } => {
                if space_state::is_internal_hidden_line_text(text) {
                    continue;
                }
                (
                    ChatHistoryRowKind::User,
                    text.as_str(),
                    message_id
                        .as_deref()
                        .map(str::trim)
                        .filter(|id| !id.is_empty())
                        .map(str::to_owned),
                )
            }
            ChatLine::Assistant {
                text, message_id, ..
            } => (
                ChatHistoryRowKind::Assistant,
                text.as_str(),
                message_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                    .map(str::to_owned),
            ),
            ChatLine::AutomationResult { text, .. } => {
                if space_state::is_internal_hidden_line_text(text) {
                    continue;
                }
                (ChatHistoryRowKind::AutomationResult, text.as_str(), None)
            }
            _ => continue,
        };
        let cleaned =
            title::redact_search_text(&title::strip_markdown_inline(raw_text));
        if cleaned.is_empty() {
            continue;
        }
        if raw_message_id.is_none()
            && !space_state::is_internal_hidden_line_text(raw_text)
        {
            saw_unverified_id_row = true;
        }
        let lower = cleaned.to_lowercase();
        if !query.tokens.iter().all(|tok| lower.contains(tok.as_str())) {
            continue;
        }
        let score = if lower == query.full_query {
            110
        } else if lower.contains(query.full_query) {
            85
        } else {
            65
        };
        let snippet = extract_match_snippet(&cleaned, &query.tokens[0]);
        out.push(CandidateMessage {
            session_id: scan.session_id.to_owned(),
            root_session_id: scan.root_session_id.to_owned(),
            work_id: scan.work_id.map(str::to_owned),
            session_title: scan.session_title.to_owned(),
            raw_message_id,
            row_kind,
            turn_index: current_turn.unwrap_or(0),
            owning_user_turn_id: owning_user_turn_id.clone(),
            updated_at: scan.updated_at,
            snippet,
            score,
        });
    }
    saw_unverified_id_row
}

fn score_work_summary(
    input: &WorkScoreInput<'_>,
    query: &PreciseQueryTokens<'_>,
) -> Option<(u32, Option<String>)> {
    let title_lower = input.safe_title.to_lowercase();
    let mut best_score = score_text_match(
        &title_lower,
        query.tokens,
        query.full_query,
        120,
        95,
        75,
        45,
    );
    let mut matched_snippet: Option<String> = None;

    let canonical_state = input.state.as_str();
    let spaced_state = canonical_state.replace('_', " ");
    let mut state_haystack = format!("{canonical_state} {spaced_state}");
    for (state, label) in query.state_labels_lower {
        if *state == input.state {
            state_haystack.push(' ');
            state_haystack.push_str(label);
        }
    }
    let state_score = score_text_match(
        &state_haystack,
        query.tokens,
        query.full_query,
        100,
        85,
        70,
        0,
    );
    best_score = best_score.max(state_score);

    let ws_haystack = if let Some(root) = input.workspace_root {
        let clean_root = crate::local_path::strip_verbatim_prefix(root);
        let ws_path_lower = clean_root
            .to_string_lossy()
            .replace('\\', "/")
            .to_lowercase();
        let ws_path_score = score_text_match(
            &ws_path_lower,
            query.path_tokens,
            query.path_full_query,
            95,
            80,
            65,
            35,
        );
        let ws_leaf_score = clean_root
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_lowercase)
            .map_or(0, |leaf| {
                score_text_match(
                    &leaf,
                    query.path_tokens,
                    query.path_full_query,
                    110,
                    90,
                    70,
                    40,
                )
            });
        best_score = best_score.max(ws_path_score).max(ws_leaf_score);
        ws_path_lower
    } else {
        String::new()
    };

    let mut objects_haystack = String::new();
    for tracked in input.objects {
        let label = title::redact_search_text(&tracked.display_label());
        let filename = tracked
            .filename
            .as_deref()
            .map_or_default(title::redact_search_text);
        let combined = format!("{label} {filename} {}", tracked.extension);
        let lower = combined.to_lowercase();
        let obj_score = score_text_match(
            &lower,
            query.tokens,
            query.full_query,
            100,
            85,
            70,
            0,
        );
        if obj_score > best_score {
            best_score = obj_score;
            matched_snippet =
                Some(if label.is_empty() { filename } else { label });
        }
        objects_haystack.push(' ');
        objects_haystack.push_str(&lower);
    }

    if input.body_score > best_score {
        best_score = input.body_score;
        matched_snippet = input.body_snippet.map(str::to_owned);
    }

    if best_score == 0
        && query.tokens.iter().all(|tok| {
            let needle = tok.as_str();
            title_lower.contains(needle)
                || state_haystack.contains(needle)
                || ws_haystack.contains(needle)
                || objects_haystack.contains(needle)
        })
    {
        best_score = 60;
    }

    if best_score == 0 {
        return None;
    }
    let snippet = matched_snippet
        .or_else(|| input.body_snippet.map(str::to_owned))
        .or_else(|| input.preview.map(str::to_owned));
    Some((best_score, snippet))
}

/// Scans projected conversation rows (skipping internal host control/event
/// prompts) against tokenized lowercased search terms and returns the best
/// body match score plus its redacted snippet.
fn score_projected_lines(
    lines: &[ChatLine],
    title_lower: &str,
    tokens: &[String],
    existing_title_score: u32,
) -> (u32, Option<String>) {
    let mut best_score = existing_title_score;
    let mut best_snippet = None;
    for line in lines.iter().rev() {
        let raw_text = match line {
            ChatLine::User { text, .. }
                if !observer::is_internal_control_line_text(text) =>
            {
                text.as_str()
            }
            ChatLine::Assistant { text, .. }
            | ChatLine::AutomationResult { text, .. } => text.as_str(),
            _ => continue,
        };
        let cleaned =
            title::redact_search_text(&title::strip_markdown_inline(raw_text));
        if cleaned.is_empty() {
            continue;
        }
        let lower = cleaned.to_lowercase();
        if tokens.iter().all(|tok| lower.contains(tok.as_str())) {
            let snippet = extract_match_snippet(&cleaned, &tokens[0]);
            return (best_score.max(55), Some(snippet));
        }
        if best_score == 0
            && best_snippet.is_none()
            && tokens.iter().all(|tok| {
                title_lower.contains(tok.as_str())
                    || lower.contains(tok.as_str())
            })
        {
            let first_body_tok = tokens
                .iter()
                .find(|tok| lower.contains(tok.as_str()))
                .map_or(tokens[0].as_str(), String::as_str);
            best_snippet =
                Some(extract_match_snippet(&cleaned, first_body_tok));
            best_score = 40;
        }
    }
    (best_score, best_snippet)
}

/// Scores a lowercased candidate string against tokenized lowercased search terms.
fn score_text_match(
    haystack_lower: &str,
    tokens: &[String],
    full_query: &str,
    exact_score: u32,
    prefix_score: u32,
    substring_score: u32,
    fuzzy_score: u32,
) -> u32 {
    if haystack_lower.is_empty() || tokens.is_empty() {
        return 0;
    }
    if haystack_lower == full_query {
        return exact_score;
    }
    if haystack_lower.starts_with(full_query) {
        return prefix_score;
    }
    if tokens
        .iter()
        .all(|tok| haystack_lower.contains(tok.as_str()))
    {
        return substring_score;
    }
    if is_subsequence(haystack_lower, full_query) {
        return fuzzy_score;
    }
    0
}

fn is_subsequence(haystack: &str, needle: &str) -> bool {
    let mut needle_chars = needle.chars().filter(|ch| !ch.is_whitespace());
    let Some(mut target) = needle_chars.next() else {
        return false;
    };
    for ch in haystack.chars() {
        if ch == target {
            match needle_chars.next() {
                Some(next) => target = next,
                None => return true,
            }
        }
    }
    false
}

/// Extracts a char-safe ~64-char snippet centered around the first match of
/// `needle_lower` inside `text` (plain text with Markdown already stripped).
fn extract_match_snippet(text: &str, needle_lower: &str) -> String {
    const WINDOW: usize = 64;
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= WINDOW {
        return text.to_owned();
    }
    let lower_chars: Vec<char> = text.to_lowercase().chars().collect();
    let needle: Vec<char> = needle_lower.chars().collect();
    let match_pos = if needle.is_empty() || needle.len() > lower_chars.len() {
        0
    } else {
        lower_chars
            .windows(needle.len())
            .position(|window| window == needle.as_slice())
            .unwrap_or(0)
    };
    let start = match_pos.saturating_sub(18).min(chars.len());
    let end = (start + WINDOW).min(chars.len());
    let mut snippet: String = chars[start..end].iter().collect();
    if start > 0 {
        snippet = format!("\u{2026}{}", snippet.trim_start());
    }
    if end < chars.len() {
        snippet = format!("{}\u{2026}", snippet.trim_end());
    }
    snippet
}

impl AgentHandle {
    /// Set the workspace inherited by sessions created from this context.
    /// Existing sessions retain the workspace saved with their own history.
    pub fn set_workspace_for_new_sessions(
        &self,
        workspace: Option<AgentWorkspace>,
    ) {
        *lock(&self.inner.state.workspace_for_new_sessions) = workspace;
        self.inner
            .state
            .context_generation
            .fetch_add(1, Ordering::AcqRel);
        self.inner.wake_plans();
    }

    /// Set the explicit origin used by sessions created through the host.
    /// Legacy and restored sessions keep their persisted origin.
    pub fn set_origin_for_new_sessions(&self, origin: SessionOrigin) {
        *lock(&self.inner.state.origin_for_new_sessions) = origin;
        self.inner
            .state
            .context_generation
            .fetch_add(1, Ordering::AcqRel);
    }

    /// Create a new global-home legacy `Standard` session with an isolated,
    /// durable workspace.
    ///
    /// Exists solely for legacy `Standard` replay fixtures and single-session
    /// engine unit tests; never callable from production builds.
    #[cfg(any(test, feature = "test-support"))]
    pub fn create_home_session(&self) -> Result<String, &'static str> {
        *lock(&self.inner.state.workspace_for_new_sessions) = None;
        self.set_origin_for_new_sessions(SessionOrigin::Home);
        self.create_session()
    }

    /// Create an explicit Home-origin [`SessionRole::Router`] root conversation.
    pub fn create_router_session(&self) -> Result<String, &'static str> {
        let id = self.inner.create_session_with_role_inner(
            SessionOrigin::Home,
            &mut None,
            true,
            SessionRole::Router,
            None,
            WorkAccessMode::ReadWrite,
        )?;
        *lock(&self.inner.state.workspace_for_new_sessions) = None;
        *lock(&self.inner.state.origin_for_new_sessions) = SessionOrigin::Home;
        Ok(id)
    }

    /// Create an explicit Project-origin [`SessionRole::Router`] root
    /// conversation bound to `workspace` (Router itself never locks `workspace`;
    /// spawned Workers inherit `workspace`).
    pub fn create_router_project_session(
        &self,
        workspace: AgentWorkspace,
    ) -> Result<String, &'static str> {
        let origin = SessionOrigin::Project {
            project_id: (!workspace.project_id.trim().is_empty())
                .then(|| workspace.project_id.clone()),
        };
        let mut workspace = Some(workspace);
        let id = self.inner.create_session_with_role_inner(
            origin.clone(),
            &mut workspace,
            true,
            SessionRole::Router,
            None,
            WorkAccessMode::ReadWrite,
        )?;
        *lock(&self.inner.state.workspace_for_new_sessions) = workspace;
        *lock(&self.inner.state.origin_for_new_sessions) = origin;
        Ok(id)
    }

    /// Open the project session whose workspace is the indexed opus folder.
    ///
    /// The current Home session stays Home. Selecting the project session is
    /// what carries an unsent composer draft; this method does not copy a
    /// transcript and does not rebind the previous session.
    pub fn open_opus_project_session(
        &self,
        opus_id: &str,
    ) -> Result<String, &'static str> {
        let catalog =
            flowy_creation_tools::catalog_path(&self.inner.state.root);
        let Some(binding) =
            flowy_creation_tools::lookup_opus(&catalog, opus_id)?
        else {
            return Err("creation.opus_missing");
        };
        let folder = PathBuf::from(&binding.folder);
        if flowy_core::fs::metadata(&folder).is_err() {
            return Err("project.folder_unavailable");
        }
        if let Some(session_id) = binding.session_id.as_deref()
            && self.list_sessions().iter().any(|row| row.id == session_id)
        {
            self.select_session(session_id)?;
            return Ok(session_id.to_string());
        }
        let id = self.create_router_project_session(AgentWorkspace {
            project_id: opus_id.to_string(),
            root: folder,
        })?;
        self.set_workspace_for_new_sessions(None);
        self.set_origin_for_new_sessions(SessionOrigin::Home);
        flowy_creation_tools::bind_session(&catalog, opus_id, &id)?;
        self.select_session(&id)?;
        Ok(id)
    }

    /// Keep the bound project session, or open one, when the draft mentions an opus.
    ///
    /// A session already bound to a different opus is rejected. Home is not rebound.
    pub fn prepare_mentioned_opus(
        &self,
        opus_id: &str,
    ) -> Result<String, &'static str> {
        let catalog =
            flowy_creation_tools::catalog_path(&self.inner.state.root);
        if let Some(active) = self.active_session_id() {
            let bound = flowy_creation_tools::session_opus(&catalog, &active)?;
            match flowy_creation_tools::mention_switch(
                bound.as_deref(),
                opus_id,
            ) {
                flowy_creation_tools::MentionSwitch::Stay => {
                    return Ok(active);
                }
                flowy_creation_tools::MentionSwitch::Occupied => {
                    return Err("creation.session_has_opus");
                }
                flowy_creation_tools::MentionSwitch::Open => {}
            }
        }
        self.open_opus_project_session(opus_id)
    }

    /// Create a legacy `Standard` session using the configured draft origin and
    /// workspace.
    ///
    /// Exists solely for legacy `Standard` replay fixtures and single-session
    /// engine unit tests; never callable from production builds.
    #[cfg(any(test, feature = "test-support"))]
    pub fn create_session(&self) -> Result<String, &'static str> {
        let workspace =
            lock(&self.inner.state.workspace_for_new_sessions).clone();
        let origin = lock(&self.inner.state.origin_for_new_sessions).clone();
        self.inner.create_session_inner(origin, workspace, true)
    }

    pub fn select_session(&self, id: &str) -> Result<(), &'static str> {
        let _dispatch = lock(&self.inner.state.dispatch);
        self.select_session_locked(id)
    }

    pub fn select_session_if_active(
        &self,
        id: &str,
        expected: Option<&str>,
    ) -> Result<(), &'static str> {
        let _dispatch = lock(&self.inner.state.dispatch);
        if lock(&self.inner.state.active).as_deref() != expected {
            return Err("notice.agent_busy");
        }
        self.select_session_locked(id)
    }

    fn select_session_locked(&self, id: &str) -> Result<(), &'static str> {
        if self.is_initializing() {
            return Err("library.loading");
        }
        let workspace = lock(&self.inner.state.live)
            .get(id)
            .map(|session| session.workspace.clone())
            .ok_or("notice.agent_failed")?;
        let previous_active = lock(&self.inner.state.active).clone();
        let previous_workspace =
            lock(&self.inner.state.workspace_for_new_sessions).clone();
        *lock(&self.inner.state.active) = Some(id.to_owned());
        *lock(&self.inner.state.workspace_for_new_sessions) = workspace;
        if persist_index(&self.inner.state).is_err() {
            *lock(&self.inner.state.active) = previous_active;
            *lock(&self.inner.state.workspace_for_new_sessions) =
                previous_workspace;
            self.inner.state.report_storage_error();
            return Err("notice.session_storage_failed");
        }
        self.inner.state.push_update(AgentUpdate::Sessions);
        self.inner
            .state
            .push_update(AgentUpdate::Session { id: id.to_owned() });
        self.inner
            .state
            .context_generation
            .fetch_add(1, Ordering::AcqRel);
        self.inner.wake_plans();
        Ok(())
    }

    pub fn clear_active(&self) -> Result<(), &'static str> {
        let _dispatch = lock(&self.inner.state.dispatch);
        self.clear_active_locked()
    }

    fn clear_active_locked(&self) -> Result<(), &'static str> {
        if self.is_initializing() {
            return Err("library.loading");
        }
        let previous = lock(&self.inner.state.active).clone();
        *lock(&self.inner.state.active) = None;
        if let Err(error) = persist_index(&self.inner.state) {
            *lock(&self.inner.state.active) = previous;
            self.inner.state.report_storage_error();
            return Err(error);
        }
        self.inner.state.push_update(AgentUpdate::Sessions);
        self.inner
            .state
            .context_generation
            .fetch_add(1, Ordering::AcqRel);
        Ok(())
    }

    pub fn begin_home_conversation_if_active(
        &self,
        expected: Option<&str>,
    ) -> Result<(), &'static str> {
        let _dispatch = lock(&self.inner.state.dispatch);
        if lock(&self.inner.state.active).as_deref() != expected {
            return Err("notice.agent_busy");
        }
        self.clear_active_locked()?;
        *lock(&self.inner.state.workspace_for_new_sessions) = None;
        *lock(&self.inner.state.origin_for_new_sessions) = SessionOrigin::Home;
        Ok(())
    }
}

/// Validate a session's bound external workspace directory immediately before
/// dispatch, staging, or revision.
///
/// - Any `Project` session (in either `record.origin` or `live_origin`) MUST
///   have an existing, safe, readable local directory; missing workspace fails
///   closed with `"project.folder_unavailable"`.
/// - Any `SessionOrigin::Unknown` session carrying an explicit `record.workspace`
///   or `bound_root` is validated identically (no origin-based bypass).
/// - Managed `SessionOrigin::Home` sandboxes stay allowed unless an external
///   `bound_root` is unexpectedly attached.
pub(super) fn validate_session_bound_workspace(
    record: &SessionRecord,
    live_origin: Option<&SessionOrigin>,
    bound_root: Option<&std::path::Path>,
) -> Result<(), &'static str> {
    let is_project = matches!(record.origin, SessionOrigin::Project { .. })
        || live_origin
            .is_some_and(|o| matches!(o, SessionOrigin::Project { .. }));
    let is_home = matches!(record.origin, SessionOrigin::Home) && !is_project;
    let external_root = if is_home {
        bound_root
    } else {
        record
            .workspace
            .as_ref()
            .map(|ws| ws.root.as_path())
            .or(bound_root)
    };
    if let Some(root) = external_root {
        validate_bound_workspace_dir(root)?;
    } else if is_project {
        return Err("project.folder_unavailable");
    }
    Ok(())
}

/// Validate that a bound external workspace directory resolves to a safe,
/// readable local directory using the authoritative `local_path` semantics
/// shared with `flowy-studio` (allowing Windows `OneDrive` cloud placeholders
/// and bounded safe local ancestor junctions while strictly rejecting leaf
/// symlinks/junctions, UNC/SMB shares, device namespaces, reserved Windows
/// device names, and relative/drive-relative paths).
pub(super) fn validate_bound_workspace_dir(
    root: &std::path::Path,
) -> Result<PathBuf, &'static str> {
    let safe = crate::resolve_safe_local_dir(root)
        .ok_or("project.folder_unavailable")?;
    flowy_core::fs::read_dir(&safe)
        .map_err(|_| "project.folder_unavailable")?;
    Ok(safe)
}

/// Validates a durable [`TurnScope`] live against the local filesystem without
/// relying on any cached or persisted permission token.
pub(super) fn validate_turn_scope(
    scope: &TurnScope,
) -> Result<TurnScope, FollowupScopeBlockReason> {
    match (&scope.origin, &scope.workspace) {
        (SessionOrigin::Home, None) => Ok(TurnScope::home()),
        (SessionOrigin::Home, Some(_)) => {
            Err(FollowupScopeBlockReason::WorkspaceUnavailable)
        }
        (SessionOrigin::Project { project_id }, Some(ws)) => {
            let safe = validate_bound_workspace_dir(&ws.root)
                .map_err(|_| FollowupScopeBlockReason::WorkspaceUnavailable)?;
            Ok(TurnScope::project(project_id.clone(), safe))
        }
        (SessionOrigin::Project { .. }, None) | (SessionOrigin::Unknown, _) => {
            Err(FollowupScopeBlockReason::MissingScope)
        }
    }
}

/// Live-verifies the persisted per-turn scope attached to one queued
/// [`PendingRouterFollowup`]. Legacy records missing `turn_scope` fail closed
/// with [`FollowupScopeBlockReason::MissingScope`] instead of silently falling
/// back to `Home`, another project, or the current window directory.
pub(super) fn verify_followup_turn_scope(
    followup: &PendingRouterFollowup,
) -> Result<TurnScope, FollowupScopeBlockReason> {
    let Some(scope) = followup.turn_scope.as_ref() else {
        return Err(FollowupScopeBlockReason::MissingScope);
    };
    validate_turn_scope(scope)
}

impl AgentRuntime {
    /// Returns `true` when `session_id` is marked archived either in this
    /// process's live map or on disk in `sessions/<id>.jsonl` (catching
    /// cross-window archival before re-hydrating).
    pub(super) fn is_session_archived(&self, session_id: &str) -> bool {
        lock(&self.state.live)
            .get(session_id)
            .is_some_and(|session| session.archived)
            || space_state::router_archived_on_disk(
                &self.state.root,
                session_id,
            )
    }
}
