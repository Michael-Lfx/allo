use super::routing_tests::account_with_local_billing;
use super::*;
use crate::ipc::PaIpc;
use crate::usage::{FixedClock, Period};
use flowy_account::Config;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use time::OffsetDateTime;

mod brief;
pub(super) mod tasks;

const AT: &str = "2028-03-01T01:00:00Z";
fn clock() -> FixedClock {
    FixedClock {
        now: OffsetDateTime::from_unix_timestamp(1_835_524_800).unwrap(),
        offset: time::UtcOffset::UTC,
    }
}
fn fresh() -> String {
    uuid::Uuid::now_v7().to_string()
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

fn response(listener: &TcpListener, expected: &str, reply: Value) {
    respond_to(listener, |line| {
        assert!(line.starts_with(expected));
        reply
    });
}

fn respond_to(listener: &TcpListener, respond: impl FnOnce(&str) -> Value) {
    let until = std::time::Instant::now() + Duration::from_secs(5);
    let mut socket = loop {
        match listener.accept() {
            Ok((socket, _)) => break socket,
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    && std::time::Instant::now() < until =>
            {
                std::thread::sleep(Duration::from_millis(5))
            }
            Err(e) => panic!("missing billing request {e}"),
        }
    };
    socket.set_nonblocking(false).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut request = BufReader::new(&socket).lines();
    let reply = respond(&request.next().unwrap().unwrap());
    for line in request {
        if line.unwrap().is_empty() {
            break;
        }
    }
    let body = json!({"code":200,"data":reply}).to_string();
    write!(socket,"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len()).unwrap();
}

fn receipt(turn: &str, id: i64, amount: i64) -> Value {
    let call = |id, charge, status: &str| json!({"chatId":id,"modelName":ROUTE,"channelModelId":17,"creditConsumed":charge,"callStatus":status,"createdAt":AT});
    let calls = if id == 31 {
        vec![call(31, 8, "FAILED"), call(32, 2, "SUCCESS")]
    } else {
        vec![call(id, amount, "SUCCESS")]
    };
    json!({"turnId":turn,"callCount":calls.len(),"creditsConsumed":amount,"calls":calls})
}

#[test]
fn strict_probe_cannot_establish_personal_cost_of_a_mixed_turn() {
    let (_root, listener, gateway) = account_with_local_billing(1);
    let turn = reserve(&gateway.0.turns, None, ROUTE, None, "job").unwrap();
    let target = turn.clone();
    let server = std::thread::spawn(move || {
        response(
            &listener,
            &format!("GET /credits/usageByTurn?turnId={target} "),
            receipt(&target, 31, 10),
        );
    });
    let result = gateway.receipts(&[turn]).unwrap();
    server.join().unwrap();
    println!(
        "mixedTurnCalls={} strictProbeCredits={}",
        result["turns"][0]["call_count"], result["credits"]
    );
    assert_eq!(result["turns"][0]["call_count"], 2);
    assert_eq!(result["reconciled"], false);
    assert!(result["credits"].is_null());
}

#[test]
fn charge_lookup_rejects_a_mismatched_attempt_before_any_billing_read() {
    for other_account in [true, false] {
        let (_root, listener, gateway) = account_with_local_billing(1);
        let key = fresh();
        gateway
            .0
            .attempts
            .set(WorkspaceAttempts {
                current: Arc::new(|_| Ok(())),
                record: Arc::new(|_| Ok(())),
                lookup: Arc::new(move |owner, source| {
                    Ok(vec![AttemptRef {
                        owner: if other_account {
                            owner_key(2)
                        } else {
                            owner.to_owned()
                        },
                        session: if other_account {
                            format!("chat/{source}")
                        } else {
                            format!("chat/{}", fresh())
                        },
                        route: ROUTE.into(),
                        turn_id: fresh(),
                        inference: fresh(),
                        reserved_at_ms: 1,
                    }])
                }),
            })
            .ok()
            .unwrap();
        let count = gateway
            .reserved_attempts_for_input(&key)
            .unwrap_or_default();
        println!("mismatchedAttemptCount={count}");
        assert_eq!(count, 0);
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }
}

#[test]
fn personal_call_groups_exclude_seats_and_require_a_complete_denominator() {
    for case in [
        "stable",
        "short",
        "duplicate",
        "unconfirmed",
        "conflict",
        "unassigned",
        "zero",
    ] {
        let (_root, listener, gateway) = account_with_local_billing(1);
        let sources = [fresh(), format!("work/{}/1", fresh())];
        let keys = sources.clone();
        let a = fresh();
        let b = fresh();
        let turns = [a.clone(), b.clone()];
        gateway
            .0
            .attempts
            .set(WorkspaceAttempts {
                current: Arc::new(|_| Ok(())),
                record: Arc::new(|_| Ok(())),
                lookup: Arc::new(move |owner, key| {
                    let index = keys.iter().position(|id| id == key).unwrap();
                    Ok(vec![AttemptRef {
                        owner: owner.to_string(),
                        session: if index == 0 {
                            format!("chat/{key}")
                        } else {
                            key.to_string()
                        },
                        route: ROUTE.into(),
                        turn_id: turns[index].clone(),
                        inference: fresh(),
                        reserved_at_ms: 1,
                    }])
                }),
            })
            .ok()
            .unwrap();
        let clock = clock();
        let spent = if case == "zero" { 0 } else { 20 };
        let server = std::thread::spawn(move || {
            response(
                &listener,
                "GET /credits/balance ",
                json!({"balance":120}),
            );
            response(
                &listener,
                "GET /credits/consumptionStats?",
                json!({"dim":"day","startTime":"2028-03-01T00:00:00Z","endTime":"2028-03-01T12:00:00Z","total":spent}),
            );
            let call = |id, charge| json!({"chat_id":id,"model_name":ROUTE,"channel_model_id":17,"credit_consumed":charge,"created_at":AT,"prompt_tokens":1,"completion_tokens":1,"cache_tokens":0});
            let mut rows = vec![
                call(40, if case == "unconfirmed" { 0 } else { 14 }),
                call(32, 2),
                call(31, 4),
            ];
            if case == "zero" {
                for row in &mut rows {
                    row["credit_consumed"] = json!(0);
                }
            }
            if case == "duplicate" {
                rows.push(call(31, 4));
            }
            let total = if case == "short" { 201 } else { rows.len() };
            response(
                &listener,
                "GET /model/calls?page=1&pageSize=200 ",
                json!({"total":total,"list":rows}),
            );
            response(
                &listener,
                &format!("GET /credits/usageByTurn?turnId={a} "),
                receipt(&a, 31, 10),
            );
            let mut bill = receipt(&b, 40, 14);
            if case == "conflict" {
                bill["calls"][0]["channelModelId"] = json!(23);
            }
            if case == "unassigned" {
                bill["turnId"] = json!(fresh());
            }
            response(
                &listener,
                &format!("GET /credits/usageByTurn?turnId={b} "),
                bill,
            );
        });
        let (usage, grouping) = gateway
            .personal_usage(Period::Month, clock, &sources)
            .unwrap();
        server.join().unwrap();
        assert_eq!(
            serde_json::to_value(usage).unwrap()["spent"]["value"],
            spent.to_string()
        );
        let groups = grouping.groups;
        assert_eq!(groups[0].calls, 2);
        println!(
            "case={case} covered={} ratios={:?} {:?}",
            grouping.complete, groups[0].percent, groups[1].percent
        );
        if case == "zero" {
            assert!(
                groups
                    .iter()
                    .all(|g| g.personal.is_none() && g.percent.is_none())
            );
            continue;
        }
        assert_eq!(groups[0].personal.as_deref(), Some("6"));
        assert_eq!(groups[0].percent, (case == "stable").then_some(30));
        assert_eq!(groups[1].percent, (case == "stable").then_some(70));
        if matches!(case, "conflict" | "unassigned") {
            assert_eq!(grouping.unassigned.calls, 1);
            assert_eq!(groups[1].calls, 0);
        } else if case == "unconfirmed" {
            assert!(groups[1].personal.is_none());
        } else {
            assert_eq!(groups[1].personal.as_deref(), Some("14"));
        }
        assert_eq!(gateway.requests(), 0);
    }
}

pub(super) async fn verify_actual_attempts(
    workspace: &Path,
    sources: [String; 2],
    turns: [String; 3],
) {
    use super::routing_tests::IDS;
    let (_auth, listener, gateway) = account_with_local_billing(1);
    let _harness = crate::client::open_account_harness(
        &gateway,
        workspace,
        &tokio::runtime::Handle::current(),
    )
    .unwrap();
    let server = std::thread::spawn(move || {
        response(&listener, "GET /credits/balance ", json!({"balance":120}));
        response(
            &listener,
            "GET /credits/consumptionStats?",
            json!({"dim":"day","startTime":"2028-03-01T00:00:00Z","endTime":"2028-03-01T12:00:00Z","total":20}),
        );
        let rows = [(31, IDS[0], 4), (32, IDS[1], 2), (40, IDS[0], 14)];
        let page=rows.iter().rev().map(|(id,model,amount)|json!({"chat_id":id,"model_name":model,"channel_model_id":17,"credit_consumed":amount,"created_at":AT})).collect::<Vec<_>>();
        response(
            &listener,
            "GET /model/calls?page=1&pageSize=200 ",
            json!({"total":page.len(),"list":page}),
        );
        for (turn, (id, model, amount)) in turns.iter().zip(rows) {
            response(
                &listener,
                &format!("GET /credits/usageByTurn?turnId={turn} "),
                json!({"turnId":turn,"callCount":1,"creditsConsumed":amount,"calls":[{"chatId":id,"modelName":model,"channelModelId":17,"creditConsumed":amount,"callStatus":"FAILED","createdAt":AT}]}),
            );
        }
        listener
    });
    let groups = tokio::task::spawn_blocking(move || {
        let (_usage, breakdown) = gateway
            .personal_usage(Period::Month, clock(), &sources)
            .unwrap();
        assert_eq!(gateway.requests(), 0);
        breakdown.groups
    })
    .await
    .unwrap();
    let listener = server.join().unwrap();
    assert_eq!(groups[0].calls, 2);
    assert_eq!(groups[0].percent, Some(30));
    assert_eq!(groups[1].calls, 1);
    assert_eq!(groups[1].percent, Some(70));
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

fn probe_calls(call_ids: &[i64]) -> Value {
    let (_root, listener, gateway) = account_with_local_billing(1);
    let turns = call_ids
        .iter()
        .map(|_| reserve(&gateway.0.turns, None, ROUTE, None, "job").unwrap())
        .collect::<Vec<_>>();
    let records = turns
        .iter()
        .cloned()
        .zip(call_ids.iter().copied())
        .collect::<Vec<_>>();
    let server = std::thread::spawn(move || {
        for (turn, call) in records {
            let mut data = receipt(&turn, call, 4);
            data["calls"][0]["promptTokens"] = json!(20);
            data["calls"][0]["completionTokens"] = json!(10);
            response(
                &listener,
                &format!("GET /credits/usageByTurn?turnId={turn} "),
                data,
            );
        }
    });
    let requests = gateway.requests();
    let result = gateway.receipts(&turns).unwrap();
    server.join().unwrap();
    assert_eq!(gateway.requests(), requests);
    assert_eq!(result["requests"], call_ids.len());
    let returned = result["turns"].as_array().unwrap();
    assert_eq!(returned.len(), turns.len());
    for (row, turn) in returned.iter().zip(turns) {
        assert_eq!(row["turn_id"], turn);
        assert_eq!(row["turn_match"], true);
        assert_eq!(row["rows"], 1);
    }
    eprintln!(
        "usage-probe {}",
        json!({"calls":call_ids,"reconciled":result["reconciled"],"credits":result["credits"],
        "rows":returned.iter().map(|r|&r["reconciled"]).collect::<Vec<_>>()})
    );
    result
}

fn unconfirmed_probe(result: &Value) {
    assert_eq!(result["reconciled"], false);
    for field in ["credits", "prompt_tokens", "completion_tokens"] {
        assert!(result.get(field).is_some_and(Value::is_null));
    }
}

#[test]
fn strict_probe_counts_separate_calls_with_matching_amounts() {
    let result = probe_calls(&[41, 42]);
    assert_eq!(result["reconciled"], true);
    assert_eq!(result["credits"], 8);
    assert_eq!(result["prompt_tokens"], 40);
    assert_eq!(result["completion_tokens"], 20);
}

#[test]
fn strict_probe_rejects_a_zero_call_id() {
    let result = probe_calls(&[0]);
    unconfirmed_probe(&result);
    assert_eq!(result["turns"][0]["reconciled"], false);
}

#[test]
fn strict_probe_rejects_one_call_claimed_by_two_attempts() {
    let result = probe_calls(&[41, 42, 41]);
    unconfirmed_probe(&result);
    for index in [0_usize, 2] {
        assert_eq!(result["turns"][index]["reconciled"], false);
        assert!(result["turns"][index]["credits"].is_null());
    }
    assert_eq!(result["turns"][1]["credits"], 4);
}

mod coverage;
