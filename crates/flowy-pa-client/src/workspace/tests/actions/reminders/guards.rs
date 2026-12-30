//! Pause a genuine Main turn after reading a plan, before the change.
use super::*;
use crate::due::schedule::{self, Mode, Plan, Purpose};
use crate::workspace::calendar::ActiveWork;

fn seed(id: &str, note: &str) -> Plan {
    Plan {
        id: id.into(),
        purpose: Purpose::Once { text: note.into() },
        mode: Mode::Active,
        start_date: "2100-03-01".into(),
        time: "09:00".into(),
        time_zone: "Asia/Shanghai".into(),
        grace_seconds: 300,
        notify: false,
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Race {
    Fired,
    Published,
    OtherPage,
    Stale,
    Withdrawn,
    WrongTarget,
    NoLookup,
    Duplicate,
}

async fn interrupted_lookup(race: Race) {
    let (root, _stub, gateway, _) = local_gateway();
    let path = root.path().join("main");
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) = catalog::signed_in(&path, &account, true).await;
    let (model, _) = crate::fixture::sample();
    let id = key();
    let other = key();
    let target = if race == Race::WrongTarget {
        other.clone()
    } else {
        id.clone()
    };
    let skip = race == Race::NoLookup;
    let hold = Arc::new(tokio::sync::Notify::new());
    let resume = hold.clone();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let stream = stream_fn(move |m, c, _| {
        let last = c.messages.last();
        let mut pause = None;
        let answer = match last {
            Some(Message::ToolResult(t)) if t.tool_name == "delete_routine" => {
                let value = serde_json::from_str::<Value>(&Content::text_only(
                    &t.content, "",
                ))
                .unwrap();
                assert_eq!(value["applied"], false, "{value}");
                Content::tool_call(
                    "ask",
                    "say",
                    json!({"text":"请核对提醒。","kind":"clarification"}),
                )
            }
            Some(Message::ToolResult(t)) if t.tool_name == "say" => {
                Content::text("done")
            }
            _ if !skip && !matches!(last, Some(Message::ToolResult(_))) => {
                Content::tool_call(
                    "read",
                    "search_routine",
                    json!({"query":"报销"}),
                )
            }
            _ => {
                let seen = if let Some(Message::ToolResult(t)) = last {
                    assert_eq!(t.tool_name, "search_routine");
                    serde_json::from_str::<Value>(&Content::text_only(
                        &t.content, "",
                    ))
                    .unwrap()
                } else {
                    Value::Null
                };
                let _ = tx.send(seen);
                pause = Some(resume.clone());
                Content::tool_call(
                    "cancel",
                    "delete_routine",
                    json!({"plan_id":target,"expected_revision":"1"}),
                )
            }
        };
        crate::fixture::reply(m, answer, pause)
    });
    let running = pa
        .gate
        .install(epoch.as_str().unwrap(), || {
            let h = Harness::open(&path, OWNER, model, stream)
                .map_err(|_| Failure::Unavailable)?;
            Running::bind(gateway, h)
        })
        .unwrap_or_else(|_| panic!("bind"));
    let h = &running.harness;
    let old = schedule::save(h, seed(&id, "报销"), 0).unwrap();
    let second = schedule::save(
        h,
        seed(
            &other,
            if race == Race::Duplicate {
                "报销"
            } else {
                "出差"
            },
        ),
        0,
    )
    .unwrap();
    if race == Race::OtherPage {
        let plans = (0..35).map(|_| seed(&key(), "开会")).collect();
        schedule::create_plans(h, plans).unwrap();
    }
    let message = input("取消报销提醒。");
    submit(&pa, &epoch, &account, &message).await;
    let seen = tokio::time::timeout(Duration::from_secs(8), rx.recv())
        .await
        .unwrap()
        .unwrap();
    if !skip {
        assert_eq!(seen["unique"], race != Race::Duplicate, "{race:?} {seen}");
        assert_eq!(
            seen["items"].as_array().unwrap().len(),
            if race == Race::Duplicate { 2 } else { 1 }
        );
    }
    match race {
        Race::Fired => {
            let work = ActiveWork {
                gate: &pa.gate,
                running: &running,
            };
            let at = "2100-03-01T01:00:00Z".parse().unwrap();
            let result =
                schedule::check(h, &work, &pa.gate.workspace, &old, at, at)
                    .await
                    .unwrap();
            assert!(matches!(
                result,
                schedule::Check::Recorded(schedule::Effect::Delivered { .. })
            ));
            assert_eq!(schedule::load(h, &id).unwrap().revision, 1);
        }
        Race::Published => {
            h.publish_notice(&format!("once/{id}"), "报销").unwrap();
            assert_eq!(schedule::load(h, &id).unwrap(), old);
        }
        Race::OtherPage => {
            schedule::save(h, seed(&key(), "报销单"), 0).unwrap();
        }
        Race::Stale => {
            let mut changed = old.plan.clone();
            changed.time = "09:40".into();
            schedule::save(h, changed, 1).unwrap();
        }
        Race::Withdrawn => {
            assert!(pa.gate.logout(epoch.as_str().unwrap()).is_ok());
        }
        _ => {}
    }
    let original = schedule::load(h, &id).unwrap();
    hold.notify_one();
    let outcome = settled(h, message["inputId"].as_str().unwrap()).await;
    assert_eq!(
        outcome,
        if race == Race::Withdrawn {
            "interrupted"
        } else {
            "done"
        },
        "{race:?}"
    );
    assert_eq!(schedule::load(h, &id).unwrap(), original, "{race:?}");
    assert_eq!(schedule::load(h, &other).unwrap(), second, "{race:?}");
    assert!(h.snapshot().unwrap().tasks.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_live_main_edit_must_recheck_delivery_even_when_revision_is_unchanged()
 {
    for race in [Race::Fired, Race::Published] {
        interrupted_lookup(race).await
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn selection_cannot_be_guessed_or_outlive_change_or_logout() {
    for race in [
        Race::Duplicate,
        Race::OtherPage,
        Race::Stale,
        Race::WrongTarget,
        Race::NoLookup,
        Race::Withdrawn,
    ] {
        interrupted_lookup(race).await
    }
}
