use super::*;
use crate::{CancelToken, RunExecutor, RunFuture, Worker, WorkerConfig};
use std::sync::Arc;

struct NeverPolled;

impl RunExecutor for NeverPolled {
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
    let owner = automation("task", "router", 1);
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
    let owner = automation("task", "router", 1);
    let start = || {
        let store = Arc::new(AutomationStore::open(&path).unwrap());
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
    let task = automation("task", "router", 1);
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
