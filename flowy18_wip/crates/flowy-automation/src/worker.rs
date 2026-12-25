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

/// An occurrence this many ticks late counts as missed rather than due.
const MISSED_AFTER_TICKS: u32 = 2;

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
        self.inner.start_now(automation)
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

    fn missed_after_ms(&self) -> i64 {
        let late = self.config.tick.saturating_mul(MISSED_AFTER_TICKS);
        i64::try_from(late.as_millis()).unwrap_or(i64::MAX)
    }

    /// Each due automation moves its next run past now. An occurrence that
    /// is long overdue is recorded as `Missed` and not run; one whose
    /// automation is still running is recorded as `Skipped`.
    fn start_due(self: &Arc<Self>) -> Result<(), StoreError> {
        let now = (self.clock)();
        for automation in self.store.due(now)? {
            if !automation.enabled
                || automation.paused_reason.is_some()
                || !automation
                    .authorized(self.executor.account_key().as_deref())
                || !self.executor.is_ready(&automation)
            {
                continue;
            }
            let next = automation.trigger.next_after(now).ok().flatten();
            let missed = automation.next_run_at_ms.is_some_and(|due| {
                now.saturating_sub(due) > self.missed_after_ms()
            });
            let cancel = CancelToken::default();
            let mut inflight = self.inflight();
            if !self.active.load(Ordering::Acquire) {
                break;
            }
            let overlapping =
                inflight.values().any(|(id, _)| *id == automation.id);
            let run = if missed {
                Run::not_run(automation.id, RunStatus::Missed, now)
            } else if overlapping {
                Run::not_run(automation.id, RunStatus::Skipped, now)
            } else {
                Run::started(automation.id, now)
            };
            if !self.store.claim(&automation, next, &run)? {
                continue;
            }
            if run.status.is_final() {
                continue;
            }
            inflight.insert(run.id, (automation.id, cancel.clone()));
            drop(inflight);
            let inner = Arc::clone(self);
            self.runtime.spawn(async move {
                inner.execute(automation, run, cancel).await;
            });
        }
        Ok(())
    }

    /// One run outside the schedule. `next_run_at_ms` is not touched, so the
    /// next scheduled occurrence still happens as planned.
    fn start_now(
        self: &Arc<Self>,
        automation: &Automation,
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
        let cancel = CancelToken::default();
        {
            let mut inflight = self.inflight();
            if !self.active.load(Ordering::Acquire) {
                return Err(StartError::SignedOut);
            }
            if inflight.values().any(|(id, _)| *id == automation.id) {
                return Err(StartError::AlreadyRunning);
            }
            self.store.save_run(&run)?;
            inflight.insert(run.id, (automation.id, cancel.clone()));
        }
        let inner = Arc::clone(self);
        let (automation, started) = (automation.clone(), run.clone());
        self.runtime.spawn(async move {
            inner.execute(automation, started, cancel).await;
        });
        Ok(run)
    }

    async fn execute(
        self: Arc<Self>,
        automation: Automation,
        mut run: Run,
        cancel: CancelToken,
    ) {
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
            return;
        }
        if run.status != RunStatus::Cancelled
            && self.executor.deliver(&automation, &run).await
            && let Err(error) =
                self.store.mark_delivered(run.id, (self.clock)())
        {
            tracing::warn!(%error, run = %run.id, "recording delivery failed");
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
            self.executor.run(automation, run_id, cancel).await
        };
        timer.abort();
        if timed_out.load(Ordering::Acquire) {
            report.outcome = RunOutcome::Failed("timed out".to_owned());
        }
        report
    }
}
