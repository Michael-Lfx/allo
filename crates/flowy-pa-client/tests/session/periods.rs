use super::*;

fn anchor() -> Value {
    json!({"code":200,"data":{
        "dim":"day","startTime":"2028-02-24T00:00:00+08:00",
        "endTime":"2028-03-01T23:59:59.999+08:00","total":999
    }})
}

const BALANCE: &str = "GET /credits/balance ";
const CALENDAR: &str = "GET /credits/consumptionStats?dim=day ";
const MONTH: &str =
    "GET /credits/consumptionStats?dim=day&startTime=2028-03-01 ";
const FORTNIGHT: &str =
    "GET /credits/consumptionStats?dim=day&startTime=2028-02-17 ";
const CALLS: &str = "GET /model/calls?page=1&pageSize=200 ";

async fn signed(root: &Path) -> (Account, PaIpc, Value) {
    let account = Account::local();
    let pa = account.open(root);
    let epoch = login(&pa, &account, &session(&pa).await["epoch"], 7).await;
    (account, pa, epoch)
}

#[tokio::test]
async fn usage_keeps_call_time_and_posting_totals_on_the_service_calendar() {
    let root = tempfile::tempdir().unwrap();
    let (account, pa, epoch) = signed(root.path()).await;
    for (period, url, start, tokens, state) in [
        ("month", MONTH, "2028-03-01", "5", "complete"),
        ("days14", FORTNIGHT, "2028-02-17", "12", "complete"),
        ("all", FORTNIGHT, "2028-02-17", "12", "partial"),
    ] {
        let as_of = "2028-03-01T12:03:15.123+08:00";
        let service = account.reply(vec![
            (BALANCE, json!({"code":200,"data":{"balance":0}})),
            (CALENDAR, anchor()),
            (url, json!({"code":200,"data":{"dim":"day","total":20,
                "startTime":format!("{start}T00:00:00+08:00"),"endTime":as_of}})),
            (CALLS, json!({"code":200,"data":{"total":6,"list":[
                {"chat_id":6,"created_at":"2028-03-01T12:03:15.124+08:00","prompt_tokens":88},
                {"chat_id":5,"created_at":as_of,"prompt_tokens":2},
                {"chat_id":4,"created_at":"2028-02-29T16:00:00Z","prompt_tokens":3},
                {"chat_id":3,"created_at":"2028-02-29T23:59:59.999+08:00","prompt_tokens":1},
                {"chat_id":2,"created_at":"2028-02-17T00:00:00+08:00","prompt_tokens":6},
                {"chat_id":1,"created_at":"2028-02-16T23:59:59.999+08:00","prompt_tokens":100}
            ]}})),
        ]);
        let reply = pa
            .pa_usage_get(request(&epoch, json!({"period":period})))
            .await
            .unwrap();
        println!("\nusage_period={reply}");
        let data = success(reply);
        assert_eq!(data["period"], period);
        assert_eq!(data["scope"], "personal");
        assert_eq!(data["asOf"], as_of);
        assert_eq!(data["timeZone"], "+08:00");
        assert_eq!(data["balance"], json!({"state":"complete","value":"0"}));
        assert_eq!(data["spent"], json!({"state":state,"value":"20"}));
        assert_eq!(data["inputTokens"], json!({"state":state,"value":tokens}));
        assert_eq!(
            data["cachedTokens"],
            json!({"state":"unknown","value":null})
        );
        assert_eq!(
            data["outputTokens"],
            json!({"state":"unknown","value":null})
        );
        service.await.unwrap();
    }
}

#[tokio::test]
async fn usage_rejects_untrusted_ranges_and_does_not_backfill_a_missing_day() {
    let root = tempfile::tempdir().unwrap();
    let (account, pa, epoch) = signed(root.path()).await;
    for body in [
        json!({"period":"month","accountId":7}),
        json!({"period":"days14","timeZone":"UTC"}),
    ] {
        rejected(
            &pa.pa_usage_get(request(&epoch, body)).await.unwrap(),
            "INVALID_INPUT",
        );
    }
    let mut short = anchor();
    short["data"]["startTime"] = json!("2028-02-25T00:00:00+08:00");
    let service = account.reply(vec![
        (BALANCE,json!({"code":200,"data":{"balance":8}})),
        (CALENDAR,short),
        (BALANCE,json!({"code":200,"data":{"balance":8}})),
        (CALENDAR,anchor()),
        (MONTH,json!({"code":200,"data":{"dim":"day","total":100,
            "startTime":"2028-03-01T00:00:00+08:00","endTime":"2028-03-02T00:00:00+08:00"}})),
    ]);
    for _ in 0..2 {
        let data = success(
            pa.pa_usage_get(request(&epoch, json!({"period":"month"})))
                .await
                .unwrap(),
        );
        assert_eq!(data["balance"]["value"], "8");
        for metric in ["spent", "inputTokens", "cachedTokens", "outputTokens"] {
            assert_eq!(data[metric], json!({"state":"unknown","value":null}));
        }
        assert!(data["asOf"].is_null() && data["timeZone"].is_null());
    }
    service.await.unwrap();
}

#[tokio::test]
async fn usage_uses_both_service_offsets_across_a_clock_change() {
    let root = tempfile::tempdir().unwrap();
    let (account, pa, epoch) = signed(root.path()).await;
    let service = account.reply(vec![
        (BALANCE,json!({"code":503})),
        (CALENDAR,json!({"code":200,"data":{"dim":"day","startTime":"2028-03-10T00:00:00-05:00",
            "endTime":"2028-03-16T23:59:59.999-04:00"}})),
        (MONTH,json!({"code":200,"data":{"dim":"day",
            "startTime":"2028-03-01T00:00:00-05:00","endTime":"2028-03-16T01:00:00-04:00"}})),
        (CALLS,json!({"code":200,"data":{"total":2,"list":[
            {"chat_id":2,"created_at":"2028-03-01T05:00:00Z","prompt_tokens":4},
            {"chat_id":1,"created_at":"2028-03-01T04:59:59.999Z","prompt_tokens":9}
        ]}})),
    ]);
    let data = success(
        pa.pa_usage_get(request(&epoch, json!({"period":"month"})))
            .await
            .unwrap(),
    );
    assert_eq!(data["balance"]["state"], "unknown");
    assert_eq!(data["spent"]["state"], "unknown");
    assert_eq!(data["inputTokens"], json!({"state":"complete","value":"4"}));
    assert_eq!(data["timeZone"], "-04:00");
    service.await.unwrap();
}

#[tokio::test]
async fn personal_usage_keeps_cache_inside_input_across_the_public_command() {
    let root = tempfile::tempdir().unwrap();
    let (account, pa, epoch) = signed(root.path()).await;
    let at = "2028-03-01T12:00:00+08:00";
    for (case, prompt, observed, expected) in [
        ("weighted", 300_i64, Some(60), Some(140)),
        ("missing", 300, None, None),
        ("zero", 300, Some(0), Some(80)),
        ("no-input", 0, Some(0), Some(0)),
        ("negative-input", -1, Some(0), None),
        ("negative", 300, Some(-1), None),
        ("oversized", 300, Some(301), None),
        ("large", 9_007_199_254_740_893, Some(0), Some(80)),
    ] {
        let (first, cache) = if prompt == 0 { (0, 0) } else { (100, 80) };
        let mut second = json!({
            "chatId":2, "createdAt":at, "promptTokens":prompt,
            "completionTokens":30, "creditConsumed":14
        });
        if let Some(cached) = observed {
            second["cacheTokens"] = json!(cached);
        }
        let service = account.reply(vec![
            (BALANCE, json!({"code":200,"data":{"balance":120}})),
            (CALENDAR, anchor()),
            (MONTH, json!({"code":200,"data":{"dim":"day","total":20,
                "startTime":"2028-03-01T00:00:00+08:00","endTime":at}})),
            (CALLS, json!({"code":200,"data":{"total":2,"list":[second,{
                "chat_id":1,"created_at":at,"prompt_tokens":first,
                "completion_tokens":20,"cache_tokens":cache,"credit_consumed":10
            }]}})),
        ]);
        let query = request(&epoch, json!({"period":"month"}));
        let reply = pa.pa_usage_get(query.clone()).await.unwrap();
        service.await.unwrap();
        assert_eq!(reply["requestId"], query["requestId"]);
        assert_eq!(reply["epoch"], epoch);
        let view = success(reply.clone());
        let complete =
            |n: i64| json!({"state":"complete","value":n.to_string()});
        assert_eq!(view["balance"], complete(120));
        assert_eq!(view["spent"], complete(20));
        let unknown = json!({"state":"unknown","value":null});
        let input = if prompt < 0 {
            unknown.clone()
        } else {
            complete(first + prompt)
        };
        assert_eq!(view["inputTokens"], input, "{case}");
        assert_eq!(view["outputTokens"], complete(50));
        let cache = expected.map(complete).unwrap_or(unknown);
        assert_eq!(view["cachedTokens"], cache, "{case}");
        println!(
            "\nu4_case={}",
            json!({"case":case,"request":query,"response":reply})
        );
    }
}
