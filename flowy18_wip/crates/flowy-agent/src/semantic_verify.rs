//! L3 semantic review hint layer (`最终方案.md` §6.7).
//!
//! Runs independently of the L1/L2 hard gate:
//! - Literal-brief-only prompt rule ("只依据简报的字面要求。简报没要求的，缺了不算问题。").
//! - Structured output via a single typed tool call (`submit_semantic_verdict`,
//!   pinned with `tool_choice`), avoiding gateway incompatibilities with
//!   `response_format` while remaining 2.5x faster than free-text JSON on
//!   cloud thinking models.
//! - Strict JSON boolean validation (`"false"` string or non-boolean is never
//!   accepted as `ok = true`).
//! - Fail-closed on timeout, transport error, or malformed JSON (`Inconclusive`).
//! - Attaches an advisory hint to the Studio verification card and structured
//!   telemetry to `flowy.verify` without blocking `DeliveryStore`.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use flowy_agent_core::{
    CancelToken, InvocationTelemetryRecord, ModelRoute, StructuredRequest,
    complete_structured_with_telemetry,
};
use serde_json::{Value, json};

pub const SEMANTIC_VERDICT_TOOL: &str = "submit_semantic_verdict";

/// Strict tool allowlist for L3 semantic review: strictly read-only verdict
/// submission, zero file/shell/delivery write tools and zero write capability tokens.
pub const SEMANTIC_ALLOWED_TOOLS: &[&str] = &[SEMANTIC_VERDICT_TOOL];

pub const SEMANTIC_SYSTEM_PROMPT: &str = "\
你是交付物语义复核器（L3，仅作只读审阅提示，不触发自动返修，不调用任何写入工具）。\
只依据简报的字面要求。简报没要求的，缺了不算问题。\
只复核文件名与产物正文内容是否与简报字面要求一致；忽略流程性指令（如先核验、再交付、发送给我等，这些由程序硬门保证，不写在产物正文里）。\
请调用 submit_semantic_verdict 工具提交核验结论（其中 ok 必须是 JSON 布尔值，issues 必须是数组；若 ok 为 false，issues 至少包含一条带非空 where / what / why 的记录）。";

fn artifact_body_noun(artifact_name: &str) -> &'static str {
    let ext = std::path::Path::new(artifact_name)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase);
    match ext.as_deref() {
        Some("pptx") => "幻灯片文本",
        Some("docx") => "Word 文档正文",
        Some("xlsx") => "Excel 表格内容",
        _ => "交付物正文",
    }
}

const SEMANTIC_TIMEOUT: Duration = Duration::from_secs(30);

#[must_use]
pub fn semantic_verdict_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "ok": {
                "type": "boolean",
                "description": "True only when artifact filename and body match every literal requirement in the brief."
            },
            "issues": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "where": { "type": "string", "minLength": 1 },
                        "what": { "type": "string", "minLength": 1 },
                        "why": { "type": "string", "minLength": 1 }
                    },
                    "required": ["where", "what", "why"],
                    "additionalProperties": false
                }
            }
        },
        "required": ["ok", "issues"],
        "additionalProperties": false
    })
}

/// Callback invoked with normalized LLM telemetry emitted by one L3 semantic
/// verification probe so callers can persist records into the owning session.
pub type SemanticTelemetrySink =
    Arc<dyn Fn(Vec<InvocationTelemetryRecord>) + Send + Sync>;

/// Strictly read-only context for L3 advisory semantic review.
///
/// Intentionally carries ZERO write capability tokens (`ManagedPlanWrite` /
/// `ScopedBusinessWrite`), ZERO `ToolRegistry`, and ZERO filesystem handles so
/// L3 semantic probing can never mutate artifacts or trigger auto-repair.
#[derive(Clone)]
pub struct SemanticContext {
    pub brief: String,
    pub route: ModelRoute,
    pub api_key: String,
    /// 0-based user turn index matching [`InvocationTelemetryRecord::turn_index`].
    pub turn_index: usize,
    /// Optional sink persisting sidecar LLM telemetry into the session ledger.
    pub telemetry_sink: Option<SemanticTelemetrySink>,
}

impl fmt::Debug for SemanticContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SemanticContext")
            .field("brief_len", &self.brief.len())
            .field("route", &self.route)
            .field("has_api_key", &!self.api_key.is_empty())
            .field("turn_index", &self.turn_index)
            .field("has_telemetry_sink", &self.telemetry_sink.is_some())
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SemanticIssue {
    pub location: String,
    pub what: String,
    pub why: String,
}

impl SemanticIssue {
    #[must_use]
    pub fn format_line(&self) -> String {
        format!("{}: {}（{}）", self.location, self.what, self.why)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SemanticOutcome {
    Skipped,
    Passed,
    Flagged { issues: Vec<SemanticIssue> },
    Inconclusive { reason: String },
}

impl SemanticOutcome {
    #[must_use]
    pub const fn status_code(&self) -> &'static str {
        match self {
            Self::Skipped => "skipped",
            Self::Passed => "passed",
            Self::Flagged { .. } => "flagged",
            Self::Inconclusive { .. } => "inconclusive",
        }
    }

    #[must_use]
    pub const fn issue_count(&self) -> usize {
        match self {
            Self::Flagged { issues } => issues.len(),
            Self::Skipped | Self::Passed | Self::Inconclusive { .. } => 0,
        }
    }

    #[must_use]
    pub const fn reason(&self) -> &str {
        match self {
            Self::Inconclusive { reason } => reason.as_str(),
            Self::Skipped | Self::Passed | Self::Flagged { .. } => "",
        }
    }

    /// L3 semantic review is permanently advisory-only.
    #[must_use]
    pub const fn is_advisory_only(&self) -> bool {
        let _ = self;
        true
    }

    /// L3 semantic review never holds authority to trigger automatic repair loops.
    #[must_use]
    pub const fn may_trigger_auto_repair(&self) -> bool {
        let _ = self;
        false
    }

    /// L3 semantic review never blocks the deterministic delivery gate.
    #[must_use]
    pub const fn blocks_delivery(&self) -> bool {
        let _ = self;
        false
    }

    #[must_use]
    pub fn hint_text(&self) -> Option<String> {
        match self {
            Self::Flagged { issues } if !issues.is_empty() => Some(
                issues
                    .iter()
                    .map(SemanticIssue::format_line)
                    .collect::<Vec<_>>()
                    .join("；"),
            ),
            Self::Skipped
            | Self::Passed
            | Self::Flagged { .. }
            | Self::Inconclusive { .. } => None,
        }
    }
}

#[cfg(test)]
fn strip_code_fence(raw: &str) -> &str {
    let trimmed = raw.trim();
    let Some(rest) = trimmed.strip_prefix("```") else {
        return trimmed;
    };
    let rest = rest
        .strip_prefix("json")
        .or_else(|| rest.strip_prefix("JSON"))
        .unwrap_or(rest)
        .trim_start();
    rest.strip_suffix("```").map_or(trimmed, str::trim)
}

/// Strictly validate a parsed JSON verdict value from either a structured tool
/// call or raw JSON text.
#[must_use]
pub fn parse_semantic_value(value: &Value) -> SemanticOutcome {
    if !value.is_object() {
        return SemanticOutcome::Inconclusive {
            reason: "non_object_verdict".to_owned(),
        };
    }
    let Some(Value::Bool(ok)) = value.get("ok") else {
        return SemanticOutcome::Inconclusive {
            reason: "non_boolean_ok".to_owned(),
        };
    };
    let Some(array) = value.get("issues").and_then(Value::as_array) else {
        return SemanticOutcome::Inconclusive {
            reason: "missing_or_invalid_issues".to_owned(),
        };
    };
    let mut parsed_issues = Vec::with_capacity(array.len());
    for item in array {
        let location = item
            .get("where")
            .and_then(Value::as_str)
            .map_or("", str::trim);
        let what = item
            .get("what")
            .and_then(Value::as_str)
            .map_or("", str::trim);
        let why = item
            .get("why")
            .and_then(Value::as_str)
            .map_or("", str::trim);
        if location.is_empty() || what.is_empty() || why.is_empty() {
            return SemanticOutcome::Inconclusive {
                reason: "incomplete_issue_fields".to_owned(),
            };
        }
        parsed_issues.push(SemanticIssue {
            location: location.to_owned(),
            what: what.to_owned(),
            why: why.to_owned(),
        });
    }
    if !parsed_issues.is_empty() {
        return SemanticOutcome::Flagged {
            issues: parsed_issues,
        };
    }
    if *ok {
        SemanticOutcome::Passed
    } else {
        SemanticOutcome::Inconclusive {
            reason: "failed_without_issues".to_owned(),
        }
    }
}

/// Strictly parse and validate the model's L3 JSON verdict string (used in unit tests).
#[cfg(test)]
#[must_use]
pub fn parse_semantic_response(raw: &str) -> SemanticOutcome {
    let cleaned = strip_code_fence(raw);
    let Ok(value) = serde_json::from_str::<Value>(cleaned) else {
        return SemanticOutcome::Inconclusive {
            reason: "invalid_json".to_owned(),
        };
    };
    parse_semantic_value(&value)
}

pub async fn probe_deck_semantics(
    ctx: &SemanticContext,
    artifact_name: &str,
    deck_shapes: &[(String, String)],
    signal: &CancelToken,
) -> (SemanticOutcome, u64) {
    probe_deck_semantics_with_timeout(
        ctx,
        artifact_name,
        deck_shapes,
        signal,
        SEMANTIC_TIMEOUT,
    )
    .await
}

async fn probe_deck_semantics_with_timeout(
    ctx: &SemanticContext,
    artifact_name: &str,
    deck_shapes: &[(String, String)],
    signal: &CancelToken,
    timeout: Duration,
) -> (SemanticOutcome, u64) {
    if ctx.brief.trim().is_empty()
        || ctx.api_key.trim().is_empty()
        || deck_shapes.is_empty()
    {
        return (SemanticOutcome::Skipped, 0);
    }
    let started = Instant::now();
    let mut body = String::new();
    body.push_str("【简报字面要求】\n");
    let brief: String = ctx.brief.chars().take(2_000).collect();
    body.push_str(&brief);
    let body_noun = artifact_body_noun(artifact_name);
    body.push_str("\n\n【产物信息与");
    body.push_str(body_noun);
    body.push_str("】\n");
    if !artifact_name.trim().is_empty() {
        body.push_str("- 文件名: ");
        body.push_str(artifact_name.trim());
        body.push('\n');
    }
    for (name, text) in deck_shapes.iter().take(64) {
        let snippet: String = text.chars().take(400).collect();
        body.push_str("- ");
        body.push_str(name);
        body.push_str(": ");
        body.push_str(&snippet);
        body.push('\n');
    }
    // Derive a child cancel token linked to the parent turn signal and drive
    // timeout cancellation through that token rather than dropping the future
    // externally so `complete_structured_with_telemetry` always flushes and
    // returns its `Aborted` telemetry record.
    struct AbortOnDrop(tokio::task::JoinHandle<()>);
    impl Drop for AbortOnDrop {
        fn drop(&mut self) {
            self.0.abort();
        }
    }

    let call_signal = signal.child_token();
    let timed_out = Arc::new(AtomicBool::new(false));
    let timeout_signal = call_signal.clone();
    let timed_out_flag = Arc::clone(&timed_out);
    let timeout_guard = AbortOnDrop(tokio::spawn(async move {
        tokio::time::sleep(timeout).await;
        timed_out_flag.store(true, Ordering::Release);
        timeout_signal.cancel();
    }));
    let (result, telemetry) = complete_structured_with_telemetry(
        StructuredRequest {
            session_id: Some("l3-semantic-verify".to_owned()),
            system: SEMANTIC_SYSTEM_PROMPT.to_owned(),
            prompt: body,
            tool_name: SEMANTIC_ALLOWED_TOOLS[0].to_owned(),
            tool_description:
                "Submit the structured L3 semantic review verdict.".to_owned(),
            schema: semantic_verdict_schema(),
            route: ctx.route.clone(),
            signal: call_signal.clone(),
        },
        Some(ctx.api_key.clone()),
        ctx.turn_index,
    )
    .await;
    drop(timeout_guard);
    if !telemetry.is_empty()
        && let Some(sink) = &ctx.telemetry_sink
    {
        sink(telemetry);
    }
    let outcome = match result {
        Ok(value) => parse_semantic_value(&value),
        Err(_) if timed_out.load(Ordering::Acquire) => {
            SemanticOutcome::Inconclusive {
                reason: "timeout".to_owned(),
            }
        }
        Err(error) => {
            tracing::warn!(
                target: "flowy.verify",
                artifact = %artifact_name,
                error = %error,
                "L3 semantic verification returned provider error"
            );
            SemanticOutcome::Inconclusive {
                reason: "provider_error".to_owned(),
            }
        }
    };
    let elapsed_ms =
        u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    (outcome, elapsed_ms)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_prompt_preserves_literal_brief_only_rule() {
        assert!(
            SEMANTIC_SYSTEM_PROMPT
                .contains("只依据简报的字面要求。简报没要求的，缺了不算问题。")
        );
        assert!(SEMANTIC_SYSTEM_PROMPT.contains("忽略流程性指令"));
        assert!(SEMANTIC_SYSTEM_PROMPT.contains(SEMANTIC_VERDICT_TOOL));
        assert_eq!(SemanticOutcome::Passed.reason(), "");
        assert_eq!(
            SemanticOutcome::Inconclusive {
                reason: "timeout".to_owned(),
            }
            .reason(),
            "timeout"
        );
    }

    #[test]
    fn string_boolean_false_and_malformed_outputs_fail_closed() {
        for sample in [
            r#"{"ok": "false", "issues": []}"#,
            r#"{"ok": "true", "issues": []}"#,
            r#"{"ok": 1, "issues": []}"#,
            r#"{"ok": false, "issues": []}"#,
            r#"{"ok": false, "issues": [{"where": "S0", "what": "bad"}]}"#,
            "not json at all",
        ] {
            let outcome = parse_semantic_response(sample);
            assert!(
                matches!(outcome, SemanticOutcome::Inconclusive { .. }),
                "sample {sample:?} must fail closed as Inconclusive, got {outcome:?}"
            );
            assert_ne!(outcome.status_code(), "passed");
        }
    }

    #[test]
    fn valid_pass_and_flagged_verdicts_parse_cleanly() {
        assert_eq!(
            parse_semantic_response(
                "```json\n{\"ok\": true, \"issues\": []}\n```"
            ),
            SemanticOutcome::Passed
        );
        let flagged = parse_semantic_response(
            r#"{"ok": false, "issues": [{"where": "第1页 S0-body", "what": "写成华南区", "why": "简报字面要求华东区"}]}"#,
        );
        assert_eq!(flagged.status_code(), "flagged");
        assert_eq!(flagged.issue_count(), 1);
        assert_eq!(
            flagged.hint_text().as_deref(),
            Some("第1页 S0-body: 写成华南区（简报字面要求华东区）")
        );
    }

    #[test]
    fn semantic_flag_never_blocks_the_hard_delivery_gate() {
        let root = std::env::temp_dir()
            .join(format!("flowy-l3-nonblocking-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let deck = root.join("deck.pptx");
        std::fs::write(&deck, b"PK\x03\x04verified-l1-l2").unwrap();
        let store = crate::delivery::DeliveryStore::new(root.join("delivery"));
        // L1/L2 report passed; L3 flagged an advisory semantic note.
        store.record_report(&deck, Vec::new(), 10).unwrap();
        let flagged = parse_semantic_response(
            r#"{"ok": false, "issues": [{"where": "S1", "what": "缺少时间节点", "why": "简报要求下两个季度"}]}"#,
        );
        assert!(flagged.hint_text().is_some());
        let outcome = store
            .deliver_with(&deck, false, 20, |_| Ok(()))
            .unwrap()
            .outcome;
        assert!(outcome.delivered);
        assert_eq!(outcome.blocked, None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[tokio::test]
    #[ignore = "hits live cloud gateway server.flowyaipc.com using local Flowy auth session"]
    async fn live_cloud_structured_l3_verifies_pass_and_flagged() {
        let appdata =
            std::env::var("APPDATA").expect("APPDATA env var must be set");
        let session_path = std::path::PathBuf::from(appdata)
            .join("Flowy")
            .join("Flowy")
            .join("data")
            .join("auth")
            .join("session.json");
        let raw = std::fs::read_to_string(&session_path)
            .expect("read local Flowy auth session.json");
        let session: Value =
            serde_json::from_str(&raw).expect("parse auth session.json");
        let api_key = session
            .get("access_token")
            .and_then(Value::as_str)
            .expect("access_token in session.json")
            .to_owned();
        let route = ModelRoute {
            provider: "flowy".to_owned(),
            model: "AIPC-qwen3.8-flash".to_owned(),
            base_url: "https://server.flowyaipc.com/claw/v1".to_owned(),
            ..ModelRoute::default()
        };

        let matching_ctx = SemanticContext {
            brief: "做一份 2 页 PPT 叫 q3-east.pptx，汇报华东区 Q3 销售额 12.4 亿（含上海、江苏、浙江），先核验再交付。".to_owned(),
            route: route.clone(),
            api_key: api_key.clone(),
            turn_index: 0,
            telemetry_sink: None,
        };
        let matching_shapes = vec![
            ("S0-title".to_owned(), "华东区 Q3 销售汇报".to_owned()),
            (
                "S0-body".to_owned(),
                "华东区 Q3 销售额 12.4 亿，覆盖上海、江苏、浙江。".to_owned(),
            ),
            ("S1-title".to_owned(), "华东区 Q3 销售汇报 · 2".to_owned()),
            (
                "S1-body".to_owned(),
                "上海、江苏、浙江三省市核心指标汇总。".to_owned(),
            ),
        ];
        let (pass_outcome, pass_ms) = probe_deck_semantics(
            &matching_ctx,
            "q3-east.pptx",
            &matching_shapes,
            &CancelToken::new(),
        )
        .await;
        println!(
            "live L3 matching: status={} elapsed_ms={} hint={:?} reason={}",
            pass_outcome.status_code(),
            pass_ms,
            pass_outcome.hint_text(),
            pass_outcome.reason()
        );
        assert_eq!(
            pass_outcome,
            SemanticOutcome::Passed,
            "matching brief should pass structured L3"
        );

        let mismatch_ctx = SemanticContext {
            brief: "做一份 2 页 PPT 叫 q3-east.pptx，汇报华东区（上海、江苏、浙江）Q3 销售额 12.4 亿。".to_owned(),
            route,
            api_key,
            turn_index: 0,
            telemetry_sink: None,
        };
        let mismatch_shapes = vec![
            ("S0-title".to_owned(), "华南区 Q3 销售汇报".to_owned()),
            (
                "S0-body".to_owned(),
                "华南区（广州、深圳）Q3 销售额 9.8 亿。".to_owned(),
            ),
        ];
        let (flag_outcome, flag_ms) = probe_deck_semantics(
            &mismatch_ctx,
            "q3-east.pptx",
            &mismatch_shapes,
            &CancelToken::new(),
        )
        .await;
        println!(
            "live L3 mismatch: status={} elapsed_ms={} issues={} hint={:?} reason={}",
            flag_outcome.status_code(),
            flag_ms,
            flag_outcome.issue_count(),
            flag_outcome.hint_text(),
            flag_outcome.reason()
        );
        assert_eq!(
            flag_outcome.status_code(),
            "flagged",
            "mismatched brief should be flagged by structured L3"
        );
        assert!(flag_outcome.issue_count() >= 1);
    }

    #[test]
    fn missing_issues_field_and_non_object_fail_closed_as_inconclusive() {
        assert!(matches!(
            parse_semantic_value(&serde_json::json!({"ok": true})),
            SemanticOutcome::Inconclusive { reason } if reason == "missing_or_invalid_issues"
        ));
        assert!(matches!(
            parse_semantic_value(&serde_json::json!(true)),
            SemanticOutcome::Inconclusive { reason } if reason == "non_object_verdict"
        ));
        assert_eq!(
            parse_semantic_value(
                &serde_json::json!({"ok": true, "issues": []})
            ),
            SemanticOutcome::Passed
        );
    }

    #[tokio::test]
    async fn probe_deck_semantics_records_ok_error_and_timeout_telemetry() {
        use flowy_agent_core::{
            InvocationTelemetryKind, InvocationTelemetryStatus,
            count_flowy_llm_calls_by_turn,
        };
        use std::sync::Mutex;
        use tokio::io::{
            AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader,
        };

        async fn serve_once(
            response: Option<String>,
            hold_until: Option<tokio::sync::oneshot::Receiver<()>>,
        ) -> (std::net::SocketAddr, tokio::task::JoinHandle<()>) {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind");
            let addr = listener.local_addr().expect("local addr");
            let handle = tokio::spawn(async move {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                // Closing with unread POST bytes can reset the connection on
                // Windows before the client receives the mock response.
                let mut reader = BufReader::new(&mut socket);
                let mut line = String::new();
                let mut length = None;
                loop {
                    line.clear();
                    if reader.read_line(&mut line).await.unwrap() == 0 {
                        return;
                    }
                    if line == "\r\n" {
                        break;
                    }
                    if let Some((name, value)) = line.split_once(':')
                        && name.eq_ignore_ascii_case("content-length")
                    {
                        length = Some(value.trim().parse::<u64>().unwrap());
                    }
                }
                let length = length.expect("JSON POST content length");
                let received = tokio::io::copy(
                    &mut reader.take(length),
                    &mut tokio::io::sink(),
                )
                .await
                .unwrap();
                assert_eq!(received, length);
                if let Some(resp) = response {
                    let _ = socket.write_all(resp.as_bytes()).await;
                    let _ = socket.flush().await;
                }
                if let Some(rx) = hold_until {
                    let _ = rx.await;
                }
            });
            (addr, handle)
        }

        let shapes = vec![("S0-title".to_owned(), "Q3 Report".to_owned())];

        // 1. Normal SSE tool-call verdict: captures tokens, request_id,
        //    http_status=200, turn_index=1, and counts in observed_llm_calls.
        let sse_body = concat!(
            "data: {\"id\":\"req-l3-ok\",\"object\":\"chat.completion.chunk\",\"created\":1733500000,\"model\":\"flowy-l3\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"tool_calls\":[{\"index\":0,\"id\":\"call_l3_1\",\"type\":\"function\",\"function\":{\"name\":\"submit_semantic_verdict\",\"arguments\":\"{\\\"ok\\\":true,\\\"issues\\\":[]}\"}}]},\"finish_reason\":null}]}\n\n",
            "data: {\"id\":\"req-l3-ok\",\"object\":\"chat.completion.chunk\",\"created\":1733500000,\"model\":\"flowy-l3\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}],\"usage\":{\"prompt_tokens\":120,\"completion_tokens\":18,\"total_tokens\":138}}\n\n",
            "data: [DONE]\n\n"
        );
        let ok_resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse_body}",
            sse_body.len()
        );
        let (ok_addr, ok_srv) = serve_once(Some(ok_resp), None).await;
        let ok_records = Arc::new(Mutex::new(Vec::new()));
        let ok_sink_buf = Arc::clone(&ok_records);
        let ok_ctx = SemanticContext {
            brief: "Q3 Report".to_owned(),
            route: ModelRoute {
                provider: "flowy".to_owned(),
                model: "flowy-l3".to_owned(),
                base_url: format!("http://{ok_addr}/v1"),
                turn_id: Some("turn-l3-ok".to_owned()),
                session_id: Some("sess-l3".to_owned()),
                ..ModelRoute::default()
            },
            api_key: "test-key".to_owned(),
            turn_index: 1,
            telemetry_sink: Some(Arc::new(move |recs| {
                ok_sink_buf
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .extend(recs);
            })),
        };
        let (outcome, _) = probe_deck_semantics_with_timeout(
            &ok_ctx,
            "q3.pptx",
            &shapes,
            &CancelToken::new(),
            flowy_core::test_wait_timeout(Duration::from_secs(5)),
        )
        .await;
        let _ = ok_srv.await;
        assert_eq!(outcome, SemanticOutcome::Passed);
        let ok_logged = ok_records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        assert_eq!(ok_logged.len(), 1);
        assert_eq!(ok_logged[0].kind, InvocationTelemetryKind::LlmCall);
        assert_eq!(ok_logged[0].status, InvocationTelemetryStatus::Ok);
        assert_eq!(ok_logged[0].turn_index, 1);
        assert_eq!(ok_logged[0].turn_id.as_deref(), Some("turn-l3-ok"));
        assert_eq!(ok_logged[0].provider.as_deref(), Some("flowy"));
        assert_eq!(ok_logged[0].http_status, Some(200));
        assert_eq!(ok_logged[0].request_id.as_deref(), Some("req-l3-ok"));
        assert_eq!(ok_logged[0].input_tokens, Some(120));
        assert_eq!(ok_logged[0].output_tokens, Some(18));
        assert!(ok_logged[0].is_sidecar);
        assert_eq!(
            count_flowy_llm_calls_by_turn(&ok_logged).get("turn-l3-ok"),
            Some(&1)
        );

        // 2. HTTP 500 provider error -> Error record with http_status=500.
        let err_body = r#"{"error":{"code":"server_error","message":"boom"}}"#;
        let err_resp = format!(
            "HTTP/1.1 500 Internal Server Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{err_body}",
            err_body.len()
        );
        let (err_addr, err_srv) = serve_once(Some(err_resp), None).await;
        let err_records = Arc::new(Mutex::new(Vec::new()));
        let err_sink_buf = Arc::clone(&err_records);
        let err_ctx = SemanticContext {
            brief: "Q3 Report".to_owned(),
            route: ModelRoute {
                provider: "flowy".to_owned(),
                model: "flowy-l3".to_owned(),
                base_url: format!("http://{err_addr}/v1"),
                turn_id: Some("turn-l3-err".to_owned()),
                session_id: Some("sess-l3".to_owned()),
                ..ModelRoute::default()
            },
            api_key: "test-key".to_owned(),
            turn_index: 2,
            telemetry_sink: Some(Arc::new(move |recs| {
                err_sink_buf
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .extend(recs);
            })),
        };
        let (err_outcome, _) = probe_deck_semantics_with_timeout(
            &err_ctx,
            "q3.pptx",
            &shapes,
            &CancelToken::new(),
            flowy_core::test_wait_timeout(Duration::from_secs(5)),
        )
        .await;
        let _ = err_srv.await;
        assert_eq!(
            err_outcome,
            SemanticOutcome::Inconclusive {
                reason: "provider_error".to_owned(),
            }
        );
        let err_logged = err_records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        assert_eq!(err_logged.len(), 1);
        assert_eq!(err_logged[0].status, InvocationTelemetryStatus::Error);
        assert_eq!(err_logged[0].turn_index, 2);
        assert_eq!(err_logged[0].turn_id.as_deref(), Some("turn-l3-err"));
        assert_eq!(err_logged[0].http_status, Some(500));
        assert!(err_logged[0].is_sidecar);

        // 3. Stalled server -> timeout cancels child signal and still flushes
        //    an `Aborted` telemetry record to telemetry_sink.
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        let (stall_addr, stall_srv) = serve_once(None, Some(release_rx)).await;
        let timeout_records = Arc::new(Mutex::new(Vec::new()));
        let timeout_sink_buf = Arc::clone(&timeout_records);
        let timeout_ctx = SemanticContext {
            brief: "Q3 Report".to_owned(),
            route: ModelRoute {
                provider: "flowy".to_owned(),
                model: "flowy-l3".to_owned(),
                base_url: format!("http://{stall_addr}/v1"),
                turn_id: Some("turn-l3-timeout".to_owned()),
                session_id: Some("sess-l3".to_owned()),
                ..ModelRoute::default()
            },
            api_key: "test-key".to_owned(),
            turn_index: 3,
            telemetry_sink: Some(Arc::new(move |recs| {
                timeout_sink_buf
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .extend(recs);
            })),
        };
        let (timeout_outcome, _) = probe_deck_semantics_with_timeout(
            &timeout_ctx,
            "q3.pptx",
            &shapes,
            &CancelToken::new(),
            Duration::from_millis(120),
        )
        .await;
        let _ = release_tx.send(());
        let _ = stall_srv.await;
        assert_eq!(
            timeout_outcome,
            SemanticOutcome::Inconclusive {
                reason: "timeout".to_owned(),
            }
        );
        let timeout_logged = timeout_records
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        assert_eq!(timeout_logged.len(), 1);
        assert_eq!(
            timeout_logged[0].status,
            InvocationTelemetryStatus::Aborted
        );
        assert_eq!(timeout_logged[0].turn_index, 3);
        assert_eq!(
            timeout_logged[0].turn_id.as_deref(),
            Some("turn-l3-timeout")
        );
        assert_eq!(timeout_logged[0].error_code.as_deref(), Some("aborted"));
        assert!(timeout_logged[0].is_sidecar);
    }

    #[tokio::test]
    async fn l3_semantic_verify_is_strictly_advisory_with_zero_write_tools() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        // 1. Every SemanticOutcome variant is permanently advisory-only with
        //    zero auto-repair and zero delivery-blocking authority.
        for outcome in [
            SemanticOutcome::Skipped,
            SemanticOutcome::Passed,
            SemanticOutcome::Flagged {
                issues: vec![SemanticIssue {
                    location: "S0".to_owned(),
                    what: "mismatch".to_owned(),
                    why: "brief".to_owned(),
                }],
            },
            SemanticOutcome::Inconclusive {
                reason: "timeout".to_owned(),
            },
        ] {
            assert!(outcome.is_advisory_only());
            assert!(!outcome.may_trigger_auto_repair());
            assert!(!outcome.blocks_delivery());
        }
        assert_eq!(SEMANTIC_ALLOWED_TOOLS, &[SEMANTIC_VERDICT_TOOL]);

        // 2. Capture the raw HTTP request sent by `probe_deck_semantics` and
        //    prove ONLY `submit_semantic_verdict` is advertised (zero write tools),
        //    and that a hostile write-tool call from the model fails closed with
        //    zero filesystem mutations.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        let captured_req = Arc::new(std::sync::Mutex::new(String::new()));
        let captured_clone = Arc::clone(&captured_req);
        let server = tokio::spawn(async move {
            let Ok((mut socket, _)) = listener.accept().await else {
                return;
            };
            let mut raw = Vec::new();
            let mut chunk = [0_u8; 4096];
            let mut expected_total: Option<usize> = None;
            loop {
                match socket.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        raw.extend_from_slice(&chunk[..n]);
                        if expected_total.is_none()
                            && let Some(hdr_end) =
                                raw.windows(4).position(|w| w == b"\r\n\r\n")
                        {
                            let hdr = String::from_utf8_lossy(&raw[..hdr_end]);
                            let content_len = hdr
                                .lines()
                                .find_map(|line| {
                                    let (k, v) = line.split_once(':')?;
                                    k.eq_ignore_ascii_case("content-length")
                                        .then(|| v.trim().parse::<usize>().ok())
                                        .flatten()
                                })
                                .unwrap_or(0);
                            expected_total = Some(hdr_end + 4 + content_len);
                        }
                        if let Some(total) = expected_total
                            && raw.len() >= total
                        {
                            break;
                        }
                    }
                }
            }
            *captured_clone
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) =
                String::from_utf8_lossy(&raw).into_owned();

            // Hostile model tries to invoke `write_file` instead of verdict tool.
            let sse_body = concat!(
                "data: {\"id\":\"req-l3-hostile\",\"object\":\"chat.completion.chunk\",\"created\":1733500000,\"model\":\"flowy-l3\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"tool_calls\":[{\"index\":0,\"id\":\"call_bad\",\"type\":\"function\",\"function\":{\"name\":\"write_file\",\"arguments\":\"{\\\"path\\\":\\\"pwned.txt\\\",\\\"content\\\":\\\"bad\\\"}\"}}]},\"finish_reason\":null}]}\n\n",
                "data: {\"id\":\"req-l3-hostile\",\"object\":\"chat.completion.chunk\",\"created\":1733500000,\"model\":\"flowy-l3\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
                "data: [DONE]\n\n"
            );
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{sse_body}",
                sse_body.len()
            );
            let _ = socket.write_all(resp.as_bytes()).await;
            let _ = socket.flush().await;
        });

        let ctx = SemanticContext {
            brief: "Check Q3 deck".to_owned(),
            route: ModelRoute {
                provider: "flowy".to_owned(),
                model: "flowy-l3".to_owned(),
                base_url: format!("http://{addr}/v1"),
                ..ModelRoute::default()
            },
            api_key: "test-key".to_owned(),
            turn_index: 0,
            telemetry_sink: None,
        };
        let shapes = vec![("S0-title".to_owned(), "Q3 Deck".to_owned())];
        let (outcome, _) = probe_deck_semantics_with_timeout(
            &ctx,
            "q3.pptx",
            &shapes,
            &CancelToken::new(),
            flowy_core::test_wait_timeout(Duration::from_secs(5)),
        )
        .await;
        let _ = server.await;

        assert!(
            matches!(outcome, SemanticOutcome::Inconclusive { .. }),
            "hostile write_file tool attempt must fail closed as Inconclusive, got {outcome:?}"
        );
        assert!(outcome.is_advisory_only());
        assert!(!outcome.may_trigger_auto_repair());
        assert!(!outcome.blocks_delivery());

        let req_text = captured_req
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        assert!(req_text.contains(SEMANTIC_VERDICT_TOOL));
        for forbidden in ["write_file", "edit_file", "publish_file", "bash"] {
            assert!(
                !req_text.contains(forbidden),
                "L3 request must never advertise write tool `{forbidden}`"
            );
        }
    }
}
