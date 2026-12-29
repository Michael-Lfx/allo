use flowy_account::ModelCallItem;
use flowy_pa_client::usage::Usage;
use serde_json::{Value, json};

fn decode(value: Value) -> ModelCallItem {
    serde_json::from_value(value).expect("model/calls row")
}

#[test]
fn missing_cache_is_unknown_while_zero_remains_exact() {
    let omitted =
        decode(json!({"chatId":1,"promptTokens":100,"completionTokens":7}));
    let zero = decode(
        json!({"chatId":1,"promptTokens":100,"completionTokens":7,"cacheTokens":0}),
    );
    let unknown = Usage::from_balance(Some(0)).with_calls(&[omitted], true);
    let known = Usage::from_balance(Some(0)).with_calls(&[zero], true);
    let view = serde_json::to_value(&unknown).unwrap();
    let explicit = serde_json::to_value(&known).unwrap();
    println!("omittedCacheTokensState={}", view["cachedTokens"]["state"]);
    println!("balance={}", view["balance"]["value"]);
    println!("unknownSpend={}", view["spent"]["state"]);
    assert_eq!(
        view["cachedTokens"],
        json!({"state":"unknown","value":null})
    );
    assert_eq!(
        explicit["cachedTokens"],
        json!({"state":"complete","value":"0"})
    );
    assert_eq!(unknown.total_tokens().as_deref(), Some("107"));
    assert_eq!(known.total_tokens().as_deref(), Some("107"));
    assert_eq!(unknown.uncached_tokens(), None);
    assert_eq!(unknown.cache_hit_percent(), None);
    assert_eq!(known.cache_hit_percent(), Some(0));
}

#[test]
fn public_usage_keeps_original_precision_and_missing_columns() {
    let row = decode(
        json!({"chat_id":1,"prompt_tokens":9007199254740993_i64,"completion_tokens":7}),
    );
    let usage = Usage::from_balance(Some(0)).with_calls(&[row], true);
    let contract: Value = serde_json::from_str(include_str!(
        "../../../docs/contract-v1.examples.json"
    ))
    .unwrap();
    let cases = contract["cases"].as_array().unwrap();
    let sample = cases.iter().find(|case| case["caseId"] == "U1").unwrap();
    assert_eq!(
        serde_json::to_value(&usage).unwrap(),
        sample["response"]["data"]
    );
    assert_eq!(usage.total_tokens().as_deref(), Some("9007199254741000"));
}

#[test]
fn cache_uses_weighted_input_and_does_not_increase_the_total() {
    let rows = [
        decode(
            json!({"chatId":1,"promptTokens":100,"completionTokens":20,"cacheTokens":80}),
        ),
        decode(
            json!({"chatId":2,"promptTokens":300,"completionTokens":30,"cacheTokens":60}),
        ),
    ];
    let usage = Usage::from_balance(None).with_calls(&rows, true);
    let view = serde_json::to_value(&usage).unwrap();
    assert_eq!(view["balance"], json!({"state":"unknown","value":null}));
    assert_eq!(view["cachedTokens"]["value"], "140");
    assert_eq!(view["outputTokens"]["value"], "50");
    assert_eq!(usage.total_tokens().as_deref(), Some("450"));
    assert_eq!(usage.uncached_tokens().as_deref(), Some("260"));
    assert_eq!(usage.cache_hit_percent(), Some(35));
}

#[test]
fn malformed_components_never_turn_into_a_zero_or_an_impossible_rate() {
    for (input, cache, total) in [
        (0, 0, Some("7")),
        (100, 101, Some("107")),
        (100, -1, Some("107")),
        (-1, 0, None),
        (i64::MAX, 0, None),
    ] {
        let row = decode(
            json!({"chatId":2,"promptTokens":input,"completionTokens":7,"cacheTokens":cache}),
        );
        let usage = Usage::from_balance(Some(-1)).with_calls(&[row], true);
        assert_eq!(usage.total_tokens().as_deref(), total);
        if input != i64::MAX {
            assert_eq!(usage.cache_hit_percent(), None);
        }
        let view = serde_json::to_value(&usage).unwrap();
        assert_eq!(view["balance"], json!({"state":"unknown","value":null}));
        if input < 0 || cache < 0 || cache > input {
            assert_eq!(
                view["cachedTokens"],
                json!({"state":"unknown","value":null})
            );
        }
    }
}

#[test]
fn pages_cannot_double_count_a_repeated_or_conflicting_call() {
    let rows: Vec<_> = (1..=201).rev().map(|id| decode(json!({
        "chatId":id,"promptTokens":2,"completionTokens":1,"cacheTokens":1,
        "createdAt":"2028-02-29T23:59:59.999+08:00"
    }))).collect();
    let stable = Usage::from_balance(None).with_calls(&rows, true);
    assert_eq!(stable.total_tokens().as_deref(), Some("603"));
    let mut overlap = rows.clone();
    overlap.push(rows[199].clone());
    let repeated = Usage::from_balance(None).with_calls(&overlap, true);
    assert_eq!(
        repeated.total_tokens().as_deref(),
        Some("603"),
        "charge a call once"
    );
    assert_eq!(
        serde_json::to_value(repeated).unwrap()["inputTokens"]["state"],
        "partial"
    );
    overlap.last_mut().unwrap().prompt_tokens = Some(12);
    let conflict = Usage::from_balance(None).with_calls(&overlap, true);
    assert_eq!(
        conflict.total_tokens().as_deref(),
        Some("600"),
        "conflicting call has no reliable token count"
    );
    assert_eq!(
        serde_json::to_value(conflict).unwrap()["inputTokens"]["state"],
        "partial"
    );
}

#[test]
fn consumption_uses_personal_model_debits_only() {
    use flowy_account::{
        CreditConsumptionStats, CreditUsageByType, TurnCreditUsage,
    };
    let personal: CreditUsageByType = serde_json::from_value(json!({
        "balance":120,"includeTeamSeat":false,
        "list":[{"type":"PLAN","remaining":120},
                {"type":"DAILY_CHECKIN","buckets":[{"expired":true,"used":20}]}]
    }))
    .unwrap();
    let seats: CreditUsageByType = serde_json::from_value(json!({
        "balance":170,"includeTeamSeat":true,"list":[{"type":"TEAM_SEAT","remaining":50}]
    })).unwrap();
    let trend: CreditConsumptionStats = serde_json::from_value(json!({
        "dim":"day","total":20,
        "startTime":"2028-03-01T00:00:00+08:00",
        "endTime":"2028-03-03T00:00:00+08:00",
        "list":[
            {"bucket":"2028-03-01","consumed":6},
            {"bucket":"2028-03-02","consumed":14}
        ]
    }))
    .unwrap();
    let receipt: TurnCreditUsage = serde_json::from_value(json!({
        "callCount":1,"creditsConsumed":10,"calls":[{"chatId":123,"creditConsumed":10}]
    })).unwrap();
    let zero = decode(json!({"chat_id":123,"credit_consumed":0}));
    let view = serde_json::to_value(
        Usage::from_balance(personal.balance).with_calls(&[zero], true),
    )
    .unwrap();
    assert_eq!(view["balance"]["value"], "120");
    assert_eq!(seats.balance, Some(170));
    assert_eq!(receipt.credits_consumed, Some(10));
    assert_eq!(trend.total, Some(20));
    assert_eq!(view["spent"], json!({"state":"unknown","value":null}));
    let overview = serde_json::to_value(
        Usage::from_balance(personal.balance).with_personal_trend(&trend),
    )
    .unwrap();
    assert_eq!(overview["spent"], json!({"state":"complete","value":"20"}));
}

#[test]
fn a_default_response_does_not_prove_current_period_or_all_time() {
    let unbounded: flowy_account::CreditConsumptionStats = serde_json::from_value(json!({
        "dim":"day","total":20,"list":[{"bucket":"2028-02-29","consumed":20}]
    })).unwrap();
    let overview =
        Usage::from_balance(Some(120)).with_personal_trend(&unbounded);
    let view = serde_json::to_value(overview).unwrap();
    assert_eq!(view["spent"], json!({"state":"unknown","value":null}));
    assert_eq!(view["balance"]["value"], "120");
}

fn service(
    replies: Vec<(&'static str, Value)>,
) -> (
    flowy_account::AuthClient,
    std::thread::JoinHandle<Vec<String>>,
) {
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        time::{Duration, Instant},
    };
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let auth = flowy_account::AuthClient::new(flowy_account::Config {
        base_url: format!("http://{}", listener.local_addr().unwrap()),
        channel: String::new(),
        app: String::new(),
        invite_code: String::new(),
    });
    listener.set_nonblocking(true).unwrap();
    let server = std::thread::spawn(move || {
        let mut requests = vec![];
        let end = Instant::now() + Duration::from_secs(5);
        for (path, data) in replies {
            let mut socket = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(e)
                        if e.kind() == std::io::ErrorKind::WouldBlock
                            && Instant::now() < end =>
                    {
                        std::thread::sleep(Duration::from_millis(5))
                    }
                    Err(e) => panic!("expected local request: {e}"),
                }
            };
            socket.set_nonblocking(false).unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(&socket);
            let mut request = String::new();
            reader.read_line(&mut request).unwrap();
            assert!(request.starts_with(path), "{request}");
            requests.push(request);
            for line in reader.lines() {
                if line.unwrap().is_empty() {
                    break;
                }
            }
            let body = json!({"code":200,"data":data}).to_string();
            write!(socket, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection:close\r\nContent-Length: {}\r\n\r\n{body}",body.len()).unwrap();
        }
        requests
    });
    (auth, server)
}
fn identity() -> Result<flowy_account::Session, &'static str> {
    Ok(flowy_account::Session {
        user_id: Some(1),
        access_token: "test-only".into(),
        display_name: String::new(),
        email: String::new(),
    })
}

#[test]
fn fixed_window_rejects_call_rows_after_its_claimed_cutoff() {
    use flowy_pa_client::usage::{FixedClock, Period};
    let clock = FixedClock {
        now: time::OffsetDateTime::parse(
            "2028-03-01T12:00:00Z",
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap(),
        offset: time::UtcOffset::UTC,
    };
    let (auth, server) = service(vec![
        ("GET /credits/balance ", json!({"balance":120})),
        (
            "GET /credits/consumptionStats?",
            json!({"dim":"day","total":20,"startTime":"2028-03-01T00:00:00Z","endTime":"2028-03-01T12:00:00Z"}),
        ),
        (
            "GET /model/calls?",
            json!({"total":2,"list":[
                {"chat_id":2,"created_at":"2028-03-01T18:00:00Z","prompt_tokens":11},
                {"chat_id":1,"created_at":"2028-03-01T12:00:00Z","prompt_tokens":3}
            ]}),
        ),
    ]);
    let view = json!(
        Usage::read(&auth, identity, Period::Month, Some(clock)).unwrap()
    );
    server.join().unwrap();
    assert_eq!(view["asOf"], "2028-03-01T12:00:00Z");
    assert_eq!(view["inputTokens"], json!({"state":"complete","value":"3"}));
    assert_eq!(view["spent"]["state"], "complete");
}

#[test]
fn fixed_window_requires_the_inclusive_end_returned_by_the_service() {
    use flowy_pa_client::usage::{FixedClock, Period};
    let clock = FixedClock {
        now: time::OffsetDateTime::parse(
            "2028-03-01T23:59:59.999Z",
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap(),
        offset: time::UtcOffset::UTC,
    };
    for (end, state) in [
        ("2028-03-01T23:59:59.999Z", "complete"),
        ("2028-03-02T00:00:00Z", "unknown"),
    ] {
        let (auth, server) = service(vec![
            ("GET /credits/balance ", json!({"balance":120})),
            (
                "GET /credits/consumptionStats?",
                json!({"dim":"day","total":20,"startTime":"2028-03-01T00:00:00Z","endTime":end}),
            ),
            (
                "GET /model/calls?",
                json!({"total":2,"list":[
                    {"chat_id":2,"created_at":"2028-03-02T00:00:00Z","prompt_tokens":11},
                    {"chat_id":1,"created_at":"2028-03-01T23:59:59.999Z","prompt_tokens":3}
                ]}),
            ),
        ]);
        let view = json!(
            Usage::read(&auth, identity, Period::Month, Some(clock)).unwrap()
        );
        server.join().unwrap();
        assert_eq!(view["inputTokens"]["value"], "3");
        assert_eq!(view["spent"]["state"], state);
    }
}

#[test]
fn service_periods_separate_call_and_posting_dates_and_limit_history() {
    use flowy_pa_client::usage::{FixedClock, Period};
    let clock = FixedClock {
        now: time::OffsetDateTime::parse(
            "2028-03-01T15:22:01+08:00",
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap(),
        offset: time::UtcOffset::from_hms(8, 0, 0).unwrap(),
    };
    for (period, start, total, state) in [
        (Period::Month, "2028-03-01", "6", "complete"),
        (Period::Days14, "2028-02-17", "9", "complete"),
        (Period::All, "2028-02-17", "9", "partial"),
    ] {
        let (auth, server) = service(vec![
            ("GET /credits/balance ", json!({"balance":120})),
            (
                "GET /credits/consumptionStats?",
                json!({
                    "dim":"day","total":20,"startTime":format!("{start}T00:00:00+08:00"),"endTime":"2028-03-01T15:22:01+08:00",
                    "list":[{"bucket":"2028-03-01","consumed":20}]
                }),
            ),
            (
                "GET /model/calls?page=1&pageSize=200 ",
                json!({"total":3,"list":[
                    {"chat_id":3,"created_at":"2028-03-01T00:00:00+08:00","prompt_tokens":5,"completion_tokens":1},
                    {"chat_id":2,"created_at":"2028-02-29T23:59:59.999+08:00","prompt_tokens":2,"completion_tokens":1},
                    {"chat_id":1,"created_at":"2028-02-16T23:59:59.999+08:00","prompt_tokens":10,"completion_tokens":1}
                ]}),
            ),
        ]);
        let result = Usage::read(&auth, identity, period, Some(clock)).unwrap();
        let requests = server.join().unwrap();
        assert!(requests[1].contains(start));
        assert!(requests[1].contains("15%3A22%3A01"));
        let view = serde_json::to_value(&result).unwrap();
        assert_eq!(view["spent"], json!({"state":state,"value":"20"}));
        assert_eq!(view["balance"]["value"], "120");
        assert_eq!(view["inputTokens"]["state"], state);
        assert_eq!(result.total_tokens().as_deref(), Some(total));
    }
}

#[test]
fn two_pages_are_bounded_and_an_unstable_second_page_cannot_hide_personal_totals()
 {
    use flowy_pa_client::usage::{FixedClock, Period};
    let clock = FixedClock {
        now: time::OffsetDateTime::parse(
            "2028-03-01T15:22:01+08:00",
            &time::format_description::well_known::Rfc3339,
        )
        .unwrap(),
        offset: time::UtcOffset::from_hms(8, 0, 0).unwrap(),
    };
    let row = |id: i64| json!({"chat_id":id,"created_at":"2028-03-01T04:00:00+08:00","prompt_tokens":2,"completion_tokens":1,"cache_tokens":1});
    let first: Vec<_> = (2..=201).rev().map(row).collect();
    for (response, expected, state) in [
        (json!({"total":201,"list":[row(1)]}), "603", "complete"),
        (
            json!({"total":202,"list":[row(2),row(1)]}),
            "603",
            "partial",
        ),
        (json!({"total":201,"list":[row(2)]}), "600", "partial"),
        (
            json!({"total":201,"list":[{"chat_id":1,"prompt_tokens":2}]}),
            "600",
            "partial",
        ),
        (Value::Null, "600", "partial"),
    ] {
        let (auth, server) = service(vec![
            ("GET /credits/balance ", json!({"balance":120})),
            (
                "GET /credits/consumptionStats?",
                json!({
                    "dim":"day","total":20,"startTime":"2028-03-01T00:00:00+08:00","endTime":"2028-03-01T15:22:01+08:00"
                }),
            ),
            (
                "GET /model/calls?page=1&pageSize=200 ",
                json!({"total":201,"list":first}),
            ),
            ("GET /model/calls?page=2&pageSize=200 ", response),
        ]);
        let usage =
            Usage::read(&auth, identity, Period::Month, Some(clock)).unwrap();
        assert_eq!(server.join().unwrap().len(), 4);
        assert_eq!(usage.total_tokens().as_deref(), Some(expected));
        let view = serde_json::to_value(usage).unwrap();
        assert_eq!(view["inputTokens"]["state"], state);
        assert_eq!(view["spent"], json!({"state":"complete","value":"20"}));
    }
}

#[test]
fn a_late_balance_cannot_cross_the_original_sign_in_epoch() {
    use flowy_pa_client::usage::Period;
    let (auth, server) =
        service(vec![("GET /credits/balance ", json!({"balance":120}))]);
    let mut first = true;
    let result = Usage::read(
        &auth,
        || {
            if std::mem::take(&mut first) {
                identity()
            } else {
                Err("changed login")
            }
        },
        Period::Month,
        None,
    );
    assert_eq!(result.err(), Some("changed login"));
    assert_eq!(server.join().unwrap().len(), 1);
}

#[test]
fn empty_incomplete_reads_clear_the_previous_account_view() {
    let old = Usage::from_balance(Some(0)).with_calls(&[decode(json!({"chatId":1,"promptTokens":5,"completionTokens":1,"cacheTokens":1}))],true);
    let partial = old.with_calls(&[], false);
    assert_eq!(partial.total_tokens(), None);
    assert_eq!(
        serde_json::to_value(partial).unwrap()["inputTokens"]["state"],
        "unknown"
    );
}
