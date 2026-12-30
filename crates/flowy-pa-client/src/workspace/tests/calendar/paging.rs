use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn prefetched_reminders_follow_the_session_and_plan_not_the_brief_switch()
{
    use crate::workspace::calendar::ActiveWork;
    for (change_brief, logout) in [(false, false), (true, false), (false, true)]
    {
        let (root, _wire, gateway, _) = local_gateway();
        let path = root.path().join("clock");
        let (pa, account) = super::super::sources::test_pa(&path);
        let epoch = confirm(&pa, &account).await;
        let active = pa
            .gate
            .install(epoch.as_str().unwrap(), || Running::open(gateway, &path))
            .unwrap_or_else(|_| panic!("workspace unavailable"));
        let h = &active.harness;
        let at: Timestamp = "2100-03-01T09:00:00Z".parse().unwrap();
        let next: Timestamp = "2100-03-01T09:30:00Z".parse().unwrap();
        for n in 0..33 {
            let mut entry = reminder(&format!("a-{n:02}"), at);
            entry.grace_seconds = 0;
            schedule::save(h, entry, 0).unwrap();
        }
        let work = ActiveWork {
            gate: &pa.gate,
            running: &active,
        };
        let only_fixed = schedule::Kind::Fixed;
        let mut pages = 0;
        schedule::scan(h, &work, &pa.gate.workspace, at, only_fixed, || {
            pages += 1;
            if pages == 2 {
                let mut cancel = reminder("a-00", at);
                cancel.mode = Mode::Cancelled;
                schedule::save(h, cancel, 1).unwrap();
                schedule::save(h, reminder("a-31", next), 1).unwrap();
                if change_brief {
                    crate::due::set_enabled(h, false).unwrap();
                }
                if logout {
                    tokio::task::block_in_place(|| {
                        let exit = pa.pa_logout(request(&epoch, json!({})));
                        data(Handle::current().block_on(exit).unwrap());
                    });
                }
            }
            at
        })
        .await
        .unwrap();
        assert_eq!(pages, 2);
        assert!(h.notice_get("once/a-00").unwrap().is_none());
        assert!(h.notice_get("once/a-31").unwrap().is_none());
        if logout {
            assert!(active.gateway.is_revoked());
            assert!(h.snapshot().unwrap().messages.is_empty());
            assert_eq!(active.gateway.requests(), 0);
            println!("logout_after_read=true delivered=0");
            continue;
        }
        assert_eq!(
            h.snapshot().unwrap().messages.len(),
            31,
            "changed brief={change_brief}"
        );
        schedule::scan(h, &work, &pa.gate.workspace, at, only_fixed, || next)
            .await
            .unwrap();
        assert_eq!(h.snapshot().unwrap().messages.len(), 32);
        assert!(h.notice_get("once/a-00").unwrap().is_none());
        assert!(h.notice_get("once/a-31").unwrap().is_some());
        assert_eq!(active.gateway.requests(), 0);
        println!(
            "edited=1 cancelled=1 original=31 changed_brief={change_brief}"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn paging_observes_the_time_of_each_page_and_never_replays_an_expired_alert()
 {
    use crate::workspace::calendar::ActiveWork;
    for delayed in [false, true] {
        let (root, _wire, gateway, _) = local_gateway();
        let path = root.path().join("clock");
        let (pa, account) = super::super::sources::test_pa(&path);
        let epoch = confirm(&pa, &account).await;
        let active = pa
            .gate
            .install(epoch.as_str().unwrap(), || Running::open(gateway, &path))
            .unwrap_or_else(|_| panic!("workspace unavailable"));
        let h = &active.harness;
        let at: Timestamp = "2100-03-01T09:00:00Z".parse().unwrap();
        let late: Timestamp = "2100-03-01T09:00:02Z".parse().unwrap();
        for n in 0..33 {
            let mut entry = reminder(&format!("a-{n:02}"), at);
            entry.grace_seconds = 0;
            schedule::save(h, entry, 0).unwrap();
        }
        let work = ActiveWork {
            gate: &pa.gate,
            running: &active,
        };
        let only_fixed = schedule::Kind::Fixed;
        let mut pages = 0;
        schedule::scan(h, &work, &pa.gate.workspace, at, only_fixed, || {
            pages += 1;
            if delayed && pages > 1 { late } else { at }
        })
        .await
        .unwrap();
        assert_eq!(pages, 2);
        let last = schedule::load(h, "a-00").unwrap();
        assert_eq!(last.outcome == Some(Effect::Missed), delayed);
        let expected = if delayed { 32 } else { 33 };
        let view = h.snapshot().unwrap();
        assert_eq!(view.messages.len(), expected);
        // Even setting the wall clock back cannot turn a recorded miss
        // into a delivery or redeliver an existing reminder.
        schedule::scan(h, &work, &pa.gate.workspace, at, only_fixed, || at)
            .await
            .unwrap();
        assert_eq!(schedule::load(h, "a-00").unwrap(), last);
        assert_eq!(h.snapshot().unwrap().messages.len(), expected);
        assert_eq!(active.gateway.requests(), 0);
        println!(
            "page_delay={delayed} fixed={} pages={pages}",
            view.messages.len()
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fixed_reminders_beyond_the_first_page_do_not_wait_for_the_model_catalog()
 {
    let (root, _stub, gateway, _) = local_gateway();
    let path = root.path().join("paged");
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) =
        super::super::catalog::signed_in(&path, &account, true).await;
    let (model, stream) = crate::fixture::sample();
    let h = Harness::open(&path, OWNER, model, stream).unwrap();
    super::super::brief::wait_for_question(&h).await;
    let running = pa
        .gate
        .install(epoch.as_str().unwrap(), || Running::bind(gateway, h))
        .unwrap_or_else(|_| panic!("missing workspace"));
    let h = &running.harness;
    // Establish the active login before selecting a due second. Seed the
    // existing plans together so setup never relies on 34 fast disk commits.
    let at = Timestamp::from_second(Timestamp::now().as_second() + 3).unwrap();
    // The first key in descending order blocks on a held catalog query.
    let mut daily = reminder("z", at);
    daily.purpose = Purpose::DailyBrief;
    let mut plans = vec![daily];
    let keys = (0..33).map(|i| format!("item-{i:02}")).collect::<Vec<_>>();
    for key in &keys {
        let mut once = reminder(key, at);
        once.grace_seconds = 0;
        once.purpose = Purpose::Once {
            text: format!("核对 {key}"),
        };
        plans.push(once);
    }
    schedule::create_plans(h, plans).unwrap();
    pa.window_closed();
    let lead = at.as_millisecond() - Timestamp::now().as_millisecond();
    println!("plans_ready_before_due_ms={lead}");
    assert!(lead > 0, "setup finished after the scheduled time");
    let held = account_request(&account).await.unwrap();
    let held_ms = Timestamp::now().as_millisecond() - at.as_millisecond();
    let started = tokio::time::Instant::now();
    let mut at_two_seconds = None;
    let mut first_ms = None;
    let seen = loop {
        let view = h.snapshot().unwrap();
        let notices = view
            .messages
            .iter()
            .filter(|m| m.text.starts_with("核对 item-"))
            .count();
        if notices > 0 {
            first_ms.get_or_insert_with(|| started.elapsed().as_millis());
        }
        if started.elapsed() >= Duration::from_secs(2) {
            at_two_seconds.get_or_insert(notices);
        }
        if notices >= keys.len()
            || schedule::load(h, "item-00").unwrap().outcome
                == Some(Effect::Missed)
            || started.elapsed() >= Duration::from_secs(5)
        {
            break notices;
        }
        tokio::time::sleep(Duration::from_millis(35)).await;
    };
    let before_ms = Timestamp::now().as_millisecond() - at.as_millisecond();
    let last = schedule::load(h, "item-00").unwrap();
    println!(
        "catalog_ms={held_ms} sample_ms={before_ms} seen={seen} last_missed={} first_visible_ms={first_ms:?} after_2s={at_two_seconds:?}",
        last.outcome == Some(Effect::Missed)
    );
    let later =
        Timestamp::from_second(Timestamp::now().as_second() + 1).unwrap();
    schedule::save(h, reminder("later", later), 0).unwrap();
    let additional = tokio::time::timeout(
        Duration::from_secs(3),
        wait_for_notice(h, "later"),
    )
    .await;
    let mut cancelled = schedule::load(h, "z").unwrap();
    cancelled.plan.mode = Mode::Cancelled;
    schedule::save(h, cancelled.plan, cancelled.revision).unwrap();
    // The request must still be waiting. A peer timeout is not a pass.
    held.set_nonblocking(true).unwrap();
    assert!(
        matches!(held.peek(&mut [0; 1]), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock)
    );
    held.set_nonblocking(false).unwrap();
    super::super::catalog::catalog_reply(held, Some(1));
    assert_eq!(
        seen,
        keys.len(),
        "fixed reminders visible before releasing catalog"
    );
    assert!(
        additional.is_ok(),
        "new reminder also waited for the catalog"
    );
    let mut unique = std::collections::BTreeSet::new();
    for key in &keys {
        let id = wait_for_notice(h, key).await;
        let notice = h.notice_get(&format!("once/{key}")).unwrap().unwrap();
        assert_eq!(notice.id, id);
        assert_eq!(notice.text, format!("核对 {key}"));
        assert!(unique.insert(id));
    }
    assert_eq!(running.gateway.requests(), 0);
    println!(
        "paged_fixed={} catalog_held=true model_calls={}",
        unique.len(),
        running.gateway.requests()
    );
}
