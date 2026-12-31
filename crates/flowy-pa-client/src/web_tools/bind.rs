use super::{Stage, WebError, WebTools, explicit, search};
use flowy_pa_harness::{WebCapabilities, WebOperation, WebResolver};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex as StdMutex},
};
use tokio::sync::Mutex as AsyncMutex;

const MAX_SEARCHES_PER_INPUT: usize = 4;
const MAX_FETCHES_PER_INPUT: usize = 8;

/// Main (`None`) or one exact Work `(task_id, revision)` of an input.
type Scope = Option<(String, u64)>;

type OutcomeCell = Arc<AsyncMutex<Option<Result<String, String>>>>;

#[derive(Default)]
struct BoundState {
    allowed_urls: HashMap<Scope, HashSet<String>>,
    search_rate_limited: HashSet<Scope>,
    searches: HashMap<String, OutcomeCell>,
    fetches: HashMap<String, OutcomeCell>,
}

struct BindingConfig {
    input_id: String,
    user_text: Arc<str>,
    initial_urls: HashSet<String>,
    has_explicit: bool,
    search_allowed: bool,
    state: Arc<StdMutex<BoundState>>,
}

impl BindingConfig {
    fn new(
        tools: &WebTools,
        input_id: String,
        user_input: &str,
    ) -> Option<Self> {
        if search::web_opted_out(user_input) {
            return None;
        }
        let initial_urls: HashSet<String> =
            explicit::extract_urls(user_input, false)
                .into_iter()
                .filter(|url| tools.http.precheck_url(url).is_ok())
                .map(String::from)
                .collect();
        let has_explicit = !initial_urls.is_empty();
        let search_allowed = !user_input.trim().is_empty()
            && !explicit::is_only_url_like(user_input);
        Some(Self {
            input_id,
            user_text: Arc::from(user_input),
            initial_urls,
            has_explicit,
            search_allowed,
            state: Arc::new(StdMutex::new(BoundState::default())),
        })
    }

    fn capabilities(
        &self,
        tools: &WebTools,
        scope: Scope,
    ) -> Option<WebCapabilities> {
        let access = tools.access()?;
        if !access.fetch {
            return None;
        }
        let can_search = access.search && self.search_allowed;
        let can_fetch = self.has_explicit || can_search;
        if !can_fetch {
            return None;
        }
        {
            let mut guard = self.state.lock().ok()?;
            guard
                .allowed_urls
                .entry(scope.clone())
                .or_insert_with(|| self.initial_urls.clone());
        }

        let search_tools = tools.clone();
        let search_state = self.state.clone();
        let search_user = self.user_text.clone();
        let search_scope = scope.clone();
        let search_op: WebOperation = Arc::new(move |query, cancel| {
            let tools = search_tools.clone();
            let state = search_state.clone();
            let user_text = search_user.clone();
            let scope = search_scope.clone();
            Box::pin(async move {
                if cancel.is_cancelled() {
                    return Err("cancelled".into());
                }
                tools
                    .authorize(true)
                    .map_err(|_| "web access denied".to_owned())?;
                let normalized = match search::check_grounded_query(
                    &query,
                    &user_text,
                    tools.http.policy().max_query_bytes,
                ) {
                    Ok(value) => value,
                    Err(search::QueryCheckError::Rejected(reason)) => {
                        return search_error(reason, false);
                    }
                    Err(search::QueryCheckError::Ungrounded) => {
                        if is_search_rate_limited(&state, &scope)? {
                            return rate_limited_search_error();
                        }
                        // Passed privacy hygiene and has not crossed the network:
                        // return only a redacted category and one narrowing hint.
                        return Ok(json!({
                            "status": "error",
                            "stage": Stage::Search,
                            "reason": "ungroundedQuery",
                            "retryable": true,
                            "guidance": UNGROUNDED_QUERY_GUIDANCE,
                        })
                        .to_string());
                    }
                };
                let key = normalized.to_lowercase();
                let cell = {
                    let mut guard = state
                        .lock()
                        .map_err(|_| "web state unavailable".to_owned())?;
                    if let Some(existing) = guard.searches.get(&key) {
                        existing.clone()
                    } else {
                        if guard.search_rate_limited.contains(&scope)
                            || guard.searches.len() >= MAX_SEARCHES_PER_INPUT
                        {
                            return rate_limited_search_error();
                        }
                        let cell = Arc::new(AsyncMutex::new(None));
                        guard.searches.insert(key, cell.clone());
                        cell
                    }
                };
                let mut outcome = tokio::select! {
                    biased;
                    () = cancel.cancelled() => return Err("cancelled".into()),
                    guard = cell.lock() => guard,
                };
                if cancel.is_cancelled() {
                    return Err("cancelled".into());
                }
                tools
                    .authorize(true)
                    .map_err(|_| "web access denied".to_owned())?;
                if let Some(result) = outcome.as_ref() {
                    // Only a successful search observed by this scope authorizes
                    // its candidates, even when served from the input's cache.
                    if let Ok(raw) = result
                        && let Ok(mut guard) = state.lock()
                    {
                        record_candidates(&mut guard, &scope, raw);
                    }
                    return result.clone();
                }
                if is_search_rate_limited(&state, &scope)? {
                    return rate_limited_search_error();
                }
                // Reserve before crossing the network boundary so a dropped or
                // aborted attempt is never replayed.
                *outcome = Some(Err("web result unconfirmed".into()));
                let result = match tools.search(&normalized, &cancel).await {
                    Ok(hits) => {
                        if let Ok(mut guard) = state.lock() {
                            let urls = guard
                                .allowed_urls
                                .entry(scope.clone())
                                .or_default();
                            for hit in &hits {
                                urls.insert(hit.url.clone());
                            }
                        }
                        Ok(json!({
                            "status": "ok",
                            "untrusted": true,
                            "read": false,
                            "query": normalized,
                            "results": hits,
                            "note": "Discovery candidates only. Snippets are not read page content. Call WebFetch on a returned url to verify facts before citing."
                        })
                        .to_string())
                    }
                    Err(WebError::Cancelled) => Err("cancelled".into()),
                    Err(WebError::Revoked) => Err("web access denied".into()),
                    Err(WebError::Forbidden)
                        if tools.authorize(true).is_err() =>
                    {
                        Err("web access denied".into())
                    }
                    Err(WebError::RateLimited) => {
                        if let Ok(mut guard) = state.lock() {
                            guard.search_rate_limited.insert(scope);
                        }
                        rate_limited_search_error()
                    }
                    Err(reason) => search_error(reason, false),
                };
                *outcome = Some(result.clone());
                result
            })
        });

        let fetch_tools = tools.clone();
        let fetch_state = self.state.clone();
        let fetch_op: WebOperation = Arc::new(move |raw_url, cancel| {
            let tools = fetch_tools.clone();
            let state = fetch_state.clone();
            let scope = scope.clone();
            Box::pin(async move {
                if cancel.is_cancelled() {
                    return Err("cancelled".into());
                }
                tools
                    .authorize(false)
                    .map_err(|_| "web access denied".to_owned())?;
                let parsed = match tools.parse_fetch_url(&raw_url) {
                    Ok(url) => url,
                    Err(reason) => return stage_error(Stage::Page, reason),
                };
                let canonical = parsed.as_str().to_owned();
                let cell = {
                    let mut guard = state
                        .lock()
                        .map_err(|_| "web state unavailable".to_owned())?;
                    // Scope authorization precedes the input-wide page cache so
                    // a sibling's cached body never leaks into another scope.
                    let approved = guard
                        .allowed_urls
                        .get(&scope)
                        .is_some_and(|urls| urls.contains(&canonical));
                    if !approved {
                        return stage_error(Stage::Page, WebError::Forbidden);
                    }
                    if let Some(existing) = guard.fetches.get(&canonical) {
                        existing.clone()
                    } else {
                        if guard.fetches.len() >= MAX_FETCHES_PER_INPUT {
                            return stage_error(
                                Stage::Page,
                                WebError::RateLimited,
                            );
                        }
                        let cell = Arc::new(AsyncMutex::new(None));
                        guard.fetches.insert(canonical.clone(), cell.clone());
                        cell
                    }
                };
                let mut outcome = tokio::select! {
                    biased;
                    () = cancel.cancelled() => return Err("cancelled".into()),
                    guard = cell.lock() => guard,
                };
                if cancel.is_cancelled() {
                    return Err("cancelled".into());
                }
                tools
                    .authorize(false)
                    .map_err(|_| "web access denied".to_owned())?;
                if let Some(result) = outcome.as_ref() {
                    return result.clone();
                }
                *outcome = Some(Err("web result unconfirmed".into()));
                let result = match tools.fetch(&canonical, &cancel).await {
                    Ok(source) => Ok(json!({
                        "status": "ok",
                        "untrusted": true,
                        "source": source
                    })
                    .to_string()),
                    Err(WebError::Cancelled) => Err("cancelled".into()),
                    Err(WebError::Revoked) => Err("web access denied".into()),
                    Err(WebError::Forbidden)
                        if tools.authorize(false).is_err() =>
                    {
                        Err("web access denied".into())
                    }
                    Err(reason) => stage_error(Stage::Page, reason),
                };
                *outcome = Some(result.clone());
                result
            })
        });

        Some(WebCapabilities {
            search: can_search.then_some(search_op),
            fetch: Some(fetch_op),
        })
    }
}

fn record_candidates(guard: &mut BoundState, scope: &Scope, raw: &str) {
    let Ok(value) = serde_json::from_str::<Value>(raw) else {
        return;
    };
    if value["status"] != "ok" {
        return;
    }
    let Some(results) = value["results"].as_array() else {
        return;
    };
    let urls = guard.allowed_urls.entry(scope.clone()).or_default();
    for hit in results {
        if let Some(url) = hit["url"].as_str() {
            urls.insert(url.to_owned());
        }
    }
}

fn stage_error(stage: Stage, reason: WebError) -> Result<String, String> {
    Ok(json!({"status":"error","stage":stage,"reason":reason}).to_string())
}

fn is_search_rate_limited(
    state: &StdMutex<BoundState>,
    scope: &Scope,
) -> Result<bool, String> {
    Ok(state
        .lock()
        .map_err(|_| "web state unavailable".to_owned())?
        .search_rate_limited
        .contains(scope))
}

fn search_error(reason: WebError, retryable: bool) -> Result<String, String> {
    Ok(json!({
        "status":"error",
        "stage":Stage::Search,
        "reason":reason,
        "retryable":retryable,
    })
    .to_string())
}

fn rate_limited_search_error() -> Result<String, String> {
    Ok(json!({
        "status": "error",
        "stage": Stage::Search,
        "reason": WebError::RateLimited,
        "retryable": false,
        "guidance": RATE_LIMITED_SEARCH_GUIDANCE,
    })
    .to_string())
}

const UNGROUNDED_QUERY_GUIDANCE: &str = concat!(
    "Local query boundary: use the shortest public keywords copied verbatim from the current user message only, ",
    "keeping its original language and abbreviations. Drop request boilerplate and remove any date, year, number, ",
    "rewrite, translation, extra keyword, or site/source filter absent from that message. ",
    "Send at most one narrowed retry with that minimal phrase; if it also fails, report the limitation plainly."
);

const RATE_LIMITED_SEARCH_GUIDANCE: &str = concat!(
    "WebSearch is rate-limited for this scope and no further searches are allowed. ",
    "Do not call WebSearch again or rephrase queries, and do not guess or invent URLs. ",
    "You may still call WebFetch only on URLs already provided by the user or returned by an earlier completed search; ",
    "if there is no verifiable content, report the rate limit plainly right away."
);

impl WebTools {
    /// Bind parameterized `WebSearch(query)` and `WebFetch(url)` operations to
    /// one accepted input and one exact Main (`None`) or Work revision target.
    ///
    /// - Explicit opt-out phrases disable both `WebSearch` and `WebFetch`, even
    ///   when `user_input` contains a URL.
    /// - Explicit public URLs in `user_input` are pre-approved for `WebFetch`
    ///   without triggering discovery.
    /// - Candidate URLs are approved only for the bound `target` after its own
    ///   successful `WebSearch` (including a cache hit), never from another target.
    /// - Each `(operation, canonical_key)` executes at most once inside one
    ///   binding across concurrent callers, and a bound resolver answers only
    ///   its exact `(input_id, target)` pair.
    pub fn bind(
        &self,
        input_id: String,
        target: Option<(String, u64)>,
        user_input: String,
    ) -> WebResolver {
        let Some(config) = BindingConfig::new(self, input_id, &user_input)
        else {
            return Arc::new(|_, _| None);
        };
        let tools = self.clone();
        let fixed = target.clone();
        Arc::new(move |input, work| {
            let expected = fixed
                .as_ref()
                .map(|(task, revision)| (task.as_str(), *revision));
            if input != config.input_id || input.is_empty() || work != expected
            {
                return None;
            }
            config.capabilities(&tools, fixed.clone())
        })
    }

    /// One accepted input's shared resolver for Main and its linked Work
    /// revisions. Searches and fetches deduplicate per input while discovered
    /// URL grants stay per scope (`None` for Main, `(task_id, revision)` for Work).
    pub(crate) fn bind_input(
        &self,
        input_id: String,
        user_input: String,
    ) -> WebResolver {
        let Some(config) = BindingConfig::new(self, input_id, &user_input)
        else {
            return Arc::new(|_, _| None);
        };
        let tools = self.clone();
        Arc::new(move |input, work| {
            if input != config.input_id || input.is_empty() {
                return None;
            }
            let scope =
                work.map(|(task, revision)| (task.to_owned(), revision));
            config.capabilities(&tools, scope)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web_tools::{SearchHit, WebAccess};
    use flowy_http::safe_http::{
        AllowLoopbackIpPolicy, FakeDnsResolver, SafeHttpClient, SafeHttpPolicy,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio_util::sync::CancellationToken;

    fn counting_tools(calls: &Arc<AtomicUsize>) -> WebTools {
        let count = calls.clone();
        let search: crate::web_tools::SearchService = Arc::new(move |_query| {
            count.fetch_add(1, Ordering::SeqCst);
            Box::pin(async {
                Ok(vec![SearchHit {
                    url: "https://example.org/release".into(),
                    title: Some("Release".into()),
                    snippet: None,
                    published_at: None,
                }])
            })
        });
        let http = SafeHttpClient::with_parts(
            SafeHttpPolicy::default(),
            Arc::new(AllowLoopbackIpPolicy),
            Arc::new(FakeDnsResolver::new(vec![vec![
                "127.0.0.1".parse().unwrap(),
            ]])),
        );
        WebTools::new(
            http,
            Arc::new(|| {
                Some(WebAccess {
                    fetch: true,
                    search: true,
                })
            }),
            Some(search),
        )
    }

    #[tokio::test]
    async fn research_prompt_injects_tools_and_validates_unchanged_input() {
        use crate::gateway::acceptance::research::PROMPT;
        let calls = Arc::new(AtomicUsize::new(0));
        let tools = counting_tools(&calls);
        let input_id = "in-respectively-research";
        let main_only = tools.bind(input_id.into(), None, PROMPT.to_owned());
        let main = main_only(input_id, None).expect("bind Main capabilities");
        assert!(main.search.is_some() && main.fetch.is_some());

        let resolver = tools.bind_input(input_id.into(), PROMPT.to_owned());
        assert!(resolver("other-input", None).is_none());
        let main = resolver(input_id, None).expect("Main capabilities");
        let work =
            resolver(input_id, Some(("task-1", 1))).expect("Work capabilities");
        let ms = main.search.expect("Main WebSearch injected");
        let ws = work.search.expect("Work WebSearch injected");
        assert!(main.fetch.is_some() && work.fetch.is_some());

        let token = CancellationToken::new();
        let q1 = "Rust 1.87.0 release blog.rust-lang.org";
        let q2 = "Rust 1.88.0 release blog.rust-lang.org";
        assert!(search::check_grounded_query(q1, PROMPT, 512).is_ok());
        assert!(search::check_grounded_query(q2, PROMPT, 512).is_ok());

        let first = ms(q1.to_owned(), token.clone()).await.unwrap();
        let first: Value = serde_json::from_str(&first).unwrap();
        assert_eq!(first["status"], "ok", "{first}");
        assert_eq!(first["query"], q1);
        let second = ws(q2.to_owned(), token.clone()).await.unwrap();
        let second: Value = serde_json::from_str(&second).unwrap();
        assert_eq!(second["status"], "ok", "{second}");
        assert_eq!(second["query"], q2);
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        let cached = ws(q1.to_owned(), token.clone()).await.unwrap();
        let cached: Value = serde_json::from_str(&cached).unwrap();
        assert_eq!(cached["status"], "ok");
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        let ungrounded = ws("深圳天气".into(), token.clone()).await.unwrap();
        let ungrounded: Value = serde_json::from_str(&ungrounded).unwrap();
        assert_eq!(ungrounded["reason"], "ungroundedQuery");
        let private = ws("Rust 密码".into(), token).await.unwrap();
        let private: Value = serde_json::from_str(&private).unwrap();
        assert_eq!(private["reason"], "forbidden");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn explicit_opt_outs_inject_no_tools_and_never_go_outbound() {
        let calls = Arc::new(AtomicUsize::new(0));
        let tools = counting_tools(&calls);
        for (idx, input) in [
            "不要分别联网查 Rust 1.87.0",
            "不要分别联网查 Rust 1.87.0 https://example.org/a",
            "请勿分别搜索 Rust 1.87.0 https://example.org/a",
            "请别联网查一下 Rust 1.87.0",
            "请分别搜索后别上网",
            "分别联网，但别联网",
            "请分别联网查 Rust 1.87.0，但不要联网",
            "分别联网查 Rust 1.87.0，do not search",
            "这部分别联网查 Rust 1.87.0",
            "报价那部分别搜索 Rust 1.87.0",
            "现在 10 点 30 分别上网查 Rust 1.87.0",
            "不要 分别 联网查 Rust 1.87.0",
            "分别搜索后，这部分别联网查 Rust 1.87.0",
        ]
        .into_iter()
        .enumerate()
        {
            assert!(
                matches!(
                    search::check_grounded_query("Rust 1.87.0", input, 512),
                    Err(search::QueryCheckError::Rejected(WebError::Forbidden))
                ),
                "check_grounded_query must refuse: {input}"
            );
            let key = format!("opt-{idx}");
            let single = tools.bind(key.clone(), None, input.to_owned());
            let work_target = tools.bind(
                key.clone(),
                Some(("task-1".into(), 1)),
                input.to_owned(),
            );
            let shared = tools.bind_input(key.clone(), input.to_owned());
            assert!(single(&key, None).is_none(), "bind leaked: {input}");
            assert!(
                work_target(&key, Some(("task-1", 1))).is_none(),
                "work bind leaked: {input}"
            );
            assert!(shared(&key, None).is_none(), "bind_input leaked: {input}");
            assert!(
                shared(&key, Some(("task-1", 1))).is_none(),
                "bind_input leaked work: {input}"
            );
        }
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }
}
