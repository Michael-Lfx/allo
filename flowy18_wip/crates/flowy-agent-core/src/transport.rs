//! OpenAI-compatible streaming transport for the pi loop.
//!
//! Wraps pi-ai's `OpenAiCompletionsProvider` and hands the agent loop a
//! synchronous [`StreamFn`]: the provider stream is driven on a task and its
//! events are forwarded into the loop's consumer stream. Failures stay encoded
//! as terminal stream events, never as a panic.

use std::collections::BTreeMap;
use std::sync::Arc;

use std::time::Duration;

use rpi_agent::StreamFn;
use rpi_ai::provider::Provider;
use rpi_ai::providers::openai_completions::OpenAiCompletionsProvider;
use rpi_ai::types::{
    Api, AssistantMessage, AssistantMessageEvent, Content, DoneReason,
    ErrorReason, StopReason,
};

use crate::invocation_telemetry::{
    InvocationTelemetryKind, InvocationTelemetryRecord,
    InvocationTelemetryStatus, MAX_TELEMETRY_IDENTIFIER_CHARS,
    TurnTelemetryCollector, current_time_ms, elapsed_ms, normalize_rpi_usage,
    parse_provider_error_meta, sanitize_telemetry_token,
};
use crate::loop_runner::ModelRoute;
use crate::types::CancelToken;

/// `FlowyClaw` per-turn billing attribution header (`tb_user_chat.turn_id`).
const HEADER_FLOWY_TURN_ID: &str = "X-Flowy-Turn-Id";
/// `FlowyClaw` per-session attribution header (`tb_user_chat.session_id`).
const HEADER_FLOWY_SESSION_ID: &str = "X-Flowy-Session-Id";
/// Maximum byte length accepted by `FlowyClaw` for `X-Flowy-Turn-Id`.
pub(crate) const MAX_FLOWY_TURN_ID_LEN: usize = 64;
/// Maximum byte length accepted by `FlowyClaw` for `X-Flowy-Session-Id`.
const MAX_FLOWY_SESSION_ID_LEN: usize = 128;

/// Generates a unique, time-ordered `UUIDv7` turn identifier (`<= 64` bytes).
#[must_use]
pub fn generate_turn_id() -> String {
    uuid::Uuid::now_v7().to_string()
}

/// Validates and normalizes a client `X-Flowy-Turn-Id` value.
#[must_use]
pub(crate) fn normalize_turn_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_FLOWY_TURN_ID_LEN
        || !trimmed.bytes().all(|b| (0x21..=0x7E).contains(&b))
    {
        return None;
    }
    Some(trimmed.to_owned())
}

/// Validates and normalizes a client `X-Flowy-Session-Id` value.
#[must_use]
fn normalize_session_id(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_FLOWY_SESSION_ID_LEN
        || !trimmed.bytes().all(|b| (0x20..=0x7E).contains(&b))
    {
        return None;
    }
    Some(trimmed.to_owned())
}

fn is_loopback_http_origin(origin: &reqwest::Url) -> bool {
    origin.scheme() == "http"
        && match origin.host_str() {
            Some("127.0.0.1" | "localhost" | "[::1]") => true,
            Some(host) => host
                .parse::<std::net::Ipv4Addr>()
                .is_ok_and(|ip| ip.is_loopback()),
            None => false,
        }
}

fn path_matches_prefix(candidate_path: &str, base_path: &str) -> bool {
    let base = base_path.trim_end_matches('/');
    if base.is_empty() {
        return true;
    }
    candidate_path == base
        || candidate_path
            .strip_prefix(base)
            .is_some_and(|rest| rest.starts_with('/'))
}

/// Returns `true` only when `base_url` points to a trusted Flowy origin.
///
/// Accepts official `https://*.flowyaipc.{com,cn}` hosts or the exact origin
/// (and path-segment prefix when non-root) of `configured_api_base`
/// (`FLOWY_API_BASE_URL`, allowing loopback plain HTTP only when
/// `configured_api_base` itself uses that loopback origin).
#[must_use]
pub fn is_trusted_flowy_origin(
    base_url: &str,
    configured_api_base: Option<&str>,
) -> bool {
    let Ok(url) = reqwest::Url::parse(base_url.trim()) else {
        return false;
    };
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return false;
    }
    if let Some(configured) = configured_api_base
        .map(str::trim)
        .filter(|value| !value.is_empty())
        && let Ok(origin) = reqwest::Url::parse(configured)
    {
        let scheme_ok =
            url.scheme() == "https" || is_loopback_http_origin(&origin);
        if scheme_ok
            && url.origin() == origin.origin()
            && path_matches_prefix(url.path(), origin.path())
        {
            return true;
        }
    }
    if url.scheme() != "https" {
        return false;
    }
    url.host_str().is_some_and(|host| {
        let lower = host.to_ascii_lowercase();
        lower == "flowyaipc.com"
            || lower == "flowyaipc.cn"
            || lower.ends_with(".flowyaipc.com")
            || lower.ends_with(".flowyaipc.cn")
    })
}

/// Attaches `X-Flowy-Turn-Id` / `X-Flowy-Session-Id` on trusted Flowy routes.
///
/// Always strips all existing `X-Flowy-*` headers (including
/// `X-Flowy-Stream-Debug` and case variants) first, then attaches normalized
/// turn/session headers ONLY when `route.provider == "flowy"` and
/// `route.base_url` is a trusted Flowy origin.
pub(crate) fn apply_flowy_tracing_headers(
    model: &mut rpi_ai::Model,
    route: &ModelRoute,
    configured_api_base: Option<&str>,
) {
    if let Some(headers) = model.headers.as_mut() {
        headers.retain(|name, _| {
            !name.to_ascii_lowercase().starts_with("x-flowy-")
        });
    }
    let trusted_flowy = route.provider == "flowy"
        && is_trusted_flowy_origin(&route.base_url, configured_api_base);
    if trusted_flowy {
        let turn_id = route.turn_id.as_deref().and_then(normalize_turn_id);
        let session_id =
            route.session_id.as_deref().and_then(normalize_session_id);
        if turn_id.is_some() || session_id.is_some() {
            let headers = model.headers.get_or_insert_with(BTreeMap::new);
            if let Some(turn_id) = turn_id {
                headers.insert(HEADER_FLOWY_TURN_ID.to_owned(), turn_id);
            }
            if let Some(session_id) = session_id {
                headers.insert(HEADER_FLOWY_SESSION_ID.to_owned(), session_id);
            }
        }
    }
    if model.headers.as_ref().is_some_and(BTreeMap::is_empty) {
        model.headers = None;
    }
}

/// Stream function for local echo mode (no account credential configured).
///
/// The assistant echoes the prompt, matching the pre-migration mock behavior,
/// and never touches the network.
#[must_use]
pub fn echo_stream_fn(text: String) -> StreamFn {
    rpi_agent::stream_fn(move |model, _, _| {
        let mut message = AssistantMessage::empty(
            Api::OpenaiCompletions,
            "flowy",
            model.id.clone(),
            0,
        );
        message.content = vec![Content::text(text.clone())];
        message.stop_reason = StopReason::Stop;
        let (mut producer, consumer) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        tokio::spawn(async move {
            producer
                .push(AssistantMessageEvent::Start {
                    partial: std::sync::Arc::new(message.clone()),
                })
                .await;
            producer
                .push(AssistantMessageEvent::Done {
                    reason: DoneReason::Stop,
                    message,
                })
                .await;
        });
        consumer
    })
}

fn http_client() -> reqwest::Client {
    // pi's provider already applies its own request timeout (600s) and stream
    // idle timeout (300s); do not add a shorter blanket timeout here or long
    // streaming turns get cut off. Disable automatic HTTP redirects so a
    // 301/302/307/308 response from a gateway or proxy can never forward
    // custom `X-Flowy-*` headers to an untrusted cross-origin or HTTP target.
    reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("build flowy HTTP client")
}

/// Build the stream function for one turn.
///
/// `api_key` is the account token for this run only; the provider is created
/// per run so a logout cannot leave a live credential in a long-lived client.
pub fn openai_stream_fn(
    route: &ModelRoute,
    api_key: Option<String>,
) -> StreamFn {
    openai_stream_fn_with_model(route.rpi_model(), route, api_key)
}

/// Build a one-shot stream function that pins `tool_choice` to a single named
/// function tool via `Model::sampling_params`, used by [`crate::complete_structured_with_telemetry`].
pub fn openai_structured_stream_fn(
    route: &ModelRoute,
    api_key: Option<String>,
    forced_tool_name: &str,
) -> StreamFn {
    let mut model = route.rpi_model();
    let mut params = model.sampling_params.take().unwrap_or_default();
    params.insert(
        "tool_choice".to_owned(),
        serde_json::json!({
            "type": "function",
            "function": { "name": forced_tool_name }
        }),
    );
    model.sampling_params = Some(params);
    openai_stream_fn_with_model(model, route, api_key)
}

fn sanitize_http_host(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some((scheme, rest)) = trimmed.split_once("://") {
        let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
        let host_only =
            authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        return format!("{scheme}://{host_only}");
    }
    trimmed
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        .to_owned()
}

/// Build an OpenAI-compatible [`StreamFn`] scoped to one model route and credential.
pub(crate) fn openai_stream_fn_with_model(
    mut model: rpi_ai::Model,
    route: &ModelRoute,
    api_key: Option<String>,
) -> StreamFn {
    let configured_api_base = std::env::var("FLOWY_API_BASE_URL").ok();
    apply_flowy_tracing_headers(
        &mut model,
        route,
        configured_api_base.as_deref(),
    );
    tracing::debug!(
        target: "flowy.prompt",
        stage = "openai_stream_fn::build",
        provider = %route.provider,
        model = %route.model,
        base_url = %route.base_url,
        has_key = api_key.is_some(),
        "provider ready"
    );
    let provider =
        Arc::new(OpenAiCompletionsProvider::with_models_without_env_api_key(
            route.provider.clone(),
            api_key,
            http_client(),
            vec![model.clone()],
        ));
    rpi_agent::stream_fn(move |requested, context, options| {
        let started = std::time::Instant::now();
        let host = sanitize_http_host(&model.base_url);
        tracing::info!(
            target: "flowy.timeline",
            event = "llm_http_start",
            provider = %model.provider,
            model = %model.id,
            host = %host,
            "llm http stream request started"
        );
        let provider = Arc::clone(&provider);
        let mut model = model.clone();
        model.input.clone_from(&requested.input);
        let context = context.clone();
        let options = options.clone();
        let (mut producer, consumer) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        let cancel_token = producer.cancellation_token();
        tokio::spawn(async move {
            let mut inner = tokio::select! {
                () = cancel_token.cancelled() => {
                    let duration_ms =
                        u64::try_from(started.elapsed().as_millis())
                            .unwrap_or(u64::MAX);
                    tracing::info!(
                        target: "flowy.timeline",
                        event = "llm_http_end",
                        model = %model.id,
                        host = %host,
                        duration_ms,
                        first_event_ms = 0_u64,
                        events = 0_usize,
                        cancelled = true,
                        "llm http stream cancelled before response"
                    );
                    return;
                }
                stream = provider.stream_simple(&model, &context, &options) => stream,
            };
            let mut first_event_ms: Option<u64> = None;
            let mut event_count = 0_usize;
            loop {
                tokio::select! {
                    () = cancel_token.cancelled() => break,
                    maybe_event = inner.next() => {
                        let Some(event) = maybe_event else {
                            break;
                        };
                        if first_event_ms.is_none() {
                            first_event_ms = Some(
                                u64::try_from(started.elapsed().as_millis())
                                    .unwrap_or(u64::MAX),
                            );
                        }
                        event_count = event_count.saturating_add(1);
                        producer.push(event).await;
                    }
                }
            }
            drop(inner);
            let duration_ms = u64::try_from(started.elapsed().as_millis())
                .unwrap_or(u64::MAX);
            tracing::info!(
                target: "flowy.timeline",
                event = "llm_http_end",
                model = %model.id,
                host = %host,
                duration_ms,
                first_event_ms = first_event_ms.unwrap_or(0),
                events = event_count,
                cancelled = cancel_token.is_cancelled(),
                "llm http stream request ended"
            );
        });
        consumer
    })
}

struct StreamTelemetryGuard {
    collector: Arc<TurnTelemetryCollector>,
    flight_id: u64,
    turn_index: usize,
    turn_id: Option<String>,
    started_at_ms: u64,
    started: std::time::Instant,
    ttft_ms: Option<u64>,
    model_id: Option<String>,
    provider: Option<String>,
    request_id: Option<String>,
    cancel: CancelToken,
    producer_cancel: tokio_util::sync::CancellationToken,
    inner_eof: bool,
    finished: bool,
}

impl StreamTelemetryGuard {
    fn sync_message_metadata(&mut self, message: &AssistantMessage) {
        let model_id = message
            .response_model
            .as_deref()
            .and_then(|raw| {
                sanitize_telemetry_token(raw, MAX_TELEMETRY_IDENTIFIER_CHARS)
            })
            .or_else(|| {
                sanitize_telemetry_token(
                    &message.model,
                    MAX_TELEMETRY_IDENTIFIER_CHARS,
                )
            });
        let provider = sanitize_telemetry_token(
            &message.provider,
            MAX_TELEMETRY_IDENTIFIER_CHARS,
        );
        let request_id = message.response_id.as_deref().and_then(|raw| {
            sanitize_telemetry_token(raw, MAX_TELEMETRY_IDENTIFIER_CHARS)
        });
        if model_id.is_some() {
            self.model_id.clone_from(&model_id);
        }
        if provider.is_some() {
            self.provider.clone_from(&provider);
        }
        if request_id.is_some() {
            self.request_id.clone_from(&request_id);
        }
        self.collector.update_llm_metadata(
            self.flight_id,
            model_id,
            provider,
            request_id,
        );
    }

    fn record_first_token_if_needed(&mut self) {
        if self.ttft_ms.is_none() {
            let ttft = elapsed_ms(self.started);
            self.ttft_ms = Some(ttft);
            self.collector.mark_llm_ttft(self.flight_id, ttft);
        }
    }

    fn observe_event(&mut self, event: &AssistantMessageEvent) {
        match event {
            // `Start` fires immediately on HTTP 200 headers before the first
            // SSE token; record metadata only, NEVER `ttft_ms`.
            AssistantMessageEvent::Start { partial }
            | AssistantMessageEvent::TextEnd { partial, .. }
            | AssistantMessageEvent::ThinkingEnd { partial, .. }
            | AssistantMessageEvent::ToolCallEnd { partial, .. } => {
                self.sync_message_metadata(partial);
            }
            AssistantMessageEvent::TextStart { partial, .. }
            | AssistantMessageEvent::TextDelta { partial, .. }
            | AssistantMessageEvent::ThinkingStart { partial, .. }
            | AssistantMessageEvent::ThinkingDelta { partial, .. }
            | AssistantMessageEvent::ToolCallStart { partial, .. }
            | AssistantMessageEvent::ToolCallDelta { partial, .. } => {
                self.record_first_token_if_needed();
                self.sync_message_metadata(partial);
            }
            AssistantMessageEvent::Done { reason, message } => {
                self.sync_message_metadata(message);
                let aborted = self.cancel.is_cancelled()
                    || message.stop_reason == StopReason::Aborted;
                if !aborted {
                    self.record_first_token_if_needed();
                }
                let usage = normalize_rpi_usage(&message.usage);
                let record = InvocationTelemetryRecord {
                    kind: InvocationTelemetryKind::LlmCall,
                    status: if aborted {
                        InvocationTelemetryStatus::Aborted
                    } else {
                        InvocationTelemetryStatus::Ok
                    },
                    turn_index: self.turn_index,
                    turn_id: self.turn_id.clone(),
                    tool_call_id: None,
                    tool_name: None,
                    started_at_ms: self.started_at_ms,
                    duration_ms: Some(elapsed_ms(self.started)),
                    ttft_ms: self.ttft_ms,
                    model_id: self.model_id.clone(),
                    provider: self.provider.clone(),
                    request_id: self.request_id.clone(),
                    http_status: (!aborted).then_some(200),
                    error_code: aborted.then(|| "aborted".to_owned()),
                    stop_reason: Some(if aborted {
                        "aborted".to_owned()
                    } else {
                        reason.as_str().to_owned()
                    }),
                    input_tokens: usage.map(|u| u.total_input),
                    output_tokens: usage.map(|u| u.output),
                    cache_read_tokens: usage.and_then(|u| u.cache_read),
                    cache_write_tokens: usage.and_then(|u| u.cache_write),
                    is_sidecar: false,
                };
                self.collector.finish_llm_call(self.flight_id, record);
                self.finished = true;
            }
            AssistantMessageEvent::Error { reason, error } => {
                self.sync_message_metadata(error);
                let aborted = *reason == ErrorReason::Aborted
                    || error.stop_reason == StopReason::Aborted
                    || self.cancel.is_cancelled();
                let (http_status, error_code) = parse_provider_error_meta(
                    error.error_message.as_deref(),
                    aborted,
                );
                let usage = normalize_rpi_usage(&error.usage);
                let record = InvocationTelemetryRecord {
                    kind: InvocationTelemetryKind::LlmCall,
                    status: if aborted {
                        InvocationTelemetryStatus::Aborted
                    } else {
                        InvocationTelemetryStatus::Error
                    },
                    turn_index: self.turn_index,
                    turn_id: self.turn_id.clone(),
                    tool_call_id: None,
                    tool_name: None,
                    started_at_ms: self.started_at_ms,
                    duration_ms: Some(elapsed_ms(self.started)),
                    ttft_ms: self.ttft_ms,
                    model_id: self.model_id.clone(),
                    provider: self.provider.clone(),
                    request_id: self.request_id.clone(),
                    http_status,
                    error_code,
                    stop_reason: Some(if aborted {
                        "aborted".to_owned()
                    } else {
                        reason.as_str().to_owned()
                    }),
                    input_tokens: usage.map(|u| u.total_input),
                    output_tokens: usage.map(|u| u.output),
                    cache_read_tokens: usage.and_then(|u| u.cache_read),
                    cache_write_tokens: usage.and_then(|u| u.cache_write),
                    is_sidecar: false,
                };
                self.collector.finish_llm_call(self.flight_id, record);
                self.finished = true;
            }
        }
    }
}

impl Drop for StreamTelemetryGuard {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        let aborted = self.cancel.is_cancelled()
            || self.producer_cancel.is_cancelled()
            || !self.inner_eof;
        let record = InvocationTelemetryRecord {
            kind: InvocationTelemetryKind::LlmCall,
            status: if aborted {
                InvocationTelemetryStatus::Aborted
            } else {
                InvocationTelemetryStatus::Error
            },
            turn_index: self.turn_index,
            turn_id: self.turn_id.clone(),
            tool_call_id: None,
            tool_name: None,
            started_at_ms: self.started_at_ms,
            duration_ms: Some(elapsed_ms(self.started)),
            ttft_ms: self.ttft_ms,
            model_id: self.model_id.clone(),
            provider: self.provider.clone(),
            request_id: self.request_id.clone(),
            http_status: None,
            error_code: Some(if aborted {
                "aborted".to_owned()
            } else {
                "stream_eof".to_owned()
            }),
            stop_reason: Some(if aborted {
                "aborted".to_owned()
            } else {
                "error".to_owned()
            }),
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            is_sidecar: false,
        };
        self.collector.finish_llm_call(self.flight_id, record);
        self.finished = true;
    }
}

/// Wraps any [`StreamFn`] to record normalized LLM call telemetry (`ttft_ms`,
/// `duration_ms`, `OTel` token usage, error classification, and premature drop
/// abort handling) into `collector`.
pub(crate) fn instrument_stream_fn(
    inner: StreamFn,
    collector: Arc<TurnTelemetryCollector>,
    turn_index: usize,
    turn_id: Option<String>,
    cancel: CancelToken,
) -> StreamFn {
    rpi_agent::stream_fn(move |requested, context, options| {
        let started_at_ms = current_time_ms();
        let started = std::time::Instant::now();
        let fallback_model = sanitize_telemetry_token(
            &requested.id,
            MAX_TELEMETRY_IDENTIFIER_CHARS,
        );
        let fallback_provider = sanitize_telemetry_token(
            &requested.provider,
            MAX_TELEMETRY_IDENTIFIER_CHARS,
        );
        let flight_id = collector.begin_llm_call(
            fallback_model.clone(),
            fallback_provider.clone(),
            started_at_ms,
            started,
        );
        let mut inner_stream = inner(requested, context, options);
        let (producer, consumer) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        let producer_cancel = producer.cancellation_token();
        let turn_cancel = cancel.clone();
        let collector = Arc::clone(&collector);
        let turn_id = turn_id.clone();
        tokio::spawn(async move {
            // Keep `producer` declared before `guard` so `guard` drops FIRST
            // and finalizes telemetry before closing the consumer channel.
            let mut producer = producer;
            let mut guard = StreamTelemetryGuard {
                collector,
                flight_id,
                turn_index,
                turn_id,
                started_at_ms,
                started,
                ttft_ms: None,
                model_id: fallback_model,
                provider: fallback_provider,
                request_id: None,
                cancel: turn_cancel,
                producer_cancel: producer_cancel.clone(),
                inner_eof: false,
                finished: false,
            };
            loop {
                tokio::select! {
                    biased;
                    () = producer_cancel.cancelled() => break,
                    maybe_event = inner_stream.next() => {
                        let Some(event) = maybe_event else {
                            guard.inner_eof = true;
                            break;
                        };
                        guard.observe_event(&event);
                        let done = guard.finished;
                        if !producer.push(event).await || done {
                            break;
                        }
                    }
                }
            }
            drop(inner_stream);
            drop(guard);
            drop(producer);
        });
        consumer
    })
}

#[cfg(test)]
mod tests {
    use super::openai_stream_fn;
    use crate::loop_runner::ModelRoute;
    use rpi_ai::provider::Provider;
    use std::sync::Arc;

    fn route() -> ModelRoute {
        ModelRoute {
            provider: "flowy".into(),
            model: "AIPC-deepseek-v4-flash".into(),
            base_url: "https://example.invalid/claw/v1".into(),
            ..ModelRoute::default()
        }
    }

    #[test]
    fn stream_fn_uses_the_run_route_and_does_not_leak_the_key_into_the_model() {
        let stream = openai_stream_fn(&route(), Some("token".into()));
        let cloned = Arc::clone(&stream);
        let _clone: rpi_agent::StreamFn = cloned;
        // The model carries routing only; the credential stays in the provider.
        let model = route().rpi_model();
        assert_eq!(model.base_url, "https://example.invalid/claw/v1");
        assert_eq!(model.id, "AIPC-deepseek-v4-flash");
        assert!(!model.base_url.contains("token"));
    }

    #[test]
    fn provider_is_constructed_with_the_supplied_models() {
        let model = route().rpi_model();
        let provider =
            rpi_ai::providers::openai_completions::OpenAiCompletionsProvider::with_models_without_env_api_key(
                "flowy",
                Some("token".into()),
                super::http_client(),
                vec![model.clone()],
            );
        assert_eq!(provider.id(), "flowy");
        assert_eq!(provider.models().len(), 1);
        assert_eq!(provider.models()[0].base_url, model.base_url);
    }

    #[test]
    fn flowy_trusted_route_attaches_turn_and_session_headers_and_never_stream_debug()
     {
        let route = ModelRoute {
            provider: "flowy".into(),
            model: "AIPC-deepseek-v4-flash".into(),
            base_url: "https://server.flowyaipc.com/claw/v1".into(),
            turn_id: Some("550e8400-e29b-41d4-a716-446655440000".into()),
            session_id: Some("sess-42".into()),
            ..ModelRoute::default()
        };
        let mut model = route.rpi_model();
        model.headers = Some(std::collections::BTreeMap::from([
            ("X-Flowy-Stream-Debug".to_owned(), "1".to_owned()),
            ("x-flowy-turn-id".to_owned(), "stale-lowercase".to_owned()),
            ("x-flowy-session-id".to_owned(), "stale-sess".to_owned()),
        ]));
        super::apply_flowy_tracing_headers(&mut model, &route, None);
        let headers = model.headers.expect("flowy headers attached");
        assert_eq!(headers.len(), 2, "lowercase duplicates must be stripped");
        assert_eq!(
            headers.get(super::HEADER_FLOWY_TURN_ID).map(String::as_str),
            Some("550e8400-e29b-41d4-a716-446655440000")
        );
        assert_eq!(
            headers
                .get(super::HEADER_FLOWY_SESSION_ID)
                .map(String::as_str),
            Some("sess-42")
        );
        assert!(
            !headers
                .keys()
                .any(|k| k.eq_ignore_ascii_case("x-flowy-stream-debug")),
            "X-Flowy-Stream-Debug must never be enabled"
        );

        // Trusted Flowy route with turn_id == None must still strip pre-existing lowercase headers.
        let empty_trace_route = ModelRoute {
            turn_id: None,
            session_id: None,
            ..route
        };
        let mut model2 = empty_trace_route.rpi_model();
        model2.headers = Some(std::collections::BTreeMap::from([(
            "x-flowy-turn-id".to_owned(),
            "stale".to_owned(),
        )]));
        super::apply_flowy_tracing_headers(
            &mut model2,
            &empty_trace_route,
            None,
        );
        assert!(model2.headers.is_none());

        // Configured reverse-proxy subpath must allow matching segment prefix and reject sibling paths.
        assert!(super::is_trusted_flowy_origin(
            "https://proxy.corp.example/claw/v1",
            Some("https://proxy.corp.example/claw"),
        ));
        assert!(!super::is_trusted_flowy_origin(
            "https://proxy.corp.example/openai/v1",
            Some("https://proxy.corp.example/claw"),
        ));
        assert!(!super::is_trusted_flowy_origin(
            "https://proxy.corp.example/claw-evil/v1",
            Some("https://proxy.corp.example/claw"),
        ));
    }

    #[test]
    fn third_party_byok_and_untrusted_origins_receive_zero_flowy_headers() {
        let hostile_cases = [
            // Non-flowy / BYOK providers even if pointed at Flowy domain.
            ("openai", "https://api.openai.com/v1", None),
            ("anthropic", "https://api.anthropic.com/v1", None),
            ("deepseek", "https://server.flowyaipc.com/claw/v1", None),
            ("", "https://server.flowyaipc.com/claw/v1", None),
            // Provider claims "flowy" but targets untrusted / spoofed / plain-HTTP origins.
            ("flowy", "https://api.openai.com/v1", None),
            ("flowy", "https://flowyaipc.com.evil.example/claw/v1", None),
            ("flowy", "http://server.flowyaipc.com/claw/v1", None),
            (
                "flowy",
                "https://user:pass@server.flowyaipc.com/claw/v1",
                None,
            ),
            ("flowy", "http://127.0.0.1:19999/claw/v1", None),
            (
                "flowy",
                "http://127.0.0.1:19999/claw/v1",
                Some("http://127.0.0.1:18765/claw"),
            ),
        ];
        for (provider, base_url, configured) in hostile_cases {
            let route = ModelRoute {
                provider: provider.into(),
                model: "m".into(),
                base_url: base_url.into(),
                turn_id: Some("turn-secret-1".into()),
                session_id: Some("sess-secret-1".into()),
                ..ModelRoute::default()
            };
            let mut model = route.rpi_model();
            model.headers = Some(std::collections::BTreeMap::from([
                ("X-Flowy-Stream-Debug".to_owned(), "1".to_owned()),
                ("X-Flowy-Turn-Id".to_owned(), "stale".to_owned()),
            ]));
            super::apply_flowy_tracing_headers(&mut model, &route, configured);
            let has_any_flowy = model.headers.as_ref().is_some_and(|map| {
                map.keys()
                    .any(|k| k.to_ascii_lowercase().starts_with("x-flowy-"))
            });
            assert!(
                !has_any_flowy,
                "provider={provider} base_url={base_url} must carry ZERO X-Flowy-* headers: {:?}",
                model.headers
            );
        }
    }

    #[tokio::test]
    async fn wire_http_request_sends_flowy_headers_only_for_trusted_flowy_route()
     {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let captured = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let captured_server = Arc::clone(&captured);
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut buf = [0_u8; 8192];
                let n = stream.read(&mut buf).unwrap_or(0);
                let raw = String::from_utf8_lossy(&buf[..n]).into_owned();
                captured_server.lock().expect("lock").push(raw);
                let body = "data: [DONE]\n\n";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let origin = format!("http://{addr}/claw");
        let base_url = format!("{origin}/v1");

        // 1. Trusted Flowy route -> both X-Flowy-Turn-Id and X-Flowy-Session-Id on wire, never X-Flowy-Stream-Debug.
        let flowy_route = ModelRoute {
            provider: "flowy".into(),
            model: "AIPC-test".into(),
            base_url: base_url.clone(),
            turn_id: Some("turn-wire-123".into()),
            session_id: Some("sess-wire-456".into()),
            ..ModelRoute::default()
        };
        let mut flowy_model = flowy_route.rpi_model();
        super::apply_flowy_tracing_headers(
            &mut flowy_model,
            &flowy_route,
            Some(&origin),
        );
        let provider = rpi_ai::providers::openai_completions::OpenAiCompletionsProvider::with_models_without_env_api_key(
            "flowy",
            Some("jwt-token".into()),
            super::http_client(),
            vec![flowy_model.clone()],
        );
        let ctx = rpi_ai::types::Context {
            system_prompt: None,
            messages: vec![],
            tools: Vec::new(),
        };
        let mut stream = provider
            .stream_simple(
                &flowy_model,
                &ctx,
                &rpi_ai::provider::SimpleStreamOptions::default(),
            )
            .await;
        while stream.next().await.is_some() {}

        // 2. Third-party BYOK route pointing at the same loopback server -> ZERO X-Flowy-* headers on wire.
        let byok_route = ModelRoute {
            provider: "openai".into(),
            model: "gpt-4.1".into(),
            base_url,
            turn_id: Some("turn-must-not-leak".into()),
            session_id: Some("sess-must-not-leak".into()),
            ..ModelRoute::default()
        };
        let mut byok_model = byok_route.rpi_model();
        super::apply_flowy_tracing_headers(
            &mut byok_model,
            &byok_route,
            Some(&origin),
        );
        let byok_provider = rpi_ai::providers::openai_completions::OpenAiCompletionsProvider::with_models_without_env_api_key(
            "openai",
            Some("sk-third-party".into()),
            super::http_client(),
            vec![byok_model.clone()],
        );
        let mut stream2 = byok_provider
            .stream_simple(
                &byok_model,
                &ctx,
                &rpi_ai::provider::SimpleStreamOptions::default(),
            )
            .await;
        while stream2.next().await.is_some() {}

        server.join().expect("server thread");
        let requests = captured.lock().expect("lock").clone();
        assert_eq!(requests.len(), 2);

        let flowy_req = requests[0].to_ascii_lowercase();
        assert!(
            flowy_req.contains("x-flowy-turn-id: turn-wire-123"),
            "missing X-Flowy-Turn-Id on wire:\n{}",
            requests[0]
        );
        assert!(
            flowy_req.contains("x-flowy-session-id: sess-wire-456"),
            "missing X-Flowy-Session-Id on wire:\n{}",
            requests[0]
        );
        assert!(
            !flowy_req.contains("x-flowy-stream-debug"),
            "X-Flowy-Stream-Debug leaked on wire:\n{}",
            requests[0]
        );

        let byok_req = requests[1].to_ascii_lowercase();
        assert!(
            !byok_req.contains("x-flowy-"),
            "BYOK request leaked X-Flowy-* header:\n{}",
            requests[1]
        );
    }

    #[tokio::test]
    async fn cross_origin_307_redirect_never_leaks_flowy_headers() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::{AtomicBool, Ordering};

        let origin_listener =
            TcpListener::bind("127.0.0.1:0").expect("bind origin");
        let target_listener =
            TcpListener::bind("127.0.0.1:0").expect("bind redirect target");
        let origin_addr = origin_listener.local_addr().expect("origin addr");
        let target_addr = target_listener.local_addr().expect("target addr");
        target_listener
            .set_nonblocking(true)
            .expect("target nonblocking");

        let target_hit = Arc::new(AtomicBool::new(false));
        let target_received =
            Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let target_done = Arc::new(AtomicBool::new(false));
        let target_hit_srv = Arc::clone(&target_hit);
        let target_received_srv = Arc::clone(&target_received);
        let target_done_srv = Arc::clone(&target_done);

        let target_server = std::thread::spawn(move || {
            while !target_done_srv.load(Ordering::Acquire) {
                match target_listener.accept() {
                    Ok((mut stream, _)) => {
                        target_hit_srv.store(true, Ordering::Release);
                        let mut buf = [0_u8; 4096];
                        let n = stream.read(&mut buf).unwrap_or(0);
                        let raw =
                            String::from_utf8_lossy(&buf[..n]).into_owned();
                        target_received_srv.lock().expect("lock").push(raw);
                        let body = "data: [DONE]\n\n";
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(resp.as_bytes());
                    }
                    Err(err)
                        if err.kind() == std::io::ErrorKind::WouldBlock =>
                    {
                        std::thread::sleep(std::time::Duration::from_millis(
                            10,
                        ));
                    }
                    Err(_) => break,
                }
            }
        });

        let origin_server = std::thread::spawn(move || {
            let (mut stream, _) = origin_listener.accept().expect("accept");
            let mut buf = [0_u8; 4096];
            let _ = stream.read(&mut buf);
            let resp = format!(
                "HTTP/1.1 307 Temporary Redirect\r\nLocation: http://{target_addr}/v1/chat/completions\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.write_all(resp.as_bytes());
        });

        let origin = format!("http://{origin_addr}/claw");
        let route = ModelRoute {
            provider: "flowy".into(),
            model: "AIPC-test".into(),
            base_url: format!("{origin}/v1"),
            turn_id: Some("turn-redir-secret".into()),
            session_id: Some("sess-redir-secret".into()),
            ..ModelRoute::default()
        };
        let mut model = route.rpi_model();
        super::apply_flowy_tracing_headers(&mut model, &route, Some(&origin));
        let provider = rpi_ai::providers::openai_completions::OpenAiCompletionsProvider::with_models_without_env_api_key(
            "flowy",
            Some("jwt-token".into()),
            super::http_client(),
            vec![model.clone()],
        );
        let ctx = rpi_ai::types::Context {
            system_prompt: None,
            messages: vec![],
            tools: Vec::new(),
        };
        let opts = rpi_ai::provider::SimpleStreamOptions {
            max_retries: Some(0),
            ..Default::default()
        };
        let mut stream = provider.stream_simple(&model, &ctx, &opts).await;
        while stream.next().await.is_some() {}

        origin_server.join().expect("origin server");
        std::thread::sleep(std::time::Duration::from_millis(50));
        target_done.store(true, Ordering::Release);
        target_server.join().expect("target server");

        let leaked = target_received.lock().expect("lock").clone();
        assert!(
            !target_hit.load(Ordering::Acquire),
            "redirect target must never receive redirected Flowy request: {leaked:?}"
        );
        assert_eq!(leaked.len(), 0);
    }
}
