//! Drive at most one page from the existing workspace observer. Slow native
//! notification and catalog work cannot stall event delivery or other inputs.
use super::*;
use crate::due::{
    BriefWork, Grant, WorkInput, WorkResult,
    schedule::{self, Notifications},
};
use jiff::Timestamp;
use tokio::{task::JoinHandle, time::Instant};

pub(super) struct Calendar {
    next: Instant,
    since: Timestamp,
    pending: Option<JoinHandle<Option<String>>>,
}

impl Calendar {
    pub(super) fn new() -> Self {
        Self {
            next: Instant::now(),
            since: Timestamp::now(),
            pending: None,
        }
    }

    pub(super) async fn tick(
        &mut self,
        gate: &Arc<SessionGate>,
        running: &Arc<Running>,
    ) {
        if Instant::now() < self.next
            || self.pending.as_ref().is_some_and(|job| !job.is_finished())
        {
            return;
        }
        let mut cursor = match self.pending.take() {
            Some(job) => job.await.ok().flatten(),
            None => None,
        };
        self.next = Instant::now() + Duration::from_secs(1);
        let gate = gate.clone();
        let running = running.clone();
        let since = self.since;
        self.pending = Some(tokio::task::spawn_blocking(move || {
            let work = ActiveWork {
                gate: &gate,
                running: &running,
            };
            Handle::current().block_on(running.pending.check(&work));
            let now = Timestamp::now();
            let result = Handle::current().block_on(schedule::wake(
                &running.harness,
                &work,
                &gate.workspace,
                &mut cursor,
                now,
                since,
            ));
            if result.is_err() {
                eprintln!("Flowy could not check every scheduled item");
            }
            cursor
        }));
    }
}

pub(super) struct ActiveWork<'a> {
    pub(super) gate: &'a Arc<SessionGate>,
    pub(super) running: &'a Arc<Running>,
}

impl BriefWork for ActiveWork<'_> {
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
