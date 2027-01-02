use super::routing_tests::{IDS, closed_snapshot, local_gateway, read_payload};
use super::*;
use std::{
    io::Write,
    net::{TcpListener, TcpStream},
};

pub(super) async fn receive(
    listener: &TcpListener,
) -> (TcpStream, String, Value) {
    let socket = tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            match listener.accept() {
                Ok((socket, _)) => break socket,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    tokio::time::sleep(Duration::from_millis(5)).await
                }
                Err(e) => panic!("loopback failed: {e}"),
            }
        }
    })
    .await
    .expect("missing loopback request");
    read_request(socket).await
}

async fn read_request(socket: TcpStream) -> (TcpStream, String, Value) {
    tokio::task::spawn_blocking(move || {
        socket.set_nonblocking(false).unwrap();
        let (turn, payload) = read_payload(&socket);
        (socket, turn, payload)
    })
    .await
    .unwrap()
}

pub(super) fn respond(mut socket: TcpStream, status: u16, body: &str) {
    write!(socket, "HTTP/1.1 {status} Response\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
}

fn delegate(socket: TcpStream, brief: &str) {
    let depth = if brief == "task-A" { "quick" } else { "deep" };
    let args = json!({"title":"same","brief":brief,"depth":depth});
    respond_tool(socket, brief, "chat_start", args);
}

fn respond_tool(socket: TcpStream, id: &str, name: &str, args: Value) {
    let tool = json!({"index":0,"id":id,"type":"function","function":{"name":name,"arguments":args.to_string()}});
    let data = json!({"choices":[{"index":0,"delta":{"role":"assistant","tool_calls":[tool]},"finish_reason":"tool_calls"}]});
    respond(socket, 200, &format!("data: {data}\n\ndata: [DONE]\n\n"));
}
const DONE: &str = "data: {\"choices\":[{\"delta\":{\"content\":\"done\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn independent_work_revisions_keep_their_routes_in_both_orders() {
    for order in [["task-A", "task-B"], ["task-B", "task-A"]] {
        let workspace = tempfile::tempdir().unwrap();
        let (_auth, listener, gateway, models) = local_gateway();
        *gateway.0.routes.lock().unwrap() = models;
        listener.set_nonblocking(true).unwrap();
        let harness = crate::client::open_account_harness(
            &gateway,
            workspace.path(),
            &tokio::runtime::Handle::current(),
        )
        .unwrap();
        let input = harness.submit("two independent tasks").unwrap();
        let mut main = Vec::new();
        let mut a = Vec::new();
        let mut b = Vec::new();
        let mut held_a = None;
        let mut held_b = None;
        for _ in 0..6 {
            let (socket, turn, payload) = receive(&listener).await;
            let model = payload["model"].as_str().unwrap();
            if payload["tools"]
                .as_array()
                .unwrap()
                .iter()
                .any(|t| t["function"]["name"] == "chat_start")
            {
                assert_eq!(model, IDS[0]);
                if main.len() < 2 {
                    delegate(socket, order[main.len()]);
                } else {
                    respond(socket, 200, DONE);
                }
                main.push(turn);
                continue;
            }
            let messages = payload["messages"].to_string();
            if messages.contains("task-A") {
                assert!(!messages.contains("task-B"));
                assert!(messages.contains("Requested depth: quick"));
                assert_eq!(model, IDS[a.len()]);
                if a.is_empty() {
                    respond(
                        socket,
                        503,
                        r#"{"error":{"code":"model_unavailable"}}"#,
                    );
                } else {
                    held_a = Some(socket);
                }
                a.push(turn);
            } else {
                assert!(messages.contains("task-B"));
                assert!(messages.contains("Requested depth: deep"));
                assert_eq!(model, IDS[0]);
                held_b = Some(socket);
                b.push(turn);
            }
        }
        assert_eq!((main.len(), a.len(), b.len()), (3, 2, 1));
        let tasks = harness.snapshot().unwrap().tasks;
        let task = |name: &str| {
            tasks.iter().find(|t| t.requests[0].brief == name).unwrap()
        };
        let a_id = task("task-A").id.clone();
        let b_id = task("task-B").id.clone();
        assert_ne!(a_id, b_id);
        let change=serde_json::from_value(json!({"inputId":uuid::Uuid::now_v7().to_string(),"taskId":b_id,"expectedRevision":"1","kind":"message","text":"updated B","uploadIds":[],"waitId":null})).unwrap();
        let receipt = harness.input_submit(change).unwrap();
        assert_eq!(receipt.links[0].revision, "2");
        // A superseded revision must not spend a fallback request even
        // when its original route explicitly allows a retry.
        if order[0] == "task-A" {
            respond(
                held_b.unwrap(),
                503,
                r#"{"error":{"code":"model_unavailable"}}"#,
            );
        } else {
            respond(held_b.unwrap(), 403, "");
        }
        let (socket, turn, payload) = receive(&listener).await;
        assert!(
            payload["messages"].to_string().contains("updated B"),
            "obsolete B v1 sent an extra request to {}",
            payload["model"]
        );
        assert_eq!(payload["model"], IDS[0]);
        let messages = payload["messages"].to_string();
        assert!(!messages.contains("task-A"));
        assert!(messages.contains("Requested depth: deep"));
        b.push(turn);
        respond(socket, 403, "");
        respond(held_a.unwrap(), 403, "");
        tokio::time::timeout(Duration::from_secs(6), async {
            while !harness
                .snapshot()
                .unwrap()
                .tasks
                .iter()
                .all(|t| t.status == "interrupted")
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(gateway.requests(), 7);
        assert_eq!(
            gateway
                .recorded_attempts(&input)
                .unwrap()
                .into_iter()
                .map(|r| r.turn_id)
                .collect::<Vec<_>>(),
            main
        );
        drop(harness);
        assert!(gateway.wait_for_idle(Duration::from_secs(5)));
        closed_snapshot(workspace.path()).await;
        let (_auth2, listener2, reopened, models) = local_gateway();
        *reopened.0.routes.lock().unwrap() = models;
        listener2.set_nonblocking(true).unwrap();
        let again = crate::client::open_account_harness(
            &reopened,
            workspace.path(),
            &tokio::runtime::Handle::current(),
        )
        .unwrap();
        reopened.refresh_catalog(&AvailableModels::default());
        assert!(!reopened.has_route());
        let restored = again.snapshot().unwrap().tasks;
        assert_eq!(restored.iter().find(|t| t.id == a_id).unwrap().revision, 1);
        assert_eq!(restored.iter().find(|t| t.id == b_id).unwrap().revision, 2);
        assert_eq!(reopened.requests(), 0);
        assert_eq!(
            listener2.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        println!(
            "independentWork main={} A={} B={} reopened={}",
            main.len(),
            a.len(),
            b.len(),
            reopened.requests()
        );
        for (id, rev, expected) in
            [(&a_id, 1, &a[..]), (&b_id, 1, &b[..1]), (&b_id, 2, &b[1..])]
        {
            let source = format!("work/{id}/{rev}");
            let recorded = reopened
                .recorded_attempts(&source)
                .expect("query original work attempts");
            println!("workRevision={rev} retainedAttempts={}", recorded.len());
            assert_eq!(
                recorded
                    .iter()
                    .map(|r| r.turn_id.clone())
                    .collect::<Vec<_>>(),
                expected
            );
            assert!(
                recorded.iter().all(|r| r.session == source
                    && r.inference == recorded[0].inference)
            );
            for (n, row) in recorded.iter().enumerate() {
                assert_eq!(row.route, IDS[n]);
            }
        }
        assert_eq!(
            reopened
                .reserved_attempts_for_input(&format!("work/{a_id}/2"))
                .unwrap(),
            0
        );
        let b_first = reopened
            .recorded_attempts(&format!("work/{b_id}/1"))
            .unwrap();
        let b_next = reopened
            .recorded_attempts(&format!("work/{b_id}/2"))
            .unwrap();
        assert_ne!(b_first[0].inference, b_next[0].inference);
        assert_eq!(reopened.requests(), 0);
        drop(again);
        closed_snapshot(workspace.path()).await;
        super::billing_tests::verify_actual_attempts(
            workspace.path(),
            [format!("work/{a_id}/1"), format!("work/{b_id}/2")],
            [a[0].clone(), a[1].clone(), b[1].clone()],
        )
        .await;
        closed_snapshot(workspace.path()).await;
        super::billing_tests::tasks::check_reopened(
            workspace.path(),
            [&a_id, &b_id],
            [&a[0], &a[1], &b[0], &b[1]],
        )
        .await;
        closed_snapshot(workspace.path()).await;
        let (_auth3, listener3, other) =
            super::routing_tests::account_with_local_billing(2);
        let _workspace = crate::client::open_account_harness(
            &other,
            workspace.path(),
            &tokio::runtime::Handle::current(),
        )
        .unwrap();
        for source in
            [&input, &format!("work/{a_id}/1"), &format!("work/{b_id}/2")]
        {
            assert_eq!(other.reserved_attempts_for_input(source).unwrap(), 0);
        }
        assert_eq!(other.requests(), 0);
        assert_eq!(
            listener3.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_omitted_upload_selection_gets_one_effect_free_correction() {
    use flowy_pa_harness::{Input, UploadBinding};
    for (correct, premature_ack, empty) in [
        (true, false, false),
        (false, false, false),
        (true, true, false),
        (true, false, true),
        (false, true, true),
    ] {
        let workspace = tempfile::tempdir().unwrap();
        let (_auth, listener, gateway, models) = local_gateway();
        *gateway.0.routes.lock().unwrap() = models;
        listener.set_nonblocking(true).unwrap();
        let harness = crate::client::open_account_harness(
            &gateway,
            workspace.path(),
            &tokio::runtime::Handle::current(),
        )
        .unwrap();
        let doc = |text: &str| UploadBinding {
            name: "资料.txt".into(),
            text: text.into(),
            upload_id: uuid::Uuid::now_v7().to_string(),
            sha256: format!("{:x}", Sha256::digest(text)),
        };
        let files = [doc("library-317"), doc("private-924")];
        let input:Input = serde_json::from_value(json!({
            "inputId":uuid::Uuid::now_v7().to_string(),"taskId":null,"expectedRevision":null,
            "kind":"message","text":"按第一份资料写入门","uploadIds":[files[0].upload_id,files[1].upload_id],"waitId":null
        })).unwrap();
        let key = input.input_id.clone();
        harness.input_submit_with_uploads(input, &files).unwrap();
        let (first, _, payload) = receive(&listener).await;
        let messages = payload["messages"].as_array().unwrap();
        let current = messages
            .iter()
            .filter(|m| m["role"] == "user")
            .map(|m| m["content"].to_string())
            .collect::<Vec<_>>()
            .join("");
        let system = messages
            .iter()
            .filter(|m| m["role"] == "system")
            .map(|m| m["content"].to_string())
            .collect::<Vec<_>>()
            .join("");
        assert!(current.contains("按第一份资料写入门"));
        assert!(
            files.iter().all(|file| current.contains(&file.upload_id)
                && current.contains(&file.name)
                && !current.contains(&file.text)),
            "current message must carry its own attachment references"
        );
        assert!(
            !system.contains(&files[0].name),
            "untrusted names must not be system instructions"
        );
        let mut args = json!({"title":"入门","brief":"整理图书馆培训"});
        if empty {
            args["upload_ids"] = json!([]);
        }
        if premature_ack {
            let calls = json!([
                {"index":0,"id":"first","type":"function","function":{"name":"chat_start","arguments":args.to_string()}},
                {"index":1,"id":"early","type":"function","function":{"name":"say","arguments":json!({"text":"已开始了"}).to_string()}}
            ]);
            let chunk = json!({"choices":[{"index":0,"delta":{"role":"assistant","tool_calls":calls},"finish_reason":"tool_calls"}]});
            respond(first, 200, &format!("data: {chunk}\n\ndata: [DONE]\n\n"));
        } else {
            respond_tool(first, "first", "chat_start", args.clone());
        }
        tokio::time::timeout(Duration::from_secs(6), async {
            while gateway.requests() == 1
                && harness.snapshot().unwrap().messages[0].status == "running"
            {
                tokio::time::sleep(Duration::from_millis(8)).await;
            }
        })
        .await
        .unwrap();
        assert!(harness.snapshot().unwrap().tasks.is_empty());
        assert_eq!(
            harness.snapshot().unwrap().messages.len(),
            1,
            "an unresolved commission cannot be acknowledged"
        );
        assert_eq!(
            gateway.requests(),
            2,
            "missing a selection must permit explicit correction"
        );
        let (next, _, body) = receive(&listener).await;
        let messages = body["messages"].to_string();
        assert!(messages.contains("upload_selection_required"));
        if premature_ack {
            assert!(messages.contains("acknowledgement_withheld"));
        }
        assert!(
            files.iter().all(|f| messages.contains(&f.upload_id)
                && !messages.contains(&f.text))
        );
        if correct {
            args["upload_ids"] = json!([files[0].upload_id]);
        }
        respond_tool(next, "retry", "chat_start", args);
        if correct {
            let mut workers = 0;
            for _ in 0..2 {
                let (socket, _, payload) = receive(&listener).await;
                let messages = payload["messages"].to_string();
                if payload["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|t| t["function"]["name"] == "write")
                {
                    workers += 1;
                    assert!(messages.contains(&files[0].text));
                    assert!(!messages.contains(&files[1].text));
                    respond(socket, 403, "");
                } else {
                    respond(socket, 200, DONE);
                }
            }
            assert_eq!(workers, 1);
            let tasks = harness.snapshot().unwrap().tasks;
            assert_eq!(tasks.len(), 1);
            assert_eq!(tasks[0].source, key);
            assert_eq!(
                tasks[0].requests[0].upload_ids,
                [files[0].upload_id.clone()]
            );
            let target = &tasks[0].id;
            let update = doc("catalog-268");
            let edit:Input=serde_json::from_value(json!({
                "inputId":uuid::Uuid::now_v7().to_string(),"taskId":null,"expectedRevision":null,
                "kind":"message","text":"补上这份目录","uploadIds":[update.upload_id],"waitId":null
            })).unwrap();
            let edit_id = edit.input_id.clone();
            harness
                .input_submit_with_uploads(edit, std::slice::from_ref(&update))
                .unwrap();
            let (first, _, _) = receive(&listener).await;
            let mut args = json!({"chatId":target,"text":"增补目录"});
            if empty {
                args["upload_ids"] = json!([]);
            }
            respond_tool(first, "edit", "chat_send", args.clone());
            let (retry, _, payload) = receive(&listener).await;
            assert!(
                payload["messages"]
                    .to_string()
                    .contains("upload_selection_required")
            );
            assert_eq!(harness.snapshot().unwrap().tasks[0].revision, 1);
            assert!(harness.input_get(&edit_id).unwrap().links.is_empty());
            args["upload_ids"] = json!([update.upload_id]);
            respond_tool(retry, "edit-retry", "chat_send", args);
            for _ in 0..2 {
                let (socket, _, payload) = receive(&listener).await;
                if payload["tools"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|t| t["function"]["name"] == "write")
                {
                    let messages = payload["messages"].to_string();
                    assert!(
                        messages.contains(&update.text)
                            && messages.contains(&files[0].text)
                    );
                    assert!(!messages.contains(&files[1].text));
                    respond(socket, 403, "");
                } else {
                    respond(socket, 200, DONE);
                }
            }
            let view = harness.snapshot().unwrap();
            assert_eq!(view.tasks.len(), 1);
            let revised = &view.tasks[0];
            assert_eq!(
                (&revised.id, revised.revision, revised.received),
                (target, 2, 2)
            );
            assert_eq!(revised.requests.len(), 2);
            assert_eq!(revised.requests[1].upload_ids, [update.upload_id]);
            assert_eq!(revised.requests[1].parent, edit_id);
        } else {
            tokio::time::timeout(Duration::from_secs(6), async {
                while harness.snapshot().unwrap().messages[0].status
                    == "running"
                    && gateway.requests() == 2
                {
                    tokio::time::sleep(Duration::from_millis(8)).await;
                }
            })
            .await
            .unwrap();
            assert_eq!(gateway.requests(), 2);
            assert!(harness.snapshot().unwrap().tasks.is_empty());
            assert!(harness.input_get(&key).unwrap().links.is_empty());
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn upload_selection_can_exclude_material_from_an_unrelated_task() {
    use flowy_pa_harness::{Input, UploadBinding};
    let dir = tempfile::tempdir().unwrap();
    let (_auth, listener, gateway, models) = local_gateway();
    *gateway.0.routes.lock().unwrap() = models;
    listener.set_nonblocking(true).unwrap();
    let harness = crate::client::open_account_harness(
        &gateway,
        dir.path(),
        &tokio::runtime::Handle::current(),
    )
    .unwrap();
    let text = "not-for-the-other-task-390";
    let upload = || UploadBinding {
        name: "资料.txt".into(),
        text: text.into(),
        upload_id: uuid::Uuid::now_v7().to_string(),
        sha256: format!("{:x}", Sha256::digest(text)),
    };
    let file = upload();
    let input:Input=serde_json::from_value(json!({"inputId":uuid::Uuid::now_v7().to_string(),"taskId":null,"expectedRevision":null,
        "kind":"message","text":"请先写一份独立的入门，别用这份资料","uploadIds":[file.upload_id],"waitId":null})).unwrap();
    for selection in [
        json!({"uploads_unrelated":true}),
        json!({"upload_ids":[file.upload_id],"uploads_unrelated":true}),
        json!({"upload_ids":[],"uploads_unrelated":"true"}),
        json!({"upload_ids":[],"uploads_unrelated":1}),
    ] {
        let mut trial = input.clone();
        trial.input_id = uuid::Uuid::now_v7().to_string();
        let material = upload();
        trial.upload_ids = vec![material.upload_id.clone()];
        let key = trial.input_id.clone();
        let mut args = selection;
        if args["upload_ids"].as_array().is_some_and(|a| !a.is_empty()) {
            args["upload_ids"] = json!([material.upload_id]);
        }
        args["title"] = json!("入门");
        args["brief"] = json!("整理入门");
        harness
            .input_submit_with_uploads(trial, &[material])
            .unwrap();
        let (socket, _, _) = receive(&listener).await;
        let prior = gateway.requests();
        respond_tool(socket, "invalid", "chat_start", args);
        tokio::time::timeout(Duration::from_secs(4), async {
            loop {
                let view = harness.snapshot().unwrap();
                assert!(view.tasks.is_empty());
                assert_eq!(gateway.requests(), prior);
                if view
                    .messages
                    .iter()
                    .any(|m| m.id == key && m.status == "interrupted")
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(harness.input_get(&key).unwrap().links.is_empty());
    }
    harness.input_submit_with_uploads(input, &[file]).unwrap();
    let (socket, _, payload) = receive(&listener).await;
    let tool = payload["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["function"]["name"] == "chat_start")
        .unwrap();
    let schema = &tool["function"]["parameters"];
    assert!(
        schema["required"]
            .as_array()
            .unwrap()
            .contains(&json!("upload_ids"))
    );
    respond_tool(
        socket,
        "unrelated",
        "chat_start",
        json!({"title":"入门","brief":"整理入门","upload_ids":[],"uploads_unrelated":true}),
    );
    for _ in 0..2 {
        let (socket, _, payload) = receive(&listener).await;
        assert!(!payload["messages"].to_string().contains(text));
        respond(socket, 200, DONE);
    }
    let tasks = harness.snapshot().unwrap().tasks;
    assert_eq!(tasks.len(), 1);
    assert!(tasks[0].requests[0].upload_ids.is_empty());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn past_attachments_are_local_to_their_commission_and_work() {
    use flowy_pa_harness::UploadBinding;
    let workspace = tempfile::tempdir().unwrap();
    let (_auth, listener, gateway, models) = local_gateway();
    *gateway.0.routes.lock().unwrap() = models;
    listener.set_nonblocking(true).unwrap();
    let harness = crate::client::open_account_harness(
        &gateway,
        workspace.path(),
        &tokio::runtime::Handle::current(),
    )
    .unwrap();
    let submit = |text: &str, mark: &str| {
        let file = UploadBinding {
            name: format!("file-{mark}.txt"),
            text: mark.into(),
            upload_id: uuid::Uuid::now_v7().to_string(),
            sha256: format!("{:x}", Sha256::digest(mark)),
        };
        let input = serde_json::from_value(json!({
            "inputId":uuid::Uuid::now_v7().to_string(),"taskId":null,"expectedRevision":null,
            "kind":"message","text":text,"uploadIds":[file.upload_id],"waitId":null
        })).unwrap();
        harness
            .input_submit_with_uploads(input, std::slice::from_ref(&file))
            .unwrap();
        file
    };
    let a = submit("write a memo", "alpha-794");
    let (main, _, _) = receive(&listener).await;
    respond_tool(
        main,
        "new",
        "chat_start",
        json!({"title":"memo","brief":"prepare memo","upload_ids":[a.upload_id]}),
    );
    let mut work = None;
    for _ in 0..2 {
        let (socket, _, payload) = receive(&listener).await;
        if payload["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["function"]["name"] == "write")
        {
            assert!(payload["messages"].to_string().contains(&a.text));
            work = Some(socket);
        } else {
            respond(socket, 200, DONE);
        }
    }
    let b = submit("check the other report", "bravo-165");
    let (main, _, payload) = receive(&listener).await;
    let current = &payload["messages"];
    assert!(current.to_string().contains("write a memo"));
    assert!(
        current
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["role"] == "user"
                && m["content"].to_string().contains(&b.name))
    );
    respond(main, 403, "");
    tokio::time::timeout(Duration::from_secs(4), async {
        while !harness.snapshot().unwrap().messages.iter().any(|m| {
            m.upload_ids.contains(&b.upload_id) && m.status == "interrupted"
        }) {
            tokio::time::sleep(Duration::from_millis(8)).await;
        }
    })
    .await
    .unwrap();
    respond(work.unwrap(), 200, DONE);
    let (report, _, review) = receive(&listener).await;
    let later = review["messages"].to_string();
    assert!(
        later.contains("<task_events>")
            && later.contains("check the other report")
    );
    respond_tool(
        report,
        "answer",
        "say",
        json!({"text":"needs input","complete":false}),
    );
    let leaked = |body: &str, file: &UploadBinding| {
        [&file.name, &file.upload_id, &file.sha256]
            .iter()
            .any(|s| body.contains(s.as_str()))
    };
    assert_eq!(
        (leaked(&current.to_string(), &a), leaked(&later, &b)),
        (false, false),
        "an unrelated attachment entered the next main or earlier report"
    );
    let saved = harness.snapshot().unwrap();
    for file in [&a, &b] {
        assert!(
            saved
                .messages
                .iter()
                .any(|m| m.upload_names.contains(&file.name)
                    && m.upload_sha256.contains(&file.sha256))
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_decided_report_has_no_further_model_request() {
    let workspace = tempfile::tempdir().unwrap();
    let (_auth, listener, gateway, models) = local_gateway();
    *gateway.0.routes.lock().unwrap() = models;
    listener.set_nonblocking(true).unwrap();
    let harness = crate::client::open_account_harness(
        &gateway,
        workspace.path(),
        &tokio::runtime::Handle::current(),
    )
    .unwrap();
    let input = harness.submit("independent task").unwrap();
    let (first, _, _) = receive(&listener).await;
    delegate(first, "task-A");
    let mut report = None;
    for _ in 0..3 {
        let (socket, turn, payload) = receive(&listener).await;
        if payload["messages"].to_string().contains("<task_events>") {
            assert!(report.replace(turn).is_none());
            respond_tool(
                socket,
                "answer",
                "say",
                json!({"text":"needs input","complete":false,"gap":"confirmation","language":"en"}),
            );
        } else {
            respond(socket, 200, DONE);
        }
    }
    let report = report.unwrap();
    let snapshot = tokio::time::timeout(Duration::from_secs(4), async {
        loop {
            let view = harness.snapshot().unwrap();
            if view.tasks[0].status == "incomplete" {
                return view;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        snapshot
            .messages
            .iter()
            .filter(|m| m.reply_to.as_ref() == Some(&input)
                && m.text == "Please clarify the request. No file was delivered and no revision was requested in this review.")
            .count(),
        1
    );
    assert!(
        gateway.wait_for_idle(Duration::from_secs(1)),
        "model still running after report decision"
    );
    assert_eq!(gateway.requests(), 4);
    let attempts = gateway
        .recorded_attempts(&format!("report/{}/1", snapshot.tasks[0].id))
        .unwrap();
    assert_eq!(attempts.len(), 1);
    assert_eq!(attempts[0].turn_id, report);
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_continuation_keeps_the_fallback_and_report_uses_main() {
    let workspace = tempfile::tempdir().unwrap();
    let (_auth, listener, gateway, models) = local_gateway();
    *gateway.0.routes.lock().unwrap() = models;
    listener.set_nonblocking(true).unwrap();
    let harness = crate::client::open_account_harness(
        &gateway,
        workspace.path(),
        &tokio::runtime::Handle::current(),
    )
    .unwrap();
    let input = harness.submit("independent task").unwrap();
    let (first, _, _) = receive(&listener).await;
    delegate(first, "task-A");
    let mut main = false;
    let mut work = Vec::new();
    for _ in 0..3 {
        let (socket, turn, payload) = receive(&listener).await;
        if payload["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["function"]["name"] == "chat_start")
        {
            assert!(!main);
            main = true;
            assert_eq!(payload["model"], IDS[0]);
            respond(socket, 200, DONE);
        } else {
            assert_eq!(payload["model"], IDS[work.len()]);
            if work.is_empty() {
                respond(
                    socket,
                    503,
                    r#"{"error":{"code":"model_unavailable"}}"#,
                );
            } else {
                respond_tool(socket, "read", "list_actions", json!({}));
            }
            work.push(turn);
        }
    }
    assert!(main);
    let (socket, continued, payload) = receive(&listener).await;
    assert_eq!(payload["model"], IDS[1]);
    assert!(
        payload["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|m| m["role"] == "tool" && m["tool_call_id"] == "read")
    );
    work.push(continued);
    respond(socket, 200, DONE);
    let (socket, report, payload) = receive(&listener).await;
    assert_eq!(payload["model"], IDS[0]);
    assert!(payload["messages"].to_string().contains("<task_events>"));
    respond(socket, 403, "");
    assert!(gateway.wait_for_idle(Duration::from_secs(6)));
    let task = harness.snapshot().unwrap().tasks[0].id.clone();
    assert_eq!(gateway.requests(), 6);
    assert_eq!(gateway.reserved_attempts_for_input(&input).unwrap(), 2);
    println!(
        "workContinuationRequests={} reportAttempts={}",
        work.len(),
        gateway
            .reserved_attempts_for_input(&format!("report/{task}/1"))
            .unwrap()
    );
    let reports = gateway
        .recorded_attempts(&format!("report/{task}/1"))
        .unwrap();
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].turn_id, report);
    let saved = gateway
        .recorded_attempts(&format!("work/{task}/1"))
        .unwrap();
    assert_eq!(
        saved
            .iter()
            .map(|row| row.turn_id.clone())
            .collect::<Vec<_>>(),
        work
    );
    assert_eq!(saved[0].inference, saved[1].inference);
    assert_ne!(saved[1].inference, saved[2].inference);
    drop(harness);
    closed_snapshot(workspace.path()).await;
    super::billing_tests::tasks::check_report_and_late_receipt(
        workspace.path(),
        &task,
        [&work[0], &work[1], &work[2], &report],
    )
    .await;
    for uid in [1, 2] {
        closed_snapshot(workspace.path()).await;
        let (_auth, listener, reopened) =
            super::routing_tests::account_with_local_billing(uid);
        let _workspace = crate::client::open_account_harness(
            &reopened,
            workspace.path(),
            &tokio::runtime::Handle::current(),
        )
        .unwrap();
        let source = format!("report/{task}/1");
        for _ in 0..2 {
            let attempts = reopened.recorded_attempts(&source).unwrap();
            assert_eq!(attempts.len(), usize::from(uid == 1));
            if uid == 1 {
                assert_eq!(attempts[0].session, source);
                assert_eq!(attempts[0].turn_id, report);
            }
        }
        assert_eq!(
            reopened
                .reserved_attempts_for_input(&format!("report/{task}/2"))
                .unwrap(),
            0
        );
        assert_eq!(reopened.requests(), 0);
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}

#[test]
fn text_only_work_session_lane_and_web_tool_flags_are_redacted() {
    let (model, _) = crate::fixture::sample();
    let message =
        AssistantMessage::empty(model.api, model.provider, model.id, 0);
    let tool = |name: &str| rpi_ai::Tool {
        name: name.to_owned(),
        description: String::new(),
        parameters: json!({"type":"object"}).into(),
        constrained_sampling: None,
    };
    let mut text_work = Context::new(vec![rpi_ai::Message::User(
        rpi_ai::UserMessage::new("private user text".to_owned(), 0),
    )]);
    for name in ["ask_question", "progress_report", "WebSearch", "WebFetch"] {
        text_work.tools.push(tool(name));
    }
    let session = format!("work/{}/2", uuid::Uuid::now_v7());
    assert_eq!(
        completed_outcome(&text_work, &message, OUTPUT_LIMIT, Some(&session))["lane"],
        "work"
    );

    let summary: rpi_ai::Message = serde_json::from_value(json!({
        "role":"toolResult","toolCallId":"a","toolName":"execute_action","timestamp":1,
        "isError":false,"content":[{"type":"text","text":"{}"}]
    }))
    .unwrap();
    let summary = Context::new(vec![summary]);
    assert_eq!(
        completed_outcome(&summary, &message, OUTPUT_LIMIT, Some(&session))["lane"],
        "work_summary"
    );
    let empty = Context::new(Vec::new());
    assert_eq!(
        completed_outcome(&empty, &message, OUTPUT_LIMIT, Some(&session))["lane"],
        "probe"
    );
    let mut review = Context::new(Vec::new());
    review.tools.push(tool("say"));
    review.tools.push(tool("chat_send"));
    let report_session = format!("report/{}/1", uuid::Uuid::now_v7());
    assert_eq!(
        completed_outcome(
            &review,
            &message,
            OUTPUT_LIMIT,
            Some(&report_session)
        )["lane"],
        "review"
    );

    let outcome =
        acceptance::call_shape("work", &text_work, &message, json!({}));
    assert_eq!(outcome["web_search_available"], true);
    assert_eq!(outcome["web_fetch_available"], true);
    assert!(!outcome.to_string().contains("private user text"));
    let bare = acceptance::call_shape("work", &review, &message, json!({}));
    assert_eq!(bare["web_search_available"], false);
    assert_eq!(bare["web_fetch_available"], false);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn delegated_inference_uses_parent_route_and_accounting_with_distinct_turns()
 {
    let workspace = tempfile::tempdir().unwrap();
    let (_auth, listener, gateway, models) = local_gateway();
    *gateway.0.routes.lock().unwrap() = models;
    listener.set_nonblocking(true).unwrap();
    let h = crate::client::open_account_harness(
        &gateway,
        workspace.path(),
        &tokio::runtime::Handle::current(),
    )
    .unwrap();
    h.register_delegation(Arc::new(|| true)).unwrap();
    let listener = tokio::net::TcpListener::from_std(listener).unwrap();
    let started = tokio::time::Instant::now();
    let receive_turn = async |stage: &str, seen: usize| {
        let since = tokio::time::Instant::now();
        let (socket, _) = tokio::time::timeout(Duration::from_secs(6), listener.accept())
            .await
            .unwrap_or_else(|_| {
                let last = h.snapshot().ok().and_then(|s| s.tasks.into_iter().next())
                    .map(|t| (t.received, t.status));
                panic!(
                    "missing {stage} loopback after {:?}, total={:?}, received={seen}, reserved={}, task={last:?}",
                    since.elapsed(), started.elapsed(), gateway.requests()
                )
            })
            .expect("accept delegated request");
        read_request(socket.into_std().unwrap()).await
    };
    let key = h.submit("independent task").unwrap();
    let (socket, _, _) = receive_turn("initial", 0).await;
    delegate(socket, "task-A");
    let mut work = Vec::new();
    let mut main = 0;
    let explorer = "sa_491ad056ceefa1e3";
    for seen in 1..=4 {
        let (socket, turn, body) = receive_turn("delegation", seen).await;
        let has = |name: &str| {
            body["tools"].as_array().is_some_and(|tools| {
                tools.iter().any(|t| t["function"]["name"] == name)
            })
        };
        if has("chat_start") {
            main += 1;
            respond(socket, 200, DONE);
            continue;
        }
        assert_eq!(body["model"], IDS[0]);
        match work.len() {
            0 => {
                assert!(has(explorer));
                respond_tool(
                    socket,
                    "probe",
                    explorer,
                    json!({"prompt":"look for evidence"}),
                );
            }
            1 => {
                assert!(has("read") && !has("write") && !has(explorer));
                assert!(
                    body["messages"].to_string().contains("look for evidence")
                );
                respond(socket, 200, DONE);
            }
            2 => {
                assert!(has(explorer));
                assert!(body["messages"].as_array().unwrap().iter().any(|m| m
                    ["role"]
                    == "tool"
                    && m["tool_call_id"] == "probe"
                    && m["content"].to_string().contains("completed")));
                respond(socket, 200, DONE);
            }
            _ => panic!("extra work request"),
        }
        work.push(turn);
    }
    let (socket, _, body) = receive_turn("review", 5).await;
    assert!(body["messages"].to_string().contains("<task_events>"));
    respond(socket, 403, "");
    assert!(gateway.wait_for_idle(Duration::from_secs(6)));
    assert_eq!(main, 1);
    assert_eq!(gateway.requests(), 6);
    assert_eq!(gateway.reserved_attempts_for_input(&key).unwrap(), 2);
    let snapshot = h.snapshot().unwrap();
    let task = &snapshot.tasks[0];
    assert!(
        !serde_json::to_string(task)
            .unwrap()
            .contains("look for evidence")
    );
    let parent = format!("work/{}/1", task.id);
    let receipts = gateway.recorded_attempts(&parent).unwrap();
    assert_eq!(
        receipts
            .iter()
            .map(|a| a.turn_id.clone())
            .collect::<Vec<_>>(),
        work
    );
    assert_eq!(receipts.len(), 3);
    assert!(
        receipts
            .windows(2)
            .all(|r| r[0].inference != r[1].inference)
    );
    assert!(!matches_work_session(
        &parent,
        &format!("{parent}/child/bad")
    ));
    assert!(!matches_work_session(
        &parent,
        &format!("{parent}0/child/{}", uuid::Uuid::now_v7())
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn action_arguments_are_objects_on_both_pi_wire_requests() {
    let root = tempfile::tempdir().unwrap();
    let (_auth, listener, gateway, models) = local_gateway();
    *gateway.0.routes.lock().unwrap() = models;
    listener.set_nonblocking(true).unwrap();
    let h = crate::client::open_account_harness(
        &gateway,
        root.path(),
        &tokio::runtime::Handle::current(),
    )
    .unwrap();
    h.register_applications(Arc::new(|_| {
        Some(flowy_pa_harness::Applications {
            revision: 1,
            actions: vec![flowy_pa_harness::ApplicationAction {
                name: "notes:read",
                description: "read note",
                writes: false,
                optional_strings: &["subject"],
            }],
            current: Arc::new(|| true),
            execute: Arc::new(|_, _, _| {
                panic!("schema capture must not run an action")
            }),
        })
    }))
    .unwrap();
    h.submit("independent task").unwrap();
    let (first, _, main) = receive(&listener).await;
    delegate(first, "task-A");
    let mut work = None;
    for _ in 0..2 {
        let (socket, _, body) = receive(&listener).await;
        if body["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["function"]["name"] == "write")
        {
            work = Some(body);
        }
        respond(socket, 200, DONE);
    }
    let work = work.unwrap();
    for (role, body) in [("work", &work), ("main", &main)] {
        let tools = body["tools"].as_array().unwrap();
        let actions: Vec<_> = tools
            .iter()
            .filter(|t| t["function"]["name"] == "execute_action")
            .collect();
        assert_eq!(actions.len(), 1);
        let description =
            actions[0]["function"]["description"].as_str().unwrap();
        assert!(description.contains("notes:read"));
        assert!(!description.contains("Only core:show_file"));
        let p = &actions[0]["function"]["parameters"]["properties"];
        assert!(
            p["action_name"]["enum"]
                .as_array()
                .unwrap()
                .iter()
                .any(|n| n == "notes:read")
        );
        let args = &p["json_args"];
        assert_eq!(args["type"], "object", "{role} JSON argument type");
        assert_eq!(
            args["additionalProperties"], true,
            "{role} defers validation to the selected action"
        );
        assert!(args.get("oneOf").is_none());
    }
}
