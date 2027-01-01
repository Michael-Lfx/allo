use super::*;

#[tokio::test]
async fn invalid_past_and_ambiguous_local_times_do_not_create_a_plan() {
    let root = tempfile::tempdir().unwrap();
    let (model, stream) = crate::fixture::sample();
    let h = Harness::open(root.path(), OWNER, model, stream).unwrap();
    let mut turn = Turn {
        input: uuid::Uuid::now_v7().to_string(),
        local: "America/New_York".into(),
        selected: None,
    };
    for (at, zone) in [
        ("2100-03-14T02:30", None),
        ("2100-11-07T01:30", None),
        ("2100-02-29T11:00", None),
        ("2000-01-01T01:00", None),
        ("2100-03-12T09:00Z", None),
        ("2100-03-12T09:00", Some("Unknown/Unknown")),
        ("2100-03-12 09:00", None),
        ("2100-03-12T9:00", None),
    ] {
        let reply = turn
            .run(
                &h,
                ReminderRequest::Defer {
                    note: "deliver".into(),
                    at: at.into(),
                    time_zone: zone.map(String::from),
                },
                || false,
            )
            .unwrap();
        assert_eq!(reply["applied"], false, "{at} {zone:?}");
    }
    assert!(schedule::page(&h, None).unwrap().is_empty());
    let create = || ReminderRequest::Defer {
        note: "deliver".into(),
        at: "2100-03-14T03:30".into(),
        time_zone: None,
    };
    let checks = std::cell::Cell::new(0);
    assert!(
        turn.run(&h, create(), || {
            checks.set(checks.get() + 1);
            checks.get() >= 2
        })
        .is_err()
    );
    assert!(schedule::page(&h, None).unwrap().is_empty());
    assert_eq!(turn.run(&h, create(), || false).unwrap()["applied"], true);
    assert_eq!(turn.run(&h, create(), || false).unwrap()["applied"], false);
    let plan = schedule::load(&h, &turn.input).unwrap();
    assert_eq!(plan.plan.time_zone, "America/New_York");
    assert_eq!(plan.revision, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_named_check_returns_to_main_once_without_inventing_user_input() {
    use crate::fixture;
    use rpi_ai::{Content, Message};
    use std::sync::atomic::{AtomicBool, Ordering};
    for (approve, still_current) in [(false, true), (true, false), (true, true)]
    {
        let root = tempfile::tempdir().unwrap();
        let seen = Arc::new(AtomicBool::new(false));
        let called = seen.clone();
        let current = Arc::new(AtomicBool::new(true));
        let live = current.clone();
        let key = uuid::Uuid::now_v7().to_string();
        let expected = format!("chat/{key}");
        let stream = rpi_agent::stream_fn(move |m, c, opts| {
            assert_eq!(opts.session_id.as_deref(), Some(expected.as_str()));
            let tool = match c.messages.last() {
                Some(Message::ToolResult(t)) => Some(t.tool_name.as_str()),
                _ => None,
            };
            let action = match tool {
                Some("say") => Content::text(""),
                Some("defer") => {
                    Content::tool_call("posted", "say", json!({"text":"ack"}))
                }
                None if c
                    .system_prompt
                    .as_deref()
                    .is_some_and(|s| s.contains("wake-note-672")) =>
                {
                    assert!(c.tools.iter().all(|t| !matches!(
                        t.name.as_str(),
                        "chat_start" | "chat_send" | "Write"
                    )));
                    Content::tool_call(
                        "rechecked",
                        "say",
                        json!({"text":"reviewed"}),
                    )
                }
                _ => {
                    called.store(
                        c.tools.iter().any(|t| {
                            t.name == "defer"
                                && serde_json::to_value(&t.parameters).unwrap()
                                    ["properties"]["afterMinutes"]
                                    .is_object()
                        }),
                        Ordering::Release,
                    );
                    Content::tool_call(
                        "check",
                        "defer",
                        json!({"name":"follow up","note":"wake-note-672","afterMinutes":1}),
                    )
                }
            };
            fixture::reply(m, action, None)
        });
        let h = Harness::open(root.path(), OWNER, fixture::sample().0, stream)
            .unwrap();
        h.register_reminders(Arc::new(|_| {
            Some(Reminders {
                clock: "UTC".into(),
                execute: Box::new(|_| {
                    panic!("a named watch is not a fixed reminder")
                }),
            })
        }))
        .unwrap();
        h.register_wake_host(
            move |_, _| approve,
            move || live.load(Ordering::Acquire),
        )
        .unwrap();
        h.submit_once(&key, "check again later").unwrap();
        let wait = |count| {
            let h = &h;
            async move {
                for _ in 0..250 {
                    let snap = h.snapshot().unwrap();
                    if snap.messages.len() >= count
                        && snap.messages[0].status == "done"
                    {
                        return;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(10))
                        .await;
                }
                panic!("wake missing {:?}", h.snapshot().unwrap());
            }
        };
        wait(2).await;
        assert!(seen.load(Ordering::Acquire));
        current.store(still_current, Ordering::Release);
        let now = Timestamp::now()
            .checked_add(jiff::SignedDuration::from_secs(180))
            .unwrap();
        let zone = &TimeZone::UTC;
        let wakes = usize::from(approve && still_current);
        assert_eq!(h.dispatch_watches(now, zone).unwrap(), wakes);
        assert_eq!(h.dispatch_watches(now, zone).unwrap(), 0);
        wait(2 + wakes).await;
        let snap = h.snapshot().unwrap();
        assert!(snap.tasks.is_empty());
        assert_eq!(snap.messages.len(), 2 + wakes);
        for msg in &snap.messages[1..] {
            assert_eq!(msg.reply_to.as_deref(), Some(key.as_str()));
        }
        if wakes == 1 {
            assert_eq!(snap.messages.last().unwrap().text, "reviewed");
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_deferred_work_wakes_at_most_once_and_reports_to_the_original_request()
 {
    work_check(true).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_deferred_work_denial_allows_an_honest_answer() {
    work_check(false).await;
}
async fn work_check(allowed: bool) {
    use crate::fixture;
    use rpi_ai::{Content, Message};
    const REQUEST: &str = "请独立检查进展，稍后复查，只在主聊回复";
    let root = tempfile::tempdir().unwrap();
    let sessions = Arc::new(Mutex::new(Vec::new()));
    let log = sessions.clone();
    let stream = rpi_agent::stream_fn(move |m, c, opts| {
        let session = opts.session_id.as_deref().unwrap();
        let last = match c.messages.last() {
            Some(Message::ToolResult(t)) => Some(t.tool_name.as_str()),
            _ => None,
        };
        let action = match (session.split('/').next().unwrap(), last) {
            ("chat", None) => Content::tool_call(
                "create",
                "chat_start",
                json!({"title":"进展","brief":REQUEST,"reply_in_chat":"只在主聊回复"}),
            ),
            ("chat", Some("chat_start")) => {
                Content::tool_call("ack", "say", json!({"text":"启动"}))
            }
            ("work", Some("defer")) => {
                Content::text("未获复查授权，无法确认进展。")
            }
            ("work", None) => {
                log.lock().unwrap().push(session.to_owned());
                assert_eq!(
                    c.tools.iter().any(|t| t.name == "Bash"),
                    session.ends_with("/1"),
                    "only a direct request may offer interactive commands"
                );
                if session.ends_with("/1") {
                    assert!(c.tools.iter().any(|t| t.name == "defer"));
                    Content::tool_call(
                        "defer",
                        "defer",
                        json!({"name":"check later","note":"recheck-406","afterMinutes":1}),
                    )
                } else {
                    assert!(
                        format!("{:?}", c.messages).contains("recheck-406")
                    );
                    Content::text("复查通过，进展正常。")
                }
            }
            ("report", None) => {
                Content::tool_call("done", "say", json!({"complete":true}))
            }
            _ => Content::text(""),
        };
        fixture::reply(m, action, None)
    });
    let h =
        Harness::open(root.path(), OWNER, fixture::sample().0, stream).unwrap();
    h.register_wake_host(move |_, _| allowed, || true).unwrap();
    h.register_command_host(flowy_pa_harness::CommandHost {
        active: Arc::new(|| true),
        confirm: Arc::new(|_, _| panic!("unexpected prompt")),
        run: Arc::new(|_, _| panic!("unexpected command")),
    })
    .unwrap();
    let key = h.submit(REQUEST).unwrap();
    let poll = |status: &'static str| {
        let h = &h;
        async move {
            for _ in 0..600 {
                let s = h.snapshot().unwrap();
                if s.tasks.len() == 1 && s.tasks[0].status == status {
                    return s;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            panic!("expected {status}, got {:?}", h.snapshot().unwrap());
        }
    };
    if !allowed {
        let finished = poll("done").await;
        assert_eq!(finished.tasks[0].revision, 1);
        assert!(
            finished
                .messages
                .iter()
                .any(|m| m.reply_to.as_deref() == Some(&key)
                    && m.text.contains("未获复查授权"))
        );
        assert_eq!(sessions.lock().unwrap().len(), 1);
        return;
    }
    let paused = poll("paused").await;
    let id = &paused.tasks[0].id;
    let now = Timestamp::now()
        .checked_add(jiff::SignedDuration::from_secs(180))
        .unwrap();
    let zone = &TimeZone::UTC;
    for _ in 0..100 {
        if h.watch_due(now, zone).unwrap() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(h.dispatch_watches(now, zone).unwrap(), 1);
    assert_eq!(h.dispatch_watches(now, zone).unwrap(), 0);
    let finished = poll("done").await;
    assert_eq!(&finished.tasks[0].id, id);
    assert_eq!(finished.tasks[0].revision, 2);
    assert_eq!(
        finished
            .messages
            .iter()
            .filter(|m| m.origin == "user")
            .count(),
        1
    );
    assert!(
        finished
            .messages
            .iter()
            .any(|m| m.reply_to.as_deref() == Some(&key)
                && m.text.contains("复查通过"))
    );
    assert_eq!(
        *sessions.lock().unwrap(),
        vec![format!("work/{id}/1"), format!("work/{id}/2")]
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_named_check_can_cancel_a_repeating_watch_by_its_selected_identity() {
    use rpi_ai::{Content, Message};
    let root = tempfile::tempdir().unwrap();
    let id = Arc::new(Mutex::new(None));
    let tracked = id.clone();
    let stream = rpi_agent::stream_fn(move |m, c, _| {
        let last = match c.messages.last() {
            Some(Message::ToolResult(t)) => Some((
                t.tool_name.as_str(),
                serde_json::from_str::<Value>(&Content::text_only(
                    &t.content, "",
                ))
                .unwrap(),
            )),
            _ => None,
        };
        let action = match last {
            None if tracked.lock().unwrap().is_none() => Content::tool_call(
                "watch",
                "defer",
                json!({"name":"daily review","note":"check status","every":{"at":"9:00","tzid":"UTC"}}),
            ),
            Some(("defer", output)) => {
                *tracked.lock().unwrap() = Some(output["routineId"].clone());
                Content::tool_call("ack", "say", json!({"text":"created"}))
            }
            None => Content::tool_call(
                "lookup",
                "search_routine",
                json!({"query":"daily review"}),
            ),
            Some(("search_routine", items)) => {
                let row = &items["items"][0];
                assert_eq!(items["unique"], true, "{items}");
                assert_eq!(
                    row["plan"]["planId"],
                    tracked.lock().unwrap().clone().unwrap()
                );
                Content::tool_call(
                    "cancel",
                    "delete_routine",
                    json!({"plan_id":row["plan"]["planId"],"expected_revision":row["revision"]}),
                )
            }
            Some(("delete_routine", output)) => {
                assert_eq!(output["applied"], true);
                Content::tool_call("result", "say", json!({"text":"cancelled"}))
            }
            _ => Content::text(""),
        };
        crate::fixture::reply(m, action, None)
    });
    let h =
        Harness::open(root.path(), OWNER, crate::fixture::sample().0, stream)
            .unwrap();
    h.register_wake_host(|_, _| true, || true).unwrap();
    h.register_reminders(Arc::new(|_| {
        Some(Reminders {
            clock: "UTC".into(),
            execute: Box::new(|req| {
                assert!(matches!(req, ReminderRequest::SearchRoutine { .. }));
                Ok(json!({"items":[],"unique":false,"more":false}))
            }),
        })
    }))
    .unwrap();
    for (question, due) in [
        ("Check status every day", true),
        ("cancel the daily review", false),
    ] {
        let key = h.submit(question).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(3), async {
            while !h
                .snapshot()
                .unwrap()
                .messages
                .iter()
                .any(|m| m.id == key && m.status == "done")
            {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        // Repeating watches never replay missed dates. Probe the actual UTC boundary.
        let zone = &TimeZone::UTC;
        let day = zone
            .to_datetime(Timestamp::now())
            .date()
            .tomorrow()
            .unwrap();
        let before = zone.to_timestamp(day.at(8, 59, 59, 0)).unwrap();
        let at = zone.to_timestamp(day.at(9, 0, 0, 0)).unwrap();
        assert!(!h.watch_due(before, zone).unwrap());
        assert_eq!(h.watch_due(at, zone).unwrap(), due);
    }
}
