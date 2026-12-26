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
