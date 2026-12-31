use super::schedule::*;
use super::*;
use std::sync::{
    Mutex,
    atomic::{AtomicUsize, Ordering},
};

fn open(path: &std::path::Path) -> Harness {
    let (model, stream) = crate::fixture::sample();
    Harness::open(path, "local-workspace", model, stream).unwrap()
}

struct Controlled {
    grant: Mutex<Option<Grant>>,
    calls: AtomicUsize,
    switching: bool,
    alerts: AtomicUsize,
}

impl Controlled {
    fn new() -> Self {
        Self {
            grant: Mutex::new(Some(owner("first"))),
            calls: AtomicUsize::new(0),
            switching: false,
            alerts: AtomicUsize::new(0),
        }
    }
}
fn owner(id: &str) -> Grant {
    Grant {
        owner: id.into(),
        generation: format!("g-{id}"),
    }
}
impl BriefWork for Controlled {
    fn current(&self) -> Option<Grant> {
        self.grant.lock().unwrap().clone()
    }
    async fn start(&self, input: WorkInput) -> WorkResult {
        assert_eq!(Some(input.grant), self.current());
        let n = self.calls.fetch_add(1, Ordering::SeqCst);
        if self.switching && n == 0 {
            *self.grant.lock().unwrap() = Some(owner("second"));
        }
        WorkResult::Complete {
            task_id: format!("run-{n}"),
            revision: 1,
            order: input.sources.into_iter().map(|s| s.task_id).collect(),
        }
    }
    async fn lookup(&self, _: WorkInput) -> WorkResult {
        WorkResult::Pending
    }
}

impl Notifications for Controlled {
    fn send(&self, _: &str) -> Result<bool, String> {
        self.alerts.fetch_add(1, Ordering::SeqCst);
        Ok(false)
    }
}

fn timestamp(s: &str) -> Timestamp {
    s.parse().unwrap()
}
fn plan() -> Plan {
    Plan {
        id: "daily".into(),
        purpose: Purpose::DailyBrief,
        mode: Mode::Active,
        start_date: "2024-03-01".into(),
        time: "09:00:00".into(),
        time_zone: "Asia/Shanghai".into(),
        grace_seconds: 3600,
        notify: true,
    }
}
fn saved(plan: Plan) -> Schedule {
    Schedule {
        plan,
        revision: 1,
        last: None,
        outcome: None,
    }
}

#[test]
fn dst_gaps_move_forward_and_folds_fire_once_by_civil_date() {
    let mut plan = plan();
    plan.time_zone = "America/New_York".into();
    for (time, instant) in [
        ("02:30:00", "2024-03-10T07:30:00Z"),
        ("01:30:00", "2024-11-03T05:30:00Z"),
    ] {
        plan.time = time.into();
        let mut p = saved(plan.clone());
        let now = timestamp(instant);
        let When::Due(period) = p.when(now).unwrap() else {
            panic!()
        };
        assert_eq!(period.at, now);
        p.last = Some(period.day.to_string());
        assert!(matches!(
            p.when(Timestamp::from_second(now.as_second() + 3600).unwrap())
                .unwrap(),
            When::Next(_)
        ));
    }
}

async fn visible_question(h: &Harness) {
    h.submit("受控询问").unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while sources(h).unwrap().is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn real_public_sources_sleep_and_repeated_wakes_publish_once() {
    let dir = tempfile::tempdir().unwrap();
    let h = open(dir.path());
    let w = Controlled::new();
    let p = save(&h, plan(), 0).unwrap();
    let now = timestamp("2024-03-07T01:20:00Z");
    let since = timestamp("2024-03-01T00:00:00Z");
    visible_question(&h).await;
    let result = check(&h, &w, &w, &p, now, since).await.unwrap();
    assert!(matches!(
        result,
        Check::Recorded(Effect::Delivered {
            notification: Notification::Failed,
            ..
        })
    ));
    assert_eq!(
        check(&h, &w, &w, &p, now, since).await.unwrap(),
        Check::Idle
    );
    assert_eq!(w.calls.load(Ordering::SeqCst), 1);
    assert_eq!(w.alerts.load(Ordering::SeqCst), 1);
    let page = history(&h, &w, None).unwrap();
    let brief = &page.items[0];
    assert_eq!(brief.period, "2024-03-07");
    assert_eq!(brief.sources, sources(&h).unwrap());
    let notice = h
        .notice_get("morning-brief/daily/daily/2024-03-07")
        .unwrap()
        .unwrap();
    assert_eq!(notice.text, brief.text);
    assert_eq!(brief.message_id, notice.id);
    drop(h);
    let h = open(dir.path());
    let resumed = load(&h, "daily").unwrap();
    assert_eq!(
        check(&h, &w, &w, &resumed, now, since).await.unwrap(),
        Check::Idle
    );
    let restored = history(&h, &w, None).unwrap();
    assert_eq!(restored, page);
    assert_eq!(restored.items.len(), 1);
    println!(
        "BRIEF_HISTORY={}",
        serde_json::json!({"periods":restored.items.len()})
    );
}

#[tokio::test]
async fn switching_after_dispatch_never_runs_the_period_under_another_grant() {
    let dir = tempfile::tempdir().unwrap();
    let h = open(dir.path());
    let w = Controlled {
        switching: true,
        ..Controlled::new()
    };
    let p = save(&h, plan(), 0).unwrap();
    let now = timestamp("2024-03-07T01:20:00Z");
    let since = timestamp("2024-03-01T00:00:00Z");
    visible_question(&h).await;
    for _ in 0..2 {
        assert_eq!(
            check(&h, &w, &w, &p, now, since).await.unwrap(),
            Check::Pending
        )
    }
    assert_eq!(w.calls.load(Ordering::SeqCst), 1);
    assert_eq!(w.alerts.load(Ordering::SeqCst), 0);
    assert!(history(&h, &w, None).unwrap().items.is_empty());
    let next = timestamp("2024-03-08T01:00:00Z");
    assert!(matches!(
        check(&h, &w, &w, &p, next, now).await.unwrap(),
        Check::Recorded(Effect::Delivered { .. })
    ));
    assert_eq!(w.calls.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn reschedule_pause_cancel_and_late_sign_in_do_not_replay_paid_work() {
    let root = tempfile::tempdir().unwrap();
    let h = open(root.path());
    let w = Controlled::new();
    let mut plan = plan();
    let first = save(&h, plan.clone(), 0).unwrap();
    let now = timestamp("2024-03-07T01:10:00Z");
    let missed = timestamp("2024-03-07T02:30:00Z");
    assert!(matches!(first.when(missed).unwrap(), When::Missed(_)));
    plan.mode = Mode::Paused;
    let paused = save(&h, plan.clone(), 1).unwrap();
    for saved in [first, paused] {
        assert_eq!(
            check(&h, &w, &w, &saved, now, now).await.unwrap(),
            Check::Idle
        );
    }
    plan.mode = Mode::Active;
    plan.time = "09:05:00".into();
    let delayed = save(&h, plan.clone(), 2).unwrap();
    assert_eq!(page(&h, None).unwrap(), vec![delayed.clone()]);
    assert_eq!(
        check(&h, &w, &w, &delayed, now, now).await.unwrap(),
        Check::Recorded(Effect::Missed)
    );
    plan.mode = Mode::Cancelled;
    let cancelled = save(&h, plan.clone(), 3).unwrap();
    assert!(save(&h, plan, 4).is_err());
    assert_eq!(cancelled.when(now).unwrap(), When::Inactive);
    assert_eq!(w.calls.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_scheduled_fixed_reminder_needs_no_workspace_work_or_window() {
    let root = tempfile::tempdir().unwrap();
    let h = open(root.path());
    let w = Controlled::new();
    let mut once = plan();
    once.purpose = Purpose::Once {
        text: "检查今日会议".into(),
    };
    once.start_date = "2024-03-07".into();
    once.notify = false;
    let p = save(&h, once, 0).unwrap();
    let now = timestamp("2024-03-07T01:00:00Z");
    let result = check(&h, &w, &w, &p, now, now).await.unwrap();
    assert!(matches!(
        result,
        Check::Recorded(Effect::Delivered {
            notification: Notification::Off,
            ..
        })
    ));
    let p = load(&h, "daily").unwrap();
    assert_eq!(check(&h, &w, &w, &p, now, now).await.unwrap(), Check::Idle);
    assert_eq!(h.snapshot().unwrap().messages.len(), 1);
    assert_eq!(w.calls.load(Ordering::SeqCst), 0);
    assert_eq!(w.alerts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn disabled_application_and_signed_out_caller_cannot_reuse_a_card() {
    let root = tempfile::tempdir().unwrap();
    let h = open(root.path());
    let w = Controlled::new();
    let now = timestamp("2024-03-07T01:00:00Z");
    set_enabled(&h, false).unwrap();
    assert!(history(&h, &w, None).is_err());
    assert!(manual(&h, &w, "key", now, "UTC").await.is_err());
    set_enabled(&h, true).unwrap();
    *w.grant.lock().unwrap() = None;
    assert!(history(&h, &w, None).is_err());
    assert!(manual(&h, &w, "key", now, "UTC").await.is_err());
    assert_eq!(w.calls.load(Ordering::SeqCst), 0);
    assert!(h.snapshot().unwrap().tasks.is_empty());
}

#[tokio::test]
async fn a_committed_notice_restores_history_after_a_crash_without_another_work()
 {
    let root = tempfile::tempdir().unwrap();
    let h = open(root.path());
    let w = Controlled::new();
    let grant = w.current().unwrap();
    let op = Operation::Manual {
        input_id: "mid-publish".into(),
        day: "2024-03-07".into(),
    };
    visible_question(&h).await;
    let current = sources(&h).unwrap();
    let rows = h.app_store("morning-brief").unwrap();
    let Step::Start(input) = rows
        .transaction(|tx| run::begin(&Rows(tx), &op, &grant, &current))
        .unwrap()
    else {
        panic!()
    };
    let result = w.start(input).await;
    let State::Ready(brief) = rows
        .transaction(|tx| run::finish(&Rows(tx), &op, &grant, &current, result))
        .unwrap()
    else {
        panic!()
    };
    let key = format!("morning-brief/{}", op.key().unwrap());
    let id = h.publish_notice(&key, &brief.text).unwrap();
    drop(rows);
    drop(h);
    // Interrupt between the durable public notice and app acknowledgement.
    let h = open(root.path());
    *w.grant.lock().unwrap() = Some(Grant {
        generation: "new-generation".into(),
        ..grant
    });
    let now = timestamp("2024-03-07T01:10:00Z");
    let original = w.current();
    *w.grant.lock().unwrap() = Some(owner("other"));
    assert_eq!(
        manual(&h, &w, "mid-publish", now, "UTC").await.unwrap(),
        State::Pending
    );
    assert!(history(&h, &w, None).unwrap().items.is_empty());
    *w.grant.lock().unwrap() = original;
    let state = manual(&h, &w, "mid-publish", now, "UTC").await.unwrap();
    assert!(matches!(state, State::Published(_)));
    let page = history(&h, &w, None).unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].message_id, id);
    assert_eq!(
        h.snapshot()
            .unwrap()
            .messages
            .iter()
            .filter(|m| m.origin == "notice")
            .count(),
        1
    );
    assert_eq!(w.calls.load(Ordering::SeqCst), 1);
    assert_eq!(w.alerts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_slow_request_does_not_block_other_reads_and_cannot_publish_after_disabling()
 {
    struct Slow<'a> {
        work: &'a Controlled,
        started: tokio::sync::Notify,
        release: tokio::sync::Notify,
    }
    impl BriefWork for Slow<'_> {
        fn current(&self) -> Option<Grant> {
            self.work.current()
        }
        async fn start(&self, input: WorkInput) -> WorkResult {
            self.started.notify_one();
            self.release.notified().await;
            self.work.start(input).await
        }
        async fn lookup(&self, _: WorkInput) -> WorkResult {
            unreachable!()
        }
    }
    let root = tempfile::tempdir().unwrap();
    let h = open(root.path());
    let inner = Controlled::new();
    let work = Slow {
        work: &inner,
        started: Default::default(),
        release: Default::default(),
    };
    visible_question(&h).await;
    let other = async {
        work.started.notified().await;
        assert!(history(&h, &work, None).unwrap().items.is_empty());
        let new_id = h.submit("另一个任务").unwrap();
        assert!(h.input_get(&new_id).is_ok());
        set_enabled(&h, false).unwrap();
        work.release.notify_one();
    };
    let (completion, ()) =
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(
                manual(
                    &h,
                    &work,
                    "slow",
                    timestamp("2024-03-07T01:10:00Z"),
                    "UTC"
                ),
                other
            )
        })
        .await
        .unwrap();
    assert_eq!(completion.unwrap(), State::Pending);
    assert!(h.notice_get("morning-brief/manual/slow").unwrap().is_none());
}

#[tokio::test]
async fn expired_authority_cannot_publish_or_attach_an_unrelated_notice() {
    let root = tempfile::tempdir().unwrap();
    let h = open(root.path());
    let w = Controlled::new();
    let grant = w.current().unwrap();
    let op = Operation::Manual {
        input_id: "no-receipt".into(),
        day: "2024-03-07".into(),
    };
    visible_question(&h).await;
    let visible = sources(&h).unwrap();
    let store = h.app_store("morning-brief").unwrap();
    let Step::Start(input) = store
        .transaction(|tx| run::begin(&Rows(tx), &op, &grant, &visible))
        .unwrap()
    else {
        panic!()
    };
    let result = w.start(input).await;
    let prepared = store
        .transaction(|tx| run::finish(&Rows(tx), &op, &grant, &visible, result))
        .unwrap();
    assert!(matches!(prepared, State::Ready(_)));
    *w.grant.lock().unwrap() = Some(Grant {
        generation: "new".into(),
        ..grant
    });
    let now = timestamp("2024-03-07T01:10:00Z");
    assert_eq!(
        manual(&h, &w, "no-receipt", now, "UTC").await.unwrap(),
        State::Pending
    );
    let key = format!("morning-brief/{}", op.key().unwrap());
    assert!(h.notice_get(&key).unwrap().is_none());
    h.publish_notice(&key, "nonmatching text").unwrap();
    assert!(manual(&h, &w, "no-receipt", now, "UTC").await.is_err());
    assert!(history(&h, &w, None).unwrap().items.is_empty());
    assert_eq!(w.calls.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_notice_with_other_text_is_not_a_receipt_for_the_edited_reminder() {
    let root = tempfile::tempdir().unwrap();
    let h = open(root.path());
    let w = Controlled::new();
    let mut plan = plan();
    plan.purpose = Purpose::Once {
        text: "原提醒".into(),
    };
    let p = save(&h, plan.clone(), 0).unwrap();
    plan.purpose = Purpose::Once {
        text: "修订后提醒".into(),
    };
    let edited = save(&h, plan, p.revision).unwrap();
    // Recreate an old mismatched publication without editing a sent plan.
    h.publish_notice("once/daily", "原提醒").unwrap();
    let now = timestamp("2024-03-01T01:00:00Z");
    assert_eq!(
        check(&h, &w, &w, &edited, now, now).await.unwrap(),
        Check::Pending
    );
    assert_eq!(w.alerts.load(Ordering::SeqCst), 0);
    assert_eq!(load(&h, "daily").unwrap().last, None);
}

#[tokio::test]
async fn an_expired_delivery_can_be_reconciled_without_a_late_alert() {
    let root = tempfile::tempdir().unwrap();
    let h = open(root.path());
    let w = Controlled::new();
    let mut plan = plan();
    plan.purpose = Purpose::Once {
        text: "查看日程".into(),
    };
    let saved = save(&h, plan, 0).unwrap();
    let id = h.publish_notice("once/daily", "查看日程").unwrap();
    drop(h);
    let h = open(root.path());
    let now = timestamp("2024-03-02T01:00:00Z");
    let result = check(&h, &w, &w, &saved, now, now).await.unwrap();
    assert_eq!(w.alerts.load(Ordering::SeqCst), 0);
    assert_eq!(
        result,
        Check::Recorded(Effect::Delivered {
            message_id: id,
            notification: Notification::Skipped
        })
    );
}

mod held;
mod wakes;
