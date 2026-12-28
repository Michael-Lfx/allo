use super::*;
use crate::{CancelToken, RunExecutor, RunFuture, Worker, WorkerConfig};
use std::sync::Arc;

struct NeverPolled;

impl RunExecutor for NeverPolled {
    fn account_key(&self) -> Option<String> {
        Some("test-a".into())
    }
    fn run<'a>(
        &'a self,
        _: &'a Automation,
        _: RunId,
        _: CancelToken,
    ) -> RunFuture<'a> {
        panic!("cancelled before the first poll")
    }
}

#[tokio::test(flavor = "current_thread")]
async fn review_r11_relogin_does_not_interrupt_a_worker_still_writing_back() {
    let path = temp_db();
    let store = Arc::new(AutomationStore::open(&path).unwrap());
    let mut owner = automation("task", "router", 1);
    owner.owner_key = Some("test-a".into());
    store.save(&owner).unwrap();
    let worker = Worker::start(
        store,
        Arc::new(NeverPolled),
        WorkerConfig::default(),
        tokio::runtime::Handle::current(),
    );
    worker.resume();
    let run = worker.run_now(&owner).unwrap();
    // No yield until the new connection has scanned the same database.
    worker.pause();
    drop(worker);
    let reopened = AutomationStore::open(&path).unwrap();
    reopened.bind_host("test-a").unwrap();
    assert_eq!(reopened.mark_running_interrupted(now_ms()).unwrap(), vec![]);
    assert_eq!(reopened.run(run.id).unwrap(), Some(run.clone()));
    tokio::task::yield_now().await;
    assert_eq!(
        reopened.run(run.id).unwrap().unwrap().status,
        RunStatus::Cancelled
    );
    assert_eq!(reopened.mark_running_interrupted(now_ms()).unwrap(), vec![]);
}

#[test]
fn review_r12_recover_undelivered_interruption_without_rewriting_its_time() {
    let path = temp_db();
    let store = AutomationStore::open(&path).unwrap();
    let owner = automation("task", "router", 1);
    store.save(&owner).unwrap();
    let run = Run::started(owner.id, 5);
    store.save_run(&run).unwrap();
    let first = store.mark_running_interrupted(8).unwrap();
    assert_eq!(first.len(), 1);
    drop(store);
    let reopened = AutomationStore::open(&path).unwrap();
    assert_eq!(reopened.mark_running_interrupted(12).unwrap(), first);
    reopened.mark_delivered(run.id, 13).unwrap();
    assert_eq!(reopened.mark_running_interrupted(15).unwrap(), vec![]);
}

#[tokio::test(flavor = "current_thread")]
async fn review_r18_relogin_keeps_same_task_exclusive_until_cancelled() {
    let path = temp_db();
    let mut owner = automation("task", "router", 1);
    owner.owner_key = Some("test-a".into());
    let start = || {
        let store = Arc::new(AutomationStore::open(&path).unwrap());
        store.bind_host("test-a").unwrap();
        store.save(&owner).unwrap();
        let worker = Worker::start(
            store,
            Arc::new(NeverPolled),
            WorkerConfig::default(),
            tokio::runtime::Handle::current(),
        );
        worker.resume();
        worker
    };
    let old = start();
    let run = old.run_now(&owner).unwrap();
    old.pause();
    drop(old);
    let new = start();
    assert!(matches!(
        new.run_now(&owner),
        Err(crate::StartError::AlreadyRunning)
    ));
    tokio::task::yield_now().await;
    let fresh = new.run_now(&owner).unwrap();
    assert_ne!(fresh.id, run.id);
    new.pause();
    tokio::task::yield_now().await;
}

#[test]
fn review_r20_revision_observes_prior_connection_finishing() {
    let path = temp_db();
    let old = AutomationStore::open(&path).unwrap();
    let owner = automation("task", "router", 1);
    old.save(&owner).unwrap();
    let mut run = Run::started(owner.id, 2);
    old.save_run(&run).unwrap();
    let new = AutomationStore::open(&path).unwrap();
    let before = new.runs_revision();
    run.status = RunStatus::Succeeded;
    run.finished_at_ms = Some(3);
    old.save_run(&run).unwrap();
    assert_eq!(new.run(run.id).unwrap(), Some(run));
    assert!(new.runs_revision() > before);
    assert_eq!(new.runs_revision(), new.runs_revision());
}

#[test]
fn review_r21_pending_interruption_survives_retention() {
    let store = AutomationStore::open_in_memory().unwrap();
    let owner = automation("task", "router", 1);
    store.save(&owner).unwrap();
    let run = Run::started(owner.id, 2);
    store.save_run(&run).unwrap();
    let pending = store.mark_running_interrupted(3).unwrap();
    for time in 4..24 {
        store.save_run(&finished(&owner, time)).unwrap();
    }
    assert_eq!(store.prune(20).unwrap(), 0);
    assert_eq!(store.mark_running_interrupted(25).unwrap(), pending);
    assert!(store.mark_delivered(run.id, 26).unwrap());
    assert_eq!(store.prune(20).unwrap(), 1);
}

#[test]
fn review_r23_edited_definition_cannot_relabel_historical_interruption() {
    let path = temp_db();
    let store = AutomationStore::open(&path).unwrap();
    let mut owner = automation("task", "router", 1);
    store.save(&owner).unwrap();
    let run = Run::started(owner.id, 2);
    store.save_run(&run).unwrap();
    assert_eq!(store.mark_running_interrupted(3).unwrap().len(), 1);
    owner.title = "replacement".into();
    owner.action = Action::AgentTask {
        prompt: "changed".into(),
    };
    store.save(&owner).unwrap();
    drop(store);
    let reopened = AutomationStore::open(&path).unwrap();
    assert_eq!(
        reopened.mark_running_interrupted(4).unwrap(),
        Vec::<Run>::new()
    );
    let preserved = reopened.run(run.id).unwrap().unwrap();
    assert_eq!(preserved.status, RunStatus::Interrupted);
    assert_eq!(preserved.delivered_at_ms, None);
}

#[test]
fn review_r24_missing_unique_keys_cannot_be_migrated() {
    for key in ["automation_id", "run_id"] {
        let db = Connection::open_in_memory().unwrap();
        let column = format!("{key} TEXT NOT NULL");
        db.execute_batch(&SCHEMA.replace(&format!("{column} UNIQUE"), &column))
            .unwrap();
        assert!(legacy::validate_automation_database(&db).is_err(), "{key}");
    }
}

struct BlockDelivery;
impl RunExecutor for BlockDelivery {
    fn account_key(&self) -> Option<String> {
        Some("test-a".into())
    }
    fn run<'a>(
        &'a self,
        _: &'a Automation,
        _: RunId,
        _: CancelToken,
    ) -> RunFuture<'a> {
        Box::pin(async {
            crate::RunReport::new(None, crate::RunOutcome::Succeeded)
        })
    }
    fn deliver<'a>(
        &'a self,
        _: &'a Automation,
        _: &'a Run,
    ) -> crate::DeliverFuture<'a> {
        Box::pin(std::future::pending())
    }
}
#[tokio::test(flavor = "current_thread")]
async fn review_r18_finished_run_releases_lease_before_delivery() {
    let store = Arc::new(AutomationStore::open_in_memory().unwrap());
    let mut task = automation("task", "router", 1);
    task.owner_key = Some("test-a".into());
    store.save(&task).unwrap();
    let worker = Worker::start(
        Arc::clone(&store),
        Arc::new(BlockDelivery),
        WorkerConfig::default(),
        tokio::runtime::Handle::current(),
    );
    worker.resume();
    let first = worker.run_now(&task).unwrap();
    tokio::task::yield_now().await;
    assert_eq!(
        store.run(first.id).unwrap().unwrap().status,
        RunStatus::Succeeded
    );
    assert_ne!(worker.run_now(&task).unwrap().id, first.id);
}

#[tokio::test(flavor = "current_thread")]
async fn p07_archive_rolls_back_every_task_on_second_update_failure() {
    let store = Arc::new(AutomationStore::open_in_memory().unwrap());
    let worker = Worker::start(
        Arc::clone(&store),
        Arc::new(NeverPolled),
        WorkerConfig::default(),
        tokio::runtime::Handle::current(),
    );
    let service = crate::AutomationService::new(Arc::clone(&store), worker);
    let tasks = [
        automation("one", "router", 1),
        automation("two", "router", 2),
    ];
    for task in &tasks {
        store.save(task).unwrap();
        store.record_wait(task, 1_001).unwrap();
    }
    store.lock().execute_batch(
        "CREATE TEMP TRIGGER reject_second BEFORE UPDATE OF enabled ON automations
         WHEN NEW.enabled = 0 AND EXISTS (SELECT 1 FROM automations WHERE enabled = 0)
         BEGIN SELECT RAISE(ABORT, 'forced second update failure'); END;"
    ).unwrap();
    assert!(service.archive_conversation("router").is_err());
    for task in &tasks {
        assert_eq!(store.get(task.id).unwrap().as_ref(), Some(task));
        assert_eq!(store.waiting_since(task.id).unwrap(), Some(1_001));
    }
    store
        .lock()
        .execute_batch("DROP TRIGGER reject_second")
        .unwrap();
    assert_eq!(service.archive_conversation("router").unwrap(), 2);
    for task in &tasks {
        assert_eq!(store.waiting_since(task.id).unwrap(), None);
    }
    assert_eq!(service.unarchive_conversation("router").unwrap(), 2);
    for task in &tasks {
        let restored = service.get(task.id).unwrap();
        assert!(restored.enabled);
        assert_eq!(restored.next_run_at_ms, None);
    }
}

#[test]
fn integration_retry_floor_covers_interleaved_run() {
    let db = AutomationStore::open_in_memory().unwrap();
    db.bind_host("A").unwrap();
    let mut task = automation("task", "owner", 1);
    task.owner_key = Some("A".into());
    task.enabled = false;
    task.paused_reason = Some(PausedReason::User);
    task.grant = Some(Grant::confirm(&task.action, task.access, 1));
    db.save(&task).unwrap();
    let mut resumed = task.clone();
    resumed.enabled = true;
    resumed.paused_reason = None;
    let mut run = finished(&task, 2);
    run.status = RunStatus::Failed;
    db.save_run(&run).unwrap();
    assert!(db.replace_if_current(&task, &resumed).unwrap());
    let floor = db.get(task.id).unwrap().unwrap().grant.unwrap().retry_floor;
    assert!(!db.retryable(task.id, run.id, floor).unwrap());
}
#[test]
fn integration_corrupt_row_must_not_block_account_revocation() {
    let db = AutomationStore::open_in_memory().unwrap();
    let bad = automation("bad", "router", 1);
    let good = automation("good", "router", 2);
    db.save(&bad).unwrap();
    db.save(&good).unwrap();
    db.lock()
        .execute(
            "UPDATE automations SET grant_json='{' WHERE automation_id=?1",
            [bad.id.to_string()],
        )
        .unwrap();
    db.revoke_account(5).unwrap();
    assert!(!db.get(good.id).unwrap().unwrap().enabled);
}
