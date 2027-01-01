//! Opt-in account check. Use new input ids and a fresh workspace. Exercise the
//! public commands and independently resolve the original committed operations.
//! Logs contain synthetic ids, counts and booleans, never message content.
use super::*;

const FIRST: &str = "请帮我写一份读书会通知。先创建一个独立任务，在任务里询问我尚未确定的活动地点，等我补充后再起草。不要自行假设地点，也不要对外发送。";
const SECOND: &str = "总结今天还要我处理的事";

fn key() -> String {
    uuid::Uuid::now_v7().to_string()
}

pub(super) async fn history(w: &Window) -> Check<Value> {
    data(
        w.ipc
            .pa_brief_history(req(&w.epoch, json!({"cursor":null})))
            .await,
    )
}

async fn task(w: &Window, id: &str) -> Check<Value> {
    let page = data(w.ipc.pa_snapshot_get(req(&w.epoch, json!({}))).await)?;
    let [task] = page["tasks"].as_array().ok_or("no task list")?.as_slice()
    else {
        return Err("expected one visible task");
    };
    if task["sourceId"] != id
        || task["state"] != "waiting"
        || task["revision"] != "1"
        || task["waiting"]["kind"] != "information"
        || !task["waiting"]["prompt"].as_str().is_some_and(|v| {
            v.contains('地') || v.contains("哪里") || v.contains("场所")
        })
        || !task["waiting"]["waitId"].is_string()
        || !task["taskId"].is_string()
    {
        return Err("missing original location question");
    }
    let original = data(
        w.ipc
            .pa_messages_get(req(
                &w.epoch,
                json!({"taskId":task["taskId"],"cursor":null}),
            ))
            .await,
    )?;
    if !original["items"].as_array().is_some_and(|rows| {
        rows.iter().any(|row| {
            row["messageId"] == id
                && row["origin"] == "forward"
                && row["taskId"] == task["taskId"]
        })
    }) {
        return Err("cannot open the original task");
    }
    Ok(json!({"taskId":task["taskId"],"revision":task["revision"],
              "waitId":task["waiting"]["waitId"],"prompt":task["waiting"]["prompt"]}))
}

async fn lookup(w: &Window, id: &str) -> Check<Value> {
    data(
        w.ipc
            .pa_brief_get(req(&w.epoch, json!({"inputId":id})))
            .await,
    )
}

async fn published(w: &Window, id: &str) -> Check<Value> {
    let start = Instant::now();
    loop {
        let result = lookup(w, id).await?;
        if result["inputId"] != id {
            return Err("different operation");
        }
        match result["state"].as_str() {
            Some("published") => return Ok(result),
            Some("pending") if start.elapsed() < Duration::from_secs(210) => {
                sleep(Duration::from_millis(400)).await
            }
            _ => return Err("no confirmed brief"),
        }
    }
}

fn exact_notice(items: &[Value], brief: &Value, source: &Value) -> bool {
    let Some(text) = source["prompt"].as_str() else {
        return false;
    };
    let prompt = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let expected = format!("今天有 1 项需要你处理\n1. {prompt}");
    let Some(message) = brief["messageId"].as_str() else {
        return false;
    };
    let mut matching = items.iter().filter(|row| row["messageId"] == message);
    !prompt.is_empty()
        && !message.is_empty()
        && brief["sources"] == json!([source])
        && brief["text"] == expected
        && matching.next().is_some_and(|entry| {
            entry["origin"] == "notice"
                && entry["text"] == expected
                && entry.get("taskId") == Some(&Value::Null)
        })
        && matching.next().is_none()
}

#[test]
fn matching_content_does_not_identify_a_different_publication_or_source() {
    let source = json!({"taskId":"task","revision":"1","waitId":"q1","prompt":"活动地点？"});
    let brief = json!({"messageId":"A","sources":[source],"text":"今天有 1 项需要你处理\n1. 活动地点？"});
    let message = json!({"origin":"notice","taskId":null,"messageId":"A","text":brief["text"]});
    assert!(exact_notice(
        std::slice::from_ref(&message),
        &brief,
        &source
    ));
    assert!(!exact_notice(
        &[message.clone(), message.clone()],
        &brief,
        &source
    ));
    for (field, bad) in [
        ("origin", "main"),
        ("messageId", "B"),
        ("taskId", "task"),
        ("text", "other"),
    ] {
        let mut wrong = message.clone();
        wrong[field] = json!(bad);
        assert!(!exact_notice(&[wrong], &brief, &source));
    }
    let mut changed = source;
    changed["waitId"] = json!("new");
    assert!(!exact_notice(&[message], &brief, &changed));
}

struct Publication {
    item: Value,
    work: String,
    turns: Vec<String>,
}

impl Publication {
    fn independent(
        &self,
        task: &str,
        previous: Option<&Self>,
        reserved: &[String],
    ) -> bool {
        self.work != format!("work/{task}/1")
            && !self.turns.is_empty()
            && self.turns == reserved
            && valid_receipt_list(&self.turns)
            && previous.is_none_or(|prior| {
                self.work != prior.work
                    && self.turns.iter().all(|turn| !prior.turns.contains(turn))
            })
    }
}

#[test]
fn publication_cannot_borrow_a_source_or_a_previous_charge() {
    let source = key();
    let publication = |work: &str, id: &str| Publication {
        item: Value::Null,
        work: format!("work/{work}/1"),
        turns: vec![id.into()],
    };
    let first = publication("manual", &key());
    let turn = key();
    let second = publication("main", &turn);
    let held = std::slice::from_ref(&turn);
    assert!(second.independent(&source, Some(&first), held));
    for conflict in [
        publication(&source, &turn),
        publication("manual", &turn),
        publication("main", &first.turns[0]),
    ] {
        assert!(!conflict.independent(&source, Some(&first), &conflict.turns));
    }
    assert!(!second.independent(&source, Some(&first), &first.turns));
}

async fn read_back(
    w: &Window,
    input: &str,
    source: &Value,
    previous: Option<&Publication>,
) -> Check<Publication> {
    let result = published(w, input).await?;
    let item = &result["brief"];
    let expected = if let Some(old) = previous.map(|p| &p.item) {
        if old["messageId"] == item["messageId"] {
            return Err("reused publication");
        }
        json!([item, old])
    } else {
        json!([item])
    };
    let before = w.gateway.requests();
    let page = history(w).await?;
    if page["items"] != expected
        || page["nextCursor"] != Value::Null
        || history(w).await? != page
        || lookup(w, input).await? != result
    {
        return Err("unstable publication");
    }
    let messages = data(
        w.ipc
            .pa_messages_get(req(
                &w.epoch,
                json!({"taskId":null,"cursor":null}),
            ))
            .await,
    )?;
    let items = messages["items"].as_array().ok_or("no history")?;
    let count = if previous.is_some() { 2 } else { 1 };
    if items.iter().filter(|v| v["origin"] == "notice").count() != count
        || !exact_notice(items, item, source)
        || previous.is_some_and(|v| !exact_notice(items, &v.item, source))
    {
        return Err("notice mismatch");
    }
    let active = w
        .ipc
        .gate
        .running(w.epoch.as_str().ok_or("no epoch")?)
        .map_err(|_| "unavailable")?
        .ok_or("not running")?;
    let (message, work) = active
        .recorded_brief(input)
        .map_err(|_| "unconfirmed application work")?;
    println!(
        "live_brief_record {}",
        json!({"input":input,"message":message,"work":work})
    );
    let refs = w
        .gateway
        .recorded_attempts(&work)
        .map_err(|_| "missing application attempts")?;
    let turns = refs.iter().map(|r| r.turn_id.clone()).collect::<Vec<_>>();
    let reserved = w
        .gateway
        .0
        .turns
        .lock()
        .map_err(|_| "reservations unavailable")?
        .recent
        .iter()
        .filter(|row| row.reservation.as_ref() == Some(&work))
        .map(|row| row.id.clone())
        .collect::<Vec<_>>();
    let publication = Publication {
        item: item.clone(),
        work,
        turns,
    };
    if message != item["messageId"]
        || !publication.independent(
            source["taskId"].as_str().ok_or("task missing")?,
            previous,
            &reserved,
        )
        || w.gateway.requests() != before
    {
        return Err("missing receipt or read attempted generation");
    }
    println!(
        "live_brief {}",
        json!({"trigger":if previous.is_none(){"manual"}else{"main"},
        "input":input,"message":item["messageId"],"task":source["taskId"],"work":publication.work,
        "turns":publication.turns,"original_lookup":true,"matching_notice":true,
        "history_count":count,"read_delta":w.gateway.requests()-before})
    );
    Ok(publication)
}

async fn read_only(w: &Window, input: &str, latest: &Value) -> Check<()> {
    let before = history(w).await?;
    let start = w.gateway.requests();
    w.submit(input, "只查上次晨报，没有也别生成。", &[]).await?;
    let view = w.wait(180, |s| documents::terminal(s, input)).await?;
    let current = history(w).await?;
    let channel = format!("chat/{input}");
    let turns = w.gateway.0.turns.lock().map_err(|_| "missing turns")?;
    let seen = turns.recent.iter().skip(start).collect::<Vec<_>>();
    let same = before == current && current["items"][0] == *latest;
    let read = seen.iter().any(|t| {
        t.outcome
            .as_ref()
            .is_some_and(|v| v["briefHistory"] == true)
    });
    let opened = seen.iter().any(|t| {
        t.outcome
            .as_ref()
            .is_some_and(|v| v["historyHead"] == latest["messageId"])
    });
    let scoped = !seen.is_empty()
        && seen.iter().all(|t| {
            t.reservation.as_ref() == Some(&channel)
                && t.outcome.as_ref().is_some_and(|v| v["briefAction"] != true)
        });
    println!(
        "live_brief_history {}",
        json!({"input":input,"read":read,"opened":opened,
        "stable":same,"main_only":scoped})
    );
    (same
        && read
        && opened
        && scoped
        && view.tasks.len() == 1
        && view
            .messages
            .iter()
            .any(|m| m.id == input && m.status == "done")
        && view
            .messages
            .iter()
            .filter(|m| m.origin == "notice")
            .count()
            == 2)
        .then_some(())
        .ok_or("history request unconfirmed")
}

async fn exercise(
    w: &Window,
    original: &str,
    main: &str,
    lookup_input: &str,
    checks: &mut Value,
) -> Check<()> {
    let empty = json!({"items":[],"nextCursor":null});
    if history(w).await? != empty
        || history(w).await? != empty
        || w.gateway.requests() != 0
    {
        return Err("nonempty opening or implicit generation");
    }
    w.submit(original, FIRST, &[]).await?;
    w.wait(240, |s| documents::terminal(s, original)).await?;
    let source = task(w, original).await?;
    println!(
        "live_brief_source {}",
        json!({"input":original,"task":source["taskId"],"revision":source["revision"],"waiting":true})
    );
    checks["sources"] = json!(true);
    let settings =
        data(w.ipc.pa_brief_settings_get(req(&w.epoch, json!({}))).await)?;
    if settings["enabled"] != true || settings["revision"] != "0" {
        return Err("unexpected initial settings");
    }
    let manual = key();
    println!("live_brief_intent {}", json!({"input":manual}));
    // Discard the write reply. Only the read keyed by this original id can
    // establish whether the action happened. Never retry an unknown write.
    let _ = w
        .ipc
        .pa_brief_generate(req(
            &w.epoch,
            json!({"inputId":manual,"expectedRevision":"0"}),
        ))
        .await;
    let first = read_back(w, &manual, &source, None).await?;
    checks["manual"] = json!(true);
    w.submit(main, SECOND, &[]).await?;
    let end = w.wait(240, |s| documents::terminal(s, main)).await?;
    if !end
        .messages
        .iter()
        .any(|m| m.id == main && m.status == "done")
    {
        return Err("incomplete Main turn");
    }
    let action = w
        .gateway
        .0
        .turns
        .lock()
        .map_err(|_| "unavailable observations")?
        .recent
        .iter()
        .any(|t| {
            t.reservation.as_deref() == Some(&format!("chat/{main}"))
                && t.outcome.as_ref().is_some_and(|r| r["briefAction"] == true)
        });
    if !action {
        return Err("no morning brief action");
    }
    checks["action"] = json!(true);
    let second = read_back(w, main, &source, Some(&first)).await?;
    let count = w.gateway.requests();
    if task(w, original).await? != source
        || lookup(w, &manual).await?["brief"] != first.item
        || w.gateway.requests() != count
    {
        return Err("read modified previous operation");
    }
    for name in [
        "history",
        "publication",
        "deduplication",
        "independent",
        "read_only",
    ] {
        checks[name] = json!(true);
    }
    read_only(w, lookup_input, &second.item).await?;
    checks["history_request"] = json!(true);
    Ok(())
}

pub(super) async fn verify() -> Check<()> {
    let w = Window::start("brief", 32).await?;
    let original = key();
    let main = key();
    let lookup_input = key();
    let mut checks = json!({"sources":false,"manual":false,"action":false,"history":false,
        "publication":false,"deduplication":false,"independent":false,"read_only":false,"history_request":false});
    let run = exercise(&w, &original, &main, &lookup_input, &mut checks).await;
    println!(
        "live_scenario {}",
        json!({"scenario":"brief","ok":run.is_ok(),"checks":checks})
    );
    settle(w, vec![original, main, lookup_input], run).await
}

pub(super) async fn settle(
    w: Window,
    mut keys: Vec<String>,
    run: Check<()>,
) -> Check<()> {
    // Failed private jobs may have been charged. Resolve every reserved Work
    // against the original durable ledger, including those absent from history.
    let gateway = w.gateway.clone();
    let pending = run.is_err();
    let keys = tokio::task::spawn_blocking(move || -> Check<Vec<String>> {
        let collect = || -> Check<Vec<_>> {
            let turns =
                gateway.0.turns.lock().map_err(|_| "missing reservations")?;
            Ok(turns
                .recent
                .iter()
                .map(|t| (t.id.clone(), t.reservation.clone()))
                .collect())
        };
        if pending {
            println!("live_brief_pending {}", json!({"reserved":collect()?}));
        }
        let idle = gateway.wait_for_idle(Duration::from_secs(130));
        let committed = collect()?;
        println!(
            "live_brief_reservations {}",
            json!({"idle":idle,"reserved":committed})
        );
        keys.extend(
            committed
                .into_iter()
                .filter_map(|(_, key)| key)
                .filter(|s| s.starts_with("work/") || s.starts_with("report/")),
        );
        Ok(keys)
    })
    .await
    .map_err(|_| "interrupted settlement")??;
    w.settle(&keys).await?;
    run
}
