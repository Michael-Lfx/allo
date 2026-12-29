use serde_json::{Value, json};

#[test]
fn rejection_is_never_a_success_payload() {
    let fixtures: Value = serde_json::from_str(include_str!(
        "../../../docs/contract-v1.examples.json"
    ))
    .unwrap();
    let cases = fixtures["cases"].as_array().unwrap();
    for (id, code, scope, intake, action) in [
        ("E1", "STALE_EPOCH", "session", "notApplicable", "refresh"),
        ("B3", "INPUT_CONFLICT", "input", "accepted", "lookup"),
        ("B5", "STALE_REVISION", "task", "notAccepted", "refresh"),
        ("B6", "UNCONFIRMED", "input", "unknown", "lookup"),
        ("D5", "NOT_FOUND", "asset", "notApplicable", "refresh"),
        ("L4", "INVALID_INPUT", "session", "notApplicable", "edit"),
        ("H2", "STALE_WAIT", "task", "notAccepted", "refresh"),
    ] {
        let mut matching = cases.iter().filter(|case| case["caseId"] == id);
        let case = matching.next().unwrap_or_else(|| panic!("missing {id}"));
        assert!(matching.next().is_none(), "duplicate {id}");
        let request = &case["request"];
        let reply = &case["response"];
        assert_eq!(reply["v"], 1, "{id}");
        assert_eq!(reply["requestId"], request["requestId"], "{id}");
        assert_eq!(reply["epoch"], request["epoch"], "{id}");
        assert_eq!(reply["ok"], false, "{id}");
        assert!(reply.get("data").is_none(), "{id}");
        let error = &reply["error"];
        assert_eq!(error["code"], code, "{id}");
        let key = format!("pa.error.{}", code.to_ascii_lowercase());
        assert_eq!(error["messageKey"], key, "{id}");
        assert_eq!(error["scope"], scope, "{id}");
        assert_eq!(error["intake"], intake, "{id}");
        assert_eq!(error["action"], action, "{id}");
        assert_eq!(
            error.get("inputId"),
            Some(&request["body"]["inputId"]),
            "{id}"
        );
        let (task, revision) = match id {
            "B5" | "B6" => (json!("task-b"), json!("2")),
            "H2" => (json!("task-b"), json!("1")),
            _ => (Value::Null, Value::Null),
        };
        assert_eq!(error.get("taskId"), Some(&task), "{id}");
        assert_eq!(error.get("revision"), Some(&revision), "{id}");
    }
}
