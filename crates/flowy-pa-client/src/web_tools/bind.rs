use super::{Stage, WebError, WebTools, explicit, search};
use flowy_pa_harness::{WebCapabilities, WebOperation, WebResolver};
use serde_json::json;
use std::{
    collections::{HashMap, HashSet},
    sync::{Arc, Mutex as StdMutex},
};
use tokio::sync::Mutex as AsyncMutex;

const MAX_SEARCHES_PER_INPUT: usize = 4;
const MAX_FETCHES_PER_INPUT: usize = 8;

type OutcomeCell = Arc<AsyncMutex<Option<Result<String, String>>>>;

struct BoundState {
    allowed_urls: HashSet<String>,
    searches: HashMap<String, OutcomeCell>,
    fetches: HashMap<String, OutcomeCell>,
}

fn stage_error(stage: Stage, reason: WebError) -> Result<String, String> {
    Ok(json!({"status":"error","stage":stage,"reason":reason}).to_string())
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

const UNGROUNDED_QUERY_GUIDANCE: &str = concat!(
    "Local query boundary: use the shortest public keywords copied verbatim from the current user message only, ",
    "keeping its original language and abbreviations. Drop request boilerplate and remove any date, year, number, ",
    "rewrite, translation, extra keyword, or site/source filter absent from that message. ",
    "Send at most one narrowed retry with that minimal phrase; if it also fails, report the limitation plainly."
);

impl WebTools {
    /// Bind parameterized `WebSearch(query)` and `WebFetch(url)` operations to
    /// one accepted input and optional Work revision.
    ///
    /// - Explicit opt-out phrases disable both `WebSearch` and `WebFetch`, even
    ///   when `user_input` contains a URL.
    /// - Explicit public URLs in `user_input` are pre-approved for `WebFetch`
    ///   without triggering discovery.
    /// - Candidate URLs discovered by `WebSearch` join the same input's
    ///   approved `WebFetch` allowlist (shared across Main and its bound Work).
    /// - Each `(operation, canonical_key)` executes at most once across
    ///   concurrent callers, Main/Work, and aborted/dropped attempts.
    pub fn bind(
        &self,
        input_id: String,
        target: Option<(String, u64)>,
        user_input: String,
    ) -> WebResolver {
        if search::web_opted_out(&user_input) {
            return Arc::new(|_, _| None);
        }
        let initial_urls: HashSet<String> =
            explicit::extract_urls(&user_input, false)
                .into_iter()
                .filter(|url| self.http.precheck_url(url).is_ok())
                .map(String::from)
                .collect();
        let has_explicit = !initial_urls.is_empty();
        let search_allowed = !user_input.trim().is_empty()
            && !explicit::is_only_url_like(&user_input);
        let state = Arc::new(StdMutex::new(BoundState {
            allowed_urls: initial_urls,
            searches: HashMap::new(),
            fetches: HashMap::new(),
        }));
        let user_text: Arc<str> = Arc::from(user_input);

        let search_tools = self.clone();
        let search_state = state.clone();
        let search_user = user_text.clone();
        let search_op: WebOperation = Arc::new(move |query, cancel| {
            let tools = search_tools.clone();
            let state = search_state.clone();
            let user_text = search_user.clone();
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
                        if guard.searches.len() >= MAX_SEARCHES_PER_INPUT {
                            return search_error(WebError::RateLimited, false);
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
                    return result.clone();
                }
                // Reserve before crossing the network boundary so a dropped or
                // aborted attempt is never replayed.
                *outcome = Some(Err("web result unconfirmed".into()));
                let result = match tools.search(&normalized, &cancel).await {
                    Ok(hits) => {
                        if let Ok(mut guard) = state.lock() {
                            for hit in &hits {
                                guard.allowed_urls.insert(hit.url.clone());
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
                    Err(reason) => search_error(reason, false),
                };
                *outcome = Some(result.clone());
                result
            })
        });

        let fetch_tools = self.clone();
        let fetch_state = state;
        let fetch_op: WebOperation = Arc::new(move |raw_url, cancel| {
            let tools = fetch_tools.clone();
            let state = fetch_state.clone();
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
                    if !guard.allowed_urls.contains(&canonical) {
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

        let tools = self.clone();
        Arc::new(move |input, work| {
            let expected = target
                .as_ref()
                .map(|(task, revision)| (task.as_str(), *revision));
            if input != input_id || input.is_empty() || work != expected {
                return None;
            }
            let access = tools.access()?;
            if !access.fetch {
                return None;
            }
            let can_search = access.search && search_allowed;
            let can_fetch = has_explicit || can_search;
            if !can_fetch {
                return None;
            }
            Some(WebCapabilities {
                search: can_search.then(|| search_op.clone()),
                fetch: Some(fetch_op.clone()),
            })
        })
    }
}
