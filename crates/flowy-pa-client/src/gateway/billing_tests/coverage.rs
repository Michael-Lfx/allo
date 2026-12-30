//! Exercise the public account projection with isolated billing replies.
use super::{AT, clock, fresh, receipt, response};
use crate::{
    gateway::{
        AttemptRef, Gateway, ROUTE, WorkspaceAttempts, owner_key,
        routing_tests::account_with_local_billing,
    },
    usage::{Breakdown, Period, Usage},
};
use serde_json::{Value, json};
use std::{net::TcpListener, sync::Arc};

fn row(id: i64, personal: i64) -> Value {
    json!({"chat_id":id,"model_name":ROUTE,"channel_model_id":17,
        "credit_consumed":personal,"created_at":AT,
        "prompt_tokens":2,"completion_tokens":1,"cache_tokens":1})
}

fn trend(spent: Option<i64>) -> Value {
    json!({"dim":"day","startTime":"2028-03-01T00:00:00Z",
        "endTime":"2028-03-01T12:00:00Z","total":spent,
        "list":[{"bucket":"2028-03-01","consumed":spent}]})
}

fn read(
    gateway: &Gateway,
    listener: TcpListener,
    sources: &[String],
    balance: Value,
    stats: Value,
    pages: Vec<Value>,
    bills: Vec<(String, Value)>,
) -> Result<(Usage, Breakdown), String> {
    let server = std::thread::spawn(move || {
        response(&listener, "GET /credits/balance ", balance);
        response(&listener, "GET /credits/consumptionStats?", stats);
        for (index, page) in pages.into_iter().enumerate() {
            response(
                &listener,
                &format!("GET /model/calls?page={}&pageSize=200 ", index + 1),
                page,
            );
        }
        for (turn, bill) in bills {
            response(
                &listener,
                &format!("GET /credits/usageByTurn?turnId={turn} "),
                bill,
            );
        }
        listener
    });
    let result = gateway.personal_usage(Period::Month, clock(), sources);
    let idle = server.join().unwrap();
    assert_eq!(
        idle.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
    assert_eq!(gateway.requests(), 0);
    result
}

fn two_pages(case: &str, extra: Vec<Value>) -> (Value, usize) {
    let (_home, listener, gateway) = account_with_local_billing(1);
    let first = (2..=201).rev().map(|id| row(id, 1)).collect::<Vec<_>>();
    let (summary, details) = read(
        &gateway,
        listener,
        &[],
        json!({"balance":120}),
        trend(Some(20)),
        vec![
            json!({"total":201,"list":first}),
            json!({"total":201,"list":extra}),
        ],
        vec![],
    )
    .unwrap();
    let result = json!(summary);
    assert!(details.groups.is_empty());
    let calls = details.unassigned.calls;
    eprintln!(
        "usage-pages {}",
        json!({"case":case,"usage":result,"calls":calls,"personal":details.unassigned.personal,"modelRequests":gateway.requests()})
    );
    assert_eq!(result["spent"], json!({"state":"complete","value":"20"}));
    (result, calls)
}

#[test]
fn controlled_pages_count_distinct_calls_and_preserve_authoritative_trend() {
    let (full, calls) = two_pages("stable", vec![row(1, 1)]);
    assert_eq!(calls, 201);
    assert_eq!(
        full["inputTokens"],
        json!({"state":"complete","value":"402"})
    );
    let (overlap, calls) = two_pages("overlap", vec![row(2, 1), row(1, 1)]);
    assert_eq!(calls, 201);
    assert_eq!(
        overlap["inputTokens"],
        json!({"state":"partial","value":"402"})
    );
    let (clash, calls) = two_pages("conflict", vec![row(2, 9), row(1, 1)]);
    assert_eq!(calls, 200);
    assert_eq!(
        clash["inputTokens"],
        json!({"state":"partial","value":"400"})
    );
}

#[test]
fn window_filter_does_not_hide_conflicting_versions_of_one_call() {
    let mut outside = row(2, 1);
    outside["created_at"] = json!("2028-02-29T23:59:59.999Z");
    let (view, calls) = two_pages("time-conflict", vec![outside, row(1, 1)]);
    assert_eq!(
        calls, 200,
        "the disputed call has no reliable creation window"
    );
    assert_eq!(
        view["inputTokens"],
        json!({"state":"partial","value":"400"})
    );
}

#[test]
fn unknown_values_and_confirmed_zero_stay_distinct() {
    for value in [None, Some(0_i64)] {
        let (_home, listener, gateway) = account_with_local_billing(1);
        let mut call = row(99, 0);
        for field in [
            "prompt_tokens",
            "completion_tokens",
            "cache_tokens",
            "credit_consumed",
        ] {
            call[field] = json!(value);
        }
        let balance = value.map_or_else(|| json!({}), |n| json!({"balance":n}));
        let (summary, details) = read(
            &gateway,
            listener,
            &[],
            balance,
            trend(value),
            vec![json!({"total":1,"list":[call]})],
            vec![],
        )
        .unwrap();
        let actual = json!(summary);
        let bucket = details.unassigned;
        eprintln!(
            "usage-absence {}",
            json!({"provided":value,"usage":actual,"calls":bucket.calls,"personal":bucket.personal,"percent":bucket.percent,"modelRequests":gateway.requests()})
        );
        assert_eq!(bucket.calls, 1);
        assert!(bucket.personal.is_none() && bucket.percent.is_none());
        for key in [
            "balance",
            "spent",
            "inputTokens",
            "outputTokens",
            "cachedTokens",
        ] {
            if value.is_some() {
                assert_eq!(
                    actual[key],
                    json!({"state":"complete","value":"0"})
                );
            } else {
                assert_eq!(
                    actual[key],
                    json!({"state":"unknown","value":null})
                );
            }
        }
    }
}

fn install(gateway: &Gateway, lookup: flowy_pa_harness::AttemptLookup) {
    gateway
        .0
        .attempts
        .set(WorkspaceAttempts {
            current: Arc::new(|_| panic!("usage must not start a model")),
            record: Arc::new(|_| panic!("usage must not reserve an attempt")),
            lookup,
        })
        .ok()
        .unwrap();
}

fn attempt(owner: &str, key: &str, turn: &str) -> AttemptRef {
    AttemptRef {
        owner: owner.to_owned(),
        session: key.into(),
        route: ROUTE.into(),
        turn_id: turn.into(),
        inference: fresh(),
        reserved_at_ms: 1,
    }
}

#[test]
fn a_turn_claimed_by_two_tasks_is_unassigned_before_any_receipt_read() {
    let (_home, listener, gateway) = account_with_local_billing(1);
    let sources =
        [format!("work/{}/1", fresh()), format!("work/{}/1", fresh())];
    let shared = fresh();
    install(
        &gateway,
        Arc::new(move |owner, key| Ok(vec![attempt(owner, key, &shared)])),
    );
    let (_, breakdown) = read(
        &gateway,
        listener,
        &sources,
        json!({"balance":120}),
        trend(Some(6)),
        vec![json!({"total":1,"list":[row(41,6)]})],
        vec![],
    )
    .unwrap();
    assert!(
        breakdown
            .groups
            .iter()
            .all(|g| g.calls == 0 && g.percent.is_none())
    );
    assert_eq!(breakdown.unassigned.calls, 1);
    assert!(!breakdown.complete);
}

#[test]
fn separate_turns_cannot_both_establish_the_same_call_even_in_one_group() {
    for collided in [false, true] {
        let (_home, listener, gateway) = account_with_local_billing(1);
        let a = format!("work/{}/1", fresh());
        let b = format!("work/{}/1", fresh());
        let sources = [a.clone(), b.clone()];
        let turns = [fresh(), fresh(), fresh()];
        let ids = turns.clone();
        install(
            &gateway,
            Arc::new(move |owner, key| {
                if key == a {
                    Ok(vec![
                        attempt(owner, key, &ids[0]),
                        attempt(owner, key, &ids[1]),
                    ])
                } else {
                    assert_eq!(key, b);
                    Ok(vec![attempt(owner, key, &ids[2])])
                }
            }),
        );
        let rows = vec![row(43, 14), row(42, 2), row(41, 4)];
        let mut bills = vec![
            (turns[0].clone(), receipt(&turns[0], 41, 4)),
            (turns[1].clone(), receipt(&turns[1], 42, 2)),
            (turns[2].clone(), receipt(&turns[2], 43, 14)),
        ];
        if collided {
            let duplicate = bills[0].1["calls"][0].clone();
            let bill = &mut bills[1].1;
            bill["calls"].as_array_mut().unwrap().push(duplicate);
            bill["callCount"] = json!(2);
            bill["creditsConsumed"] = json!(6);
        }
        let (usage, details) = read(
            &gateway,
            listener,
            &sources,
            json!({"balance":120}),
            trend(Some(20)),
            vec![json!({"total":3,"list":rows})],
            bills,
        )
        .unwrap();
        let [one, two] = details.groups.as_slice() else {
            panic!("two targets expected")
        };
        eprintln!(
            "usage-attribution {}",
            json!({"overlap":collided,"complete":details.complete,"unassigned":details.unassigned.calls,
            "counts":[one.calls,two.calls],"percent":[one.percent,two.percent],"usage":usage,"modelRequests":gateway.requests()})
        );
        assert_eq!(one.calls + two.calls + details.unassigned.calls, 3);
        assert_eq!(json!(usage)["spent"]["value"], "20");
        if collided {
            assert!(
                !details.complete,
                "one call has incompatible attempt identities"
            );
            assert_eq!(details.unassigned.calls, 1);
            assert!(one.percent.is_none() && two.percent.is_none());
        } else {
            assert!(details.complete);
            assert_eq!((one.percent, two.percent), (Some(30), Some(70)));
            let truncated = details.tasks(&sources, false);
            for item in truncated["items"].as_array().unwrap() {
                assert!(item["sharePercent"].is_null());
                assert_eq!(item["spent"]["state"], "partial");
            }
            assert_eq!(truncated["unassigned"]["calls"]["state"], "unknown");
        }
    }
}

#[test]
fn late_account_or_mismatched_receipt_owner_cannot_release_usage() {
    for mode in ["foreign-owner", "changed-login", "other-account"] {
        let (_home, listener, gateway) = account_with_local_billing(1);
        let weak = Arc::downgrade(&gateway.0);
        install(
            &gateway,
            Arc::new(move |owner, key| {
                if mode == "foreign-owner" {
                    return Ok(vec![attempt(&owner_key(2), key, &fresh())]);
                }
                let binding = weak.upgrade().unwrap();
                let mut session = binding.store.load().unwrap();
                if mode == "other-account" {
                    session.user_id = Some(2);
                }
                session.access_token = fresh();
                binding.store.save(&session).unwrap();
                Ok(vec![attempt(owner, key, &fresh())])
            }),
        );
        let source = format!("work/{}/1", fresh());
        let result = read(
            &gateway,
            listener,
            &[source],
            json!({"balance":120}),
            trend(Some(20)),
            vec![json!({"total":1,"list":[row(41,4)]})],
            vec![],
        );
        eprintln!(
            "usage-isolation {}",
            json!({"case":mode,"refused":result.is_err(),"modelRequests":gateway.requests()})
        );
        assert!(result.is_err());
    }
}

#[test]
fn a_prior_posting_window_does_not_override_current_call_tokens() {
    let (_home, listener, gateway) = account_with_local_billing(1);
    let mut prior = trend(Some(20));
    prior["startTime"] = json!("2028-02-29T00:00:00Z");
    prior["endTime"] = json!("2028-03-01T00:00:00Z");
    prior["list"][0]["bucket"] = json!("2028-02-29");
    let mut older = row(43, 14);
    older["created_at"] = json!("2028-02-29T23:59:59.999Z");
    let mut current = row(42, 6);
    current["created_at"] = json!("2028-03-01T00:00:00Z");
    let (summary, details) = read(
        &gateway,
        listener,
        &[],
        json!({"balance":120}),
        prior,
        vec![json!({"total":2,"list":[older,current]})],
        vec![],
    )
    .unwrap();
    let actual = json!(summary);
    eprintln!(
        "usage-window {}",
        json!({"usage":actual,"calls":details.unassigned.calls,"personal":details.unassigned.personal,"modelRequests":gateway.requests()})
    );
    assert_eq!(actual["balance"]["value"], "120");
    assert_eq!(actual["spent"], json!({"state":"unknown","value":null}));
    assert_eq!(
        actual["inputTokens"],
        json!({"state":"complete","value":"2"})
    );
    assert_eq!(details.unassigned.calls, 1);
    assert_eq!(details.unassigned.personal.as_deref(), Some("6"));
}
