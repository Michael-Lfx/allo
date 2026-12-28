//! One verified account and catalog route per binding. Probes have a hard budget.
use std::{
    collections::{BTreeMap, VecDeque},
    path::Path,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use flowy_auth::{
    AuthClient, AuthError, AvailableModels, DEFAULT_APP, DEFAULT_BASE_URL,
    DEFAULT_CHANNEL, Session, SessionStore, TurnCreditUsage,
};
use rpi_agent::StreamFn;
use rpi_ai::{
    AssistantMessage, AssistantMessageEvent as Event,
    AssistantMessageEventStreamProducer, Context, ErrorReason, Model, Provider,
    SimpleStreamOptions, StopReason, StreamingProtocolCompat,
    event_stream::create_assistant_message_event_stream_with_cancellation,
    model::{OpenaiCompletionsCompat, OpenaiThinkingFormat},
    providers::openai_completions::OpenAiCompletionsProvider,
    types::Api,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

// Fixed probe route and desktop default. Never substitute a requested route.
const ROUTE: &str = "AIPC-qwen3.8-flash";
// Only Qwen has a verified provider-side spelling in usageByTurn.
fn matches_receipt(route: &str, model: &str) -> bool {
    model == route || (route == ROUTE && model == "qwen3.8-flash")
}

fn failure_class(detail: &str) -> &'static str {
    let detail = detail.to_ascii_lowercase();
    for key in [
        "insufficient",
        "quota",
        "unauthorized",
        "rate limit",
        "timeout",
        "invalid request",
        "max_tokens",
        "thinking",
        "unsupported",
        "no available",
        "400",
        "401",
        "403",
        "404",
        "408",
        "422",
        "429",
        "500",
        "502",
        "503",
        "504",
    ] {
        if detail.contains(key) {
            return key;
        }
    }
    "inference failed or was interrupted"
}
const SESSION_CHANGED: &str = "account unavailable or changed";
const REQUEST_LIMIT: usize = 120;
const OUTPUT_LIMIT: u64 = 8192;
const DOCUMENT_LIMIT: u64 = 16384;

#[derive(Clone)]
pub struct Gateway(Arc<Binding>);

impl std::fmt::Debug for Gateway {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Gateway")
            .field("route", &self.0.model.id)
            .field("requests", &self.requests())
            .finish_non_exhaustive()
    }
}

struct Binding {
    auth: AuthClient,
    store: SessionStore,
    owner: String,
    had_local_id: bool,
    login: [u8; 32],
    session_id: String,
    closed: AtomicBool,
    http: reqwest::Client,
    model: Model,
    probe_limit: Option<usize>,
    turns: Mutex<Turns>,
    streams: Arc<ActiveStreams>,
}

#[derive(Default)]
struct ActiveStreams {
    count: Mutex<usize>,
    idle: Condvar,
}

struct StreamGuard(Arc<ActiveStreams>);

impl ActiveStreams {
    fn enter(self: &Arc<Self>) -> StreamGuard {
        *self
            .count
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) += 1;
        StreamGuard(Arc::clone(self))
    }

    fn wait(&self, timeout: Duration) -> bool {
        let Ok(count) = self.count.lock() else {
            return false;
        };
        self.idle
            .wait_timeout_while(count, timeout, |n| *n != 0)
            .is_ok_and(|(n, _)| *n == 0)
    }
}

impl Drop for StreamGuard {
    fn drop(&mut self) {
        let mut count = self
            .0
            .count
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *count -= 1;
        let idle = *count == 0;
        drop(count);
        if idle {
            self.0.idle.notify_all();
        }
    }
}

fn owner_key(id: i64) -> String {
    format!(
        "{:x}",
        Sha256::digest(format!("{DEFAULT_BASE_URL}/user/{id}"))
    )
}

fn verified_owner(
    local: Option<i64>,
    profile_id: Result<i64, AuthError>,
    expected: Option<i64>,
) -> Result<String, String> {
    let id = profile_id.map_err(|error| {
        let category = match error {
            AuthError::Server(_) => "server or profile decode",
            _ => error.key(),
        };
        let state = if local.is_some() { "present" } else { "absent" };
        format!("fetch_me failed ({category}, local profile id {state})")
    })?;
    if id <= 0 {
        return Err("verified profile id unavailable".into());
    }
    if local.is_some_and(|stored| stored != id)
        || expected.is_some_and(|requested| requested != id)
    {
        return Err("account profile mismatch".into());
    }
    Ok(owner_key(id))
}

fn entitled_model(
    catalog: &AvailableModels,
    route: &str,
) -> Result<Model, String> {
    // AuthClient::available_models also enforces same origin, no user info,
    // query or fragment. Do not accept a lookalike id, another tier or Auto.
    if route.is_empty()
        || route.trim() != route
        || route.eq_ignore_ascii_case("auto")
        || route.eq_ignore_ascii_case("AIPC-auto")
    {
        return Err("explicit catalog model required".into());
    }
    let entry = catalog
        .cloud
        .iter()
        .find(|entry| entry.id == route)
        .ok_or("requested model absent from account catalog")?;
    if !(0..=catalog.effective_model_tier).contains(&entry.min_tier_level) {
        return Err("requested model not enabled for this account".into());
    }
    let endpoint = reqwest::Url::parse(&entry.endpoint)
        .map_err(|_| "invalid catalog endpoint")?;
    if !endpoint
        .as_str()
        .starts_with(&format!("{DEFAULT_BASE_URL}/"))
        || endpoint.query().is_some()
        || endpoint.fragment().is_some()
    {
        return Err("unexpected model endpoint".into());
    }
    let mut model = Model::new(
        route,
        route,
        Api::OpenaiCompletions,
        "flowy",
        endpoint.as_str(),
    );
    model.context_window = entry.context_window;
    model.max_tokens = match entry.max_tokens {
        0 => OUTPUT_LIMIT,
        limit => limit.min(DOCUMENT_LIMIT),
    };
    model.compat = Some(StreamingProtocolCompat::OpenaiCompletions(
        OpenaiCompletionsCompat {
            thinking_format: Some(OpenaiThinkingFormat::Deepseek),
            ..Default::default()
        },
    ));
    Ok(model)
}

#[derive(Default)]
struct Turns {
    total: usize,
    recent: VecDeque<Turn>,
}

struct Turn {
    id: String,
    outcome: Option<Value>,
}

// Never refund a transport failure. Keep all probe evidence; a long-running
// desktop binding retains only the most recent attempts, not a lifetime quota.
fn reserve(
    turns: &Mutex<Turns>,
    probe_limit: Option<usize>,
) -> Result<String, &'static str> {
    let mut turns = turns.lock().map_err(|_| "request count unavailable")?;
    if probe_limit.is_some_and(|limit| turns.total >= limit) {
        return Err("inference request limit reached");
    }
    let id = uuid::Uuid::now_v7().to_string();
    if turns.recent.len() == REQUEST_LIMIT {
        turns.recent.pop_front();
    }
    turns.total = turns.total.saturating_add(1);
    turns.recent.push_back(Turn {
        id: id.clone(),
        outcome: None,
    });
    drop(turns);
    Ok(id)
}

fn usage_snapshot(mut usage: Value, observed: usize, total: usize) -> Value {
    if total != observed {
        usage["requests"] = json!(total);
        usage["observed_requests"] = json!(observed);
        usage["history_complete"] = json!(false);
        usage["reconciled"] = json!(false);
        for field in ["credits", "prompt_tokens", "completion_tokens"] {
            usage[field] = Value::Null;
        }
    }
    usage
}

impl Gateway {
    /// Blocking probe with a shared, non-renewable request budget.
    pub fn connect(auth_root: &Path, limit: usize) -> Result<Self, String> {
        if !(1..=REQUEST_LIMIT).contains(&limit) {
            return Err("invalid account root or request limit".into());
        }
        Self::bind(auth_root, None, ROUTE, Some(limit))
    }

    /// Blocking desktop login. Pi limits each run and the account service
    /// enforces its quota. Call off the UI thread and outside the async runtime.
    pub fn connect_account(
        auth_root: &Path,
        expected_uid: i64,
        model_id: Option<&str>,
    ) -> Result<Self, String> {
        if expected_uid <= 0 {
            return Err(SESSION_CHANGED.into());
        }
        Self::bind(
            auth_root,
            Some(expected_uid),
            model_id.unwrap_or(ROUTE),
            None,
        )
    }

    fn bind(
        auth_root: &Path,
        expected_uid: Option<i64>,
        route: &str,
        probe_limit: Option<usize>,
    ) -> Result<Self, String> {
        if !auth_root.is_absolute() {
            return Err("invalid account root or request limit".into());
        }
        let auth = AuthClient::from_env();
        let config = auth.config();
        if config.effective_base_url() != DEFAULT_BASE_URL
            || config.app != DEFAULT_APP
            || config.channel != DEFAULT_CHANNEL
        {
            return Err("default Flowy account service required".into());
        }
        let store = SessionStore::new(auth_root.to_owned());
        let session = store.load().ok_or("signed-in session not loaded")?;
        if let (Some(expected), Some(local)) = (expected_uid, session.user_id)
            && expected != local
        {
            return Err(SESSION_CHANGED.into());
        }
        // A successful desktop login can precede its asynchronous profile
        // update. Require /user/me for both cases and never edit the session.
        let owner = verified_owner(
            session.user_id,
            auth.fetch_me(&session.access_token).map(|me| me.id),
            expected_uid,
        )?;
        let catalog = auth
            .available_models(&session.access_token)
            .map_err(|_| "account model catalog unavailable")?;
        let model = entitled_model(&catalog, route)?;
        let http = flowy_net::configure_async(reqwest::Client::builder())
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(15))
            .build()
            .map_err(|_| "inference transport unavailable")?;
        let gateway = Self(Arc::new(Binding {
            auth,
            store,
            owner,
            had_local_id: session.user_id.is_some(),
            login: Sha256::digest(&session.access_token).into(),
            session_id: uuid::Uuid::now_v7().to_string(),
            closed: AtomicBool::new(false),
            http,
            model,
            probe_limit,
            turns: Mutex::default(),
            streams: Arc::default(),
        }));
        gateway.check_owner()?;
        Ok(gateway)
    }

    pub fn owner(&self) -> &str {
        &self.0.owner
    }

    pub fn model(&self) -> Model {
        self.0.model.clone()
    }

    /// Complete for probes. The desktop retains only its most recent attempts.
    pub fn turn_ids(&self) -> Vec<String> {
        self.0
            .turns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .recent
            .iter()
            .map(|turn| turn.id.clone())
            .collect()
    }

    pub fn requests(&self) -> usize {
        self.0
            .turns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .total
    }

    /// Block off the runtime until all currently open local streams exit.
    /// This neither prevents new streams nor proves remote settlement.
    pub fn wait_for_idle(&self, timeout: Duration) -> bool {
        self.0.streams.wait(timeout)
    }

    fn session(&self) -> Result<Session, &'static str> {
        let binding = &self.0;
        if binding.closed.load(Ordering::Acquire) {
            return Err(SESSION_CHANGED);
        }
        if let Some(session) = binding.store.load()
            && session.user_id.map_or(!binding.had_local_id, |id| {
                owner_key(id) == binding.owner
            })
            && <[u8; 32]>::from(Sha256::digest(&session.access_token))
                == binding.login
        {
            return Ok(session);
        }
        binding.closed.store(true, Ordering::Release);
        Err(SESSION_CHANGED)
    }

    pub fn check_owner(&self) -> Result<(), String> {
        self.session().map(drop).map_err(str::to_owned)
    }

    async fn current_session(&self) -> Result<Session, &'static str> {
        let gateway = self.clone();
        tokio::task::spawn_blocking(move || gateway.session())
            .await
            .map_err(|_| SESSION_CHANGED)?
    }

    pub fn stream(&self) -> StreamFn {
        let gateway = self.clone();
        Arc::new(move |requested, context, options| {
            // Register before spawn so even an unpolled task counts.
            let active = gateway.0.streams.enter();
            let (mut tx, rx) =
                create_assistant_message_event_stream_with_cancellation(
                    &options.signal,
                );
            let gateway = gateway.clone();
            let matched = requested == &gateway.0.model;
            let context = context.clone();
            let ceiling =
                if context.tools.iter().any(|tool| tool.name == "write") {
                    DOCUMENT_LIMIT
                } else {
                    OUTPUT_LIMIT
                };
            let tokens = options.max_tokens.unwrap_or(ceiling).min(ceiling);
            tokio::spawn(async move {
                let _active = active;
                let result = if matched {
                    gateway.forward(&context, tokens, &mut tx).await
                } else {
                    Err("model does not match account route")
                };
                if let Err(message) = result {
                    tx.push(Event::Error {
                        reason: ErrorReason::Error,
                        error: AssistantMessage::terminal(
                            Api::OpenaiCompletions,
                            "flowy",
                            gateway.0.model.id.as_str(),
                            StopReason::Error,
                            message,
                            0,
                        ),
                    })
                    .await;
                }
            });
            rx
        })
    }

    async fn forward(
        &self,
        context: &Context,
        tokens: u64,
        tx: &mut AssistantMessageEventStreamProducer,
    ) -> Result<(), &'static str> {
        let session = self.current_session().await?;
        let binding = &self.0;
        let signal = tx.cancellation_token();
        if signal.is_cancelled() || binding.closed.load(Ordering::Acquire) {
            return Err("request cancelled");
        }
        let turn = reserve(&binding.turns, binding.probe_limit)?;
        let provider =
            OpenAiCompletionsProvider::with_models_without_env_api_key(
                "flowy",
                Some(session.access_token),
                binding.http.clone(),
                vec![binding.model.clone()],
            );
        // Rebuild options instead of inheriting caller headers or credentials.
        let options = SimpleStreamOptions {
            signal,
            headers: Some(BTreeMap::from([
                ("X-Flowy-Turn-Id".to_owned(), turn.clone()),
                ("X-Flowy-Session-Id".to_owned(), binding.session_id.clone()),
            ])),
            max_retries: Some(0),
            max_tokens: Some(tokens.clamp(1, binding.model.max_tokens)),
            timeout: Some(Duration::from_secs(120)),
            stream_idle_timeout: Some(Duration::from_secs(45)),
            ..Default::default()
        };
        let mut events = provider
            .stream_simple(&binding.model, context, &options)
            .await;
        while let Some(event) = events.next().await {
            if let Event::Error { error, .. } = &event {
                // Provider errors can contain untrusted response bodies.
                return Err(failure_class(
                    error.error_message.as_deref().unwrap_or_default(),
                ));
            }
            if let Event::Done { message, .. } = &event {
                // No text, arguments, provider payload or account identifiers.
                let lane = if context.tools.iter().any(|t| t.name == "write") {
                    "work"
                } else if context.tools.iter().any(|t| t.name == "chat_start") {
                    "main"
                } else if context.tools.is_empty() && context.messages.iter().any(|m|matches!(m,rpi_ai::Message::ToolResult(t) if t.tool_name=="execute_action")) {
                    "work_summary"
                } else if context.tools.is_empty() {
                    "probe"
                } else {
                    "review"
                };
                let tools: Vec<_> = message
                    .content
                    .iter()
                    .filter_map(|b| match b {
                        rpi_ai::Content::ToolCall(call) => Some(
                            context
                                .tools
                                .iter()
                                .find(|t| t.name == call.name)
                                .map_or("unknown", |t| t.name.as_str()),
                        ),
                        _ => None,
                    })
                    .collect();
                let send_shape = message.content.iter().find_map(|item| match item {
                    rpi_ai::Content::ToolCall(c) if c.name=="chat_send" => Some(json!({
                        "task_uuid":c.arguments["task"].as_str().is_some_and(|s|uuid::Uuid::parse_str(s).is_ok()),
                        "message":c.arguments["message"].as_str().is_some_and(|m|!m.is_empty()),
                        "keys":c.arguments.as_object().map(serde_json::Map::len)
                    })),
                    _ => None,
                });
                let misses: Vec<_> = message
                    .content
                    .iter()
                    .filter_map(|block| {
                        let rpi_ai::Content::ToolCall(call) = block else {
                            return None;
                        };
                        (!context.tools.iter().any(|t| t.name == call.name))
                            .then(|| unavailable_shape(call, &context.messages))
                    })
                    .collect();
                if let Ok(mut turns) = binding.turns.lock()
                    && let Some(record) =
                        turns.recent.iter_mut().find(|row| row.id == turn)
                {
                    record.outcome = Some(
                        json!({"unavailable":misses,"send_shape":send_shape,"lane":lane,"stop":message.stop_reason.as_str(),"tools":tools,"limit":tokens.min(binding.model.max_tokens)}),
                    );
                }
            }
            let terminal = event.is_terminal();
            if terminal {
                self.current_session().await?;
            }
            if !tx.push(event).await || terminal {
                return Ok(());
            }
        }
        Err("inference closed without a final response")
    }

    /// Blocking readback. No polling or model retries. Missing, delayed or
    /// contradictory billing evidence is never treated as a zero-cost call.
    pub fn usage(&self) -> Result<Value, String> {
        let ids = self.turn_ids();
        let usage = self.receipts(&ids)?;
        Ok(usage_snapshot(usage, ids.len(), self.requests()))
    }

    /// Query previously recorded model turn receipts only, without inference.
    pub fn receipts(&self, ids: &[String]) -> Result<Value, String> {
        if ids.len() > REQUEST_LIMIT
            || ids.iter().any(|id| uuid::Uuid::parse_str(id).is_err())
        {
            return Err("invalid receipt list".into());
        }
        let route = self.0.model.id.as_str();
        let mut turns = Vec::with_capacity(ids.len());
        let mut total = [0_i128; 3];
        let mut complete = !ids.is_empty();
        for id in ids {
            let session = self.session()?;
            let usage = self
                .0
                .auth
                .credits_usage_by_turn(&session.access_token, id)
                .map_err(|_| "account usage unavailable")?;
            let amounts = reconcile(id, &usage, route);
            if let Some(values) = amounts {
                for (sum, value) in total.iter_mut().zip(values) {
                    *sum += i128::from(value);
                }
            } else {
                complete = false;
            }
            let outcome = self.0.turns.lock().ok().and_then(|all| {
                all.recent.iter().find(|t| t.id == *id)?.outcome.clone()
            });
            turns.push(json!({
                "outcome":outcome,
                "turn_id": id, "reconciled": amounts.is_some(),
                "turn_match": usage.turn_id == *id, "call_count": usage.call_count,
                "rows": usage.calls.len(),
                "reported_total": usage.credits_consumed,
                "details": usage.calls.iter().map(|c|json!({
                    "model": if matches_receipt(route, &c.model_name)
                        { c.model_name.as_str() } else if c.model_name.is_empty() { "empty" } else { "other" },
                    "status": if c.call_status.len() < 20 && c.call_status.chars().all(|ch|ch.is_ascii_alphabetic() || ch=='_') {
                        c.call_status.as_str()
                    } else { "other" },
                    "credits": c.credit_consumed,"in":c.prompt_tokens,"out":c.completion_tokens,
                })).collect::<Vec<_>>(),
                "model_match": usage.calls.first().is_some_and(|call| matches_receipt(route, &call.model_name)),
                "success": usage.calls.first().is_some_and(|call| call.call_status.eq_ignore_ascii_case("success")),
                "credits": amounts.map(|v| v[0]), "prompt_tokens": amounts.map(|v| v[1]),
                "completion_tokens": amounts.map(|v| v[2]),
            }));
        }
        self.check_owner()?;
        let [credits, prompt, completion] =
            total.map(|n| i64::try_from(n).ok());
        complete &=
            credits.is_some() && prompt.is_some() && completion.is_some();
        Ok(json!({
            "model": route, "requests": ids.len(), "reconciled": complete,
            "credits": complete.then_some(credits), "prompt_tokens": complete.then_some(prompt),
            "completion_tokens": complete.then_some(completion), "turns": turns,
        }))
    }
}

// Only fixed labels and counts leave the adapter. A request shape is not
// an execution receipt. Never log supplied tool names, paths or arguments.
fn unavailable_shape(
    call: &rpi_ai::types::ToolCall,
    messages: &[rpi_ai::Message],
) -> Value {
    use rpi_ai::{Content, Message};
    let mut writes = 0;
    let mut same_path = false;
    let mut shown = false;
    for msg in messages {
        let Message::ToolResult(result) = msg else {
            continue;
        };
        if result.is_error
            || !matches!(
                result.tool_name.as_str(),
                "write" | "edit" | "execute_action"
            )
        {
            continue;
        }
        let Ok(body) = serde_json::from_str::<Value>(&Content::text_only(
            &result.content,
            "",
        )) else {
            continue;
        };
        if result.tool_name == "execute_action" {
            shown |=
                body["status"] == "ok" && body["data"]["asset"].is_string();
        } else if let Some(path) = body["path"].as_str() {
            writes += 1;
            same_path |= call.arguments == json!({"path":path});
        }
    }
    let class = if call.recorded.is_some() {
        "recorded"
    } else if call.id.trim().is_empty() || call.name.trim().is_empty() {
        "invalid"
    } else if call.name == "core:show_file" && same_path && writes == 1 {
        "direct_show_same_path"
    } else if call.name == "core:show_file" {
        "direct_show_other"
    } else if call.name == "edit" {
        "edit_unavailable"
    } else {
        "other"
    };
    json!({"class":class,"prior_write_results":writes,"prior_show_result":shown})
}

fn reconcile(
    id: &str,
    usage: &TurnCreditUsage,
    route: &str,
) -> Option<[i64; 3]> {
    let [call] = usage.calls.as_slice() else {
        return None;
    };
    (usage.turn_id == id
        && usage.call_count == 1
        && matches_receipt(route, &call.model_name)
        && call.call_status.eq_ignore_ascii_case("success")
        && call.prompt_tokens > 0
        && call.completion_tokens > 0
        && call.credit_consumed > 0
        && call.credit_consumed == usage.credits_consumed)
        .then_some([
            call.credit_consumed,
            call.prompt_tokens,
            call.completion_tokens,
        ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use flowy_auth::{CloudModel, TurnCreditUsageCall};
    use std::collections::HashSet;

    #[test]
    fn unavailable_calls_never_log_model_strings_or_assume_a_delivery() {
        use rpi_ai::Content;
        let messages:Vec<rpi_ai::Message>=serde_json::from_value(json!([{
           "role":"toolResult","toolCallId":"w","toolName":"write","timestamp":1,"isError":false,
           "content":[{"type":"text","text":json!({"path":"PRIVATE.md"}).to_string()}]
        }])).unwrap();
        for (name, path, class) in [
            ("core:show_file", "PRIVATE.md", "direct_show_same_path"),
            ("core:show_file", "PRIVATE2.md", "direct_show_other"),
            ("edit", "PRIVATE.md", "edit_unavailable"),
            ("PRIVATE", "PRIVATE.md", "other"),
            ("", "PRIVATE.md", "invalid"),
        ] {
            let Content::ToolCall(mut call) =
                Content::tool_call("PRIVATE", name, json!({"path":path}))
            else {
                panic!("expected a test tool call")
            };
            assert_eq!(
                unavailable_shape(&call, &messages),
                json!({"class":class,"prior_write_results":1,"prior_show_result":false})
            );
            call.recorded = Some(json!({"private":"PRIVATE"}));
            assert_eq!(
                unavailable_shape(&call, &messages)["class"],
                "recorded"
            );
        }
    }

    #[test]
    fn idle_wait_counts_unpolled_and_cancelled_streams_until_the_last_exit() {
        let streams = Arc::<ActiveStreams>::default();
        assert!(streams.wait(Duration::ZERO));
        let first = streams.enter();
        let second = streams.enter();
        let unpolled = async move { drop(first) };
        assert!(!streams.wait(Duration::ZERO));
        drop(unpolled);
        assert!(!streams.wait(Duration::ZERO));
        let worker = std::thread::spawn(move || drop(second));
        assert!(streams.wait(Duration::from_secs(2)));
        worker.join().unwrap();
        let later = streams.enter();
        assert!(!streams.wait(Duration::ZERO));
        drop(later);
        assert!(streams.wait(Duration::ZERO));
    }

    #[test]
    fn profile_pending_still_requires_a_verified_identity_and_redacts_failures()
    {
        assert_eq!(
            verified_owner(None, Ok(41), None),
            verified_owner(Some(41), Ok(41), None)
        );
        assert!(verified_owner(None, Ok(41), None).is_ok());
        assert!(verified_owner(None, Ok(0), None).is_err());
        assert!(verified_owner(Some(42), Ok(41), None).is_err());
        assert!(
            verified_owner(Some(41), Err(AuthError::AuthRequired), None)
                .is_err()
        );
        let result = verified_owner(
            None,
            Err(AuthError::Server("private".into())),
            None,
        );
        assert_eq!(result, Err("fetch_me failed (server or profile decode, local profile id absent)".into()));
    }

    #[test]
    fn desktop_requires_the_selected_account_even_during_profile_sync() {
        assert_eq!(verified_owner(None, Ok(41), Some(41)), Ok(owner_key(41)));
        assert!(verified_owner(None, Ok(41), Some(42)).is_err());
        assert!(verified_owner(Some(41), Ok(41), Some(42)).is_err());
        assert!(verified_owner(Some(42), Ok(41), Some(41)).is_err());
        assert!(
            verified_owner(Some(41), Err(AuthError::AuthRequired), Some(41))
                .is_err()
        );
    }

    #[test]
    fn desktop_selects_only_the_exact_entitled_cloud_model() {
        let alternate = "AIPC-example";
        let catalog = AvailableModels {
            cloud: [ROUTE, alternate, "auto", "AIPC-auto", "AIPC-locked"]
                .map(|id| CloudModel {
                    id: id.into(),
                    min_tier_level: i32::from(id == "AIPC-locked"),
                    endpoint: format!("{DEFAULT_BASE_URL}/v1"),
                    ..CloudModel::default()
                })
                .into(),
            effective_model_tier: 0,
        };
        assert_eq!(entitled_model(&catalog, alternate).unwrap().id, alternate);
        for route in [
            "",
            "auto",
            "AIPC-auto",
            "AIPC-locked",
            "AIPC-example ",
            "example",
            "AIPC-Example",
        ] {
            assert!(entitled_model(&catalog, route).is_err());
        }
        assert!(!matches_receipt(alternate, ROUTE));
        assert!(!matches_receipt(alternate, "qwen3.8-flash"));
        assert!(matches_receipt(alternate, alternate));
    }

    #[test]
    fn exact_catalog_entry_requires_official_endpoint_and_entitlement() {
        let mut catalog = AvailableModels {
            cloud: vec![CloudModel {
                id: ROUTE.into(),
                endpoint: format!("{DEFAULT_BASE_URL}/v1"),
                min_tier_level: 1,
                max_tokens: 2048,
                ..CloudModel::default()
            }],
            effective_model_tier: 0,
        };
        assert!(entitled_model(&catalog, ROUTE).is_err());
        catalog.effective_model_tier = 1;
        let model = entitled_model(&catalog, ROUTE).unwrap();
        assert_eq!(model.id, ROUTE);
        assert_eq!(model.max_tokens, 2048);
        for (declared, expected) in
            [(0, OUTPUT_LIMIT), (8192, 8192), (32768, DOCUMENT_LIMIT)]
        {
            catalog.cloud[0].max_tokens = declared;
            assert_eq!(
                entitled_model(&catalog, ROUTE).unwrap().max_tokens,
                expected
            );
        }
        assert!(model.headers.is_none());
        catalog.cloud[0].id = "auto".into();
        assert!(entitled_model(&catalog, ROUTE).is_err());
        catalog.cloud[0].id = ROUTE.into();
        for endpoint in [
            "http://server.flowyaipc.com/claw/v1",
            "https://server.flowyaipc.com.invalid/claw/v1",
            "https://server.flowyaipc.com/claw2/v1",
            "https://server.flowyaipc.com/claw/../other",
            "https://server.flowyaipc.com/claw/v1?x=y",
            "https://server.flowyaipc.com/claw/v1#test",
        ] {
            catalog.cloud[0].endpoint = endpoint.into();
            assert!(entitled_model(&catalog, ROUTE).is_err());
        }
    }

    #[test]
    fn concurrent_reservations_cannot_overspend_or_reuse_a_turn() {
        let turns = Mutex::new(Turns::default());
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    for _ in 0..12 {
                        let _ = reserve(&turns, Some(24));
                    }
                });
            }
        });
        assert!(reserve(&turns, Some(24)).is_err());
        let ids: Vec<_> = turns
            .into_inner()
            .unwrap()
            .recent
            .into_iter()
            .map(|turn| turn.id)
            .collect();
        assert_eq!(ids.len(), 24);
        assert_eq!(ids.iter().collect::<HashSet<_>>().len(), 24);
        assert!(ids.iter().all(|id| id.len() <= flowy_auth::MAX_TURN_ID_LEN));
    }

    #[test]
    fn desktop_retains_recent_turns_without_a_probe_lifetime_limit() {
        let turns = Mutex::new(Turns::default());
        let first = reserve(&turns, None).unwrap();
        for _ in 0..REQUEST_LIMIT {
            reserve(&turns, None).unwrap();
        }
        let turns = turns.into_inner().unwrap();
        assert_eq!(turns.total, REQUEST_LIMIT + 1);
        assert_eq!(turns.recent.len(), REQUEST_LIMIT);
        assert!(!turns.recent.iter().any(|turn| turn.id == first));
        let report = json!({"reconciled":true,"credits":4,"prompt_tokens":20,"completion_tokens":10});
        assert_eq!(usage_snapshot(report.clone(), 1, 1), report);
        let partial = usage_snapshot(report, turns.recent.len(), turns.total);
        assert_eq!(partial["reconciled"], false);
        assert_eq!(partial["history_complete"], false);
        assert_eq!(partial["requests"], REQUEST_LIMIT + 1);
        assert_eq!(partial["observed_requests"], REQUEST_LIMIT);
        for field in ["credits", "prompt_tokens", "completion_tokens"] {
            assert!(partial[field].is_null());
        }
    }

    #[test]
    fn receipt_must_prove_one_matching_successful_call_and_charge() {
        let mut row = TurnCreditUsage {
            turn_id: "a".into(),
            call_count: 1,
            credits_consumed: 4,
            calls: vec![TurnCreditUsageCall {
                model_name: ROUTE.into(),
                prompt_tokens: 20,
                completion_tokens: 10,
                credit_consumed: 4,
                call_status: "SUCCESS".into(),
                ..TurnCreditUsageCall::default()
            }],
            ..TurnCreditUsage::default()
        };
        assert_eq!(reconcile("a", &row, ROUTE), Some([4, 20, 10]));
        row.calls[0].model_name = "qwen3.8-flash".into();
        assert_eq!(reconcile("a", &row, ROUTE), Some([4, 20, 10]));
        row.calls[0].call_status = "FAILED".into();
        assert_eq!(reconcile("a", &row, ROUTE), None);
        row.calls[0].call_status = "SUCCESS".into();
        assert_eq!(reconcile("b", &row, ROUTE), None);
        row.call_count = 2;
        assert_eq!(reconcile("a", &row, ROUTE), None);
        row.call_count = 1;
        row.calls.push(row.calls[0].clone());
        assert_eq!(reconcile("a", &row, ROUTE), None);
        row.calls.pop();
        row.calls[0].call_status = "pending".into();
        assert_eq!(reconcile("a", &row, ROUTE), None);
        row.calls[0].call_status = "success".into();
        row.credits_consumed = 0;
        assert_eq!(reconcile("a", &row, ROUTE), None);
        // Both amounts default to zero when missing in the account DTO.
        row.calls[0].credit_consumed = 0;
        assert_eq!(reconcile("a", &row, ROUTE), None);
        row.credits_consumed = 4;
        row.calls[0].credit_consumed = 4;
        row.calls[0].model_name = "deepseek-v4.1-flash".into();
        assert_eq!(reconcile("a", &row, ROUTE), None);
        row.calls[0].model_name = "another model".into();
        assert_eq!(reconcile("a", &row, ROUTE), None);
        row.calls.clear();
        assert_eq!(reconcile("a", &row, ROUTE), None);
    }
}
