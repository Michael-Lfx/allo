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
