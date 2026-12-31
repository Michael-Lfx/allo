//! Private, local provenance. A reservation alone does not prove a charge.
use super::{Harness, Outcome, live};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttemptRef {
    pub owner: String,
    pub turn_id: String,
    pub inference: String,
    pub session: String,
    pub route: String,
    pub reserved_at_ms: u64,
}

impl std::fmt::Debug for AttemptRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AttemptRef").finish_non_exhaustive()
    }
}

/// Private task provenance, newest first. Missing or ambiguous links cannot
/// establish a complete account breakdown.
pub struct TaskAttempts {
    pub entries: Vec<(String, AttemptRef)>,
    pub complete: bool,
}

impl TaskAttempts {
    pub(crate) fn empty() -> Self {
        Self {
            entries: Vec::new(),
            complete: true,
        }
    }
}

pub type AttemptRecorder = Arc<dyn Fn(AttemptRef) -> Outcome<()> + Send + Sync>;
pub type AttemptGuard = Arc<dyn Fn(&str) -> Outcome<()> + Send + Sync>;
pub type AttemptLookup =
    Arc<dyn Fn(&str, &str) -> Outcome<Vec<AttemptRef>> + Send + Sync>;

pub(super) fn task_key(session: &str) -> Outcome<(&str, u64)> {
    let (id, version) = session
        .strip_prefix("work/")
        .or_else(|| session.strip_prefix("report/"))
        .and_then(|s| s.split_once('/'))
        .ok_or("unknown attempt source")?;
    let revision = version.parse::<u64>().map_err(|_| "invalid revision")?;
    if revision == 0
        || version != revision.to_string()
        || !uuid::Uuid::try_parse(id)
            .is_ok_and(|u| u.get_version_num() == 7 && u.to_string() == id)
    {
        return Err("invalid work identity".into());
    }
    Ok((id, revision))
}

fn source(session: &str) -> Outcome<&str> {
    match session.strip_prefix("chat/") {
        Some(id) if !id.contains('/') => Ok(id),
        None if session.contains('/') => Ok(session),
        _ => Err("unknown attempt source".into()),
    }
}

impl Harness {
    pub fn task_attempts(
        &self,
        account: &str,
        limit: usize,
    ) -> Outcome<TaskAttempts> {
        self.inner.store()?.task_attempts(account, limit)
    }

    /// Inspect a closed workspace without running recovery or opening a writer.
    pub fn read_closed_task_attempts(
        root: &std::path::Path,
        workspace_owner: &str,
        account: &str,
        limit: usize,
    ) -> Outcome<TaskAttempts> {
        if account.trim().is_empty() || limit == 0 {
            return Err("missing attempt scope".into());
        }
        let dir = super::workspace(root, workspace_owner)?;
        match super::chat::Store::read_only(&dir)? {
            Some(db) => db.task_attempts(account, limit),
            None => Ok(TaskAttempts::empty()),
        }
    }

    /// Check the original input before each new transport attempt, including
    /// fallbacks. Do not require completion of a prior charge lookup.
    pub fn attempt_guard(&self) -> AttemptGuard {
        let weak = Arc::downgrade(&self.inner);
        Arc::new(move |session| {
            let host = live(&weak)?;
            let input = source(session)?;
            let mut scheduled = None;
            let check = {
                let db = host.store()?;
                let key = db.active_attempt(input)?;
                let revision = if input.contains('/') {
                    Some(task_key(input)?.1)
                } else {
                    None
                };
                if revision.is_some() {
                    let task = db.task(key)?;
                    if task.is_scheduled_revision() {
                        scheduled = Some(task);
                    }
                }
                if db.watches.running(key, revision) {
                    if !crate::wake::valid_run(&db, key) {
                        return Err("wake cancelled".into());
                    }
                    Some(
                        host.wakes
                            .get()
                            .ok_or("missing wake capability")?
                            .current
                            .clone(),
                    )
                } else {
                    db.application_grants.get(key).cloned()
                }
            };
            if let Some(task) = scheduled {
                if !crate::schedules::is_run_authorized(&host, &task) {
                    return Err("schedule authorization expired".into());
                }
                let db = host.store()?;
                db.active_attempt(input)?;
                if !db.task(&task.id)?.same_scheduled_binding(&task) {
                    return Err("schedule superseded".into());
                }
            }
            if let Some(current) = check {
                if !current() {
                    return Err("application grant expired".into());
                }
                host.store()?.active_attempt(input)?;
            }
            Ok(())
        })
    }

    /// Read private attribution from a closed workspace without running recovery.
    /// The client obtains the account key from its authorized session.
    pub fn read_closed_attempts(
        root: &std::path::Path,
        workspace_owner: &str,
        account: &str,
        input: &str,
    ) -> Outcome<Vec<AttemptRef>> {
        if account.trim().is_empty() || input.trim().is_empty() {
            return Err("missing attempt identity".into());
        }
        let dir = super::workspace(root, workspace_owner)?;
        let db =
            super::chat::Store::read_only(&dir)?.ok_or("unknown workspace")?;
        db.attempts(account, input)
    }

    /// The authorized gateway records its opaque owner and per-send identity.
    /// A gateway holding the callback must not keep a closed workspace alive.
    pub fn attempt_recorder(&self) -> AttemptRecorder {
        let weak = Arc::downgrade(&self.inner);
        Arc::new(move |attempt| {
            if [
                &attempt.owner,
                &attempt.turn_id,
                &attempt.inference,
                &attempt.route,
            ]
            .iter()
            .any(|s| s.trim().is_empty())
                || attempt.reserved_at_ms == 0
            {
                return Err("incomplete attempt".into());
            }
            let input = source(&attempt.session)?;
            live(&weak)?.store()?.record_attempt(input, &attempt)
        })
    }

    /// The caller supplies the current authorized owner, never a page value.
    pub fn attempt_lookup(&self) -> AttemptLookup {
        let weak = Arc::downgrade(&self.inner);
        Arc::new(move |owner, input| {
            if owner.trim().is_empty() || input.trim().is_empty() {
                return Err("missing attempt identity".into());
            }
            live(&weak)?.store()?.attempts(owner, input)
        })
    }
}
