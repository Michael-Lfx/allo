//! File-backed Router task contract. All business writes use `RuntimeStore`.
use std::path::PathBuf;
use std::sync::Barrier;

use flowy_agent_store::{
    BootId, HostImmutableConfig, RouterTask, RouterTaskChange, RouterTaskDraft,
    RouterTaskScope, RuntimeStore, StoreError, StoreResult,
};
use flowy_core::{fs, persistence::windows_extended_path};
use rusqlite::Connection;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct Database(PathBuf);

impl Database {
    fn new() -> TestResult<Self> {
        let dir = std::env::temp_dir()
            .join(format!("router-tasks-{}", Uuid::now_v7()));
        fs::create_dir_all(&dir)?;
        Ok(Self(dir))
    }

    fn open(&self) -> StoreResult<RuntimeStore> {
        RuntimeStore::open(
            self.0.join("runtime.sqlite"),
            BootId::generate(),
            HostImmutableConfig::default(),
        )
    }

    #[expect(
        clippy::disallowed_methods,
        reason = "fault injection and query planning on a normalized fixture path"
    )]
    fn inspect(&self) -> rusqlite::Result<Connection> {
        Connection::open(windows_extended_path(&self.0.join("runtime.sqlite")))
    }
}

impl Drop for Database {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn space(root: &str, key: &str) -> RouterTaskScope {
    RouterTaskScope {
        root_session_id: root.into(),
        scope_key: key.into(),
    }
}

fn item(key: &str, dependencies: &[&str]) -> RouterTaskDraft {
    RouterTaskDraft {
        item_key: key.into(),
        title: "Review".into(),
        acceptance: "Verify totals".into(),
        depends_on: dependencies.iter().map(ToString::to_string).collect(),
    }
}

fn edit(task: &RouterTask, title: &str, position: u64) -> RouterTaskChange {
    RouterTaskChange::Edit {
        title: title.into(),
        acceptance: task.acceptance.clone(),
        depends_on: task.depends_on.clone(),
        position,
    }
}

#[test]
fn replay_after_edits_and_append_preserves_identity_and_current_versions()
-> TestResult {
    let db = Database::new()?;
    let scope = space("root", "home");
    let batch = [item("first", &[]), item("second", &[])];
    let append = [item("summary", &["first", "second"])];
    let store = db.open()?;
    let created = store.save_router_tasks(&scope, "initial", None, &batch)?;
    assert_eq!(created.len(), 2);
    let first = &created[0];
    let second = &created[1];
    assert_ne!(first.task_id, second.task_id);
    assert_eq!((first.row_rev, first.goal_rev), (1, 1));
    let rename = store.change_router_task(
        &scope,
        &first.task_id,
        1,
        edit(first, "Review final", 3),
    )?;
    assert_eq!(
        (&rename.task_id, rename.row_rev, rename.goal_rev),
        (&first.task_id, 2, 1)
    );
    let revised = store.change_router_task(
        &scope,
        &first.task_id,
        2,
        RouterTaskChange::Edit {
            title: rename.title,
            position: rename.position,
            acceptance: "Verify every row".into(),
            depends_on: vec![],
        },
    )?;
    assert_eq!((revised.row_rev, revised.goal_rev), (3, 2));
    let revised = store.change_router_task(
        &scope,
        &first.task_id,
        3,
        RouterTaskChange::Edit {
            title: revised.title,
            position: revised.position,
            acceptance: revised.acceptance,
            depends_on: vec![second.task_id.clone()],
        },
    )?;
    assert_eq!((revised.row_rev, revised.goal_rev), (4, 3));
    assert!(matches!(
        store.change_router_task(
            &scope,
            &first.task_id,
            4,
            edit(&revised, "Overflow", i64::MAX.unsigned_abs())
        ),
        Err(StoreError::InvalidRouterTask(_))
    ));
    let added =
        store.save_router_tasks(&scope, "more", Some("initial"), &append)?;
    assert_eq!(added.len(), 1);
    assert_eq!(added[0].depends_on.len(), 2);
    assert!(
        created
            .iter()
            .all(|task| added[0].depends_on.contains(&task.task_id))
    );
    drop(store);
    let store = db.open()?;
    assert_eq!(
        store.save_router_tasks(&scope, "initial", None, &batch)?,
        [revised.clone(), second.clone()]
    );
    assert_eq!(
        store.save_router_tasks(&scope, "more", Some("initial"), &append)?,
        added
    );
    let mut changed = batch.clone();
    changed[0].title = "Changed".into();
    for (source, plan, drafts) in [
        ("initial", None, changed.as_slice()),
        ("initial", None, &batch[..1]),
        ("initial", Some("initial"), &append),
        ("more", None, &append),
        ("more", Some("initial"), &[item("other", &[])]),
        ("different", Some("initial"), &batch),
        ("new", Some("unknown"), &append),
    ] {
        assert!(
            store
                .save_router_tasks(&scope, source, plan, drafts)
                .is_err()
        );
    }
    assert_eq!(
        store.router_task_page(&scope, None, 10)?.tasks,
        [second.clone(), revised, added[0].clone()]
    );
    Ok(())
}

#[test]
fn concurrent_connections_share_one_batch_and_one_cas_winner() -> TestResult {
    let db = Database::new()?;
    let a = db.open()?;
    let b = db.open()?;
    let scope = space("router", "home");
    let start = Barrier::new(2);
    let race = |store: &RuntimeStore, name: &str| -> StoreResult<_> {
        start.wait();
        let saved =
            store.save_router_tasks(&scope, "plan", None, &[item("one", &[])]);
        start.wait();
        let rows = saved?;
        let first = &rows[0];
        let change = store.change_router_task(
            &scope,
            &first.task_id,
            first.row_rev,
            edit(first, name, 0),
        );
        Ok((rows, change))
    };
    let (left, right) = std::thread::scope(|s| {
        let other = s.spawn(|| race(&a, "left"));
        let right = race(&b, "right");
        (other.join().unwrap(), right)
    });
    let (from_a, change_a) = left?;
    let (from_b, change_b) = right?;
    assert_eq!(from_a, from_b);
    let [winner, loser] = if change_a.is_ok() {
        [change_a, change_b]
    } else {
        [change_b, change_a]
    };
    assert!(matches!(loser, Err(StoreError::RouterTaskConflict)));
    let winner = winner?;
    assert_eq!((winner.row_rev, winner.goal_rev), (2, 1));
    drop((a, b));
    assert_eq!(
        db.open()?.router_task_page(&scope, None, 2)?.tasks,
        [winner]
    );
    Ok(())
}

#[test]
fn invalid_graph_and_second_insert_failure_roll_back_the_batch() -> TestResult {
    let db = Database::new()?;
    let store = db.open()?;
    let scope = space("root", "project");
    let other = space("root", "other");
    let a = store.save_router_tasks(
        &scope,
        "plan",
        None,
        &[item("first", &[]), item("next", &["first"])],
    )?;
    let foreign = store.save_router_tasks(
        &other,
        "plan",
        None,
        &[item("foreign", &[])],
    )?;
    let before = store.router_task_page(&scope, None, 32)?;
    for invalid in [
        vec![item("a", &["missing"])],
        vec![item("a", &["foreign"])],
        vec![item("a", &["a"])],
        vec![item("a", &["b"]), item("b", &["c"]), item("c", &["a"])],
        vec![item("a", &[]), item("a", &[])],
        vec![],
    ] {
        assert!(
            store
                .save_router_tasks(&scope, "append", Some("plan"), &invalid)
                .is_err()
        );
    }
    for invalid in [&a[1], &foreign[0]] {
        let update = RouterTaskChange::Edit {
            title: "Invalid".into(),
            acceptance: "Check".into(),
            position: 0,
            depends_on: vec![invalid.task_id.clone()],
        };
        assert!(
            store
                .change_router_task(&scope, &a[0].task_id, 1, update)
                .is_err()
        );
    }
    assert!(
        store
            .change_router_task(
                &scope,
                &a[0].task_id,
                1,
                RouterTaskChange::Delete
            )
            .is_err()
    );
    assert_eq!(store.router_task_page(&scope, None, 32)?, before);
    db.inspect()?.execute_batch(
        "CREATE TRIGGER fail_second BEFORE INSERT ON router_tasks
         WHEN NEW.item_key='b' AND EXISTS (
           SELECT 1 FROM router_tasks WHERE source_key='append' AND item_key='a')
         BEGIN SELECT RAISE(ABORT,'second row rejected'); END;"
    )?;
    let batch = [item("a", &[]), item("b", &["a"])];
    let failure = store
        .save_router_tasks(&scope, "append", Some("plan"), &batch)
        .unwrap_err();
    assert!(
        failure.to_string().contains("second row rejected"),
        "{failure}"
    );
    drop(store);
    let store = db.open()?;
    assert_eq!(store.router_task_page(&scope, None, 32)?, before);
    db.inspect()?.execute_batch("DROP TRIGGER fail_second")?;
    assert_eq!(
        store
            .save_router_tasks(&scope, "append", Some("plan"), &batch)?
            .len(),
        2
    );
    Ok(())
}

#[test]
fn replay_does_not_restore_deleted_items_or_retired_roots() -> TestResult {
    let db = Database::new()?;
    let scope = space("root", "project");
    let batch = [item("one", &[])];
    let store = db.open()?;
    let first = store
        .save_router_tasks(&scope, "plan", None, &batch)?
        .remove(0);
    let deleted = store.change_router_task(
        &scope,
        &first.task_id,
        1,
        RouterTaskChange::Delete,
    )?;
    assert!(deleted.deleted);
    assert_eq!(deleted.row_rev, 2);
    drop(store);
    let store = db.open()?;
    assert_eq!(store.router_task_page(&scope, None, 1)?.tasks.len(), 0);
    assert_eq!(
        store.save_router_tasks(&scope, "plan", None, &batch)?,
        [deleted]
    );
    assert!(
        store
            .change_router_task(
                &scope,
                &first.task_id,
                1,
                RouterTaskChange::Restore
            )
            .is_err()
    );
    assert_eq!(store.router_task_page(&scope, None, 1)?.tasks.len(), 0);
    let restored = store.change_router_task(
        &scope,
        &first.task_id,
        2,
        RouterTaskChange::Restore,
    )?;
    assert_eq!(
        (&restored.task_id, restored.row_rev, restored.goal_rev),
        (&first.task_id, 3, 2)
    );
    assert!(!restored.deleted);
    drop(store);
    let store = db.open()?;
    assert_eq!(
        store.save_router_tasks(&scope, "plan", None, &batch)?,
        std::slice::from_ref(&restored)
    );
    assert_eq!(store.router_task_page(&scope, None, 1)?.tasks, [restored]);
    let home = space("root", "home");
    let unrelated = space("peer", "project");
    store.save_router_tasks(&home, "plan", None, &batch)?;
    let peer = store.save_router_tasks(&unrelated, "plan", None, &batch)?;
    store.retire_router_tasks("root")?;
    store.retire_router_tasks("root")?;
    drop(store);
    let store = db.open()?;
    for key in [scope, home, space("root", "fresh")] {
        assert!(store.save_router_tasks(&key, "plan", None, &batch).is_err());
        assert!(store.router_task_page(&key, None, 10).is_err());
        assert!(
            store
                .change_router_task(
                    &key,
                    &first.task_id,
                    3,
                    RouterTaskChange::Restore
                )
                .is_err()
        );
    }
    assert_eq!(store.router_task_page(&unrelated, None, 1)?.tasks, peer);
    Ok(())
}

#[test]
fn cursor_is_scoped_and_invalidated_by_append_reorder_or_delete() -> TestResult
{
    let db = Database::new()?;
    let store = db.open()?;
    let scope = space("router", "project");
    let batch = [item("first", &[]), item("second", &[]), item("last", &[])];
    let saved = store.save_router_tasks(&scope, "plan", None, &batch)?;
    let cursor = store.router_task_page(&scope, None, 1)?.next.unwrap();
    for other in [space("router", "home"), space("other", "project")] {
        store.save_router_tasks(&other, "plan", None, &batch)?;
        assert!(store.router_task_page(&other, Some(&cursor), 1).is_err());
    }
    assert_eq!(
        store.router_task_page(&scope, Some(&cursor), 2)?.tasks,
        saved[1..]
    );
    store.save_router_tasks(
        &scope,
        "more",
        Some("plan"),
        &[item("new", &[])],
    )?;
    assert!(store.router_task_page(&scope, Some(&cursor), 1).is_err());
    let cursor = store.router_task_page(&scope, None, 1)?.next.unwrap();
    let first = &saved[0];
    store.change_router_task(
        &scope,
        &first.task_id,
        1,
        edit(first, "Moved", 10),
    )?;
    assert!(store.router_task_page(&scope, Some(&cursor), 1).is_err());
    let cursor = store.router_task_page(&scope, None, 1)?.next.unwrap();
    store.change_router_task(
        &scope,
        &saved[2].task_id,
        1,
        RouterTaskChange::Delete,
    )?;
    assert!(store.router_task_page(&scope, Some(&cursor), 1).is_err());
    assert_eq!(
        store.router_task_page(&scope, None, 10)?.tasks[2].task_id,
        first.task_id
    );
    Ok(())
}

#[test]
fn one_hundred_twenty_ninth_task_survives_reopen() -> TestResult {
    let db = Database::new()?;
    let scope = space("router", "home");
    let batch: Vec<_> = (0..129).map(|n| item(&n.to_string(), &[])).collect();
    let saved = db.open()?.save_router_tasks(&scope, "plan", None, &batch)?;
    assert_eq!(saved.len(), 129);
    let store = db.open()?;
    let mut all = Vec::new();
    let mut cursor = None;
    for expected in [32, 32, 32, 32, 1] {
        let page = store.router_task_page(&scope, cursor.as_ref(), 32)?;
        assert_eq!(page.tasks.len(), expected);
        all.extend(page.tasks);
        cursor = page.next;
    }
    assert!(cursor.is_none());
    assert_eq!(all, saved);
    Ok(())
}

#[test]
fn retired_empty_root_blocks_late_first_write() -> TestResult {
    let db = Database::new()?;
    let stale = db.open()?;
    let scope = space("removed", "project");
    let owner = db.open()?;
    owner.retire_router_tasks("removed")?;
    owner.retire_router_tasks("removed")?;
    assert!(matches!(
        stale.save_router_tasks(&scope, "late", None, &[item("one", &[])]),
        Err(StoreError::RouterTaskNotFound)
    ));
    drop(stale);
    drop(owner);
    assert!(matches!(
        db.open()?.router_task_page(&scope, None, 1),
        Err(StoreError::RouterTaskNotFound)
    ));
    Ok(())
}

#[test]
fn field_limits_reject_whole_batches_without_truncation() -> TestResult {
    let db = Database::new()?;
    let store = db.open()?;
    let scope = space("root", "home");
    let bound = RouterTaskDraft {
        item_key: "a".repeat(256),
        title: "é".repeat(2048),
        acceptance: "b".repeat(65536),
        depends_on: vec![],
    };
    for field in 0..3 {
        let mut over = bound.clone();
        match field {
            0 => over.item_key.push('a'),
            1 => over.title.push('a'),
            _ => over.acceptance.push('a'),
        }
        assert!(matches!(
            store.save_router_tasks(
                &scope,
                "one",
                None,
                &[item("valid", &[]), over]
            ),
            Err(StoreError::InvalidRouterTask(_))
        ));
        assert_eq!(store.router_task_page(&scope, None, 1)?.revision, 0);
    }
    let tasks = store.save_router_tasks(
        &scope,
        "one",
        None,
        std::slice::from_ref(&bound),
    )?;
    let row = &tasks[0];
    assert_eq!(row.item_key, bound.item_key);
    assert_eq!(row.title, bound.title);
    assert_eq!(row.acceptance, bound.acceptance);
    assert!(matches!(
        store.change_router_task(
            &scope,
            &row.task_id,
            row.row_rev,
            edit(row, &format!("{}a", bound.title), row.position)
        ),
        Err(StoreError::InvalidRouterTask(_))
    ));
    assert_eq!(store.router_task_page(&scope, None, 1)?.tasks, tasks);
    Ok(())
}

#[test]
fn equivalent_edges_keep_goal_revision_and_restore_requires_live_predecessors()
-> TestResult {
    let db = Database::new()?;
    let store = db.open()?;
    let scope = space("root", "project");
    let tasks = store.save_router_tasks(
        &scope,
        "plan",
        None,
        &[
            item("first", &[]),
            item("second", &[]),
            item("total", &["first", "second"]),
        ],
    )?;
    let total = &tasks[2];
    let repeated = store.change_router_task(
        &scope,
        &total.task_id,
        1,
        RouterTaskChange::Edit {
            title: total.title.clone(),
            acceptance: total.acceptance.clone(),
            depends_on: vec![
                tasks[1].task_id.clone(),
                tasks[0].task_id.clone(),
                tasks[1].task_id.clone(),
            ],
            position: total.position,
        },
    )?;
    assert_eq!((repeated.row_rev, repeated.goal_rev), (2, 1));
    assert_eq!(repeated.depends_on, total.depends_on);
    store.change_router_task(
        &scope,
        &total.task_id,
        2,
        RouterTaskChange::Delete,
    )?;
    store.change_router_task(
        &scope,
        &tasks[0].task_id,
        1,
        RouterTaskChange::Delete,
    )?;
    let before = store.router_task_page(&scope, None, 32)?;
    assert!(matches!(
        store.change_router_task(
            &scope,
            &total.task_id,
            3,
            RouterTaskChange::Restore
        ),
        Err(StoreError::InvalidRouterTask(_))
    ));
    assert_eq!(store.router_task_page(&scope, None, 32)?, before);
    store.change_router_task(
        &scope,
        &tasks[0].task_id,
        2,
        RouterTaskChange::Restore,
    )?;
    let restored = store.change_router_task(
        &scope,
        &total.task_id,
        3,
        RouterTaskChange::Restore,
    )?;
    assert_eq!(restored.task_id, total.task_id);
    assert_eq!((restored.row_rev, restored.goal_rev), (4, 2));
    Ok(())
}
