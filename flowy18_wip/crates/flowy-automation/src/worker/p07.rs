use super::*;
use crate::executor::RunFuture;
use crate::model::{Access, Action, Grant};
use crate::schedule::TriggerSpec;

struct Probe(bool);

impl RunExecutor for Probe {
    fn account_key(&self) -> Option<String> {
        Some("test-a".into())
    }
    fn is_ready(&self, _: &Automation) -> bool {
        self.0
    }

    fn run<'a>(
        &'a self,
        _: &'a Automation,
        _: RunId,
        _: CancelToken,
    ) -> RunFuture<'a> {
        Box::pin(async { RunReport::new(None, RunOutcome::Succeeded) })
    }
}

fn legacy(due: i64, access: Access) -> Automation {
    let action = Action::AgentTask {
        prompt: "summary".into(),
    };
    Automation {
        id: AutomationId::generate(),
        owner_key: Some("test-a".into()),
        conversation_id: "session-A".into(),
        title: "Daily summary".into(),
        grant: Some(Grant::confirm(&action, access, due - 1)),
        action,
        trigger: TriggerSpec::Once {
            scheduled_at_ms: due,
        },
        access,
        enabled: true,
        paused_reason: None,
        next_run_at_ms: Some(due),
        created_at_ms: due - 1,
        updated_at_ms: due - 1,
        context_scope_json: None,
    }
}

fn setup(automation: &Automation, ready: bool, tick: Duration) -> Worker {
    let store = Arc::new(AutomationStore::open_in_memory().unwrap());
    store.save(automation).unwrap();
    let worker = Worker::start(
        store,
        Arc::new(Probe(ready)),
        WorkerConfig {
            tick,
            ..WorkerConfig::default()
        },
        Handle::current(),
    );
    worker.resume();
    worker
}

fn assert_missed(worker: &Worker, id: AutomationId) {
    worker.inner.start_due().unwrap();
    worker.inner.start_due().unwrap();
    let store = &worker.inner.store;
    let runs = store.runs_for(id, 10).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].status, RunStatus::Missed);
    assert!(runs[0].started_at_ms.is_none());
    assert_eq!(store.get(id).unwrap().unwrap().next_run_at_ms, None);
}

#[tokio::test]
async fn polling_interval_cannot_extend_write_grace() {
    let task = legacy(now_ms() - 60_001, Access::Write);
    assert_missed(&setup(&task, true, Duration::from_mins(5)), task.id);
}

#[tokio::test]
async fn legacy_once_without_timezone_must_not_gain_catch_up() {
    let task = legacy(now_ms() - 300_000, Access::Read);
    assert_missed(&setup(&task, true, Duration::from_mins(5)), task.id);
}

#[tokio::test]
async fn unavailable_executor_cannot_hide_expired_occurrence() {
    let task = legacy(now_ms() - 86_400_000, Access::Read);
    assert_missed(&setup(&task, false, Duration::from_secs(30)), task.id);
}

#[tokio::test]
async fn unavailable_executor_cannot_hide_overlap() {
    let task = legacy(now_ms() - 1_000, Access::Read);
    let worker = setup(&task, false, Duration::from_secs(30));
    let store = &worker.inner.store;
    let previous = Run::started(task.id, now_ms() - 2_000);
    let _lease = store.try_lease(&previous).unwrap();
    store.save_run(&previous).unwrap();
    worker.inner.start_due().unwrap();
    let runs = store.runs_for(task.id, 10).unwrap();
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0].status, RunStatus::Skipped);
    assert_eq!(runs[0].previous_run_id, Some(previous.id));
    assert!(runs[0].started_at_ms.is_none());
}

fn at(time: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(time)
        .unwrap()
        .timestamp_millis()
}

fn consent(task: &mut Automation, zone: &str) {
    let mut grant =
        Grant::confirm(&task.action, task.access, task.created_at_ms);
    grant.recovery = Some(crate::model::RecoveryGrant {
        trigger: task.trigger,
        timezone: zone.to_owned(),
        context_scope_json: task.context_scope_json.clone(),
        conversation_id: task.conversation_id.clone(),
        action: task.action.clone(),
        automation_id: task.id,
    });
    task.grant = Some(grant);
}

#[test]
fn once_grace_precedes_midnight_and_late_recovery_uses_saved_zone() {
    let due = at("2035-01-02T23:59:30+08:00");
    let mut task = legacy(due, Access::Read);
    consent(&mut task, "Asia/Shanghai");
    let on_time = DuePlan::for_task(&task, due + 60_000);
    assert_eq!(on_time.eligible, Some(due));
    assert!(on_time.next.is_none());
    let expired = DuePlan::for_task(&task, due + 60_001);
    assert_eq!(expired.eligible, None);
    assert_eq!(expired.missed.unwrap().scheduled_at_ms, Some(due));
    consent(&mut task, "UTC");
    let catch_up = DuePlan::for_task(&task, due + 60_001);
    assert_eq!(catch_up.eligible, Some(due));
    assert!(catch_up.next.is_none());
    task.conversation_id = "session-B".into();
    assert_eq!(DuePlan::for_task(&task, due).eligible, None);
}

fn daily(due: i64) -> Automation {
    let mut task = legacy(due, Access::Read);
    task.trigger = TriggerSpec::Calendar(crate::schedule::CalendarRule {
        time_zone: chrono_tz::Asia::Shanghai,
        local_time: chrono::NaiveTime::from_hms_opt(9, 0, 0).unwrap(),
        frequency: crate::schedule::CalendarFrequency::Daily,
    });
    consent(&mut task, "Asia/Shanghai");
    task
}

#[test]
fn weekly_off_day_never_replays_last_week() {
    let due = at("2035-01-01T09:00:00+08:00");
    let mut task = daily(due);
    if let TriggerSpec::Calendar(rule) = &mut task.trigger {
        rule.frequency = crate::schedule::CalendarFrequency::Weekly {
            weekday: chrono::Weekday::Mon,
        };
    }
    consent(&mut task, "Asia/Shanghai");
    let plan = DuePlan::for_task(&task, at("2035-01-09T09:05:00+08:00"));
    assert_eq!(plan.eligible, None);
    assert_eq!(plan.missed.unwrap().occurrence_count, 2);
    assert_eq!(plan.next, Some(at("2035-01-15T09:00:00+08:00")));
}

#[tokio::test]
async fn multiple_dates_are_accounted_for_without_losing_today() {
    let due = at("2035-01-01T09:00:00+08:00");
    let today = at("2035-01-09T09:00:00+08:00");
    for reminder in [false, true] {
        let mut task = daily(due);
        if reminder {
            task.action = Action::Reminder {
                text: "standup".into(),
            };
            consent(&mut task, "Asia/Shanghai");
        }
        let before = DuePlan::for_task(&task, today - 300_000);
        assert_eq!(before.next, Some(today));
        assert_eq!(before.eligible, None);
        assert_eq!(before.missed.unwrap().occurrence_count, 8);

        let store = Arc::new(AutomationStore::open_in_memory().unwrap());
        store.save(&task).unwrap();
        let worker = Worker::start_with_clock(
            store.clone(),
            Arc::new(Probe(true)),
            WorkerConfig::default(),
            Handle::current(),
            || at("2035-01-09T09:05:00+08:00"),
        );
        worker.resume();
        worker.inner.start_due().unwrap();
        worker.inner.start_due().unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while store
                .runs_for(task.id, 10)
                .unwrap()
                .iter()
                .any(|run| run.status == RunStatus::Running)
            {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let runs = store.runs_for(task.id, 10).unwrap();
        assert_eq!(runs.len(), 2);
        let missed = runs
            .iter()
            .find(|run| run.status == RunStatus::Missed)
            .unwrap();
        assert_eq!(missed.occurrence_count, 8);
        assert_eq!(missed.scheduled_at_ms, Some(due));
        assert_eq!(missed.last_scheduled_at_ms, Some(today - 86_400_000));
        let executed = runs
            .iter()
            .find(|run| run.status == RunStatus::Succeeded)
            .unwrap();
        assert_eq!(executed.scheduled_at_ms, Some(today));
        assert_eq!(executed.started_at_ms, Some(today + 300_000));
        assert_eq!(
            store.get(task.id).unwrap().unwrap().next_run_at_ms,
            Some(today + 86_400_000)
        );
    }
}

#[tokio::test]
async fn unready_host_keeps_only_today_waiting() {
    let task = daily(at("2035-01-01T09:00:00+08:00"));
    let store = Arc::new(AutomationStore::open_in_memory().unwrap());
    store.save(&task).unwrap();
    let worker = Worker::start_with_clock(
        store.clone(),
        Arc::new(Probe(false)),
        WorkerConfig::default(),
        Handle::current(),
        || at("2035-01-09T09:05:00+08:00"),
    );
    worker.resume();
    worker.inner.start_due().unwrap();
    worker.inner.start_due().unwrap();
    assert_eq!(
        store.waiting_since(task.id).unwrap(),
        Some(at("2035-01-09T09:05:00+08:00"))
    );
    let runs = store.runs_for(task.id, 10).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].occurrence_count, 8);
    assert_eq!(
        store.get(task.id).unwrap().unwrap().next_run_at_ms,
        Some(at("2035-01-09T09:00:00+08:00"))
    );
    worker.pause();
    let resumed = Worker::start_with_clock(
        store.clone(),
        Arc::new(Probe(true)),
        WorkerConfig::default(),
        Handle::current(),
        || at("2035-01-09T09:06:00+08:00"),
    );
    resumed.resume();
    resumed.inner.start_due().unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while store.live_run(task.id).unwrap().is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(store.waiting_since(task.id).unwrap(), None);
    let resumed_runs = store.runs_for(task.id, 10).unwrap();
    assert_eq!(resumed_runs.len(), 2);
    assert_eq!(resumed_runs[0].status, RunStatus::Succeeded);
    assert_eq!(
        resumed_runs[0].started_at_ms,
        Some(at("2035-01-09T09:06:00+08:00"))
    );
}

#[test]
fn dst_gap_is_not_a_missed_occurrence_and_fold_runs_once() {
    for (due, hour, now, count) in [
        (
            "2035-03-10T02:30:00-05:00",
            2,
            "2035-03-12T02:35:00-04:00",
            1,
        ),
        (
            "2035-11-03T01:30:00-04:00",
            1,
            "2035-11-05T01:35:00-05:00",
            2,
        ),
    ] {
        let mut task = daily(at(due));
        if let TriggerSpec::Calendar(rule) = &mut task.trigger {
            rule.time_zone = chrono_tz::America::New_York;
            rule.local_time =
                chrono::NaiveTime::from_hms_opt(hour, 30, 0).unwrap();
        }
        consent(&mut task, "America/New_York");
        let plan = DuePlan::for_task(&task, at(now));
        assert_eq!(plan.eligible, Some(at(now) - 300_000));
        assert_eq!(plan.missed.unwrap().occurrence_count, count);
    }
}

#[test]
fn very_old_cursor_preserves_unaccounted_dates_for_the_next_batch() {
    let mut task = daily(at("2000-01-01T09:00:00+08:00"));
    let now = at("2035-01-09T09:05:00+08:00");
    let first = DuePlan::for_task(&task, now);
    assert_eq!(first.missed.unwrap().occurrence_count, 3660);
    assert!(first.next.unwrap() < now);
    task.next_run_at_ms = first.next;
    let second = DuePlan::for_task(&task, now);
    assert_eq!(second.missed.unwrap().scheduled_at_ms, first.next);
}

#[tokio::test]
async fn revoked_grant_between_claim_and_dispatch_prevents_execution() {
    let task = legacy(now_ms() - 1_000, Access::Read);
    let worker = setup(&task, true, Duration::from_secs(30));
    worker.inner.start_due().unwrap();
    let store = &worker.inner.store;
    let mut revoked = store.get(task.id).unwrap().unwrap();
    revoked.grant = None;
    store.save(&revoked).unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while store.live_run(task.id).unwrap().is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let runs = store.runs_for(task.id, 10).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].status, RunStatus::Missed);
    assert_eq!(runs[0].started_at_ms, None);
}

#[tokio::test]
async fn dispatch_retry_isolates_broken_lease_from_next_task() {
    let root =
        std::env::temp_dir().join(format!("p07-{}", AutomationId::generate()));
    let db = root.join("automation.sqlite3");
    let store = Arc::new(AutomationStore::open(&db).unwrap());
    store.bind_host("test-a").unwrap();
    let blocked = legacy(now_ms() - 2_000, Access::Read);
    let healthy = legacy(now_ms() - 1_000, Access::Read);
    store.save(&blocked).unwrap();
    store.save(&healthy).unwrap();
    let prior = Run::started(blocked.id, now_ms() - 3_000);
    store.save_run(&prior).unwrap();
    flowy_core::fs::create_dir_all(
        db.with_added_extension(format!("{}.lock", blocked.id)),
    )
    .unwrap();
    let worker = Worker::start(
        store.clone(),
        Arc::new(Probe(true)),
        WorkerConfig::default(),
        Handle::current(),
    );
    worker.resume();
    let result = worker.inner.start_due();
    let runs = store.runs_for(healthy.id, 5).unwrap();
    let preserved = store.run(prior.id).unwrap().unwrap();
    worker.pause();
    drop(worker);
    drop(store);
    tokio::task::yield_now().await;
    flowy_core::fs::remove_dir_all(&root).unwrap();
    assert_eq!(runs.len(), 1, "later task blocked by {result:?}");
    assert_eq!(preserved.status, RunStatus::Running);
}

struct FlappingProbe(std::sync::atomic::AtomicUsize);

impl RunExecutor for FlappingProbe {
    fn account_key(&self) -> Option<String> {
        Some("test-a".into())
    }
    fn is_ready(&self, _: &Automation) -> bool {
        self.0.fetch_add(1, Ordering::SeqCst) != 1
    }

    fn run<'a>(
        &'a self,
        _: &'a Automation,
        _: RunId,
        _: CancelToken,
    ) -> RunFuture<'a> {
        Box::pin(async { RunReport::new(None, RunOutcome::Succeeded) })
    }
}

#[tokio::test]
async fn dispatch_retry_recovers_same_claim_after_readiness_flaps() {
    let task = legacy(now_ms() - 1_000, Access::Read);
    let store = Arc::new(AutomationStore::open_in_memory().unwrap());
    store.save(&task).unwrap();
    let worker = Worker::start(
        store.clone(),
        Arc::new(FlappingProbe(0.into())),
        WorkerConfig {
            tick: Duration::from_millis(10),
            ..WorkerConfig::default()
        },
        Handle::current(),
    );
    worker.resume();
    worker.inner.start_due().unwrap();
    let claimed = store.runs_for(task.id, 5).unwrap()[0].id;
    tokio::time::timeout(Duration::from_secs(5), async {
        while store.live_run(task.id).unwrap().is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let runs = store.runs_for(task.id, 5).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].id, claimed);
    assert_eq!(runs[0].status, RunStatus::Succeeded);
}

async fn settle(worker: &Worker) {
    tokio::time::timeout(Duration::from_secs(3), async {
        while !worker.inner.inflight().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn review_r1_reauthorization_cannot_revive_an_old_claim() {
    use crate::AutomationService;
    let due = at("2099-01-02T09:00:00+08:00");
    for pause in [true, false] {
        let task = daily(due);
        let store = Arc::new(AutomationStore::open_in_memory().unwrap());
        store.save(&task).unwrap();
        let worker = Worker::start_with_clock(
            store.clone(),
            Arc::new(Probe(true)),
            WorkerConfig::default(),
            Handle::current(),
            || at("2099-01-02T09:05:00+08:00"),
        );
        worker.resume();
        worker.inner.start_due().unwrap();
        let run = store.runs_for(task.id, 1).unwrap()[0].id;
        let service = AutomationService::new(store.clone(), worker);
        if pause {
            service.pause(task.id).unwrap();
            service.resume(task.id).unwrap();
        } else {
            let current = service.get(task.id).unwrap();
            let off = service.set_same_day_recovery(&current, false).unwrap();
            service.set_same_day_recovery(&off, true).unwrap();
        }
        tokio::task::yield_now().await;
        let record = store.run(run).unwrap().unwrap();
        assert_eq!(record.status, RunStatus::Missed);
        assert_eq!(record.started_at_ms, None);
    }
}

#[tokio::test]
async fn review_r2_dispatch_rechecks_time_after_entering_writer() {
    static READS: std::sync::atomic::AtomicUsize =
        std::sync::atomic::AtomicUsize::new(0);
    let task = legacy(1000, Access::Write);
    let store = Arc::new(AutomationStore::open_in_memory().unwrap());
    store.save(&task).unwrap();
    let worker = Worker::start_with_clock(
        store.clone(),
        Arc::new(Probe(true)),
        WorkerConfig::default(),
        Handle::current(),
        || {
            if READS.fetch_add(1, Ordering::SeqCst) < 2 {
                61000
            } else {
                61001
            }
        },
    );
    worker.inner.active.store(true, Ordering::Release);
    // Call the dispatch path directly so polling cannot advance the clock.
    let mut run = Run::started(task.id, (worker.inner.clock)());
    run.scheduled_at_ms = task.next_run_at_ms;
    run.started_at_ms = None;
    assert!(store.claim(&task, None, &run).unwrap());
    assert!(
        !worker
            .inner
            .await_dispatch(&task, &mut run, &CancelToken::default())
            .await
    );
    assert_eq!(
        store.run(run.id).unwrap().unwrap().status,
        RunStatus::Missed
    );
}

#[tokio::test]
async fn review_r3_old_unstarted_claim_cannot_skip_today() {
    static DAY: AtomicBool = AtomicBool::new(false);
    let task = daily(at("2035-01-02T09:00:00+08:00"));
    let store = Arc::new(AutomationStore::open_in_memory().unwrap());
    store.save(&task).unwrap();
    let worker = Worker::start_with_clock(
        store.clone(),
        Arc::new(Probe(true)),
        WorkerConfig::default(),
        Handle::current(),
        || {
            if DAY.load(Ordering::Acquire) {
                at("2035-01-03T09:05:00+08:00")
            } else {
                at("2035-01-02T09:05:00+08:00")
            }
        },
    );
    worker.resume();
    worker.inner.start_due().unwrap();
    DAY.store(true, Ordering::Release);
    worker.inner.start_due().unwrap();
    settle(&worker).await;
    worker.inner.start_due().unwrap();
    settle(&worker).await;
    let runs = store.runs_for(task.id, 5).unwrap();
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[1].status, RunStatus::Missed);
    assert_eq!(runs[0].status, RunStatus::Succeeded);
}

#[tokio::test]
async fn review_r5_dispatch_failure_finishes_unstarted_once() {
    let root = std::env::temp_dir()
        .join(format!("dispatch-{}", AutomationId::generate()));
    let path = root.join("db");
    let task = legacy(now_ms() - 1000, Access::Read);
    let store = Arc::new(AutomationStore::open(&path).unwrap());
    store.save(&task).unwrap();
    crate::store::open_sqlite(&path).unwrap().execute_batch(
        "CREATE TRIGGER deny_start BEFORE UPDATE OF started_at_ms ON runs WHEN NEW.started_at_ms IS NOT NULL BEGIN SELECT RAISE(FAIL,'dispatch unavailable'); END;"
    ).unwrap();
    let worker = Worker::start(
        store.clone(),
        Arc::new(Probe(true)),
        WorkerConfig::default(),
        Handle::current(),
    );
    worker.resume();
    worker.inner.start_due().unwrap();
    settle(&worker).await;
    let run = store.runs_for(task.id, 1).unwrap().remove(0);
    drop(worker);
    drop(store);
    tokio::task::yield_now().await;
    flowy_core::fs::remove_dir_all(root).unwrap();
    assert_eq!(run.status, RunStatus::Missed);
    assert_eq!(run.started_at_ms, None);
}

#[tokio::test]
async fn review_r1_manual_cannot_run_deleted_or_replaced_snapshot() {
    let task = legacy(now_ms() + 60_000, Access::Read);
    let worker = setup(&task, true, Duration::from_secs(30));
    let store = &worker.inner.store;
    let run = worker.run_now(&task).unwrap();
    let mut changed = task.clone();
    changed.grant = None;
    store.save(&changed).unwrap();
    settle(&worker).await;
    assert_eq!(
        store.run(run.id).unwrap().unwrap().status,
        RunStatus::Cancelled
    );
    store.delete(task.id).unwrap();
    assert!(worker.run_now(&task).is_err());
}
