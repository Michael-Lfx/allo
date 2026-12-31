use super::{AT, clock, response};
use crate::{
    client::open_account_harness,
    due::{self, Operation, WorkspaceWork},
    fixture,
    gateway::{
        routing_tests::{
            IDS, account_with_local_billing, closed_snapshot, local_gateway,
        },
        work_tests::{receive, respond},
    },
    usage::Period,
};
use flowy_morning_brief::run::State;
use flowy_pa_harness::Harness;
use serde_json::json;
use std::{net::TcpListener, path::Path, time::Duration};
use tokio::{
    runtime::Handle,
    time::{sleep, timeout},
};

const KEY: &str = "summary-01";
const NOW: &str = "2028-03-01T01:00:00Z";

mod ipc;

fn operation() -> Operation {
    Operation::Manual {
        input_id: KEY.into(),
        day: "2028-03-01".into(),
    }
}

async fn waiting_task(root: &Path) -> String {
    let (model, stream) = fixture::sample();
    let h = Harness::open(root, "local-workspace", model, stream).unwrap();
    h.publish_notice("once/neither", "unrelated-private-reminder")
        .unwrap();
    h.submit("受控询问").unwrap();
    let task = timeout(Duration::from_secs(6), async {
        loop {
            if let Some(task) = h
                .snapshot()
                .unwrap()
                .tasks
                .into_iter()
                .find(|t| t.waiting.is_some())
            {
                break task.id;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    drop(h);
    closed_snapshot(root).await;
    task
}

async fn submit(h: &Harness, w: &WorkspaceWork) -> State {
    due::manual(h, w, KEY, NOW.parse().unwrap(), "Asia/Shanghai")
        .await
        .unwrap()
}

fn no_request(listener: &TcpListener) {
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

fn bill(listener: TcpListener, turn: &str) -> TcpListener {
    response(&listener, "GET /credits/balance ", json!({"balance":120}));
    response(
        &listener,
        "GET /credits/consumptionStats?",
        json!({
            "dim":"day","startTime":"2028-03-01T00:00:00Z","endTime":"2028-03-01T12:00:00Z","total":15
        }),
    );
    response(
        &listener,
        "GET /model/calls?page=1&pageSize=200 ",
        json!({"total":2,"list":[
            {"chat_id":41,"model_name":IDS[0],"channel_model_id":17,"credit_consumed":11,"created_at":AT},
            {"chat_id":31,"model_name":IDS[0],"channel_model_id":17,"credit_consumed":4,"created_at":AT}
        ]}),
    );
    response(
        &listener,
        &format!("GET /credits/usageByTurn?turnId={turn} "),
        json!({
            "turnId":turn,"callCount":1,"creditsConsumed":4,"calls":[
                {"chatId":31,"modelName":IDS[0],"channelModelId":17,"creditConsumed":4,"callStatus":"SUCCESS","createdAt":AT}
            ]
        }),
    );
    listener
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_private_work_links_a_published_brief_to_its_own_call_after_reopen()
{
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let task = waiting_task(root).await;
    let (_auth, listener, gateway, models) = local_gateway();
    *gateway.0.routes.lock().unwrap() = models;
    listener.set_nonblocking(true).unwrap();
    let h = open_account_harness(&gateway, root, &Handle::current()).unwrap();
    let w = WorkspaceWork::bind(&h, gateway.clone()).unwrap();
    assert!(due::history(&h, &w, None).unwrap().items.is_empty());
    assert_eq!(gateway.requests(), 0);
    assert_eq!(submit(&h, &w).await, State::Pending);
    let (socket, turn, payload) = receive(&listener).await;
    let context = payload["messages"].to_string();
    assert!(context.contains(&task));
    assert!(!context.contains("unrelated-private-reminder"));
    assert!(
        payload
            .get("tools")
            .is_none_or(|v| v.as_array().is_some_and(Vec::is_empty))
    );
    assert_eq!(submit(&h, &w).await, State::Pending);
    assert!(
        w.usage(&operation(), Period::Month, clock())
            .unwrap()
            .is_none()
    );
    assert_eq!(gateway.requests(), 1);
    let result = json!({"choices":[{"delta":{"content":json!([task]).to_string()},"finish_reason":"stop"}]});
    respond(socket, 200, &format!("data: {result}\n\ndata: [DONE]\n\n"));
    let published = timeout(Duration::from_secs(6), async {
        loop {
            match submit(&h, &w).await {
                State::Pending => sleep(Duration::from_millis(10)).await,
                State::Published(brief) => break brief,
                _ => panic!("missing published brief"),
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(published.sources.len(), 1);
    assert_eq!(published.sources[0].task_id, task);
    assert_eq!(h.snapshot().unwrap().tasks.len(), 1);
    assert_eq!(gateway.requests(), 1);
    no_request(&listener);
    drop((w, h));
    let closed = closed_snapshot(root).await;
    assert_eq!(
        closed
            .messages
            .iter()
            .filter(|m| m.id == published.message_id)
            .count(),
        1
    );
    for user in [2, 1] {
        let (_auth, listener, restored) = account_with_local_billing(user);
        let h =
            open_account_harness(&restored, root, &Handle::current()).unwrap();
        let w = WorkspaceWork::bind(&h, restored.clone()).unwrap();
        assert_eq!(
            due::history(&h, &w, None).unwrap().items,
            vec![published.clone()]
        );
        if user == 2 {
            assert_eq!(submit(&h, &w).await, State::Pending);
            assert!(
                w.usage(&operation(), Period::Month, clock())
                    .unwrap()
                    .is_none()
            );
            no_request(&listener);
        } else {
            assert_eq!(
                submit(&h, &w).await,
                State::Published(published.clone())
            );
            no_request(&listener);
            let id = turn.clone();
            let receipt = std::thread::spawn(move || bill(listener, &id));
            let usage = tokio::task::spawn_blocking(move || {
                w.usage(&operation(), Period::Month, clock())
            })
            .await
            .unwrap()
            .unwrap()
            .unwrap();
            assert_eq!(usage.calls, 1);
            assert_eq!(usage.personal.as_deref(), Some("4"));
            assert!(!usage.complete);
            no_request(&receipt.join().unwrap());
        }
        assert_eq!(restored.requests(), 0);
        drop(h);
        closed_snapshot(root).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn queued_app_work_loses_authority_before_first_inference() {
    use crate::due::{BriefWork, WorkInput, WorkResult};
    let root = tempfile::tempdir().unwrap();
    let (_auth, _listener, gateway, _) = local_gateway();
    let (model, stream) = fixture::sample();
    let h = Harness::open(root.path(), "local", model.clone(), stream).unwrap();
    let w = WorkspaceWork::bind(&h, gateway).unwrap();
    let settings = h.app_store("due").unwrap();
    let calls = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = calls.clone();
    let (tx, mut rx) = tokio::sync::mpsc::channel::<()>(1);
    let slot = std::sync::Mutex::new(Some(tx));
    h.register_work_resolver(std::sync::Arc::new(move |_, _, _| {
        settings.transaction(|tx| {
            tx.put("brief/enabled", "0")?;
            tx.put("brief/revision", "1")
        })?;
        let n = seen.clone();
        let lifetime = slot.lock().unwrap().take().expect("no new route");
        Ok((
            model.clone(),
            rpi_agent::stream_fn(move |m, _, _| {
                let _active = &lifetime;
                n.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
                fixture::reply(m, rpi_ai::Content::text("[\"a\"]"), None)
            }),
        ))
    }))
    .unwrap();
    let input = WorkInput {
        schedule_revision: None,
        operation: "manual/guard".into(),
        grant: w.current().unwrap(),
        sources: vec![flowy_morning_brief::Source {
            task_id: "a".into(),
            revision: 1,
            wait_id: "question".into(),
            prompt: "confirm?".into(),
        }],
    };
    assert_eq!(w.start(input).await, WorkResult::Pending);
    // Private work is excluded from snapshots. Wait for its resolved stream to drop.
    assert!(
        timeout(Duration::from_secs(4), rx.recv())
            .await
            .unwrap()
            .is_none()
    );
    assert!(!crate::due::enabled(&h).unwrap());
    assert_eq!(calls.load(std::sync::atomic::Ordering::Acquire), 0);
}
