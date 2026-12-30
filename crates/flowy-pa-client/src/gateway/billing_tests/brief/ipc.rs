use super::*;
use crate::ipc::PaIpc;
use flowy_account::{AuthClient, Config, Session};
use serde_json::Value;
use std::sync::Arc;

mod account;
mod restart;
mod scheduled;

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn swapped_private_work_cannot_charge_either_copy_even_for_the_same_owner()
 {
    let root = tempfile::tempdir().unwrap();
    let pair = publish_pair(root.path()).await;
    {
        let (model, stream) = fixture::sample();
        let h = Harness::open(root.path(), "local-workspace", model, stream)
            .unwrap();
        let store = h.app_store("morning-brief").unwrap();
        store
            .transaction(|tx| {
                let left = format!("op/manual/{KEY}");
                let right = "op/manual/second";
                let mut a: Value =
                    serde_json::from_str(&tx.get(&left)?.unwrap()).unwrap();
                let mut b: Value =
                    serde_json::from_str(&tx.get(right)?.unwrap()).unwrap();
                assert_ne!(a["work"], b["work"]);
                std::mem::swap(&mut a["work"], &mut b["work"]);
                tx.put(&left, &a.to_string())?;
                tx.put(right, &b.to_string())
            })
            .unwrap();
    }
    closed_snapshot(root.path()).await;
    let (pa, epoch, listener) = login(root.path(), 1).await;
    for (message, _) in pair {
        let response = pa
            .pa_usage_get(request(
                &epoch,
                json!({"period":"month","briefMessageId":message}),
            ))
            .await
            .unwrap();
        assert_eq!(response["ok"], true, "{response}");
        for field in ["calls", "spent"] {
            assert_eq!(
                response["data"]["brief"][field],
                json!({"state":"unknown","value":null})
            );
        }
        no_request(&listener);
    }
}

#[tokio::test]
async fn nested_namespace_cannot_impersonate_another_application_publication() {
    let dir = tempfile::tempdir().unwrap();
    let (model, stream) = fixture::sample();
    let h =
        Harness::open(dir.path(), "local-workspace", model, stream).unwrap();
    let store = h.app_store("morning-brief/manual").unwrap();
    assert!(
        store
            .publish_notice(KEY, "test", || Ok(true), |_, _| Ok(()))
            .is_err()
    );
    assert!(h.snapshot().unwrap().messages.is_empty());
}

async fn held(listener: &TcpListener) -> std::net::TcpStream {
    let stream = timeout(Duration::from_secs(6), async {
        loop {
            match listener.accept() {
                Ok((s, _)) => break s,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    sleep(Duration::from_millis(10)).await
                }
                Err(e) => panic!("missing bill {e}"),
            }
        }
    })
    .await
    .unwrap();
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    flowy_http::test_support::drain_request(&stream).unwrap();
    stream
}

fn release(mut socket: std::net::TcpStream, value: Value) {
    use std::io::Write;
    let body = json!({"code":200,"data":value}).to_string();
    write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len()).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_late_bill_cannot_cross_an_enable_or_login_generation() {
    let root = tempfile::tempdir().unwrap();
    let pair = publish_pair(root.path()).await;
    let (pa, epoch, listener) = login(root.path(), 1).await;
    let query = || {
        let ipc = pa.clone();
        let input = request(
            &epoch,
            json!({"period":"month","briefMessageId":pair[0].0}),
        );
        tokio::spawn(async move { ipc.pa_usage_get(input).await.unwrap() })
    };
    let previous = query();
    let balance = held(&listener).await;
    for (enabled, revision) in [(false, "0"), (true, "1")] {
        let toggle = pa.pa_brief_settings_save(request(
            &epoch,
            json!({"enabled":enabled,"expectedRevision":revision}),
        ));
        let reply = timeout(Duration::from_secs(4), toggle)
            .await
            .expect("account I/O blocked workspace")
            .unwrap();
        assert_eq!(reply["ok"], true, "{reply}");
        if !enabled {
            let blocked = query().await.unwrap();
            assert_eq!(blocked["error"]["code"], "FORBIDDEN");
            no_request(&listener);
        }
    }
    release(balance, json!({"balance":120}));
    let refusal = previous.await.unwrap();
    assert_eq!(refusal["error"]["code"], "FORBIDDEN");
    no_request(&listener);
    let server = listener.try_clone().unwrap();
    let turn = pair[0].1.clone();
    let paid = std::thread::spawn(move || billed(server, turn, 31, true));
    let active = query().await.unwrap();
    paid.join().unwrap();
    assert_eq!(active["data"]["brief"]["spent"]["value"], "4");
    let running = pa
        .gate
        .running(epoch.as_str().unwrap())
        .ok()
        .flatten()
        .unwrap();
    assert_eq!(running.gateway.requests(), 0);
    let server = listener.try_clone().unwrap();
    let data = std::thread::spawn(move || account_rows(&server, true));
    let last = query();
    data.join().unwrap();
    let receipt = held(&listener).await;
    let out = pa.pa_logout(request(&epoch, json!({}))).await.unwrap();
    assert_eq!(out["ok"], true);
    release(
        receipt,
        json!({"turnId":pair[0].1,"callCount":1,"creditsConsumed":4,"calls":[
            {"chatId":31,"modelName":IDS[0],"channelModelId":17,"creditConsumed":4,"callStatus":"SUCCESS","createdAt":AT}
        ]}),
    );
    let stale = last.await.unwrap();
    assert_eq!(stale["error"]["code"], "STALE_EPOCH");
    assert!(stale.get("data").is_none());
    assert_eq!(running.gateway.requests(), 0);
    no_request(&listener);
}

fn request(epoch: &Value, body: Value) -> Value {
    json!({"v":1,"requestId":uuid::Uuid::now_v7().to_string(),"epoch":epoch,"body":body})
}

async fn login(root: &Path, user: i64) -> (Arc<PaIpc>, Value, TcpListener) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let pa = Arc::new(PaIpc::with_auth(
        root.to_owned(),
        AuthClient::new(Config {
            base_url: format!("http://{}", listener.local_addr().unwrap()),
            ..Config::default()
        }),
    ));
    pa.gate
        .store
        .save(&Session {
            user_id: Some(user),
            access_token: format!("test-{user}"),
            email: "test@example.test".into(),
            display_name: "Synthetic".into(),
        })
        .unwrap();
    let server = listener.try_clone().unwrap();
    let identity = std::thread::spawn(move || {
        response(
            &server,
            "GET /user/me ",
            json!({"id":user,"nickname":"Synthetic"}),
        )
    });
    let state = pa
        .pa_session_get(request(&Value::Null, json!({})))
        .await
        .unwrap();
    identity.join().unwrap();
    assert_eq!(state["data"]["state"], "signedIn");
    (pa, state["data"]["epoch"].clone(), listener)
}

async fn publish_pair(root: &Path) -> Vec<(String, String)> {
    let task = waiting_task(root).await;
    let (_auth, listener, gateway, models) = local_gateway();
    *gateway.0.routes.lock().unwrap() = models;
    listener.set_nonblocking(true).unwrap();
    let h = open_account_harness(&gateway, root, &Handle::current()).unwrap();
    let w = WorkspaceWork::bind(&h, gateway.clone()).unwrap();
    let mut pair = vec![];
    for key in [KEY, "second"] {
        let manual =
            || due::manual(&h, &w, key, NOW.parse().unwrap(), "Asia/Shanghai");
        assert_eq!(manual().await.unwrap(), State::Pending);
        let (socket, turn, _) = receive(&listener).await;
        let answer = json!({"choices":[{"delta":{"content":json!([task]).to_string()},"finish_reason":"stop"}]});
        respond(socket, 200, &format!("data: {answer}\n\ndata: [DONE]\n\n"));
        let item = timeout(Duration::from_secs(6), async {
            loop {
                match manual().await.unwrap() {
                    State::Pending => sleep(Duration::from_millis(15)).await,
                    State::Published(item) => break item,
                    _ => panic!("brief not published"),
                }
            }
        })
        .await
        .unwrap();
        pair.push((item.message_id, turn));
    }
    let items = due::history(&h, &w, None).unwrap().items;
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].text, items[1].text);
    assert_ne!(pair[0].0, pair[1].0);
    assert_ne!(pair[0].1, pair[1].1);
    assert_eq!(gateway.requests(), 2);
    drop((w, h));
    closed_snapshot(root).await;
    pair
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn repeated_conflicting_and_missing_receipt_rows_do_not_inflate_the_personal_subtotal()
 {
    let root = tempfile::tempdir().unwrap();
    let pair = publish_pair(root.path()).await;
    let (pa, epoch, listener) = login(root.path(), 1).await;
    for (id, channel, state) in [
        (31, 17, "complete"),
        (31, 23, "unknown"),
        (32, 17, "partial"),
    ] {
        let server = listener.try_clone().unwrap();
        let turn = pair[0].1.clone();
        let response_thread = std::thread::spawn(move || {
            account_window(&server, true);
            response(
                &server,
                "GET /model/calls?page=1&pageSize=200 ",
                json!({"total":1,"list":[
                    {"chat_id":31,"model_name":IDS[0],"channel_model_id":17,"credit_consumed":4,"created_at":AT}
                ]}),
            );
            let call = |chat, model| json!({"chatId":chat,"modelName":IDS[0],"channelModelId":model,"creditConsumed":70,"callStatus":"SUCCESS","createdAt":AT});
            response(
                &server,
                &format!("GET /credits/usageByTurn?turnId={turn} "),
                json!({
                    "turnId":turn,"callCount":2,"creditsConsumed":140,"calls":[call(31,17),call(id,channel)]
                }),
            );
        });
        let reply = pa
            .pa_usage_get(request(
                &epoch,
                json!({"period":"month","briefMessageId":pair[0].0}),
            ))
            .await
            .unwrap();
        response_thread.join().unwrap();
        let brief = &reply["data"]["brief"];
        assert_eq!(brief["spent"]["state"], state, "{id} {channel} {brief}");
        assert_eq!(
            brief["spent"]["value"],
            json!((state != "unknown").then_some("4"))
        );
        assert_eq!(
            brief["calls"]["value"],
            json!((state != "unknown").then_some("1"))
        );
        no_request(&listener);
    }
}

fn account_window(server: &TcpListener, month: bool) {
    response(server, "GET /credits/balance ", json!({"balance":120}));
    response(
        server,
        "GET /credits/consumptionStats?",
        json!({"dim":"day","startTime":"2028-02-24T00:00:00Z","endTime":"2028-03-01T23:59:59.999Z","total":15}),
    );
    response(
        server,
        "GET /credits/consumptionStats?",
        json!({"dim":"day","startTime":if month {"2028-03-01T00:00:00Z"}else{"2028-02-17T00:00:00Z"},"endTime":"2028-03-01T12:00:00Z","total":15}),
    );
}

fn account_rows(server: &TcpListener, month: bool) {
    account_window(server, month);
    response(
        server,
        "GET /model/calls?page=1&pageSize=200 ",
        json!({"total":2,"list":[
            {"chat_id":41,"model_name":IDS[0],"channel_model_id":17,"credit_consumed":11,"created_at":AT},
            {"chat_id":31,"model_name":IDS[0],"channel_model_id":17,"credit_consumed":4,"created_at":AT}
        ]}),
    );
}

fn billed(server: TcpListener, turn: String, chat: i64, month: bool) {
    account_rows(&server, month);
    // The mixed receipt amount never becomes a personal amount.
    response(
        &server,
        &format!("GET /credits/usageByTurn?turnId={turn} "),
        json!({
            "turnId":turn,"callCount":1,"creditsConsumed":70,"calls":[
                {"chatId":chat,"modelName":IDS[0],"channelModelId":17,"creditConsumed":70,"callStatus":"SUCCESS","createdAt":AT}
            ]
        }),
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
#[ignore = "isolated application billing driver, needs the line-oriented component host"]
async fn usage_window() {
    use std::io::{BufRead, Write};
    let user = match std::env::var("FLOWY_APP_TEST_MODE").as_deref() {
        Ok("payer") => 1,
        Ok("different") => 2,
        _ => panic!("choose a controlled billing window"),
    };
    let root = tempfile::tempdir().unwrap();
    let pair = publish_pair(root.path()).await;
    let (pa, epoch, listener) = login(root.path(), user).await;
    let emit = |value: Value| {
        println!("app_frame={value}");
        std::io::stdout().flush().unwrap();
    };
    emit(json!({"epoch":epoch}));
    for line in std::io::stdin().lock().lines() {
        let row: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let input = row["request"].clone();
        let reply = match row["command"].as_str().unwrap() {
            "finish" => break,
            "pa_brief_settings_get" => pa.pa_brief_settings_get(input).await,
            "pa_schedules_get" => pa.pa_schedules_get(input).await,
            "pa_brief_history" => pa.pa_brief_history(input).await,
            "pa_usage_get" if user == 2 => pa.pa_usage_get(input).await,
            "pa_usage_get" => {
                let message = &input["body"]["briefMessageId"];
                let (index, (_, turn)) = pair
                    .iter()
                    .enumerate()
                    .find(|(_, (id, _))| {
                        id.as_str() == message.as_str().unwrap()
                    })
                    .expect("unknown publication");
                let month = input["body"]["period"] == "month";
                let turn = turn.clone();
                let server = listener.try_clone().unwrap();
                let receipt = std::thread::spawn(move || {
                    billed(server, turn, [31, 41][index], month)
                });
                let result = pa.pa_usage_get(input).await;
                receipt.join().unwrap();
                result
            }
            _ => panic!("not a billing read"),
        };
        assert!(
            pa.gate
                .running(epoch.as_str().unwrap())
                .is_ok_and(|v| v.is_none())
        );
        no_request(&listener);
        emit(reply.unwrap());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn two_identical_briefs_use_only_their_own_calls_across_reopen() {
    let root = tempfile::tempdir().unwrap();
    let pair = publish_pair(root.path()).await;
    for user in [2, 1] {
        let (pa, epoch, listener) = login(root.path(), user).await;
        for ((id, turn), (chat, spent)) in
            pair.iter().zip([(31, "4"), (41, "11")])
        {
            let query = request(
                &epoch,
                json!({"period":if user==1{"month"}else{"all"},"briefMessageId":id}),
            );
            let check = pa.pa_usage_get(query.clone());
            let reply = if user == 2 {
                check.await.unwrap()
            } else {
                let server = listener.try_clone().unwrap();
                let turn = turn.clone();
                let response = std::thread::spawn(move || {
                    billed(server, turn, chat, true)
                });
                let reply = check.await.unwrap();
                response.join().unwrap();
                reply
            };
            assert_eq!(reply["ok"], true, "{reply}");
            let data = &reply["data"];
            let brief = &data["brief"];
            assert_eq!(brief["messageId"], *id);
            if user == 1 {
                assert_eq!(
                    brief["calls"],
                    json!({"state":"partial","value":"1"})
                );
                assert_eq!(
                    brief["spent"],
                    json!({"state":"partial","value":spent})
                );
                assert_eq!(data["spent"]["value"], "15");
            } else {
                for field in ["calls", "spent"] {
                    assert_eq!(
                        brief[field],
                        json!({"state":"unknown","value":null})
                    );
                }
            }
            assert!(!reply.to_string().contains(turn));
            assert!(!reply.to_string().contains("work/"));
            assert!(
                pa.gate
                    .running(epoch.as_str().unwrap())
                    .is_ok_and(|v| v.is_none())
            );
            no_request(&listener);
            println!(
                "brief_usage_wire {}",
                json!({"request":query,"response":reply})
            );
        }
        assert_eq!(
            closed_snapshot(root.path())
                .await
                .messages
                .iter()
                .filter(|m| m.origin == "notice")
                .count(),
            3
        );
    }
}
