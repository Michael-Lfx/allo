//! File-backed assignment contracts, through the same calls as the host.
#[path = "assignments/controls.rs"]
mod controls;
use std::path::PathBuf;

use flowy_agent_store::{
    AssignmentDraft, AssignmentPhase, BootId, ContentDigest,
    HostImmutableConfig, RouterTask, RouterTaskDraft, RouterTaskScope,
    RuntimeStore, StoreError,
};
use flowy_core::fs;
use uuid::Uuid;

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Test<Self> {
        let path = std::env::temp_dir()
            .join(format!("assignments-{}", Uuid::now_v7()));
        fs::create_dir_all(&path)?;
        Ok(Self(path))
    }

    fn open(&self) -> Result<RuntimeStore, StoreError> {
        RuntimeStore::open(
            self.0.join("runtime.sqlite"),
            BootId::generate(),
            HostImmutableConfig::default(),
        )
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn home() -> RouterTaskScope {
    RouterTaskScope {
        root_session_id: "root".into(),
        scope_key: "home".into(),
    }
}

fn plan(
    store: &RuntimeStore,
    scope: &RouterTaskScope,
    count: usize,
) -> Test<Vec<RouterTask>> {
    let drafts = (0..count)
        .map(|i| RouterTaskDraft {
            item_key: format!("item-{i}"),
            title: "Same title".into(),
            acceptance: "Check the quote".into(),
            depends_on: Vec::new(),
        })
        .collect::<Vec<_>>();
    Ok(store.save_router_tasks(scope, "plan", None, &drafts)?)
}

fn role(slot: &str) -> AssignmentDraft {
    AssignmentDraft {
        slot_key: slot.into(),
        required: true,
        operation_key: format!("dispatch-{slot}"),
        grant_id: "router-turn".into(),
        origin_id: "origin".into(),
        fingerprint: ContentDigest::from_bytes(b"same dispatch"),
    }
}

#[test]
fn exactly_one_of_65_goals_has_a_durable_responsibility() -> Test {
    let db = Fixture::new()?;
    let scope = home();
    let store = db.open()?;
    let goals = plan(&store, &scope, 65)?;
    let initial = store.router_task_page(&scope, None, 32)?;
    let x = &goals[64];
    let one =
        store.prepare_assignments(&scope, &x.task_id, 1, &[role("review")])?;
    assert_eq!(one.len(), 1);
    assert_eq!(one[0].phase, AssignmentPhase::Prepared);
    assert!(one[0].receipt_id.is_none());
    drop(store);

    let store = db.open()?;
    assert_eq!(initial, store.router_task_page(&scope, None, 32)?);
    let rows = store.task_assignments(&scope, &goals)?;
    assert_eq!(rows, one);
    assert_eq!(rows[0].task_id, x.task_id);
    assert_eq!(
        goals
            .iter()
            .filter(|g| g.task_id != rows[0].task_id)
            .count(),
        64
    );
    assert!(
        !store
            .assignment_progress(&scope, &goals[0])?
            .required_verified
    );
    assert!(!store.assignment_progress(&scope, x)?.required_verified);
    assert_eq!(
        store.prepare_assignments(&scope, &x.task_id, 1, &[role("review")])?,
        rows
    );
    Ok(())
}

#[test]
fn scope_and_goal_are_rechecked_before_any_assignment_write() -> Test {
    let db = Fixture::new()?;
    let store = db.open()?;
    let scope = home();
    let x = &plan(&store, &scope, 2)?[0];
    for elsewhere in [
        RouterTaskScope {
            scope_key: "project".into(),
            ..home()
        },
        RouterTaskScope {
            root_session_id: "other".into(),
            ..home()
        },
    ] {
        assert!(
            store
                .prepare_assignments(
                    &elsewhere,
                    &x.task_id,
                    1,
                    &[role("first")]
                )
                .is_err()
        );
        let other = &plan(&store, &elsewhere, 1)?[0];
        let saved = store.prepare_assignments(
            &elsewhere,
            &other.task_id,
            1,
            &[role("first")],
        )?;
        assert!(store.assignment(&scope, &saved[0].assignment_id).is_err());
    }
    assert!(
        store
            .prepare_assignments(&scope, &x.task_id, 2, &[role("first")])
            .is_err()
    );
    assert!(
        store
            .prepare_assignments(&scope, &x.task_id, 1, &[])
            .is_err()
    );
    let roles = [role("first"), role("second")];
    let saved = store.prepare_assignments(&scope, &x.task_id, 1, &roles)?;
    for changed in [
        vec![role("first")],
        vec![
            role("first"),
            AssignmentDraft {
                required: false,
                ..role("second")
            },
        ],
        vec![
            role("first"),
            AssignmentDraft {
                fingerprint: ContentDigest::from_bytes(b"different"),
                ..role("second")
            },
        ],
    ] {
        assert!(
            store
                .prepare_assignments(&scope, &x.task_id, 1, &changed)
                .is_err()
        );
    }
    assert_eq!(
        store.task_assignments(&scope, std::slice::from_ref(x))?,
        saved
    );
    Ok(())
}

fn scheduled_items() -> [RouterTaskDraft; 2] {
    ["first", "second"].map(|key| RouterTaskDraft {
        item_key: key.into(),
        title: "Same title".into(),
        acceptance: "Verify the result".into(),
        depends_on: vec![],
    })
}

#[test]
fn scheduled_batch_rolls_back_late_conflict_and_recovers_every_role() -> Test {
    let db = Fixture::new()?;
    let scope = home();
    let store = db.open()?;
    let items = scheduled_items();
    let roles = [role("one"), role("two")];
    assert!(
        store
            .save_scheduled_tasks(&scope, "plan", &items, &roles[..1])
            .is_err()
    );
    // The second operation collides after both tasks and the first role were inserted.
    assert!(
        store
            .save_scheduled_tasks(
                &scope,
                "plan",
                &items,
                &[role("one"), role("one")]
            )
            .is_err()
    );
    assert_eq!(store.router_task_page(&scope, None, 10)?.tasks.len(), 0);
    let tasks = store.save_scheduled_tasks(&scope, "plan", &items, &roles)?;
    drop(store);

    let store = db.open()?;
    let rows = store.task_assignments(&scope, &tasks)?;
    assert_eq!(rows.len(), 2);
    for (task, draft) in tasks.iter().zip(&roles) {
        let row = rows
            .iter()
            .find(|r| r.task_id == task.task_id)
            .ok_or("missing assignment")?;
        assert_eq!(row.phase, AssignmentPhase::Prepared);
        store.check_assignment_request(&scope, row, draft)?;
    }
    let mut changed = roles.clone();
    changed[1].fingerprint = ContentDigest::from_bytes(b"changed");
    assert!(
        store
            .save_scheduled_tasks(&scope, "plan", &items, &changed)
            .is_err()
    );
    assert_eq!(
        store.save_scheduled_tasks(&scope, "plan", &items, &roles)?,
        tasks
    );
    assert_eq!(store.task_assignments(&scope, &tasks)?, rows);
    let plain = store.save_router_tasks(&scope, "plain", None, &items)?;
    assert_eq!(store.task_assignments(&scope, &plain)?.len(), 0);
    Ok(())
}

#[test]
fn scheduled_replay_preserves_replacement_edit_and_deletion() -> Test {
    use flowy_agent_store::RouterTaskChange;
    let db = Fixture::new()?;
    let scope = home();
    let store = db.open()?;
    let items = scheduled_items();
    let roles = [role("one"), role("two")];
    let save = || store.save_scheduled_tasks(&scope, "plan", &items, &roles);
    let tasks = save()?;
    let first = &store.task_assignments(&scope, &tasks[..1])?[0];
    let mut retry = role("one");
    retry.operation_key = "retry".into();
    let replacement = store.replace_assignment(&scope, first, &retry)?;
    assert_eq!(
        store.task_assignments(&scope, &save()?[..1])?,
        std::slice::from_ref(&replacement)
    );
    let edited = store.change_router_task(
        &scope,
        &tasks[0].task_id,
        1,
        RouterTaskChange::Edit {
            title: tasks[0].title.clone(),
            position: tasks[0].position,
            acceptance: "New criterion".into(),
            depends_on: vec![],
        },
    )?;
    let deleted = store.change_router_task(
        &scope,
        &tasks[1].task_id,
        1,
        RouterTaskChange::Delete,
    )?;
    let replay = save()?;
    assert_eq!(replay, [edited, deleted]);
    assert_eq!(store.task_assignments(&scope, &replay[..1])?.len(), 0);
    assert_eq!(
        store.assignment(&scope, &replacement.assignment_id)?.phase,
        AssignmentPhase::Cancelled
    );
    assert_eq!(
        store.assignment(&scope, &first.assignment_id)?.phase,
        AssignmentPhase::Superseded
    );
    Ok(())
}

#[test]
fn scheduled_presence_tracks_live_current_slots_only() -> Test {
    use flowy_agent_store::RouterTaskChange;
    let db = Fixture::new()?;
    let scope = home();
    let store = db.open()?;
    let roles = [role("scheduled-read-v1"), role("ordinary")];
    let tasks = store.save_scheduled_tasks(
        &scope,
        "plan",
        &scheduled_items(),
        &roles,
    )?;
    assert!(store.has_scheduled_tasks(&scope)?);
    assert!(!store.has_scheduled_tasks(&RouterTaskScope {
        scope_key: "another".into(),
        ..home()
    })?);
    store.change_router_task(
        &scope,
        &tasks[0].task_id,
        1,
        RouterTaskChange::Delete,
    )?;
    assert!(!store.has_scheduled_tasks(&scope)?);
    store.change_router_task(
        &scope,
        &tasks[0].task_id,
        2,
        RouterTaskChange::Restore,
    )?;
    assert!(!store.has_scheduled_tasks(&scope)?);
    Ok(())
}
