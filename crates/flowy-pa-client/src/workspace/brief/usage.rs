//! The page selects a public message. Private operations, account keys and
//! attempted turns come only from the same workspace's committed records.
use super::*;
use crate::{
    gateway::{CLOUD_ROUTES, owner_key, read_attribution},
    usage::{Breakdown, Period, Usage},
};
use flowy_account::Session;
use flowy_pa_harness::{AppTx, AttemptRef};

enum Attribution {
    Unverified,
    Work(String),
}

fn attribution(
    tx: &AppTx<'_>,
    message: &str,
    owner: &str,
) -> Result<Option<Attribution>, String> {
    if tx.get(&format!("history/{message}"))?.is_none() {
        return Ok(None);
    }
    Ok(Some(match due::usage_source(tx, message, owner)? {
        Some(source) => Attribution::Work(source),
        None => Attribution::Unverified,
    }))
}

impl Workspace {
    fn usage_access(
        &self,
        gate: &Arc<SessionGate>,
        root: &Path,
        epoch: &str,
    ) -> Result<(Session, u64), Failure> {
        let session = gate.authorized(epoch)?;
        let (enabled, revision) = if let Some(running) = gate.running(epoch)? {
            due::settings(&running.harness).map_err(|_| Failure::Unavailable)?
        } else {
            Self::closed_settings(root)?
        };
        if !enabled {
            return Err(Failure::Forbidden);
        }
        Ok((session, revision))
    }

    fn publication_attempts(
        &self,
        gate: &Arc<SessionGate>,
        root: &Path,
        epoch: &str,
        message: &str,
        owner: &str,
    ) -> Result<Vec<AttemptRef>, Failure> {
        let running = gate.running(epoch)?;
        let read = |tx: &AppTx<'_>| attribution(tx, message, owner);
        let source = match &running {
            Some(active) => active
                .harness
                .app_store("morning-brief")
                .and_then(|store| store.transaction(read)),
            None => {
                Harness::read_closed_app(root, OWNER, "morning-brief", read)
                    .map(Option::flatten)
            }
        }
        .map_err(|_| Failure::Unavailable)?
        .ok_or(Failure::NotFound)?;
        let Attribution::Work(source) = source else {
            return Ok(vec![]);
        };
        let attempts = match &running {
            Some(active) => (active.harness.attempt_lookup())(owner, &source),
            None => Harness::read_closed_attempts(root, OWNER, owner, &source),
        }
        .map_err(|_| Failure::Unavailable)?;
        if attempts
            .iter()
            .any(|r| r.owner != owner || r.session != source)
        {
            return Ok(vec![]);
        }
        Ok(attempts)
    }

    pub(crate) fn brief_usage(
        &self,
        gate: &Arc<SessionGate>,
        root: &Path,
        epoch: &str,
        message: &str,
        period: Period,
    ) -> Result<Value, Failure> {
        let (account, revision, attempts) = {
            let _owner = self.owner.lock().map_err(|_| Failure::Unavailable)?;
            let (session, revision) = self.usage_access(gate, root, epoch)?;
            let account = session
                .user_id
                .filter(|id| *id > 0)
                .ok_or(Failure::AuthRequired)?;
            let attempts = self.publication_attempts(
                gate,
                root,
                epoch,
                message,
                &owner_key(account),
            )?;
            (account, revision, attempts)
        };
        // Never hold the local database or workspace owner across account I/O.
        let current = || {
            let _owner = self.owner.lock().map_err(|_| Failure::Unavailable)?;
            let (session, now) = self.usage_access(gate, root, epoch)?;
            if session.user_id != Some(account) {
                return Err(Failure::AuthRequired);
            }
            if now != revision {
                return Err(Failure::Forbidden);
            }
            Ok(session)
        };
        let (usage, linked) = if attempts.is_empty() {
            current()?;
            (
                Usage::empty(period),
                Breakdown::from_calls(&[], &Default::default(), 1, false),
            )
        } else {
            read_attribution(
                &gate.auth,
                current,
                period,
                None,
                &CLOUD_ROUTES,
                std::iter::once(Ok(attempts)),
                Failure::AuthRequired,
            )?
        };
        let mut result = json!(usage);
        result["brief"] = linked.detail(message);
        Ok(result)
    }
}
