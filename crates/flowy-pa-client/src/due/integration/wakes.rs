use super::*;
use crate::{
    client::open_account_harness, gateway::routing_tests::local_gateway,
};
use tokio::runtime::Handle;

fn reminder(id: &str) -> Plan {
    Plan {
        id: id.into(),
        purpose: Purpose::Once {
            text: format!("核对安排 {id}"),
        },
        ..plan()
    }
}

struct Unconfirmed(Mutex<Vec<String>>);

impl Notifications for Unconfirmed {
    fn send(&self, id: &str) -> Result<bool, String> {
        self.0.lock().unwrap().push(id.to_owned());
        Err("acknowledgement unavailable".into())
    }
}

#[tokio::test]
async fn wake_delivers_one_local_notice_without_a_route_even_after_reopening() {
    let dir = tempfile::tempdir().unwrap();
    let due = timestamp("2024-03-01T01:00:00Z");
    let alerts = Unconfirmed(Mutex::new(Vec::new()));
    let mut requests = 0;
    for cold in [false, true] {
        let (_account, listener, gateway, _) = local_gateway();
        assert!(!gateway.has_route());
        let h = open_account_harness(&gateway, dir.path(), &Handle::current())
            .unwrap();
        let w = WorkspaceWork::bind(&h, gateway.clone()).unwrap();
        if !cold {
            save(&h, reminder("today"), 0).unwrap();
            let mut removed = reminder("cancelled");
            let original = save(&h, removed.clone(), 0).unwrap();
            removed.mode = Mode::Cancelled;
            save(&h, removed, original.revision).unwrap();
        }
        let mut before = None;
        for _ in 0..2 {
            wake(&h, &w, &alerts, &mut before, due, due).await.unwrap();
        }
        let view = h.snapshot().unwrap();
        assert!(view.tasks.is_empty());
        assert!(h.notice_get("once/cancelled").unwrap().is_none());
        requests += gateway.requests();
        listener.set_nonblocking(true).unwrap();
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        if !cold {
            assert_eq!(
                view.messages.len(),
                1,
                "a wake must process the due reminder"
            );
        } else {
            let saved = load(&h, "today").unwrap();
            let delivered = h.notice_get("once/today").unwrap();
            let ids: std::collections::HashSet<_> = view
                .messages
                .iter()
                .filter(|m| {
                    m.origin == "notice"
                        && m.task_id.is_none()
                        && m.text == "核对安排 today"
                })
                .map(|m| m.id.as_str())
                .collect();
            let cancelled = view
                .messages
                .iter()
                .filter(|m| m.text == "核对安排 cancelled")
                .count();
            println!(
                "REMINDER_OBS={}",
                serde_json::json!({
                    "noticeIds":ids, "messages":view.messages.len(), "modelRequests":requests, "afterCancel":cancelled,
                    "last": saved.last, "outcome": saved.outcome, "alerts": alerts.0.lock().unwrap().clone()
                })
            );
            assert_eq!(ids.len(), 1);
            let message = delivered.unwrap();
            assert!(ids.contains(message.id.as_str()));
            assert_eq!(view.messages.len(), ids.len());
            assert_eq!(saved.last.as_deref(), Some("2024-03-01"));
            assert_eq!(
                alerts.0.lock().unwrap().as_slice(),
                std::slice::from_ref(&message.id)
            );
            assert_eq!(
                saved.outcome,
                Some(Effect::Delivered {
                    message_id: message.id,
                    notification: Notification::Unknown,
                })
            );
            assert_eq!(requests, 0);
            assert_eq!(cancelled, 0);
        }
    }
}

#[tokio::test]
async fn wake_reaches_the_thirty_third_plan_and_wraps_to_edited_times() {
    let root = tempfile::tempdir().unwrap();
    let h = open(root.path());
    let w = Controlled::new();
    let due = timestamp("2024-03-01T01:00:00Z");
    let mut before = None;
    save(&h, reminder("a"), 0).unwrap();
    for n in 0..32 {
        let mut delayed = reminder(&format!("z{n:02}"));
        let first = save(&h, delayed.clone(), 0).unwrap();
        delayed.time = "09:30:00".into();
        save(&h, delayed, first.revision).unwrap();
    }
    for _ in 0..2 {
        wake(&h, &w, &w, &mut before, due, due).await.unwrap();
    }
    let view = h.snapshot().unwrap();
    assert_eq!(
        view.messages.len(),
        1,
        "the earliest key must be reached on the second wake"
    );
    assert_eq!(view.messages[0].text, "核对安排 a");
    assert_eq!(before, None);
    let later = timestamp("2024-03-01T01:30:00Z");
    wake(&h, &w, &w, &mut before, later, due).await.unwrap();
    assert_eq!(h.snapshot().unwrap().messages.len(), 33);
    assert_eq!(w.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn wake_progresses_past_a_bad_receipt_and_a_corrupt_page_boundary() {
    let root = tempfile::tempdir().unwrap();
    let h = open(root.path());
    let w = Controlled::new();
    let now = timestamp("2024-03-01T01:00:00Z");
    for id in ["z", "y", "a"] {
        save(&h, reminder(id), 0).unwrap();
    }
    let existing = h.publish_notice("once/z", "核对安排 z").unwrap();
    h.app_store("due")
        .unwrap()
        .transaction(|tx| {
            tx.put(&format!("notification/{existing}"), "{")?;
            for n in 0..30 {
                tx.put(&format!("plan/b{n:02}"), "{")?;
            }
            Ok(())
        })
        .unwrap();
    let mut before = None;
    assert!(wake(&h, &w, &w, &mut before, now, now).await.is_err());
    assert!(h.notice_get("once/y").unwrap().is_some());
    assert!(h.notice_get("once/a").unwrap().is_none());
    assert!(load(&h, "z").unwrap().outcome.is_none());
    assert_eq!(w.alerts.load(Ordering::SeqCst), 1);
    wake(&h, &w, &w, &mut before, now, now).await.unwrap();
    assert!(h.notice_get("once/a").unwrap().is_some());
    assert_eq!(before, None);
    assert_eq!(w.alerts.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn an_alert_only_runs_after_its_single_reminder_is_sealed() {
    struct Alert<'a>(&'a Harness, &'a Controlled, Result<bool, String>);
    impl Notifications for Alert<'_> {
        fn send(&self, id: &str) -> Result<bool, String> {
            self.1.alerts.fetch_add(1, Ordering::SeqCst);
            let original = load(self.0, "sent").unwrap();
            let message = self.0.notice_get("once/sent").unwrap().unwrap();
            assert_eq!(message.id, id);
            assert_eq!(original.last.as_deref(), Some("2024-03-01"));
            assert_eq!(
                original.outcome,
                Some(Effect::Delivered {
                    message_id: id.to_owned(),
                    notification: Notification::Unknown
                })
            );
            let mut late = original.plan;
            late.time = "10:00".into();
            assert_eq!(
                save(self.0, late, original.revision).unwrap_err(),
                "retired schedule"
            );
            self.2.clone()
        }
    }
    for (reply, expected) in [
        (Ok(true), Notification::Accepted),
        (Ok(false), Notification::Failed),
        (Err("receipt lost".into()), Notification::Unknown),
    ] {
        let root = tempfile::tempdir().unwrap();
        let work = Controlled::new();
        let now = timestamp("2024-03-01T01:00:00Z");
        let h = open(root.path());
        let saved = save(&h, reminder("sent"), 0).unwrap();
        let result =
            check(&h, &work, &Alert(&h, &work, reply), &saved, now, now)
                .await
                .unwrap();
        let id = h.notice_get("once/sent").unwrap().unwrap().id;
        let effect = Effect::Delivered {
            message_id: id.clone(),
            notification: expected.clone(),
        };
        assert_eq!(result, Check::Recorded(effect.clone()));
        drop(h);
        let h = open(root.path());
        wake(&h, &work, &work, &mut None, now, now).await.unwrap();
        let retained = load(&h, "sent").unwrap();
        assert_eq!(retained.plan, saved.plan);
        assert_eq!(retained.outcome, Some(effect));
        let receipt = h
            .app_store("due")
            .unwrap()
            .transaction(|tx| tx.get(&format!("notification/{id}")))
            .unwrap()
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Notification>(&receipt).unwrap(),
            expected
        );
        assert_eq!(h.snapshot().unwrap().messages.len(), 1);
        assert_eq!(work.alerts.load(Ordering::SeqCst), 1);
        assert_eq!(work.calls.load(Ordering::SeqCst), 0);
    }
}

#[tokio::test]
async fn switching_after_main_commit_never_alerts_the_new_session() {
    struct SwitchAfterCommit<'a>(&'a Harness);
    impl BriefWork for SwitchAfterCommit<'_> {
        fn current(&self) -> Option<Grant> {
            let published =
                self.0.notice_get("once/switched").unwrap().is_some();
            Some(owner(if published { "second" } else { "first" }))
        }
        async fn start(&self, _: WorkInput) -> WorkResult {
            panic!("fixed reminder started a job")
        }
        async fn lookup(&self, _: WorkInput) -> WorkResult {
            panic!("fixed reminder queried a job")
        }
    }
    let root = tempfile::tempdir().unwrap();
    let h = open(root.path());
    let w = Controlled::new();
    let now = timestamp("2024-03-01T01:00:00Z");
    let saved = save(&h, reminder("switched"), 0).unwrap();
    let check = check(&h, &SwitchAfterCommit(&h), &w, &saved, now, now)
        .await
        .unwrap();
    let id = h.notice_get("once/switched").unwrap().unwrap().id;
    let expected = Effect::Delivered {
        message_id: id,
        notification: Notification::Unknown,
    };
    assert_eq!(check, Check::Recorded(expected.clone()));
    assert_eq!(w.alerts.load(Ordering::SeqCst), 0);
    drop(h);
    let h = open(root.path());
    wake(&h, &w, &w, &mut None, now, now).await.unwrap();
    assert_eq!(load(&h, "switched").unwrap().outcome, Some(expected));
    assert_eq!(h.snapshot().unwrap().messages.len(), 1);
    assert_eq!(w.alerts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn wake_never_uses_a_replacement_grant_for_the_next_record() {
    struct Switch<'a>(&'a Controlled);
    impl Notifications for Switch<'_> {
        fn send(&self, _: &str) -> Result<bool, String> {
            *self.0.grant.lock().unwrap() = Some(owner("replacement"));
            Err("unconfirmed".into())
        }
    }
    let root = tempfile::tempdir().unwrap();
    let h = open(root.path());
    let w = Controlled::new();
    let now = timestamp("2024-03-01T01:00:00Z");
    for id in ["z", "a"] {
        save(&h, reminder(id), 0).unwrap();
    }
    let mut before = None;
    wake(&h, &w, &Switch(&w), &mut before, now, now)
        .await
        .unwrap();
    assert!(h.notice_get("once/z").unwrap().is_some());
    assert!(h.notice_get("once/a").unwrap().is_none());
    *w.grant.lock().unwrap() = None;
    wake(&h, &w, &w, &mut before, now, now).await.unwrap();
    assert!(h.notice_get("once/a").unwrap().is_none());
    *w.grant.lock().unwrap() = Some(owner("first"));
    wake(&h, &w, &w, &mut before, now, now).await.unwrap();
    assert_eq!(h.snapshot().unwrap().messages.len(), 2);
    assert_eq!(w.alerts.load(Ordering::SeqCst), 1);
    assert!(matches!(
        load(&h, "z").unwrap().outcome,
        Some(Effect::Delivered {
            notification: Notification::Unknown,
            ..
        })
    ));
}

#[tokio::test]
async fn wake_delivers_the_reminder_before_awaiting_a_daily_brief() {
    struct Slow<'a>(&'a Harness);
    impl BriefWork for Slow<'_> {
        fn current(&self) -> Option<Grant> {
            Some(owner("first"))
        }
        async fn start(&self, _: WorkInput) -> WorkResult {
            assert!(self.0.notice_get("once/a").unwrap().is_some());
            WorkResult::Pending
        }
        async fn lookup(&self, _: WorkInput) -> WorkResult {
            WorkResult::Pending
        }
    }
    let root = tempfile::tempdir().unwrap();
    let h = open(root.path());
    let w = Controlled::new();
    let now = timestamp("2024-03-01T01:00:00Z");
    visible_question(&h).await;
    save(&h, plan(), 0).unwrap();
    save(&h, reminder("a"), 0).unwrap();
    let mut before = None;
    wake(&h, &Slow(&h), &w, &mut before, now, now)
        .await
        .unwrap();
    assert!(load(&h, "daily").unwrap().outcome.is_none());
    assert_eq!(w.alerts.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn wake_rechecks_before_dispatch_even_when_the_owner_is_unchanged() {
    struct Expiring {
        reads: AtomicUsize,
        valid_reads: usize,
    }

    impl BriefWork for Expiring {
        fn current(&self) -> Option<Grant> {
            let mut grant = owner("first");
            if self.reads.fetch_add(1, Ordering::SeqCst) >= self.valid_reads {
                grant.generation = "second-login".into();
            }
            Some(grant)
        }
        async fn start(&self, _: WorkInput) -> WorkResult {
            panic!("stale grant reached dispatch")
        }
        async fn lookup(&self, _: WorkInput) -> WorkResult {
            panic!("stale grant reached lookup")
        }
    }

    let now = timestamp("2024-03-01T01:00:00Z");
    let alerts = Controlled::new();
    for (scheduled, valid_reads) in [(reminder("single"), 2), (plan(), 3)] {
        let root = tempfile::tempdir().unwrap();
        let h = open(root.path());
        if scheduled.purpose == Purpose::DailyBrief {
            visible_question(&h).await;
        }
        save(&h, scheduled.clone(), 0).unwrap();
        for reads in 1..=valid_reads {
            let w = Expiring {
                reads: AtomicUsize::new(0),
                valid_reads: reads,
            };
            wake(&h, &w, &alerts, &mut None, now, now).await.unwrap();
            assert!(load(&h, &scheduled.id).unwrap().outcome.is_none());
            assert!(
                !h.snapshot()
                    .unwrap()
                    .messages
                    .iter()
                    .any(|m| m.origin == "notice")
            );
        }
    }
    assert_eq!(alerts.alerts.load(Ordering::SeqCst), 0);
}
