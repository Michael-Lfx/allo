//! Transport for a two-request, isolated section check. The host supplies
//! the live authority proof, a per-route semaphore and the read-only tool.
//! Never publish a child event, provider diagnostic or transcript to the host.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use rpi_agent::events::BroadcastEmitter;
use rpi_ai::event_stream::create_assistant_message_event_stream_with_cancellation;
use rpi_ai::provider::{CacheRetention, Provider, SimpleStreamOptions};
use rpi_ai::providers::openai_completions::OpenAiCompletionsProvider;
use rpi_ai::types::{
    AssistantMessage, AssistantMessageEvent as Event, Content, Context,
    DoneReason, ErrorReason, Message, StopReason, Usage, UserContent,
};
use tokio::sync::{Mutex, OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;

use crate::loop_runner::{
    LoopOutcome, ModelRoute, TurnRequest, run_ephemeral_read_turn,
};
use crate::tools::ToolRegistry;
use crate::types::{ContentBlock, ToolRunContext};

const SECTION: &str = "read_section";
const WINDOW: u64 = 8192;

#[derive(Default)]
pub struct ReadRun {
    pub answer: Option<String>,
    pub requests: u32,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub unknown_usage: u32,
}

impl std::fmt::Debug for ReadRun {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReadRun")
            .field("has_answer", &self.answer.is_some())
            .field("requests", &self.requests)
            .field("input_tokens", &self.input_tokens)
            .field("output_tokens", &self.output_tokens)
            .field("unknown_usage", &self.unknown_usage)
            .finish_non_exhaustive()
    }
}

/// Shared route counters. No request, tool or provider content is recorded.
#[derive(Default, Debug)]
pub struct Meter {
    active: AtomicUsize,
    waiting: AtomicUsize,
    requests: AtomicU64,
    completions: AtomicU64,
    unknown: AtomicU64,
    input: AtomicU64,
    output: AtomicU64,
    #[cfg(test)]
    received_delta: tokio::sync::Notify,
    #[cfg(test)]
    cleaning: tokio::sync::Notify,
}

impl Meter {
    /// Provider Done events, including tool-call replies. This is independent
    /// of whether the answer satisfied the host's publication checks.
    pub fn completions(&self) -> u64 {
        self.completions.load(Ordering::SeqCst)
    }

    /// Reported input (including caches) and output, even if the host
    /// drops a later turn. Missing usage remains a separate unknown charge.
    pub fn tokens(&self) -> (u64, u64) {
        (
            self.input.load(Ordering::SeqCst),
            self.output.load(Ordering::SeqCst),
        )
    }

    /// Active streams, queued streams, provider attempts and attempts
    /// without confirmed usage (including interrupted or pending streams).
    pub fn stats(&self) -> (usize, usize, u64, u64) {
        (
            self.active.load(Ordering::SeqCst),
            self.waiting.load(Ordering::SeqCst),
            self.requests.load(Ordering::SeqCst),
            self.unknown.load(Ordering::SeqCst),
        )
    }
}

struct Count<'a>(&'a AtomicUsize);

impl<'a> Count<'a> {
    fn enter(value: &'a AtomicUsize) -> Self {
        value.fetch_add(1, Ordering::SeqCst);
        Self(value)
    }
}

impl Drop for Count<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

// The provider spawns its own producer without exposing a JoinHandle.
// Keep the permit inside the blocking job, beyond the producing runtime's
// shutdown. Dropping the async waiter must not detach the permit from it.
async fn isolated<T: Send + 'static>(
    permit: OwnedSemaphorePermit,
    meter: Arc<Meter>,
    work: impl Future<Output = T> + Send + 'static,
) -> Option<T> {
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let _active = Count::enter(&meter.active);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .ok()?;
        let result = runtime.block_on(work);
        #[cfg(test)]
        meter.cleaning.notify_one();
        drop(runtime);
        Some(result)
    })
    .await
    .ok()
    .flatten()
}

fn loopback(url: &reqwest::Url) -> bool {
    url.host_str().is_some_and(|host| {
        host.trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback())
    })
}

fn allowed(route: &ModelRoute) -> bool {
    let Ok(url) = reqwest::Url::parse(&route.base_url) else {
        return false;
    };
    url.host_str().is_some()
        && (url.scheme() == "https"
            || (url.scheme() == "http" && loopback(&url)))
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && !route.provider.trim().is_empty()
        && !route.model.trim().is_empty()
        && route.session_id.is_none()
        && route.turn_id.is_none()
        && !route.supports_vision
        && route.context_window >= WINDOW
        && (1..=512).contains(&route.max_tokens)
}

fn valid_context(ctx: &Context, attempt: u32, model: &rpi_ai::Model) -> bool {
    // Reserve a fixed envelope in addition to the serialized messages,
    // escaped tool output, model name, schema and final-turn instructions.
    if !matches!(ctx.tools.as_slice(), [tool] if tool.name == SECTION)
        || !serde_json::to_vec(&(ctx, &model.id))
            .is_ok_and(|v| v.len() as u64 <= WINDOW - model.max_tokens - 512)
    {
        return false;
    }
    let mut calls = ctx.messages.iter().filter(|message| match message {
        Message::User(user) => {
            matches!(&user.content, UserContent::Blocks(blocks)
            if blocks.iter().any(|b| !matches!(b, Content::Text(_))))
        }
        _ => true,
    });
    match (attempt, calls.next(), calls.next(), calls.next()) {
        (0, None, None, None) => true,
        (
            1,
            Some(Message::Assistant(assistant)),
            Some(Message::ToolResult(result)),
            None,
        ) => {
            !result.is_error
                && result.tool_name == SECTION
                && result
                    .details
                    .as_ref()
                    .is_none_or(serde_json::Value::is_null)
                && matches!(assistant.content.as_slice(), [Content::ToolCall(call)]
                    if call.name == SECTION && call.id == result.tool_call_id)
                && matches!(result.content.as_slice(), [Content::Text(text)]
                    if !text.text.is_empty() && text.text.len() <= 2048)
        }
        _ => false,
    }
}

fn terminal(event: &Event, attempt: u32, args: &str, limit: u64) -> bool {
    let Event::Done { reason, message } = event else {
        return false;
    };
    if message.error_message.is_some() || message.deferred.is_some() {
        return false;
    }
    match (attempt, reason, message.content.as_slice()) {
        (1, DoneReason::ToolUse, [Content::ToolCall(call)]) => {
            call.name == SECTION && !call.id.trim().is_empty() && call.id.len() <= 128
                && call.recorded.is_none()
                && call.arguments.as_object().is_some_and(serde_json::Map::is_empty)
                // The provider recovers partial JSON. Check the original
                // argument fragments before authorizing any tool execution.
                && serde_json::from_str::<serde_json::Value>(args).is_ok_and(|value| value == call.arguments)
        }
        (2, DoneReason::Stop, [Content::Text(text)]) => {
            !text.text.trim().is_empty() && text.text.len() as u64 <= limit * 4
        }
        _ => false,
    }
}

impl ReadRun {
    fn account(
        &mut self,
        meter: &Meter,
        usage: &Usage,
        limit: u64,
        complete: bool,
    ) -> bool {
        let Ok(input) = u64::try_from(usage.input)
            .and_then(|n| {
                u64::try_from(usage.cache_read).map(|r| n.saturating_add(r))
            })
            .and_then(|n| {
                u64::try_from(usage.cache_write).map(|w| n.saturating_add(w))
            })
        else {
            return false;
        };
        let Ok(output) = u64::try_from(usage.output) else {
            return false;
        };
        self.input_tokens = self.input_tokens.saturating_add(input);
        self.output_tokens = self.output_tokens.saturating_add(output);
        meter.input.update(Ordering::SeqCst, Ordering::SeqCst, |n| {
            n.saturating_add(input)
        });
        meter
            .output
            .update(Ordering::SeqCst, Ordering::SeqCst, |n| {
                n.saturating_add(output)
            });
        if complete && input > 0 && output > 0 {
            self.unknown_usage -= 1;
            meter.unknown.fetch_sub(1, Ordering::SeqCst);
        }
        input <= WINDOW - limit && output <= limit
    }
}

struct Access {
    permits: Arc<Semaphore>,
    valid: Arc<dyn Fn() -> bool + Send + Sync>,
    meter: Arc<Meter>,
    report: Arc<Mutex<ReadRun>>,
    api_key: String,
}

impl Access {
    async fn stream(
        &self,
        model: &rpi_ai::Model,
        context: &Context,
        signal: CancellationToken,
        report: &mut ReadRun,
    ) -> Option<Event> {
        let builder = super::http_client_builder();
        let client = if loopback(&reqwest::Url::parse(&model.base_url).ok()?) {
            builder.no_proxy()
        } else {
            builder
        }
        .retry(reqwest::retry::never())
        .pool_max_idle_per_host(0)
        .build()
        .ok()?;
        let provider =
            OpenAiCompletionsProvider::with_models_without_env_api_key(
                model.provider.clone(),
                Some(self.api_key.clone()),
                client,
                vec![model.clone()],
            );
        let options = SimpleStreamOptions {
            signal: signal.clone(),
            max_retries: Some(0),
            max_tokens: Some(model.max_tokens),
            cache_retention: CacheRetention::None,
            ..SimpleStreamOptions::default()
        };
        if signal.is_cancelled() || !(self.valid)() || signal.is_cancelled() {
            return None;
        }
        // Start with an unknown charge. A missing terminal (including a
        // cancellation after dispatch) must never refund the reservation.
        report.requests += 1;
        report.unknown_usage += 1;
        self.meter.requests.fetch_add(1, Ordering::SeqCst);
        self.meter.unknown.fetch_add(1, Ordering::SeqCst);
        let mut inner = provider.stream_simple(model, context, &options).await;
        let mut args = String::new();
        loop {
            let event = tokio::select! {
                biased;
                () = signal.cancelled() => return None,
                event = inner.next() => event?,
            };
            if matches!(event, Event::Done { .. }) {
                self.meter.completions.fetch_add(1, Ordering::SeqCst);
            }
            let oversized = event.accounted_payload_bytes() > 16_384;
            let complete =
                matches!(event, Event::Done { .. } | Event::Error { .. });
            if oversized || complete {
                let usage_ok = report.account(
                    &self.meter,
                    &event.partial().usage,
                    model.max_tokens,
                    complete,
                );
                return (!oversized
                    && usage_ok
                    && terminal(
                        &event,
                        report.requests,
                        &args,
                        model.max_tokens,
                    )
                    && (self.valid)()
                    && !signal.is_cancelled())
                .then_some(event);
            }
            if let Event::ToolCallDelta { delta, .. } = event {
                if args.len() + delta.len() > 128 {
                    return None;
                }
                args.push_str(&delta);
                #[cfg(test)]
                self.meter.received_delta.notify_one();
            }
        }
    }

    async fn dispatch(
        self: Arc<Self>,
        model: rpi_ai::Model,
        context: Context,
        signal: CancellationToken,
    ) -> Option<Event> {
        let mut report = self.report.clone().lock_owned().await;
        if signal.is_cancelled()
            || !valid_context(&context, report.requests, &model)
        {
            return None;
        }
        let permit = {
            let _waiting = Count::enter(&self.meter.waiting);
            tokio::select! {
                biased;
                () = signal.cancelled() => return None,
                permit = self.permits.clone().acquire_owned() => permit.ok()?,
            }
        };
        // Move the report guard out with the reply. A cancelled turn waits
        // for this same guard before returning its usage snapshot.
        let (_, event) = isolated(permit, self.meter.clone(), async move {
            let event =
                self.stream(&model, &context, signal, &mut report).await;
            (report, event)
        })
        .await?;
        event
    }
}

fn rejected(model: &rpi_ai::Model) -> Event {
    let mut error = AssistantMessage::empty(
        model.api.clone(),
        model.provider.clone(),
        model.id.clone(),
        0,
    );
    error.stop_reason = StopReason::Error;
    error.error_message = Some("READ_DELEGATE_UNAVAILABLE".into());
    Event::Error {
        reason: ErrorReason::Error,
        error,
    }
}

/// Run only on the host's per-item runtime. Its owner joins that runtime
/// on cancellation or abandonment, including any outstanding blocking read.
pub async fn run(
    mut request: TurnRequest,
    registry: &ToolRegistry,
    ctx: ToolRunContext,
    api_key: Option<String>,
    permits: Arc<Semaphore>,
    valid: Arc<dyn Fn() -> bool + Send + Sync>,
    meter: Arc<Meter>,
) -> ReadRun {
    let Some(api_key) = api_key.filter(|key| {
        !key.trim().is_empty()
            && reqwest::header::HeaderValue::from_str(key).is_ok()
    }) else {
        return ReadRun::default();
    };
    if request.max_turns != Some(2)
        || !allowed(&request.route)
        || request.session_id.is_some()
        || request.signal.is_cancelled()
        || request.prompt.len().saturating_add(request.system.len())
            > WINDOW as usize
        || request.read_only_tools.len() != 1
        || !request.read_only_tools.contains(SECTION)
        || request.pre_tool_hook.is_some()
        || request.on_vision_downgrade.is_some()
        || !valid()
    {
        return ReadRun::default();
    }
    let access = Arc::new(Access {
        permits,
        meter,
        valid: valid.clone(),
        api_key,
        report: Arc::default(),
    });
    let report = access.report.clone();
    let parent = request.signal.clone();
    request.signal = parent.child_token();
    let cancel = request.signal.inner().drop_guard();
    let stream = rpi_agent::stream_fn(move |model, context, options| {
        let (mut tx, rx) =
            create_assistant_message_event_stream_with_cancellation(
                &options.signal,
            );
        let signal = tx.cancellation_token();
        let dispatch =
            access
                .clone()
                .dispatch(model.clone(), context.clone(), signal);
        let error = rejected(model);
        tokio::spawn(async move {
            tx.push(dispatch.await.unwrap_or(error)).await;
        });
        rx
    });
    let (emit, receiver) = BroadcastEmitter::new(1);
    drop(receiver);
    let turn =
        run_ephemeral_read_turn(request, registry, ctx, stream, Arc::new(emit))
            .await;
    drop(cancel);
    let mut result = std::mem::take(&mut *report.lock().await);
    if let Ok(turn) = turn
        && result.requests == 2
        && turn.outcome == LoopOutcome::Completed
        && turn.error.is_none()
        && turn.incomplete.is_none()
        && turn.pending_approval.is_none()
        && turn.written_files.is_empty()
        && let Some(last) = turn.messages.last()
        && let [ContentBlock::Text { text }] = last.content.as_slice()
        && valid()
        && !parent.is_cancelled()
    {
        result.answer = Some(text.clone());
    }
    result
}

#[cfg(test)]
mod tests;
