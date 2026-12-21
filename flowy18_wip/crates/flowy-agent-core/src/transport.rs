//! OpenAI-compatible streaming transport for the pi loop.
//!
//! Wraps pi-ai's `OpenAiCompletionsProvider` and hands the agent loop a
//! synchronous [`StreamFn`]: the provider stream is driven on a task and its
//! events are forwarded into the loop's consumer stream. Failures stay encoded
//! as terminal stream events, never as a panic.

use std::collections::BTreeMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use rpi_agent::StreamFn;
use rpi_ai::provider::Provider;
use rpi_ai::providers::openai_completions::OpenAiCompletionsProvider;
use rpi_ai::types::{
    Api, AssistantMessage, AssistantMessageEvent, Content, DoneReason,
    ErrorReason, StopReason,
};

use crate::loop_runner::ModelRoute;

pub mod isolated_oneshot;
pub mod openai_provider;
mod provider_errors;
mod provider_stream_bridge;
pub mod read_delegate;
mod stream_telemetry;

#[doc(hidden)]
pub use isolated_oneshot::send_isolated_oneshot_with_post_gate_hook;
pub use isolated_oneshot::{
    IsolatedOneShotError, IsolatedOneShotReply, IsolatedOneShotRequest,
    send_isolated_oneshot,
};
pub use openai_provider::{
    OpenAiModelProvider, TRUNCATED_TOOL_CALL_ARGS_CODE,
    adapt_assistant_event_stream, guard_truncated_tool_calls,
};
pub use provider_errors::{
    map_assistant_error_to_provider_error, parse_retry_after_ms,
};
pub use provider_stream_bridge::{
    model_provider_stream_fn, run_turn_with_provider,
};
pub(crate) use stream_telemetry::instrument_stream_fn;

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

/// Supply exactly one original invocation to the tool loop. All later
/// steps (including retries) use the regular provider.
pub(crate) fn resume_shell_once(
    inner: StreamFn,
    call: crate::ApprovedShellCall,
    id: String,
) -> StreamFn {
    let pending = Mutex::new(Some(rpi_ai::types::ToolCall {
        kind: rpi_ai::types::ToolCallType,
        id,
        name: call.tool_name,
        arguments: call.arguments,
        thought_signature: None,
        namespace: None,
        recorded: None,
    }));
    rpi_agent::stream_fn(move |model, context, options| {
        let call = pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
        let Some(call) = call else {
            return inner(model, context, options);
        };
        let mut message = AssistantMessage::empty(
            Api::OpenaiCompletions,
            "flowy",
            model.id.clone(),
            0,
        );
        message.content = vec![Content::ToolCall(call)];
        message.stop_reason = StopReason::ToolUse;
        let (mut producer, consumer) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        tokio::spawn(async move {
            producer
                .push(AssistantMessageEvent::Start {
                    partial: Arc::new(message.clone()),
                })
                .await;
            producer
                .push(AssistantMessageEvent::Done {
                    reason: DoneReason::ToolUse,
                    message,
                })
                .await;
        });
        consumer
    })
}

const LLM_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// Keep below common VPN/NAT idle teardown thresholds (60–90s) so pooled
/// cross-ocean connections are not silently dropped mid-idle.
const LLM_POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(45);
const LLM_TCP_KEEPALIVE: Duration = Duration::from_secs(30);
const LLM_PREWARM_TIMEOUT: Duration = Duration::from_secs(5);
const LLM_PREWARM_COOLDOWN: Duration = Duration::from_secs(35);

struct CachedHttpClient {
    proxy_fingerprint: String,
    client: reqwest::Client,
}

static SHARED_HTTP_CLIENT: LazyLock<Mutex<Option<CachedHttpClient>>> =
    LazyLock::new(|| Mutex::new(None));

static PREWARM_LAST_ATTEMPT: LazyLock<
    Mutex<BTreeMap<(String, String), Instant>>,
> = LazyLock::new(|| Mutex::new(BTreeMap::new()));

fn http_client_builder() -> reqwest::ClientBuilder {
    // pi's provider already applies its own request timeout (600s) and stream
    // idle timeout (300s); do not add a shorter blanket timeout here or long
    // streaming turns get cut off. Disable automatic HTTP redirects so a
    // 301/302/307/308 response from a gateway or proxy can never forward
    // custom `X-Flowy-*` headers to an untrusted cross-origin or HTTP target.
    flowy_net::configure_async(
        reqwest::Client::builder()
            .connect_timeout(LLM_CONNECT_TIMEOUT)
            .pool_idle_timeout(LLM_POOL_IDLE_TIMEOUT)
            .tcp_keepalive(LLM_TCP_KEEPALIVE)
            .redirect(reqwest::redirect::Policy::none()),
    )
}

fn http_client_for_fingerprint(
    fingerprint: &str,
) -> Result<(reqwest::Client, &'static str), reqwest::Error> {
    let mut guard = SHARED_HTTP_CLIENT
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(cached) = guard.as_ref()
        && cached.proxy_fingerprint == fingerprint
    {
        tracing::debug!(
            target: "flowy.timeline",
            event = "llm_http_pool_hit",
            proxy_fp = %fingerprint,
            "reusing pooled llm http client"
        );
        return Ok((cached.client.clone(), "hit"));
    }
    let reason = if guard.is_some() {
        "proxy_changed"
    } else {
        "cold"
    };
    let client = http_client_builder().build()?;
    *guard = Some(CachedHttpClient {
        proxy_fingerprint: fingerprint.to_owned(),
        client: client.clone(),
    });
    drop(guard);
    tracing::info!(
        target: "flowy.timeline",
        event = "llm_http_pool_rebuild",
        reason,
        proxy_fp = %fingerprint,
        pool_idle_timeout_secs = LLM_POOL_IDLE_TIMEOUT.as_secs(),
        tcp_keepalive_secs = LLM_TCP_KEEPALIVE.as_secs(),
        "rebuilt pooled llm http client"
    );
    Ok((client, reason))
}

fn http_client() -> Result<(reqwest::Client, String), reqwest::Error> {
    let fingerprint = flowy_net::effective_proxy_fingerprint();
    let (client, _) = http_client_for_fingerprint(&fingerprint)?;
    Ok((client, fingerprint))
}

/// Normalize a `base_url` to `https://host[:port]/` if it is a remote HTTPS
/// endpoint eligible for TLS connection prewarming. Returns `None` for plain
/// HTTP, loopback, and RFC 2606 reserved test domains so unit/mock servers are
/// never disturbed by background `HEAD` probes.
fn prewarm_eligible_origin(base_url: &str) -> Option<String> {
    let parsed = reqwest::Url::parse(base_url.trim()).ok()?;
    if parsed.scheme() != "https" {
        return None;
    }
    let host = parsed.host_str()?.to_ascii_lowercase();
    let is_reserved_tld = host.rsplit_once('.').is_some_and(|(_, tld)| {
        matches!(tld, "localhost" | "invalid" | "test" | "example")
    });
    if host == "localhost"
        || host == "127.0.0.1"
        || host == "::1"
        || host == "0.0.0.0"
        || host.starts_with("127.")
        || is_reserved_tld
    {
        return None;
    }
    let origin = parsed.port().map_or_else(
        || format!("https://{host}/"),
        |port| format!("https://{host}:{port}/"),
    );
    Some(origin)
}

/// Best-effort TLS/connection prewarm for an LLM gateway origin.
///
/// Shares the proxy-aware pooled [`reqwest::Client`] so the subsequent
/// `/chat/completions` turn skips cold TCP+TLS handshakes. Sends a lightweight
/// `HEAD` to the origin root (zero LLM tokens), throttled per
/// `(proxy_fingerprint, origin)` by [`LLM_PREWARM_COOLDOWN`]. Never panics and
/// silently returns `false` on network failure.
pub async fn prewarm_llm_origin(base_url: &str) -> bool {
    let Some(origin) = prewarm_eligible_origin(base_url) else {
        return false;
    };
    let proxy_fp = flowy_net::effective_proxy_fingerprint();
    let key = (proxy_fp.clone(), origin.clone());
    let now = Instant::now();
    {
        let mut last = PREWARM_LAST_ATTEMPT
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(prev) = last.get(&key)
            && now.duration_since(*prev) < LLM_PREWARM_COOLDOWN
        {
            tracing::debug!(
                target: "flowy.timeline",
                event = "llm_prewarm_skipped",
                host = %origin,
                proxy_fp = %proxy_fp,
                reason = "cooldown",
                "skipped llm origin prewarm inside cooldown window"
            );
            return false;
        }
        last.insert(key, now);
    }

    let Ok((client, _)) = http_client_for_fingerprint(&proxy_fp) else {
        return false;
    };
    let started = Instant::now();
    tracing::debug!(
        target: "flowy.timeline",
        event = "llm_prewarm_start",
        host = %origin,
        proxy_fp = %proxy_fp,
        "starting llm origin tls prewarm"
    );
    match client
        .head(&origin)
        .timeout(LLM_PREWARM_TIMEOUT)
        .send()
        .await
    {
        Ok(resp) => {
            let status = resp.status().as_u16();
            // Drain/drop response so the underlying connection returns to the pool.
            drop(resp);
            let duration_ms = u64::try_from(started.elapsed().as_millis())
                .unwrap_or(u64::MAX);
            tracing::info!(
                target: "flowy.timeline",
                event = "llm_prewarm_end",
                host = %origin,
                proxy_fp = %proxy_fp,
                duration_ms,
                status,
                ok = true,
                "llm origin tls prewarm completed"
            );
            true
        }
        Err(error) => {
            let duration_ms = u64::try_from(started.elapsed().as_millis())
                .unwrap_or(u64::MAX);
            tracing::info!(
                target: "flowy.timeline",
                event = "llm_prewarm_end",
                host = %origin,
                proxy_fp = %proxy_fp,
                duration_ms,
                status = 0_u16,
                ok = false,
                error = %error,
                "llm origin tls prewarm failed"
            );
            false
        }
    }
}

fn client_init_error_stream_fn(
    model: rpi_ai::Model,
    error_message: String,
) -> StreamFn {
    rpi_agent::stream_fn(move |_, _, _| {
        let mut message = AssistantMessage::empty(
            model.api.clone(),
            model.provider.clone(),
            model.id.clone(),
            0,
        );
        message.stop_reason = StopReason::Error;
        message.error_message = Some(error_message.clone());
        let (mut producer, consumer) =
            rpi_ai::event_stream::create_assistant_message_event_stream();
        tokio::spawn(async move {
            producer
                .push(AssistantMessageEvent::Error {
                    reason: ErrorReason::Error,
                    error: message,
                })
                .await;
        });
        consumer
    })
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
    let (client, proxy_fp) = match http_client() {
        Ok(result) => result,
        Err(error) => {
            tracing::error!(
                target: "flowy.prompt",
                stage = "openai_stream_fn::http_client",
                %error,
                "failed to build HTTP client"
            );
            return client_init_error_stream_fn(
                model,
                format!("HTTP client initialization failed: {error}"),
            );
        }
    };
    let provider =
        Arc::new(OpenAiCompletionsProvider::with_models_without_env_api_key(
            route.provider.clone(),
            api_key,
            client,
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
            proxy_fp = %proxy_fp,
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
                        reasoning_events = 0_usize,
                        text_events = 0_usize,
                        cancelled = true,
                        "llm http stream cancelled before response"
                    );
                    return;
                }
                stream = provider.stream_simple(&model, &context, &options) => stream,
            };
            let mut first_event_ms: Option<u64> = None;
            let mut event_count = 0_usize;
            let mut reasoning_events = 0_usize;
            let mut text_events = 0_usize;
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
                        match &event {
                            AssistantMessageEvent::ThinkingDelta { .. } => {
                                reasoning_events =
                                    reasoning_events.saturating_add(1);
                            }
                            AssistantMessageEvent::TextDelta { .. } => {
                                text_events = text_events.saturating_add(1);
                            }
                            _ => {}
                        }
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
                reasoning_events,
                text_events,
                cancelled = cancel_token.is_cancelled(),
                "llm http stream request ended"
            );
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
                super::http_client().expect("build flowy HTTP client").0,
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
            super::http_client_builder()
                .no_proxy()
                .build()
                .expect("build flowy HTTP client"),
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
            super::http_client_builder()
                .no_proxy()
                .build()
                .expect("build flowy HTTP client"),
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
            super::http_client_builder()
                .no_proxy()
                .build()
                .expect("build flowy HTTP client"),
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

    #[tokio::test]
    async fn client_init_error_stream_fn_emits_terminal_error_without_panicking()
     {
        let model = route().rpi_model();
        let stream_fn = super::client_init_error_stream_fn(
            model.clone(),
            "HTTP client initialization failed: synthetic".to_owned(),
        );
        let ctx = rpi_ai::types::Context {
            system_prompt: None,
            messages: vec![],
            tools: Vec::new(),
        };
        let mut stream = stream_fn(
            &model,
            &ctx,
            &rpi_ai::provider::SimpleStreamOptions::default(),
        );
        let mut saw_error = false;
        while let Some(event) = stream.next().await {
            if let rpi_ai::types::AssistantMessageEvent::Error {
                reason,
                error,
            } = event
            {
                assert_eq!(reason, rpi_ai::types::ErrorReason::Error);
                assert_eq!(error.stop_reason, rpi_ai::types::StopReason::Error);
                assert_eq!(
                    error.error_message.as_deref(),
                    Some("HTTP client initialization failed: synthetic")
                );
                saw_error = true;
            }
        }
        assert!(saw_error, "expected terminal AssistantMessageEvent::Error");
    }

    /// Captures the JSON body the gateway receives for each business intent,
    /// mirroring how `turn_executor` maps `route.thinking` to the stream options.
    #[tokio::test]
    async fn wire_body_carries_thinking_switch_only_for_declared_intent() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        const CASES: usize = 3;
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let captured = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let captured_server = Arc::clone(&captured);
        let server = std::thread::spawn(move || {
            for _ in 0..CASES {
                let (mut stream, _) = listener.accept().expect("accept");
                let mut buf = [0_u8; 16384];
                let n = stream.read(&mut buf).unwrap_or(0);
                captured_server
                    .lock()
                    .expect("lock")
                    .push(String::from_utf8_lossy(&buf[..n]).into_owned());
                let body = "data: [DONE]\n\n";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let base_url = format!("http://{addr}/claw/v1");
        // (business intent, expected wire fragment checks)
        let cases = [
            // Router: enabled at low effort.
            Some(rpi_ai::types::ThinkingLevel::Low),
            // Title sidecar: explicitly disabled.
            Some(rpi_ai::types::ThinkingLevel::Off),
            // Worker / verify: no intent, endpoint default untouched.
            None,
        ];
        for intent in cases {
            let route = ModelRoute {
                provider: "flowy".into(),
                model: "AIPC-test".into(),
                base_url: base_url.clone(),
                max_tokens: 1024,
                thinking: intent,
                thinking_wire: Some(
                    rpi_ai::model::OpenaiThinkingFormat::Deepseek,
                ),
                ..ModelRoute::default()
            };
            let model = route.rpi_model();
            let provider = rpi_ai::providers::openai_completions::OpenAiCompletionsProvider::with_models_without_env_api_key(
                "flowy",
                Some("jwt-token".into()),
                super::http_client_builder()
                    .no_proxy()
                    .build()
                    .expect("build HTTP client"),
                vec![model.clone()],
            );
            let ctx = rpi_ai::types::Context {
                system_prompt: None,
                messages: vec![rpi_ai::types::Message::User(
                    rpi_ai::types::UserMessage::new("hi", 0),
                )],
                tools: Vec::new(),
            };
            // Same mapping as `turn_executor`: Off means no reasoning option.
            let reasoning = intent
                .filter(|level| *level != rpi_ai::types::ThinkingLevel::Off);
            let opts = rpi_ai::provider::SimpleStreamOptions {
                reasoning,
                ..rpi_ai::provider::SimpleStreamOptions::default()
            };
            let mut stream = provider.stream_simple(&model, &ctx, &opts).await;
            while stream.next().await.is_some() {}
        }
        server.join().expect("server thread");

        let requests = captured.lock().expect("lock").clone();
        assert_eq!(requests.len(), CASES);
        let bodies: Vec<serde_json::Value> = requests
            .iter()
            .map(|raw| {
                let json = raw
                    .split("\r\n\r\n")
                    .nth(1)
                    .expect("request body")
                    .trim_end_matches('\0');
                serde_json::from_str(json).expect("json body")
            })
            .collect();

        // Router: thinking enabled, effort low, max_tokens kept (not max_completion_tokens).
        assert_eq!(bodies[0]["thinking"]["type"], "enabled");
        assert_eq!(bodies[0]["reasoning_effort"], "low");
        assert_eq!(bodies[0]["max_tokens"], 1024);
        assert!(bodies[0].get("max_completion_tokens").is_none());

        // Title: thinking explicitly disabled, no effort field.
        assert_eq!(bodies[1]["thinking"]["type"], "disabled");
        assert!(bodies[1].get("reasoning_effort").is_none());

        // No intent: neither switch nor effort is sent.
        assert!(bodies[2].get("thinking").is_none());
        assert!(bodies[2].get("reasoning_effort").is_none());
        assert_eq!(bodies[2]["max_tokens"], 1024);
    }

    #[test]
    fn thinking_switch_is_sent_only_when_intent_and_wire_are_both_set() {
        // No business intent: endpoint default, no switch and no reasoning flag.
        let untouched = route().rpi_model();
        assert!(untouched.compat.is_none());
        assert!(!untouched.reasoning);

        // Intent without a wire dialect (BYOK): still no switch.
        let mut byok = route();
        byok.thinking = Some(rpi_ai::types::ThinkingLevel::Off);
        let byok_model = byok.rpi_model();
        assert!(byok_model.compat.is_none());
        assert!(!byok_model.reasoning);

        // Intent plus Deepseek-style wire: reasoning-capable, max_tokens pinned.
        let mut flowy = route();
        flowy.thinking = Some(rpi_ai::types::ThinkingLevel::Low);
        flowy.thinking_wire =
            Some(rpi_ai::model::OpenaiThinkingFormat::Deepseek);
        let flowy_model = flowy.rpi_model();
        assert!(flowy_model.reasoning);
        let compat = match flowy_model.compat {
            Some(
                rpi_ai::model::StreamingProtocolCompat::OpenaiCompletions(c),
            ) => c,
            other => panic!("expected OpenaiCompletions compat, got {other:?}"),
        };
        assert_eq!(
            compat.thinking_format,
            Some(rpi_ai::model::OpenaiThinkingFormat::Deepseek)
        );
        assert_eq!(
            compat.max_tokens_field,
            Some(rpi_ai::model::MaxTokensField::MaxTokens)
        );
    }

    #[test]
    fn http_client_pool_reuses_same_fingerprint_and_rebuilds_on_proxy_change() {
        let (_, first_state) =
            super::http_client_for_fingerprint("test:fp-alpha")
                .expect("first build");
        assert!(matches!(first_state, "cold" | "proxy_changed"));

        let (_, second_state) =
            super::http_client_for_fingerprint("test:fp-alpha")
                .expect("reuse same fingerprint");
        assert_eq!(second_state, "hit");

        let (_, third_state) =
            super::http_client_for_fingerprint("test:fp-beta")
                .expect("rebuild on proxy change");
        assert_eq!(third_state, "proxy_changed");

        let (_, fourth_state) =
            super::http_client_for_fingerprint("test:fp-beta")
                .expect("reuse new fingerprint");
        assert_eq!(fourth_state, "hit");
    }

    #[test]
    fn prewarm_eligible_origin_filters_non_https_loopback_and_test_domains() {
        assert_eq!(
            super::prewarm_eligible_origin(
                "https://server.flowyaipc.com/claw/v1"
            ),
            Some("https://server.flowyaipc.com/".to_owned())
        );
        assert_eq!(
            super::prewarm_eligible_origin(
                "https://SERVER.FLOWYAIPC.COM:8443/claw/v1"
            ),
            Some("https://server.flowyaipc.com:8443/".to_owned())
        );
        assert_eq!(
            super::prewarm_eligible_origin("http://server.flowyaipc.com/v1"),
            None
        );
        assert_eq!(
            super::prewarm_eligible_origin("https://127.0.0.1:8080/v1"),
            None
        );
        assert_eq!(
            super::prewarm_eligible_origin("https://localhost/v1"),
            None
        );
        assert_eq!(
            super::prewarm_eligible_origin("https://example.invalid/claw/v1"),
            None
        );
    }
}
