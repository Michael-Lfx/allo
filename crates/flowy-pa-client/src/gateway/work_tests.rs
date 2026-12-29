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
        respond(held_b.unwrap(), 403, "");
        let (socket, turn, payload) = receive(&listener).await;
        assert_eq!(payload["model"], IDS[0]);
        let messages = payload["messages"].to_string();
        assert!(messages.contains("updated B") && !messages.contains("task-A"));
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
                json!({"text":"needs input","complete":false}),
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
                && m.text == "needs input")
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
