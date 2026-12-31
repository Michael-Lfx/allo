//! Deterministic stream. No network and no direct document creation.
use rpi_agent::{StreamFn, stream_fn};
use rpi_ai::{
    Api, AssistantMessage, AssistantMessageEvent, Content, DoneReason, Message,
    Model, UserContent, event_stream::create_assistant_message_event_stream,
};
use serde_json::json;
use std::sync::Arc;
pub fn sample() -> (Model, StreamFn) {
    controlled(None, None)
}

pub fn controlled(
    hold: Option<Arc<tokio::sync::Notify>>,
    upload: Option<String>,
) -> (Model, StreamFn) {
    let mut model =
        Model::new("test", "test", Api::Other("local".into()), "local", "");
    model.context_window = 64000;
    model.max_tokens = 4096;
    let stream = stream_fn(move |m, c, _| {
        let user = c
            .messages
            .iter()
            .map_while(|t| match t {
                Message::User(u) => Some(match &u.content {
                    UserContent::Text(s) => s.clone(),
                    UserContent::Blocks(b) => Content::text_only(b, ""),
                }),
                _ => None,
            })
            .last()
            .unwrap_or_default();
        assert!(!user.trim().is_empty(), "fixture requires a user prompt");
        let last = match c.messages.last() {
            Some(Message::ToolResult(r)) => Some(r.tool_name.as_str()),
            _ => None,
        };
        let (title, file, body) = if user.contains("深圳") {
            (
                "深圳",
                "shenzhen.html",
                "<html><body><h1>深圳正文</h1><p>第三天盐田海鲜粥</p><script>hidden()</script></body></html>",
            )
        } else {
            ("SQLite", "fts5.md", "# SQLite 正文")
        };
        let wait_question = user.contains("受控询问")
            && c.tools.iter().any(|t| t.name == "write");
        let revision = user.contains("受控改稿")
            && c.tools.iter().any(|t| t.name == "write");
        let pause = if revision && last.is_none() {
            hold.clone()
        } else {
            None
        };
        let body = if revision {
            "# 修改后的 SQLite 正文"
        } else {
            body
        };
        let action = if wait_question && last.is_none() {
            Content::tool_call(
                "question",
                "ask_question",
                json!({"questions":[{"id":"q1","question":"请提供通知地点","type":"text"}]}),
            )
        } else if user.starts_with("<task_events>") {
            if last.is_none() {
                Content::tool_call(
                    "attach",
                    "say",
                    json!({"text":"文件已交付","complete":true}),
                )
            } else {
                Content::text("已报告")
            }
        } else if c.tools.iter().any(|t| t.name == "chat_start") {
            match last {
                None => Content::tool_call(
                    "new",
                    "chat_start",
                    if user == "SQLite A"
                        && let Some(id) = &upload
                    {
                        assert!(
                            matches!(c.messages.first(), Some(Message::User(message))
                            if matches!(&message.content, UserContent::Text(text)
                                if serde_json::from_str::<serde_json::Value>(text).unwrap()["attachments"][0]["upload_id"] == *id))
                        );
                        json!({"title":title,"brief":user,"upload_ids":[id]})
                    } else {
                        json!({"title":title,"brief":user})
                    },
                ),
                Some("chat_start") => Content::tool_call(
                    "accepted",
                    "say",
                    json!({"text":"已受理"}),
                ),
                _ => Content::text("已答复"),
            }
        } else {
            match last {
                None => Content::tool_call(
                    "draft",
                    "write",
                    json!({"name":file,"content":body}),
                ),
                Some("write") => Content::tool_call(
                    "show",
                    "execute_action",
                    json!({"action_name":"core:show_file","json_args":{"path":file}}),
                ),
                _ => Content::text("已完成"),
            }
        };
        reply(m, action, pause)
    });
    (model, stream)
}

pub(crate) fn reply(
    m: &Model,
    action: Content,
    pause: Option<Arc<tokio::sync::Notify>>,
) -> rpi_ai::AssistantMessageEventStream {
    let reason = if matches!(action, Content::ToolCall(_)) {
        DoneReason::ToolUse
    } else {
        DoneReason::Stop
    };
    let mut msg = AssistantMessage::empty(
        m.api.clone(),
        m.provider.clone(),
        m.id.clone(),
        0,
    );
    msg.stop_reason = reason.into();
    msg.content.push(action);
    let (mut tx, stream) = create_assistant_message_event_stream();
    tokio::spawn(async move {
        if let Some(hold) = pause {
            hold.notified().await;
        }
        tx.push(AssistantMessageEvent::Start {
            partial: Arc::new(msg.clone()),
        })
        .await;
        tx.push(AssistantMessageEvent::Done {
            reason,
            message: msg,
        })
        .await;
    });
    stream
}
