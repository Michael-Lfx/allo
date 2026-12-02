//! Parallel adapter for `web_search`.
//!
//! Protocol facts come from the probe recorded in
//! `docs/architecture/web-tools.md` (2026-12-02): no `initialize`, no session
//! id, SSE replies, and a `web_search` tool taking `objective` plus
//! `search_queries[]`. The server also offers `web_fetch` and
//! `send_feedback`; this adapter never calls them.

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use flowy_agent_core::CancelToken;
use flowy_mcp::RemoteError;
use flowy_mcp::remote::{
    CallToolOutput, RemoteMcpClient, RemoteProfile, RemoteTool,
};
use serde_json::{Value, json};

use super::host::RemoteToolHost;
use crate::web_tools::types::{
    ProviderError, ProviderOutcome, SearchProvider, SearchRequest, SearchResult,
};

/// Public Parallel MCP endpoint.
pub const PARALLEL_ENDPOINT: &str = "https://mcp.parallel.ai/mcp";

const PROVIDER_ID: &str = "parallel";
const TOOL_NAME: &str = "web_search";
const ARG_OBJECTIVE: &str = "objective";
const ARG_QUERIES: &str = "search_queries";
/// How long a successful `tools/list` check stays valid.
const READY_TTL: Duration = Duration::from_secs(600);

/// Parallel search backend.
pub struct ParallelProvider {
    host: Arc<dyn RemoteToolHost>,
    ready_until: Mutex<Option<Instant>>,
}

impl fmt::Debug for ParallelProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ParallelProvider").finish_non_exhaustive()
    }
}

impl ParallelProvider {
    /// Provider talking to the real endpoint. Building it does not touch the
    /// network.
    ///
    /// # Errors
    /// Fails when the HTTP client cannot be built.
    pub fn new() -> Result<Self, RemoteError> {
        let client =
            RemoteMcpClient::new(PARALLEL_ENDPOINT, RemoteProfile::default())?;
        Ok(Self::with_host(Arc::new(client)))
    }

    /// Provider over any host (fixtures in tests).
    #[must_use]
    pub fn with_host(host: Arc<dyn RemoteToolHost>) -> Self {
        Self {
            host,
            ready_until: Mutex::new(None),
        }
    }

    fn is_ready(&self) -> bool {
        self.ready_until
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some_and(|until| until > Instant::now())
    }

    fn set_ready(&self, until: Option<Instant>) {
        *self
            .ready_until
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = until;
    }
}

#[async_trait]
impl SearchProvider for ParallelProvider {
    fn id(&self) -> &'static str {
        PROVIDER_ID
    }

    async fn ensure_ready(
        &self,
        deadline: Instant,
        cancel: &CancelToken,
    ) -> Result<(), ProviderError> {
        if self.is_ready() {
            return Ok(());
        }
        let tools = self
            .host
            .list_tools(deadline, cancel)
            .await
            .map_err(|error| ProviderError::from(&error))?;
        validate_tools(&tools)?;
        self.set_ready(Some(Instant::now() + READY_TTL));
        Ok(())
    }

    async fn search(
        &self,
        request: &SearchRequest,
        deadline: Instant,
        cancel: &CancelToken,
    ) -> ProviderOutcome {
        if let Err(error) = self.ensure_ready(deadline, cancel).await {
            return ProviderOutcome::TransportError(error);
        }
        let arguments = build_arguments(request);
        match self
            .host
            .call_tool(TOOL_NAME, arguments, deadline, cancel)
            .await
        {
            Ok(output) => interpret(output, request.max_results()),
            Err(error) => {
                // The server may have changed shape; check again next time.
                if matches!(
                    error,
                    RemoteError::Protocol(_) | RemoteError::Rpc { .. }
                ) {
                    self.set_ready(None);
                }
                ProviderOutcome::TransportError(ProviderError::from(&error))
            }
        }
    }
}

/// Check that the tool we hard-code still exists with a shape we can fill.
fn validate_tools(tools: &[RemoteTool]) -> Result<(), ProviderError> {
    let tool = tools
        .iter()
        .find(|tool| tool.name == TOOL_NAME)
        .ok_or(ProviderError::new("tool_missing"))?;
    let schema = &tool.input_schema;
    let mismatch = ProviderError::new("schema_mismatch");
    let properties = schema
        .get("properties")
        .and_then(Value::as_object)
        .ok_or(mismatch)?;
    let type_is = |name: &str, expected: &str| {
        properties
            .get(name)
            .and_then(|property| property.get("type"))
            .and_then(Value::as_str)
            == Some(expected)
    };
    if !type_is(ARG_OBJECTIVE, "string") || !type_is(ARG_QUERIES, "array") {
        return Err(mismatch);
    }
    // A new required argument would make every call fail; refuse up front.
    let unknown_required = schema
        .get("required")
        .and_then(Value::as_array)
        .is_some_and(|required| {
            required.iter().any(|name| {
                !matches!(name.as_str(), Some(ARG_OBJECTIVE | ARG_QUERIES))
            })
        });
    if unknown_required {
        return Err(mismatch);
    }
    Ok(())
}

/// Only the two documented arguments are sent. `client_model` and
/// `session_id` are optional and stay out.
fn build_arguments(request: &SearchRequest) -> Value {
    json!({
        ARG_OBJECTIVE: request.query(),
        ARG_QUERIES: [keyword_query(request.query())],
    })
}

/// Parallel rejects quoted phrases in `search_queries`; drop the quotes.
fn keyword_query(query: &str) -> String {
    let cleaned = query
        .replace(['"', '\u{201c}', '\u{201d}'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if cleaned.is_empty() {
        query.to_owned()
    } else {
        cleaned
    }
}

fn interpret(output: CallToolOutput, max_results: usize) -> ProviderOutcome {
    if output.is_error {
        return ProviderOutcome::TransportError(ProviderError::new(
            "tool_error",
        ));
    }
    let CallToolOutput {
        structured, text, ..
    } = output;
    // Prefer `structuredContent`; the text block carries the same JSON.
    let payload = structured
        .into_iter()
        .chain(
            text.iter()
                .filter_map(|block| serde_json::from_str::<Value>(block).ok()),
        )
        .find(|value| value.get("results").is_some_and(Value::is_array));
    let Some(items) = payload
        .as_ref()
        .and_then(|value| value.get("results"))
        .and_then(Value::as_array)
    else {
        return unparsed(&text);
    };
    let results: Vec<SearchResult> = items
        .iter()
        .filter_map(parse_item)
        .take(max_results)
        .collect();
    if !results.is_empty() {
        ProviderOutcome::Parsed(results)
    } else if items.is_empty() {
        // Only a genuinely empty list is an answer; it ends the fallback chain.
        ProviderOutcome::Empty
    } else {
        unparsed(&text)
    }
}

fn parse_item(item: &Value) -> Option<SearchResult> {
    let url = item.get("url").and_then(Value::as_str)?.trim();
    if url.is_empty() {
        return None;
    }
    let title = item
        .get("title")
        .and_then(Value::as_str)
        .map_or("", str::trim);
    let title = if title.is_empty() { url } else { title };
    let snippet = item.get("excerpts").and_then(Value::as_array).map_or_else(
        String::new,
        |excerpts| {
            excerpts
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("\n")
        },
    );
    let published_at = item
        .get("publish_date")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|date| !date.is_empty())
        .map(str::to_owned);
    Some(SearchResult {
        title: title.to_owned(),
        url: url.to_owned(),
        snippet,
        published_at,
    })
}

/// The reply had no usable `results`. Keep the raw text (it is limited and
/// wrapped later) or report a parse failure when there is none.
fn unparsed(text: &[String]) -> ProviderOutcome {
    if text.is_empty() {
        ProviderOutcome::TransportError(ProviderError::new("parse"))
    } else {
        ProviderOutcome::UnparsedText(text.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    const TOOLS_LIST: &str = include_str!(
        "../../../tests/fixtures/web_tools/parallel/tools_list.json"
    );
    const TOOLS_CALL: &str = include_str!(
        "../../../tests/fixtures/web_tools/parallel/tools_call_web_search.json"
    );

    fn fixture_tools() -> Vec<RemoteTool> {
        let value: Value = serde_json::from_str(TOOLS_LIST).unwrap();
        serde_json::from_value(value["result"]["tools"].clone()).unwrap()
    }

    fn fixture_output() -> CallToolOutput {
        let value: Value = serde_json::from_str(TOOLS_CALL).unwrap();
        let result = &value["result"];
        CallToolOutput {
            is_error: false,
            structured: result.get("structuredContent").cloned(),
            text: result["content"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|block| block["text"].as_str().map(str::to_owned))
                .collect(),
        }
    }

    fn output(structured: Option<Value>, text: &[&str]) -> CallToolOutput {
        CallToolOutput {
            is_error: false,
            structured,
            text: text.iter().map(|block| (*block).to_owned()).collect(),
        }
    }

    struct FakeHost {
        tools: Vec<RemoteTool>,
        reply: Result<CallToolOutput, RemoteError>,
        list_calls: AtomicUsize,
        calls: Mutex<Vec<(String, Value)>>,
    }

    impl FakeHost {
        fn new(
            tools: Vec<RemoteTool>,
            reply: Result<CallToolOutput, RemoteError>,
        ) -> Arc<Self> {
            Arc::new(Self {
                tools,
                reply,
                list_calls: AtomicUsize::new(0),
                calls: Mutex::new(Vec::new()),
            })
        }

        fn recorded_calls(&self) -> Vec<(String, Value)> {
            self.calls.lock().unwrap().clone()
        }
    }

    #[async_trait]
    impl RemoteToolHost for FakeHost {
        async fn list_tools(
            &self,
            _deadline: Instant,
            _cancel: &CancelToken,
        ) -> Result<Vec<RemoteTool>, RemoteError> {
            self.list_calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.tools.clone())
        }

        async fn call_tool(
            &self,
            name: &str,
            arguments: Value,
            _deadline: Instant,
            _cancel: &CancelToken,
        ) -> Result<CallToolOutput, RemoteError> {
            self.calls
                .lock()
                .unwrap()
                .push((name.to_owned(), arguments));
            self.reply.clone()
        }
    }

    fn deadline() -> Instant {
        Instant::now() + Duration::from_secs(5)
    }

    fn request(query: &str, max: Option<u64>) -> SearchRequest {
        SearchRequest::new(query, max).unwrap()
    }

    fn schema_tool(schema: Value) -> Vec<RemoteTool> {
        vec![RemoteTool {
            name: "web_search".to_owned(),
            description: None,
            input_schema: schema,
        }]
    }

    async fn run(host: &Arc<FakeHost>, query: &str) -> ProviderOutcome {
        let provider =
            ParallelProvider::with_host(Arc::<FakeHost>::clone(host));
        provider
            .search(&request(query, None), deadline(), &CancelToken::new())
            .await
    }

    #[tokio::test]
    async fn real_tools_list_fixture_passes_the_readiness_check() {
        let host = FakeHost::new(fixture_tools(), Ok(fixture_output()));
        let provider = ParallelProvider::with_host(host);
        let ready =
            provider.ensure_ready(deadline(), &CancelToken::new()).await;
        assert_eq!(ready, Ok(()));
        assert_eq!(provider.id(), "parallel");
    }

    #[tokio::test]
    async fn missing_tool_or_changed_schema_makes_the_provider_unavailable() {
        let cases = [
            (Vec::new(), "tool_missing"),
            (schema_tool(json!({})), "schema_mismatch"),
            (
                schema_tool(json!({"properties": {"objective":
                    {"type": "string"}}})),
                "schema_mismatch",
            ),
            (
                schema_tool(json!({"properties": {
                    "objective": {"type": "string"},
                    "search_queries": {"type": "string"}}})),
                "schema_mismatch",
            ),
            (
                schema_tool(json!({
                    "properties": {
                        "objective": {"type": "string"},
                        "search_queries": {"type": "array"},
                        "region": {"type": "string"}},
                    "required": ["objective", "search_queries", "region"]})),
                "schema_mismatch",
            ),
        ];
        for (tools, category) in cases {
            let host = FakeHost::new(tools, Ok(fixture_output()));
            let outcome = run(&host, "rust").await;
            assert_eq!(
                outcome,
                ProviderOutcome::TransportError(ProviderError::new(category))
            );
            assert_eq!(
                host.recorded_calls().len(),
                0,
                "no call when not ready"
            );
        }
    }

    #[tokio::test]
    async fn sends_only_the_documented_arguments_without_quotes() {
        let host = FakeHost::new(fixture_tools(), Ok(fixture_output()));
        let _ = run(&host, "rust \"async\" book").await;
        let calls = host.recorded_calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "web_search");
        assert_eq!(
            calls[0].1,
            json!({
                "objective": "rust \"async\" book",
                "search_queries": ["rust async book"],
            })
        );
    }

    #[tokio::test]
    async fn quote_only_query_falls_back_to_the_original_text() {
        assert_eq!(keyword_query("\"\""), "\"\"");
        assert_eq!(keyword_query("\u{201c}a b\u{201d}"), "a b");
    }

    #[tokio::test]
    async fn parses_the_recorded_structured_reply() {
        let host = FakeHost::new(fixture_tools(), Ok(fixture_output()));
        let ProviderOutcome::Parsed(results) = run(&host, "rust").await else {
            panic!("expected parsed results");
        };
        assert_eq!(results.len(), 3);
        assert_eq!(results[0].url, "https://www.rust-lang.org/");
        assert_eq!(results[0].title, "Rust Programming Language");
        assert_eq!(results[1].title, "Learn Rust - Rust Programming Language");
        assert!(results[0].snippet.contains("Rust Logo"));
        assert_eq!(results[0].published_at, None);
    }

    #[tokio::test]
    async fn text_block_is_used_when_structured_content_is_absent() {
        let mut without_structured = fixture_output();
        assert_eq!(without_structured.text.len(), 1);
        without_structured.structured = None;
        let from_text = FakeHost::new(fixture_tools(), Ok(without_structured));
        let from_structured =
            FakeHost::new(fixture_tools(), Ok(fixture_output()));
        assert_eq!(
            run(&from_text, "rust").await,
            run(&from_structured, "rust").await
        );
    }

    #[tokio::test]
    async fn result_count_is_truncated_to_the_request() {
        let host = FakeHost::new(fixture_tools(), Ok(fixture_output()));
        let provider = ParallelProvider::with_host(host);
        let outcome = provider
            .search(&request("rust", Some(2)), deadline(), &CancelToken::new())
            .await;
        let ProviderOutcome::Parsed(results) = outcome else {
            panic!("expected parsed results");
        };
        assert_eq!(results.len(), 2);
    }

    #[tokio::test]
    async fn items_without_a_url_are_skipped_and_dates_trimmed() {
        let reply = output(
            Some(json!({"results": [
                {"title": "no url", "excerpts": ["x"]},
                {"url": " https://a.example/ ", "title": "  ",
                 "publish_date": " 2026-01-02 ", "excerpts": ["a", "b"]},
            ]})),
            &[],
        );
        let host = FakeHost::new(fixture_tools(), Ok(reply));
        let ProviderOutcome::Parsed(results) = run(&host, "x").await else {
            panic!("expected parsed results");
        };
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].url, "https://a.example/");
        assert_eq!(results[0].title, "https://a.example/");
        assert_eq!(results[0].snippet, "a\nb");
        assert_eq!(results[0].published_at.as_deref(), Some("2026-01-02"));
    }

    #[tokio::test]
    async fn only_a_real_empty_list_counts_as_empty() {
        let empty = output(Some(json!({"results": []})), &[]);
        let host = FakeHost::new(fixture_tools(), Ok(empty));
        assert_eq!(run(&host, "x").await, ProviderOutcome::Empty);

        let unusable =
            output(Some(json!({"results": [{"title": "t"}]})), &["raw reply"]);
        let host = FakeHost::new(fixture_tools(), Ok(unusable));
        assert_eq!(
            run(&host, "x").await,
            ProviderOutcome::UnparsedText("raw reply".to_owned())
        );
    }

    #[tokio::test]
    async fn unrecognised_replies_are_unparsed_or_a_parse_error() {
        let prose = output(None, &["plain words"]);
        let host = FakeHost::new(fixture_tools(), Ok(prose));
        assert_eq!(
            run(&host, "x").await,
            ProviderOutcome::UnparsedText("plain words".to_owned())
        );

        let nothing = output(None, &[]);
        let host = FakeHost::new(fixture_tools(), Ok(nothing));
        assert_eq!(
            run(&host, "x").await,
            ProviderOutcome::TransportError(ProviderError::new("parse"))
        );
    }

    #[tokio::test]
    async fn tool_error_results_never_expose_the_server_text() {
        let mut failed = output(None, &["SECRET-MARKER upstream said no"]);
        failed.is_error = true;
        let host = FakeHost::new(fixture_tools(), Ok(failed));
        let outcome = run(&host, "x").await;
        assert_eq!(
            outcome,
            ProviderOutcome::TransportError(ProviderError::new("tool_error"))
        );
        assert!(!format!("{outcome:?}").contains("SECRET-MARKER"));
    }

    #[tokio::test]
    async fn transport_failures_keep_category_and_retry_after() {
        let reply = Err(RemoteError::RateLimited {
            retry_after_secs: Some(9),
        });
        let host = FakeHost::new(fixture_tools(), reply);
        assert_eq!(
            run(&host, "x").await,
            ProviderOutcome::TransportError(ProviderError {
                category: "rate_limited",
                retry_after_secs: Some(9),
            })
        );
    }

    #[tokio::test]
    async fn readiness_is_cached_until_the_protocol_misbehaves() {
        let host = FakeHost::new(fixture_tools(), Ok(fixture_output()));
        let provider =
            ParallelProvider::with_host(Arc::<FakeHost>::clone(&host));
        let cancel = CancelToken::new();
        let req = request("rust", None);
        let _ = provider.search(&req, deadline(), &cancel).await;
        let _ = provider.search(&req, deadline(), &cancel).await;
        assert_eq!(host.list_calls.load(Ordering::SeqCst), 1);

        let broken = FakeHost::new(
            fixture_tools(),
            Err(RemoteError::Protocol("unexpected")),
        );
        let provider =
            ParallelProvider::with_host(Arc::<FakeHost>::clone(&broken));
        let _ = provider.search(&req, deadline(), &cancel).await;
        let _ = provider.search(&req, deadline(), &cancel).await;
        assert_eq!(
            broken.list_calls.load(Ordering::SeqCst),
            2,
            "a protocol error must force a fresh tools/list"
        );
    }
}
