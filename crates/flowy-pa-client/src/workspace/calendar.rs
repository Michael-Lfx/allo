//! One workspace observer drives both kinds of plans. Only a brief can
//! wait on a model grant, so fixed reminders must not join that work.
use super::*;
use crate::due::{
    BriefWork, Grant, WorkInput, WorkResult,
    schedule::{self, Kind, Notifications},
};
use jiff::{Timestamp, tz::TimeZone};
use tokio::task::JoinHandle;

#[derive(Default)]
struct Pass {
    second: Option<i64>,
    job: Option<JoinHandle<()>>,
}

pub(super) struct Calendar {
    since: Timestamp,
    fixed: Pass,
    briefs: Pass,
    tasks: Pass,
}

impl Calendar {
    pub(super) fn new() -> Self {
        Self {
            since: Timestamp::now(),
            fixed: Pass::default(),
            briefs: Pass::default(),
            tasks: Pass::default(),
        }
    }

    pub(super) async fn tick(
        &mut self,
        gate: &Arc<SessionGate>,
        running: &Arc<Running>,
    ) {
        let second = Timestamp::now().as_second();
        for (pass, kind) in [
            (&mut self.fixed, Kind::Fixed),
            (&mut self.briefs, Kind::Brief),
        ] {
            if pass.second == Some(second)
                || pass.job.as_ref().is_some_and(|job| !job.is_finished())
            {
                continue;
            }
            if let Some(job) = pass.job.take()
                && job.await.is_err()
            {
                eprintln!("Flowy schedule check was interrupted");
            }
            pass.second = Some(second);
            let gate = gate.clone();
            let running = running.clone();
            let since = self.since;
            pass.job = Some(tokio::task::spawn_blocking(move || {
                let work = ActiveWork {
                    gate: &gate,
                    running: &running,
                };
                let runtime = Handle::current();
                if kind == Kind::Brief {
                    runtime.block_on(running.pending.check(&work));
                }
                let result = runtime.block_on(schedule::scan(
                    &running.harness,
                    &work,
                    &gate.workspace,
                    since,
                    kind,
                    Timestamp::now,
                ));
                if result.is_err() {
                    eprintln!("Flowy could not check every scheduled item");
                }
            }));
        }
        if self.tasks.second != Some(second)
            && !self
                .tasks
                .job
                .as_ref()
                .is_some_and(|job| !job.is_finished())
        {
            if let Some(job) = self.tasks.job.take()
                && job.await.is_err()
            {
                eprintln!("Flowy recurring task check was interrupted");
            }
            self.tasks.second = Some(second);
            let gate = gate.clone();
            let running = running.clone();
            self.tasks.job = Some(tokio::task::spawn_blocking(move || {
                let Ok(zone) = TimeZone::try_system() else {
                    return;
                };
                if tick_recurring_tasks(
                    &gate,
                    &running,
                    Timestamp::now(),
                    &zone,
                )
                .is_err()
                {
                    eprintln!("Flowy could not check every recurring task");
                }
            }));
        }
    }
}

/// Screen due, wakeable, explicitly host-authorized recurring tasks first so
/// idle or unauthorized ticks never trigger an account catalog lookup.
pub(super) fn tick_recurring_tasks(
    gate: &Arc<SessionGate>,
    running: &Arc<Running>,
    now: Timestamp,
    local_tz: &TimeZone,
) -> Result<usize, String> {
    if gate.background(running).is_err() || running.gateway.is_revoked() {
        return Ok(0);
    }
    let due = running.harness.due_authorized_tasks(now, local_tz)?;
    let wakes = running.harness.watch_due(now, local_tz)?;
    if due.is_empty() && !wakes {
        return Ok(0);
    }
    if gate.background(running).is_err()
        || !gate.workspace.dispatch_allowed(gate, running)
    {
        return Ok(0);
    }
    let mut dispatched = if wakes && running.gateway.has_route() {
        running.harness.dispatch_watches(now, local_tz)?
    } else {
        0
    };
    for (item, grant) in due {
        if gate.background(running).is_err() || !running.gateway.has_route() {
            break;
        }
        if matches!(
            running.harness.dispatch_scheduled_task(
                &item,
                &grant,
                now,
                local_tz,
                || running.gateway.is_revoked(),
            )?,
            flowy_pa_harness::ScheduledDispatch::Dispatched { .. }
        ) {
            dispatched += 1;
        }
    }
    Ok(dispatched)
}

pub(super) struct ActiveWork<'a> {
    pub(super) gate: &'a Arc<SessionGate>,
    pub(super) running: &'a Arc<Running>,
}

impl BriefWork for ActiveWork<'_> {
    fn reminder_revoked(&self) -> bool {
        self.running.gateway.is_revoked()
    }

    fn reminder_grant(&self) -> Option<Grant> {
        self.gate.background(self.running).ok()?;
        self.running.work.reminder_grant()
    }

    fn current(&self) -> Option<Grant> {
        self.gate.background(self.running).ok()?;
        self.running.work.current()
    }

    async fn prepare(&self) -> bool {
        // Exactly one fresh directory lookup for a newly authorized dispatch.
        // Manual and automatic readback never reissue a model operation.
        let gate = self.gate.clone();
        let running = self.running.clone();
        tokio::task::spawn_blocking(move || {
            gate.workspace.dispatch_allowed(&gate, &running)
        })
        .await
        .unwrap_or(false)
    }

    async fn start(&self, input: WorkInput) -> WorkResult {
        if self.current().as_ref() != Some(&input.grant) {
            return WorkResult::Pending;
        }
        self.running.work.start(input).await
    }

    async fn lookup(&self, input: WorkInput) -> WorkResult {
        if self.current().is_none() {
            return WorkResult::Pending;
        }
        self.running.work.lookup(input).await
    }
}

impl Notifications for Workspace {
    fn send(&self, id: &str) -> Result<bool, String> {
        match self.notify.get() {
            Some(send) => send(id),
            None => Ok(false),
        }
    }
}

impl Workspace {
    // A closing workspace can still own the file while its last local
    // operation drains. Retry only the read-only probe for this login.
    pub(crate) fn restore_plans(
        &self,
        gate: &Arc<SessionGate>,
        login: uuid::Uuid,
    ) {
        if !matches!(self.restore(gate, login), Err(Failure::Unavailable)) {
            return;
        }
        let weak = Arc::downgrade(gate);
        tokio::spawn(async move {
            for ms in [200, 1000, 4000, 15000] {
                tokio::time::sleep(Duration::from_millis(ms)).await;
                let Some(gate) = weak.upgrade() else { return };
                let retry = tokio::task::spawn_blocking(move || {
                    let result = gate.workspace.restore(&gate, login);
                    #[cfg(test)]
                    if result.is_ok() {
                        gate.workspace.restore_checked.notify_one();
                    }
                    result
                })
                .await;
                if !matches!(retry, Ok(Err(Failure::Unavailable))) {
                    return;
                }
            }
            eprintln!("Flowy could not open the saved schedule");
        });
    }

    fn restore(
        &self,
        gate: &Arc<SessionGate>,
        login: uuid::Uuid,
    ) -> Result<(), Failure> {
        let _owner = self.owner.lock().map_err(|_| Failure::Unavailable)?;
        let root = gate.store.root();
        gate.restore(login, |session| {
            if !Harness::has_app_records(root, OWNER, "due", "plan/")
                .map_err(|_| Failure::Unavailable)?
            {
                return Ok(None);
            }
            let gateway =
                Gateway::for_workspace(&gate.auth, root, session, None)
                    .map_err(|_| Failure::Unavailable)?;
            Running::open(gateway, root).map(Some)
        })
    }
}
