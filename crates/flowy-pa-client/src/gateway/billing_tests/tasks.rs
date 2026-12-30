use super::super::routing_tests::IDS;
use super::*;
use std::collections::HashMap;

type Hold = (
    tokio::sync::oneshot::Sender<()>,
    std::sync::mpsc::Receiver<()>,
);

fn serve(
    listener: TcpListener,
    turns: [&str; 4],
    rows: [(i64, &'static str, i64); 4],
    owner: i64,
    other: bool,
    mut hold: Option<Hold>,
) -> std::thread::JoinHandle<TcpListener> {
    let pause = hold.is_some();
    let mut claims: HashMap<_, _> =
        turns.into_iter().map(str::to_owned).zip(rows).collect();
    std::thread::spawn(move || {
        account_window(&listener, true);
        let mut page: Vec<_> = rows
            .into_iter()
            .map(|(id, model, amount)| {
                json!({"chat_id":id,"model_name":model,"channel_model_id":17,
                    "credit_consumed":amount,"created_at":AT})
            })
            .collect();
        if other {
            // A call outside either local Work task has no proven local key.
            page.push(json!({"chat_id":90,"model_name":IDS[0],"channel_model_id":17,"credit_consumed":3,"created_at":AT}));
        }
        page.reverse();
        response(
            &listener,
            "GET /model/calls?page=1&pageSize=200 ",
            json!({"total":page.len(),"list":page}),
        );
        if owner == 1 {
            for _ in 0..if hold.is_some() { 1 } else { 4 } {
                respond_to(&listener, |line| {
                    let turn = line
                        .strip_prefix("GET /credits/usageByTurn?turnId=")
                        .unwrap()
                        .split_once(' ')
                        .unwrap()
                        .0;
                    let (id, model, _) = claims
                        .remove(turn)
                        .expect("duplicate or unrelated turn");
                    if let Some((reached, release)) = hold.take() {
                        reached.send(()).unwrap();
                        release.recv_timeout(Duration::from_secs(5)).unwrap();
                    }
                    json!({"turnId":turn,"callCount":1,"creditsConsumed":70,"calls":[
                        {"chatId":id,"modelName":model,"channelModelId":17,"creditConsumed":70,"callStatus":"FAILED","createdAt":AT}
                    ]})
                });
            }
            if !pause {
                assert!(claims.is_empty());
            }
        }
        listener
    })
}

pub(in crate::gateway) async fn check_report_and_late_receipt(
    workspace: &Path,
    task: &str,
    turns: [&str; 4],
) {
    // Three Work attempts (one fallback and a second inference), then the Main report.
    let rows = [
        (31, IDS[0], 4),
        (32, IDS[1], 2),
        (40, IDS[1], 5),
        (41, IDS[0], 9),
    ];
    let (pa, epoch, account) = login(workspace, 1).await;
    let body = json!({"period":"month","detail":"tasks"});
    let service = serve(account, turns, rows, 1, false, None);
    let response = pa
        .pa_usage_get(request(&epoch, body.clone()))
        .await
        .unwrap();
    let account = service.join().unwrap();
    assert_eq!(
        response["data"]["taskUsage"]["items"],
        json!([{
            "taskId":task,"calls":{"state":"complete","value":"4"},
            "spent":{"state":"complete","value":"20"},"sharePercent":null
        }])
    );
    let (arrived, held) = tokio::sync::oneshot::channel();
    let (release, wait) = std::sync::mpsc::channel();
    let identity = account.try_clone().unwrap();
    let service = serve(account, turns, rows, 1, false, Some((arrived, wait)));
    let sender = pa.clone();
    let req = request(&epoch, body);
    let response =
        tokio::spawn(async move { sender.pa_usage_get(req).await.unwrap() });
    tokio::time::timeout(Duration::from_secs(6), held)
        .await
        .unwrap()
        .unwrap();
    pa.window_closed();
    pa.gate
        .store
        .save(&Session {
            user_id: Some(2),
            access_token: "test-2".into(),
            email: "user2@example.test".into(),
            display_name: "second".into(),
        })
        .unwrap();
    let account_server = std::thread::spawn(move || {
        super::response(
            &identity,
            "GET /user/me ",
            json!({"id":2,"nickname":"second"}),
        );
    });
    let new = pa
        .pa_session_get(request(&Value::Null, json!({})))
        .await
        .unwrap();
    account_server.join().unwrap();
    assert_eq!(new["data"]["state"], "signedIn");
    assert_ne!(new["data"]["epoch"], epoch);
    release.send(()).unwrap();
    let old = response.await.unwrap();
    assert_eq!(old["error"]["code"], "STALE_EPOCH");
    assert!(old.get("data").is_none());
    let listener = service.join().unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    println!(
        "task_report work=3 report=1 late_rejected=true further_receipts=0"
    );
}

pub(in crate::gateway) async fn check_reopened(
    workspace: &Path,
    ids: [&str; 2],
    turns: [&str; 4],
) {
    let [a, b] = ids;
    for (owner, other, active) in [
        (1, false, false),
        (1, true, false),
        (2, true, false),
        (1, false, true),
    ] {
        let (pa, epoch, listener) = login(workspace, owner).await;
        let (_home, transport, gateway, _) =
            super::super::routing_tests::local_gateway();
        let calls = gateway.clone();
        if active {
            transport.set_nonblocking(true).unwrap();
            assert!(
                pa.gate
                    .install(epoch.as_str().unwrap(), || {
                        crate::workspace::Running::open(gateway, workspace)
                    })
                    .is_ok()
            );
        }
        let rows = [
            (31, IDS[0], 4),
            (32, IDS[1], 2),
            (40, IDS[0], 5),
            (41, IDS[0], 9),
        ];
        let server = serve(listener, turns, rows, owner, other, None);
        let response = pa
            .pa_usage_get(request(
                &epoch,
                json!({"period":"month","detail":"tasks"}),
            ))
            .await
            .unwrap();
        assert_eq!(response["ok"], true, "{response}");
        let listener = server.join().unwrap();
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        assert!(
            pa.gate
                .running(epoch.as_str().unwrap())
                .is_ok_and(|view| view.is_some() == active)
        );
        assert_eq!(calls.requests(), 0);
        if active {
            assert_eq!(
                transport.accept().unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock
            );
        }
        let detail = &response["data"]["taskUsage"];
        let items = detail["items"].as_array().unwrap();
        assert_eq!(response["data"]["spent"]["value"], "15");
        assert_eq!(items.len(), if owner == 1 { 2 } else { 0 });
        if owner == 1 {
            for (id, cost, share) in [(a, "6", "30"), (b, "14", "70")] {
                let row = items.iter().find(|r| r["taskId"] == id).unwrap();
                let state = if other { "partial" } else { "complete" };
                assert_eq!(row["calls"], json!({"state":state,"value":"2"}));
                assert_eq!(row["spent"], json!({"state":state,"value":cost}));
                assert_eq!(
                    row["sharePercent"],
                    if other { Value::Null } else { json!(share) }
                );
            }
        }
        let leftover = if owner != 1 {
            "5"
        } else if other {
            "1"
        } else {
            "0"
        };
        assert_eq!(detail["unassigned"]["calls"]["value"], leftover);
        if other {
            assert_eq!(
                detail["unassigned"]["spent"]["value"],
                if owner == 1 { "3" } else { "23" }
            );
        }
        let raw = response.to_string();
        for key in turns.into_iter().chain([
            "same",
            "test@example.test",
            IDS[0],
            IDS[1],
            "work/",
            "report/",
        ]) {
            assert!(!raw.contains(key));
        }
        if owner != 1 {
            assert!(!raw.contains(a) && !raw.contains(b));
        }
        if !active && owner == 1 {
            let mut sample = response.clone();
            let groups =
                sample["data"]["taskUsage"]["items"].as_array_mut().unwrap();
            for row in groups.iter_mut() {
                row["taskId"] = json!(if row["taskId"] == a {
                    "00000000-0000-7000-8000-00000000000a"
                } else {
                    "00000000-0000-7000-8000-00000000000b"
                });
            }
            groups.sort_by_key(|row| row["taskId"].to_string());
            let case = if other { "UC08C" } else { "UC08B" };
            let examples: Value = serde_json::from_str(include_str!(
                "../../../../../docs/contract-v1.examples.json"
            ))
            .unwrap();
            let reference = examples["usageTaskCases"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["caseId"] == case)
                .unwrap();
            assert_eq!(
                reference["request"]["body"],
                json!({"period":"month","detail":"tasks"})
            );
            assert_eq!(sample["data"], reference["response"]["data"]);
            let event = json!({"caseId":case,"command":"pa_usage_get","response":sample});
            println!("\npa_workspace_case={event}");
        }
        println!(
            "task_projection local={} unassigned={leftover} shares={} cold={} model_requests=0",
            items.len(),
            !other,
            !active
        );
    }
}
