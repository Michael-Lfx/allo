use super::*;
use rpi_agent::stream_fn;
use rpi_ai::{Content, Message};

mod window;

const READ: &str = "morning-brief:history";
const GENERATE: &str = "morning-brief:generate";

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn actual_main_turn_can_find_read_and_invoke_an_enabled_application() {
    let (root, _stub, gateway, _) = local_gateway();
    let path = root.path().join("main");
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) = super::catalog::signed_in(&path, &account, true).await;
    let (model, _) = crate::fixture::sample();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let stream = stream_fn(move |m, c, _| {
        let call = match c.messages.last() {
            Some(Message::ToolResult(r)) => {
                let value = serde_json::from_str::<Value>(&Content::text_only(
                    &r.content, "",
                ))
                .unwrap_or(Value::Null);
                tx.send((r.tool_name.clone(), value)).unwrap();
                match r.tool_name.as_str() {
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
                Content::tool_call("list", "list_actions", json!({}))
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
    running
        .harness
        .submit_once(&key(), "查一下晨报历史")
        .unwrap();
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
    let (name, actions) = next(&mut rx).await;
    assert_eq!(name, "list_actions");
    let names: Vec<_> = actions
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["name"].as_str().unwrap())
        .collect();
    assert!(names.contains(&READ) && names.contains(&GENERATE));
    assert!(!names.contains(&"core:show_file"));
    let (_, found) = next(&mut rx).await;
    assert_eq!(found.as_array().unwrap().len(), 1);
    assert_eq!(found[0]["name"], READ);
    let (_, single) = next(&mut rx).await;
    assert_eq!(single["name"], READ);
    assert_eq!(single["sideEffects"], "read");
    let (name, history) = next(&mut rx).await;
    assert_eq!(name, "execute_action");
    assert_eq!(history, json!({"items":[],"nextCursor":null}));
    assert_eq!(running.gateway.requests(), 0);
    account.set_nonblocking(true).unwrap();
    assert_eq!(
        account.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}
