//! Instant-clip jobs. Storage lives under `{data}/video/clips`.

mod store;
mod worker;

pub use store::{ClipStatus, ClipStore, ClipTask};
pub use worker::{ClipWorker, resume_running};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn submitting_without_remote_id_fails_on_resume() {
        let dir = tempfile::tempdir().expect("temp");
        let store = ClipStore::new(dir.path());
        let task = store
            .enqueue(ClipTask::draft("a cat walks", "seedance", 8, "9:16"))
            .expect("enqueue");
        store.mark_submitting(&task.id).expect("submitting");
        resume_running(&store).expect("resume");
        let loaded = store.get(&task.id).expect("get");
        assert_eq!(loaded.status, ClipStatus::Failed);
    }

    #[test]
    fn failed_task_is_not_resubmitted_by_run() {
        let dir = tempfile::tempdir().expect("temp");
        let store = ClipStore::new(dir.path());
        let task = store
            .enqueue(ClipTask::draft("a cat walks", "seedance", 8, "9:16"))
            .expect("enqueue");
        store.mark_submitting(&task.id).expect("submitting");
        resume_running(&store).expect("resume");
        let worker = ClipWorker::new(store, "token");
        let loaded = worker.run(&task.id).expect("run");
        assert_eq!(loaded.status, ClipStatus::Failed);
        assert!(loaded.remote_id.is_none());
    }

    #[test]
    fn running_with_remote_id_stays_running_for_repoll() {
        let dir = tempfile::tempdir().expect("temp");
        let store = ClipStore::new(dir.path());
        let task = store
            .enqueue(ClipTask::draft("a cat walks", "seedance", 8, "9:16"))
            .expect("enqueue");
        store.mark_running(&task.id, 42).expect("running");
        resume_running(&store).expect("resume");
        let loaded = store.get(&task.id).expect("get");
        assert_eq!(loaded.status, ClipStatus::Running);
        assert_eq!(loaded.remote_id, Some(42));
    }
}
