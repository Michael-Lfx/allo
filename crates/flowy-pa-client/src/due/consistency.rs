//! Recovery tests operate only on temporary local workspaces. Faults are
//! installed on a closed store so no second live owner can alter its state.
use super::*;
use rusqlite::{Connection, OpenFlags};
use sha2::{Digest, Sha256};
use std::{
    path::Path,
    sync::atomic::{AtomicUsize, Ordering},
    time::Duration,
};

mod crash;
mod database;
mod reminders;

const OWNER: &str = "local-workspace";

fn open(path: &Path) -> Harness {
    let (model, stream) = crate::fixture::sample();
    Harness::open(path, OWNER, model, stream).unwrap()
}

fn offline(root: &Path) -> Connection {
    open_fixture(root, OpenFlags::SQLITE_OPEN_READ_WRITE)
}

fn folder(root: &Path) -> std::path::PathBuf {
    root.join(format!("{:x}", Sha256::digest(OWNER.as_bytes())))
}

fn database_path(root: &Path) -> std::path::PathBuf {
    flowy_platform::persistence::windows_extended_path(
        &folder(root).join("chats.sqlite3"),
    )
}

#[expect(
    clippy::disallowed_methods,
    reason = "Offline fixture gateway normalizes Windows paths before SQLite receives them."
)]
fn open_fixture(root: &Path, flags: OpenFlags) -> Connection {
    Connection::open_with_flags(database_path(root), flags).unwrap()
}

async fn prepare(root: &Path) {
    let h = open(root);
    let id = h.submit("受控询问").unwrap();
    wait_for_source(&h, &id).await;
}

async fn wait_for_source(h: &Harness, id: &str) {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            let view = h.snapshot().unwrap();
            if view
                .tasks
                .iter()
                .any(|t| t.source == id && t.status == "waiting")
                && view
                    .messages
                    .iter()
                    .any(|m| m.id == id && m.status == "done")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .unwrap();
}

#[derive(Default)]
struct Work(AtomicUsize);

impl BriefWork for Work {
    fn current(&self) -> Option<Grant> {
        Some(Grant {
            owner: "one".into(),
            generation: format!("test-{}", std::process::id()),
        })
    }
    async fn start(&self, input: WorkInput) -> WorkResult {
        let n = self.0.fetch_add(1, Ordering::SeqCst);
        WorkResult::Complete {
            task_id: format!("id-{n}"),
            revision: 1,
            order: input.sources.into_iter().map(|s| s.task_id).collect(),
        }
    }
    async fn lookup(&self, _: WorkInput) -> WorkResult {
        panic!("ready content must not start or poll another job")
    }
}

async fn generate(
    h: &Harness,
    work: &Work,
    key: &str,
) -> Result<State, String> {
    manual(h, work, key, "2026-12-29T10:01:00Z".parse().unwrap(), "UTC").await
}

#[tokio::test]
async fn a_history_failure_cannot_leave_a_visible_notice_without_a_matching_record()
 {
    let root = tempfile::tempdir().unwrap();
    prepare(root.path()).await;
    offline(root.path())
        .execute_batch(
            "CREATE TRIGGER fail_history BEFORE INSERT ON application_record
         WHEN NEW.namespace='morning-brief' AND NEW.key GLOB 'history/*'
         BEGIN SELECT RAISE(ABORT,'controlled history failure'); END;",
        )
        .unwrap();
    let h = open(root.path());
    let w = Work::default();
    let id = uuid::Uuid::now_v7().to_string();
    let key = format!("morning-brief/manual/{id}");
    let mut cursor = None;
    h.snapshot_since(&mut cursor).unwrap().unwrap();
    let failure = generate(&h, &w, &id).await.unwrap_err();
    assert!(failure.contains("controlled history failure"), "{failure}");
    assert_eq!(w.0.load(Ordering::SeqCst), 1);
    assert!(history(&h, &w, None).unwrap().items.is_empty());
    assert!(
        h.notice_get(&key).unwrap().is_none(),
        "a failed app commit leaked a notice into Main"
    );
    assert!(
        h.snapshot_since(&mut cursor).unwrap().is_none(),
        "rollback emitted a public change"
    );
    drop(h);
    offline(root.path())
        .execute_batch("DROP TRIGGER fail_history")
        .unwrap();
    let h = open(root.path());
    cursor = None;
    h.snapshot_since(&mut cursor).unwrap().unwrap();
    let before = cursor.unwrap();
    let State::Published(item) = generate(&h, &w, &id).await.unwrap() else {
        panic!("missing delivery")
    };
    assert!(h.snapshot_since(&mut cursor).unwrap().is_some());
    assert_eq!(cursor, Some(before + 1));
    assert_eq!(h.notice_get(&key).unwrap().unwrap().id, item.message_id);
    assert_eq!(
        generate(&h, &w, &id).await.unwrap(),
        State::Published(item.clone())
    );
    assert!(h.snapshot_since(&mut cursor).unwrap().is_none());
    assert_eq!(history(&h, &w, None).unwrap().items, [item]);
    assert_eq!(w.0.load(Ordering::SeqCst), 1);
    drop(h);
    let after = Harness::read_snapshot(root.path(), OWNER).unwrap();
    assert_eq!(
        after
            .messages
            .iter()
            .filter(|m| m.origin == "notice")
            .count(),
        1
    );
}

#[tokio::test]
async fn stale_checks_and_conflicting_publications_have_no_public_effect() {
    let root = tempfile::tempdir().unwrap();
    let h = open(root.path());
    let app = h.app_store("morning-brief").unwrap();
    let mut cursor = None;
    h.snapshot_since(&mut cursor).unwrap().unwrap();
    let stale = app
        .publish_notice::<()>(
            "same",
            "不可发布",
            || {
                // A plan or preference can change during the final eligibility check.
                update_settings(&h, false, Some(0))?;
                Ok(true)
            },
            |_, _| panic!("wrote history after preferences changed"),
        )
        .unwrap();
    assert!(stale.is_none());
    assert!(!enabled(&h).unwrap());
    assert!(h.notice_get("morning-brief/same").unwrap().is_none());
    assert!(h.snapshot_since(&mut cursor).unwrap().is_none());
    let id = h.publish_notice("morning-brief/same", "原文").unwrap();
    assert!(h.snapshot_since(&mut cursor).unwrap().is_some());
    let error = app
        .publish_notice::<()>(
            "same",
            "改写",
            || Ok(true),
            |_, _| panic!("attached mismatched content"),
        )
        .unwrap_err();
    assert!(error.contains("different text"));
    let confirmed = app
        .publish_notice("same", "原文", || Ok(true), |_, id| Ok(id.to_owned()))
        .unwrap();
    assert_eq!(confirmed, Some(id));
    assert!(h.snapshot_since(&mut cursor).unwrap().is_none());
}
