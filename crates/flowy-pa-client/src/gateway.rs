//! One verified account and its permitted catalog routes per binding. Probes have a hard budget.
use std::{
    collections::{BTreeMap, VecDeque},
    path::Path,
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use flowy_account::{
    AuthClient, AuthError, AvailableModels, DEFAULT_APP, DEFAULT_BASE_URL,
    DEFAULT_CHANNEL, Session, SessionStore, TurnCreditUsage,
};
use flowy_pa_harness::{
    AttemptGuard, AttemptLookup, AttemptRecorder, AttemptRef, Harness,
    WorkRouting,
};
use rpi_agent::StreamFn;
use rpi_ai::{
    AssistantMessage, AssistantMessageEvent as Event,
    AssistantMessageEventStreamProducer, Context, ErrorReason, Model, Provider,
    SimpleStreamOptions, StopReason, StreamingProtocolCompat,
    event_stream::create_assistant_message_event_stream_with_cancellation,
    model::{OpenaiCompletionsCompat, OpenaiThinkingFormat},
    providers::openai_completions::OpenAiCompletionsProvider,
    types::{Api, InputModality},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

// Probes stay pinned, even if the desktop can use other models.
const ROUTE: &str = "AIPC-qwen3.8-flash";
pub const CLOUD_ROUTES: [&str; 3] =
    ["AIPC-deepseek-v4.1-flash", ROUTE, "AIPC-deepseek-v4-flash"];

/// The first permitted text route determines the current input capabilities.
pub fn capabilities(catalog: &AvailableModels) -> (bool, Option<bool>) {
    let Some(routes) = permitted_routes(catalog, &CLOUD_ROUTES, 0).ok() else {
        return (false, None);
    };
    let Some(first) = routes.first() else {
        return (false, None);
    };
    let vision = catalog
        .cloud
        .iter()
        .find(|m| m.id == first.id)
        .and_then(|m| m.supports_vision);
    (true, vision)
}

// Only observed usageByTurn spellings. Catalog IDs stay exact.
fn matches_receipt(route: &str, model: &str) -> bool {
    model == route
        || (route == ROUTE && model == "qwen3.8-flash")
        || (route == "AIPC-deepseek-v4.1-flash"
            && model == "deepseek-v4.1-flash")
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
pub(crate) const ATTRIBUTION_LIMIT: usize = 16;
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
    priority: &'static [&'static str],
    required_level: u8,
    routes: Mutex<Vec<Model>>,
    request_limit: Option<usize>,
    turns: Mutex<Turns>,
    streams: Arc<ActiveStreams>,
    attempts: OnceLock<WorkspaceAttempts>,
}

struct WorkspaceAttempts {
    current: AttemptGuard,
    record: AttemptRecorder,
    lookup: AttemptLookup,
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

pub(crate) fn owner_key(id: i64) -> String {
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
    if entry.supports_vision == Some(true) {
        model.input.push(InputModality::Image);
    }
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

fn permitted_routes(
    catalog: &AvailableModels,
    routes: &[&str],
    required_level: u8,
) -> Result<Vec<Model>, String> {
    if catalog.effective_model_tier < i32::from(required_level) {
        return Err("cloud tier not enabled for this account".into());
    }
    let mut models = Vec::new();
    for (pos, &id) in routes.iter().enumerate() {
        if routes[..pos].contains(&id) {
            return Err("duplicate cloud route".into());
        }
        let Some(entry) = catalog.cloud.iter().find(|entry| entry.id == id)
        else {
            continue;
        };
        if entry.min_tier_level > catalog.effective_model_tier {
            continue;
        }
        models.push(entitled_model(catalog, id)?);
    }
    Ok(models)
}

// Pi emits Start as soon as it accepts a successful HTTP response. Only the
// very first event can be a pre-stream rejection. An SSE error body can
// imitate an HTTP error string, so never use this on a started stream.
fn unavailable_before_start(detail: &str) -> bool {
    let Some((status, body)) = detail
        .strip_prefix("http error ")
        .and_then(|s| s.split_once(": "))
    else {
        return false;
    };
    // Proxy errors, timeouts, unknown bodies, quota and auth errors do not
    // establish that the upstream rejected this particular model.
    if !matches!(
        status,
        "400" | "404" | "429" | "500" | "502" | "503" | "529"
    ) {
        return false;
    }
    // Only an unambiguous model rejection permits another billable request.
    // Extra signals or duplicate keys may contradict the stated code.
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Rejection<'a> {
        #[serde(borrow)]
        error: ModelError<'a>,
    }
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct ModelError<'a> {
        code: &'a str,
        #[serde(rename = "type")]
        kind: Option<&'a str>,
        message: Option<&'a str>,
    }
    let Ok(Rejection { error }) = serde_json::from_str(body) else {
        return false;
    };
    matches!(
        error.code,
        "model_not_found"
            | "model_unavailable"
            | "model_overloaded"
            | "no_available_channel"
    ) && error.kind.is_none_or(|kind| kind == error.code)
        && error.message.is_none_or(|msg| {
            msg == error.code
                || msg.eq_ignore_ascii_case(&error.code.replace('_', " "))
        })
}

// Pi shares its run token across tool steps and cancels it on exit.
// A rejected route consumes one request and stays skipped for this run.
struct RunBudget {
    signal: tokio_util::sync::CancellationToken,
    requests: usize,
    rejected: u8,
}

#[derive(Default)]
struct Turns {
    runs: BTreeMap<String, RunBudget>,
    total: usize,
    recent: VecDeque<Turn>,
}

struct Turn {
    #[cfg(test)]
    reservation: Option<String>,
    id: String,
    route: String,
    inference: String,
    outcome: Option<Value>,
}

// Never refund a transport failure. Keep all probe evidence; a long-running
// desktop binding retains only the most recent attempts, not a lifetime quota.
fn matches_work_session(target: &str, id: &str) -> bool {
    if target == id {
        return true;
    }
    id.strip_prefix(target)
        .and_then(|s| s.strip_prefix("/child/"))
        .is_some_and(|suffix| {
            uuid::Uuid::parse_str(suffix).is_ok_and(|v| {
                v.get_version_num() == 7 && v.to_string() == suffix
            })
        })
}

fn reserve(
    turns: &Mutex<Turns>,
    request_limit: Option<usize>,
    route: &str,
    run: Option<(&str, &tokio_util::sync::CancellationToken)>,
    inference: &str,
) -> Result<String, &'static str> {
    let mut turns = turns.lock().map_err(|_| "request count unavailable")?;
    if request_limit.is_some_and(|limit| turns.total >= limit) {
        return Err("inference request limit reached");
    }
    if let Some((name, signal)) = run {
        turns.runs.retain(|_, budget| !budget.signal.is_cancelled());
        let budget =
            turns
                .runs
                .entry(name.to_owned())
                .or_insert_with(|| RunBudget {
                    signal: signal.clone(),
                    requests: 0,
                    rejected: 0,
                });
        // Only a definitive pre-stream rejection can skip a route. It is
        // charged to the shared attempt budget above, but produced no turn.
        let completed_or_in_flight = budget
            .requests
            .saturating_sub(budget.rejected.count_ones() as usize);
        if completed_or_in_flight >= flowy_pa_harness::MAX_REQUESTS
            || signal.is_cancelled()
        {
            return Err("inference request limit reached or cancelled");
        }
        budget.requests += 1;
    }
    let id = uuid::Uuid::now_v7().to_string();
    if turns.recent.len() == REQUEST_LIMIT {
        turns.recent.pop_front();
    }
    turns.total = turns.total.saturating_add(1);
    turns.recent.push_back(Turn {
        #[cfg(test)]
        reservation: run.map(|(source, _)| source.to_owned()),
        id: id.clone(),
        route: route.to_owned(),
        inference: inference.to_owned(),
        outcome: None,
    });
    drop(turns);
    Ok(id)
}

fn valid_receipt_list(ids: &[String]) -> bool {
    let mut unique = std::collections::HashSet::new();
    ids.len() <= REQUEST_LIMIT
        && ids.iter().all(|id| {
            uuid::Uuid::parse_str(id).is_ok_and(|uuid| unique.insert(uuid))
        })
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

struct RoutePolicy {
    routes: &'static [&'static str],
    required_level: u8,
    request_limit: Option<usize>,
}

impl Gateway {
    fn check_service(auth: &AuthClient) -> Result<(), String> {
        let config = auth.config();
        if config.effective_base_url() != DEFAULT_BASE_URL
            || config.app != DEFAULT_APP
            || config.channel != DEFAULT_CHANNEL
        {
            return Err("default Flowy account service required".into());
        }
        Ok(())
    }

    /// Bind the session and catalog already confirmed by the account gate.
    /// This never fetches credentials or refreshes the catalog implicitly.
    pub(crate) fn for_session(
        auth: &AuthClient,
        auth_root: &Path,
        session: &Session,
        catalog: &AvailableModels,
    ) -> Result<Self, String> {
        Self::for_workspace(auth, auth_root, session, Some(catalog))
    }

    /// No catalog means only local operations. No model route exists until an
    /// authorized refresh. A non-default issuer cannot gain cloud routes.
    pub(crate) fn for_workspace(
        auth: &AuthClient,
        auth_root: &Path,
        session: &Session,
        catalog: Option<&AvailableModels>,
    ) -> Result<Self, String> {
        let routes: &'static [&'static str] = match Self::check_service(auth) {
            Ok(()) => &CLOUD_ROUTES,
            Err(_) if catalog.is_none() => &[],
            Err(error) => return Err(error),
        };
        let id = session
            .user_id
            .filter(|id| *id > 0)
            .ok_or(SESSION_CHANGED)?;
        if !auth_root.is_absolute() {
            return Err(SESSION_CHANGED.into());
        }
        Self::assemble(
            auth.clone(),
            SessionStore::for_config(auth_root.to_owned(), auth.config()),
            session,
            owner_key(id),
            catalog,
            RoutePolicy {
                routes,
                required_level: 0,
                request_limit: None,
            },
        )
    }

    /// Blocking probe with a shared, non-renewable request budget.
    pub fn connect(auth_root: &Path, limit: usize) -> Result<Self, String> {
        if !(1..=REQUEST_LIMIT).contains(&limit) {
            return Err("invalid account root or request limit".into());
        }
        Self::bind(auth_root, None, &[ROUTE], 0, Some(limit))
    }

    /// Blocking desktop login. Pi limits each run and the account service
    /// enforces its quota. Call off the UI thread and outside the async runtime.
    pub fn connect_account(
        auth_root: &Path,
        expected_uid: i64,
        routes: &'static [&'static str; 3],
        required_level: u8,
    ) -> Result<Self, String> {
        if expected_uid <= 0 {
            return Err(SESSION_CHANGED.into());
        }
        Self::bind(auth_root, Some(expected_uid), routes, required_level, None)
    }

    fn bind(
        auth_root: &Path,
        expected_uid: Option<i64>,
        routes: &'static [&'static str],
        required_level: u8,
        request_limit: Option<usize>,
    ) -> Result<Self, String> {
        if !auth_root.is_absolute() {
            return Err("invalid account root or request limit".into());
        }
        let auth = AuthClient::from_env();
        Self::check_service(&auth)?;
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
        Self::assemble(
            auth,
            store,
            &session,
            owner,
            Some(&catalog),
            RoutePolicy {
                routes,
                required_level,
                request_limit,
            },
        )
    }

    fn assemble(
        auth: AuthClient,
        store: SessionStore,
        session: &Session,
        owner: String,
        catalog: Option<&AvailableModels>,
        RoutePolicy {
            routes,
            required_level,
            request_limit,
        }: RoutePolicy,
    ) -> Result<Self, String> {
        let (eligible, model) = if let Some(catalog) = catalog {
            let eligible = permitted_routes(catalog, routes, required_level)?;
            let model =
                eligible.first().cloned().ok_or("no enabled cloud route")?;
            (eligible, model)
        } else {
            // Pi needs a logical identity. Dispatch only ever uses the current
            // physical routes and never sends a request to this identity.
            (
                Vec::new(),
                Model::new(
                    "flowy-workspace",
                    "Flowy",
                    Api::OpenaiCompletions,
                    "flowy",
                    DEFAULT_BASE_URL,
                ),
            )
        };
        let http = flowy_http::configure_async(reqwest::Client::builder())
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
            priority: routes,
            required_level,
            routes: Mutex::new(eligible),
            request_limit,
            turns: Mutex::default(),
            streams: Arc::default(),
            attempts: OnceLock::new(),
        }));
        gateway.check_owner()?;
        Ok(gateway)
    }

    /// The host fences catalog updates by account and generation. Keep
    /// Pi's logical binding stable while the permitted physical models change.
    pub fn refresh_catalog(&self, catalog: &AvailableModels) {
        if !self.is_revoked() {
            let routes = permitted_routes(
                catalog,
                self.0.priority,
                self.0.required_level,
            )
            .unwrap_or_default();
            *self
                .0
                .routes
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = routes;
        }
    }

    pub(crate) fn attach_attempts(
        &self,
        harness: &Harness,
    ) -> Result<(), String> {
        self.check_owner()?;
        self.0
            .attempts
            .set(WorkspaceAttempts {
                current: harness.attempt_guard(),
                record: harness.attempt_recorder(),
                lookup: harness.attempt_lookup(),
            })
            .map_err(|_| "account already bound to a workspace".into())
    }

    fn recorded_attempts(
        &self,
        input_id: &str,
    ) -> Result<Vec<AttemptRef>, String> {
        self.check_owner()?;
        let access = self.0.attempts.get().ok_or("workspace unavailable")?;
        let attempts = (access.lookup)(self.owner(), input_id)?;
        self.check_owner()?;
        let expected = if input_id.contains('/') {
            input_id.to_string()
        } else {
            format!("chat/{input_id}")
        };
        if attempts
            .iter()
            .any(|row| row.owner != self.owner() || row.session != expected)
        {
            return Err("attempt origin mismatch".into());
        }
        Ok(attempts)
    }

    /// Counts local reservations only. They do not prove remote execution or cost.
    pub fn reserved_attempts_for_input(
        &self,
        input_id: &str,
    ) -> Result<usize, String> {
        self.recorded_attempts(input_id).map(|rows| rows.len())
    }

    pub fn revoke(&self) {
        self.0.closed.store(true, Ordering::Release);
    }

    pub fn is_revoked(&self) -> bool {
        self.0.closed.load(Ordering::Acquire)
    }

    pub fn has_route(&self) -> bool {
        !self.is_revoked()
            && self.0.routes.lock().is_ok_and(|routes| !routes.is_empty())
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
        if self.is_revoked() {
            return Err(SESSION_CHANGED);
        }
        if let Some(session) = binding.store.load()
            && session.user_id.map_or(!binding.had_local_id, |id| {
                owner_key(id) == binding.owner
            })
            && <[u8; 32]>::from(Sha256::digest(&session.access_token))
                == binding.login
            && !self.is_revoked()
        {
            return Ok(session);
        }
        self.revoke();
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
        self.bound_stream(self.model(), None, None)
    }

    /// Read-only list of exact enabled catalog model IDs currently permitted
    /// in memory for this binding. Never performs I/O or acquires harness locks.
    pub(crate) fn available_models(&self) -> Vec<String> {
        if self.is_revoked() {
            return Vec::new();
        }
        let Ok(routes) = self.0.routes.lock() else {
            return Vec::new();
        };
        self.0
            .priority
            .iter()
            .copied()
            .filter(|&id| routes.iter().any(|route| route.id == id))
            .map(str::to_owned)
            .collect()
    }

    /// Formal work routing binding: read-only memory catalog plus exact or
    /// default work stream resolution through `Gateway::resolve_work`.
    pub(crate) fn work_routing(&self) -> WorkRouting {
        let catalog_gateway = self.clone();
        let resolve_gateway = self.clone();
        WorkRouting {
            catalog: Arc::new(move || catalog_gateway.available_models()),
            resolve: Arc::new(move |task, revision, depth, exact_model| {
                resolve_gateway.resolve_work(task, revision, depth, exact_model)
            }),
        }
    }

    /// Each Work revision has its own stream and Pi budget. Depth shapes
    /// the Work instructions, never the account tier or catalog priority.
    #[cfg(test)]
    pub(crate) fn work_resolver(&self) -> flowy_pa_harness::WorkResolver {
        let gateway = self.clone();
        Arc::new(move |task, revision, depth| {
            gateway.resolve_work(task, revision, depth, None)
        })
    }

    fn resolve_work(
        &self,
        task: &str,
        revision: u64,
        _depth: flowy_pa_harness::Depth,
        exact_model: Option<&str>,
    ) -> Result<(Model, StreamFn), String> {
        if task.is_empty()
            || task.contains('/')
            || revision == 0
            || self.is_revoked()
        {
            return Err("invalid or unavailable work".into());
        }
        let routes = self.0.routes.lock().map_err(|_| "routes unavailable")?;
        let (model, exact_route) = match exact_model {
            Some(requested) => {
                let exact = self
                    .0
                    .priority
                    .iter()
                    .copied()
                    .find(|&id| id == requested)
                    .ok_or("requested model unavailable")?;
                let selected = routes
                    .iter()
                    .find(|route| route.id == exact)
                    .cloned()
                    .ok_or("requested model unavailable")?;
                (selected, Some(exact))
            }
            None => (
                routes.first().cloned().ok_or("no enabled cloud route")?,
                None,
            ),
        };
        drop(routes);
        let target = format!("work/{task}/{revision}");
        let stream =
            self.bound_stream(model.clone(), Some(target), exact_route);
        Ok((model, stream))
    }

    fn bound_stream(
        &self,
        model: Model,
        target: Option<String>,
        exact_model: Option<&'static str>,
    ) -> StreamFn {
        let gateway = self.clone();
        Arc::new(move |requested, context, options| {
            // Register before spawn so even an unpolled task counts.
            let active = gateway.0.streams.enter();
            let (mut tx, rx) =
                create_assistant_message_event_stream_with_cancellation(
                    &options.signal,
                );
            let gateway = gateway.clone();
            let matched = requested == &model
                && match target.as_deref() {
                    Some(target) => options
                        .session_id
                        .as_deref()
                        .is_some_and(|id| matches_work_session(target, id)),
                    None => options
                        .session_id
                        .as_deref()
                        .is_none_or(|id| !id.starts_with("work/")),
                };
            let context = context.clone();
            let ceiling =
                if context.tools.iter().any(|tool| tool.name == "write") {
                    DOCUMENT_LIMIT
                } else {
                    OUTPUT_LIMIT
                };
            let run = options
                .session_id
                .clone()
                // Child contexts keep their own Pi identity. Accounting,
                // cancellation and routing always use the bound parent turn.
                .map(|id| (target.clone().unwrap_or(id), options.signal.clone()));
            let tokens = options.max_tokens.unwrap_or(ceiling).min(ceiling);
            let mut actual = model.id.clone();
            tokio::spawn(async move {
                let _active = active;
                let result = if matched {
                    gateway
                        .forward(
                            &context,
                            tokens,
                            &mut tx,
                            &mut actual,
                            run,
                            exact_model,
                        )
                        .await
                } else {
                    Err("model does not match account route")
                };
                if let Err(message) = result {
                    tx.push(Event::Error {
                        reason: ErrorReason::Error,
                        error: AssistantMessage::terminal(
                            Api::OpenaiCompletions,
                            "flowy",
                            actual,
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
        actual: &mut String,
        run: Option<(String, tokio_util::sync::CancellationToken)>,
        exact_model: Option<&'static str>,
    ) -> Result<(), &'static str> {
        let binding = &self.0;
        let rejected = run
            .as_ref()
            .and_then(|(id, _)| {
                let turns = binding.turns.lock().ok()?;
                turns
                    .runs
                    .get(id)
                    .filter(|r| !r.signal.is_cancelled())
                    .map(|r| r.rejected)
            })
            .unwrap_or(0);
        let needs_vision = context.messages.iter().any(|message| {
            let blocks = match message {
                rpi_ai::Message::User(user) => match &user.content {
                    rpi_ai::UserContent::Text(_) => return false,
                    rpi_ai::UserContent::Blocks(blocks) => blocks,
                },
                rpi_ai::Message::ToolResult(tool) => &tool.content,
                rpi_ai::Message::Assistant(assistant) => &assistant.content,
            };
            blocks
                .iter()
                .any(|block| matches!(block, rpi_ai::Content::Image(_)))
        });
        let eligible = |model: &Model| {
            !needs_vision || model.input.contains(&InputModality::Image)
        };
        let inference = uuid::Uuid::now_v7().to_string();
        'routes: for (index, &id) in binding.priority.iter().enumerate() {
            if exact_model.is_some_and(|exact| id != exact) {
                continue;
            }
            if rejected & (1 << index) != 0 {
                continue;
            }
            let session = self.current_session().await?;
            let signal = tx.cancellation_token();
            if signal.is_cancelled() || self.is_revoked() {
                return Err("request cancelled");
            }
            let Some(model) = binding
                .routes
                .lock()
                .map_err(|_| "routes unavailable")?
                .iter()
                .find(|m| m.id == id && eligible(m))
                .cloned()
            else {
                continue;
            };
            let origin = binding.attempts.get().zip(run.as_ref()).filter(
                |(_, (id, _))| {
                    id.starts_with("chat/")
                        || id.starts_with("work/")
                        || id.starts_with("report/")
                },
            );
            if let Some((access, (id, _))) = origin {
                (access.current)(id).map_err(|_| "input no longer active")?;
            }
            let turn = reserve(
                &binding.turns,
                binding.request_limit,
                &model.id,
                run.as_ref().map(|(name, token)| (name.as_str(), token)),
                &inference,
            )?;
            if let Some((access, (run_id, _))) = origin {
                let _ = (access.record)(AttemptRef {
                    owner: binding.owner.clone(),
                    session: run_id.clone(),
                    turn_id: turn.clone(),
                    inference: inference.clone(),
                    route: model.id.clone(),
                    reserved_at_ms: std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .ok()
                        .and_then(|time| u64::try_from(time.as_millis()).ok())
                        .unwrap_or_default(),
                });
                // Saving the attempt can block. Revalidate even on success:
                // a recorded reservation does not authorize transport.
                (access.current)(run_id)
                    .map_err(|_| "input no longer active")?;
            }
            if self.is_revoked()
                || signal.is_cancelled()
                || !binding
                    .routes
                    .lock()
                    .is_ok_and(|routes| routes.contains(&model))
            {
                return Err("request cancelled");
            }
            actual.clone_from(&model.id);
            let mut events = self
                .start_request(context, tokens, &model, signal, session, &turn)
                .await;
            let mut started = false;
            while let Some(event) = events.next().await {
                if let Event::Error { error, reason } = &event {
                    let detail =
                        error.error_message.as_deref().unwrap_or_default();
                    let retry = !started
                        && *reason == ErrorReason::Error
                        && unavailable_before_start(detail)
                        && !self.is_revoked()
                        && exact_model.is_none()
                        && binding.routes.lock().is_ok_and(|routes| {
                            binding
                                .priority
                                .iter()
                                .enumerate()
                                .skip(index + 1)
                                .any(|(next, id)| {
                                    rejected & (1 << next) == 0
                                        && routes.iter().any(|route| {
                                            route.id == *id && eligible(route)
                                        })
                                })
                        });
                    #[cfg(test)]
                    if binding.request_limit.is_some() {
                        println!(
                            "live_failure_shape {}",
                            acceptance::failure_shape(
                                detail, context, tokens, started
                            )
                        );
                    }
                    let class = failure_class(detail);
                    self.record(
                        &turn,
                        json!({"error":class, "before_start":!started}),
                    );
                    if retry {
                        // A model missing from the directory may reappear.
                        // Skip only explicit service rejections in this run.
                        if let Some((id, token)) = &run
                            && !token.is_cancelled()
                            && let Ok(mut turns) = binding.turns.lock()
                            && let Some(budget) = turns.runs.get_mut(id)
                        {
                            budget.rejected |= 1 << index;
                        }
                        continue 'routes;
                    }
                    return Err(class);
                }
                started = true;
                if let Event::Done { message, .. } = &event {
                    let outcome = completed_outcome(
                        context,
                        message,
                        tokens.min(model.max_tokens),
                        run.as_ref().map(|(session, _)| session.as_str()),
                    );
                    #[cfg(test)]
                    let outcome = if binding.request_limit.is_some() {
                        acceptance::call_shape(&turn, context, message, outcome)
                    } else {
                        outcome
                    };
                    self.record(&turn, outcome);
                }
                let terminal = event.is_terminal();
                if terminal {
                    self.current_session().await?;
                }
                if !tx.push(event).await || terminal {
                    return Ok(());
                }
            }
            return Err("inference closed without a final response");
        }
        Err("model service unavailable")
    }

    fn record(&self, turn: &str, outcome: Value) {
        if let Ok(mut turns) = self.0.turns.lock()
            && let Some(record) =
                turns.recent.iter_mut().find(|row| row.id == turn)
        {
            record.outcome = Some(outcome);
        }
    }

    async fn start_request(
        &self,
        context: &Context,
        tokens: u64,
        model: &Model,
        signal: tokio_util::sync::CancellationToken,
        session: Session,
        turn: &str,
    ) -> rpi_ai::AssistantMessageEventStream {
        let binding = &self.0;
        let provider =
            OpenAiCompletionsProvider::with_models_without_env_api_key(
                "flowy",
                Some(session.access_token),
                binding.http.clone(),
                vec![model.clone()],
            );
        // Rebuild options instead of inheriting caller headers or credentials.
        let options = SimpleStreamOptions {
            signal,
            headers: Some(BTreeMap::from([
                ("X-Flowy-Turn-Id".to_owned(), turn.to_owned()),
                ("X-Flowy-Session-Id".to_owned(), binding.session_id.clone()),
            ])),
            max_retries: Some(0),
            max_tokens: Some(tokens.clamp(1, model.max_tokens)),
            timeout: Some(Duration::from_secs(120)),
            stream_idle_timeout: Some(Duration::from_secs(45)),
            ..Default::default()
        };
        #[cfg(test)]
        if binding.request_limit.is_some() {
            println!(
                "live_transport {}",
                json!({"turn":turn,"route":model.id})
            );
        }
        provider.stream_simple(model, context, &options).await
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
        if !valid_receipt_list(ids) {
            return Err("invalid receipt list".into());
        }
        // Check the entire batch before issuing a single billing request.
        // A caller-supplied turn id is not evidence of current account ownership.
        {
            let attempts =
                self.0.turns.lock().map_err(|_| "attempts unavailable")?;
            if ids
                .iter()
                .any(|id| !attempts.recent.iter().any(|turn| turn.id == *id))
            {
                return Err("unknown account attempt".into());
            }
        }
        let pinned =
            (self.0.priority.len() == 1).then_some(self.0.model.id.as_str());
        let mut model = None::<String>;
        let mut turns: Vec<Value> = Vec::with_capacity(ids.len());
        let mut claimed = BTreeMap::<i64, usize>::new();
        let mut total = [0_i128; 3];
        let mut complete = !ids.is_empty();
        for id in ids {
            let session = self.session()?;
            let record = self.0.turns.lock().ok().and_then(|all| {
                let item = all.recent.iter().find(|t| t.id == *id)?;
                Some((
                    item.route.clone(),
                    item.outcome.clone(),
                    Some(item.inference.clone()),
                ))
            });
            let (actual, outcome, inference) =
                record.ok_or("attempt no longer available")?;
            let route = actual.as_str();
            match &model {
                Some(first) if first != route => {
                    model = Some("mixed".to_owned());
                }
                None => model = Some(actual.clone()),
                _ => {}
            }
            let usage = match self
                .0
                .auth
                .credits_usage_by_turn(&session.access_token, id)
            {
                Ok(usage) => usage,
                Err(AuthError::SessionExpired | AuthError::AuthRequired) => {
                    return Err(SESSION_CHANGED.into());
                }
                Err(_) => {
                    complete = false;
                    turns.push(json!({"turn_id":id,"route":route, "inference":inference,"outcome":outcome,"reconciled":false,"credits":null}));
                    continue;
                }
            };
            let mut amounts = reconcile(id, &usage, route);
            // A conflicting claim invalidates both attributions, even when
            // the later receipt would itself fail the amount checks.
            for call in usage.calls.iter().filter(|row| row.chat_id > 0) {
                if let Some(&previous) = claimed.get(&call.chat_id) {
                    let row = &mut turns[previous];
                    row["reconciled"] = Value::Bool(false);
                    for key in ["credits", "prompt_tokens", "completion_tokens"]
                    {
                        row[key] = Value::Null;
                    }
                    amounts = None;
                }
            }
            for call in usage.calls.iter().filter(|row| row.chat_id > 0) {
                claimed.entry(call.chat_id).or_insert(turns.len());
            }
            if let Some(values) = amounts {
                for (sum, value) in total.iter_mut().zip(values) {
                    *sum += i128::from(value);
                }
            } else {
                complete = false;
            }

            turns.push(json!({
                "outcome":outcome, "route":route, "inference":inference,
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
            "model": model.as_deref().or(pinned), "requests": ids.len(), "reconciled": complete,
            "credits": complete.then_some(credits), "prompt_tokens": complete.then_some(prompt),
            "completion_tokens": complete.then_some(completion), "turns": turns,
        }))
    }
}

// No text, arguments, provider payload or account identifiers.
fn completed_outcome(
    context: &Context,
    message: &AssistantMessage,
    limit: u64,
    session: Option<&str>,
) -> Value {
    // Main can narrow to just say after a decision. A report can have the
    // same tools, so use the bound session when it is available.
    let main = session.map_or_else(
        || context.tools.iter().any(|t| t.name == "chat_start"),
        |session| session.starts_with("chat/"),
    );
    let lane = if context.tools.iter().any(|t| matches!(t.name.as_str(),"write"|"edit")) {
        "work"
    } else if main {
        "main"
    } else if context.tools.is_empty() && context.messages.iter().any(|m| {
        matches!(m, rpi_ai::Message::ToolResult(t) if t.tool_name == "execute_action")
    }) {
        "work_summary"
    } else if context.tools.is_empty() {
        "probe"
    } else if session.is_some_and(|s| s.starts_with("work/")) {
        "work"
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
        rpi_ai::Content::ToolCall(c) if c.name == "chat_send" => Some(json!({
            "task_uuid": c.arguments["chatId"]
                .as_str()
                .is_some_and(|s| uuid::Uuid::parse_str(s).is_ok()),
            "message": c.arguments["text"].as_str().is_some_and(|m| !m.is_empty()),
            "keys": c.arguments.as_object().map(serde_json::Map::len)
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
    json!({"unavailable":misses,"send_shape":send_shape,"lane":lane,"stop":message.stop_reason.as_str(),"tools":tools,"limit":limit})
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
    let [credits, prompt, completion] = [
        call.credit_consumed?,
        call.prompt_tokens?,
        call.completion_tokens?,
    ];
    (usage.turn_id == id
        && call.chat_id > 0
        && usage.call_count == Some(1)
        && matches_receipt(route, &call.model_name)
        && call.call_status.eq_ignore_ascii_case("success")
        && prompt > 0
        && completion > 0
        && credits > 0
        && credits == usage.credits_consumed?)
        .then_some([credits, prompt, completion])
}

#[cfg(test)]
pub(crate) mod acceptance;
mod billing;
pub(crate) use billing::read_attribution;
#[cfg(test)]
mod billing_tests;
#[cfg(test)]
pub(crate) mod routing_tests;
#[cfg(test)]
mod work_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use flowy_account::{CloudModel, TurnCreditUsageCall};
    use std::collections::HashSet;

    #[test]
    fn active_editing_without_a_second_write_is_still_work() {
        let mut context = Context::new(Vec::new());
        context.tools.push(rpi_ai::Tool {
            name: "edit".into(),
            description: String::new(),
            parameters: json!({"type":"object"}).into(),
            constrained_sampling: None,
        });
        let (model, _) = crate::fixture::sample();
        let message =
            AssistantMessage::empty(model.api, model.provider, model.id, 0);
        assert_eq!(
            completed_outcome(&context, &message, OUTPUT_LIMIT, None)["lane"],
            "work"
        );
    }

    #[test]
    fn chat_send_shape_reads_chat_id_and_text_without_echoing_arguments() {
        let mut context = Context::new(Vec::new());
        context.tools.push(rpi_ai::Tool {
            name: "chat_send".into(),
            description: String::new(),
            parameters: json!({"type":"object"}).into(),
            constrained_sampling: None,
        });
        let (model, _) = crate::fixture::sample();
        let mut message =
            AssistantMessage::empty(model.api, model.provider, model.id, 0);
        let chat_id = "550e8400-e29b-41d4-a716-446655440000";
        let secret = "PRIVATE_TEXT";
        for (args, expected) in [
            (
                json!({"chatId": chat_id, "text": secret}),
                json!({"task_uuid": true, "message": true, "keys": 2}),
            ),
            (
                json!({"task": chat_id, "message": secret}),
                json!({"task_uuid": false, "message": false, "keys": 2}),
            ),
            (
                json!({"chatId": "PRIVATE_ID", "text": ""}),
                json!({"task_uuid": false, "message": false, "keys": 2}),
            ),
        ] {
            message.content.clear();
            message.content.push(rpi_ai::Content::tool_call(
                "PRIVATE_CALL",
                "chat_send",
                args,
            ));
            let outcome =
                completed_outcome(&context, &message, OUTPUT_LIMIT, None);
            assert_eq!(outcome["send_shape"], expected);
            let text = outcome.to_string();
            for needle in [chat_id, secret, "PRIVATE_ID", "PRIVATE_CALL"] {
                assert!(!text.contains(needle));
            }
        }
    }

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
                        let _ =
                            reserve(&turns, Some(24), ROUTE, None, "fixture");
                    }
                });
            }
        });
        assert!(reserve(&turns, Some(24), ROUTE, None, "fixture").is_err());
        let ids: Vec<_> = turns
            .into_inner()
            .unwrap()
            .recent
            .into_iter()
            .map(|turn| turn.id)
            .collect();
        assert_eq!(ids.len(), 24);
        assert_eq!(ids.iter().collect::<HashSet<_>>().len(), 24);
        assert!(
            ids.iter()
                .all(|id| id.len() <= flowy_account::MAX_TURN_ID_LEN)
        );
    }

    #[test]
    fn desktop_retains_recent_turns_without_a_probe_lifetime_limit() {
        let turns = Mutex::new(Turns::default());
        let first = reserve(&turns, None, ROUTE, None, "fixture").unwrap();
        for _ in 0..REQUEST_LIMIT {
            reserve(&turns, None, ROUTE, None, "fixture").unwrap();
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
            call_count: Some(1),
            credits_consumed: Some(4),
            calls: vec![TurnCreditUsageCall {
                chat_id: 1,
                model_name: ROUTE.into(),
                prompt_tokens: Some(20),
                completion_tokens: Some(10),
                credit_consumed: Some(4),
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
        row.call_count = Some(2);
        assert_eq!(reconcile("a", &row, ROUTE), None);
        row.call_count = Some(1);
        row.calls.push(row.calls[0].clone());
        assert_eq!(reconcile("a", &row, ROUTE), None);
        row.calls.pop();
        row.calls[0].call_status = "pending".into();
        assert_eq!(reconcile("a", &row, ROUTE), None);
        row.calls[0].call_status = "success".into();
        row.credits_consumed = Some(0);
        assert_eq!(reconcile("a", &row, ROUTE), None);
        // An explicit zero is not proof of a positive settled charge.
        row.calls[0].credit_consumed = Some(0);
        assert_eq!(reconcile("a", &row, ROUTE), None);
        row.credits_consumed = Some(4);
        row.calls[0].credit_consumed = Some(4);
        row.calls[0].model_name = "deepseek-v4.1-flash".into();
        assert_eq!(reconcile("a", &row, ROUTE), None);
        assert_eq!(reconcile("a", &row, CLOUD_ROUTES[0]), Some([4, 20, 10]));
        assert_eq!(reconcile("a", &row, CLOUD_ROUTES[2]), None);
        assert!(!matches_receipt(CLOUD_ROUTES[0], "deepseek-v4.1-flash "));
        assert!(!matches_receipt(CLOUD_ROUTES[2], "deepseek-v4-flash"));
        assert!(!matches_receipt("AIPC-extra", "extra"));
        row.calls[0].model_name = "another model".into();
        assert_eq!(reconcile("a", &row, ROUTE), None);
        row.calls.clear();
        assert_eq!(reconcile("a", &row, ROUTE), None);
    }
}
