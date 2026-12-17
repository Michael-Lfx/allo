//! Root-session local memory `matter_id` binding, validation, and atomic persistence.
//!
//! Binding a session to a verified active `SubjectKind::Matter` ONLY scopes
//! local dialogue memory candidate queries — it never switches workspace
//! directories, grants permissions, clears chat history, or touches
//! `runtime.sqlite`.

use flowy_agent_core::SessionRole;

use flowy_memory::{MemoryService, MemorySubject};

use super::observer::{ensure_engine_session, persist_index};
use super::{AgentHandle, AgentUpdate, lock, log_storage_io_error};

fn validate_matter_id_syntax(matter_id: &str) -> Result<(), &'static str> {
    if matter_id.trim().is_empty()
        || matter_id.trim() != matter_id
        || matter_id.contains('\0')
    {
        return Err("memory.matter_invalid");
    }
    Ok(())
}

impl AgentHandle {
    /// Returns the persisted root-session `matter_id` for `session_id`, or
    /// `None` for unbound sessions and hidden `SessionRole::Worker` sessions.
    #[must_use]
    pub fn session_matter_id(&self, session_id: &str) -> Option<String> {
        if let Some(engine) = lock(&self.inner.engine).clone()
            && let Some(resolved) = engine.with_session(session_id, |rec| {
                if rec.role == SessionRole::Worker {
                    None
                } else {
                    rec.matter_id.clone()
                }
            })
        {
            return resolved;
        }
        lock(&self.inner.state.live)
            .get(session_id)
            .filter(|session| session.role != SessionRole::Worker)
            .and_then(|session| session.matter_id.clone())
    }

    /// Validates that `matter_id` (when `Some`) refers to an existing,
    /// non-archived `SubjectKind::Matter` in `memory`, then durably persists
    /// the binding to both the session JSONL ledger and `index.json` before
    /// returning the verified subject.
    ///
    /// Passing `None` clears the session's matter binding (returning to
    /// global-only dialogue scope).
    pub async fn bind_session_matter(
        &self,
        memory: &MemoryService,
        session_id: &str,
        matter_id: Option<String>,
    ) -> Result<Option<MemorySubject>, &'static str> {
        self.ensure_bindable_root_session(session_id)?;
        let verified = match matter_id {
            Some(raw_id) => {
                validate_matter_id_syntax(&raw_id)?;
                let subject = memory
                    .verify_active_matter(raw_id)
                    .await
                    .map_err(|_| "memory.bind_save_failed")?
                    .ok_or("memory.matter_invalid")?;
                Some(subject)
            }
            None => None,
        };
        let next_id = verified.as_ref().map(|subject| subject.id.clone());
        self.persist_session_matter_id(session_id, next_id)?;
        Ok(verified)
    }

    /// Clears a root session's `matter_id` binding (returning to global-only
    /// dialogue memory scope) without requiring `MemoryService` access.
    pub fn clear_session_matter_id(
        &self,
        session_id: &str,
    ) -> Result<(), &'static str> {
        self.persist_session_matter_id(session_id, None)
    }

    fn ensure_bindable_root_session(
        &self,
        session_id: &str,
    ) -> Result<(), &'static str> {
        let Some((role, archived)) = lock(&self.inner.state.live)
            .get(session_id)
            .map(|session| (session.role, session.archived))
        else {
            return Err("notice.session_storage_failed");
        };
        if role == SessionRole::Worker || archived {
            return Err("notice.agent_failed");
        }
        Ok(())
    }

    fn persist_session_matter_id(
        &self,
        session_id: &str,
        matter_id: Option<String>,
    ) -> Result<(), &'static str> {
        if let Some(ref mid) = matter_id {
            validate_matter_id_syntax(mid)?;
        }
        let _dispatch = lock(&self.inner.state.dispatch);
        let engine = lock(&self.inner.engine)
            .clone()
            .ok_or("notice.agent_failed")?;
        let old_matter_id = lock(&self.inner.state.live)
            .get(session_id)
            .map(|session| {
                if session.role == SessionRole::Worker || session.archived {
                    return Err("notice.agent_failed");
                }
                Ok(session.matter_id.clone())
            })
            .ok_or("notice.session_storage_failed")??;
        if old_matter_id == matter_id
            && engine
                .with_session(session_id, |rec| rec.matter_id == matter_id)
                .unwrap_or(false)
        {
            return Ok(());
        }
        ensure_engine_session(&engine, session_id)
            .and_then(|()| {
                engine.set_session_matter_id(session_id, matter_id.clone())
            })
            .map_err(|error| {
                log_storage_io_error(
                    "set session matter_id",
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
            session.matter_id = matter_id;
        }
        if let Err(err) = persist_index(&self.inner.state) {
            if let Some(session) =
                lock(&self.inner.state.live).get_mut(session_id)
            {
                session.matter_id.clone_from(&old_matter_id);
            }
            let _ = engine.set_session_matter_id(session_id, old_matter_id);
            self.inner.state.report_storage_error();
            return Err(err);
        }
        self.inner.state.isolated_qa.cancel_for_session(session_id);
        self.inner.state.push_update(AgentUpdate::Session {
            id: session_id.to_owned(),
        });
        Ok(())
    }
}
