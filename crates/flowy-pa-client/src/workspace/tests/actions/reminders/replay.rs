use super::*;
use crate::due::schedule;

fn create() -> Content {
    Content::tool_call(
        "fixed",
        "defer",
        json!({"note":"交回票据","at":"2100-04-09T12:30"}),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn lost_reply_after_committing_a_reminder_does_not_replay_on_reopen() {
    let (root, _stub, gateway, _) = local_gateway();
    let path = root.path().join("reopen");
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) = catalog::signed_in(&path, &account, true).await;
    let (model, _) = crate::fixture::sample();
    let stream = stream_fn(move |m, c, _| {
        if matches!(c.messages.last(), Some(Message::ToolResult(t)) if t.tool_name=="defer")
        {
            // Close the response before a single acknowledgement token.
            return rpi_ai::event_stream::create_assistant_message_event_stream().1;
        }
        crate::fixture::reply(m, create(), None)
    });
    let running = pa
        .gate
        .install(epoch.as_str().unwrap(), || {
            let h = Harness::open(&path, OWNER, model, stream)
                .map_err(|_| Failure::Unavailable)?;
            Running::bind(gateway, h)
        })
        .unwrap_or_else(|_| panic!("bind"));
    let message = input("请在 2100 年 4 月 9 日十二点半提醒我交回票据。");
    let id = message["inputId"].as_str().unwrap().to_owned();
    submit(&pa, &epoch, &account, &message).await;
    assert_eq!(settled(&running.harness, &id).await, "interrupted");
    let first = schedule::load(&running.harness, &id).unwrap();
    assert_eq!(first.revision, 1);
    let snapshot = running.harness.snapshot().unwrap();
    assert!(
        snapshot
            .messages
            .iter()
            .all(|m| m.reply_to.as_deref() != Some(id.as_str()))
    );
    assert!(snapshot.tasks.is_empty());
    drop(pa);
    drop(running);

    let (reopened, epoch) = catalog::signed_in(&path, &account, true).await;
    let read = async || {
        data(
            reopened
                .pa_schedules_get(request(
                    &epoch,
                    json!({"cursor":null,"planId":null}),
                ))
                .await
                .unwrap(),
        )
    };
    let saved = read().await;
    assert_eq!(saved["items"].as_array().unwrap().len(), 1, "{saved}");
    assert_eq!(saved["items"][0]["plan"]["planId"], id);
    assert_eq!(saved["items"][0]["revision"], "1");
    assert_eq!(saved["items"][0]["plan"]["text"], "交回票据");
    assert_eq!(saved["items"][0]["plan"]["notify"], false);
    data(
        reopened
            .pa_input_submit(request(&epoch, message))
            .await
            .unwrap(),
    );
    assert_eq!(read().await, saved);
    let active = reopened
        .gate
        .running(epoch.as_str().unwrap())
        .ok()
        .flatten()
        .unwrap();
    assert_eq!(active.gateway.requests(), 0);
    assert!(active.harness.snapshot().unwrap().tasks.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_late_tool_after_speaking_cannot_create_a_reminder() {
    let (root, _stub, gateway, _) = local_gateway();
    let path = root.path().join("read");
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) = catalog::signed_in(&path, &account, true).await;
    let (model, _) = crate::fixture::sample();
    let stream = stream_fn(move |m, c, _| {
        let output = match c.messages.last() {
            Some(Message::ToolResult(t)) if t.tool_name == "say" => create(),
            Some(Message::ToolResult(_)) => Content::text("done"),
            _ => Content::tool_call(
                "answer",
                "say",
                json!({"text":"没有待办。","kind":"answer"}),
            ),
        };
        crate::fixture::reply(m, output, None)
    });
    let running = pa
        .gate
        .install(epoch.as_str().unwrap(), || {
            let h = Harness::open(&path, OWNER, model, stream)
                .map_err(|_| Failure::Unavailable)?;
            Running::bind(gateway, h)
        })
        .unwrap_or_else(|_| panic!("bind"));
    let message = input("我有什么待办？");
    submit(&pa, &epoch, &account, &message).await;
    let _ =
        settled(&running.harness, message["inputId"].as_str().unwrap()).await;
    assert!(schedule::page(&running.harness, None).unwrap().is_empty());
    assert!(
        running
            .harness
            .snapshot()
            .unwrap()
            .messages
            .iter()
            .any(|m| m.text == "没有待办。")
    );
}
