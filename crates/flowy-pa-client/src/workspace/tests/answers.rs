use super::*;
use rpi_agent::stream_fn;
use rpi_ai::{Content, Message, UserContent};

const GOAL: &str = "Compare trains and flights. Reply in chat only.";
const ANSWER: &str = "Trains save the airport transfer. Flights can save time over long distances.";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chat_answer_is_visible_through_both_public_histories_without_a_phantom_asset()
 {
    let (root, _listener, gateway, _) = local_gateway();
    let path = root.path().join("replies");
    let (pa, account) = sources::test_pa(&path);
    let epoch = confirm(&pa, &account).await;
    let (model, _) = crate::fixture::sample();
    let stream = stream_fn(|model, ctx, _| {
        let content = match ctx.messages.last().unwrap() {
            Message::ToolResult(t) if t.tool_name == "chat_start" => {
                Content::tool_call(
                    "ack",
                    "say",
                    json!({"text":"I started the comparison."}),
                )
            }
            Message::ToolResult(t) if t.tool_name == "say" => {
                Content::text("done")
            }
            Message::User(u) if matches!(&u.content,UserContent::Text(s) if s.starts_with("<task_events>")) => {
                Content::tool_call("approve", "say", json!({"complete":true}))
            }
            Message::User(_)
                if ctx.tools.iter().any(|t| t.name == "chat_start") =>
            {
                Content::tool_call(
                    "send",
                    "chat_start",
                    json!({"title":"Routes","brief":GOAL,"reply_in_chat":"Reply in chat only"}),
                )
            }
            Message::User(_) => Content::text(ANSWER),
            _ => panic!("unexpected model step"),
        };
        crate::fixture::reply(model, content, None)
    });
    let h = Harness::open(&path, OWNER, model, stream).unwrap();
    assert!(
        pa.gate
            .install(epoch.as_str().unwrap(), || Running::bind(
                gateway.clone(),
                h
            ))
            .is_ok()
    );
    let goal = input(GOAL);
    let accepted = data(
        pa.pa_input_submit(request(&epoch, goal.clone()))
            .await
            .unwrap(),
    );
    assert_eq!(accepted["intake"], "accepted");
    let parent = &accepted["messageId"];
    let reply =
        snapshot(&pa, &epoch, |s| task(s, parent)["state"] == "finished").await;
    let row = task(&reply["data"], parent);
    assert_eq!(row["revision"], row["received"]);
    assert_eq!(row.get("latest"), Some(&Value::Null));
    emit_scenario("message-task", "pa_snapshot_get", &reply);
    let again = data(pa.pa_input_submit(request(&epoch, goal)).await.unwrap());
    assert_eq!(again["messageId"], *parent);
    assert_eq!(again["links"].as_array().unwrap().len(), 1);
    assert_eq!(again["links"][0]["taskId"], row["taskId"]);
    let mut turns = vec![];
    for (case, task_id, origin) in [
        ("message-main", Value::Null, "report"),
        ("message-work", row["taskId"].clone(), "work"),
    ] {
        let page = pa
            .pa_messages_get(request(
                &epoch,
                json!({"taskId":task_id,"cursor":null}),
            ))
            .await
            .unwrap();
        let view = data(page.clone());
        let published = view["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["text"] == ANSWER)
            .collect::<Vec<_>>();
        assert_eq!(published.len(), 1);
        let msg = published[0];
        assert_eq!(msg["origin"], origin);
        assert_eq!(msg["taskId"], task_id);
        assert_eq!(msg["replyTo"], *parent);
        assert_eq!(msg["assets"], json!([]));
        assert!(msg["turnId"].is_string());
        turns.push(msg["turnId"].clone());
        emit_scenario(case, "pa_messages_get", &page);
    }
    assert_eq!(turns[0], turns[1]);
    let library = pa
        .pa_library_get(request(&epoch, json!({"cursor":null,"query":""})))
        .await
        .unwrap();
    assert_eq!(data(library)["items"], json!([]));
    assert_eq!(gateway.requests(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn real_chat_report_and_work_copy_bind_without_snapshot_task_id_on_report()
 {
    use crate::gateway::acceptance::research::collect_evidence;
    use flowy_pa_harness::Snapshot;

    let (root, _listener, gateway, _) = local_gateway();
    let path = root.path().join("research-replies");
    let (pa, account) = sources::test_pa(&path);
    let epoch = confirm(&pa, &account).await;
    let (model, _) = crate::fixture::sample();
    let stream = stream_fn(|model, ctx, _| {
        let content = match ctx.messages.last().unwrap() {
            Message::ToolResult(t) if t.tool_name == "chat_start" => {
                Content::tool_call(
                    "ack",
                    "say",
                    json!({"text":"I started the comparison."}),
                )
            }
            Message::ToolResult(t) if t.tool_name == "say" => {
                Content::text("done")
            }
            Message::User(u) if matches!(&u.content,UserContent::Text(s) if s.starts_with("<task_events>")) => {
                Content::tool_call("approve", "say", json!({"complete":true}))
            }
            Message::User(_)
                if ctx.tools.iter().any(|t| t.name == "chat_start") =>
            {
                Content::tool_call(
                    "send",
                    "chat_start",
                    json!({"title":"Routes","brief":GOAL,"reply_in_chat":"Reply in chat only"}),
                )
            }
            Message::User(_) => Content::text(ANSWER),
            _ => panic!("unexpected model step"),
        };
        crate::fixture::reply(model, content, None)
    });
    let h = Harness::open(&path, OWNER, model, stream).unwrap();
    gateway.attach_attempts(&h).unwrap();
    assert!(
        pa.gate
            .install(epoch.as_str().unwrap(), || Running::bind(
                gateway.clone(),
                h
            ))
            .is_ok()
    );
    let goal = input(GOAL);
    let key = goal["inputId"].as_str().unwrap().to_owned();
    let accepted = data(
        pa.pa_input_submit(request(&epoch, goal.clone()))
            .await
            .unwrap(),
    );
    assert_eq!(accepted["intake"], "accepted");
    let reply =
        snapshot(&pa, &epoch, |s| task(s, &json!(key))["state"] == "finished")
            .await;
    let task_row = task(&reply["data"], &json!(key)).clone();
    let task_id = task_row["taskId"].as_str().unwrap().to_owned();
    let id = epoch.as_str().unwrap();
    let view: Snapshot = pa
        .gate
        .workspace
        .snapshot(&pa.gate, id)
        .map(|(_, s)| s)
        .unwrap_or_else(|_| panic!("workspace snapshot"));

    let report = view
        .messages
        .iter()
        .find(|m| m.origin == "report" && m.reply_to.as_deref() == Some(&key))
        .expect("snapshot main report");
    let work = view
        .messages
        .iter()
        .find(|m| {
            m.origin == "work"
                && m.task_id.as_deref() == Some(task_id.as_str())
                && m.reply_to.as_deref() == Some(&key)
        })
        .expect("snapshot work copy");
    assert_eq!(report.task_id, None);
    assert_ne!(report.id, work.id);
    assert!(report.turn_id.as_deref().is_some_and(|t| !t.is_empty()));
    assert_eq!(report.turn_id, work.turn_id);
    assert_eq!(report.text, work.text);
    assert!(report.assets.is_empty() && work.assets.is_empty());

    for (scope, id_expect, origin, mid) in [
        (Value::Null, Value::Null, "report", report.id.as_str()),
        (json!(task_id), json!(task_id), "work", work.id.as_str()),
    ] {
        let page = data(
            pa.pa_messages_get(request(
                &epoch,
                json!({"taskId":scope,"cursor":null}),
            ))
            .await
            .unwrap(),
        );
        let rows: Vec<&Value> = page["items"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|m| m["messageId"] == mid)
            .collect();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["taskId"], id_expect);
        assert_eq!(rows[0]["origin"], origin);
        assert_eq!(rows[0]["replyTo"], key.as_str());
        assert_eq!(rows[0]["text"], ANSWER);
        assert_eq!(rows[0]["turnId"].as_str(), report.turn_id.as_deref());
        assert_eq!(rows[0]["assets"], json!([]));
    }

    let r = collect_evidence(&pa, &epoch, &gateway, &view, &key, true, None)
        .await
        .unwrap();
    assert!(
        r.input_done
            && r.task_done
            && r.exact_delivery
            && r.single_work
            && r.stable,
        "{r:?}"
    );
    assert!(
        r.public_report && r.report_count == 1,
        "real main report (task_id None) and Work copy must pair into acceptance: {r:?}"
    );

    // Missing the Work copy breaks attribution of the task_id=None main report.
    let without_work = Snapshot {
        messages: view
            .messages
            .iter()
            .filter(|m| m.id != work.id)
            .cloned()
            .collect(),
        tasks: view.tasks.clone(),
    };
    let missing_work = collect_evidence(
        &pa,
        &epoch,
        &gateway,
        &without_work,
        &key,
        true,
        None,
    )
    .await
    .unwrap();
    assert!(!missing_work.public_report && missing_work.report_count == 1);

    assert_eq!(gateway.requests(), 0);
}
