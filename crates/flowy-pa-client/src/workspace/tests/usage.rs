use super::*;

fn daily() -> Vec<Value> {
    vec![
        json!({"balance":120}),
        json!({"dim":"day","total":20,
            "startTime":"2028-02-24T00:00:00+08:00",
            "endTime":"2028-03-01T23:59:59.999+08:00"}),
        json!({"dim":"day","total":20,
            "startTime":"2028-02-17T00:00:00+08:00",
            "endTime":"2028-03-01T15:22:01+08:00",
            "list":[{"bucket":"2028-03-01","consumed":20}]}),
        json!({"total":3,"list":[
            {"chat_id":3,"created_at":"2028-03-01T00:00:00+08:00","prompt_tokens":5,"completion_tokens":1},
            {"chat_id":2,"created_at":"2028-02-29T15:59:59.999Z","prompt_tokens":2,"completion_tokens":1},
            {"chat_id":1,"created_at":"2028-02-16T23:59:59.999+08:00","prompt_tokens":10,"completion_tokens":1}
        ]}),
    ]
}

async fn query(
    pa: &PaIpc,
    account: &TcpListener,
    epoch: &Value,
    body: Value,
    replies: Vec<Value>,
) -> Value {
    send_query(pa, account, request(epoch, body), replies).await
}

async fn send_query(
    pa: &PaIpc,
    account: &TcpListener,
    envelope: Value,
    replies: Vec<Value>,
) -> Value {
    account.set_nonblocking(true).unwrap();
    let mut data = replies.into_iter();
    let invoke = pa.pa_usage_get(envelope);
    tokio::pin!(invoke);
    let end = tokio::time::Instant::now() + Duration::from_secs(8);
    loop {
        tokio::select! {
            result=&mut invoke=>return result.unwrap(),
            _=tokio::time::sleep_until(end)=>panic!("usage query timeout"),
            _=tokio::time::sleep(Duration::from_millis(5))=>{
                let socket=match account.accept(){
                    Ok((socket,_))=>socket,
                    Err(e) if e.kind()==std::io::ErrorKind::WouldBlock =>continue,
                    Err(e)=>panic!("{e}"),
                };
                let next=data.next().expect("unrequested operation");
                tokio::task::spawn_blocking(move||{
                    socket.set_nonblocking(false).unwrap();
                    flowy_http::test_support::drain_request(&socket).unwrap();
                    reply_account(socket, json!({"code":200,"data":next}));
                }).await.unwrap();
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_billing_calendar_separates_debits_from_calls_and_keeps_gaps() {
    let root = tempfile::tempdir().unwrap();
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) = catalog::signed_in(root.path(), &account, false).await;
    let body = json!({"period":"days14","detail":"trend"});
    let reply = query(&pa, &account, &epoch, body.clone(), daily()).await;
    let mut report = data(reply.clone());
    let days = report["trend"]["days"].as_array().unwrap();
    assert_eq!(report["trend"]["from"], "2028-02-17");
    assert_eq!(report["asOf"], "2028-03-01T15:22:01+08:00");
    assert_eq!(report["timeZone"], "+08:00");
    assert_eq!(days.len(), 14);
    assert_eq!(
        days[0],
        json!({"day":"2028-02-17","spent":{"state":"unknown","value":null},"totalTokens":{"state":"complete","value":"0"}})
    );
    assert_eq!(
        days[12],
        json!({"day":"2028-02-29","spent":{"state":"unknown","value":null},"totalTokens":{"state":"complete","value":"3"}})
    );
    assert_eq!(
        days[13],
        json!({"day":"2028-03-01","spent":{"state":"complete","value":"20"},"totalTokens":{"state":"complete","value":"6"}})
    );
    assert_eq!(report["balance"]["value"], "120");
    assert_eq!(report["inputTokens"]["value"], "7");
    assert_eq!(report["outputTokens"]["value"], "2");
    assert_eq!(report["cachedTokens"]["state"], "unknown");
    report.as_object_mut().unwrap().remove("trend");
    let summary =
        query(&pa, &account, &epoch, json!({"period":"days14"}), daily()).await;
    assert_eq!(report, data(summary));
    assert!(
        pa.gate
            .running(epoch.as_str().unwrap())
            .is_ok_and(|running| running.is_none())
    );
    check_contract("UC05A", &body, &reply);
    emit_scenario("UC05A", "pa_usage_get", &reply);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn task_usage_does_not_guess_a_local_title_or_open_an_empty_workspace() {
    let root = tempfile::tempdir().unwrap();
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) = catalog::signed_in(root.path(), &account, false).await;
    let body = json!({"period":"days14","detail":"tasks"});
    for key in ["taskId", "owner", "turnId", "briefMessageId", "inputId"] {
        for outside in [true, false] {
            let mut envelope = request(&epoch, body.clone());
            if outside {
                envelope[key] = json!("untrusted");
            } else {
                envelope["body"][key] = json!("untrusted");
            }
            let reply = send_query(&pa, &account, envelope, vec![]).await;
            assert_eq!(reply["error"]["code"], "INVALID_INPUT");
        }
    }
    let mut replies = daily();
    replies[3]["list"][0]["credit_consumed"] = json!(6);
    replies[3]["list"][1]["credit_consumed"] = json!(14);
    let reply = query(&pa, &account, &epoch, body.clone(), replies).await;
    let view = data(reply.clone());
    assert_eq!(
        view["taskUsage"],
        json!({"items":[],"unassigned":{
            "calls":{"state":"partial","value":"2"},
            "spent":{"state":"partial","value":"20"}
        }})
    );
    assert!(view.get("trend").is_none());
    assert!(
        pa.gate
            .running(epoch.as_str().unwrap())
            .is_ok_and(|v| v.is_none())
    );
    assert!(
        account
            .accept()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::WouldBlock)
    );
    check_contract("UC08A", &body, &reply);
    emit_scenario("UC08A", "pa_usage_get", &reply);
}

#[tokio::test]
async fn no_account_reads_for_an_out_of_scope_field_on_the_trend_envelope() {
    let root = tempfile::tempdir().unwrap();
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) = catalog::signed_in(root.path(), &account, false).await;
    for key in ["owner", "turnId", "inputId", "period"] {
        let mut forged =
            request(&epoch, json!({"period":"days14","detail":"trend"}));
        forged[key] = json!("other");
        let reply = send_query(&pa, &account, forged, vec![]).await;
        assert_eq!(reply["error"]["code"], "INVALID_INPUT");
        assert_eq!(reply["error"]["scope"], "usage");
        assert!(reply.get("data").is_none());
    }
    assert!(
        account
            .accept()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::WouldBlock)
    );
}

#[tokio::test]
async fn the_default_calendar_and_the_selected_window_must_agree_on_shared_midnights()
 {
    let root = tempfile::tempdir().unwrap();
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) = catalog::signed_in(root.path(), &account, false).await;
    for (period, start) in [("month", "2028-03-01"), ("days14", "2028-02-23")] {
        let mut pages = daily();
        pages[1] = json!({"dim":"day","total":20,"startTime":"2028-03-01T00:00:00+09:00","endTime":"2028-03-07T23:59:59.999+08:00"});
        pages[2] = json!({"dim":"day","total":20,"startTime":format!("{start}T00:00:00+08:00"),"endTime":"2028-03-07T15:22:01+08:00","list":[{"bucket":"2028-03-01","consumed":20}]});
        pages[3] = json!({"total":1,"list":[{"chat_id":1,"created_at":"2028-02-29T15:30:00Z","prompt_tokens":10,"completion_tokens":1}]});
        let view = data(
            query(
                &pa,
                &account,
                &epoch,
                json!({"period":period,"detail":"trend"}),
                pages,
            )
            .await,
        );
        assert_eq!(view["balance"]["value"], "120");
        assert_eq!(view["trend"], json!({"from":null,"days":[]}), "{period}");
        if period == "month" {
            assert_eq!(view["inputTokens"]["state"], "unknown");
            assert_eq!(view["spent"]["state"], "unknown");
        }
    }
}

fn check_contract(case: &str, body: &Value, reply: &Value) {
    let samples: Value = serde_json::from_str(include_str!(
        "../../../../../docs/contract-v1.examples.json"
    ))
    .unwrap();
    let expected = ["usageTrendCases", "usageTaskCases"]
        .iter()
        .flat_map(|key| samples[*key].as_array().unwrap())
        .find(|sample| sample["caseId"] == case)
        .unwrap();
    assert_eq!(expected["command"], "pa_usage_get");
    assert_eq!(&expected["request"]["body"], body);
    let mut envelope = expected["response"].clone();
    envelope["requestId"] = reply["requestId"].clone();
    envelope["epoch"] = reply["epoch"].clone();
    assert_eq!(&envelope, reply);
}

#[tokio::test]
async fn an_unverified_calendar_does_not_turn_an_empty_series_into_zero_days() {
    let root = tempfile::tempdir().unwrap();
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) = catalog::signed_in(root.path(), &account, false).await;
    let body = json!({"period":"all","detail":"trend"});
    let reply = query(
        &pa,
        &account,
        &epoch,
        body.clone(),
        vec![json!({"balance":0}), json!({"dim":"day","total":0})],
    )
    .await;
    check_contract("UC05B", &body, &reply);
    emit_scenario("UC05B", "pa_usage_get", &reply);
    let mut conflicting = daily();
    conflicting[2]["startTime"] = json!("2028-02-17T00:00:00+09:00");
    conflicting[2]["endTime"] = json!("2028-03-01T15:22:01+09:00");
    let view = data(query(&pa, &account, &epoch, body, conflicting).await);
    assert_eq!(view["balance"]["value"], "120");
    assert_eq!(
        view["trend"],
        json!({"from":null,"days":[]}),
        "service calendar disagreed with its own range"
    );
    assert_eq!(view["spent"]["state"], "unknown");
}

#[tokio::test]
async fn month_and_limited_history_never_move_the_current_balance() {
    let root = tempfile::tempdir().unwrap();
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) = catalog::signed_in(root.path(), &account, false).await;
    for period in ["month", "all"] {
        let mut replies = daily();
        let limited = period == "all";
        if !limited {
            replies[2]["startTime"] = json!("2028-03-01T00:00:00+08:00");
        }
        let view = data(
            query(
                &pa,
                &account,
                &epoch,
                json!({"period":period,"detail":"trend"}),
                replies,
            )
            .await,
        );
        let days = view["trend"]["days"].as_array().unwrap();
        let state = if limited { "partial" } else { "complete" };
        assert_eq!(view["balance"], json!({"state":"complete","value":"120"}));
        assert_eq!(view["spent"], json!({"state":state,"value":"20"}));
        assert_eq!(days.len(), if limited { 14 } else { 1 });
        let today = days.last().unwrap();
        assert_eq!(today["day"], "2028-03-01");
        assert_eq!(today["totalTokens"], json!({"state":state,"value":"6"}));
        assert_eq!(today["spent"], json!({"state":state,"value":"20"}));
        if limited {
            assert_eq!(
                days[0]["totalTokens"],
                json!({"state":"unknown","value":null})
            );
        }
    }
}

#[tokio::test]
async fn a_second_call_page_can_complete_the_day_but_cannot_change_the_debit() {
    let root = tempfile::tempdir().unwrap();
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) = catalog::signed_in(root.path(), &account, false).await;
    for (id, total, prior, final_day) in [
        (1, 201, "200", Some("1")),
        (2, 201, "199", None),
        (1, 202, "200", Some("1")),
    ] {
        let mut replies = daily();
        let row = |id: i64, time: &str| json!({"chat_id":id,"created_at":time,"prompt_tokens":1,"completion_tokens":0,"cache_tokens":1});
        let page = (2..=201)
            .rev()
            .map(|id| row(id, "2028-02-29T22:06:00+08:00"))
            .collect::<Vec<_>>();
        replies[3] = json!({"total":201,"list":page});
        replies.push(
            json!({"total":total,"list":[row(id,"2028-03-01T00:00:00+08:00")]}),
        );
        let view = data(
            query(
                &pa,
                &account,
                &epoch,
                json!({"period":"days14","detail":"trend"}),
                replies,
            )
            .await,
        );
        let days = &view["trend"]["days"];
        let status = if id == 1 && total == 201 {
            "complete"
        } else {
            "partial"
        };
        assert_eq!(
            days[12]["totalTokens"],
            json!({"state":status,"value":prior})
        );
        assert_eq!(
            days[13]["totalTokens"],
            json!({"state":if final_day.is_some(){status}else{"unknown"},"value":final_day})
        );
        assert_eq!(days[13]["spent"], json!({"state":"complete","value":"20"}));
    }
}

#[tokio::test]
async fn a_late_usage_page_cannot_follow_a_new_login_into_the_same_window() {
    for detail in ["trend", "tasks"] {
        reject_late_page(detail).await;
    }
}

async fn reject_late_page(detail: &str) {
    let root = tempfile::tempdir().unwrap();
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) = catalog::signed_in(root.path(), &account, false).await;
    let old = request(&epoch, json!({"period":"days14","detail":detail}));
    let pending = {
        let pa = pa.clone();
        tokio::spawn(async move { pa.pa_usage_get(old).await.unwrap() })
    };
    let mut parts = daily();
    let final_page = parts.pop().unwrap();
    for part in parts {
        reply_account(
            account_request(&account).await.unwrap(),
            json!({"code":200,"data":part}),
        );
    }
    let held = account_request(&account).await.unwrap();
    pa.window_closed();
    let next = confirm(&pa, &account).await;
    assert_ne!(epoch, next);
    reply_account(held, json!({"code":200,"data":final_page}));
    let stale = pending.await.unwrap();
    assert_eq!(stale["error"]["code"], "STALE_EPOCH");
    assert!(stale.get("data").is_none());
    assert!(
        pa.gate
            .running(next.as_str().unwrap())
            .is_ok_and(|active| active.is_none())
    );
}

#[tokio::test]
async fn a_partial_debit_breakdown_cannot_create_a_zero_or_consume_the_balance()
{
    let root = tempfile::tempdir().unwrap();
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) = catalog::signed_in(root.path(), &account, false).await;
    let entry = |n: i64| json!({"bucket":"2028-03-01","consumed":n});
    for list in [
        json!([entry(0), entry(20)]),
        json!([entry(21)]),
        json!([entry(-1)]),
        json!([]),
    ] {
        let mut replies = daily();
        replies[2]["list"] = list;
        replies[3]["list"][0]["prompt_tokens"] = json!(9007199254740992_i64);
        let view = data(
            query(
                &pa,
                &account,
                &epoch,
                json!({"period":"days14","detail":"trend"}),
                replies,
            )
            .await,
        );
        assert_eq!(view["spent"]["value"], "20");
        assert_eq!(
            view["trend"]["days"][13]["spent"],
            json!({"state":"unknown","value":null})
        );
        assert_eq!(
            view["trend"]["days"][13]["totalTokens"]["value"],
            "9007199254740993"
        );
    }
}

#[tokio::test]
async fn usage_trend_accepts_only_the_exact_selector_without_user_supplied_scope()
 {
    let root = tempfile::tempdir().unwrap();
    let account = TcpListener::bind("127.0.0.1:0").unwrap();
    let (pa, epoch) = catalog::signed_in(root.path(), &account, false).await;
    for body in [
        json!({"period":"days14","detail":"trend","briefMessageId":key()}),
        json!({"period":"days14","detail":"trend","owner":"other"}),
        json!({"period":"month","detail":"trend","start":"2028-01-01"}),
        json!({"period":"month","detail":null}),
        json!({"period":"month","detail":true}),
        json!({"period":"month","detail":"anything"}),
        json!({"detail":"trend"}),
    ] {
        let reply = query(&pa, &account, &epoch, body, vec![]).await;
        assert_eq!(reply["error"]["code"], "INVALID_INPUT", "{reply}");
        assert_eq!(reply["error"]["scope"], "usage");
    }
    assert!(
        account
            .accept()
            .is_err_and(|e| e.kind() == std::io::ErrorKind::WouldBlock)
    );
}
