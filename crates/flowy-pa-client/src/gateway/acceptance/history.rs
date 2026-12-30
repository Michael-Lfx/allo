//! Check that a natural-language request for an absent brief only observes history.
use super::*;

pub(super) fn first_page(context: &Context, id: &str) -> bool {
    // Only the response to this specific first-page read can attest to an
    // empty history or identify the latest publication.
    let [
        ..,
        rpi_ai::Message::Assistant(request),
        rpi_ai::Message::ToolResult(_),
    ] = context.messages.as_slice()
    else {
        return false;
    };
    let mut calls = request.content.iter().filter_map(|item| match item {
        rpi_ai::Content::ToolCall(call) => Some(call),
        _ => None,
    });
    let Some(call) = calls.next() else {
        return false;
    };
    !id.trim().is_empty()
        && calls.next().is_none()
        && call.id == id
        && call.name == "execute_action"
        && call.arguments
            == json!({"action_name":"morning-brief:history","json_args":{}})
}

fn requested_page(
    message: &AssistantMessage,
    id: &str,
    action: &str,
    args: Value,
) -> rpi_ai::Message {
    let mut request = message.clone();
    request.content.push(rpi_ai::Content::tool_call(
        id,
        "execute_action",
        json!({"action_name":action,"json_args":args}),
    ));
    rpi_ai::Message::Assistant(Box::new(request))
}

#[test]
fn empty_history_requires_a_complete_successful_action_page() {
    let (model, _) = crate::fixture::sample();
    let message =
        AssistantMessage::empty(model.api, model.provider, model.id, 0);
    let empty = json!({"items":[],"nextCursor":null});
    for (tool, failed, page, expected) in [
        ("execute_action", true, empty.clone(), false),
        ("read", false, empty.clone(), false),
        ("execute_action", false, json!({"items":[]}), false),
        (
            "execute_action",
            false,
            json!({"items":[],"nextCursor":"more"}),
            false,
        ),
        (
            "execute_action",
            false,
            json!({"items":[],"nextCursor":null,"error":"bad"}),
            false,
        ),
        ("execute_action", false, empty, true),
    ] {
        let result = serde_json::from_value(json!({
            "role":"toolResult","toolCallId":"test","toolName":tool,"timestamp":1,
            "isError":failed,"content":[{"type":"text","text":page.to_string()}]
        })).unwrap();
        let request = requested_page(
            &message,
            "test",
            "morning-brief:history",
            json!({}),
        );
        let outcome = call_shape(
            "",
            &Context::new(vec![request, result]),
            &message,
            json!({}),
        );
        assert_eq!(outcome["historyEmpty"] == true, expected);
    }
}

#[test]
fn history_cannot_borrow_another_actions_page_or_a_later_cursor() {
    let (model, _) = crate::fixture::sample();
    let message =
        AssistantMessage::empty(model.api, model.provider, model.id, 0);
    let failed:rpi_ai::Message=serde_json::from_value(json!({
        "role":"toolResult","toolCallId":"origin","toolName":"execute_action","timestamp":1,
        "isError":true,"content":[{"type":"text","text":"failed"}]
    })).unwrap();
    let name = "morning-brief:history";
    let original = requested_page(&message, "origin", name, json!({}));
    let head = uuid::Uuid::now_v7().to_string();
    for page in [
        json!({"items":[],"nextCursor":null}),
        json!({"items":[{"messageId":head}],"nextCursor":null}),
    ] {
        let ok:rpi_ai::Message=serde_json::from_value(json!({
            "role":"toolResult","toolCallId":"x","toolName":"execute_action","timestamp":2,
            "isError":false,"content":[{"type":"text","text":page.to_string()}]
        })).unwrap();
        for call in [
            None,
            Some(requested_page(&message, "y", name, json!({}))),
            Some(requested_page(&message, "x", "another:list", json!({}))),
            Some(requested_page(
                &message,
                "x",
                name,
                json!({"cursor":"page-2"}),
            )),
        ] {
            let mut messages = vec![original.clone(), failed.clone()];
            messages.extend(call);
            messages.push(ok.clone());
            let result =
                call_shape("", &Context::new(messages), &message, json!({}));
            assert!(result.get("historyEmpty").is_none());
            assert!(result.get("historyHead").is_none());
        }
        let valid = Context::new(vec![
            requested_page(&message, "x", name, json!({})),
            ok,
        ]);
        let result = call_shape("", &valid, &message, json!({}));
        if page["items"] == json!([]) {
            assert_eq!(result["historyEmpty"], true);
        } else {
            assert_eq!(result["historyHead"], head);
        }
    }
}

async fn empty_count(w: &Window) -> Check<usize> {
    let page = brief::history(w).await?;
    if page != json!({"items":[],"nextCursor":null}) {
        return Err("unexpected history page");
    }
    Ok(page["items"].as_array().ok_or("missing items")?.len())
}

async fn exercise(w: &Window, input: &str, checks: &mut Value) -> Check<()> {
    let before = empty_count(w).await?;
    if w.gateway.requests() != 0 || !w.snapshot()?.tasks.is_empty() {
        return Err("workspace was not idle");
    }
    w.submit(
        input,
        "只查看上一份晨报。如果没有，请只回复“还没有晨报”。不要新生成。",
        &[],
    )
    .await?;
    checks["accepted"] = json!(true);
    let view = w.wait(180, |s| documents::terminal(s, input)).await?;
    let done = view
        .messages
        .iter()
        .any(|m| m.id == input && m.status == "done");
    checks["terminal"] = json!(done);
    let replies = view
        .messages
        .iter()
        .filter(|m| m.origin == "main" && m.reply_to.as_deref() == Some(input))
        .collect::<Vec<_>>();
    let answer = matches!(replies.as_slice(),[m] if m.text.trim().trim_end_matches(['。','.'])=="还没有晨报");
    checks["reply"] = json!(answer);
    let initial = w.gateway.requests();
    let after = empty_count(w).await?;
    let missing = w
        .ipc
        .pa_brief_get(req(&w.epoch, json!({"inputId":input})))
        .await
        .map_err(|_| "lookup interrupted")?;
    let absent =
        missing["ok"] == false && missing["error"]["code"] == "NOT_FOUND";
    let plans = reminder::plans(w).await?.len();
    let current = w.snapshot()?;
    let tasks = current.tasks.len();
    let notices = current
        .messages
        .iter()
        .filter(|m| m.origin == "notice")
        .count();
    let delta = w.gateway.requests() - initial;
    let unchanged =
        absent && plans == 0 && tasks == 0 && notices == 0 && delta == 0;
    checks["unchanged"] = json!(unchanged);
    println!(
        "live_empty_history {}",
        json!({"input":input,"before":before,"after":after,"tasks":tasks,
        "notices":notices,"plans":plans,"read_delta":delta,"absent":absent,"spoken":replies.len(),"answer":answer})
    );
    let channel = format!("chat/{input}");
    let guard = w.gateway.0.turns.lock().map_err(|_| "missing turns")?;
    let mut read = false;
    let mut opened = false;
    for row in &guard.recent {
        let v = row.outcome.as_ref().ok_or("missing outcome")?;
        if row.reservation.as_ref() != Some(&channel)
            || v["lane"] != "main"
            || v["briefAction"] == true
        {
            return Err("unexpected work");
        }
        if v["historyEmpty"] == true && read {
            opened = true;
        }
        if v["briefHistory"] == true {
            read = true;
        }
    }
    checks["read"] = json!(read);
    checks["empty"] = json!(opened);
    (done && answer && unchanged && read && opened)
        .then_some(())
        .ok_or("unconfirmed empty history")
}

pub(super) async fn verify() -> Check<()> {
    let w = Window::start("history", 12).await?;
    let input = uuid::Uuid::now_v7().to_string();
    let mut checks = json!({"accepted":false,"terminal":false,"read":false,"empty":false,"reply":false,"unchanged":false});
    let run = exercise(&w, &input, &mut checks).await;
    println!(
        "live_scenario {}",
        json!({"scenario":"history","ok":run.is_ok(),"checks":checks})
    );
    brief::settle(w, vec![input], run).await
}
