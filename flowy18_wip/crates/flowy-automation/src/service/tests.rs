use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use tokio::runtime::Handle;

use super::*;
use crate::executor::{
    CancelToken, RunExecutor, RunFuture, RunOutcome, RunReport,
};
use crate::model::{Access, RunStatus};
use crate::schedule::{CalendarFrequency, CalendarRule, TriggerSpec};
use crate::worker::WorkerConfig;

struct FakeExecutor {
    account: Mutex<String>,
    deny_delivery: AtomicBool,
    calls: AtomicUsize,
    ready: AtomicBool,
    /// Conversation each run was dispatched into.
    conversations: Mutex<Vec<String>>,
    /// `None` waits until cancelled.
    outcome: Mutex<Option<RunOutcome>>,
}

impl Default for FakeExecutor {
    fn default() -> Self {
        Self {
            account: Mutex::new("A".into()),
            deny_delivery: AtomicBool::new(false),
            calls: AtomicUsize::new(0),
            ready: AtomicBool::new(true),
            conversations: Mutex::new(Vec::new()),
            outcome: Mutex::new(None),
        }
    }
}

impl FakeExecutor {
    fn returning(outcome: Option<RunOutcome>) -> Arc<Self> {
        Arc::new(Self {
            outcome: Mutex::new(outcome),
            ..Self::default()
        })
    }
}

impl RunExecutor for FakeExecutor {
    fn deliver<'a>(
        &'a self,
        _: &'a Automation,
        _: &'a Run,
    ) -> crate::DeliverFuture<'a> {
        Box::pin(async move { !self.deny_delivery.load(Ordering::SeqCst) })
    }
    fn account_key(&self) -> Option<String> {
        Some(self.account.lock().unwrap().clone())
    }

    fn is_ready(&self, _automation: &Automation) -> bool {
        self.ready.load(Ordering::Acquire)
    }

    fn run<'a>(
        &'a self,
        automation: &'a Automation,
        _run_id: RunId,
        cancel: CancelToken,
    ) -> RunFuture<'a> {
        Box::pin(async move {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.conversations
                .lock()
                .unwrap()
                .push(automation.conversation_id.clone());
            let outcome = self.outcome.lock().unwrap().clone();
            let outcome = if let Some(outcome) = outcome {
                outcome
            } else {
                cancel.cancelled().await;
                RunOutcome::Cancelled
            };
            RunReport::new(Some("w-1".to_owned()), outcome)
        })
    }
}

struct Harness {
    service: AutomationService,
    store: Arc<AutomationStore>,
    executor: Arc<FakeExecutor>,
}

fn harness(outcome: Option<RunOutcome>, run_timeout: Duration) -> Harness {
    timed_harness(outcome, run_timeout, Duration::from_secs(3600), now_ms)
}

fn timed_harness(
    outcome: Option<RunOutcome>,
    run_timeout: Duration,
    tick: Duration,
    clock: fn() -> i64,
) -> Harness {
    let store = Arc::new(AutomationStore::open_in_memory().unwrap());
    let executor = FakeExecutor::returning(outcome);
    let worker = Worker::start_with_clock(
        Arc::clone(&store),
        executor.clone(),
        WorkerConfig { tick, run_timeout },
        Handle::current(),
        clock,
    );
    Harness {
        service: AutomationService::new(Arc::clone(&store), worker),
        store,
        executor,
    }
}

fn daily() -> TriggerSpec {
    TriggerSpec::Calendar(CalendarRule {
        time_zone: "Etc/UTC".parse().unwrap(),
        local_time: chrono::NaiveTime::from_hms_opt(9, 0, 0).unwrap(),
        frequency: CalendarFrequency::Daily,
    })
}

fn agent_task() -> AutomationInput {
    AutomationInput {
        title: " Daily summary ".to_owned(),
        action: Action::AgentTask {
            prompt: "summarise my inbox".to_owned(),
        },
        trigger: daily(),
        access: Access::Read,
    }
}

/// Makes `automation` just due, so the next tick starts it.
fn make_due(h: &Harness, automation: &Automation) {
    make_due_ago(h, automation, 1_000);
}

/// Makes `automation` due `ago_ms` ago. Far enough back counts as missed.
fn make_due_ago(h: &Harness, automation: &Automation, ago_ms: i64) {
    let mut due = automation.clone();
    due.next_run_at_ms = Some(now_ms() - ago_ms);
    h.store.save(&due).unwrap();
    h.service.worker.wake();
}

async fn wait_runs(
    service: &AutomationService,
    id: AutomationId,
    done: impl Fn(&[Run]) -> bool,
) -> Vec<Run> {
    let limit = flowy_core::test_wait_timeout(Duration::from_secs(5));
    let deadline = tokio::time::Instant::now() + limit;
    while tokio::time::Instant::now() < deadline {
        let runs = service.history(id, 10).unwrap();
        if done(&runs) {
            return runs;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("runs of {id} did not settle within {limit:?}");
}

async fn wait_executor_calls(executor: &FakeExecutor, min_calls: usize) {
    let limit = flowy_core::test_wait_timeout(Duration::from_secs(5));
    let deadline = tokio::time::Instant::now() + limit;
    while tokio::time::Instant::now() < deadline {
        if executor.calls.load(Ordering::SeqCst) >= min_calls {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!(
        "executor calls did not reach {min_calls} within {limit:?} (saw {})",
        executor.calls.load(Ordering::SeqCst)
    );
}

fn any_final(runs: &[Run]) -> bool {
    runs.iter().any(|run| run.status.is_final())
}

const LONG: Duration = Duration::from_secs(60);

#[tokio::test(flavor = "multi_thread")]
async fn create_binds_the_conversation_and_schedules_the_next_run() {
    let h = harness(Some(RunOutcome::Succeeded), LONG);
    let automation = h.service.create("r-1", agent_task()).unwrap();
    assert_eq!(automation.title, "Daily summary");
    assert_eq!(automation.conversation_id, "r-1");
    assert!(automation.next_run_at_ms.unwrap() > now_ms());
    assert_eq!(h.service.list_for("r-1").unwrap(), vec![automation]);
    assert_eq!(h.service.list_for("r-2").unwrap(), vec![]);
    assert!(matches!(
        h.service.create(" ", agent_task()),
        Err(ServiceError::Invalid(_))
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn missed_occurrences_run_once_in_the_owning_conversation() {
    let h = harness(Some(RunOutcome::Succeeded), LONG);
    let automation = h.service.create("r-1", agent_task()).unwrap();
    make_due(&h, &automation);
    h.service.set_signed_in(true);

    let runs = wait_runs(&h.service, automation.id, any_final).await;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].status, RunStatus::Succeeded);
    assert_eq!(runs[0].work_id.as_deref(), Some("w-1"));
    assert_eq!(*h.executor.conversations.lock().unwrap(), vec!["r-1"]);
    assert!(
        h.service
            .get(automation.id)
            .unwrap()
            .next_run_at_ms
            .unwrap()
            > now_ms()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn signed_out_worker_starts_nothing() {
    let h = harness(Some(RunOutcome::Succeeded), LONG);
    let automation = h.service.create("r-1", agent_task()).unwrap();
    make_due(&h, &automation);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(h.service.history(automation.id, 10).unwrap(), vec![]);
    assert_eq!(h.executor.calls.load(Ordering::SeqCst), 0);

    h.service.set_signed_in(true);
    wait_runs(&h.service, automation.id, any_final).await;
    assert_eq!(h.executor.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_and_sign_out_stop_a_running_run() {
    let h = harness(None, LONG);
    h.service.set_signed_in(true);
    let automation = h.service.create("r-1", agent_task()).unwrap();
    make_due(&h, &automation);
    let runs = wait_runs(&h.service, automation.id, |runs| {
        runs.iter().any(|run| run.status == RunStatus::Running)
    })
    .await;
    // Wait until the executor has picked it up before cancelling.
    wait_executor_calls(&h.executor, 1).await;
    assert!(h.service.cancel(runs[0].id));
    let runs = wait_runs(&h.service, automation.id, any_final).await;
    assert_eq!(runs[0].status, RunStatus::Cancelled);
    assert!(!h.service.cancel(runs[0].id));

    let second = h.service.create("r-1", agent_task()).unwrap();
    make_due(&h, &second);
    wait_runs(&h.service, second.id, |runs| !runs.is_empty()).await;
    wait_executor_calls(&h.executor, 2).await;
    h.service.set_signed_in(false);
    let runs = wait_runs(&h.service, second.id, any_final).await;
    assert_eq!(runs[0].status, RunStatus::Cancelled);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_that_exceeds_the_limit_fails_as_timed_out() {
    let h = harness(None, Duration::from_millis(50));
    h.service.set_signed_in(true);
    let automation = h.service.create("r-1", agent_task()).unwrap();
    make_due(&h, &automation);
    let runs = wait_runs(&h.service, automation.id, any_final).await;
    assert_eq!(runs[0].status, RunStatus::Failed);
    assert_eq!(runs[0].error.as_deref(), Some("timed out"));
}

#[tokio::test(flavor = "multi_thread")]
async fn paused_automations_are_not_due_and_resume_skips_missed_runs() {
    let h = harness(Some(RunOutcome::Succeeded), LONG);
    h.service.set_signed_in(true);
    let automation = h.service.create("r-1", agent_task()).unwrap();
    let paused = h.service.pause(automation.id).unwrap();
    assert!(!paused.enabled);
    assert_eq!(paused.next_run_at_ms, None);
    let resumed = h.service.resume(automation.id).unwrap();
    assert!(resumed.next_run_at_ms.unwrap() > now_ms());
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(h.executor.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn update_keeps_the_conversation_and_delete_conversation_removes_all() {
    let h = harness(Some(RunOutcome::Succeeded), LONG);
    let first = h.service.create("r-1", agent_task()).unwrap();
    h.service.create("r-1", agent_task()).unwrap();
    let other = h.service.create("r-2", agent_task()).unwrap();

    let updated = h
        .service
        .update(
            first.id,
            AutomationInput {
                title: "Stand-up".to_owned(),
                action: Action::Reminder {
                    text: "Stand-up in 5 minutes".to_owned(),
                },
                ..agent_task()
            },
        )
        .unwrap();
    assert_eq!(updated.conversation_id, "r-1");
    assert_eq!(updated.title, "Stand-up");

    h.service.delete_conversation("r-1").unwrap();
    assert_eq!(h.service.list().unwrap(), vec![other]);
    assert!(matches!(
        h.service.delete(first.id),
        Err(ServiceError::NotFound)
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn run_now_starts_one_run_and_keeps_the_schedule() {
    let h = harness(None, LONG);
    let automation = h.service.create("r-1", agent_task()).unwrap();
    assert!(matches!(
        h.service.run_now(automation.id),
        Err(ServiceError::Start(StartError::SignedOut))
    ));

    h.service.set_signed_in(true);
    let run = h.service.run_now(automation.id).unwrap();
    assert_eq!(run.status, RunStatus::Running);
    assert!(matches!(
        h.service.run_now(automation.id),
        Err(ServiceError::Start(StartError::AlreadyRunning))
    ));
    wait_executor_calls(&h.executor, 1).await;
    assert_eq!(*h.executor.conversations.lock().unwrap(), vec!["r-1"]);
    assert_eq!(
        h.service.get(automation.id).unwrap().next_run_at_ms,
        automation.next_run_at_ms
    );

    assert!(h.service.cancel(run.id));
    let runs = wait_runs(&h.service, automation.id, any_final).await;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].id, run.id);
    assert_eq!(runs[0].status, RunStatus::Cancelled);
    assert!(matches!(
        h.service.run_now(AutomationId::generate()),
        Err(ServiceError::NotFound)
    ));
}

#[tokio::test]
async fn expired_one_time_schedules_are_rejected_on_create_and_update() {
    let h = harness(Some(RunOutcome::Succeeded), Duration::from_secs(1));
    let expired = AutomationInput {
        trigger: TriggerSpec::Once {
            scheduled_at_ms: now_ms() - 1_000,
        },
        ..agent_task()
    };
    assert!(matches!(
        h.service.create("r-1", expired.clone()),
        Err(ServiceError::Invalid(_))
    ));
    let original = h.service.create("r-1", agent_task()).unwrap();
    assert!(matches!(
        h.service.update(original.id, expired),
        Err(ServiceError::Invalid(_))
    ));
    assert_eq!(h.service.get(original.id).unwrap(), original);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_long_overdue_occurrence_is_recorded_as_missed_and_not_run() {
    // Just before today's 09:00 occurrence. Leave the current day pending.
    const TODAY: i64 = 2_051_308_800_000;
    let h = timed_harness(
        Some(RunOutcome::Succeeded),
        LONG,
        Duration::from_secs(30),
        || TODAY + 8 * 3_600_000 + 55 * 60_000,
    );
    let mut automation = h.service.create("r-1", agent_task()).unwrap();
    automation.next_run_at_ms = Some(TODAY - 3 * 86_400_000 + 9 * 3_600_000);
    h.store.save(&automation).unwrap();
    h.service.set_signed_in(true);

    let runs = wait_runs(&h.service, automation.id, any_final).await;
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].status, RunStatus::Missed);
    assert_eq!(runs[0].occurrence_count, 3);
    assert_eq!(
        h.service.get(automation.id).unwrap().next_run_at_ms,
        Some(TODAY + 9 * 3_600_000)
    );
    assert_eq!(h.executor.calls.load(Ordering::SeqCst), 0);
    assert!(
        h.service
            .get(automation.id)
            .unwrap()
            .next_run_at_ms
            .unwrap()
            > now_ms()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn an_occurrence_while_the_same_automation_runs_is_skipped() {
    let h = harness(None, LONG);
    h.service.set_signed_in(true);
    let automation = h.service.create("r-1", agent_task()).unwrap();
    let running = h.service.run_now(automation.id).unwrap();
    wait_executor_calls(&h.executor, 1).await;

    make_due(&h, &automation);
    let runs = wait_runs(&h.service, automation.id, |runs| {
        runs.iter().any(|run| run.status == RunStatus::Skipped)
    })
    .await;
    assert_eq!(runs.len(), 2);
    assert_eq!(h.executor.calls.load(Ordering::SeqCst), 1);
    assert!(h.service.cancel(running.id));
}

#[tokio::test(flavor = "multi_thread")]
async fn an_agent_created_automation_waits_for_confirmation_before_running() {
    let h = harness(Some(RunOutcome::Succeeded), LONG);
    let pending = h.service.create_pending("r-1", agent_task()).unwrap();
    assert!(!pending.enabled);
    assert_eq!(pending.paused_reason, Some(PausedReason::Unconfirmed));
    assert!(pending.grant.is_none());
    assert_eq!(pending.next_run_at_ms, None);

    // Even when its time comes, an unconfirmed automation never starts.
    make_due(&h, &pending);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(h.executor.calls.load(Ordering::SeqCst), 0);
    assert_eq!(h.service.history(pending.id, 10).unwrap().len(), 0);

    // It cannot be resumed around the confirmation either.
    assert!(matches!(
        h.service.resume(pending.id),
        Err(ServiceError::Invalid(_))
    ));

    assert!(h.service.review(&pending).is_none());
    h.service.set_signed_in(true);
    let run = start_trial(&h.service, pending.id);
    wait_runs(&h.service, pending.id, any_final).await;
    let confirmed =
        h.service.finish_trial(pending.id, run.id).unwrap().unwrap();
    assert!(confirmed.enabled);
    assert_eq!(confirmed.paused_reason, None);
    assert!(confirmed.grant.is_some());
    assert!(confirmed.next_run_at_ms.is_some());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_test_run_does_not_let_the_automation_be_confirmed() {
    let h = harness(Some(RunOutcome::Failed("exit 1".to_owned())), LONG);
    h.service.set_signed_in(true);
    let pending = h.service.create_pending("r-1", agent_task()).unwrap();
    let trial = start_trial(&h.service, pending.id);
    let runs = wait_runs(&h.service, pending.id, any_final).await;
    assert_eq!(runs[0].status, RunStatus::Failed);
    // Even a dispatch failure with no delivery callback permits a fresh review.
    let next = h.service.review(&pending).unwrap();

    assert!(
        h.service
            .finish_trial(pending.id, trial.id)
            .unwrap()
            .is_none()
    );
    let still = h.service.get(pending.id).unwrap();
    assert_eq!(h.service.review(&still), Some(next));
    assert!(!still.enabled);
    assert_eq!(still.paused_reason, Some(PausedReason::Unconfirmed));
    assert_eq!(still.next_run_at_ms, None);
}

#[tokio::test(flavor = "multi_thread")]
async fn editing_the_prompt_after_a_good_test_requires_a_new_test() {
    let h = harness(Some(RunOutcome::Succeeded), LONG);
    h.service.set_signed_in(true);
    let pending = h.service.create_pending("r-1", agent_task()).unwrap();
    let trial = start_trial(&h.service, pending.id);
    wait_runs(&h.service, pending.id, any_final).await;
    h.service
        .update(
            pending.id,
            AutomationInput {
                action: Action::AgentTask {
                    prompt: "a different prompt".to_owned(),
                },
                ..agent_task()
            },
        )
        .unwrap();
    assert!(
        h.service
            .finish_trial(pending.id, trial.id)
            .unwrap()
            .is_none()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn finish_trial_enables_only_after_a_successful_test_run() {
    let h = harness(Some(RunOutcome::Succeeded), LONG);
    h.service.set_signed_in(true);
    let pending = h.service.create_pending("r-1", agent_task()).unwrap();

    let trial = Run::started(pending.id, now_ms());
    // No test run yet: nothing happens and it stays paused.
    assert!(
        h.service
            .finish_trial(pending.id, trial.id)
            .unwrap()
            .is_none()
    );
    assert!(!h.service.get(pending.id).unwrap().enabled);

    let trial = start_trial(&h.service, pending.id);
    wait_runs(&h.service, pending.id, any_final).await;

    let confirmed = h
        .service
        .finish_trial(pending.id, trial.id)
        .unwrap()
        .expect("a verified automation is confirmed");
    assert!(confirmed.enabled);
    assert!(confirmed.grant.is_some());
    assert!(confirmed.next_run_at_ms.is_some());

    // Already confirmed: a later test run does nothing more.
    assert!(
        h.service
            .finish_trial(pending.id, trial.id)
            .unwrap()
            .is_none()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_reminder_can_be_confirmed_without_a_test_run() {
    let h = harness(Some(RunOutcome::Succeeded), LONG);
    let pending = h
        .service
        .create_pending(
            "r-1",
            AutomationInput {
                action: Action::Reminder {
                    text: "Stand-up".to_owned(),
                },
                ..agent_task()
            },
        )
        .unwrap();
    h.service.set_signed_in(true);
    assert!(
        h.service
            .approve(pending.id, h.service.review(&pending).unwrap())
            .unwrap()
            .is_none()
    );
    assert!(h.service.get(pending.id).unwrap().enabled);
    assert_eq!(h.service.history(pending.id, 1).unwrap().len(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn changing_the_prompt_needs_confirmation_but_the_title_does_not() {
    let h = harness(Some(RunOutcome::Succeeded), LONG);
    let created = h.service.create("r-1", agent_task()).unwrap();
    assert!(created.grant.is_some());

    let renamed = h
        .service
        .update(
            created.id,
            AutomationInput {
                title: "Renamed".to_owned(),
                ..agent_task()
            },
        )
        .unwrap();
    assert!(renamed.enabled);
    assert_eq!(renamed.paused_reason, None);
    assert_eq!(renamed.grant, created.grant);

    let edited = h
        .service
        .update(
            created.id,
            AutomationInput {
                action: Action::AgentTask {
                    prompt: "something else".to_owned(),
                },
                ..agent_task()
            },
        )
        .unwrap();
    assert!(!edited.enabled);
    assert_eq!(edited.paused_reason, Some(PausedReason::Unconfirmed));
    assert_eq!(edited.next_run_at_ms, None);
    assert!(matches!(
        h.service.resume(created.id),
        Err(ServiceError::Invalid(_))
    ));

    h.service.set_signed_in(true);
    let trial = start_trial(&h.service, created.id);
    wait_runs(&h.service, created.id, any_final).await;
    let confirmed = h
        .service
        .finish_trial(created.id, trial.id)
        .unwrap()
        .unwrap();
    assert!(confirmed.enabled);
    assert_eq!(confirmed.paused_reason, None);
    assert!(confirmed.next_run_at_ms.is_some());

    let wider = h
        .service
        .update(
            created.id,
            AutomationInput {
                action: Action::AgentTask {
                    prompt: "something else".to_owned(),
                },
                access: Access::Write,
                ..agent_task()
            },
        )
        .unwrap();
    assert_eq!(wider.paused_reason, Some(PausedReason::Unconfirmed));
}

#[tokio::test(flavor = "multi_thread")]
async fn archiving_pauses_only_enabled_automations_and_unarchiving_restores_them()
 {
    let h = harness(Some(RunOutcome::Succeeded), LONG);
    let first = h.service.create("r-1", agent_task()).unwrap();
    let second = h.service.create("r-1", agent_task()).unwrap();
    let manual = h.service.create("r-1", agent_task()).unwrap();
    let other = h.service.create("r-2", agent_task()).unwrap();
    h.service.pause(manual.id).unwrap();

    assert_eq!(h.service.archive_conversation("r-1").unwrap(), 2);
    for id in [first.id, second.id] {
        let paused = h.service.get(id).unwrap();
        assert!(!paused.enabled);
        assert_eq!(paused.paused_reason, Some(PausedReason::Archived));
        assert_eq!(paused.next_run_at_ms, None);
    }
    assert_eq!(
        h.service.get(manual.id).unwrap().paused_reason,
        Some(PausedReason::User)
    );
    assert!(h.service.get(other.id).unwrap().enabled);

    assert_eq!(h.service.unarchive_conversation("r-1").unwrap(), 2);
    for id in [first.id, second.id] {
        let resumed = h.service.get(id).unwrap();
        assert!(resumed.enabled);
        assert_eq!(resumed.paused_reason, None);
        assert!(resumed.next_run_at_ms.unwrap() > now_ms());
    }
    let still_paused = h.service.get(manual.id).unwrap();
    assert!(!still_paused.enabled);
    assert_eq!(still_paused.paused_reason, Some(PausedReason::User));
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_conversation_cancels_runs_and_removes_runs_and_automations()
{
    let h = harness(None, LONG);
    h.service.set_signed_in(true);
    let automation = h.service.create("r-1", agent_task()).unwrap();
    let kept = h.service.create("r-2", agent_task()).unwrap();
    let run = h.service.run_now(automation.id).unwrap();
    wait_executor_calls(&h.executor, 1).await;

    h.service.delete_conversation("r-1").unwrap();
    assert_eq!(h.service.list().unwrap(), vec![kept]);
    assert_eq!(h.service.run(run.id).unwrap(), None);
    let cancel_deadline = tokio::time::Instant::now()
        + flowy_core::test_wait_timeout(Duration::from_secs(5));
    while h.service.cancel(run.id)
        && tokio::time::Instant::now() < cancel_deadline
    {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(!h.service.cancel(run.id));
}

#[tokio::test(flavor = "multi_thread")]
async fn retry_run_enforces_fail_closed_matrix_and_preserves_schedule() {
    let h = harness(None, LONG);

    // 1. Deleted / missing automation -> NotFound.
    assert!(matches!(
        h.service.retry_run(AutomationId::generate()),
        Err(ServiceError::NotFound)
    ));

    // 2. Unconfirmed definition -> NotVerified (must NEVER run or auto-confirm).
    let unconfirmed = h.service.create_pending("r-1", agent_task()).unwrap();
    h.service.set_signed_in(true);
    assert!(matches!(
        h.service.retry_run(unconfirmed.id),
        Err(ServiceError::NotVerified)
    ));
    assert_eq!(h.executor.calls.load(Ordering::SeqCst), 0);

    // 3. Previously confirmed automation whose prompt was edited -> Unconfirmed -> NotVerified.
    let edited = h.service.create("r-1", agent_task()).unwrap();
    h.service
        .update(
            edited.id,
            AutomationInput {
                action: Action::AgentTask {
                    prompt: "changed unreviewed prompt".to_owned(),
                },
                ..agent_task()
            },
        )
        .unwrap();
    assert!(matches!(
        h.service.retry_run(edited.id),
        Err(ServiceError::NotVerified)
    ));
    assert_eq!(h.executor.calls.load(Ordering::SeqCst), 0);

    // 4. Archived conversation -> Invalid("archived") on BOTH retry_run and run_now.
    let archived = h.service.create("r-arch", agent_task()).unwrap();
    assert_eq!(h.service.archive_conversation("r-arch").unwrap(), 1);
    assert!(matches!(
        h.service.retry_run(archived.id),
        Err(ServiceError::Invalid("archived"))
    ));
    assert!(matches!(
        h.service.run_now(archived.id),
        Err(ServiceError::Invalid("archived"))
    ));
    assert_eq!(h.executor.calls.load(Ordering::SeqCst), 0);

    // 5. Executor reports !is_ready (e.g. missed archive event backstop) -> Start(NotReady).
    let active = h.service.create("r-live", agent_task()).unwrap();
    h.executor.ready.store(false, Ordering::Release);
    assert!(matches!(
        h.service.retry_run(active.id),
        Err(ServiceError::Start(StartError::NotReady))
    ));
    assert!(matches!(
        h.service.run_now(active.id),
        Err(ServiceError::Start(StartError::NotReady))
    ));
    h.executor.ready.store(true, Ordering::Release);

    // 6. Signed out -> Start(SignedOut).
    h.service.set_signed_in(false);
    assert!(matches!(
        h.service.retry_run(active.id),
        Err(ServiceError::Start(StartError::SignedOut))
    ));
    h.service.set_signed_in(true);

    // 7. Enabled automation -> runs once, preserves next_run_at_ms & rejects concurrent retry as AlreadyRunning.
    let before_next = active.next_run_at_ms;
    let run = h.service.retry_run(active.id).unwrap();
    assert_eq!(run.status, RunStatus::Running);
    assert!(matches!(
        h.service.retry_run(active.id),
        Err(ServiceError::Start(StartError::AlreadyRunning))
    ));
    wait_executor_calls(&h.executor, 1).await;
    let after_active = h.service.get(active.id).unwrap();
    assert!(after_active.enabled);
    assert_eq!(after_active.paused_reason, None);
    assert_eq!(after_active.next_run_at_ms, before_next);
    assert!(h.service.cancel(run.id));
    wait_runs(&h.service, active.id, any_final).await;

    // 8. A user pause blocks both tools and old cards.
    let manual = h.service.create("r-manual", agent_task()).unwrap();
    let paused = h.service.pause(manual.id).unwrap();
    assert_eq!(paused.paused_reason, Some(PausedReason::User));
    assert_eq!(paused.next_run_at_ms, None);
    assert!(h.service.retry_run(manual.id).is_err());
    assert!(h.service.run_now(manual.id).is_err());
    let after_manual = h.service.get(manual.id).unwrap();
    assert!(!after_manual.enabled);
    assert_eq!(after_manual.paused_reason, Some(PausedReason::User));
    assert_eq!(after_manual.next_run_at_ms, None);
    assert_eq!(h.service.history(manual.id, 1).unwrap().len(), 0);
}

async fn check_pending(access: Access) {
    let h = harness(Some(RunOutcome::Succeeded), LONG);
    let task = h
        .service
        .create_pending(
            "r-1",
            AutomationInput {
                access,
                ..agent_task()
            },
        )
        .unwrap();
    h.service.set_signed_in(true);
    assert!(matches!(
        h.service.retry_run(task.id),
        Err(ServiceError::NotVerified)
    ));
    let result = h.service.run_now(task.id);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        (
            matches!(result, Err(ServiceError::NotVerified)),
            h.service.history(task.id, 10).unwrap().len(),
            h.executor.calls.load(Ordering::SeqCst)
        ),
        (true, 0, 0),
        "{result:?}"
    );
}

#[tokio::test]
async fn t3d_pending_read() {
    check_pending(Access::Read).await;
}

#[tokio::test]
async fn t3d_pending_write() {
    check_pending(Access::Write).await;
}

fn start_trial(service: &AutomationService, id: AutomationId) -> Run {
    let task = service.get(id).unwrap();
    service
        .approve(id, service.review(&task).unwrap())
        .unwrap()
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn t3_stale_cards_double_click_and_late_success() {
    for access in [Access::Read, Access::Write] {
        for change in [
            "pause",
            "switch",
            "archive",
            "edit",
            "cancel",
            "permission",
            "trigger",
            "rename",
        ] {
            let h = harness(Some(RunOutcome::Succeeded), LONG);
            h.service.set_signed_in(true);
            let task = h
                .service
                .create_pending(
                    "owner",
                    AutomationInput {
                        access,
                        ..agent_task()
                    },
                )
                .unwrap();
            let id = task.id;
            let card = h.service.review(&task).unwrap();
            let run = h.service.approve(id, card).unwrap().unwrap();
            wait_runs(&h.service, id, any_final).await;
            assert!(h.service.approve(id, card).is_err());
            assert_eq!(h.executor.calls.load(Ordering::SeqCst), 1);
            assert!(
                h.service.review(&task).is_none(),
                "completion still pending"
            );
            let mut input = task.input();
            match change {
                "pause" => {
                    h.service.pause(id).unwrap();
                }
                "switch" => {
                    h.service.set_signed_in(false);
                    h.service.set_signed_in(true);
                }
                "archive" => {
                    h.service.archive_conversation("owner").unwrap();
                }
                "cancel" => {
                    h.service.cancel(run.id);
                }
                _ => {
                    match change {
                        "permission" => {
                            input.access = if access == Access::Read {
                                Access::Write
                            } else {
                                Access::Read
                            }
                        }
                        "trigger" => {
                            input.trigger = TriggerSpec::Once {
                                scheduled_at_ms: now_ms() + 60000,
                            }
                        }
                        "rename" => input.title = "New name".into(),
                        _ => {
                            input.action = Action::AgentTask {
                                prompt: "edited".into(),
                            }
                        }
                    }
                    h.service.update(id, input).unwrap();
                }
            }
            assert_eq!(
                h.service.finish_trial(id, run.id).unwrap().is_some(),
                change == "rename",
                "{change}"
            );
            assert!(h.service.approve(id, card).is_err());
            assert_eq!(h.service.get(id).unwrap().enabled, change == "rename");
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn t3f_old_write_grants_and_historical_success_do_not_authorize() {
    let h = harness(Some(RunOutcome::Succeeded), LONG);
    let write = h
        .service
        .create(
            "owner",
            AutomationInput {
                access: Access::Write,
                ..agent_task()
            },
        )
        .unwrap();
    let read = h
        .service
        .create(
            "owner",
            AutomationInput {
                access: Access::Read,
                ..agent_task()
            },
        )
        .unwrap();
    let mut old = Run::started(write.id, now_ms());
    old.status = RunStatus::Succeeded;
    h.store.save_run(&old).unwrap();
    h.service.require_write_review_on_upgrade().unwrap();
    assert!(h.service.get(read.id).unwrap().enabled);
    assert!(!h.service.get(write.id).unwrap().enabled);
    assert!(h.service.finish_trial(write.id, old.id).unwrap().is_none());
    assert!(h.service.resume(write.id).is_err());
    h.service.set_signed_in(true);
    let trial = start_trial(&h.service, write.id);
    wait_runs(&h.service, write.id, |runs| {
        runs.iter().any(|r| r.id == trial.id && r.status.is_final())
    })
    .await;
    h.service.finish_trial(write.id, trial.id).unwrap().unwrap();
    h.service.require_write_review_on_upgrade().unwrap();
    assert!(h.service.get(write.id).unwrap().enabled);
}

#[tokio::test(flavor = "multi_thread")]
async fn t3e_non_success_or_revocation_never_enables() {
    for access in [Access::Read, Access::Write] {
        for (case, outcome) in [
            ("partial", Some(RunOutcome::Partial)),
            ("failure", Some(RunOutcome::Failed("failed".into()))),
            ("cancel", Some(RunOutcome::Cancelled)),
            ("timeout", None),
            ("interrupt", None),
            ("revoke", Some(RunOutcome::Succeeded)),
        ] {
            let (send, receive) = std::sync::mpsc::channel();
            let (stop, exit) = std::sync::mpsc::channel();
            let mut process = None;
            let h = if case == "interrupt" {
                process = Some(std::thread::spawn(move || {
                    let rt = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .unwrap();
                    send.send(rt.handle().clone()).unwrap();
                    exit.recv().unwrap();
                }));
                let store =
                    Arc::new(AutomationStore::open_in_memory().unwrap());
                let executor = FakeExecutor::returning(None);
                let worker = Worker::start(
                    store.clone(),
                    executor.clone(),
                    WorkerConfig::default(),
                    receive.recv().unwrap(),
                );
                Harness {
                    service: AutomationService::new(store.clone(), worker),
                    executor,
                    store,
                }
            } else {
                harness(
                    outcome,
                    if case == "timeout" {
                        Duration::from_millis(50)
                    } else {
                        LONG
                    },
                )
            };
            h.service.set_signed_in(true);
            let task = h
                .service
                .create_pending(
                    "owner",
                    AutomationInput {
                        access,
                        ..agent_task()
                    },
                )
                .unwrap();
            let trial = start_trial(&h.service, task.id);
            if case == "interrupt" {
                assert_eq!(
                    h.store.mark_running_interrupted(now_ms()).unwrap(),
                    vec![]
                );
                stop.send(()).unwrap();
                process.unwrap().join().unwrap();
                h.store.mark_running_interrupted(now_ms()).unwrap();
            }
            let runs = wait_runs(&h.service, task.id, any_final).await;
            assert_eq!(runs.len(), 1);
            match case {
                "interrupt" => {
                    assert_eq!(runs[0].status, RunStatus::Interrupted);
                }
                "revoke" => {
                    assert_eq!(runs[0].status, RunStatus::Succeeded);
                    h.service.pause(task.id).unwrap();
                }
                "timeout" => {
                    assert_eq!(runs[0].error.as_deref(), Some("timed out"));
                }
                "partial" => {
                    assert_eq!(runs[0].error.as_deref(), Some("partial"));
                }
                "cancel" => assert_eq!(runs[0].status, RunStatus::Cancelled),
                _ => assert_eq!(runs[0].status, RunStatus::Failed),
            }
            assert!(
                h.service.finish_trial(task.id, trial.id).unwrap().is_none()
            );
            let after = h.service.get(task.id).unwrap();
            assert!(
                !after.enabled
                    && after.next_run_at_ms.is_none()
                    && after.grant.is_none()
            );
            assert_eq!(h.service.history(task.id, 10).unwrap().len(), 1);
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn t3d_dismiss_or_double_click_consumes_card_once() {
    for access in [Access::Read, Access::Write] {
        let h = harness(Some(RunOutcome::Succeeded), LONG);
        h.service.set_signed_in(true);
        let task = h
            .service
            .create_pending(
                "owner",
                AutomationInput {
                    access,
                    ..agent_task()
                },
            )
            .unwrap();
        let card = h.service.review(&task).unwrap();
        h.service.dismiss_review(task.id);
        assert!(h.service.approve(task.id, card).is_err());
        assert_eq!(h.service.history(task.id, 10).unwrap().len(), 0);
        assert_eq!(h.executor.calls.load(Ordering::SeqCst), 0);
        let card = h.service.review(&task).unwrap();
        std::thread::scope(|scope| {
            let approve = || h.service.approve(task.id, card).is_ok();
            let first = scope.spawn(approve);
            let second = scope.spawn(approve);
            assert_ne!(first.join().unwrap(), second.join().unwrap());
        });
        let runs = wait_runs(&h.service, task.id, any_final).await;
        assert_eq!(runs.len(), 1);
        assert_eq!(h.executor.calls.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn t3c_pause_and_account_switch_invalidate_result_cards() {
    for input in [
        agent_task(),
        AutomationInput {
            access: Access::Write,
            ..agent_task()
        },
        late_inputs()[1].clone(),
    ] {
        let h = harness(Some(RunOutcome::Failed("failure".into())), LONG);
        let service = &h.service;
        service.set_signed_in(true);
        let task = service.create("owner", input.clone()).unwrap();
        let id = task.id;
        let old = service.run_now(id).unwrap();
        wait_runs(service, id, any_final).await;
        let retry = service.retry_result(id, old.id).unwrap();
        wait_runs(service, id, |runs| {
            runs.iter().any(|r| r.id == retry.id && r.status.is_final())
        })
        .await;
        service.pause(id).unwrap();
        assert!(service.retry_result(id, old.id).is_err());
        assert!(service.run_now(id).is_err());
        service.resume(id).unwrap();
        assert!(service.retry_result(id, retry.id).is_err());
        let pending = service.create_pending("owner", input).unwrap();
        let card = service.review(&pending).unwrap();
        *h.executor.account.lock().unwrap() = "B".into();
        assert!(service.approve(pending.id, card).is_err());
        assert!(service.run_now(id).is_err());
        assert!(service.retry_run(id).is_err());
        // A later, authorized occurrence proves the scheduler processed
        // this batch, even on a slow host.
        make_due_ago(&h, &service.get(id).unwrap(), 2_000);
        let other = service.create("other", agent_task()).unwrap();
        make_due(&h, &other);
        wait_runs(service, other.id, any_final).await;
        assert_eq!(service.history(id, 10).unwrap().len(), 2);
        service.pause(id).unwrap();
        assert!(service.resume(id).is_err());
        service.invalidate_account().unwrap();
        for account in ["B", "A"] {
            *h.executor.account.lock().unwrap() = account.into();
            service.set_signed_in(true);
            assert!(service.approve(pending.id, card).is_err());
            assert!(service.run_now(id).is_err());
            assert!(service.retry_result(id, retry.id).is_err());
            assert!(service.resume(id).is_err());
            let revoked = service.get(id).unwrap();
            assert!(revoked.grant.is_none());
            assert_eq!(service.review(&revoked).is_some(), account == "A");
            assert_eq!(h.executor.calls.load(Ordering::SeqCst), 3);
        }
    }
}

#[tokio::test]
async fn interrupted_result_can_retry_only_its_original_task() {
    let h = harness(Some(RunOutcome::Succeeded), LONG);
    h.service.set_signed_in(true);
    let first = h.service.create("owner", agent_task()).unwrap();
    let other = h.service.create("owner", agent_task()).unwrap();
    let interrupted = Run::not_run(first.id, RunStatus::Interrupted, now_ms());
    h.store.save_run(&interrupted).unwrap();
    assert!(h.service.retry_result(other.id, interrupted.id).is_err());
    let retry = h.service.retry_result(first.id, interrupted.id).unwrap();
    wait_runs(&h.service, first.id, |runs| {
        runs.iter().any(|r| r.id == retry.id && r.status.is_final())
    })
    .await;
    assert!(h.service.retry_result(first.id, retry.id).is_err());
    assert_eq!(h.executor.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn legacy_file_reopens_with_dormant_grants_revoked_once() {
    let path = std::env::temp_dir()
        .join(format!("automation-{}.sqlite3", AutomationId::generate()));
    let store = Arc::new(AutomationStore::open(&path).unwrap());
    let worker = Worker::start(
        Arc::clone(&store),
        FakeExecutor::returning(None),
        WorkerConfig::default(),
        Handle::current(),
    );
    let service = AutomationService::new(Arc::clone(&store), worker);
    for reason in [None, Some(PausedReason::User), Some(PausedReason::Archived)]
    {
        let mut old = service
            .create(
                "owner",
                AutomationInput {
                    access: Access::Write,
                    ..agent_task()
                },
            )
            .unwrap();
        old.owner_key = None;
        old.enabled = reason.is_none();
        old.paused_reason = reason;
        store.save(&old).unwrap();
    }
    drop(service);
    drop(store);
    let store = Arc::new(AutomationStore::open(&path).unwrap());
    let worker = Worker::start(
        Arc::clone(&store),
        FakeExecutor::returning(None),
        WorkerConfig::default(),
        Handle::current(),
    );
    let service = AutomationService::new(store, worker);
    assert!(service.require_write_review_on_upgrade().unwrap());
    assert!(!service.require_write_review_on_upgrade().unwrap());
    let tasks = service.list().unwrap();
    assert_eq!(tasks.len(), 3);
    for task in tasks {
        assert_eq!(task.paused_reason, Some(PausedReason::Unconfirmed));
        assert!(
            task.grant.is_none()
                && !task.enabled
                && task.next_run_at_ms.is_none()
        );
    }
    drop(service);
    tokio::task::yield_now().await;
    flowy_core::fs::remove_file(&path).unwrap();
}

#[tokio::test]
async fn p07_editing_schedule_invalidates_confirmation() {
    let h = harness(Some(RunOutcome::Succeeded), LONG);
    let task = h.service.create("r-1", agent_task()).unwrap();
    let changed = h
        .service
        .update(
            task.id,
            AutomationInput {
                trigger: TriggerSpec::Once {
                    scheduled_at_ms: now_ms() + 300_000,
                },
                ..task.input()
            },
        )
        .unwrap();
    assert_eq!(changed.paused_reason, Some(PausedReason::Unconfirmed));
    assert!(!changed.enabled);
    assert!(changed.grant.is_none());
    assert!(changed.next_run_at_ms.is_none());
}

#[tokio::test]
async fn p07_rename_preserves_overdue_occurrence() {
    let h = harness(Some(RunOutcome::Succeeded), LONG);
    let mut task = h.service.create("r-1", agent_task()).unwrap();
    task.next_run_at_ms = Some(now_ms() - 300_000);
    h.store.save(&task).unwrap();
    let renamed = h
        .service
        .update(
            task.id,
            AutomationInput {
                title: "New name".into(),
                ..task.input()
            },
        )
        .unwrap();
    assert_eq!(renamed.next_run_at_ms, task.next_run_at_ms);
    assert_eq!(renamed.grant, task.grant);
}
fn late_inputs() -> [AutomationInput; 2] {
    [
        agent_task(),
        AutomationInput {
            action: Action::Reminder {
                text: "Stand-up".into(),
            },
            ..agent_task()
        },
    ]
}

#[tokio::test]
async fn t5c_recover_once_today() {
    fn due() -> i64 {
        chrono::NaiveDate::from_ymd_opt(2035, 1, 2)
            .unwrap()
            .and_hms_opt(9, 0, 0)
            .unwrap()
            .and_utc()
            .timestamp_millis()
    }
    let mut observed = Vec::new();
    for input in late_inputs() {
        let h = timed_harness(
            Some(RunOutcome::Succeeded),
            LONG,
            Duration::from_secs(30),
            || due() + 300_000,
        );
        let mut task = h.service.create("r-1", input).unwrap();
        task.next_run_at_ms = Some(due());
        h.store.save(&task).unwrap();
        h.service.set_signed_in(true);
        h.service.set_same_day_recovery(&task, true).unwrap();
        h.service.worker.wake();
        wait_runs(&h.service, task.id, any_final).await;
        for _ in 0..3 {
            h.service.worker.wake();
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let history = h.service.history(task.id, 10).unwrap();
        assert_eq!(history[0].scheduled_at_ms, Some(due()));
        assert_eq!(history[0].started_at_ms, Some(due() + 300_000));
        observed.push((
            history.iter().map(|r| r.status).collect::<Vec<_>>(),
            h.executor.calls.load(Ordering::SeqCst),
            h.service.get(task.id).unwrap().next_run_at_ms,
        ));
    }
    assert_eq!(
        observed,
        vec![(vec![RunStatus::Succeeded], 1, Some(due() + 86_400_000)); 2],
        "read check, then reminder"
    );
}

#[tokio::test]
async fn t5c_five_minutes_late_is_currently_missed() {
    for input in late_inputs() {
        let h = timed_harness(
            Some(RunOutcome::Succeeded),
            LONG,
            Duration::from_secs(30),
            now_ms,
        );
        let task = h.service.create("r-1", input).unwrap();
        make_due_ago(&h, &task, 300_000);
        h.service.set_signed_in(true);
        let runs = wait_runs(&h.service, task.id, any_final).await;
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].status, RunStatus::Missed);
        assert_eq!(h.executor.calls.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn p07_only_explicit_current_read_grant_can_catch_up() {
    let h = harness(Some(RunOutcome::Succeeded), LONG);
    let service = &h.service;
    let task = service.create("r-1", agent_task()).unwrap();
    assert!(service.set_same_day_recovery(&task, true).is_err());
    service.set_signed_in(true);
    let write = service
        .create(
            "r-1",
            AutomationInput {
                access: Access::Write,
                ..agent_task()
            },
        )
        .unwrap();
    let pending = service.create_pending("r-1", agent_task()).unwrap();
    for denied in [write, pending] {
        assert!(service.set_same_day_recovery(&denied, true).is_err());
        assert_eq!(service.get(denied.id).unwrap(), denied);
    }
    let opted = service.set_same_day_recovery(&task, true).unwrap();
    assert_eq!(opted.recovery_timezone(), Some("Etc/UTC"));
    assert_eq!(opted.next_run_at_ms, task.next_run_at_ms);
    assert!(service.set_same_day_recovery(&task, true).is_err());
    let renamed = service
        .update(
            task.id,
            AutomationInput {
                title: "Renamed".into(),
                ..task.input()
            },
        )
        .unwrap();
    assert_eq!(renamed.grant, opted.grant);
    assert!(service.set_same_day_recovery(&opted, false).is_err());
    let disabled = service.set_same_day_recovery(&renamed, false).unwrap();
    assert!(disabled.recovery_timezone().is_none());
    assert!(service.set_same_day_recovery(&renamed, true).is_err());
    assert_eq!(service.get(task.id).unwrap(), disabled);
}

#[tokio::test]
async fn p07_once_uses_displayed_utc_and_never_repeats() {
    const DUE: i64 = 2_051_308_800_000 + 9 * 3_600_000;
    let h = timed_harness(
        Some(RunOutcome::Succeeded),
        LONG,
        Duration::from_secs(30),
        || DUE + 60_001,
    );
    let task = h
        .service
        .create(
            "r-1",
            AutomationInput {
                trigger: TriggerSpec::Once {
                    scheduled_at_ms: DUE,
                },
                ..agent_task()
            },
        )
        .unwrap();
    h.service.set_signed_in(true);
    let opted = h.service.set_same_day_recovery(&task, true).unwrap();
    assert_eq!(opted.recovery_timezone(), Some("UTC"));
    let history = wait_runs(&h.service, task.id, any_final).await;
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].status, RunStatus::Succeeded);
    assert_eq!(history[0].scheduled_at_ms, Some(DUE));
    assert_eq!(history[0].started_at_ms, Some(DUE + 60_001));
    assert_eq!(h.service.get(task.id).unwrap().next_run_at_ms, None);
}

fn pair() -> (Harness, std::path::PathBuf) {
    let path = std::env::temp_dir()
        .join(format!("pair-{}.sqlite3", AutomationId::generate()));
    (open_peer(&path), path)
}
fn open_peer(path: &std::path::Path) -> Harness {
    let store = Arc::new(AutomationStore::open(path).unwrap());
    let executor = FakeExecutor::returning(Some(RunOutcome::Succeeded));
    let worker = Worker::start(
        store.clone(),
        executor.clone(),
        WorkerConfig::default(),
        Handle::current(),
    );
    let service = AutomationService::new(store.clone(), worker);
    service.set_signed_in(true);
    Harness {
        service,
        store,
        executor,
    }
}
fn changed_input() -> AutomationInput {
    AutomationInput {
        action: Action::AgentTask {
            prompt: "different definition".into(),
        },
        access: Access::Write,
        ..agent_task()
    }
}
#[tokio::test]
async fn integration_card_after_peer_edit() {
    let (a, b) = pair();
    let task = a.service.create_pending("owner", agent_task()).unwrap();
    let card = a.service.review(&task).unwrap();
    peer(&b, "edit");
    let result = a.service.approve(task.id, card);
    assert_eq!(a.executor.calls.load(Ordering::SeqCst), 0);
    assert!(
        matches!(result, Err(ServiceError::NotVerified)),
        "approval={result:?} calls={}",
        a.executor.calls.load(Ordering::SeqCst)
    );
}
#[tokio::test]
async fn integration_finish_after_peer_edit() {
    let (a, b) = pair();
    let task = a.service.create_pending("owner", agent_task()).unwrap();
    let trial = start_trial(&a.service, task.id);
    assert_eq!(
        wait_runs(&a.service, task.id, any_final).await[0].status,
        RunStatus::Succeeded
    );
    peer(&b, "edit");
    assert!(!a.service.get(task.id).unwrap().enabled);
    let after = a.service.finish_trial(task.id, trial.id).unwrap();
    assert!(!a.service.get(task.id).unwrap().enabled);
    assert!(after.is_none(), "old read trial enabled {after:?}");
}
#[tokio::test]
async fn integration_finish_after_peer_revoke() {
    let (a, b) = pair();
    let task = a.service.create_pending("owner", agent_task()).unwrap();
    let trial = start_trial(&a.service, task.id);
    assert_eq!(
        wait_runs(&a.service, task.id, any_final).await[0].status,
        RunStatus::Succeeded
    );
    peer(&b, "revoke");
    assert!(!a.service.get(task.id).unwrap().enabled);
    let after = a.service.finish_trial(task.id, trial.id).unwrap();
    assert!(!a.service.get(task.id).unwrap().enabled);
    assert!(
        after.is_none(),
        "after revoke enabled={:?}",
        after.map(|t| t.enabled)
    );
}
#[tokio::test]
async fn integration_retry_after_archive() {
    let (a, b) = pair();
    *a.executor.outcome.lock().unwrap() =
        Some(RunOutcome::Failed("failure".into()));
    let task = a.service.create("owner", agent_task()).unwrap();
    let run = a.service.run_now(task.id).unwrap();
    wait_runs(&a.service, task.id, any_final).await;
    peer(&b, "archive");
    let result = a.service.retry_result(task.id, run.id);
    assert_eq!(a.executor.calls.load(Ordering::SeqCst), 1);
    assert!(
        matches!(result, Err(ServiceError::NotVerified)),
        "retry={result:?}"
    );
}
fn peer(path: &std::path::Path, op: &str) {
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "service::tests::integration_child"])
        .env("FLOWY_PAIR_DB", path)
        .env("FLOWY_PAIR_OP", op)
        .output()
        .unwrap();
    let output = String::from_utf8_lossy(&child.stdout);
    assert!(
        child.status.success() && output.contains("1 passed"),
        "{output}"
    );
}
#[tokio::test]
async fn integration_child() {
    let Some(path) = std::env::var_os("FLOWY_PAIR_DB") else {
        return;
    };
    let b = open_peer(std::path::Path::new(&path));
    let task = b.service.list().unwrap().pop().unwrap();
    match std::env::var("FLOWY_PAIR_OP").unwrap().as_str() {
        "edit" => {
            b.service.update(task.id, changed_input()).unwrap();
        }
        "revoke" => b.service.invalidate_account().unwrap(),
        "archive" => {
            b.service.archive_conversation("owner").unwrap();
            b.service.unarchive_conversation("owner").unwrap();
        }
        "pause" => {
            b.service.pause(task.id).unwrap();
        }
        "trial" => {
            let card = b.service.review(&task).unwrap();
            assert!(matches!(
                b.service.approve(task.id, card),
                Err(ServiceError::Start(StartError::AlreadyRunning))
            ));
        }
        "cancel" => {
            let run = b.service.history(task.id, 1).unwrap().remove(0);
            assert_eq!(run.status, RunStatus::Running);
            assert!(b.service.cancel(run.id));
        }
        _ => panic!(),
    }
}
#[tokio::test]
async fn integration_finish_after_peer_pause() {
    let (a, path) = pair();
    let task = a.service.create_pending("owner", agent_task()).unwrap();
    let trial = start_trial(&a.service, task.id);
    assert_eq!(
        wait_runs(&a.service, task.id, any_final).await[0].status,
        RunStatus::Succeeded
    );
    peer(&path, "pause");
    assert!(!a.service.get(task.id).unwrap().enabled);
    let after = a.service.finish_trial(task.id, trial.id).unwrap();
    assert!(!a.service.get(task.id).unwrap().enabled);
    assert!(
        after.is_none(),
        "after pause enabled={:?}",
        after.map(|t| t.enabled)
    );
}
#[tokio::test]
async fn integration_trial_overlaps_peer_confirmation() {
    let (a, path) = pair();
    let task = a.service.create_pending("owner", changed_input()).unwrap();
    let trial = start_trial(&a.service, task.id);
    wait_runs(&a.service, task.id, any_final).await;
    peer(&path, "trial");
    let runs = a.service.history(task.id, 10).unwrap();
    let result = a.service.finish_trial(task.id, trial.id).unwrap();
    assert!(result.as_ref().is_some_and(|t| t.enabled));
    assert_eq!(
        runs.len(),
        1,
        "statuses={:?} first_callback={result:?}",
        runs.iter().map(|r| r.status).collect::<Vec<_>>()
    );
}
#[tokio::test]
async fn integration_host_trial_plus_late_recovery() {
    fn due() -> i64 {
        chrono::NaiveDate::from_ymd_opt(2035, 1, 2)
            .unwrap()
            .and_hms_opt(9, 0, 0)
            .unwrap()
            .and_utc()
            .timestamp_millis()
    }
    for offset in [60_000, 60_001, 300_000, 86_700_000] {
        for input in late_inputs() {
            let clock: fn() -> i64 = match offset {
                60_000 => || due() + 60_000,
                60_001 => || due() + 60_001,
                300_000 => || due() + 300_000,
                _ => || due() + 86_700_000,
            };
            let h = timed_harness(
                Some(RunOutcome::Succeeded),
                LONG,
                Duration::from_secs(3600),
                clock,
            );
            let service = &h.service;
            service.set_signed_in(true);
            let task = service.create_pending("owner", input).unwrap();
            let trial = service
                .approve(task.id, service.review(&task).unwrap())
                .unwrap();
            if let Some(ref run) = trial {
                wait_runs(service, task.id, any_final).await;
                service.finish_trial(task.id, run.id).unwrap().unwrap();
            }
            let mut task = service
                .set_same_day_recovery(&service.get(task.id).unwrap(), true)
                .unwrap();
            assert_eq!(
                task.grant.as_ref().unwrap().trial_run_id,
                trial.map(|t| t.id)
            );
            task.next_run_at_ms = Some(due());
            h.store.save(&task).unwrap();
            service.worker.wake();
            wait_runs(service, task.id, |rs| {
                rs.iter().any(|r| {
                    r.scheduled_at_ms.is_some()
                        && r.status == RunStatus::Succeeded
                })
            })
            .await;
            for _ in 0..3 {
                service.worker.wake();
                tokio::task::yield_now().await;
            }
            let runs = service.history(task.id, 10).unwrap();
            let scheduled: Vec<_> = runs
                .iter()
                .filter(|r| r.scheduled_at_ms.is_some())
                .collect();
            let crossed = offset > 86_400_000;
            assert_eq!(scheduled.len(), 1 + usize::from(crossed));
            assert_eq!(
                scheduled
                    .iter()
                    .filter(|r| r.status == RunStatus::Missed)
                    .count(),
                usize::from(crossed)
            );
            let executed = scheduled
                .iter()
                .find(|r| r.status == RunStatus::Succeeded)
                .unwrap();
            assert_eq!(
                executed.scheduled_at_ms,
                Some(due() + if crossed { 86_400_000 } else { 0 })
            );
            assert_eq!(executed.started_at_ms, Some(clock()));
        }
    }
}

#[tokio::test]
async fn integration_retry_after_recovery_change() {
    let h = harness(Some(RunOutcome::Failed("failed".into())), LONG);
    let service = &h.service;
    service.set_signed_in(true);
    let task = service.create("owner", agent_task()).unwrap();
    let run = service.run_now(task.id).unwrap();
    wait_runs(service, task.id, any_final).await;
    service.set_same_day_recovery(&task, true).unwrap();
    let result = service.retry_result(task.id, run.id);
    assert_eq!(h.executor.calls.load(Ordering::SeqCst), 1);
    assert!(
        matches!(result, Err(ServiceError::NotVerified)),
        "old retry after recovery policy change={result:?}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn integration_peer_cancel_before_dispatch() {
    let (a, path) = pair();
    let task = a.service.create_pending("owner", changed_input()).unwrap();
    let trial = start_trial(&a.service, task.id);
    peer(&path, "cancel");
    wait_runs(&a.service, task.id, any_final).await;
    assert!(a.service.finish_trial(task.id, trial.id).unwrap().is_none());
    assert_eq!(a.executor.calls.load(Ordering::SeqCst), 0);
}
#[tokio::test]
async fn integration_denied_delivery_releases_trial() {
    let (a, path) = pair();
    a.executor.deny_delivery.store(true, Ordering::SeqCst);
    let task = a.service.create_pending("owner", agent_task()).unwrap();
    let trial = start_trial(&a.service, task.id);
    wait_runs(&a.service, task.id, any_final).await;
    let b = open_peer(&path);
    let card = b.service.review(&task).unwrap();
    assert!(b.service.approve(task.id, card).is_ok());
    assert!(a.service.finish_trial(task.id, trial.id).unwrap().is_none());
}

#[tokio::test]
async fn integration_peer_cancel_active_trial() {
    let (a, path) = pair();
    *a.executor.outcome.lock().unwrap() = None;
    let task = a.service.create_pending("owner", changed_input()).unwrap();
    let trial = start_trial(&a.service, task.id);
    tokio::time::timeout(Duration::from_secs(3), async {
        while a.executor.calls.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    peer(&path, "cancel");
    let runs = tokio::time::timeout(
        Duration::from_secs(3),
        wait_runs(&a.service, task.id, any_final),
    )
    .await
    .expect("peer cancel did not reach running executor");
    assert_eq!(runs[0].status, RunStatus::Cancelled);
    assert!(a.service.finish_trial(task.id, trial.id).unwrap().is_none());
}

#[tokio::test]
async fn integration_boundary_peer_revokes_active_write() {
    let (a, path) = pair();
    *a.executor.outcome.lock().unwrap() = None;
    let task = a.service.create("owner", changed_input()).unwrap();
    a.service.run_now(task.id).unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while a.executor.calls.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    peer(&path, "revoke");
    let runs = tokio::time::timeout(
        Duration::from_secs(3),
        wait_runs(&a.service, task.id, any_final),
    )
    .await
    .expect("peer cancel did not reach running executor");
    assert_eq!(runs[0].status, RunStatus::Cancelled);
}

#[tokio::test]
async fn integration_boundary_lost_trial_result_releases_lease() {
    let (a, path) = pair();
    let task = a.service.create_pending("owner", agent_task()).unwrap();
    let trial = start_trial(&a.service, task.id);
    wait_runs(&a.service, task.id, any_final).await;
    crate::store::open_sqlite(&path)
        .unwrap()
        .execute("DELETE FROM runs", [])
        .unwrap();
    assert!(a.service.finish_trial(task.id, trial.id).unwrap().is_none());
    assert!(a.service.review(&task).is_some());
}

#[tokio::test]
async fn integration_boundary_read_error_releases_trial_lease() {
    let (a, path) = pair();
    let task = a.service.create_pending("owner", agent_task()).unwrap();
    let trial = start_trial(&a.service, task.id);
    assert_eq!(
        wait_runs(&a.service, task.id, any_final).await[0].status,
        RunStatus::Succeeded
    );
    let db = crate::store::open_sqlite(&path).unwrap();
    db.execute("ALTER TABLE runs RENAME TO unavailable_runs", [])
        .unwrap();
    assert!(matches!(
        a.service.finish_trial(task.id, trial.id),
        Err(ServiceError::Store(_))
    ));
    db.execute("ALTER TABLE unavailable_runs RENAME TO runs", [])
        .unwrap();
    assert!(a.service.finish_trial(task.id, trial.id).unwrap().is_none());
    assert!(!a.service.get(task.id).unwrap().enabled);
    assert!(a.service.review(&task).is_some());
}
