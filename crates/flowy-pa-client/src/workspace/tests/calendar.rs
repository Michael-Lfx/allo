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
            let result=source.clone();
            Ok((
                crate::fixture::sample().0,
                rpi_agent::stream_fn(move |m, c, _| {
                    assert_eq!(c.tools.len(),1);
                    assert_eq!(c.tools[0].name,"brief_publish");
                    let Some(rpi_ai::Message::User(message))=c.messages.last() else{panic!("expected candidates")};
                    let rpi_ai::UserContent::Text(body)=&message.content else{panic!("expected text")};
                    let choices:serde_json::Value=serde_json::from_str(body).unwrap();
                    let item=&choices[0];
                    assert_eq!(item["id"],result);
                    let args=json!({"text":"请查看[尚未答复的问题](item:1)。","items":[{"id":result,"fingerprint":item["fingerprint"]}]});
                    calls.fetch_add(1, Ordering::SeqCst);
                    crate::fixture::reply(
                        m,
                        rpi_ai::Content::tool_call("publish","brief_publish",args),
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

fn utc_zone() -> jiff::tz::TimeZone {
    jiff::tz::TimeZone::get("UTC").unwrap()
}

fn fixed_ts(raw: &str) -> Timestamp {
    raw.parse().unwrap()
}

fn daily_spec(at: &str, brief: &str) -> flowy_pa_harness::TaskScheduleSpec {
    flowy_pa_harness::TaskScheduleSpec {
        at: at.into(),
        tzid: Some("UTC".into()),
        days: None,
        brief: Some(brief.into()),
        report: Some("when_it_matters".into()),
    }
}

fn assert_no_account_request(account: &TcpListener) {
    account.set_nonblocking(true).unwrap();
    let err = account.accept().unwrap_err();
    account.set_nonblocking(false).unwrap();
    assert_eq!(
        err.kind(),
        std::io::ErrorKind::WouldBlock,
        "unexpected account/catalog network call"
    );
}

async fn wait_task_state(
    h: &Harness,
    task_id: &str,
    status: &str,
    min_revision: u64,
) {
    if status != "done" {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(t) = h
                    .snapshot()
                    .unwrap()
                    .tasks
                    .into_iter()
                    .find(|t| t.id == task_id)
                    && t.status == status
                    && t.revision >= min_revision
                    && (status != "done" || t.received == t.revision)
                {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!("task {task_id} did not reach {status} rev>={min_revision}")
        });
        return;
    }

    let started = tokio::time::Instant::now();
    let (received_ms, receipt_status) =
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(t) = h
                    .snapshot()
                    .unwrap()
                    .tasks
                    .into_iter()
                    .find(|t| t.id == task_id)
                {
                    assert!(
                        t.revision <= min_revision,
                        "target rev {min_revision} superseded by rev {} (repeat execution)",
                        t.revision
                    );
                    assert!(
                        matches!(
                            t.status.as_str(),
                            "queued" | "running" | "pending_report" | "done"
                        ),
                        "target rev {min_revision} hit status {} (rev {}, received {})",
                        t.status,
                        t.revision,
                        t.received
                    );
                    if t.revision >= min_revision && t.received == t.revision {
                        break (started.elapsed().as_millis(), t.status);
                    }
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap_or_else(|_| {
            panic!("target rev {min_revision} not received within 5000 ms")
        });

    // One 10s batch interval plus the original 5s margin.
    let done_ms = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if let Some(t) = h
                .snapshot()
                .unwrap()
                .tasks
                .into_iter()
                .find(|t| t.id == task_id)
            {
                assert_eq!(
                    t.revision, min_revision,
                    "target rev {min_revision} changed to {} while awaiting done",
                    t.revision
                );
                if t.status == "done" && t.received == t.revision {
                    break started.elapsed().as_millis();
                }
                assert!(
                    matches!(t.status.as_str(), "running" | "pending_report"),
                    "target rev {min_revision} unexpected status {} (received {})",
                    t.status,
                    t.received
                );
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!("target rev {min_revision} not done within 15000 ms")
    });

    println!(
        "calendar_done_obs target_revision={min_revision} received_ms={received_ms} receipt_status={receipt_status} done_ms={done_ms}"
    );
}

async fn wait_due_ready(h: &Harness, at: Timestamp, tz: &jiff::tz::TimeZone) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if !h.due_authorized_tasks(at, tz).unwrap().is_empty() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("task did not become ready for next scheduled run");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn recurring_task_requires_explicit_grant_and_runs_once_per_local_day() {
    use crate::workspace::{
        calendar::tick_recurring_tasks,
        plans::reminders::authorize_task_schedule,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    let (root, _stub, gateway, _) = local_gateway();
    let path = root.path().join("recurring");
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) = super::catalog::signed_in(&path, &account, true).await;
    let (model, stream) = crate::fixture::sample();
    let h = Harness::open(&path, OWNER, model, stream).unwrap();
    let work_calls = Arc::new(AtomicUsize::new(0));
    let calls = work_calls.clone();
    h.register_work_resolver(Arc::new(move |_, _, _| {
        calls.fetch_add(1, Ordering::SeqCst);
        Ok(crate::fixture::sample())
    }))
    .unwrap();
    let running = pa
        .gate
        .install(epoch.as_str().unwrap(), || Running::bind(gateway, h))
        .unwrap_or_else(|_| panic!("failed to bind"));
    let h = &running.harness;
    let utc = utc_zone();

    // Create one completed Main-owned task.
    h.submit("SQLite").unwrap();
    let tid =
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(t) =
                    h.snapshot().unwrap().tasks.into_iter().find(|t| {
                        t.status == "done" && t.received == t.revision
                    })
                {
                    break t.id;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
    assert_eq!(work_calls.load(Ordering::SeqCst), 1);
    let initial_user_msgs = h
        .snapshot()
        .unwrap()
        .messages
        .iter()
        .filter(|m| m.origin == "user")
        .count();
    assert_eq!(initial_user_msgs, 1);

    // Morning brief is enabled by default, yet MUST NOT authorize recurring tasks.
    assert!(crate::due::enabled(h).unwrap());
    let v1 = h
        .set_task_schedule(
            &tid,
            Some(&daily_spec("09:00", "绝密周期巡检指令")),
            false,
            fixed_ts("2100-04-06T08:00:00Z"),
            &utc,
        )
        .unwrap();
    assert_eq!(v1, 1);

    // Unauthorized task: zero catalog fetch, zero dispatch.
    let gate = pa.gate.clone();
    let active = running.clone();
    let utc_run = utc.clone();
    let count = tokio::task::spawn_blocking(move || {
        tick_recurring_tasks(
            &gate,
            &active,
            fixed_ts("2100-04-06T09:00:00Z"),
            &utc_run,
        )
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(count, 0);
    assert_no_account_request(&account);
    assert_eq!(work_calls.load(Ordering::SeqCst), 1);

    // Explicitly authorize this task + version; disabling morning brief must NOT block it.
    let grant = authorize_task_schedule(&pa.gate, &running, &tid, v1)
        .unwrap_or_else(|_| panic!("failed to authorize recurring schedule"));
    assert!(!format!("{grant:?}").contains("test-auth-key"));
    assert!(!format!("{grant:?}").contains("local-workspace"));
    crate::due::set_enabled(h, false).unwrap();

    // Not yet due: zero catalog fetch, zero dispatch.
    let gate = pa.gate.clone();
    let active = running.clone();
    let utc_run = utc.clone();
    let before = tokio::task::spawn_blocking(move || {
        tick_recurring_tasks(
            &gate,
            &active,
            fixed_ts("2100-04-06T08:59:59Z"),
            &utc_run,
        )
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(before, 0);
    assert_no_account_request(&account);

    // Due on Day 1: single fresh catalog check, single wake on SAME original task.
    let gate = pa.gate.clone();
    let active = running.clone();
    let utc_run = utc.clone();
    let day1 = tokio::task::spawn_blocking(move || {
        tick_recurring_tasks(
            &gate,
            &active,
            fixed_ts("2100-04-06T09:00:00Z"),
            &utc_run,
        )
    });
    super::catalog::catalog_reply(
        account_request(&account).await.unwrap(),
        Some(1),
    );
    assert_eq!(day1.await.unwrap().unwrap(), 1);
    wait_task_state(h, &tid, "done", 2).await;
    assert_eq!(work_calls.load(Ordering::SeqCst), 2);
    let snap = h.snapshot().unwrap();
    assert_eq!(snap.tasks.len(), 1);
    assert_eq!(snap.tasks[0].requests.len(), 1);
    assert_eq!(
        snap.messages.iter().filter(|m| m.origin == "user").count(),
        initial_user_msgs
    );
    assert!(
        !serde_json::to_string(&snap)
            .unwrap()
            .contains("绝密周期巡检指令")
    );

    // Same local day later: zero catalog fetch, zero second run.
    let gate = pa.gate.clone();
    let active = running.clone();
    let utc_run = utc.clone();
    assert_eq!(
        tokio::task::spawn_blocking(move || {
            tick_recurring_tasks(
                &gate,
                &active,
                fixed_ts("2100-04-06T12:00:00Z"),
                &utc_run,
            )
        })
        .await
        .unwrap()
        .unwrap(),
        0
    );
    assert_no_account_request(&account);

    // Offline gap (04-07..04-09): before 04-10 09:00 must NOT replay missed days.
    let gate = pa.gate.clone();
    let active = running.clone();
    let utc_run = utc.clone();
    assert_eq!(
        tokio::task::spawn_blocking(move || {
            tick_recurring_tasks(
                &gate,
                &active,
                fixed_ts("2100-04-10T08:30:00Z"),
                &utc_run,
            )
        })
        .await
        .unwrap()
        .unwrap(),
        0
    );
    assert_no_account_request(&account);

    // Due on 04-10 under the same policy version: runs once for 04-10.
    wait_due_ready(h, fixed_ts("2100-04-10T10:30:00Z"), &utc).await;
    let gate = pa.gate.clone();
    let active = running.clone();
    let utc_run = utc.clone();
    let day_gap = tokio::task::spawn_blocking(move || {
        tick_recurring_tasks(
            &gate,
            &active,
            fixed_ts("2100-04-10T10:30:00Z"),
            &utc_run,
        )
    });
    super::catalog::catalog_reply(
        account_request(&account).await.unwrap(),
        Some(1),
    );
    assert_eq!(day_gap.await.unwrap().unwrap(), 1);
    wait_task_state(h, &tid, "done", 3).await;
    assert_eq!(work_calls.load(Ordering::SeqCst), 3);

    // Editing the schedule bumps policy_version and invalidates the old v1 grant.
    let v_new = h
        .set_task_schedule(
            &tid,
            Some(&daily_spec("09:00", "修改后的周期指令")),
            false,
            fixed_ts("2100-04-10T12:00:00Z"),
            &utc,
        )
        .unwrap();
    assert!(v_new > v1);
    let gate = pa.gate.clone();
    let active = running.clone();
    let utc_run = utc.clone();
    assert_eq!(
        tokio::task::spawn_blocking(move || {
            tick_recurring_tasks(
                &gate,
                &active,
                fixed_ts("2100-04-11T09:00:00Z"),
                &utc_run,
            )
        })
        .await
        .unwrap()
        .unwrap(),
        0
    );
    assert_no_account_request(&account);
    assert_eq!(work_calls.load(Ordering::SeqCst), 3);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn recurring_task_distinguishes_schedule_wait_from_manual_pause_and_blocks_inactive_states()
 {
    use crate::workspace::{
        calendar::tick_recurring_tasks,
        plans::reminders::authorize_task_schedule,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    let (root, _stub, gateway, _) = local_gateway();
    let path = root.path().join("states");
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) = super::catalog::signed_in(&path, &account, true).await;
    let hold = Arc::new(tokio::sync::Notify::new());
    let (model, stream) = crate::fixture::controlled(Some(hold.clone()), None);
    let h = Harness::open(&path, OWNER, model, stream).unwrap();
    let work_calls = Arc::new(AtomicUsize::new(0));
    let calls = work_calls.clone();
    let hold_work = hold.clone();
    h.register_work_resolver(Arc::new(move |_, _, _| {
        calls.fetch_add(1, Ordering::SeqCst);
        Ok(crate::fixture::controlled(Some(hold_work.clone()), None))
    }))
    .unwrap();
    let running = pa
        .gate
        .install(epoch.as_str().unwrap(), || Running::bind(gateway, h))
        .unwrap_or_else(|_| panic!("failed to bind"));
    let h = &running.harness;
    let utc = utc_zone();

    // 1. Waiting-for-schedule task keeps IPC state "paused" and wakes when due + authorized.
    h.submit("SQLite").unwrap();
    let wait_tid =
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(t) =
                    h.snapshot().unwrap().tasks.into_iter().find(|t| {
                        t.status == "done" && t.received == t.revision
                    })
                {
                    break t.id;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
    let wait_ver = h
        .set_task_schedule(
            &wait_tid,
            Some(&daily_spec("09:00", "等待计划首轮")),
            true,
            fixed_ts("2100-04-06T08:00:00Z"),
            &utc,
        )
        .unwrap();
    let ipc_view = data(
        pa.pa_snapshot_get(request(&epoch, json!({})))
            .await
            .unwrap(),
    );
    let wait_row = ipc_view["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["taskId"] == wait_tid)
        .unwrap();
    assert_eq!(wait_row["state"], "paused");
    authorize_task_schedule(&pa.gate, &running, &wait_tid, wait_ver)
        .unwrap_or_else(|_| panic!("authorize wait_tid failed"));

    let gate = pa.gate.clone();
    let active = running.clone();
    let utc_run = utc.clone();
    let wake = tokio::task::spawn_blocking(move || {
        tick_recurring_tasks(
            &gate,
            &active,
            fixed_ts("2100-04-06T09:00:00Z"),
            &utc_run,
        )
    });
    super::catalog::catalog_reply(
        account_request(&account).await.unwrap(),
        Some(1),
    );
    assert_eq!(wake.await.unwrap().unwrap(), 1);
    wait_task_state(h, &wait_tid, "done", 2).await;
    wait_due_ready(h, fixed_ts("2100-04-07T09:00:00Z"), &utc).await;

    // 2. Manually paused task MUST NEVER wake (nor be flipped to schedule-wait) and triggers 0 catalog calls.
    h.submit("受控改稿").unwrap();
    let paused_tid = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(t) = h
                .snapshot()
                .unwrap()
                .tasks
                .into_iter()
                .find(|t| t.id != wait_tid && t.status == "running")
            {
                break t.id;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    data(
        pa.pa_input_submit(request(
            &epoch,
            json!({
                "inputId": key(),
                "taskId": paused_tid,
                "expectedRevision": "1",
                "kind": "pause",
                "text": "",
                "uploadIds": [],
                "waitId": null
            }),
        ))
        .await
        .unwrap(),
    );
    wait_task_state(h, &paused_tid, "paused", 1).await;
    hold.notify_waiters();
    assert!(
        h.set_task_schedule(
            &paused_tid,
            Some(&daily_spec("09:00", "手动暂停不可强转")),
            true,
            fixed_ts("2100-04-06T08:00:00Z"),
            &utc,
        )
        .is_err()
    );
    let paused_ver = h
        .set_task_schedule(
            &paused_tid,
            Some(&daily_spec("09:00", "手动暂停计划")),
            false,
            fixed_ts("2100-04-06T08:00:00Z"),
            &utc,
        )
        .unwrap();
    authorize_task_schedule(&pa.gate, &running, &paused_tid, paused_ver)
        .unwrap_or_else(|_| panic!("authorize paused_tid failed"));

    // 3. Waiting-for-question task MUST NEVER wake and triggers 0 catalog calls.
    h.submit("受控询问").unwrap();
    let question_tid = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(t) = h
                .snapshot()
                .unwrap()
                .tasks
                .into_iter()
                .find(|t| t.status == "waiting")
            {
                break t.id;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let question_ver = h
        .set_task_schedule(
            &question_tid,
            Some(&daily_spec("09:00", "提问中不可唤醒")),
            false,
            fixed_ts("2100-04-06T08:00:00Z"),
            &utc,
        )
        .unwrap();
    authorize_task_schedule(&pa.gate, &running, &question_tid, question_ver)
        .unwrap_or_else(|_| panic!("authorize question_tid failed"));

    // 4. Stopping a scheduled task clears its schedule and blocks re-scheduling.
    let stop_ver = h
        .set_task_schedule(
            &wait_tid,
            Some(&daily_spec("09:00", "待停用周期任务")),
            true,
            fixed_ts("2100-04-06T12:00:00Z"),
            &utc,
        )
        .unwrap();
    authorize_task_schedule(&pa.gate, &running, &wait_tid, stop_ver)
        .unwrap_or_else(|_| panic!("authorize stop target failed"));
    data(
        pa.pa_input_submit(request(
            &epoch,
            json!({
                "inputId": key(),
                "taskId": wait_tid,
                "expectedRevision": "2",
                "kind": "stop",
                "text": "",
                "uploadIds": [],
                "waitId": null
            }),
        ))
        .await
        .unwrap(),
    );
    wait_task_state(h, &wait_tid, "stopped", 2).await;
    assert!(
        h.set_task_schedule(
            &wait_tid,
            Some(&daily_spec("09:00", "已停不可再设")),
            false,
            fixed_ts("2100-04-06T12:05:00Z"),
            &utc,
        )
        .is_err()
    );

    let calls_before = work_calls.load(Ordering::SeqCst);
    let gate = pa.gate.clone();
    let active = running.clone();
    let utc_run = utc.clone();
    let blocked = tokio::task::spawn_blocking(move || {
        tick_recurring_tasks(
            &gate,
            &active,
            fixed_ts("2100-04-07T09:00:00Z"),
            &utc_run,
        )
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(blocked, 0);
    assert_no_account_request(&account);
    assert_eq!(work_calls.load(Ordering::SeqCst), calls_before);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn recurring_task_rechecks_auth_across_catalog_wait_and_prevents_concurrent_replay()
 {
    use crate::workspace::{
        calendar::tick_recurring_tasks,
        plans::reminders::{authorize_task_schedule, revoke_task_schedule},
    };
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    let utc = utc_zone();

    // Part 1: revoke / edit / logout / denied catalog mid-flight -> zero dispatch.
    for case in ["revoke", "edit", "logout", "denied_catalog"] {
        let (root, _stub, gateway, _) = local_gateway();
        let path = root.path().join(case);
        let account = TcpListener::bind("127.0.0.1:0").unwrap();
        let (pa, epoch) =
            super::catalog::signed_in(&path, &account, true).await;
        let (model, stream) = crate::fixture::sample();
        let h = Harness::open(&path, OWNER, model, stream).unwrap();
        let work_calls = Arc::new(AtomicUsize::new(0));
        let calls = work_calls.clone();
        h.register_work_resolver(Arc::new(move |_, _, _| {
            calls.fetch_add(1, Ordering::SeqCst);
            Ok(crate::fixture::sample())
        }))
        .unwrap();
        let running = pa
            .gate
            .install(epoch.as_str().unwrap(), || Running::bind(gateway, h))
            .unwrap_or_else(|_| panic!("failed to bind {case}"));
        let h = &running.harness;
        h.submit("SQLite").unwrap();
        let tid = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(t) =
                    h.snapshot().unwrap().tasks.into_iter().find(|t| {
                        t.status == "done" && t.received == t.revision
                    })
                {
                    break t.id;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        let ver = h
            .set_task_schedule(
                &tid,
                Some(&daily_spec("09:00", "中途失效检验")),
                false,
                fixed_ts("2100-04-06T08:00:00Z"),
                &utc,
            )
            .unwrap();
        authorize_task_schedule(&pa.gate, &running, &tid, ver)
            .unwrap_or_else(|_| panic!("authorize failed for {case}"));

        let gate = pa.gate.clone();
        let active = running.clone();
        let utc_run = utc.clone();
        let tick = tokio::task::spawn_blocking(move || {
            tick_recurring_tasks(
                &gate,
                &active,
                fixed_ts("2100-04-06T09:00:00Z"),
                &utc_run,
            )
        });
        let held = account_request(&account).await.unwrap();
        let tier = match case {
            "revoke" => {
                revoke_task_schedule(&running, &tid)
                    .unwrap_or_else(|_| panic!("revoke failed"));
                Some(1)
            }
            "edit" => {
                h.set_task_schedule(
                    &tid,
                    Some(&daily_spec("10:00", "中途篡改计划")),
                    false,
                    fixed_ts("2100-04-06T08:30:00Z"),
                    &utc,
                )
                .unwrap();
                Some(1)
            }
            "logout" => {
                data(pa.pa_logout(request(&epoch, json!({}))).await.unwrap());
                Some(1)
            }
            "denied_catalog" => Some(0),
            _ => unreachable!(),
        };
        super::catalog::catalog_reply(held, tier);
        assert_eq!(tick.await.unwrap().unwrap(), 0, "{case}");
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(work_calls.load(Ordering::SeqCst), 1, "{case}");
        assert_eq!(h.snapshot().unwrap().tasks[0].revision, 1, "{case}");
    }

    // Part 2: hidden window + concurrent ticks -> at most 1 dispatch; re-login
    // creates a new login generation so the prior grant cannot carry over.
    let (root, _stub, gateway, _) = local_gateway();
    let path = root.path().join("concurrent");
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) = super::catalog::signed_in(&path, &account, true).await;
    let (model, stream) = crate::fixture::sample();
    let h = Harness::open(&path, OWNER, model, stream).unwrap();
    let work_calls = Arc::new(AtomicUsize::new(0));
    let calls = work_calls.clone();
    h.register_work_resolver(Arc::new(move |_, _, _| {
        calls.fetch_add(1, Ordering::SeqCst);
        Ok(crate::fixture::sample())
    }))
    .unwrap();
    let running = pa
        .gate
        .install(epoch.as_str().unwrap(), || Running::bind(gateway, h))
        .unwrap_or_else(|_| panic!("failed to bind concurrent"));
    let h = &running.harness;
    h.submit("SQLite").unwrap();
    let tid =
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Some(t) =
                    h.snapshot().unwrap().tasks.into_iter().find(|t| {
                        t.status == "done" && t.received == t.revision
                    })
                {
                    break t.id;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
    let ver = h
        .set_task_schedule(
            &tid,
            Some(&daily_spec("09:00", "并发不重发")),
            false,
            fixed_ts("2100-04-06T08:00:00Z"),
            &utc,
        )
        .unwrap();
    authorize_task_schedule(&pa.gate, &running, &tid, ver)
        .unwrap_or_else(|_| panic!("authorize concurrent failed"));

    // Window hidden: background session keeps working, concurrent ticks claim once.
    pa.window_closed();
    assert!(pa.gate.visible_epoch().is_none());

    let done = Arc::new(AtomicBool::new(false));
    let done_ref = done.clone();
    let server = account.try_clone().unwrap();
    let responder = tokio::task::spawn_blocking(move || {
        server.set_nonblocking(true).unwrap();
        while !done_ref.load(Ordering::Acquire) {
            match server.accept() {
                Ok((sock, _)) => {
                    sock.set_nonblocking(false).unwrap();
                    sock.set_read_timeout(Some(Duration::from_secs(4)))
                        .unwrap();
                    flowy_http::test_support::drain_request(&sock).unwrap();
                    super::catalog::catalog_reply(sock, Some(1));
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(_) => break,
            }
        }
    });
    let t1 = {
        let gate = pa.gate.clone();
        let active = running.clone();
        let utc_run = utc.clone();
        tokio::task::spawn_blocking(move || {
            tick_recurring_tasks(
                &gate,
                &active,
                fixed_ts("2100-04-06T09:00:00Z"),
                &utc_run,
            )
        })
    };
    let t2 = {
        let gate = pa.gate.clone();
        let active = running.clone();
        let utc_run = utc.clone();
        tokio::task::spawn_blocking(move || {
            tick_recurring_tasks(
                &gate,
                &active,
                fixed_ts("2100-04-06T09:00:00Z"),
                &utc_run,
            )
        })
    };
    let (r1, r2) = (t1.await.unwrap().unwrap(), t2.await.unwrap().unwrap());
    done.store(true, Ordering::Release);
    responder.await.unwrap();
    assert_eq!(r1 + r2, 1);
    wait_task_state(h, &tid, "done", 2).await;
    assert_eq!(work_calls.load(Ordering::SeqCst), 2);
    assert_eq!(h.snapshot().unwrap().tasks[0].requests.len(), 1);

    // Log out and re-login (new generation) on the same DB: old grant MUST NOT carry over.
    let reopen_epoch = confirm(&pa, &account).await;
    data(
        pa.pa_logout(request(&reopen_epoch, json!({})))
            .await
            .unwrap(),
    );
    drop(running);

    pa.gate
        .store
        .save(&Session {
            access_token: "test-auth-key".into(),
            email: "test@example.test".into(),
            user_id: Some(1),
            display_name: "Synthetic".into(),
        })
        .unwrap();
    let fresh_epoch = confirm(&pa, &account).await;
    let (_root2, _stub2, gateway2, _) = local_gateway();
    let h2 = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let (m, s) = crate::fixture::sample();
            if let Ok(opened) = Harness::open(&path, OWNER, m, s) {
                break opened;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .unwrap();
    let running2 = pa
        .gate
        .install(fresh_epoch.as_str().unwrap(), || {
            Running::bind(gateway2, h2)
        })
        .unwrap_or_else(|_| panic!("failed to rebind"));
    let gate = pa.gate.clone();
    let active = running2.clone();
    let utc_run = utc.clone();
    assert_eq!(
        tokio::task::spawn_blocking(move || {
            tick_recurring_tasks(
                &gate,
                &active,
                fixed_ts("2100-04-07T09:00:00Z"),
                &utc_run,
            )
        })
        .await
        .unwrap()
        .unwrap(),
        0
    );
    assert_no_account_request(&account);
    // Re-authorizing under the new login generation re-enables screening.
    authorize_task_schedule(&pa.gate, &running2, &tid, ver)
        .unwrap_or_else(|_| panic!("re-authorize failed"));
    assert_eq!(
        running2
            .harness
            .due_authorized_tasks(fixed_ts("2100-04-07T09:00:00Z"), &utc)
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn installing_the_desktop_check_prompt_does_not_reenter_session_lock() {
    let (root, _listener, gateway, _) = local_gateway();
    let path = root.path().join("check-prompt");
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) = super::catalog::signed_in(&path, &account, true).await;
    assert!(pa.on_watch_confirm(|_, _, _| panic!("attaching must not prompt")));
    let (m, s) = crate::fixture::sample();
    let h = Harness::open(&path, OWNER, m, s).unwrap();
    let (sent, done) = std::sync::mpsc::channel();
    let rt = tokio::runtime::Handle::current();
    let gate = pa.gate.clone();
    let worker = std::thread::spawn(move || {
        let _rt = rt.enter();
        let result =
            gate.install(epoch.as_str().unwrap(), || Running::bind(gateway, h));
        let _ = sent.send(result.is_ok());
    });
    assert_eq!(done.recv_timeout(Duration::from_secs(3)), Ok(true));
    worker.join().unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn schedule_saved_in_main_uses_the_installed_host_for_independent_consent()
 {
    use rpi_ai::{Content, Message};
    use std::sync::atomic::{AtomicUsize, Ordering};
    for approve in [false, true] {
        let (root, _listener, gateway, _) = local_gateway();
        let path = root.path().join("consent");
        let account = TcpListener::bind("127.0.0.1:0").unwrap();
        let (pa, epoch) =
            super::catalog::signed_in(&path, &account, true).await;
        let count = Arc::new(AtomicUsize::new(0));
        let recorded = count.clone();
        assert!(pa.on_watch_confirm(move |_, target, details| {
            assert!(target.contains("周期任务"));
            assert!(
                details.contains("巡检")
                    && details.contains("09:00")
                    && details.contains("UTC")
            );
            recorded.fetch_add(1, Ordering::SeqCst);
            approve
        }));
        let stream = rpi_agent::stream_fn(move |m, c, _| {
            let action = match c.messages.last() {
                Some(Message::ToolResult(t)) if t.tool_name == "chat_start" => {
                    let body: serde_json::Value = serde_json::from_str(
                        &Content::text_only(&t.content, ""),
                    )
                    .unwrap();
                    assert_eq!(body["executionAuthorized"], approve, "{body}");
                    Content::tool_call(
                        "ack",
                        "say",
                        serde_json::json!({"text":"已保存"}),
                    )
                }
                Some(Message::ToolResult(_)) => Content::text(""),
                _ => Content::tool_call(
                    "new",
                    "chat_start",
                    serde_json::json!({"title":"巡检","brief":"检查本地资料","depth":"standard","schedule":{"at":"09:00","tzid":"UTC","brief":"巡检"}}),
                ),
            };
            crate::fixture::reply(m, action, None)
        });
        let h = Harness::open(&path, OWNER, crate::fixture::sample().0, stream)
            .unwrap();
        let running = pa
            .gate
            .install(epoch.as_str().unwrap(), || Running::bind(gateway, h))
            .unwrap_or_else(|_| panic!("bind"));
        let h = &running.harness;
        let key = h.submit("每天 UTC 09:00 巡检本地资料").unwrap();
        for _ in 0..200 {
            if h.snapshot()
                .unwrap()
                .messages
                .iter()
                .any(|m| m.id == key && m.status == "done")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert_eq!(count.load(Ordering::SeqCst), 1);
        let snap = h.snapshot().unwrap();
        assert_eq!(snap.tasks.len(), 1);
        assert_eq!(snap.tasks[0].status, "paused");
        assert_eq!(snap.tasks[0].received, 0);
        assert_eq!(snap.messages[0].status, "done");
        let due = || {
            h.due_authorized_tasks(
                fixed_ts("2100-04-06T09:00:00Z"),
                &utc_zone(),
            )
            .unwrap()
        };
        assert_eq!(due().len(), usize::from(approve));
        h.set_task_schedule(
            &snap.tasks[0].id,
            Some(&daily_spec("08:00", "new")),
            true,
            fixed_ts("2100-04-06T07:00:00Z"),
            &utc_zone(),
        )
        .unwrap();
        assert!(due().is_empty(), "edited policy borrowed previous grant");
        assert_eq!(count.load(Ordering::SeqCst), 1);
        assert_no_account_request(&account);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn offline_command_requires_current_approval_and_receives_no_paths() {
    use rpi_ai::{Content, Message};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    for (request, confirm, retain) in [
        ("date -u", true, false),
        ("date -u", false, true),
        ("date -u", true, true),
        ("date -u; printenv", true, true),
    ] {
        let root = tempfile::tempdir().unwrap();
        let active = Arc::new(AtomicBool::new(true));
        let confirmed = Arc::new(AtomicUsize::new(0));
        let started = Arc::new(AtomicUsize::new(0));
        let state = active.clone();
        let requests = confirmed.clone();
        let count = started.clone();
        let current = active.clone();
        let ok = request == "date -u" && confirm && retain;
        let stream = rpi_agent::stream_fn(move |m, c, _| {
            let action = match c.messages.last() {
                Some(Message::ToolResult(t)) if t.tool_name == "Bash" => {
                    let out = Content::text_only(&t.content, "");
                    assert_eq!(out.contains("15:04 UTC"), ok, "{out}");
                    Content::tool_call(
                        "answer",
                        "say",
                        json!({"text":if ok{"checked"}else{"unavailable"}}),
                    )
                }
                Some(Message::ToolResult(_)) => Content::text(""),
                _ => {
                    assert!(c.tools.iter().any(|t| t.name == "Bash"));
                    Content::tool_call(
                        "inspect",
                        "Bash",
                        json!({"command":request}),
                    )
                }
            };
            crate::fixture::reply(m, action, None)
        });
        let h = Harness::open(
            root.path(),
            OWNER,
            crate::fixture::sample().0,
            stream,
        )
        .unwrap();
        h.register_command_host(flowy_pa_harness::CommandHost {
            confirm: Arc::new(move |_, command| {
                assert_eq!(command, "date -u");
                requests.fetch_add(1, Ordering::SeqCst);
                state.store(retain, Ordering::Release);
                confirm
            }),
            active: Arc::new(move || current.load(Ordering::Acquire)),
            run: Arc::new(move |program, input| {
                assert_eq!(program, "date -u");
                assert!(input.is_empty());
                count.fetch_add(1, Ordering::SeqCst);
                Ok("15:04 UTC".into())
            }),
        })
        .unwrap();
        let key = h.submit("check the date").unwrap();
        for _ in 0..100 {
            if !matches!(
                h.snapshot().unwrap().messages[0].status.as_str(),
                "queued" | "running"
            ) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let snap = h.snapshot().unwrap();
        assert!(
            snap.messages
                .iter()
                .any(|m| m.reply_to.as_ref() == Some(&key)
                    && m.text == if ok { "checked" } else { "unavailable" })
        );
        assert_eq!(
            confirmed.load(Ordering::SeqCst),
            usize::from(request == "date -u")
        );
        assert_eq!(started.load(Ordering::SeqCst), usize::from(ok));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn chat_host_card_fallback_and_receipt_are_bound_to_the_visible_epoch() {
    use rpi_ai::{Content, Message};
    let (root, _listener, gateway, _) = local_gateway();
    let path = root.path().join("chat-host");
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) = super::catalog::signed_in(&path, &account, true).await;
    let seen = Arc::new(std::sync::Mutex::new(vec![]));
    let output = seen.clone();
    let want = epoch.clone();
    assert!(pa.on_chat_host(crate::ipc::ChatHost {
        reactions: true,
        topic_folder: Some(Arc::new(|_, _| false)),
        present: Some(Arc::new(move |id, card| {
            assert_eq!(want, id);
            output.lock().unwrap().push(card.message_id.clone());
            Ok(card.message_id.clone())
        })),
        ..Default::default()
    }));
    let turns = std::sync::atomic::AtomicUsize::new(0);
    let stream = rpi_agent::stream_fn(move |m, c, _| {
        let action = match c.messages.last() {
            Some(Message::ToolResult(t)) => {
                let result = Content::text_only(&t.content, "");
                if result.contains("chatId") {
                    Content::tool_call(
                        "ack",
                        "say",
                        json!({"text":"话题已创建"}),
                    )
                } else if result.contains("messageId")
                    || result.contains("posted")
                {
                    Content::text("done")
                } else {
                    assert!(
                        result.contains("Invalid display card"),
                        "{result}"
                    );
                    Content::tool_call(
                        "short",
                        "show_card",
                        json!({"text":"items 3","ui":{"components":[{"component":"Stat","id":"root","label":"items","value":3}]}}),
                    )
                }
            }
            _ => {
                match turns.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
                    0 => {}
                    1 => {
                        return crate::fixture::reply(
                            m,
                            Content::tool_call(
                                "topic",
                                "topic_start",
                                json!({"name":"项目"}),
                            ),
                            None,
                        );
                    }
                    _ => {
                        return crate::fixture::reply(
                            m,
                            Content::tool_call(
                                "respond",
                                "say",
                                json!({"text":"仅本话题"}),
                            ),
                            None,
                        );
                    }
                }
                assert!(c.tools.iter().any(|t| t.name == "topic_start"));
                assert!(!c.tools.iter().any(|t| t.name == "propose_routine"));
                Content::tool_call(
                    "long",
                    "show_card",
                    json!({"text":"x".repeat(2001),"ui":{"components":[{"component":"Text","id":"root","text":"x"}]}}),
                )
            }
        };
        crate::fixture::reply(m, action, None)
    });
    let h = Harness::open(&path, OWNER, crate::fixture::sample().0, stream)
        .unwrap();
    let running = pa
        .gate
        .install(epoch.as_str().unwrap(), || Running::bind(gateway, h))
        .unwrap_or_else(|_| panic!("bind"));
    let h = &running.harness;
    let key = h.submit("比较").unwrap();
    for _ in 0..300 {
        if h.snapshot()
            .unwrap()
            .messages
            .iter()
            .any(|m| m.id == key && m.status == "done")
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let snap = h.snapshot().unwrap();
    assert_eq!(snap.messages[0].status, "done");
    assert_eq!(snap.messages.len(), 2);
    assert_eq!(*seen.lock().unwrap(), vec![snap.messages[1].id.clone()]);
    let e = epoch.as_str().unwrap();
    let card_id = &snap.messages[1].id;
    let card = pa.host_decoration(e, "main", card_id).unwrap().unwrap();
    assert_eq!(card["type"], "widget");
    assert!(card.get("toolUseId").is_none());
    assert_eq!(pa.host_topics(e).unwrap().len(), 1);
    h.submit("新建项目话题").unwrap();
    let topic = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(t) = pa
                .host_topics(e)
                .unwrap()
                .into_iter()
                .find(|t| t.name == "项目")
            {
                break t;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .unwrap();
    let chat = &topic.chat_id;
    assert!(pa.host_decoration(e, chat, card_id).is_err());
    let request: Input =
        serde_json::from_value(super::input("只在项目话题")).unwrap();
    let actor = pa.clone();
    let q = request.clone();
    let id = chat.clone();
    let visible = e.to_owned();
    let submit = tokio::task::spawn_blocking(move || {
        actor.host_topic_submit(&visible, &id, q)
    });
    super::catalog::catalog_reply(
        account_request(&account).await.unwrap(),
        Some(1),
    );
    let receipt = submit.await.unwrap().unwrap();
    assert_eq!(receipt.input_id, request.input_id);
    tokio::time::timeout(Duration::from_secs(5), async {
        while !pa
            .host_topic_snapshot(e, chat)
            .unwrap()
            .messages
            .iter()
            .any(|m| m.text == "仅本话题")
        {
            tokio::time::sleep(Duration::from_millis(15)).await;
        }
    })
    .await
    .unwrap();
    assert!(h.snapshot().unwrap().messages.iter().all(|m| {
        !m.text.contains("话题")
            || m.text == "新建项目话题"
            || m.text == "话题已创建"
    }));
    pa.host_archive_topic(e, chat, topic.version, true).unwrap();
    assert!(
        pa.host_archive_topic(e, chat, topic.version, false)
            .is_err()
    );
    assert_eq!(
        pa.host_topic_submit(e, chat, request.clone())
            .unwrap()
            .input_id,
        request.input_id
    );
    assert!(matches!(
        pa.host_topic_submit(
            e,
            chat,
            serde_json::from_value(super::input("归档后拒绝")).unwrap()
        ),
        Err(InputError::NotFound)
    ));
    assert_no_account_request(&account);
    assert!(pa.gate.logout(epoch.as_str().unwrap()).is_ok());
    assert!(pa.host_topics(e).is_err());
    assert!(pa.host_decoration(e, "main", card_id).is_err());
    assert!(h.chats().is_err());
    assert!(
        h.message_presentation(&snap.messages[1].id).is_err(),
        "old epoch must not read the card"
    );
}
