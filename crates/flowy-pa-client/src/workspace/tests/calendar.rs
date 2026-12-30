use super::*;
use crate::due::schedule::{self, Effect, Mode, Notification, Plan, Purpose};
use jiff::Timestamp;

mod paging;

fn reminder(id: &str, at: Timestamp) -> Plan {
    let date = at.in_tz("UTC").unwrap().datetime();
    Plan {
        id: id.into(),
        purpose: Purpose::Once {
            text: "回复今天的确认邮件".into(),
        },
        mode: Mode::Active,
        start_date: date.date().to_string(),
        time: date.time().to_string(),
        time_zone: "UTC".into(),
        grace_seconds: 300,
        notify: false,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn morning_grant_wait_rechecks_the_plan_before_paid_work() {
    use crate::workspace::calendar::ActiveWork;
    use std::sync::atomic::{AtomicUsize, Ordering};
    for (mode, edited) in [
        (Mode::Cancelled, false),
        (Mode::Paused, false),
        (Mode::Active, true),
        (Mode::Active, false),
    ] {
        let (root, _stub, gateway, _) = local_gateway();
        let path = root.path().join("calendar");
        let account = TcpListener::bind("127.0.0.1:0").unwrap();
        let (pa, epoch) =
            super::catalog::signed_in(&path, &account, true).await;
        let (model, stream) = crate::fixture::sample();
        let h = Harness::open(&path, OWNER, model, stream).unwrap();
        h.submit("受控询问").unwrap();
        let source = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(task) = h
                    .snapshot()
                    .unwrap()
                    .tasks
                    .iter()
                    .find(|t| t.status == "waiting")
                {
                    break task.id.clone();
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        let created = Arc::new(AtomicUsize::new(0));
        let sent = Arc::new(AtomicUsize::new(0));
        let (jobs, calls) = (created.clone(), sent.clone());
        h.register_work_resolver(Arc::new(move |_, _, _| {
            jobs.fetch_add(1, Ordering::SeqCst);
            let calls = calls.clone();
            let result = json!([source]).to_string();
            Ok((
                crate::fixture::sample().0,
                rpi_agent::stream_fn(move |m, c, _| {
                    assert!(c.tools.is_empty());
                    calls.fetch_add(1, Ordering::SeqCst);
                    crate::fixture::reply(
                        m,
                        rpi_ai::Content::text(result.clone()),
                        None,
                    )
                }),
            ))
        }))
        .unwrap();
        let running = pa
            .gate
            .install(epoch.as_str().unwrap(), || Running::bind(gateway, h))
            .unwrap_or_else(|_| panic!("failed to bind"));
        let now: Timestamp = "2100-03-01T10:30:00Z".parse().unwrap();
        let mut plan = reminder("brief", now);
        plan.purpose = Purpose::DailyBrief;
        let saved = schedule::save(&running.harness, plan.clone(), 0).unwrap();
        let gate = pa.gate.clone();
        let active = running.clone();
        let check = tokio::task::spawn_blocking(move || {
            let work = ActiveWork {
                gate: &gate,
                running: &active,
            };
            Handle::current().block_on(schedule::check(
                &active.harness,
                &work,
                &gate.workspace,
                &saved,
                now,
                now,
            ))
        });
        let held = account_request(&account).await.unwrap();
        if mode != Mode::Active || edited {
            plan.mode = mode.clone();
            if edited {
                plan.time = "11:00:00".into();
            }
            schedule::save(&running.harness, plan, 1).unwrap();
        }
        super::catalog::catalog_reply(held, Some(1));
        check.await.unwrap().unwrap();
        let expected = mode == Mode::Active && !edited;
        if expected {
            tokio::time::timeout(Duration::from_secs(4), async {
                while sent.load(Ordering::SeqCst) == 0 {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap();
        } else {
            tokio::time::sleep(Duration::from_millis(450)).await;
        }
        let count = usize::from(expected);
        assert_eq!(
            (created.load(Ordering::SeqCst), sent.load(Ordering::SeqCst)),
            (count, count),
            "{mode:?}"
        );
        if edited || mode == Mode::Paused {
            let h = &running.harness;
            let later: Timestamp = "2100-03-01T11:00:00Z".parse().unwrap();
            let mut revised = schedule::load(h, "brief").unwrap();
            if mode == Mode::Paused {
                revised.plan.mode = Mode::Active;
                revised.plan.time = "11:00:00".into();
                revised = schedule::save(h, revised.plan, 2).unwrap();
            }
            let work = ActiveWork {
                gate: &pa.gate,
                running: &running,
            };
            // A revoked preparation has no business effect. The replacement
            // on the very same day must still be able to dispatch once.
            let action = schedule::check(
                h,
                &work,
                &pa.gate.workspace,
                &revised,
                later,
                now,
            );
            tokio::pin!(action);
            tokio::select! {
                held = account_request(&account) => {
                    super::catalog::catalog_reply(held.unwrap(), Some(1));
                    action.await.unwrap();
                }
                early = &mut action => panic!("replacement skipped authorization: {early:?}"),
            }
            tokio::time::timeout(Duration::from_secs(5), async {
                while schedule::load(h, "brief").unwrap().last.is_none() {
                    schedule::check(
                        h,
                        &work,
                        &pa.gate.workspace,
                        &revised,
                        later,
                        now,
                    )
                    .await
                    .unwrap();
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap();
            let after = schedule::load(h, "brief").unwrap();
            assert!(matches!(after.outcome, Some(Effect::Delivered { .. })));
            assert_eq!(
                schedule::check(
                    h,
                    &work,
                    &pa.gate.workspace,
                    &after,
                    later,
                    now
                )
                .await
                .unwrap(),
                schedule::Check::Idle,
            );
            assert_eq!(
                (created.load(Ordering::SeqCst), sent.load(Ordering::SeqCst)),
                (1, 1)
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn pending_restore_follows_login_not_the_dropped_window() {
    for logout in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("blocked");
        let (pa, account) = super::sources::test_pa(&path);
        let (sent, mut seen) = tokio::sync::mpsc::unbounded_channel();
        assert!(pa.on_notification(move |id| {
            sent.send(id.to_owned())
                .map(|()| true)
                .map_err(|_| "receiver closed".to_owned())
        }));
        let (model, stream) = crate::fixture::sample();
        let old = Harness::open(&path, OWNER, model, stream).unwrap();
        let mut plan = reminder("hidden", Timestamp::now());
        plan.notify = true;
        schedule::save(&old, plan, 0).unwrap();
        let epoch = confirm(&pa, &account).await;
        if logout {
            data(pa.pa_logout(request(&epoch, json!({}))).await.unwrap());
        } else {
            pa.window_closed();
        }
        drop(old);
        // Both outcomes require the login-scoped retry to have run. A quiet
        // receiver alone cannot distinguish logout from a delayed retry.
        tokio::time::timeout(
            Duration::from_secs(7),
            pa.gate.workspace.restore_checked.notified(),
        )
        .await
        .expect("the blocked workspace did not finish its login check");
        let observed =
            tokio::time::timeout(Duration::from_secs(2), seen.recv()).await;
        if logout {
            assert!(observed.is_err());
            assert!(
                Harness::read_snapshot(&path, OWNER)
                    .unwrap()
                    .messages
                    .is_empty()
            );
        } else {
            let id = observed
                .expect("hiding the window dropped a pending restoration")
                .unwrap();
            assert!(pa.gate.visible_epoch().is_none());
            let current = confirm(&pa, &account).await;
            let view = data(
                pa.pa_messages_get(request(
                    &current,
                    json!({"taskId":null,"cursor":null}),
                ))
                .await
                .unwrap(),
            );
            assert_eq!(view["items"][0]["messageId"], id);
            assert_eq!(view["items"].as_array().unwrap().len(), 1);
        }
    }
}

async fn wait_for_notice(h: &Harness, id: &str) -> String {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let saved = schedule::load(h, id).unwrap();
            if let Some(Effect::Delivered {
                message_id,
                notification: Notification::Off,
            }) = saved.outcome
            {
                return message_id;
            }
            tokio::time::sleep(Duration::from_millis(45)).await;
        }
    })
    .await
    .expect("workspace failed to wake the saved reminder")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn hidden_window_still_receives_one_due_message_without_a_model() {
    let (root, _listener, gateway, _) = local_gateway();
    let path = root.path().join("history");
    let (pa, account) = super::sources::test_pa(&path);
    let epoch = confirm(&pa, &account).await;
    let running = pa
        .gate
        .install(epoch.as_str().unwrap(), || {
            Running::open(gateway.clone(), &path)
        })
        .unwrap_or_else(|_| panic!("workspace binding failed"));
    gateway.refresh_catalog(&Default::default());
    assert!(!gateway.has_route());
    let h = &running.harness;
    let at = Timestamp::from_second(Timestamp::now().as_second() + 1).unwrap();
    schedule::save(h, reminder("reply", at), 0).unwrap();
    pa.window_closed();
    assert!(pa.gate.visible_epoch().is_none());
    let id = wait_for_notice(h, "reply").await;
    assert_eq!(h.notice_get("once/reply").unwrap().unwrap().id, id);
    let reopened = confirm(&pa, &account).await;
    assert_ne!(epoch, reopened);
    let response = data(
        pa.pa_messages_get(request(
            &reopened,
            json!({"taskId":null,"cursor":null}),
        ))
        .await
        .unwrap(),
    );
    let items = response["items"].as_array().unwrap();
    assert_eq!(
        items
            .iter()
            .filter(|m| m["text"] == "回复今天的确认邮件")
            .count(),
        1
    );
    assert_eq!(gateway.requests(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn cold_login_restores_saved_plans_without_loading_a_model_or_accepting_old_grants()
 {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("cold");
    let (mut pa, account) = super::sources::test_pa(&path);
    Arc::get_mut(&mut pa.gate).unwrap().workspace.catalog =
        |_, _| panic!("ordinary reminder retrieved a catalog");
    {
        let (model, stream) = crate::fixture::sample();
        let seed = Harness::open(&path, OWNER, model, stream).unwrap();
        schedule::save(&seed, reminder("cold", Timestamp::now()), 0).unwrap();
    }
    assert!(pa.gate.visible_epoch().is_none());
    let epoch = confirm(&pa, &account).await;
    let first = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let messages = data(
                pa.pa_messages_get(request(
                    &epoch,
                    json!({"taskId":null,"cursor":null}),
                ))
                .await
                .unwrap(),
            );
            if let Some(message) = messages["items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|m| m["text"] == "回复今天的确认邮件")
            {
                return message.clone();
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .expect("no reminder delivered after a cold login");
    let running = pa
        .gate
        .running(epoch.as_str().unwrap())
        .ok()
        .flatten()
        .unwrap();
    assert_eq!(first["origin"], "notice");
    assert!(!running.gateway.has_route());
    assert_eq!(running.gateway.requests(), 0);
    let next =
        Timestamp::from_second(Timestamp::now().as_second() + 2).unwrap();
    schedule::save(&running.harness, reminder("later", next), 0).unwrap();
    data(pa.pa_logout(request(&epoch, json!({}))).await.unwrap());
    assert!(running.gateway.is_revoked());
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(running.harness.notice_get("once/later").unwrap().is_none());
    assert_eq!(running.gateway.requests(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cold_login_with_no_plans_does_not_start_a_workspace() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("empty");
    let (pa, account) = super::sources::test_pa(&path);
    let epoch = confirm(&pa, &account).await;
    data(
        pa.pa_messages_get(request(
            &epoch,
            json!({"taskId":null,"cursor":null}),
        ))
        .await
        .unwrap(),
    );
    assert!(matches!(pa.gate.running(epoch.as_str().unwrap()), Ok(None)));
    assert!(
        !path
            .join(format!("{:x}", Sha256::digest(OWNER.as_bytes())))
            .exists()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn restored_workspace_rejects_routes_from_a_different_issuer() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("cold");
    let (pa, account) = super::sources::test_pa(&path);
    {
        let (model, stream) = crate::fixture::sample();
        let seed = Harness::open(&path, OWNER, model, stream).unwrap();
        let mut saved = reminder("paused", Timestamp::now());
        saved.mode = Mode::Paused;
        schedule::save(&seed, saved, 0).unwrap();
    }
    let epoch = confirm(&pa, &account).await;
    let active = pa
        .gate
        .running(epoch.as_str().unwrap())
        .ok()
        .flatten()
        .unwrap();
    let reply = pa
        .pa_input_submit(request(&epoch, input("没有授权不得出站")))
        .await
        .unwrap();
    assert_eq!(reply["ok"], false);
    assert!(!active.gateway.has_route());
    assert_eq!(active.gateway.requests(), 0);
    let caps = data(
        pa.pa_capabilities_get(request(&epoch, json!({"taskId":null})))
            .await
            .unwrap(),
    );
    assert_ne!(caps["features"]["text"]["state"], "available");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn saved_alert_records_system_acceptance_separately_from_delivery() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    for response in [Ok(true), Ok(false), Err("reply lost".to_owned())] {
        let expected = match &response {
            Ok(true) => Notification::Accepted,
            Ok(false) => Notification::Failed,
            Err(_) => Notification::Unknown,
        };
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("alerts");
        let (pa, account) = super::sources::test_pa(&path);
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        assert!(pa.on_notification(move |id| {
            assert!(uuid::Uuid::parse_str(id).is_ok());
            seen.fetch_add(1, Ordering::SeqCst);
            response.clone()
        }));
        assert!(
            !pa.on_notification(|_| panic!(
                "notification binding was replaced"
            ))
        );
        {
            let (model, stream) = crate::fixture::sample();
            let seed = Harness::open(&path, OWNER, model, stream).unwrap();
            let mut plan = reminder("alert", Timestamp::now());
            plan.notify = true;
            schedule::save(&seed, plan, 0).unwrap();
        }
        let epoch = confirm(&pa, &account).await;
        let running = pa
            .gate
            .running(epoch.as_str().unwrap())
            .ok()
            .flatten()
            .unwrap();
        let h = &running.harness;
        let effect = tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                // The message is already visible while the alert is in flight.
                if calls.load(Ordering::SeqCst) > 0
                    && let Some(outcome) =
                        schedule::load(h, "alert").unwrap().outcome
                    && (expected == Notification::Unknown
                        || !matches!(
                            &outcome,
                            Effect::Delivered {
                                notification: Notification::Unknown,
                                ..
                            }
                        ))
                {
                    return outcome;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap();
        let note = h.notice_get("once/alert").unwrap().unwrap();
        assert_eq!(
            effect,
            Effect::Delivered {
                message_id: note.id,
                notification: expected
            }
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(running.gateway.requests(), 0);
        assert_eq!(note.text, "回复今天的确认邮件");
    }
}
