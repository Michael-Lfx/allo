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
