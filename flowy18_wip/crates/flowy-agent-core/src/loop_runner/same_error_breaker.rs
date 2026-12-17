//! Canonical tool-argument hashing and same-error zero-new-evidence fast breaker.
//!
//! Preserves immediate 2x non-transient / 3x read-only transient circuit breaking
//! (`SAME_ERROR_CIRCUIT_BREAKER`) alongside the scaled [`super::cycle_guard::CycleGuard`].

use std::collections::{BTreeMap, HashMap, HashSet};

use rpi_agent::AgentMessage;
use rpi_ai::types::{Content, ToolResultMessage};
use sha2::{Digest, Sha256};

use super::cycle_guard::{
    ToolOutcomeClass, classify_tool_result, tool_result_plain_text,
};
use crate::retry_policy::is_transient_tool_error;

/// Shared lowercase hex SHA-256 helper for `loop_runner` submodules.
pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Shared recursive JSON canonicalizer (sorted object keys + integer-valued float normalization).
pub(super) fn canonicalize_json(
    val: &serde_json::Value,
    strip_shell_desc: bool,
) -> serde_json::Value {
    match val {
        serde_json::Value::Object(map) => {
            let mut sorted = BTreeMap::new();
            for (k, v) in map {
                if strip_shell_desc && k == "description" {
                    continue;
                }
                sorted.insert(k.clone(), canonicalize_json(v, false));
            }
            let mut out = serde_json::Map::new();
            for (k, v) in sorted {
                out.insert(k, v);
            }
            serde_json::Value::Object(out)
        }
        serde_json::Value::Array(items) => serde_json::Value::Array(
            items
                .iter()
                .map(|item| canonicalize_json(item, false))
                .collect(),
        ),
        serde_json::Value::Number(n) => {
            if n.is_f64()
                && let Some(f) = n.as_f64()
                && f.is_finite()
                && f.fract() == 0.0
                && let Ok(whole) = format!("{f:.0}").parse::<i64>()
            {
                return serde_json::Value::Number(serde_json::Number::from(
                    whole,
                ));
            }
            serde_json::Value::Number(n.clone())
        }
        other => other.clone(),
    }
}

/// Deterministic canonical JSON representation of `(tool_name, args)`.
///
/// Recursively sorts object keys and strips cosmetic shell metadata
/// (`description`) so SHA-256 `args_hash` values are stable across retries.
#[must_use]
pub fn canonical_tool_args_json(
    tool_name: &str,
    args: &serde_json::Value,
) -> String {
    let strip_shell_desc = matches!(tool_name, "bash" | "powershell");
    let payload = serde_json::json!({
        "args": canonicalize_json(args, strip_shell_desc),
        "tool": tool_name,
    });
    serde_json::to_string(&payload).unwrap_or_default()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SameErrorTrip {
    pub(super) tool_name: String,
    pub(super) target_sig: String,
    pub(super) error_sig: String,
    pub(super) streak: usize,
    pub(super) transient: bool,
}

/// Target text that is safe to put in the circuit-breaker log.
///
/// Search terms and fetched URLs are user content, so for the web tools we
/// never log them.
pub(super) fn breaker_log_target(trip: &SameErrorTrip) -> &str {
    if matches!(trip.tool_name.as_str(), "web_search" | "web_fetch") {
        return "";
    }
    &trip.target_sig
}

fn is_readonly_idempotent_tool(tool_name: &str) -> bool {
    matches!(
        tool_name,
        "read_file"
            | "glob"
            | "grep"
            | "ls"
            | "list_dir"
            | "find_files"
            | "verify_deck"
            | "verify_artifact"
            | "web_fetch"
    )
}

pub(super) fn normalize_signature(raw: &str, max_chars: usize) -> String {
    let collapsed: String = raw
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase();
    collapsed.chars().take(max_chars).collect()
}

fn tool_error_signature(result: &ToolResultMessage) -> (String, String) {
    let raw = tool_result_plain_text(result);
    // The web_fetch envelope includes requested_url. Breaker signatures and
    // diagnostics must use only fixed status/reason fields, never that URL.
    if result.tool_name == "web_fetch"
        && let Some(safe_error) = safe_web_fetch_error(&raw)
    {
        return (normalize_signature(&safe_error, 160), safe_error);
    }
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) {
        let code = val
            .get("code")
            .and_then(serde_json::Value::as_str)
            .unwrap_or("");
        let err = val
            .get("error")
            .and_then(serde_json::Value::as_str)
            .or_else(|| val.get("message").and_then(serde_json::Value::as_str))
            .unwrap_or("");
        if !code.is_empty() || !err.is_empty() {
            return (normalize_signature(&format!("{code}:{err}"), 160), raw);
        }
    }
    (normalize_signature(&raw, 160), raw)
}

fn safe_web_fetch_error(raw: &str) -> Option<String> {
    let value = serde_json::from_str::<serde_json::Value>(raw).ok()?;
    let status = value.get("status")?.as_str()?;
    let status = match status {
        "needs_render"
        | "robots_disallowed"
        | "disabled"
        | "blocked"
        | "unsupported_content_type"
        | "unsupported_encoding"
        | "too_large"
        | "http_error"
        | "timeout"
        | "transport_error" => status,
        _ => return None,
    };
    let reason = value
        .get("reason")
        .and_then(serde_json::Value::as_str)
        .map_or("-", |reason| match reason {
            "private_address" => "private_address",
            "robots" => "robots",
            "unsupported_scheme" => "unsupported_scheme",
            "blocked" => "blocked",
            _ => "other",
        });
    let http_status = value
        .get("http_status")
        .and_then(serde_json::Value::as_u64)
        .filter(|status| (100..=599).contains(status))
        .map_or_else(|| "-".to_owned(), |status| status.to_string());
    Some(format!(
        "web_fetch status={status} reason={reason} http_status={http_status}"
    ))
}

/// Detect repeating `(tool_name, canonical_args_json, error_sig)` failures
/// across turns with zero intervening successful tool evidence.
pub(super) fn should_trip_same_error_breaker_with_readonly(
    new_messages: &[AgentMessage],
    read_only_tools: &HashSet<String>,
) -> Option<SameErrorTrip> {
    let mut call_targets: HashMap<&str, (String, usize)> = HashMap::new();
    let mut assistant_turn: usize = 0;
    let mut last_key: Option<(String, String, String)> = None;
    let mut last_turn: Option<usize> = None;
    let mut streak: usize = 0;
    let mut trailing_trip: Option<SameErrorTrip> = None;

    for message in new_messages {
        match message {
            AgentMessage::Assistant(assistant) => {
                assistant_turn = assistant_turn.saturating_add(1);
                for block in &assistant.content {
                    if let Content::ToolCall(call) = block {
                        call_targets.insert(
                            call.id.as_str(),
                            (
                                canonical_tool_args_json(
                                    &call.name,
                                    &call.arguments,
                                ),
                                assistant_turn,
                            ),
                        );
                    }
                }
            }
            AgentMessage::ToolResult(result) => {
                let raw_result = tool_result_plain_text(result);
                let (error_sig, raw_error) = tool_error_signature(result);
                match classify_tool_result(
                    &result.tool_name,
                    result.is_error,
                    &raw_result,
                ) {
                    ToolOutcomeClass::Success => {
                        last_key = None;
                        last_turn = None;
                        streak = 0;
                        trailing_trip = None;
                        continue;
                    }
                    ToolOutcomeClass::Neutral => continue,
                    ToolOutcomeClass::Error => {}
                }
                let tool_name = normalize_signature(&result.tool_name, 80);
                let (target_sig, turn_idx) = call_targets
                    .get(result.tool_call_id.as_str())
                    .cloned()
                    .unwrap_or_else(|| (String::new(), assistant_turn));
                let key =
                    (tool_name.clone(), target_sig.clone(), error_sig.clone());
                if last_key.as_ref() == Some(&key) {
                    if last_turn != Some(turn_idx) {
                        streak += 1;
                        last_turn = Some(turn_idx);
                    }
                } else {
                    last_key = Some(key);
                    last_turn = Some(turn_idx);
                    streak = 1;
                    trailing_trip = None;
                }
                let is_readonly = read_only_tools.contains(&tool_name)
                    || is_readonly_idempotent_tool(&tool_name);
                let transient = is_readonly
                    && tool_name != "web_fetch"
                    && is_transient_tool_error(&raw_error);
                let limit = if transient { 3 } else { 2 };
                if streak >= limit {
                    trailing_trip = Some(SameErrorTrip {
                        tool_name,
                        target_sig,
                        error_sig,
                        streak,
                        transient,
                    });
                }
            }
            _ => {}
        }
    }
    trailing_trip
}

#[cfg(test)]
mod tests {
    use super::safe_web_fetch_error;

    #[test]
    fn web_fetch_breaker_signature_never_contains_requested_url() {
        let raw = r#"{"status":"blocked","reason":"private_address","requested_url":"https://secret.example/path"}"#;
        let safe = safe_web_fetch_error(raw).expect("known failure envelope");
        assert!(safe.contains("status=blocked"));
        assert!(safe.contains("reason=private_address"));
        assert!(!safe.contains("secret.example"));
    }
}
