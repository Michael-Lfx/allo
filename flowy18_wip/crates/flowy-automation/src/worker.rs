//! Background loop that turns due automations into runs.
//!
//! Each run goes to the executor as one independent agent run; its result is
//! written back to the automation's conversation after it ends. Starts
//! paused; the app resumes it after sign-in.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::runtime::Handle;
use tokio::sync::Notify;

use crate::executor::{CancelToken, RunExecutor, RunOutcome, RunReport};
use crate::model::{Automation, AutomationId, Run, RunId, RunStatus, now_ms};
use crate::store::{AutomationStore, StoreError};

const GRACE_MS: i64 = 60_000;
// Corrupt cursors must not monopolize a worker. The next tick resumes
// from the first unaccounted occurrence, not from the wall clock.
const MAX_OCCURRENCES_PER_TICK: usize = 3_660;

#[derive(Clone, Copy, Debug)]
pub struct WorkerConfig {
    pub tick: Duration,
    pub run_timeout: Duration,
}

impl Default for WorkerConfig {
    fn default() -> Self {
        Self {
            tick: Duration::from_secs(30),
            run_timeout: Duration::from_mins(10),
        }
    }
}

/// Why a run could not be started now.
#[derive(Debug, thiserror::Error)]
pub enum StartError {
    #[error("automations only run while the user is signed in")]
    SignedOut,
    #[error("this automation already has a run in progress")]
    AlreadyRunning,
    #[error("this automation is not ready to run")]
    NotReady,
    #[error(transparent)]
    Store(#[from] StoreError),
}

pub struct Worker {
    inner: Arc<WorkerState>,
}

impl std::fmt::Debug for Worker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Worker")
    }
}

struct WorkerState {
    clock: fn() -> i64,
    store: Arc<AutomationStore>,
    executor: Arc<dyn RunExecutor>,
    config: WorkerConfig,
    runtime: Handle,
    active: AtomicBool,
    stopped: AtomicBool,
    wake: Notify,
    inflight: Mutex<HashMap<RunId, (AutomationId, CancelToken)>>,
}

impl Worker {
    pub fn start(
        store: Arc<AutomationStore>,
        executor: Arc<dyn RunExecutor>,
        config: WorkerConfig,
        runtime: Handle,
    ) -> Self {
        Self::start_inner(store, executor, config, runtime, now_ms)
    }

    #[cfg(test)]
    pub(crate) fn start_with_clock(
        store: Arc<AutomationStore>,
        executor: Arc<dyn RunExecutor>,
        config: WorkerConfig,
        runtime: Handle,
        clock: fn() -> i64,
    ) -> Self {
        Self::start_inner(store, executor, config, runtime, clock)
    }

    fn start_inner(
        store: Arc<AutomationStore>,
        executor: Arc<dyn RunExecutor>,
        config: WorkerConfig,
        runtime: Handle,
        clock: fn() -> i64,
    ) -> Self {
        if let Some(key) = executor.account_key()
            && let Err(error) = store.bind_host(&key)
        {
            tracing::warn!(%error,"host binding failed");
        }
        let inner = Arc::new(WorkerState {
            clock,
            store,
            executor,
            config,
            runtime: runtime.clone(),
            active: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            wake: Notify::new(),
            inflight: Mutex::new(HashMap::new()),
        });
        let task = Arc::clone(&inner);
        runtime.spawn(async move {
            while !task.stopped.load(Ordering::Acquire) {
                if task.active.load(Ordering::Acquire) {
                    task.tick();
                }
                let _ = tokio::time::timeout(
                    task.config.tick,
                    task.wake.notified(),
                )
                .await;
            }
        });
        Self { inner }
    }

    pub fn wake(&self) {
        self.inner.wake.notify_one();
    }

    pub fn resume(&self) {
        self.inner.active.store(true, Ordering::Release);
        self.wake();
    }

    /// Stops scheduling and cancels every run in progress.
    pub fn pause(&self) {
        self.inner.active.store(false, Ordering::Release);
        self.cancel_inflight(|_| true);
    }

    pub fn cancel_automation(&self, id: AutomationId) {
        self.cancel_inflight(|automation| automation == id);
    }

    pub(crate) fn account_key(&self) -> Option<String> {
        self.inner
            .executor
            .account_key()
            .filter(|key| !key.trim().is_empty())
    }

    pub(crate) fn is_active(&self) -> bool {
        self.inner.active.load(Ordering::Acquire)
    }

    pub(crate) fn run_now(
        &self,
        automation: &Automation,
    ) -> Result<Run, StartError> {
        self.inner.start_now(automation, None)
    }

    pub(crate) fn run_trial(
        &self,
        automation: &Automation,
        on_failure: Box<dyn FnOnce(RunId) + Send>,
    ) -> Result<Run, StartError> {
        self.inner.start_now(automation, Some(on_failure))
    }

    /// Cancels a running run. Returns false if it already ended.
    pub fn cancel(&self, run_id: RunId) -> bool {
        self.inner
            .inflight()
            .get(&run_id)
            .is_some_and(|(_, token)| {
                token.cancel();
                true
            })
    }

    fn cancel_inflight(&self, matches: impl Fn(AutomationId) -> bool) {
        for (automation, token) in self.inner.inflight().values() {
            if matches(*automation) {
                token.cancel();
            }
        }
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.inner.stopped.store(true, Ordering::Release);
        self.inner.wake.notify_one();
    }
}

/// At most one occurrence can be dispatched after a wake. Coalesce all
/// preceding expired dates, iterating the calendar itself (including DST
/// gaps and weekly intervals), never fixed-length UTC days.
struct DuePlan {
    missed: Option<Run>,
    eligible: Option<i64>,
    next: Option<i64>,
}

impl DuePlan {
    fn for_task(task: &Automation, now: i64) -> Self {
        let zone = task.recovery_timezone().and_then(|name| {
            name.parse::<crate::schedule::IanaTimeZone>().ok()
        });
        let authorized = task.paused_reason.is_none()
            && task.grant.as_ref().is_some_and(|grant| {
                grant.covers(&task.action, task.access)
                    && (grant.recovery.is_none() || zone.is_some())
            });
        let local_day = |instant| {
            Some(
                chrono::DateTime::from_timestamp_millis(instant)?
                    .with_timezone(&zone?)
                    .date_naive(),
            )
        };
        let today = local_day(now);
        let mut plan = Self {
            missed: None,
            eligible: None,
            next: task.next_run_at_ms,
        };
        for _ in 0..MAX_OCCURRENCES_PER_TICK {
            let Some(due) = plan.next.filter(|&due| due <= now) else {
                break;
            };
            plan.next = task.trigger.next_after(due).ok().flatten();
            if authorized
                && (now.saturating_sub(due) <= GRACE_MS
                    || (today.is_some() && local_day(due) == today))
            {
                plan.eligible = Some(due);
                break;
            }
            if let Some(run) = &mut plan.missed {
                run.occurrence_count += 1;
                run.last_scheduled_at_ms = Some(due);
            } else {
                let mut run = Run::not_run(task.id, RunStatus::Missed, now);
                run.scheduled_at_ms = Some(due);
                run.last_scheduled_at_ms = Some(due);
                let reason = if task.access == crate::Access::Write {
                    "auto.missed_write"
                } else if zone.is_none() {
                    "auto.missed_legacy"
                } else {
                    "auto.missed_expired"
                };
                run.error = Some(reason.to_owned());
                plan.missed = Some(run);
            }
        }
        plan
    }
}

impl WorkerState {
    fn inflight(
        &self,
    ) -> MutexGuard<'_, HashMap<RunId, (AutomationId, CancelToken)>> {
        self.inflight.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn tick(self: &Arc<Self>) {
        if let Err(error) = self.start_due() {
            tracing::warn!(%error, "automation tick failed");
        }
    }

    fn start_due(self: &Arc<Self>) -> Result<(), StoreError> {
        for automation in self.store.due((self.clock)())? {
            if !automation.authorized(self.executor.account_key().as_deref()) {
                continue;
            }
            if !self.active.load(Ordering::Acquire) {
                break;
            }
            let task = automation.id;
            if let Err(error) = self.start_task(automation) {
                tracing::warn!(%error, %task, "automation occurrence unavailable");
            }
        }
        Ok(())
    }

    fn start_task(
        self: &Arc<Self>,
        automation: Automation,
    ) -> Result<(), StoreError> {
        let ready = self.executor.is_ready(&automation);
        let now = (self.clock)();
        let plan = DuePlan::for_task(&automation, now);
        let mut inflight = self.inflight();
        if !self.active.load(Ordering::Acquire) {
            return Ok(());
        }
        let mut records: Vec<_> = plan.missed.into_iter().collect();
        let Some(due) = plan.eligible else {
            if !records.is_empty() {
                self.store.claim_batch(&automation, plan.next, &records)?;
            }
            return Ok(());
        };
        if let Some(previous) = self.store.live_run(automation.id)? {
            // Yesterday's waiting claim is not an executing predecessor.
            // Leave today's cursor intact until the lease owner expires it.
            if self.store.run(previous)?.is_some_and(|run| {
                run.started_at_ms.is_none()
                    && run.scheduled_at_ms.is_some_and(|old| old < due)
            }) {
                self.store.record_wait(&automation, now)?;
                return Ok(());
            }
            let mut skipped =
                Run::not_run(automation.id, RunStatus::Skipped, now);
            skipped.scheduled_at_ms = Some(due);
            skipped.previous_run_id = Some(previous);
            records.push(skipped);
            self.store.claim_batch(&automation, plan.next, &records)?;
            return Ok(());
        }
        if !ready {
            // Leave today's occurrence due, even when advancing over
            // several missed dates in the same tick.
            let mut waiting = automation;
            if !records.is_empty() {
                if !self.store.claim_batch(&waiting, Some(due), &records)? {
                    return Ok(());
                }
                waiting.next_run_at_ms = Some(due);
            }
            self.store.record_wait(&waiting, now)?;
            return Ok(());
        }
        let mut run = Run::started(automation.id, now);
        run.scheduled_at_ms = Some(due);
        run.started_at_ms = None;
        let Some(lease) = self.store.try_lease(&run) else {
            // A competing worker is between lease and persistence. It
            // must get the chance to claim before we record a skip.
            self.store.record_wait(&automation, now)?;
            return Ok(());
        };
        records.push(run.clone());
        if !self.store.claim_batch(&automation, plan.next, &records)? {
            return Ok(());
        }
        let cancel = CancelToken::default();
        inflight.insert(run.id, (automation.id, cancel.clone()));
        drop(inflight);
        let inner = Arc::clone(self);
        self.runtime.spawn(async move {
            inner.execute(automation, run, cancel, Some(lease)).await;
        });
        Ok(())
    }

    /// One run outside the schedule. `next_run_at_ms` is not touched, so the
    /// next scheduled occurrence still happens as planned.
    fn start_now(
        self: &Arc<Self>,
        automation: &Automation,
        on_failure: Option<Box<dyn FnOnce(RunId) + Send>>,
    ) -> Result<Run, StartError> {
        if !self.active.load(Ordering::Acquire) {
            return Err(StartError::SignedOut);
        }
        if automation.owner_key.is_none()
            || automation.owner_key != self.executor.account_key()
            || !self.executor.is_ready(automation)
        {
            return Err(StartError::NotReady);
        }
        let run = Run::started(automation.id, (self.clock)());
        let lease = self
            .store
            .try_lease(&run)
            .ok_or(StartError::AlreadyRunning)?;
        let cancel = CancelToken::default();
        {
            let mut inflight = self.inflight();
            if !self.active.load(Ordering::Acquire) {
                return Err(StartError::SignedOut);
            }
            if inflight.values().any(|(id, _)| *id == automation.id) {
                return Err(StartError::AlreadyRunning);
            }
            if !self.store.claim_manual(automation, &run)? {
                return Err(StartError::NotReady);
            }
            inflight.insert(run.id, (automation.id, cancel.clone()));
        }
        let inner = Arc::clone(self);
        let (automation, started) = (automation.clone(), run.clone());
        self.runtime.spawn(async move {
            let id = started.id;
            if !inner
                .execute(automation, started, cancel, Some(lease))
                .await
                && let Some(release) = on_failure
            {
                release(id);
            }
        });
        Ok(run)
    }

    // An unstarted claim may outlive a transient host outage. Keep its
    // lease and identity until it is ready, revoked, or expires. A restart
    // still treats all unfinished claims as interrupted.
    async fn await_dispatch(
        &self,
        automation: &Automation,
        run: &mut Run,
        cancel: &CancelToken,
    ) -> bool {
        let eligible = |now| {
            self.active.load(Ordering::Acquire)
                && !self.stopped.load(Ordering::Acquire)
                && automation.authorized(self.executor.account_key().as_deref())
                && !cancel.is_cancelled()
                && DuePlan::for_task(automation, now).eligible
                    == run.scheduled_at_ms
        };
        loop {
            match self.store.get(automation.id) {
                Ok(Some(current)) if current.same_authority(automation) => {}
                Ok(_) => break,
                Err(error) => {
                    tracing::warn!(%error, run = %run.id, "cannot verify scheduled task");
                    break;
                }
            }
            let ready = self.executor.is_ready(automation);
            if !eligible((self.clock)()) {
                break;
            }
            if !ready
                && !matches!(self.store.run(run.id),Ok(Some(record)) if record.status == RunStatus::Running)
            {
                break;
            }
            if ready {
                let result =
                    self.store.start_claimed_run(automation, run.id, || {
                        let now = (self.clock)();
                        eligible(now).then_some(now)
                    });
                match result {
                    Ok(Some(_)) => {
                        // COMMIT itself can block behind readers too.
                        let now = (self.clock)();
                        if eligible(now) {
                            run.started_at_ms = Some(now);
                            return true;
                        }
                    }
                    Ok(None) => {}
                    Err(error) => {
                        tracing::warn!(%error, run = %run.id, "cannot persist scheduled dispatch");
                    }
                }
                break;
            }
            let _ = tokio::time::timeout(self.config.tick, cancel.cancelled())
                .await;
        }

        // A failed writer acquisition must not strand a one-shot claim.
        // Retry only the terminal write, never the executor.
        loop {
            let now = (self.clock)();
            let reason = DuePlan::for_task(automation, now)
                .missed
                .and_then(|miss| miss.error);
            match self.store.finish_unstarted(run.id, now, reason.as_deref()) {
                Ok(()) => break,
                Err(error) => {
                    tracing::warn!(%error, run = %run.id, "cannot finish unstarted claim");
                    if self.stopped.load(Ordering::Acquire) {
                        break;
                    }
                    tokio::time::sleep(self.config.tick).await;
                }
            }
        }
        false
    }

    async fn execute(
        self: Arc<Self>,
        automation: Automation,
        mut run: Run,
        cancel: CancelToken,
        lease: Option<crate::store::LiveRun>,
    ) -> bool {
        if run.scheduled_at_ms.is_some()
            && !self.await_dispatch(&automation, &mut run, &cancel).await
        {
            self.inflight().remove(&run.id);
            drop(lease);
            self.wake.notify_one();
            return false;
        }
        if run.scheduled_at_ms.is_none()
            && !matches!(self.store.get(automation.id),
            Ok(Some(current)) if current.same_authority(&automation) && current.updated_at_ms == automation.updated_at_ms)
        {
            cancel.cancel();
        }
        let report = self.run_with_timeout(&automation, run.id, cancel).await;
        self.inflight().remove(&run.id);

        run.work_id = report.work_id;
        run.output = report.output;
        run.finished_at_ms = Some((self.clock)());
        (run.status, run.error) = match report.outcome {
            RunOutcome::Partial => (RunStatus::Failed, Some("partial".into())),
            RunOutcome::Succeeded => (RunStatus::Succeeded, None),
            RunOutcome::Failed(message) => (RunStatus::Failed, Some(message)),
            RunOutcome::Cancelled => (RunStatus::Cancelled, None),
        };
        if let Err(error) = self.store.save_run(&run) {
            tracing::warn!(%error, run = %run.id, "saving automation run failed");
            return false;
        }
        // Delivery can wait for a busy conversation after the run is final.
        drop(lease);
        let delivered = run.status != RunStatus::Cancelled
            && self.executor.deliver(&automation, &run).await;
        if delivered
            && let Err(error) =
                self.store.mark_delivered(run.id, (self.clock)())
        {
            tracing::warn!(%error,run=%run.id,"recording delivery failed");
        }
        delivered
    }

    // Authorization can be revoked by another host. Poll the same
    // future, never restart it, and let the executor drain after cancellation.
    async fn run_authorized(
        &self,
        automation: &Automation,
        run_id: RunId,
        cancel: CancelToken,
    ) -> RunReport {
        let mut execution =
            self.executor.run(automation, run_id, cancel.clone());
        let trial =
            automation.paused_reason == Some(crate::PausedReason::Unconfirmed);
        let still_current = || {
            automation.owner_key == self.executor.account_key()
                && self.store.get(automation.id).ok().flatten().is_some_and(
                    |task| {
                        if trial {
                            task.same_review(automation)
                        } else {
                            task.same_authority(automation)
                        }
                    },
                )
        };
        loop {
            if let Ok(mut report) =
                tokio::time::timeout(Duration::from_millis(250), &mut execution)
                    .await
            {
                if !still_current() {
                    report.outcome = RunOutcome::Cancelled;
                }
                return report;
            }
            if cancel.is_cancelled() || !still_current() {
                cancel.cancel();
                let mut report = execution.await;
                report.outcome = RunOutcome::Cancelled;
                return report;
            }
        }
    }

    /// On timeout the run is cancelled through the same token, so the
    /// executor still stops the run before returning.
    async fn run_with_timeout(
        &self,
        automation: &Automation,
        run_id: RunId,
        cancel: CancelToken,
    ) -> RunReport {
        let timed_out = Arc::new(AtomicBool::new(false));
        let timer = {
            let (cancel, timed_out) = (cancel.clone(), Arc::clone(&timed_out));
            let limit = self.config.run_timeout;
            self.runtime.spawn(async move {
                tokio::time::sleep(limit).await;
                timed_out.store(true, Ordering::Release);
                cancel.cancel();
            })
        };
        let mut report = if cancel.is_cancelled()
            || automation.owner_key != self.executor.account_key()
        {
            RunReport::new(None, RunOutcome::Cancelled)
        } else {
            self.run_authorized(automation, run_id, cancel).await
        };
        timer.abort();
        if timed_out.load(Ordering::Acquire) {
            report.outcome = RunOutcome::Failed("timed out".to_owned());
        }
        report
    }
}

#[cfg(test)]
mod p07;
