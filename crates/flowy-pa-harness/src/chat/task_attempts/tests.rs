use super::*;
use crate::{Harness, chat::Task, id};

fn history(store: &Store, source: &str) -> Task {
    let mut t = Task::first(source, "same", "same");
    t.status = "pending_report".into();
    t.received = 1;
    store.save(&t).unwrap();
    t
}

fn report(t: &Task, owner: &str, at: u64) -> AttemptRef {
    AttemptRef {
        owner: owner.into(),
        turn_id: id(),
        inference: id(),
        session: format!("report/{}/{}", t.id, t.revision),
        route: "route".into(),
        reserved_at_ms: at,
    }
}

#[test]
fn conflicting_task_beyond_the_query_limit_invalidates_the_first_claim() {
    let dir = tempfile::tempdir().unwrap();
    let root = crate::workspace(dir.path(), "machine").unwrap();
    let read =
        || Harness::read_closed_task_attempts(dir.path(), "machine", "one", 16);
    assert!(read().unwrap().entries.is_empty());
    assert!(!root.exists());
    let mut store = Store::open(&root).unwrap();
    let a = history(&store, &id());
    let b = history(&store, &id());
    let shared = report(&a, "one", 1);
    store.record_attempt(&shared.session, &shared).unwrap();
    for ts in 2..=16 {
        let row = report(&a, "one", ts);
        store.record_attempt(&row.session, &row).unwrap();
    }
    let foreign = report(&b, "two", 99);
    store.record_attempt(&foreign.session, &foreign).unwrap();
    let private = history(&store, "app/morning-brief/001");
    let hidden = report(&private, "one", 98);
    store.record_attempt(&hidden.session, &hidden).unwrap();
    let full = store.task_attempts("one", 16).unwrap();
    assert!(full.complete);
    assert_eq!(full.entries.len(), 16);
    assert_eq!(full.entries[0].1.reserved_at_ms, 16);
    assert!(read().is_err());
    let mut duplicate = report(&b, "one", 17);
    duplicate.turn_id.clone_from(&shared.turn_id);
    store
        .record_attempt(&duplicate.session, &duplicate)
        .unwrap();
    let changes = store.change_count();
    let recent = store.task_attempts("one", 16).unwrap();
    assert!(!recent.complete);
    assert_eq!(recent.entries.len(), 15);
    assert!(
        recent
            .entries
            .iter()
            .all(|(task, r)| task == &a.id && r.turn_id != shared.turn_id)
    );
    let both = store.task_attempts("one", 17).unwrap();
    assert!(!both.complete);
    assert_eq!(recent.entries, both.entries);
    assert_eq!(changes, store.change_count());
    assert_eq!(
        store.task_attempts("two", 16).unwrap().entries,
        vec![(b.id, foreign)]
    );
    drop(store);
    let reopened = read().unwrap();
    assert_eq!(recent.entries, reopened.entries);
    assert!(!reopened.complete);
}

#[test]
fn only_real_received_revisions_of_the_persisted_task_are_eligible() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let mut a = history(&store, &id());
    let old = report(&a, "one", 1);
    store.record_attempt(&old.session, &old).unwrap();
    a.revision = 2;
    a.received = 2;
    store.save(&a).unwrap();
    let new = report(&a, "one", 2);
    store.record_attempt(&new.session, &new).unwrap();
    let valid = store.task_attempts("one", 16).unwrap();
    assert!(valid.complete);
    assert_eq!(
        valid.entries,
        vec![(a.id.clone(), new), (a.id.clone(), old)]
    );
    for bad in [
        format!("work/{}/3", a.id),
        format!("work/{}/02", a.id),
        format!("report/{}/1", id()),
        format!("chat/{}", id()),
    ] {
        let mut row = report(&a, "one", 9);
        row.session = bad;
        store.db.execute("UPDATE task_chat SET body=json_insert(body,'$.attempts[#]',json(?)) WHERE id=?",
            params![serde_json::to_string(&row).unwrap(),a.id]).unwrap();
    }
    let current = store.task_attempts("one", 16).unwrap();
    assert!(!current.complete);
    assert_eq!(current.entries, valid.entries);
    store
        .db
        .execute(
            "UPDATE task_chat SET body=json_set(body,'$.id',?) WHERE id=?",
            params![id(), a.id],
        )
        .unwrap();
    let bad = store.task_attempts("one", 16).unwrap();
    assert!(bad.entries.is_empty() && !bad.complete);
    assert!(store.task_attempts("", 16).is_err());
}
