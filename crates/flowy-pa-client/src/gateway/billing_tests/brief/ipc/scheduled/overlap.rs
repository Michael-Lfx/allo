//! Keep the first model reply in flight while the public evidence changes.
use super::*;
use flowy_morning_brief::run::Silence;
use flowy_pa_harness::Input;

fn answer(socket: std::net::TcpStream, task: &str) {
    let body = json!({"choices":[{"delta":{"content":json!([task]).to_string()},"finish_reason":"stop"}]});
    respond(socket, 200, &format!("data: {body}\n\ndata: [DONE]\n\n"));
}

#[derive(Debug, PartialEq)]
enum Change {
    Stopped,
    ToldBefore,
    ToldDuring,
}

async fn check_overlap(change: Change) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let task = waiting_task(root).await;
    let id = uuid::Uuid::now_v7().to_string();
    create_plan(root, &id).await;
    let (gateway, listener, _) = payer(root).await;
    let h = open_account_harness(&gateway, root, &Handle::current()).unwrap();
    let work = WorkspaceWork::bind(&h, gateway.clone()).unwrap();
    let notices = || {
        h.snapshot()
            .unwrap()
            .messages
            .into_iter()
            .filter(|m| m.origin == "notice")
            .map(|m| (m.id, m.text))
            .collect::<Vec<_>>()
    };
    let mut expected_notices = notices();
    let plan = schedule::load(&h, &id).unwrap();
    let now = DUE.parse().unwrap();
    let since = "2100-03-01T00:59:59Z".parse().unwrap();
    let alerts = LostReceipt::default();
    let wake = || schedule::check(&h, &work, &alerts, &plan, now, since);
    let mut scheduled = None;
    if change != Change::ToldBefore {
        assert_eq!(wake().await.unwrap(), Check::Pending);
        let (socket, turn, payload) = receive(&listener).await;
        assert!(payload["messages"].to_string().contains(&task));
        assert_eq!(wake().await.unwrap(), Check::Pending);
        no_request(&listener);
        scheduled = Some((socket, turn, payload));
    }
    let mut manual_id = None;
    if change == Change::Stopped {
        let current = h
            .snapshot()
            .unwrap()
            .tasks
            .into_iter()
            .find(|t| t.id == task)
            .unwrap();
        assert_eq!(current.status, "waiting");
        let input:Input=serde_json::from_value(json!({
            "inputId":uuid::Uuid::now_v7().to_string(),"expectedRevision":current.revision.to_string(),
            "taskId":task,"kind":"stop","text":"","uploadIds":[],"waitId":null
        })).unwrap();
        h.input_submit(input).unwrap();
        assert!(
            h.snapshot()
                .unwrap()
                .tasks
                .iter()
                .any(|t| t.id == task && t.status == "stopped")
        );
    } else {
        let key = uuid::Uuid::now_v7().to_string();
        let run = || due::manual(&h, &work, &key, now, "Asia/Shanghai");
        assert_eq!(run().await.unwrap(), State::Pending);
        let (socket, turn, payload) = receive(&listener).await;
        assert!(payload["messages"].to_string().contains(&task));
        assert!(
            scheduled
                .as_ref()
                .is_none_or(|(_, other, _)| other != &turn)
        );
        answer(socket, &task);
        let published = timeout(Duration::from_secs(8), async {
            loop {
                match run().await.unwrap() {
                    State::Pending => sleep(Duration::from_millis(15)).await,
                    State::Published(item) => break item,
                    other => panic!("manual publication {other:?}"),
                }
            }
        })
        .await
        .unwrap();
        assert!(!published.text.trim().is_empty());
        expected_notices.push((published.message_id.clone(), published.text));
        manual_id = Some(published.message_id);
    }
    if let Some((socket, _, payload)) = scheduled {
        propose(socket, &payload, &task);
    }
    let result = timeout(Duration::from_secs(8), async {
        loop {
            match wake().await.unwrap() {
                Check::Pending => sleep(Duration::from_millis(15)).await,
                end => break end,
            }
        }
    })
    .await
    .unwrap();
    let expected = if change == Change::ToldBefore {
        Silence::NoNewSources
    } else {
        Silence::SourcesChanged
    };
    assert_eq!(
        result,
        Check::Recorded(Effect::Silent(expected.clone())),
        "{change:?}"
    );
    let after = schedule::load(&h, &id).unwrap();
    assert_eq!(after.outcome, Some(Effect::Silent(expected)));
    assert_eq!(after.last.as_deref(), Some("2100-03-01"));
    assert_eq!(wake().await.unwrap(), Check::Idle);
    assert_eq!(
        schedule::check(&h, &work, &alerts, &after, now, since)
            .await
            .unwrap(),
        Check::Idle
    );
    let history = due::history(&h, &work, None).unwrap().items;
    assert_eq!(notices(), expected_notices);
    assert_eq!(
        history.iter().map(|b| &b.message_id).collect::<Vec<_>>(),
        manual_id.iter().collect::<Vec<_>>()
    );
    let op = Operation::Daily {
        schedule_id: id,
        day: "2100-03-01".into(),
    };
    assert!(
        h.notice_get(&format!("morning-brief/{}", op.key().unwrap()))
            .unwrap()
            .is_none()
    );
    assert!(alerts.0.lock().unwrap().is_empty());
    assert_eq!(
        gateway.requests(),
        if change == Change::ToldDuring { 2 } else { 1 }
    );
    no_request(&listener);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn scheduled_draft_does_not_repeat_a_manual_publication_before_or_during_work()
 {
    for change in [Change::ToldBefore, Change::ToldDuring] {
        check_overlap(change).await
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_question_closed_during_work_is_absent_when_the_scheduled_reply_arrives()
 {
    check_overlap(Change::Stopped).await
}
