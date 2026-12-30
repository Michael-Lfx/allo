use super::*;
use crate::{
    gateway::{ATTRIBUTION_LIMIT, CLOUD_ROUTES, owner_key, read_attribution},
    usage::Period,
};
use std::collections::BTreeMap;

impl Workspace {
    pub(crate) fn task_usage(
        &self,
        gate: &Arc<SessionGate>,
        epoch: &str,
        period: Period,
    ) -> Result<Value, Failure> {
        let user = gate
            .authorized(epoch)?
            .user_id
            .filter(|id| *id > 0)
            .ok_or(Failure::AuthRequired)?;
        let owner = owner_key(user);
        let page = {
            let _guard = self.owner.lock().map_err(|_| Failure::Unavailable)?;
            match gate.running(epoch)? {
                Some(active) => {
                    active.harness.task_attempts(&owner, ATTRIBUTION_LIMIT)
                }
                None => Harness::read_closed_task_attempts(
                    gate.store.root(),
                    OWNER,
                    &owner,
                    ATTRIBUTION_LIMIT,
                ),
            }
            .map_err(|_| Failure::Unavailable)?
        };
        let mut tasks = BTreeMap::<_, Vec<_>>::new();
        for (task, attempt) in page.entries {
            tasks.entry(task).or_default().push(attempt);
        }
        let (ids, groups): (Vec<_>, Vec<_>) = tasks.into_iter().unzip();
        let current = || {
            let session = gate.authorized(epoch)?;
            if session.user_id != Some(user) {
                return Err(Failure::AuthRequired);
            }
            Ok(session)
        };
        let (usage, linked) = read_attribution(
            &gate.auth,
            current,
            period,
            None,
            &CLOUD_ROUTES,
            groups.into_iter().map(Ok),
            Failure::AuthRequired,
        )?;
        let mut view = json!(usage);
        view["taskUsage"] = linked.tasks(&ids, page.complete);
        Ok(view)
    }
}
