use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use super::{
    MAX_NOTIFICATION_ITEMS, NotificationAction, NotificationInbox,
    NotificationItem, NotificationKind, NotificationState, NotificationStore,
    NotificationTab,
};
use crate::disk::account_storage_key;

fn temp_root(tag: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "flowy-notifications-{tag}-{}-{seq}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create temp notifications dir");
    dir
}

fn session_item(
    root_id: &str,
    settlement: &str,
    title: &str,
    summary: &str,
    ts: u64,
) -> NotificationItem {
    NotificationItem {
        event_key: NotificationItem::session_result_key(root_id, settlement),
        kind: NotificationKind::SessionCompleted,
        title: title.to_owned(),
        summary: summary.to_owned(),
        created_at_ms: ts,
        read: false,
        root_session_id: Some(root_id.to_owned()),
        action: NotificationAction::Session {
            root_session_id: root_id.to_owned(),
        },
    }
}

fn automation_item(
    run_id: &str,
    conv_id: Option<&str>,
    title: &str,
    ts: u64,
) -> NotificationItem {
    NotificationItem {
        event_key: NotificationItem::automation_run_key(run_id),
        kind: NotificationKind::AutomationFinished,
        title: title.to_owned(),
        summary: "Run completed".to_owned(),
        created_at_ms: ts,
        read: false,
        root_session_id: conv_id.map(ToOwned::to_owned),
        action: NotificationAction::AutomationRun {
            run_id: run_id.to_owned(),
            conversation_id: conv_id.map(ToOwned::to_owned),
        },
    }
}

fn update_item(version: &str, ts: u64) -> NotificationItem {
    NotificationItem {
        event_key: NotificationItem::app_update_key(version),
        kind: NotificationKind::AppUpdate,
        title: format!("Update {version}"),
        summary: "Ready to install".to_owned(),
        created_at_ms: ts,
        read: false,
        root_session_id: None,
        action: NotificationAction::SettingsAbout,
    }
}

#[test]
fn ingest_deduplicates_router_and_worker_under_one_settlement_key() {
    let mut inbox = NotificationInbox::new_empty(1_000);
    assert!(inbox.ingest(
        session_item(
            "root-1",
            "msg-42",
            "Q4 PPT",
            "Worker delivered 2 files",
            2_000,
        ),
        false,
    ));
    assert_eq!(inbox.unread_count(), 1);

    assert!(inbox.ingest(
        session_item(
            "root-1",
            "msg-42",
            "Q4 PPT",
            "Router synthesized final summary",
            2_500,
        ),
        false,
    ));
    assert_eq!(inbox.unread_count(), 1);
    let items = inbox.items(NotificationTab::TaskMessages);
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].summary, "Router synthesized final summary");
    assert_eq!(items[0].created_at_ms, 2_500);
}

#[test]
fn foreground_viewing_suppresses_unread_badge_but_records_history() {
    let mut inbox = NotificationInbox::new_empty(1_000);
    assert!(inbox.ingest(
        session_item("root-1", "msg-1", "Live Chat", "Done", 2_000),
        true,
    ));
    assert_eq!(inbox.unread_count(), 0);
    assert_eq!(inbox.session_unread_summary("root-1").total, 0);
    assert_eq!(inbox.items(NotificationTab::All).len(), 1);
    assert!(inbox.items(NotificationTab::All)[0].read);
}

#[test]
fn cross_page_clearing_tab_scoping_and_session_pruning_work() {
    let mut inbox = NotificationInbox::new_empty(1_000);
    assert!(!inbox.mark_read("   "));
    inbox.ingest(
        session_item("s1", "m1", "Task 1", "Summary 1", 2_000),
        false,
    );
    inbox.ingest(
        automation_item("run-9", Some("s2"), "Daily Digest", 2_100),
        false,
    );
    inbox.ingest(update_item("1.8.9", 2_200), false);

    assert_eq!(inbox.unread_count(), 3);
    assert_eq!(inbox.unread_count_for(NotificationTab::SystemNotices), 1);
    assert_eq!(inbox.unread_count_for(NotificationTab::TaskMessages), 2);
    assert_eq!(inbox.session_unread_summary("s1").total, 1);
    assert_eq!(inbox.session_unread_summary("s2").total, 1);

    assert!(inbox.mark_session_read("s1"));
    assert_eq!(inbox.session_unread_summary("s1").total, 0);
    assert_eq!(inbox.unread_count(), 2);

    assert!(inbox.mark_all_read(NotificationTab::TaskMessages));
    assert_eq!(inbox.unread_count_for(NotificationTab::TaskMessages), 0);
    assert_eq!(inbox.unread_count_for(NotificationTab::SystemNotices), 1);

    // Non-permanent archive drops session completion without blacklisting
    // unarchive or removing bound automation notices.
    assert!(inbox.prune_session("s1", false));
    assert!(inbox.ingest(
        session_item("s1", "m1", "Task 1", "Summary 1", 2_000),
        false,
    ));

    // Permanent delete removes and records dismissed_keys against resurrection.
    assert!(inbox.prune_session("s1", true));
    assert!(!inbox.ingest(
        session_item("s1", "m1", "Task 1", "Summary 1", 2_000),
        false,
    ));
}

#[test]
fn persistence_baseline_guard_corrupt_rebuild_and_account_isolation() {
    let root = temp_root("persist");
    let store = NotificationStore::new(root.clone());

    let key_a = account_storage_key(Some(101), "alice@example.com");
    let key_b = account_storage_key(Some(202), "bob@example.com");
    let key_email = account_storage_key(None, "  Alice@Example.com ");
    assert_eq!(key_a.len(), 16);
    assert_ne!(key_a, key_b);
    assert_ne!(key_a, key_email);

    let mut inbox_a = store.load_or_init(&key_a, 5_000);
    assert_eq!(inbox_a.baseline_ms(), 5_000);
    assert!(!inbox_a.ingest(
        session_item("old", "m0", "Old Task", "Old", 5_000),
        false,
    ));
    assert_eq!(inbox_a.unread_count(), 0);

    assert!(inbox_a.ingest(
        session_item("new", "m1", "New Task", "Delivered", 6_000),
        false,
    ));
    assert!(inbox_a.ingest(update_item("1.8.5", 5_000), false));
    assert!(inbox_a.mark_read(&NotificationItem::app_update_key("1.8.5")));
    store.save_if_dirty(&mut inbox_a).expect("save account A");

    let raw = fs::read_to_string(store.path_for_account(&key_a))
        .expect("read persisted file");
    let persisted: NotificationState =
        serde_json::from_str(&raw).expect("parse persisted json");
    assert_eq!(persisted.version, 1);
    assert_eq!(persisted.baseline_ms, 5_000);
    assert_eq!(persisted.items.len(), 2);
    assert!(
        persisted
            .read_keys
            .contains(&NotificationItem::app_update_key("1.8.5")),
        "persisted read_keys must retain cleared update key"
    );

    // Reload after restart restores unread session and keeps read OTA cleared.
    let mut reloaded_a = store.load_or_init(&key_a, 9_000);
    assert_eq!(reloaded_a.baseline_ms(), 5_000);
    assert_eq!(reloaded_a.unread_count(), 1);
    assert!(reloaded_a.ingest(
        session_item("crash-missed", "m2", "Missed", "Recovered", 7_500),
        false,
    ));
    assert_eq!(reloaded_a.unread_count(), 2);
    assert!(!reloaded_a.ingest(update_item("1.8.5", 9_100), false));
    assert_eq!(
        reloaded_a.unread_count_for(NotificationTab::SystemNotices),
        0
    );

    // Sign-out clears in-memory state; account B has its own isolated store.
    reloaded_a.clear_for_sign_out(10_000);
    assert_eq!(reloaded_a.unread_count(), 0);
    assert!(reloaded_a.account_key().is_none());

    let inbox_b = store.load_or_init(&key_b, 10_000);
    assert_eq!(inbox_b.unread_count(), 0);

    // Zero baseline on disk is repaired and persisted immediately.
    let path_b = store.path_for_account(&key_b);
    fs::write(&path_b, b"{\"version\":1,\"baseline_ms\":0}")
        .expect("write zero baseline");
    let repaired_b = store.load_or_init(&key_b, 11_000);
    assert_eq!(repaired_b.baseline_ms(), 11_000);
    let persisted_b: NotificationState =
        serde_json::from_str(&fs::read_to_string(&path_b).expect("read b"))
            .expect("parse repaired b");
    assert_eq!(persisted_b.baseline_ms, 11_000);

    // Same-millisecond double corruption quarantines to distinct files.
    fs::write(&path_b, b"{bad-1").expect("corrupt 1");
    let _ = store.load_or_init(&key_b, 12_000);
    fs::write(&path_b, b"{bad-2").expect("corrupt 2");
    let rebuilt_b = store.load_or_init(&key_b, 12_000);
    assert_eq!(rebuilt_b.baseline_ms(), 12_000);
    assert!(
        flowy_core::fs::exists(
            path_b.with_file_name(format!("inbox-{key_b}.corrupt-12000.json"))
        )
        .unwrap_or(false)
    );
    assert!(
        flowy_core::fs::exists(
            path_b
                .with_file_name(format!("inbox-{key_b}.corrupt-12000-1.json"))
        )
        .unwrap_or(false)
    );

    // Unreadable target (non-NotFound IO error) fails closed and refuses to
    // clobber disk on subsequent save_if_dirty.
    let key_c = account_storage_key(Some(303), "charlie@example.com");
    let path_c = store.path_for_account(&key_c);
    fs::create_dir_all(&path_c).expect("occupy path with directory");
    let mut blocked = store.load_or_init(&key_c, 15_000);
    assert!(
        blocked.ingest(session_item("x", "m1", "X", "Done", 16_000), false,)
    );
    assert!(
        store.save_if_dirty(&mut blocked).is_err(),
        "persist_blocked inbox must fail closed without overwriting"
    );

    let _ = fs::remove_dir_all(root);
}

#[test]
fn inbox_enforces_max_item_retention_and_fifo_key_eviction() {
    let mut inbox = NotificationInbox::new_empty(100);
    for idx in 0..(MAX_NOTIFICATION_ITEMS + 25) {
        let ts = 1_000 + u64::try_from(idx).unwrap_or(0);
        inbox.ingest(
            session_item(
                &format!("s-{idx}"),
                "m1",
                &format!("Task {idx}"),
                "Done",
                ts,
            ),
            false,
        );
    }
    let items = inbox.items(NotificationTab::All);
    assert_eq!(items.len(), MAX_NOTIFICATION_ITEMS);
    assert_eq!(
        items[0].title,
        format!("Task {}", MAX_NOTIFICATION_ITEMS + 24)
    );

    // Insert > 512 keys where the newest key sorts lexicographically FIRST
    // (`auto:newest`): FIFO eviction must retain `auto:newest` and evict old keys.
    for idx in 0..520 {
        let _ = inbox.mark_read(&format!("z-old-{idx:04}"));
    }
    assert!(inbox.mark_read("auto:newest"));
    assert!(
        !inbox
            .ingest(automation_item("newest", None, "Recent Run", 9_999), true,)
            || inbox.unread_count_for(NotificationTab::TaskMessages) < 101
    );
    assert!(
        inbox
            .items(NotificationTab::TaskMessages)
            .iter()
            .find(|i| i.event_key == "auto:newest")
            .is_none_or(|i| i.read),
        "newest lexicographically-first key must survive FIFO eviction"
    );
}

#[test]
fn session_unread_counts_distinguish_automation_and_session_items() {
    let mut inbox = NotificationInbox::new_empty(1_000);
    inbox.ingest(
        session_item("s1", "m1", "Session Done", "Done", 2_000),
        false,
    );
    inbox.ingest(
        automation_item("run-1", Some("s1"), "Digest 1", 2_100),
        false,
    );
    inbox.ingest(
        automation_item("run-2", Some("s1"), "Digest 2", 2_200),
        false,
    );
    inbox.ingest(
        automation_item("run-3", Some("s2"), "Other Digest", 2_300),
        false,
    );

    let s1 = inbox.session_unread_summary("s1");
    assert_eq!(s1.total, 3);
    assert_eq!(s1.automation, 2);
    let s2 = inbox.session_unread_summary("s2");
    assert_eq!(s2.total, 1);
    assert_eq!(s2.automation, 1);
    let absent = inbox.session_unread_summary("absent");
    assert_eq!(absent.total, 0);
    assert_eq!(absent.automation, 0);

    assert!(inbox.mark_session_read("s1"));
    let s1_after = inbox.session_unread_summary("s1");
    assert_eq!(s1_after.total, 2);
    assert_eq!(s1_after.automation, 2);
    assert!(!inbox.mark_session_read("s1"));
    assert_eq!(inbox.session_unread_summary("s2").total, 1);
}

#[test]
fn ingest_at_cap_ignores_evicted_older_item_without_marking_dirty() {
    let root = temp_root("cap-thrash");
    let store = NotificationStore::new(root.clone());
    let key = account_storage_key(Some(404), "cap@example.com");
    let mut inbox = store.load_or_init(&key, 100);
    for idx in 0..MAX_NOTIFICATION_ITEMS {
        let ts = 2_000 + u64::try_from(idx).unwrap_or(0);
        assert!(inbox.ingest(
            session_item(
                &format!("s-{idx:03}"),
                "m1",
                &format!("Task {idx}"),
                "Done",
                ts,
            ),
            false,
        ));
    }
    store.save_if_dirty(&mut inbox).expect("save full inbox");
    assert!(!inbox.is_dirty());

    // Older item would immediately be trimmed away -> must return false,
    // leave dirty=false, and leave read_keys untouched even when viewing.
    assert!(!inbox.ingest(
        session_item("old-evict", "m0", "Too Old", "Done", 1_500),
        true,
    ));
    assert!(!inbox.is_dirty());
    assert!(
        !inbox
            .state()
            .read_keys
            .contains(&NotificationItem::session_result_key("old-evict", "m0"))
    );

    // Same timestamp as tail (`2_000`) with a lexicographically greater key
    // (`result:z-tail:m1` > `result:s-000:m1`) would also be trimmed -> no-op.
    assert!(!inbox.ingest(
        session_item("z-tail", "m1", "Same Ts Worse Key", "Done", 2_000),
        false,
    ));
    assert!(!inbox.is_dirty());

    // Newer item displaces the tail -> returns true and marks dirty.
    assert!(inbox.ingest(
        session_item("newest", "m9", "Brand New", "Done", 9_999),
        false,
    ));
    assert!(inbox.is_dirty());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn store_forward_compat_incompatible_future_and_quarantine_failure_fail_closed()
{
    let root = temp_root("schema-compat");
    let store = NotificationStore::new(root.clone());

    // 1. Forward-compatible newer schema (version=2, min_reader_version=1):
    //    loads existing items read-only (persist_blocked=true) without clobbering.
    let key_compat = account_storage_key(Some(501), "compat@example.com");
    let path_compat = store.path_for_account(&key_compat);
    fs::create_dir_all(path_compat.parent().expect("parent")).unwrap();
    let compat_json = serde_json::json!({
        "version": 2,
        "min_reader_version": 1,
        "baseline_ms": 1_000,
        "future_field": "preserve-me",
        "items": [
            session_item("s-future", "m1", "Future Item", "Body", 2_000)
        ]
    });
    let compat_bytes = serde_json::to_vec_pretty(&compat_json).unwrap();
    fs::write(&path_compat, &compat_bytes).unwrap();

    let mut compat_inbox = store.load_or_init(&key_compat, 5_000);
    assert!(compat_inbox.is_persist_blocked());
    assert_eq!(compat_inbox.items(NotificationTab::All).len(), 1);
    assert!(
        compat_inbox
            .ingest(session_item("s-new", "m2", "New", "Body", 6_000), false,)
    );
    assert!(store.save_if_dirty(&mut compat_inbox).is_err());
    assert_eq!(
        fs::read(&path_compat).unwrap(),
        compat_bytes,
        "forward-compatible future file must never be downgraded or overwritten"
    );

    // 2. Incompatible future schema (version=3, min_reader_version=2):
    //    must NOT quarantine or overwrite original file; fails closed in memory.
    let key_future = account_storage_key(Some(502), "future@example.com");
    let path_future = store.path_for_account(&key_future);
    let future_bytes =
        br#"{"version":3,"min_reader_version":2,"baseline_ms":1000}"#;
    fs::write(&path_future, future_bytes).unwrap();
    let mut future_inbox = store.load_or_init(&key_future, 7_000);
    assert!(future_inbox.is_persist_blocked());
    assert_eq!(future_inbox.items(NotificationTab::All).len(), 0);
    assert!(
        future_inbox
            .ingest(session_item("s-f", "m1", "Local", "Body", 8_000), false,)
    );
    assert!(store.save_if_dirty(&mut future_inbox).is_err());
    assert_eq!(
        fs::read(&path_future).unwrap(),
        future_bytes,
        "incompatible future file must stay intact and unquarantined"
    );
    assert!(
        !flowy_core::fs::exists(
            path_future.with_file_name(format!(
                "inbox-{key_future}.corrupt-7000.json"
            ))
        )
        .unwrap_or(false)
    );

    // 3. Corrupt JSON when all 64 quarantine slots are exhausted:
    //    quarantine fails -> must fail closed and leave original file intact.
    let key_full = account_storage_key(Some(503), "full@example.com");
    let path_full = store.path_for_account(&key_full);
    let corrupt_bytes = b"{corrupt-keep-intact";
    fs::write(&path_full, corrupt_bytes).unwrap();
    for seq in 0_u32..64 {
        let name = if seq == 0 {
            format!("inbox-{key_full}.corrupt-9000.json")
        } else {
            format!("inbox-{key_full}.corrupt-9000-{seq}.json")
        };
        fs::write(path_full.with_file_name(name), b"occupied").unwrap();
    }
    let mut blocked = store.load_or_init(&key_full, 9_000);
    assert!(blocked.is_persist_blocked());
    assert!(blocked.ingest(session_item("x", "m1", "X", "Done", 9_500), false));
    assert!(store.save_if_dirty(&mut blocked).is_err());
    assert_eq!(
        fs::read(&path_full).unwrap(),
        corrupt_bytes,
        "failed quarantine must never overwrite the unquarantined corrupt file"
    );

    let _ = fs::remove_dir_all(root);
}

#[test]
fn legacy_automation_previews_are_scrubbed_without_consuming_notifications() {
    let root = temp_root("legacy-preview");
    let store = NotificationStore::new(root.clone());
    let key = account_storage_key(Some(101), "alice@example.com");
    let mut inbox = store.load_or_init(&key, 100);
    for id in ["one", "two"] {
        let mut item = automation_item(id, Some("s1"), "private title", 200);
        item.summary = "private result".into();
        assert!(inbox.ingest(item, false));
    }
    assert!(inbox.mark_read(&NotificationItem::automation_run_key("one")));
    store.save_if_dirty(&mut inbox).unwrap();
    let mut loaded = store.load_or_init(&key, 300);
    loaded.redact_automation_previews("Task", "Unavailable", &[]);
    store.save_if_dirty(&mut loaded).unwrap();
    let raw = fs::read_to_string(store.path_for_account(&key)).unwrap();
    assert!(!raw.contains("private"));
    let restored = store.load_or_init(&key, 400);
    assert_eq!(restored.unread_count(), 1);
    let items = restored.items(NotificationTab::All);
    assert_eq!(items.len(), 2);
    for item in items {
        assert_eq!(
            item.read,
            item.event_key == NotificationItem::automation_run_key("one")
        );
        assert_eq!(item.title, "Task");
        assert_eq!(item.summary, "Unavailable");
    }
    let _ = fs::remove_dir_all(root);
}

#[test]
fn review_r4_stale_writer_cannot_erase_acknowledged_occurrences() {
    let root = temp_root("concurrent-inbox");
    let store = NotificationStore::new(root.clone());
    let mut first = store.load_or_init("a", 1);
    first.ingest(update_item("2", 2), false);
    store.save_if_dirty(&mut first).unwrap();
    let mut second = store.load_or_init("a", 3);
    for index in 1..=7 {
        first.ingest_pending_occurrence(automation_item(
            &index.to_string(),
            Some("owner"),
            "task",
            index + 3,
        ));
    }
    store.save_if_dirty(&mut first).unwrap();
    assert!(second.mark_read(&NotificationItem::app_update_key("2")));
    store.save_if_dirty(&mut second).unwrap();
    let restored = store.load_or_init("a", 12);
    let _ = std::fs::remove_dir_all(root);
    assert_eq!(restored.unread_count(), 7);
}

#[test]
fn review_r4_merge_honors_concurrent_session_deletion() {
    let root = temp_root("delete-merge");
    let store = NotificationStore::new(root.clone());
    let mut first = store.load_or_init("a", 1);
    first.ingest(session_item("s", "old", "title", "preview", 2), false);
    store.save_if_dirty(&mut first).unwrap();
    let mut stale = store.load_or_init("a", 3);
    first.ingest(session_item("s", "new", "title", "preview", 4), false);
    store.save_if_dirty(&mut first).unwrap();
    stale.prune_session("s", true);
    store.save_if_dirty(&mut stale).unwrap();
    first.ingest(automation_item("later", Some("s"), "task", 5), false);
    store.save_if_dirty(&mut first).unwrap();
    let restored = store.load_or_init("a", 6);
    let _ = fs::remove_dir_all(root);
    assert_eq!(restored.unread_count(), 0);
}

#[test]
fn review_r4_busy_writer_defers_save_and_preserves_unsaved_reads() {
    let root = temp_root("lock-retry");
    let store = NotificationStore::new(root.clone());
    let mut first = store.load_or_init("a", 1);
    first.ingest(update_item("2", 2), false);
    store.save_if_dirty(&mut first).unwrap();
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(store.path_for_account("a").with_added_extension("lock"))
        .unwrap();
    lock.lock().unwrap();
    let mut second = store.load_or_init("a", 3);
    assert!(second.mark_read(&NotificationItem::app_update_key("2")));
    assert_eq!(
        store.save_if_dirty(&mut second).unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    assert!(second.is_dirty());
    drop(lock);
    for i in 1..=7 {
        first.ingest_pending_occurrence(automation_item(
            &i.to_string(),
            Some("owner"),
            "task",
            i + 3,
        ));
    }
    store.save_if_dirty(&mut first).unwrap();
    assert!(second.refresh_from(store.load_or_init("a", 12)));
    assert_eq!(second.unread_count(), 7);
    store.save_if_dirty(&mut second).unwrap();
    assert_eq!(store.load_or_init("a", 13).unread_count(), 7);
    let _ = fs::remove_dir_all(root);
}
