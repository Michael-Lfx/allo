use super::*;
use schedule::{Effect, Mode, Notification, Plan, Purpose};

struct NoAlerts;
impl schedule::Notifications for NoAlerts {
    fn send(&self, _: &str) -> Result<bool, String> {
        panic!("unrequested alert")
    }
}

fn setup(h: &Harness, id: &str) {
    let plan = Plan {
        id: id.to_owned(),
        purpose: Purpose::Once {
            text: format!("核实 {id}"),
        },
        mode: if id == "cancel" {
            Mode::Cancelled
        } else {
            Mode::Active
        },
        start_date: "2100-03-01".into(),
        time: if matches!(id, "old" | "missed") {
            "08:00"
        } else {
            "09:00"
        }
        .into(),
        time_zone: "UTC".into(),
        grace_seconds: 0,
        notify: false,
    };
    schedule::save(h, plan, 0).unwrap();
}

async fn run_page(h: &Harness, w: &Work) -> Result<(), String> {
    let now = "2100-03-01T09:00:00Z".parse().unwrap();
    schedule::scan(h, w, &NoAlerts, now, schedule::Kind::Fixed, || now).await
}

#[tokio::test]
async fn a_revoked_publication_and_an_oversized_page_neither_commit_nor_notify()
{
    struct Closing;
    impl BriefWork for Closing {
        fn current(&self) -> Option<Grant> {
            Work::default().current()
        }
        fn reminder_revoked(&self) -> bool {
            true
        }
        async fn start(&self, _: WorkInput) -> WorkResult {
            panic!("unexpected generation")
        }
        async fn lookup(&self, _: WorkInput) -> WorkResult {
            panic!("unexpected lookup")
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let h = open(dir.path());
    setup(&h, "a");
    let mut cursor = None;
    h.snapshot_since(&mut cursor).unwrap().unwrap();
    let now = "2100-03-01T09:00:00Z".parse().unwrap();
    let mut saved = schedule::load(&h, "a").unwrap();
    for notify in [false, true] {
        if notify {
            saved.plan.notify = true;
            saved = schedule::save(&h, saved.plan, saved.revision).unwrap();
        }
        let err = schedule::check(&h, &Closing, &NoAlerts, &saved, now, now)
            .await
            .unwrap_err();
        assert!(err.contains("login ended"));
        assert_eq!(schedule::load(&h, "a").unwrap(), saved);
        assert!(h.notice_get("once/a").unwrap().is_none());
    }
    assert!(
        h.publish_notices("due", "once/other", |_, _| Ok(()))
            .is_err()
    );
    let result = h.publish_notices("due", "once", |tx, notices| {
        tx.put("plan/a", "must roll back")?;
        for n in 0..33 {
            notices.publish(&n.to_string(), "too many")?;
        }
        Ok(())
    });
    assert_eq!(result.unwrap_err(), "publication page full");
    assert_eq!(schedule::load(&h, "a").unwrap(), saved);
    assert!(h.snapshot_since(&mut cursor).unwrap().is_none());
    assert!(h.snapshot().unwrap().messages.is_empty());
}

#[tokio::test]
async fn a_finished_once_plan_keeps_its_original_text_and_time() {
    let dir = tempfile::tempdir().unwrap();
    let h = open(dir.path());
    let work = Work::default();
    for id in ["delivered", "missed"] {
        setup(&h, id);
    }
    run_page(&h, &work).await.unwrap();
    for id in ["delivered", "missed"] {
        let original = schedule::load(&h, id).unwrap();
        assert!(original.outcome.is_some());
        let mut edited = original.plan.clone();
        edited.purpose = Purpose::Once {
            text: "新的安排".into(),
        };
        edited.time = "10:00".into();
        assert_eq!(
            schedule::save(&h, edited, original.revision).unwrap_err(),
            "retired schedule"
        );
        assert_eq!(schedule::load(&h, id).unwrap(), original);
    }
    assert_eq!(h.snapshot().unwrap().messages.len(), 1);
    assert_eq!(work.0.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_fixed_page_has_one_commit_and_counts_only_new_publications() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let h = open(root);
    for id in ["old", "conflict", "missed", "cancel", "b", "a"] {
        setup(&h, id);
    }
    let previous = h.publish_notice("once/old", "核实 old").unwrap();
    let foreign = h.publish_notice("once/conflict", "不可替换").unwrap();
    drop(h);
    offline(root)
        .execute_batch(
            "CREATE TRIGGER fail_last BEFORE UPDATE ON application_record
         WHEN NEW.namespace='due' AND NEW.key='plan/a'
         BEGIN SELECT RAISE(ABORT,'controlled plan failure'); END;",
        )
        .unwrap();
    let h = open(root);
    let work = Work::default();
    let mut cursor = None;
    h.snapshot_since(&mut cursor).unwrap().unwrap();
    let error = run_page(&h, &work).await.unwrap_err();
    assert!(error.contains("controlled plan failure"), "{error}");
    for id in ["a", "b"] {
        assert!(
            h.notice_get(&format!("once/{id}")).unwrap().is_none(),
            "failed plan commit leaked {id} into Main"
        );
    }
    assert!(h.snapshot_since(&mut cursor).unwrap().is_none());
    for id in ["a", "b", "old", "missed"] {
        assert!(schedule::load(&h, id).unwrap().outcome.is_none());
    }
    drop(h);
    offline(root)
        .execute_batch("DROP TRIGGER fail_last")
        .unwrap();
    for opened in 0..2 {
        let h = open(root);
        let mut cursor = None;
        h.snapshot_since(&mut cursor).unwrap().unwrap();
        let before = cursor.unwrap();
        run_page(&h, &work).await.unwrap();
        let changed = h.snapshot_since(&mut cursor).unwrap();
        assert_eq!(changed.is_some(), opened == 0);
        assert_eq!(cursor.unwrap() - before, if opened == 0 { 2 } else { 0 });
        assert_eq!(h.snapshot().unwrap().messages.len(), 4);
        assert_eq!(h.notice_get("once/old").unwrap().unwrap().id, previous);
        assert_eq!(h.notice_get("once/conflict").unwrap().unwrap().id, foreign);
        for id in ["a", "b", "old"] {
            let message = h.notice_get(&format!("once/{id}")).unwrap().unwrap();
            assert_eq!(
                schedule::load(&h, id).unwrap().outcome,
                Some(Effect::Delivered {
                    message_id: message.id,
                    notification: Notification::Off
                })
            );
        }
        for id in ["conflict", "cancel"] {
            assert!(schedule::load(&h, id).unwrap().outcome.is_none());
        }
        assert_eq!(
            schedule::load(&h, "missed").unwrap().outcome,
            Some(Effect::Missed)
        );
        assert_eq!(work.0.load(Ordering::SeqCst), 0);
        println!("reopen={opened} delta={} tasks=0", cursor.unwrap() - before);
    }
}
