pub mod anthropic;
pub mod anthropic_shared;
pub mod bedrock;
pub mod billing_turn;
mod failed_sse_capture;
pub mod openai;
pub mod openai_responses;
pub mod retry;
pub mod vertex;

pub use billing_turn::{
    FLOWY_SESSION_ID_HEADER, FLOWY_TURN_ID_HEADER, FlowyProxyAttribution,
    apply_flowy_proxy_headers, current_flowy_billing_turn_id, current_flowy_chat_session_id,
    current_flowy_proxy_attribution, with_flowy_billing_turn_id, with_flowy_chat_session_id,
    with_flowy_proxy_attribution, with_optional_flowy_billing_turn_id,
    with_optional_flowy_chat_session_id,
};

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use reqwest::header::HeaderMap;
use serde_json::Value;
use tokio::sync::mpsc;

use nomi_config::compat::ProviderCompat;
use nomi_config::config::{Config, ProviderType};
use nomi_types::llm::{LlmEvent, LlmRequest};

const MAX_DOUBLE_ENCODED_TOOL_ARGUMENT_BYTES: usize = 512 * 1024;

const CANONICAL_OUTPUT_CEILING_KEYS: &[&str] = &[
    "max_tokens",
    "max_completion_tokens",
    "maxOutputTokens",
    "max_output_tokens",
];

fn merge_json_value(target: &mut Value, incoming: &Value) {
    match (target, incoming) {
        (Value::Object(target), Value::Object(incoming)) => {
            for (key, value) in incoming {
                match target.get_mut(key) {
                    Some(existing) => merge_json_value(existing, value),
                    None => {
                        target.insert(key.clone(), value.clone());
                    }
                }
            }
        }
        (target, incoming) => *target = incoming.clone(),
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum OutputCeilingLocation<'a> {
    /// A top-level protocol field. The dynamic field covers OpenAI-compatible
    /// providers that rename `max_tokens`.
    Top { dynamic: Option<&'a str> },
    /// Gemini nests its ceiling under generationConfig.maxOutputTokens.
    #[allow(dead_code)]
    GeminiGenerationConfig,
}

/// Merge provider-native body extensions first, then recursively overlay the
/// serializer's typed protocol body. Every known output-ceiling escape hatch
/// is stripped before the merge: the typed request field is the only authority,
/// and `None` must remain absence rather than inheriting an opaque extra.
pub(crate) fn request_body_with_extra(
    compat: &ProviderCompat,
    ceiling: OutputCeilingLocation<'_>,
    typed: Value,
) -> Value {
    let mut extra = compat.extra_body();
    for key in CANONICAL_OUTPUT_CEILING_KEYS {
        extra.remove(*key);
    }
    match ceiling {
        OutputCeilingLocation::Top { dynamic } => {
            if let Some(key) = dynamic {
                extra.remove(key);
            }
        }
        OutputCeilingLocation::GeminiGenerationConfig => {
            if let Some(Value::Object(generation_config)) = extra.get_mut("generationConfig") {
                generation_config.remove("maxOutputTokens");
                if generation_config.is_empty() {
                    extra.remove("generationConfig");
                }
            }
        }
    }
    let mut body = Value::Object(extra);
    merge_json_value(&mut body, &typed);
    body
}

/// Absolute deadline for the complete OpenAI-compatible initial-request
/// negotiation. Created once per `stream()` call and shared by connect,
/// retries, backoff, key rotation, and compatibility negotiation, so a stalled
/// gateway cannot multiply the wait by the number of attempts.
pub(crate) const INITIAL_REQUEST_DEADLINE: Duration = Duration::from_secs(90);

/// Bound an initial-request operation by an absolute deadline. The operation's
/// future is dropped (its in-flight request cancelled) when the deadline
/// expires, and the resulting error is not retryable.
pub(crate) async fn send_with_deadline<T>(
    deadline: tokio::time::Instant,
    operation: impl std::future::Future<Output = Result<T, ProviderError>>,
) -> Result<T, ProviderError> {
    match tokio::time::timeout_at(deadline, operation).await {
        Ok(result) => result,
        Err(_) => Err(ProviderError::InitialRequestTimeout(
            "initial negotiation deadline exceeded".to_owned(),
        )),
    }
}

/// Parse the strict `supported range is from L (inclusive|exclusive) to U
/// (inclusive|exclusive)` wording (observed on the Flowy Cloud gateway) into the
/// largest allowed output ceiling. Returns `None` for malformed, inverted, or
/// out-of-range wordings so callers fall back to the original error.
pub(crate) fn parse_supported_output_range(message: &str) -> Option<u32> {
    static PATTERN: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let pattern = PATTERN.get_or_init(|| {
        regex::Regex::new(
            r"(?i)supported range is from\s+(\d+)\s*\(\s*(inclusive|exclusive)\s*\)\s*to\s+(\d+)\s*\(\s*(inclusive|exclusive)\s*\)",
        )
        .expect("supported-range regex is valid")
    });
    let captures = pattern.captures(message)?;
    let lower: u32 = captures.get(1)?.as_str().parse().ok()?;
    let upper: u32 = captures.get(3)?.as_str().parse().ok()?;
    let upper_bound = match captures.get(4)?.as_str().to_ascii_lowercase().as_str() {
        "inclusive" => upper,
        "exclusive" => upper.checked_sub(1)?,
        _ => return None,
    };
    if upper_bound == 0 || lower > upper_bound {
        return None;
    }
    Some(upper_bound)
}

/// What a provider actually put on the wire for a canonical request, reduced
/// to counts. Observation uses it to tell how the provider-specific rewrite
/// (for example reasoning replay rules) changed what the model saw. It never
/// carries message text.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct WireFacts {
    pub protocol: &'static str,
    pub messages: usize,
    pub bytes: usize,
    pub assistant_messages: usize,
    pub tool_messages: usize,
    /// Assistant messages that carry real (non-placeholder) reasoning content.
    pub reasoning_kept: usize,
    /// Assistant messages that carry only the blank placeholder some gateways
    /// require in place of reasoning content.
    pub reasoning_placeholders: usize,
    pub drop_prior_turn_reasoning: bool,
    pub require_reasoning_content: bool,
    /// Image parts that survive the provider's capability filter.
    pub images: usize,
}

/// Unified interface for LLM API providers
#[async_trait]
pub trait LlmProvider: Send + Sync {
    async fn stream(&self, request: &LlmRequest)
    -> Result<mpsc::Receiver<LlmEvent>, ProviderError>;

    /// Whether `TokenUsage::input_tokens` already counts cache reads and
    /// writes. Every built-in provider normalizes to the whole prompt, so this
    /// is true unless a custom provider reports the uncached remainder only.
    fn input_tokens_include_cache(&self) -> bool {
        true
    }

    /// Describe the wire request `stream` would build, for observation only.
    /// `None` when the provider does not expose its wire format.
    fn describe_request(&self, _request: &LlmRequest) -> Option<WireFacts> {
        None
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("Provider configuration error: {0}")]
    Config(String),
    #[error("HTTP error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("API error {status}: {message}")]
    Api { status: u16, message: String },
    #[error("SSE parse error: {0}")]
    Parse(String),
    #[error("Rate limited, retry after {retry_after_ms}ms: {message}")]
    RateLimited {
        retry_after_ms: u64,
        message: String,
    },
    #[error("Prompt too long: {0}")]
    PromptTooLong(String),
    #[error("Connection error: {0}")]
    Connection(String),
    /// The complete initial-request negotiation (connect, retries, backoff, key
    /// rotation, and compatibility negotiation) exceeded its absolute deadline.
    /// Not retryable: the internal budget is exhausted, and an upper layer must
    /// not replay the send.
    #[error("Initial request timeout: {0}")]
    InitialRequestTimeout(String),
    /// The HTTP transport closed cleanly, but the provider never emitted the
    /// protocol's commit marker. Retryable only while no replay-unsafe content
    /// has crossed the provider boundary (see stream outcome empty/partial).
    #[error("Provider stream truncated: {0}")]
    StreamTruncated(String),
}

impl ProviderError {
    pub fn is_retryable(&self) -> bool {
        match self {
            ProviderError::RateLimited { .. }
            | ProviderError::Connection(_)
            | ProviderError::StreamTruncated(_) => true,
            ProviderError::Http(err) => retry::is_transient_reqwest_transport(err),
            // Transient server-side faults (500/502/503/504) from an overloaded
            // gateway are the most common spurious failure and are safe to retry
            // on the pre-response / empty-content paths. 4xx are terminal.
            ProviderError::Api { status, .. } => *status >= 500,
            _ => false,
        }
    }

    /// Recoverable context-window overflow: the engine may compact and retry
    /// once when no visible content has been emitted yet.
    pub fn is_context_overflow(&self) -> bool {
        match self {
            ProviderError::PromptTooLong(_) => true,
            ProviderError::Api { status, message } => {
                is_context_overflow_status_body(*status, message)
            }
            ProviderError::Parse(message) => is_context_overflow_text(message),
            _ => false,
        }
    }

    pub(crate) fn is_tool_schema_incompatible(&self) -> bool {
        let ProviderError::Api { message, .. } = self else {
            return false;
        };
        let lower = message.to_ascii_lowercase();
        if lower.contains("tool_schema_invalid") {
            return true;
        }

        let has_schema_error = lower.contains("input_schema")
            || lower.contains("invalid schema for function")
            || lower.contains("schema must have type 'object'")
            || lower.contains("schema must have type \"object\"");
        let has_top_level_restriction =
            lower.contains("top level") || lower.contains("top-level");
        let has_composition_keyword = ["oneof", "allof", "anyof"]
            .iter()
            .any(|keyword| lower.contains(keyword));
        if has_schema_error && has_top_level_restriction && has_composition_keyword {
            return true;
        }

        // Gemini's flattened tool errors name the offending branch directly
        // (`parameters.any_of[0].required: only allowed for OBJECT type`)
        // without the OpenAI "top level" wording. Accept both the snake_case
        // and camelCase spellings of the branch keyword.
        let names_object_only_branch = lower.contains("only allowed for object type")
            || lower.contains("parameters.any_of")
            || lower.contains("parameters.anyof");
        names_object_only_branch && lower.contains("parameters") && lower.contains("function")
    }

    /// Whether an API rejection requires tool-bearing requests to disable their
    /// OpenAI-style `reasoning_effort`. Observed on the Flowy Cloud gateway:
    /// `Function tools with reasoning_effort are not supported ... set
    /// reasoning_effort to 'none'`. Only tool-bearing requests may act on it;
    /// the caller must keep the configured effort for tool-free requests.
    pub(crate) fn is_tools_with_reasoning_effort_incompatible(&self) -> bool {
        let ProviderError::Api { message, .. } = self else {
            return false;
        };
        let lower = message.to_ascii_lowercase();
        let names_tools = lower.contains("function tool") || lower.contains("tools");
        let names_effort =
            lower.contains("reasoning_effort") || lower.contains("reasoning effort");
        let rejects_parameter = [
            "not supported",
            "unsupported",
            "isn't supported",
            "not allowed",
        ]
        .iter()
        .any(|signal| lower.contains(signal));
        names_tools && names_effort && rejects_parameter
    }

    /// Whether an API rejection is the thinking-mode rule that assistant
    /// history must carry `reasoning_content`. The match is the missing-field
    /// error, not a generic 400 that merely mentions reasoning.
    pub(crate) fn is_missing_reasoning_content_passback(&self) -> bool {
        let ProviderError::Api { status: 400, message } = self else {
            return false;
        };
        let lower = message.to_ascii_lowercase();
        lower.contains("reasoning_content") && lower.contains("must be passed back")
    }

    /// Whether an API rejection identifies an output-token ceiling above the
    /// upstream supported range, together with the largest allowed ceiling.
    pub(crate) fn output_limit_rejection(&self) -> Option<u32> {
        let ProviderError::Api { message, .. } = self else {
            return None;
        };
        parse_supported_output_range(message)
    }

    /// Whether an API rejection narrowly identifies an expired or otherwise
    /// unavailable Responses API parent. Generic 404s must never enter this
    /// path: they usually mean the configured endpoint does not serve
    /// `/responses`, not that a response cursor went stale.
    pub(crate) fn is_stale_previous_response(&self) -> bool {
        let ProviderError::Api {
            status: 400 | 404,
            message,
        } = self
        else {
            return false;
        };
        let lower = message.to_ascii_lowercase();
        let names_parent = lower.contains("previous_response_id")
            || lower.contains("previous response")
            || lower.contains("previous_response");
        let unavailable = [
            "not found",
            "not_found",
            "does not exist",
            "missing",
            "expired",
            "deleted",
            "no longer available",
            "unable to locate",
        ]
        .iter()
        .any(|signal| lower.contains(signal));
        names_parent && unavailable
    }

    /// A number of otherwise OpenAI-compatible gateways implement streaming
    /// but reject the optional `stream_options.include_usage` extension. This
    /// is safe to retry without the extension because it only removes token
    /// accounting metadata; response content and tool semantics are unchanged.
    pub(crate) fn is_stream_usage_options_incompatible(&self) -> bool {
        let ProviderError::Api {
            status: 400 | 404 | 422,
            message,
        } = self
        else {
            return false;
        };
        let lower = message.to_ascii_lowercase();
        let names_usage_extension =
            lower.contains("stream_options") || lower.contains("include_usage");
        let rejects_parameter = [
            "unsupported",
            "not supported",
            "unknown",
            "unrecognized",
            "not permitted",
            "not allowed",
            "extra_forbidden",
            "extra inputs",
            "invalid parameter",
        ]
        .iter()
        .any(|signal| lower.contains(signal));
        names_usage_extension && rejects_parameter
    }
}

/// Classify an HTTP status + body as a context-window overflow.
///
/// Generic 400s are not overflows. Only bodies that name a prompt/context
/// length failure count, so ordinary validation errors stay terminal.
pub fn is_context_overflow_status_body(status: u16, body: &str) -> bool {
    matches!(status, 400 | 413 | 422) && is_context_overflow_text(body)
}

/// Classify a streaming error string as a context-window overflow.
pub fn is_context_overflow_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    const SIGNALS: &[&str] = &[
        "prompt is too long",
        "prompt_too_long",
        "context_length_exceeded",
        "context length exceeded",
        "maximum context length",
        "max context length",
        "please reduce the length of the messages",
        "input is too long",
        "too many tokens",
        "token count exceeds",
        "exceeds the context window",
        "exceeded the context window",
        "context window exceeded",
        "request too large",
    ];
    SIGNALS.iter().any(|signal| lower.contains(signal))
}

/// Classify a streaming error string as a rejected tool-call argument payload.
///
/// [`parse_tool_call_arguments`] fails closed: when it rejects a payload the
/// provider turn produced no executable tool call, so replaying the identical
/// request is safe. This is the single classifier for that contract.
pub fn is_malformed_tool_arguments_text(text: &str) -> bool {
    text.contains("malformed JSON arguments")
        || text.contains("malformed double-encoded JSON arguments")
        || text.contains("non-object arguments for tool")
}

/// Split the stored provider credential into individual API keys.
///
/// Provider settings persist multiple credentials as a comma-separated string;
/// older data may use one key per line. Keep this parser in the provider layer
/// so every Nomi execution path (interactive sessions, compaction and one-shot
/// sidecars) sends one credential per HTTP request rather than the whole list
/// as a single invalid bearer token.
pub(crate) fn parse_api_keys(raw: &str) -> Vec<String> {
    raw.split([',', '\n'])
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .map(str::to_owned)
        .collect()
}

pub(crate) fn is_api_key_rotation_error(error: &ProviderError) -> bool {
    matches!(
        error,
        ProviderError::Api {
            status: 401 | 403,
            ..
        } | ProviderError::RateLimited { .. }
    )
}

/// Send the initial streaming request with bounded transient-failure retry.
///
/// Shared by the API-key-based providers (Anthropic, OpenAI): posts `body`
/// with `headers`, surfaces 429 as `RateLimited` (honouring `Retry-After`)
/// and any other non-2xx as `Api`.
pub(crate) async fn send_initial(
    client: &reqwest::Client,
    url: &str,
    headers: &HeaderMap,
    body: &Value,
) -> Result<reqwest::Response, ProviderError> {
    retry::with_initial_request_retry(
        retry::InitialRequestContext::from_json_body(body),
        || async {
            let response = post_json(client, url, headers, body)
                .await
                // Connection reset / broken pipe after TCP is up is a request
                // error, not `is_connect()`. Mapping it here matches
                // `send_and_check` so the initial-request retry loop can
                // recover a long Goal round instead of failing the whole turn.
                .map_err(|e| ProviderError::Connection(e.to_string()))?;
            let status = response.status();
            if status.is_success() {
                return Ok(response);
            }
            let retry_after_ms = parse_retry_after_ms(response.headers()).unwrap_or(5000);
            let body_text = response.text().await.unwrap_or_default();
            if status.as_u16() == 429 {
                return Err(ProviderError::RateLimited {
                    retry_after_ms,
                    message: non_empty_rate_limit_message(body_text),
                });
            }
            if is_context_overflow_status_body(status.as_u16(), &body_text) {
                return Err(ProviderError::PromptTooLong(body_text));
            }
            Err(ProviderError::Api {
                status: status.as_u16(),
                message: body_text,
            })
        },
    )
    .await
}

/// Send the initial streaming request, rotating through the configured API
/// keys on auth/rate-limit rejections.
///
/// Starts at the last known-good key (`current_api_key`), advances on
/// `is_api_key_rotation_error` failures, and records the winning index back
/// into `current_api_key`. Returns the response together with the headers
/// that produced it so callers can reuse them for mid-stream retries.
pub(crate) async fn send_initial_with_key_rotation(
    client: &reqwest::Client,
    url: &str,
    body: &Value,
    api_keys: &[String],
    current_api_key: &AtomicUsize,
    provider_label: &'static str,
    build_headers: impl Fn(&str) -> Result<HeaderMap, ProviderError>,
) -> Result<(reqwest::Response, HeaderMap), ProviderError> {
    let mut last_error = None;
    let key_count = api_keys.len();
    let start_index = current_api_key.load(Ordering::Acquire) % key_count.max(1);

    for offset in 0..key_count {
        let index = (start_index + offset) % key_count;
        let api_key = &api_keys[index];
        let headers = build_headers(api_key)?;
        match send_initial(client, url, &headers, body).await {
            Ok(response) => {
                current_api_key.store(index, Ordering::Release);
                return Ok((response, headers));
            }
            Err(error) if is_api_key_rotation_error(&error) && offset + 1 < key_count => {
                let next_index = (index + 1) % key_count;
                tracing::warn!(
                    target: "nomi_providers",
                    provider = provider_label,
                    key_index = index + 1,
                    key_count,
                    error = %error,
                    "provider rejected API key; trying the next configured key"
                );
                current_api_key.store(next_index, Ordering::Release);
                last_error = Some(error);
            }
            Err(error) => return Err(error),
        }
    }

    Err(last_error.unwrap_or_else(|| {
        ProviderError::Connection("No usable API key configured".to_owned())
    }))
}

pub(crate) struct ToolCallArgsError {
    pub(crate) message: String,
    pub(crate) malformed_excerpt: Option<crate::failed_sse_capture::MalformedArgsExcerpt>,
}

/// Parse the completed argument payload of a provider-emitted tool call.
///
/// OpenAI-compatible APIs encode function arguments as a JSON string, while
/// Anthropic-compatible streaming APIs deliver JSON fragments. In both cases
/// the completed payload must be a JSON object. A malformed payload must never
/// be replaced with `{}`: doing so turns a provider/protocol failure into a
/// seemingly valid no-argument tool call and can execute the wrong operation.
pub(crate) fn parse_tool_call_arguments(
    provider: &str,
    tool_name: &str,
    tool_id: &str,
    raw: &str,
) -> Result<Value, String> {
    parse_tool_call_arguments_with_diagnostic(provider, tool_name, tool_id, raw)
        .map_err(|error| error.message)
}

/// Same fail-closed parser as [`parse_tool_call_arguments`], additionally
/// capturing a bounded UTF-8-safe excerpt around `serde_json::Error`'s
/// `(line, column)` when JSON parsing fails so failed-SSE metadata preserves
/// the exact syntax error even when the raw `.sse` capture truncates.
pub(crate) fn parse_tool_call_arguments_with_diagnostic(
    provider: &str,
    tool_name: &str,
    tool_id: &str,
    raw: &str,
) -> Result<Value, ToolCallArgsError> {
    if tool_name.trim().is_empty() {
        return Err(ToolCallArgsError {
            message: format!(
                "{provider} returned a tool call with a missing function name (call `{}`)",
                if tool_id.trim().is_empty() {
                    "<missing>"
                } else {
                    tool_id
                }
            ),
            malformed_excerpt: None,
        });
    }
    if tool_id.trim().is_empty() {
        return Err(ToolCallArgsError {
            message: format!("{provider} returned tool `{tool_name}` without a call id"),
            malformed_excerpt: None,
        });
    }

    let mut value = serde_json::from_str::<Value>(raw).map_err(|error| ToolCallArgsError {
        message: format!(
            "{provider} returned malformed JSON arguments for tool `{tool_name}` (call `{tool_id}`): {error}"
        ),
        malformed_excerpt: Some(
            crate::failed_sse_capture::MalformedArgsExcerpt::from_parse_error(
                tool_name, tool_id, raw, &error,
            ),
        ),
    })?;

    // A few OpenAI-compatible gateways double-encode the completed argument
    // object as one JSON string. Unwrap exactly one layer, with a hard size
    // bound, and still require an object. No field-level guessing or lossy
    // rewriting happens in the provider protocol parser.
    if let Value::String(encoded) = &value {
        if encoded.len() > MAX_DOUBLE_ENCODED_TOOL_ARGUMENT_BYTES {
            return Err(ToolCallArgsError {
                message: format!(
                    "{provider} returned double-encoded arguments for tool `{tool_name}` (call `{tool_id}`) larger than the {MAX_DOUBLE_ENCODED_TOOL_ARGUMENT_BYTES}-byte safety limit"
                ),
                malformed_excerpt: None,
            });
        }
        value = serde_json::from_str::<Value>(encoded).map_err(|error| ToolCallArgsError {
            message: format!(
                "{provider} returned malformed double-encoded JSON arguments for tool `{tool_name}` (call `{tool_id}`): {error}"
            ),
            malformed_excerpt: Some(
                crate::failed_sse_capture::MalformedArgsExcerpt::from_parse_error(
                    tool_name, tool_id, encoded, &error,
                ),
            ),
        })?;
    }

    if !value.is_object() {
        return Err(ToolCallArgsError {
            message: format!(
                "{provider} returned non-object arguments for tool `{tool_name}` (call `{tool_id}`); expected a JSON object, got {}",
                json_value_kind(&value)
            ),
            malformed_excerpt: None,
        });
    }

    Ok(value)
}

fn json_value_kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// Parse a `Retry-After` HTTP header into milliseconds, honouring the provider's
/// requested backoff instead of a fixed guess. Supports the delta-seconds form
/// (what LLM gateways send); returns `None` for an absent, non-numeric, or
/// HTTP-date value (caller falls back to its default). Clamped to 120s so a
/// hostile/huge value can't wedge the agent.
pub(crate) fn parse_retry_after_ms(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    let secs: u64 = headers
        .get(reqwest::header::RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse()
        .ok()?;
    Some(secs.saturating_mul(1000).min(120_000))
}

/// Connection timeout for provider HTTP clients. Bounds the TCP/TLS connect
/// phase so an unreachable or non-responsive gateway fails fast.
const HTTP_CONNECT_TIMEOUT: Duration = Duration::from_secs(30);

/// Idle read timeout for provider HTTP clients. Applies to each read of the
/// (streaming) response, so a gateway that accepts the request but then stalls
/// — sending no further bytes — surfaces an error instead of hanging the turn
/// forever. Active streaming resets this on every chunk, so it only trips on a
/// genuine stall. The health-check probe has its own 30s wrapper; the live
/// conversation path previously had NO timeout at all, which turned an upstream
/// stall into a silent freeze (no output, no error).
const HTTP_READ_TIMEOUT: Duration = Duration::from_secs(120);

#[cfg(test)]
static HTTP_CLIENT_BUILD_COUNT: AtomicUsize = AtomicUsize::new(0);

#[cfg(test)]
pub(crate) fn http_client_build_count() -> usize {
    HTTP_CLIENT_BUILD_COUNT.load(Ordering::SeqCst)
}

/// Process-wide shared reqwest client for all LLM providers, configured with
/// connection and idle-read timeouts. Built exactly once (lazily, on first use)
/// so its keep-alive connection pool is reused across every request and every
/// provider. Previously a fresh client was built on every `stream()` call, which
/// gave each request an empty pool and thus a cold TCP+TLS handshake on the
/// first-token path of EVERY turn — the single largest avoidable首字 cost.
///
/// A stalled upstream produces a `reqwest` timeout error, which the SSE loop
/// converts into `LlmEvent::Error` (surfaced as `Nomi agent error: ...`) instead
/// of an indefinite hang. The detected proxy is captured at first build; a
/// runtime proxy change takes effect on the next app start.
pub(crate) fn http_client() -> reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            #[cfg(test)]
            HTTP_CLIENT_BUILD_COUNT.fetch_add(1, Ordering::SeqCst);

            let builder = reqwest::Client::builder()
                .connect_timeout(HTTP_CONNECT_TIMEOUT)
                .read_timeout(HTTP_READ_TIMEOUT);
            nomifun_net::proxy::apply_detected_proxy(builder)
                .build()
                .unwrap_or_else(|_| reqwest::Client::new())
        })
        .clone()
}

/// SNI-less twin of [`http_client`], used only for the Flowy server when the
/// network resets handshakes naming it (see `nomifun_net::sni`).
fn no_sni_http_client() -> reqwest::Client {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            let builder = reqwest::Client::builder()
                .connect_timeout(HTTP_CONNECT_TIMEOUT)
                .read_timeout(HTTP_READ_TIMEOUT)
                .tls_sni(false);
            nomifun_net::proxy::apply_detected_proxy(builder)
                .build()
                .unwrap_or_else(|_| reqwest::Client::new())
        })
        .clone()
}

/// POST a JSON body. Requests to the Flowy server retry once without SNI when
/// the TLS handshake is reset, and skip SNI up front once that has worked.
pub(crate) async fn post_json(
    client: &reqwest::Client,
    url: &str,
    headers: &HeaderMap,
    body: &Value,
) -> Result<reqwest::Response, reqwest::Error> {
    let send = |client: &reqwest::Client| {
        client
            .post(url)
            .headers(headers.clone())
            .json(body)
            .send()
    };
    if !nomifun_net::sni::url_host_is(url, nomi_config::FLOWY_SERVER_HOST) {
        return send(client).await;
    }
    if nomifun_net::sni::prefers_no_sni(url) {
        match send(&no_sni_http_client()).await {
            Err(err) if err.is_connect() => {
                nomifun_net::sni::set_prefers_no_sni(url, false);
            }
            other => return other,
        }
    }
    match send(client).await {
        Err(err) if nomifun_net::sni::is_connection_reset(&err) => {
            tracing::warn!(
                target: "nomi_providers",
                error = %err,
                "Flowy server TLS handshake reset; retrying without SNI"
            );
            let response = send(&no_sni_http_client()).await?;
            nomifun_net::sni::set_prefers_no_sni(url, true);
            Ok(response)
        }
        other => other,
    }
}

pub(crate) fn non_empty_rate_limit_message(body: String) -> String {
    if body.trim().is_empty() {
        "HTTP 429 Too Many Requests".to_owned()
    } else {
        body
    }
}

/// Create a provider from resolved config
pub fn create_provider(config: &Config) -> Arc<dyn LlmProvider> {
    let compat = config.compat.clone();

    match config.provider {
        ProviderType::Anthropic => Arc::new(
            anthropic::AnthropicProvider::new(&config.api_key, &config.base_url, compat)
                .with_cache(config.prompt_caching),
        ),
        ProviderType::OpenAI => Arc::new(openai::OpenAIProvider::new(
            &config.api_key,
            &config.base_url,
            compat,
        )),
        ProviderType::OpenAIResponses => Arc::new(
            openai_responses::OpenAIResponsesProvider::new(
                &config.api_key,
                &config.base_url,
                compat,
            ),
        ),
        ProviderType::Bedrock => {
            let bc = config.bedrock.clone().unwrap_or_default();
            let region = bc
                .region
                .clone()
                .or_else(|| std::env::var("AWS_REGION").ok())
                .or_else(|| std::env::var("AWS_DEFAULT_REGION").ok())
                .unwrap_or_else(|| "us-east-1".to_string());
            let credentials = bedrock::credentials_from_config(&bc);
            Arc::new(bedrock::BedrockProvider::new(
                &region,
                credentials,
                config.prompt_caching,
                compat,
            ))
        }
        ProviderType::Vertex => {
            let vc = config.vertex.clone().unwrap_or_default();
            let project_id = vc.project_id.clone().unwrap_or_default();
            let region = vc
                .region
                .clone()
                .unwrap_or_else(|| "us-central1".to_string());
            let auth = vertex::auth_from_config(&vc);
            Arc::new(vertex::VertexProvider::new(
                &project_id,
                &region,
                auth,
                config.prompt_caching,
                compat,
            ))
        }
    }
}

const PRECONNECT_MIN_INTERVAL: Duration = Duration::from_secs(30);
const PRECONNECT_TIMEOUT: Duration = Duration::from_secs(10);

fn preconnect_target(provider: ProviderType, base_url: &str) -> Option<reqwest::Url> {
    match provider {
        ProviderType::Anthropic | ProviderType::OpenAI | ProviderType::OpenAIResponses => {}
        ProviderType::Bedrock | ProviderType::Vertex => return None,
    }
    let url = reqwest::Url::parse(base_url.trim()).ok()?;
    matches!(url.scheme(), "http" | "https").then_some(url)
}

fn claim_preconnect_slot(origin: &str, now: Instant) -> bool {
    static LAST: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
    let mut last = LAST
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    match last.get(origin) {
        Some(at) if now.saturating_duration_since(*at) < PRECONNECT_MIN_INTERVAL => false,
        _ => {
            last.insert(origin.to_owned(), now);
            true
        }
    }
}

/// Open (or refresh) a pooled connection to the provider origin so the next
/// model request skips the TLS handshake. Best-effort: the response status is
/// irrelevant and failures are ignored.
pub async fn preconnect(provider: ProviderType, base_url: &str) {
    let Some(url) = preconnect_target(provider, base_url) else {
        return;
    };
    if !claim_preconnect_slot(&url.origin().ascii_serialization(), Instant::now()) {
        return;
    }
    if let Err(error) = http_client().head(url).timeout(PRECONNECT_TIMEOUT).send().await {
        tracing::debug!(%error, "provider preconnect failed");
    }
}

#[cfg(test)]
mod retryable_tests {
    use std::time::Duration;

    use super::ProviderError;
    use super::{
        INITIAL_REQUEST_DEADLINE, is_api_key_rotation_error, parse_api_keys,
        parse_retry_after_ms, parse_supported_output_range, parse_tool_call_arguments,
        send_with_deadline, MAX_DOUBLE_ENCODED_TOOL_ARGUMENT_BYTES,
        is_context_overflow_text, is_malformed_tool_arguments_text,
    };

    #[test]
    fn parse_retry_after_seconds_clamped() {
        use reqwest::header::{HeaderMap, HeaderValue, RETRY_AFTER};
        let mut h = HeaderMap::new();
        h.insert(RETRY_AFTER, HeaderValue::from_static("30"));
        assert_eq!(parse_retry_after_ms(&h), Some(30_000));

        let mut huge = HeaderMap::new();
        huge.insert(RETRY_AFTER, HeaderValue::from_static("99999"));
        assert_eq!(parse_retry_after_ms(&huge), Some(120_000)); // clamped

        // Absent / non-numeric (HTTP-date) -> None (caller uses its default).
        assert_eq!(parse_retry_after_ms(&HeaderMap::new()), None);
        let mut date = HeaderMap::new();
        date.insert(RETRY_AFTER, HeaderValue::from_static("Wed, 21 Oct 2025 07:28:00 GMT"));
        assert_eq!(parse_retry_after_ms(&date), None);
    }

    #[test]
    fn transient_5xx_is_retryable_but_4xx_is_not() {
        // Transient server-side faults (overloaded gateways) are the most common
        // spurious failure and are safe to retry on the pre-response / empty
        // paths; client errors (4xx) are terminal. (Phase 1)
        let api = |status| ProviderError::Api {
            status,
            message: "x".to_string(),
        };
        assert!(api(500).is_retryable());
        assert!(api(502).is_retryable());
        assert!(api(503).is_retryable());
        assert!(api(504).is_retryable());
        assert!(!api(400).is_retryable());
        assert!(!api(404).is_retryable());
        assert!(!api(429).is_retryable(), "429 is surfaced as RateLimited, not Api");

        assert!(
            ProviderError::RateLimited {
                retry_after_ms: 0,
                message: "x".to_string()
            }
            .is_retryable()
        );
        assert!(ProviderError::Connection("x".to_string()).is_retryable());
        assert!(!ProviderError::PromptTooLong("x".to_string()).is_retryable());
        assert!(!ProviderError::Parse("x".to_string()).is_retryable());
    }

    #[test]
    fn context_overflow_classifier_accepts_known_provider_bodies() {
        let anthropic = ProviderError::Api {
            status: 400,
            message: r#"{"type":"error","error":{"type":"invalid_request_error","message":"prompt is too long: 200000 tokens > 200000 maximum"}}"#.into(),
        };
        let openai = ProviderError::Api {
            status: 400,
            message: r#"{"error":{"message":"This model's maximum context length is 128000 tokens","code":"context_length_exceeded"}}"#.into(),
        };
        assert!(anthropic.is_context_overflow());
        assert!(openai.is_context_overflow());
        assert!(ProviderError::PromptTooLong("x".into()).is_context_overflow());
        assert!(is_context_overflow_text(
            "Request too large: input exceeds the context window"
        ));
    }

    #[test]
    fn context_overflow_classifier_rejects_ordinary_errors() {
        let generic_400 = ProviderError::Api {
            status: 400,
            message: r#"{"error":{"message":"invalid_request_error: missing required field"}}"#.into(),
        };
        let server = ProviderError::Api {
            status: 500,
            message: "prompt is too long".into(),
        };
        assert!(!generic_400.is_context_overflow());
        assert!(!server.is_context_overflow());
        assert!(!ProviderError::Connection("x".into()).is_context_overflow());
        assert!(!is_context_overflow_text("max_tokens truncated the response"));
    }

    #[test]
    fn stale_responses_parent_classifier_is_narrow() {
        let error = |status, message: &str| ProviderError::Api {
            status,
            message: message.to_owned(),
        };
        assert!(
            error(404, "previous_response_id resp_old was not found")
                .is_stale_previous_response()
        );
        assert!(
            error(400, "Previous response has expired")
                .is_stale_previous_response()
        );
        assert!(
            !error(404, "POST /v1/responses not found").is_stale_previous_response(),
            "a wrong endpoint must never trigger a full-history resend"
        );
        assert!(
            !error(400, "previous_response_id is malformed").is_stale_previous_response(),
            "only unavailable cursors are safe to negotiate away"
        );
        assert!(!error(500, "previous_response_id not found").is_stale_previous_response());
    }

    #[test]
    fn tool_schema_classifier_accepts_bedrock_gateway_signals() {
        let reason = ProviderError::Api {
            status: 500,
            message: r#"{"reason":"TOOL_SCHEMA_INVALID"}"#.into(),
        };
        let wording = ProviderError::Api {
            status: 400,
            message: "input_schema does not support oneOf, allOf, or anyOf at the top level".into(),
        };
        assert!(reason.is_tool_schema_incompatible());
        assert!(wording.is_tool_schema_incompatible());
    }

    #[test]
    fn tool_schema_classifier_accepts_openai_function_schema_wording() {
        let screenshot = ProviderError::Api {
            status: 500,
            message: r#"{"error":{"message":"Invalid schema for function 'Read': In context=('oneOf',), schema must have type 'object' at the top level.","type":"invalid_request_error"}}"#.into(),
        };
        let object_type = ProviderError::Api {
            status: 500,
            message: "Invalid schema for function 'Read': In context=('oneOf',), schema must have type 'object' at the top level.".into(),
        };
        assert!(screenshot.is_tool_schema_incompatible());
        assert!(object_type.is_tool_schema_incompatible());
    }

    #[test]
    fn tool_schema_classifier_accepts_gemini_object_only_branch_wording() {
        let gemini = ProviderError::Api {
            status: 500,
            message: r#"{"code":500,"msg":"Model call failed. Please try again later: * GenerateContentRequest.tools[0].function_declarations[10].parameters.any_of[0].required: only allowed for OBJECT type","error_key":"error.all_channel_models_failed"}"#.into(),
        };
        let wording = ProviderError::Api {
            status: 500,
            message: "tool function parameters.anyOf required is only allowed for OBJECT type".into(),
        };
        let camel_case_only = ProviderError::Api {
            status: 500,
            message:
                "GenerateContentRequest.tools[0].function_declarations[3].parameters.anyOf[2].required: unsupported keyword"
                    .into(),
        };
        assert!(gemini.is_tool_schema_incompatible());
        assert!(wording.is_tool_schema_incompatible());
        assert!(
            camel_case_only.is_tool_schema_incompatible(),
            "camelCase parameters.anyOf must classify without the object-type phrase"
        );
    }

    #[test]
    fn tool_schema_classifier_rejects_unrelated_failures() {
        let errors = [
            ProviderError::Api {
                status: 500,
                message: "upstream unavailable".into(),
            },
            ProviderError::Api {
                status: 400,
                message: "input_schema is malformed".into(),
            },
            ProviderError::Api {
                status: 500,
                message: "Invalid schema for function 'Read': None is not of type 'array'".into(),
            },
            ProviderError::Api {
                status: 500,
                message: "schema must have type 'object'".into(),
            },
            ProviderError::Connection("input_schema connection reset".into()),
        ];
        assert!(
            errors
                .iter()
                .all(|error| !error.is_tool_schema_incompatible())
        );
    }

    #[test]
    fn tools_effort_classifier_accepts_gateway_wording() {
        // Verbatim body from the 2026-09-12 Flowy Cloud incident.
        let body = r#"{"code":500,"msg":"Model call failed. Please try again later: Function tools with reasoning_effort are not supported for gpt-5.6-sol-tec-do in /v1/chat/completions. To use function tools, use /v1/responses or set reasoning_effort to 'none'.","error_key":"error.all_channel_models_failed"}"#;
        assert!(
            ProviderError::Api {
                status: 500,
                message: body.into(),
            }
            .is_tools_with_reasoning_effort_incompatible()
        );
        assert!(
            ProviderError::Api {
                status: 400,
                message: "tools with reasoning effort unsupported".into(),
            }
            .is_tools_with_reasoning_effort_incompatible()
        );
    }

    #[tokio::test(start_paused = true)]
    async fn send_with_deadline_bounds_retries_and_backoff_with_one_deadline() {
        let deadline = tokio::time::Instant::now() + INITIAL_REQUEST_DEADLINE;
        let outcome = send_with_deadline(deadline, async {
            // Simulates two slow attempts plus backoff that together exceed the
            // single per-stream budget.
            tokio::time::sleep(Duration::from_secs(60)).await;
            tokio::time::sleep(Duration::from_secs(60)).await;
            Ok::<(), ProviderError>(())
        })
        .await;
        assert!(matches!(
            outcome,
            Err(ProviderError::InitialRequestTimeout(_))
        ));
    }

    #[tokio::test(start_paused = true)]
    async fn send_with_deadline_passes_through_fast_results() {
        let deadline = tokio::time::Instant::now() + INITIAL_REQUEST_DEADLINE;
        let outcome = send_with_deadline(deadline, async { Ok::<_, ProviderError>(7) }).await;
        assert_eq!(outcome.expect("fast result"), 7);
    }

    #[test]
    fn initial_request_timeout_is_not_retryable() {
        assert!(!ProviderError::InitialRequestTimeout("deadline".into()).is_retryable());
    }

    #[test]
    fn output_range_parser_handles_inclusive_and_exclusive_bounds() {
        let observed = r#"{"code":500,"msg":"Unable to submit request because it has a maxOutputTokens value of 128000 but the supported range is from 1 (inclusive) to 65537 (exclusive). Update the value and try again."}"#;
        assert_eq!(parse_supported_output_range(observed), Some(65536));
        assert_eq!(
            parse_supported_output_range(
                "supported range is from 1 (inclusive) to 65536 (inclusive)"
            ),
            Some(65536)
        );
    }

    #[test]
    fn output_range_parser_rejects_malformed_or_inverted_ranges() {
        for message in [
            "upstream unavailable",
            "supported range is from 1 to 65537",
            "supported range is from 1 (inclusive) to 0 (exclusive)",
            "supported range is from 10 (inclusive) to 5 (inclusive)",
            "supported range is from 1 (inclusive) to 1 (exclusive)",
            "supported range is from 1 (inclusive) to 4294967296 (exclusive)",
            "supported range is from 4294967296 (inclusive) to 4294967297 (exclusive)",
        ] {
            assert_eq!(parse_supported_output_range(message), None, "{message}");
        }
    }

    #[test]
    fn output_limit_classifier_only_accepts_api_errors() {
        let message = "supported range is from 1 (inclusive) to 65537 (exclusive)".to_string();
        assert_eq!(
            ProviderError::Api {
                status: 500,
                message: message.clone(),
            }
            .output_limit_rejection(),
            Some(65536)
        );
        assert!(
            ProviderError::Connection(message)
                .output_limit_rejection()
                .is_none()
        );
    }

    #[test]
    fn tools_effort_classifier_rejects_unrelated_failures() {
        let errors = [
            ProviderError::Api {
                status: 500,
                message: "upstream unavailable".into(),
            },
            ProviderError::Api {
                status: 500,
                message: "reasoning_effort is not supported".into(),
            },
            ProviderError::Api {
                status: 500,
                message: "tools are not supported for this model".into(),
            },
            ProviderError::Api {
                status: 500,
                message: "function tools with reasoning_effort failed".into(),
            },
            ProviderError::Connection("tools reset".into()),
        ];
        assert!(
            errors
                .iter()
                .all(|error| !error.is_tools_with_reasoning_effort_incompatible())
        );
    }

    #[test]
    fn reasoning_passback_classifier_matches_the_thinking_mode_rejection() {
        let body = "\u{8b}p\u{80}{\"error\":{\"message\":\"The `reasoning_content` in the thinking mode must be passed back to the API. (request_id: 8a9f8e93-8c68-483e-af5f-6997e6f9adb2)\",\"type\":\"invalid_request_error\",\"param\":null,\"code\":\"invalid_request_error\"}}\u{3}";
        assert!(
            ProviderError::Api {
                status: 400,
                message: body.into(),
            }
            .is_missing_reasoning_content_passback()
        );
        assert!(
            !ProviderError::Api {
                status: 500,
                message: "The `reasoning_content` in the thinking mode must be passed back to the API.".into(),
            }
            .is_missing_reasoning_content_passback()
        );
        assert!(
            !ProviderError::Api {
                status: 400,
                message: "reasoning_content is not supported".into(),
            }
            .is_missing_reasoning_content_passback()
        );
    }

    #[test]
    fn stream_usage_options_classifier_is_narrow() {
        for message in [
            "unknown parameter: stream_options",
            r#"{\"detail\":[{\"loc\":[\"body\",\"stream_options\"],\"type\":\"extra_forbidden\"}]}"#,
            "include_usage is not supported",
        ] {
            assert!(ProviderError::Api {
                status: 400,
                message: message.into(),
            }
            .is_stream_usage_options_incompatible());
        }

        for error in [
            ProviderError::Api {
                status: 500,
                message: "unknown parameter: stream_options".into(),
            },
            ProviderError::Api {
                status: 400,
                message: "streaming is unsupported".into(),
            },
            ProviderError::Connection("stream_options reset".into()),
        ] {
            assert!(!error.is_stream_usage_options_incompatible());
        }
    }

    #[test]
    fn api_key_list_supports_comma_and_legacy_newline_separators() {
        assert_eq!(
            parse_api_keys(" key-one,\nkey-two\r\n, key-three "),
            vec!["key-one", "key-two", "key-three"]
        );
        assert!(parse_api_keys(" , \n ").is_empty());
    }

    #[test]
    fn auth_and_rate_limit_errors_rotate_api_keys() {
        for status in [401, 403] {
            assert!(is_api_key_rotation_error(&ProviderError::Api {
                status,
                message: "rejected".into(),
            }));
        }
        assert!(is_api_key_rotation_error(&ProviderError::RateLimited {
            retry_after_ms: 1000,
            message: "limited".into(),
        }));
        assert!(!is_api_key_rotation_error(&ProviderError::Api {
            status: 400,
            message: "bad request".into(),
        }));
        assert!(!is_api_key_rotation_error(&ProviderError::Api {
            status: 500,
            message: "server error".into(),
        }));
    }

    #[test]
    fn tool_call_arguments_require_valid_json_object() {
        assert_eq!(
            parse_tool_call_arguments("test", "no_args", "call_ok", "{}")
                .expect("an explicit empty object is a valid no-argument call"),
            serde_json::json!({})
        );
        assert_eq!(
            parse_tool_call_arguments(
                "test",
                "update",
                "call_update",
                r#"{"kb_id":"kb_1"}"#,
            )
            .expect("object arguments should parse")["kb_id"],
            "kb_1"
        );

        let double_encoded =
            serde_json::to_string(&serde_json::json!({"path": "README.md"}).to_string()).unwrap();
        assert_eq!(
            parse_tool_call_arguments(
                "test",
                "read_file",
                "call_double",
                &double_encoded,
            )
            .expect("one whole-object JSON string layer should be unwrapped"),
            serde_json::json!({"path": "README.md"})
        );

        let triple_encoded = serde_json::to_string(&double_encoded).unwrap();
        let triple_error =
            parse_tool_call_arguments("test", "read_file", "call_triple", &triple_encoded)
                .expect_err("the compatibility parser must unwrap at most one layer");
        assert!(triple_error.contains("non-object arguments"));
        assert!(triple_error.contains("string"));

        let oversized_inner = "x".repeat(MAX_DOUBLE_ENCODED_TOOL_ARGUMENT_BYTES + 1);
        let oversized_outer = serde_json::to_string(&oversized_inner).unwrap();
        let oversized_error =
            parse_tool_call_arguments("test", "read_file", "call_large", &oversized_outer)
                .expect_err("double-encoded arguments must be bounded");
        assert!(oversized_error.contains("safety limit"));

        let malformed =
            parse_tool_call_arguments("test", "update", "call_bad", r#"{"kb_id":]"#)
                .expect_err("malformed JSON must fail instead of becoming an empty object");
        assert!(malformed.contains("malformed JSON arguments"));
        assert!(malformed.contains("call_bad"));

        let non_object = parse_tool_call_arguments("test", "update", "call_array", "[]")
            .expect_err("tool arguments must be an object");
        assert!(non_object.contains("non-object arguments"));
        assert!(non_object.contains("array"));

        let missing_name = parse_tool_call_arguments("test", " ", "call_named", "{}")
            .expect_err("a call without a function name must fail");
        assert!(missing_name.contains("missing function name"));
        assert!(missing_name.contains("call_named"));

        let missing_id = parse_tool_call_arguments("test", "update", "", "{}")
            .expect_err("a call without an id must fail");
        assert!(missing_id.contains("without a call id"));
    }

    #[test]
    fn replay_classifier_matches_exactly_the_argument_rejections() {
        let unquoted = parse_tool_call_arguments(
            "test",
            "Read",
            "call_1",
            r#"{"file_paths": C:/a/b.ts}"#,
        )
        .expect_err("unquoted value is malformed");
        let double = serde_json::to_string("{not json").unwrap();
        let double_encoded = parse_tool_call_arguments("test", "Read", "call_2", &double)
            .expect_err("bad double-encoded payload is malformed");
        let non_object = parse_tool_call_arguments("test", "Read", "call_3", "[]")
            .expect_err("array is not an object");
        for error in [unquoted, double_encoded, non_object] {
            assert!(is_malformed_tool_arguments_text(&error), "{error}");
        }

        let missing_name = parse_tool_call_arguments("test", " ", "call_4", "{}").unwrap_err();
        let missing_id = parse_tool_call_arguments("test", "Read", "", "{}").unwrap_err();
        for error in [
            missing_name,
            missing_id,
            "API error 429: slow down".to_owned(),
        ] {
            assert!(!is_malformed_tool_arguments_text(&error), "{error}");
        }
    }
}

#[cfg(test)]
mod preconnect_tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use nomi_config::config::ProviderType;
    use reqwest::header::HeaderMap;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::{PRECONNECT_MIN_INTERVAL, claim_preconnect_slot, http_client, preconnect, preconnect_target};

    async fn keep_alive_server() -> (String, Arc<AtomicUsize>, Arc<AtomicUsize>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let connections = Arc::new(AtomicUsize::new(0));
        let requests = Arc::new(AtomicUsize::new(0));
        let (conns, reqs) = (connections.clone(), requests.clone());
        tokio::spawn(async move {
            while let Ok((mut socket, _)) = listener.accept().await {
                conns.fetch_add(1, Ordering::SeqCst);
                let reqs = reqs.clone();
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 1024];
                    loop {
                        let Ok(n) = socket.read(&mut chunk).await else { return };
                        if n == 0 {
                            return;
                        }
                        buf.extend_from_slice(&chunk[..n]);
                        while let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            buf.drain(..end + 4);
                            reqs.fetch_add(1, Ordering::SeqCst);
                            let reply = b"HTTP/1.1 401 Unauthorized\r\ncontent-length: 0\r\n\r\n";
                            if socket.write_all(reply).await.is_err() {
                                return;
                            }
                        }
                    }
                });
            }
        });
        (base, connections, requests)
    }

    #[test]
    fn only_http_origins_of_url_based_protocols_are_preconnected() {
        assert!(preconnect_target(ProviderType::OpenAI, " https://gw.example/claw ").is_some());
        assert!(preconnect_target(ProviderType::Anthropic, "http://127.0.0.1:8080").is_some());
        assert!(preconnect_target(ProviderType::OpenAIResponses, "https://api.openai.com").is_some());
        assert!(preconnect_target(ProviderType::OpenAI, "").is_none());
        assert!(preconnect_target(ProviderType::OpenAI, "file:///etc/passwd").is_none());
        assert!(preconnect_target(ProviderType::Bedrock, "https://bedrock.example").is_none());
        assert!(preconnect_target(ProviderType::Vertex, "https://vertex.example").is_none());
    }

    #[test]
    fn preconnect_is_throttled_per_origin() {
        let now = Instant::now();
        let origin = "https://throttle-test.example";
        assert!(claim_preconnect_slot(origin, now));
        assert!(!claim_preconnect_slot(origin, now + Duration::from_secs(1)));
        assert!(claim_preconnect_slot("https://other-throttle-test.example", now));
        assert!(claim_preconnect_slot(origin, now + PRECONNECT_MIN_INTERVAL));
    }

    #[tokio::test]
    #[ignore = "requires network access to the Flowy server"]
    async fn post_json_reaches_flowy_server_without_sni_when_preferred() {
        let url = format!("{}/v1/chat/completions", nomi_config::DEFAULT_WECHAT_FLOWY_SERVER_BASE);
        nomifun_net::sni::set_prefers_no_sni(&url, true);
        let response = super::post_json(&http_client(), &url, &HeaderMap::new(), &serde_json::json!({}))
            .await
            .expect("TLS without SNI must verify the Flowy server certificate");
        assert!(response.status().is_client_error() || response.status().is_success());
        assert!(nomifun_net::sni::prefers_no_sni(&url));
        nomifun_net::sni::set_prefers_no_sni(&url, false);
    }

    #[tokio::test]
    async fn preconnected_socket_is_reused_by_the_next_request() {
        let (base, connections, requests) = keep_alive_server().await;

        preconnect(ProviderType::OpenAI, &base).await;
        assert_eq!(connections.load(Ordering::SeqCst), 1);
        assert_eq!(requests.load(Ordering::SeqCst), 1);

        preconnect(ProviderType::OpenAI, &base).await;
        assert_eq!(requests.load(Ordering::SeqCst), 1, "a second preconnect within the interval is skipped");

        http_client()
            .post(format!("{base}/chat/completions"))
            .send()
            .await
            .unwrap();
        assert_eq!(requests.load(Ordering::SeqCst), 2);
        assert_eq!(
            connections.load(Ordering::SeqCst),
            1,
            "the model request must ride the preconnected socket instead of a new handshake"
        );
    }
}
