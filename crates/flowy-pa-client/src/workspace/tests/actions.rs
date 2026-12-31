use super::*;
use rpi_agent::stream_fn;
use rpi_ai::{Content, Message};

mod reminders;
mod window;

const READ: &str = "morning-brief:history";
const GENERATE: &str = "morning-brief:generate";

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn first_main_request_explains_only_current_application_actions() {
    for enabled in [false, true] {
        let (root, _stub, gateway, _) = local_gateway();
        let path = root.path().join("main");
        let account = TcpListener::bind("127.0.0.1:0").unwrap();
        let (pa, epoch) =
            super::catalog::signed_in(&path, &account, true).await;
        let (model, _) = crate::fixture::sample();
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let stream = stream_fn(move |m, c, _| {
            let catalog = c
                .tools
                .iter()
                .find(|t| t.name == "execute_action")
                .map(|t| t.description.clone());
            let _ = tx.send(catalog);
            crate::fixture::reply(m, Content::text("done"), None)
        });
        let active = pa
            .gate
            .install(epoch.as_str().unwrap(), || {
                let h = Harness::open(&path, OWNER, model, stream)
                    .map_err(|_| Failure::Unavailable)?;
                crate::due::set_enabled(&h, enabled)
                    .map_err(|_| Failure::Unavailable)?;
                Running::bind(gateway, h)
            })
            .unwrap_or_else(|_| panic!("binding failed"));
        active
            .harness
            .submit_once(&key(), "总结今天还要我处理的事")
            .unwrap();
        let description =
            tokio::time::timeout(Duration::from_secs(20), rx.recv())
                .await
                .unwrap()
                .unwrap();
        if !enabled {
            assert!(
                description.is_none(),
                "disabled application still offered"
            );
            continue;
        }
        let description = description.unwrap();
        let mut catalog = Vec::new();
        for action in flowy_morning_brief::actions(true) {
            assert!(
                description.contains(action.name)
                    && description.contains(action.description),
                "no first-turn purpose for {}",
                action.name
            );
            let args: Vec<_> = action
                .optional_strings
                .iter()
                .map(|n| json!({"name":n,"type":"string","required":false}))
                .collect();
            catalog.push(json!({"name":action.name,"description":action.description,
                "sideEffects":action.effect,"requiresApproval":false,"arguments":args}));
        }
        assert!(description.contains(&json!(catalog).to_string()));
        assert!(!description.contains("core:show_file"));
        assert_eq!(active.gateway.requests(), 0);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn actual_main_turn_can_find_read_and_invoke_an_enabled_application() {
    check_action_chain(Caller::Main).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn attachments_preserve_history_but_never_grant_application_writes() {
    check_action_chain(Caller::MainWithUpload).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn work_reads_granted_history_alongside_local_actions_without_generation()
{
    check_action_chain(Caller::Work).await;
}
enum Caller {
    Main,
    MainWithUpload,
    Work,
}

async fn check_action_chain(caller: Caller) {
    let work = matches!(caller, Caller::Work);
    let attached = matches!(caller, Caller::MainWithUpload);
    let (root, _stub, gateway, _) = local_gateway();
    let path = root.path().join("main");
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) = super::catalog::signed_in(&path, &account, true).await;
    let (model, _) = crate::fixture::sample();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let stream = stream_fn(move |m, c, opts| {
        if work
            && !opts
                .session_id
                .as_deref()
                .unwrap_or_default()
                .starts_with("work/")
        {
            let reply = if opts
                .session_id
                .as_deref()
                .unwrap_or_default()
                .starts_with("chat/")
                && !matches!(c.messages.last(), Some(Message::ToolResult(_)))
            {
                Content::tool_call(
                    "start",
                    "chat_start",
                    json!({"title":"history","brief":"Read past briefs."}),
                )
            } else {
                Content::text("done")
            };
            return crate::fixture::reply(m, reply, None);
        }
        let call = match c.messages.last() {
            Some(Message::ToolResult(r)) => {
                let value = serde_json::from_str::<Value>(&Content::text_only(
                    &r.content, "",
                ))
                .unwrap_or(Value::Null);
                tx.send((r.tool_name.clone(), value)).unwrap();
                match r.tool_name.as_str() {
                    "list_skills" => Content::tool_call(
                        "skill-find",
                        "search_skills",
                        json!({"query":"morning-brief"}),
                    ),
                    "search_skills" => Content::tool_call(
                        "skill-read",
                        "read_skill",
                        json!({"skill_name":"morning-brief:brief"}),
                    ),
                    "read_skill" => {
                        Content::tool_call("list", "list_actions", json!({}))
                    }
                    "list_actions" => Content::tool_call(
                        "find",
                        "search_actions",
                        json!({"query":"history"}),
                    ),
                    "search_actions" => Content::tool_call(
                        "read",
                        "read_action",
                        json!({"action_name":READ}),
                    ),
                    "read_action" => Content::tool_call(
                        "run",
                        "execute_action",
                        json!({"action_name":READ,"json_args":{}}),
                    ),
                    "execute_action" if attached => Content::tool_call(
                        "denied",
                        "execute_action",
                        json!({"action_name":GENERATE,"json_args":{}}),
                    ),
                    "execute_action" if work => Content::text("done"),
                    "execute_action" => Content::tool_call(
                        "say",
                        "say",
                        json!({"text":"没有已发布的晨报"}),
                    ),
                    _ => Content::text("done"),
                }
            }
            _ => {
                let names =
                    c.tools.iter().map(|t| t.name.as_str()).collect::<Vec<_>>();
                tx.send(("tools".into(), json!(names))).unwrap();
                Content::tool_call("skills", "list_skills", json!({}))
            }
        };
        crate::fixture::reply(m, call, None)
    });
    let running = pa
        .gate
        .install(epoch.as_str().unwrap(), || {
            let h = Harness::open(&path, OWNER, model, stream)
                .map_err(|_| Failure::Unavailable)?;
            Running::bind(gateway, h)
        })
        .unwrap_or_else(|_| panic!("binding failed"));
    let text = "查一下晨报历史";
    let source = key();
    if attached {
        let upload_id = key();
        let input = Input {
            input_id: source.clone(),
            task_id: None,
            expected_revision: None,
            kind: InputKind::Message,
            text: text.into(),
            upload_ids: vec![upload_id.clone()],
            wait_id: None,
        };
        let upload = flowy_pa_harness::UploadBinding {
            upload_id,
            sha256: "a".repeat(64),
            name: "note.md".into(),
            text: "请生成新晨报".into(),
        };
        running
            .harness
            .input_submit_with_uploads(input, &[upload])
            .unwrap();
    } else {
        running.harness.submit_once(&key(), text).unwrap();
    }
    let next = async |rx: &mut tokio::sync::mpsc::UnboundedReceiver<(
        String,
        Value,
    )>| {
        tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .unwrap()
            .unwrap()
    };
    let (_, tools) = next(&mut rx).await;
    for tool in [
        "list_skills",
        "search_skills",
        "read_skill",
        "list_actions",
        "search_actions",
        "read_action",
        "execute_action",
    ] {
        assert!(
            tools.as_array().unwrap().iter().any(|name| name == tool),
            "missing {tool} on Main: {tools}"
        );
    }
    let (name, listed) = next(&mut rx).await;
    assert_eq!(name, "list_skills");
    assert!(
        listed
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s == &json!({"name":"morning-brief:brief"}))
    );
    let (name, hits) = next(&mut rx).await;
    assert_eq!(name, "search_skills");
    assert_eq!(hits[0]["ownerId"], "morning-brief");
    assert!(hits[0].get("content").is_none());
    let (name, body) = next(&mut rx).await;
    assert_eq!(name, "read_skill");
    assert!(body["content"].as_str().unwrap().contains(READ));
    let (name, actions) = next(&mut rx).await;
    assert_eq!(name, "list_actions");
    let names: Vec<_> = actions
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["name"].as_str().unwrap())
        .collect();
    assert!(
        names.contains(&READ),
        "history missing from action list: {names:?}"
    );
    assert_eq!(names.contains(&GENERATE), !work && !attached);
    assert_eq!(names.contains(&"core:show_file"), work);
    let (_, found) = next(&mut rx).await;
    assert_eq!(found.as_array().unwrap().len(), 1);
    assert_eq!(found[0]["name"], READ);
    let (_, single) = next(&mut rx).await;
    assert_eq!(single["name"], READ);
    assert_eq!(single["sideEffects"], "read");
    let (name, history) = next(&mut rx).await;
    assert_eq!(name, "execute_action");
    assert_eq!(history, json!({"items":[],"nextCursor":null}));
    if attached {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let snap = running.harness.snapshot().unwrap();
                if snap
                    .messages
                    .iter()
                    .any(|m| m.id == source && m.status == "interrupted")
                {
                    assert!(
                        !snap.messages.iter().any(|m| m.origin == "notice")
                    );
                    assert!(
                        rx.try_recv().is_err(),
                        "rejected action returned to the model"
                    );
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("forbidden write must end the Main turn");
    }
    assert_eq!(running.gateway.requests(), 0);
    account.set_nonblocking(true).unwrap();
    assert_eq!(
        account.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn work_delegates_to_a_read_only_explorer_and_resumes_only_by_id() {
    let (root, _stub, gateway, _) = local_gateway();
    let path = root.path().join("child");
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) = super::catalog::signed_in(&path, &account, true).await;
    let (model, _) = crate::fixture::sample();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let stream = stream_fn(move |m, c, opts| {
        let session = opts.session_id.clone().unwrap_or_default();
        let names = c.tools.iter().map(|t| t.name.clone()).collect::<Vec<_>>();
        let result = match c.messages.last() {
            Some(Message::ToolResult(r)) => Some((
                r.tool_call_id.as_str(),
                serde_json::from_str::<Value>(&Content::text_only(
                    &r.content, "",
                ))
                .unwrap_or(Value::Null),
            )),
            _ => None,
        };
        let call = if session.starts_with("chat/") {
            if result.is_none() {
                Content::tool_call(
                    "delegate",
                    "chat_start",
                    json!({"title":"look","brief":"Explore a private working document."}),
                )
            } else {
                Content::text("done")
            }
        } else if session.contains("/child/") {
            let seen = serde_json::to_string(&c.messages)
                .unwrap()
                .contains("FIRST FINDING");
            tx.send(json!({"actions":c.tools.iter().find(|t|t.name=="execute_action").map(|t|t.parameters.as_value()["properties"]["action_name"]["enum"].clone()),"type":"child","session":session,"names":names,"seen":seen})).unwrap();
            Content::text(if seen {
                "SECOND FINDING"
            } else {
                "FIRST FINDING"
            })
        } else if session.starts_with("work/") {
            let explore = format!(
                "sa_{:.16}",
                format!("{:x}", Sha256::digest("assistant:explore"))
            );
            match result {
                None => {
                    tx.send(json!({"type":"work","session":session,"tools":names,"explore":explore})).unwrap();
                    Content::tool_call(
                        "fresh",
                        &explore,
                        json!({"prompt":"inspect"}),
                    )
                }
                Some(("fresh", reply)) => {
                    tx.send(json!({"type":"reply","data":reply})).unwrap();
                    Content::tool_call(
                        "resume",
                        &explore,
                        json!({"prompt":"continue","resumeSessionId":reply["sessionId"]}),
                    )
                }
                Some(("resume", reply)) => {
                    tx.send(json!({"type":"result","data":reply})).unwrap();
                    Content::text("complete")
                }
                _ => Content::text("unexpected"),
            }
        } else {
            Content::text("done")
        };
        crate::fixture::reply(m, call, None)
    });
    let running = pa
        .gate
        .install(epoch.as_str().unwrap(), || {
            let h = Harness::open(&path, OWNER, model, stream)
                .map_err(|_| Failure::Unavailable)?;
            Running::bind(gateway, h)
        })
        .unwrap_or_else(|_| panic!("session binding"));
    running
        .harness
        .submit_once(&key(), "Explore a private working document.")
        .unwrap();
    let next = async |rx: &mut tokio::sync::mpsc::UnboundedReceiver<Value>| {
        tokio::time::timeout(Duration::from_secs(6), rx.recv())
            .await
            .unwrap()
            .unwrap()
    };
    let root = next(&mut rx).await;
    assert_eq!(root["type"], "work");
    assert!(
        root["tools"].as_array().unwrap().contains(&root["explore"]),
        "exploration tool absent: {root}"
    );
    let child = next(&mut rx).await;
    assert_eq!(child["type"], "child");
    assert_eq!(child["actions"], json!([READ]));
    let names = child["names"].as_array().unwrap();
    assert!(
        names.contains(&json!("list_skills")),
        "child cannot discover available skills"
    );
    assert!(names.contains(&json!("read")) && names.contains(&json!("Grep")));
    assert!(!names.iter().any(|n| matches!(
        n.as_str(),
        Some("edit" | "write" | "TodoWrite" | "progress_report")
    ) || n.as_str().unwrap().starts_with("sa_")));
    let receipt = next(&mut rx).await;
    assert_eq!(receipt["data"]["output"], "FIRST FINDING");
    let second = next(&mut rx).await;
    assert_eq!(second["session"], child["session"]);
    assert_eq!(second["seen"], true);
    let result = next(&mut rx).await;
    assert_eq!(result["data"]["sessionId"], receipt["data"]["sessionId"]);
    assert_eq!(result["data"]["output"], "SECOND FINDING");
    assert_eq!(running.gateway.requests(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn main_writes_reads_and_edits_scoped_memory_without_delivering_a_file() {
    let (root, _stub, gateway, _) = local_gateway();
    let path = root.path().join("mem");
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) = super::catalog::signed_in(&path, &account, true).await;
    let (model, _) = crate::fixture::sample();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let stream = stream_fn(move |m, c, _| {
        let path = "memory/chats/main.md";
        let message = match c.messages.last() {
            Some(Message::ToolResult(r)) => {
                let body = Content::text_only(&r.content, "");
                tx.send((r.tool_call_id.clone(), body)).unwrap();
                match r.tool_call_id.as_str() {
                    "create" => Content::tool_call(
                        "inspect",
                        "Read",
                        json!({"file_path":path}),
                    ),
                    "inspect" => Content::tool_call(
                        "correct",
                        "Edit",
                        json!({"file_path":path,"old_string":"Mondays","new_string":"Fridays"}),
                    ),
                    "correct" => Content::tool_call(
                        "names",
                        "Glob",
                        json!({"pattern":"memory/chats/*.md"}),
                    ),
                    "names" => Content::tool_call(
                        "hits",
                        "Grep",
                        json!({"pattern":"Fridays","path":"memory/chats","output_mode":"content"}),
                    ),
                    "hits" => Content::tool_call(
                        "confirm",
                        "say",
                        json!({"text":"Saved Fridays."}),
                    ),
                    _ => Content::text("done"),
                }
            }
            _ => {
                tx.send((
                    "tools".to_string(),
                    json!(
                        c.tools
                            .iter()
                            .map(|t| t.name.clone())
                            .collect::<Vec<_>>()
                    )
                    .to_string(),
                ))
                .unwrap();
                Content::tool_call(
                    "create",
                    "Write",
                    json!({"file_path":path,"content":"# Main\nMondays"}),
                )
            }
        };
        crate::fixture::reply(m, message, None)
    });
    let running = pa
        .gate
        .install(epoch.as_str().unwrap(), || {
            let h = Harness::open(&path, OWNER, model, stream)
                .map_err(|_| Failure::Unavailable)?;
            Running::bind(gateway, h)
        })
        .unwrap_or_else(|_| panic!("binding"));
    running
        .harness
        .submit_once(&key(), "Remember Fridays here instead of Mondays.")
        .unwrap();
    for (step, expected) in [
        ("tools", "Write"),
        ("create", "memory/chats/main.md"),
        ("inspect", "Mondays"),
        ("correct", "memory/chats/main.md"),
        ("names", "main.md"),
        ("hits", "Fridays"),
    ] {
        let (id, result) =
            tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .unwrap()
                .unwrap();
        assert_eq!(id, step);
        assert!(result.contains(expected), "{step}: {result}");
    }
    let snapshot = running.harness.snapshot().unwrap();
    assert!(snapshot.tasks.is_empty());
    assert!(snapshot.messages.iter().all(|m| m.assets.is_empty()));
    assert_eq!(running.gateway.requests(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn work_orchestration_explains_and_runs_both_writing_roles() {
    let (root, _stub, gateway, _) = local_gateway();
    let path = root.path().join("delegation");
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) = super::catalog::signed_in(&path, &account, true).await;
    let (model, _) = crate::fixture::sample();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let stream = stream_fn(move |m, c, opts| {
        let session = opts.session_id.clone().unwrap_or_default();
        let names = c.tools.iter().map(|t| t.name.clone()).collect::<Vec<_>>();

        let sys = c.system_prompt.as_deref().unwrap_or_default();
        let (id, raw) = match c.messages.last() {
            Some(Message::ToolResult(r)) => {
                (r.tool_call_id.as_str(), Content::text_only(&r.content, ""))
            }
            _ => ("begin", String::new()),
        };
        let delegate = |id: &str, role: &str| {
            Content::tool_call(
                id,
                format!("sa_{:.16}", format!("{:x}", Sha256::digest(role))),
                json!({"prompt":"prepare the app spec"}),
            )
        };
        let call = if session.starts_with("chat/") && id == "begin" {
            Content::tool_call(
                "start",
                "chat_start",
                json!({"title":"app","brief":"Explore a private working document."}),
            )
        } else if session.contains("/child/") {
            match id {
                "begin" if names.iter().any(|n| n == "edit") => {
                    if serde_json::to_string(&c.messages)
                        .unwrap()
                        .contains("verify privately")
                    {
                        tx.send(json!({"type":"resumed","session":session}))
                            .unwrap();
                        Content::text("checked")
                    } else {
                        Content::tool_call(
                            "plan",
                            "TodoWrite",
                            json!({"todos":[{"content":"verify privately","status":"pending"}]}),
                        )
                    }
                }
                "plan" => Content::tool_call(
                    "call_1",
                    "edit",
                    json!({"name":"spec.md","edits":[{"old_string":"start","new_string":"ready"}]}),
                ),
                "begin" => Content::tool_call(
                    "call_1",
                    "write",
                    json!({"name":"spec.md","content":"# start"}),
                ),
                _ => {
                    tx.send(json!({"actions":c.tools.iter().find(|t|t.name=="execute_action").map(|t|t.parameters.as_value()["properties"]["action_name"]["enum"].clone()),"type":id,"receipt":raw,"tools":names,"session":session})).unwrap();
                    Content::text("prepared")
                }
            }
        } else if session.starts_with("work/") {
            match id {
                "begin" => {
                    tx.send(json!({"type":"orchestration","prompt":sys}))
                        .unwrap();
                    delegate("draft", "assistant:assistant")
                }
                "draft" => delegate("change", "coding:coding"),
                "change" => {
                    let saved: Value = serde_json::from_str(&raw).unwrap();
                    Content::tool_call(
                        "resume",
                        format!(
                            "sa_{:.16}",
                            format!("{:x}", Sha256::digest("coding:coding"))
                        ),
                        json!({"prompt":"verify the change","resumeSessionId":saved["sessionId"]}),
                    )
                }
                "resume" => Content::tool_call(
                    "verify",
                    "read",
                    json!({"name":"spec.md"}),
                ),
                _ => {
                    tx.send(json!({"type":id,"text":raw})).unwrap();
                    Content::text("done")
                }
            }
        } else {
            Content::text("done")
        };
        crate::fixture::reply(m, call, None)
    });
    let running = pa
        .gate
        .install(epoch.as_str().unwrap(), || {
            let h = Harness::open(&path, OWNER, model, stream)
                .map_err(|_| Failure::Unavailable)?;
            Running::bind(gateway, h)
        })
        .unwrap_or_else(|_| panic!("session binding"));
    running
        .harness
        .submit_once(&key(), "Explore a private working document.")
        .unwrap();
    let next = async |rx: &mut tokio::sync::mpsc::UnboundedReceiver<Value>| {
        tokio::time::timeout(Duration::from_secs(6), rx.recv())
            .await
            .unwrap()
            .unwrap()
    };

    let first = next(&mut rx).await;
    let prompt = first["prompt"].as_str().unwrap();
    let created = next(&mut rx).await;
    let edited = next(&mut rx).await;
    assert_eq!(created["type"], "call_1");
    assert_eq!(edited["type"], "call_1");
    assert_ne!(created["session"], edited["session"]);
    assert!(
        edited["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|name| name == "TodoWrite")
    );
    for event in [&created, &edited] {
        assert_eq!(
            serde_json::from_str::<Value>(event["receipt"].as_str().unwrap())
                .unwrap()["path"],
            "spec.md"
        );
        assert_eq!(event["actions"], json!([READ]));
    }
    let last = next(&mut rx).await;
    assert_eq!(last["type"], "resumed");
    assert_eq!(last["session"], edited["session"]);
    let last = next(&mut rx).await;
    assert_eq!(last["type"], "verify");
    assert!(last["text"].as_str().unwrap().contains("# ready"));
    for role in ["assistant:assistant", "assistant:explore", "coding:coding"] {
        assert!(prompt.contains(role), "no delegation guidance for {role}");
        assert!(prompt.contains(&format!(
            "sa_{:.16}",
            format!("{:x}", Sha256::digest(role))
        )));
    }
    assert!(prompt.contains("resumeSessionId"));
    assert!(!prompt.contains("directly runnable examples"));
}
