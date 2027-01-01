//! Discovery and schemas for task actions and per-input application actions.
pub(super) mod application;
pub(super) mod work;
use regex::RegexBuilder;
use serde_json::{Value, json};

use super::{
    Outcome,
    concierge::{param, schema},
};

pub const SHOW: &str = "core:show_file";
const DESCRIPTION: &str = "Stage a private copy of an existing task file for Concierge review. This never publishes to the user.";
const PATH: &str =
    "Exact filename returned by write or edit in this task's working folder.";

pub fn tools(action: Option<&str>) -> [(&'static str, &'static str, Value); 4] {
    // The wire contract is independent of the set of currently granted
    // actions. Only the selected action validates its own object fields.
    let args = json!({"type":"object","description":"Object arguments to pass to the action.","additionalProperties":true});
    let mut specs = [
        (
            "list_actions",
            "List the actions available to this agent.",
            schema(&[]),
        ),
        (
            "read_action",
            "Read one available action with each argument's full description.",
            schema(&["action_name"]),
        ),
        (
            "search_actions",
            "Search available actions by name, description or argument. Use a case-insensitive regex, or /pattern/ims with explicit flags.",
            json!({
                "type":"object","properties":{"query":{"type":"string"},"limit":{"type":"integer","minimum":1,"maximum":25}},
                "required":["query"],"additionalProperties":false
            }),
        ),
        (
            "execute_action",
            "Execute one available action with object arguments in json_args. For core:show_file pass the exact path returned by write or edit to submit a private copy for review. Only the Concierge can publish it.",
            json!({
                "type":"object","properties":{"action_name":{"type":"string","enum":[SHOW]},"json_args":args},
                "required":["action_name","json_args"],"additionalProperties":false
            }),
        ),
    ];
    if let Some(name) = action {
        specs[3].1 = "Stage a private copy for review with core:show_file, or propose the named protected action. Only the user can approve it. Supply exact target, content and fee.";
        specs[3].2["properties"]["action_name"]["enum"] = json!([SHOW, name]);
    }
    specs
}

fn matches_text(query: &str, text: &str) -> Outcome<bool> {
    let query = query.trim();
    let (pattern, flags) = query
        .strip_prefix('/')
        .and_then(|s| s.rsplit_once('/'))
        .unwrap_or((query, "i"));
    if !flags.chars().all(|c| "ims".contains(c)) {
        return Err("Supported explicit search flags: i, m, s".into());
    }
    let regex = RegexBuilder::new(pattern)
        .case_insensitive(flags.contains('i'))
        .multi_line(flags.contains('m'))
        .dot_matches_new_line(flags.contains('s'))
        .size_limit(256 * 1024)
        .build()
        .map_err(|_| "Invalid or unsupported search pattern".to_owned())?;
    Ok(regex.is_match(text))
}

pub fn discover_bound(
    name: &str,
    args: &Value,
    installed: Option<&str>,
) -> Outcome<Value> {
    if let Some(action) = installed {
        let summary = json!({"name":action,"requiresApproval":true,"sideEffects":"write","cancellable":false,
            "signature":"(target: string, content: string, fee: string)"});
        if name == "read_action" && param(args, "action_name")? == action {
            return Ok(summary);
        }
        if matches!(name, "list_actions" | "search_actions") {
            let mut found = discover(name, args)?;
            if (name == "list_actions"
                || matches_text(
                    param(args, "query")?,
                    &format!("{action} target content fee"),
                )?)
                && let Some(results) = found.as_array_mut()
                && results.len() < args["limit"].as_u64().unwrap_or(25) as usize
            {
                results.push(summary);
            }
            return Ok(found);
        }
    }
    discover(name, args)
}

fn matches(query: &str) -> Outcome<bool> {
    matches_text(
        query,
        &format!("{SHOW} {DESCRIPTION} write path string {PATH}"),
    )
}

fn discover(name: &str, args: &Value) -> Outcome<Value> {
    let summary = json!({
        "name":SHOW,"description":DESCRIPTION,"signature":"(path: string)",
        "sideEffects":"write","requiresApproval":false,"cancellable":false
    });
    match name {
        "list_actions" => Ok(json!([summary])),
        "search_actions" => {
            let query = args["query"].as_str().ok_or("missing query")?;
            if matches(query)? {
                Ok(json!([summary]))
            } else {
                Ok(json!([]))
            }
        }
        "read_action" if param(args, "action_name")? == SHOW => Ok(json!({
            "name":SHOW,"description":DESCRIPTION,"type":"system",
            "speed":"fast","complexity":"simple","reliability":"high",
            "sideEffects":"write","requiresApproval":false,"cancellable":false,
            "arguments":[{"name":"path","description":PATH,"type":"string","required":true}]
        })),
        _ => Err("Unknown action in this task".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_the_available_action_can_be_discovered() {
        let list = discover("list_actions", &json!({})).unwrap();
        assert_eq!(list.as_array().unwrap().len(), 1);
        assert_eq!(list[0]["name"], SHOW);
        for query in ["", "SHOW_FILE|other", "/filename/i", "^core:show_file"] {
            assert_eq!(
                discover("search_actions", &json!({"query":query})).unwrap(),
                list
            );
        }
        assert_eq!(
            discover("search_actions", &json!({"query":"/SHOW_FILE/"}))
                .unwrap(),
            json!([])
        );
        assert!(matches("[").is_err());
        assert!(
            discover("read_action", &json!({"action_name":"unavailable"}))
                .is_err()
        );
        let item =
            discover("read_action", &json!({"action_name":SHOW})).unwrap();
        assert_eq!(item["arguments"][0]["name"], "path");
        assert_eq!(item["sideEffects"], "write");
    }
}
