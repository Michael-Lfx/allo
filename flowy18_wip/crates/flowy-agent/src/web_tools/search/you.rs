//! You.com adapter for `web_search`.
//!
//! Protocol facts come from the probe of 2026-12-02 (fixtures in
//! `tests/fixtures/web_tools/you/`): no `initialize`, SSE replies that may
//! start with a `notifications/message` log event before the response, and a
//! `you-search` tool taking `query` (required) plus optional `count` and
//! `extraction`. Replies carry `structuredContent.results.web[]` with `url`,
//! `title`, `description`, `page_age` and, with `extraction = "none"`,
//! `snippets[]`. The default extraction mode returns up to ~48 page-fragment
//! highlights per result (about 80 KB, including site navigation), so this
//! adapter always asks for `none`. The server also offers `you-extract` and
//! `you-discover`; this adapter never calls them.
//!
//! The shape of a "nothing found" reply was not observed (even a nonsense
//! query returned hits). A well-formed empty `results.web` is `Empty`; any
//! other unrecognised reply is `UnparsedText`.

use std::fmt;
use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use flowy_agent_core::CancelToken;
use flowy_mcp::RemoteError;
use flowy_mcp::remote::{
    CallToolOutput, RemoteMcpClient, RemoteProfile, RemoteTool,
};
use serde_json::{Value, json};

use super::host::RemoteToolHost;
use super::remote_adapter::{ReadyCache, looks_rate_limited, unparsed};
use crate::web_tools::types::{
    ProviderError, ProviderOutcome, SearchProvider, SearchRequest, SearchResult,
};

/// Public You.com MCP endpoint (free tier, no key).
pub const YOU_ENDPOINT: &str = "https://api.you.com/mcp/free";

const PROVIDER_ID: &str = "you";
const TOOL_NAME: &str = "you-search";
const ARG_QUERY: &str = "query";
const ARG_COUNT: &str = "count";
const ARG_EXTRACTION: &str = "extraction";
const EXTRACTION_NONE: &str = "none";
/// The tool documents a limit of 50 words per query.
const MAX_QUERY_WORDS: usize = 50;
/// Snippets kept per result before the shared wrapper applies its own limit.
const MAX_SNIPPETS: usize = 3;

/// You.com search backend.
pub struct YouProvider {
    host: Arc<dyn RemoteToolHost>,
    ready: ReadyCache,
}

impl fmt::Debug for YouProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("YouProvider").finish_non_exhaustive()
    }
}

impl YouProvider {
    /// Provider talking to the real endpoint. Building it does not touch the
    /// network.
    ///
    /// # Errors
    /// Fails when the HTTP client cannot be built.
    pub fn new() -> Result<Self, RemoteError> {
        let client =
            RemoteMcpClient::new(YOU_ENDPOINT, RemoteProfile::default())?;
        Ok(Self::with_host(Arc::new(client)))
    }

    /// Provider over any host (fixtures in tests).
    #[must_use]
    pub fn with_host(host: Arc<dyn RemoteToolHost>) -> Self {
        Self {
            host,
            ready: ReadyCache::default(),
        }
    }
}

#[async_trait]
impl SearchProvider for YouProvider {
    fn id(&self) -> &'static str {
        PROVIDER_ID
    }

    async fn ensure_ready(
        &self,
        deadline: Instant,
        cancel: &CancelToken,
    ) -> Result<(), ProviderError> {
        if self.ready.is_ready() {
            return Ok(());
        }
        let tools = self
            .host
            .list_tools(deadline, cancel)
            .await
            .map_err(|error| ProviderError::from(&error))?;
        validate_tools(&tools)?;
        self.ready.mark_ready();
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
        match self
            .host
            .call_tool(TOOL_NAME, build_arguments(request), deadline, cancel)
            .await
        {
            Ok(output) => interpret(output, request.max_results()),
            Err(error) => {
                if matches!(
                    error,
                    RemoteError::Protocol(_) | RemoteError::Rpc { .. }
                ) {
                    self.ready.invalidate();
                }
                ProviderOutcome::TransportError(ProviderError::from(&error))
            }
        }
    }
}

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
    if !type_is(ARG_QUERY, "string")
        || !type_is(ARG_COUNT, "integer")
        || !type_is(ARG_EXTRACTION, "string")
    {
        return Err(mismatch);
    }
    // If the tool lists its extraction modes, `none` must still be one.
    let none_allowed = properties
        .get(ARG_EXTRACTION)
        .and_then(|property| property.get("enum"))
        .and_then(Value::as_array)
        .is_none_or(|modes| {
            modes
                .iter()
                .any(|mode| mode.as_str() == Some(EXTRACTION_NONE))
        });
    // A new required argument would make every call fail; refuse up front.
    let unknown_required = schema
        .get("required")
        .and_then(Value::as_array)
        .is_some_and(|required| {
            required.iter().any(|name| name.as_str() != Some(ARG_QUERY))
        });
    if !none_allowed || unknown_required {
        return Err(mismatch);
    }
    Ok(())
}

fn build_arguments(request: &SearchRequest) -> Value {
    json!({
        ARG_QUERY: limit_words(request.query(), MAX_QUERY_WORDS),
        ARG_COUNT: request.max_results(),
        ARG_EXTRACTION: EXTRACTION_NONE,
    })
}

fn limit_words(query: &str, max_words: usize) -> String {
    query
        .split_whitespace()
        .take(max_words)
        .collect::<Vec<_>>()
        .join(" ")
}

fn interpret(output: CallToolOutput, max_results: usize) -> ProviderOutcome {
    if output.is_error {
        let category = if looks_rate_limited(&output.text) {
            "rate_limited"
        } else {
            "tool_error"
        };
        return ProviderOutcome::TransportError(ProviderError::new(category));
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
        .find(|value| {
            value.pointer("/results/web").is_some_and(Value::is_array)
        });
    let Some(items) = payload
        .as_ref()
        .and_then(|value| value.pointer("/results/web"))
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
    let snippets: Vec<&str> = item
        .get("snippets")
        .and_then(Value::as_array)
        .map_or_default(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|snippet| !snippet.is_empty())
                .take(MAX_SNIPPETS)
                .collect()
        });
    let snippet = if snippets.is_empty() {
        item.get("description")
            .and_then(Value::as_str)
            .map_or("", str::trim)
            .to_owned()
    } else {
        snippets.join("\n")
    };
    let published_at = item
        .get("page_age")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|date| !date.is_empty())
        .map(str::to_owned);
    Some(SearchResult {
        title: if title.is_empty() { url } else { title }.to_owned(),
        url: url.to_owned(),
        snippet,
        published_at,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::Ordering;

    use super::super::testing::{
        FakeHost, deadline, output, output_from, request, schema_tool,
        tools_from,
    };
    use super::*;

    const TOOLS_LIST: &str =
        include_str!("../../../tests/fixtures/web_tools/you/tools_list.json");
    const TOOLS_CALL: &str = include_str!(
        "../../../tests/fixtures/web_tools/you/tools_call_search.json"
    );

    fn host_with(reply: Result<CallToolOutput, RemoteError>) -> Arc<FakeHost> {
        FakeHost::new(tools_from(TOOLS_LIST), reply)
    }

    async fn run(host: &Arc<FakeHost>, query: &str) -> ProviderOutcome {
        YouProvider::with_host(Arc::<FakeHost>::clone(host))
            .search(&request(query, None), deadline(), &CancelToken::new())
            .await
    }

    #[tokio::test]
    async fn recorded_tools_list_passes_the_readiness_check() {
        let host = host_with(Ok(output_from(TOOLS_CALL)));
        let provider = YouProvider::with_host(host);
        assert_eq!(
            provider.ensure_ready(deadline(), &CancelToken::new()).await,
            Ok(())
        );
        assert_eq!(provider.id(), "you");
    }

    #[tokio::test]
    async fn missing_tool_or_changed_schema_makes_the_provider_unavailable() {
        let ok = json!({"properties": {
            "query": {"type": "string"},
            "count": {"type": "integer"},
            "extraction": {"type": "string"}}});
        let mut extra_required = ok.clone();
        extra_required["required"] = json!(["query", "region"]);
        let mut no_none_mode = ok.clone();
        no_none_mode["properties"]["extraction"]["enum"] =
            json!(["highlights", "full_page"]);
        let cases = [
            (Vec::new(), "tool_missing"),
            (schema_tool(TOOL_NAME, json!({})), "schema_mismatch"),
            (
                schema_tool(
                    TOOL_NAME,
                    json!({"properties": {"query": {"type": "string"}}}),
                ),
                "schema_mismatch",
            ),
            (schema_tool(TOOL_NAME, extra_required), "schema_mismatch"),
            (schema_tool(TOOL_NAME, no_none_mode), "schema_mismatch"),
        ];
        for (tools, category) in cases {
            let host = FakeHost::new(tools, Ok(output_from(TOOLS_CALL)));
            assert_eq!(
                run(&host, "rust").await,
                ProviderOutcome::TransportError(ProviderError::new(category))
            );
            assert!(host.recorded_calls().is_empty(), "no call when not ready");
        }
    }

    #[tokio::test]
    async fn asks_for_plain_snippets_and_the_requested_count() {
        let host = host_with(Ok(output_from(TOOLS_CALL)));
        let _ = run(&host, "rust async book").await;
        let calls = host.recorded_calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "you-search");
        assert_eq!(
            calls[0].1,
            json!({
                "query": "rust async book",
                "count": 5,
                "extraction": "none",
            })
        );
    }

    #[test]
    fn overlong_queries_are_cut_to_the_documented_word_limit() {
        let long = (0..80).map(|n| format!("w{n}")).collect::<Vec<_>>();
        let cut = limit_words(&long.join(" "), MAX_QUERY_WORDS);
        assert_eq!(cut.split(' ').count(), MAX_QUERY_WORDS);
        assert!(cut.ends_with("w49"));
    }

    #[tokio::test]
    async fn parses_the_recorded_structured_reply() {
        let host = host_with(Ok(output_from(TOOLS_CALL)));
        let ProviderOutcome::Parsed(results) = run(&host, "rust").await else {
            panic!("expected parsed results");
        };
        assert_eq!(results.len(), 3);
        assert_eq!(results[0].url, "https://rust-lang.org/en-US/");
        // No snippets for this hit: the description is the fallback.
        assert_eq!(results[0].snippet, "Redirecting to /");
        assert_eq!(results[0].published_at, None);
        assert!(results[1].url.contains("wikipedia.org"));
        assert!(results[1].snippet.contains("general-purpose"));
        assert!(results[1].published_at.is_some());
        assert!(results[1].snippet.lines().count() <= MAX_SNIPPETS);
    }

    #[tokio::test]
    async fn text_block_is_used_when_structured_content_is_absent() {
        let mut without_structured = output_from(TOOLS_CALL);
        assert!(without_structured.structured.is_some());
        without_structured.structured = None;
        let from_text = host_with(Ok(without_structured));
        let from_structured = host_with(Ok(output_from(TOOLS_CALL)));
        assert_eq!(
            run(&from_text, "rust").await,
            run(&from_structured, "rust").await
        );
    }

    #[tokio::test]
    async fn result_count_is_truncated_to_the_request() {
        let host = host_with(Ok(output_from(TOOLS_CALL)));
        let provider = YouProvider::with_host(host);
        let outcome = provider
            .search(&request("rust", Some(2)), deadline(), &CancelToken::new())
            .await;
        let ProviderOutcome::Parsed(results) = outcome else {
            panic!("expected parsed results");
        };
        assert_eq!(results.len(), 2);
    }

    #[tokio::test]
    async fn only_a_well_formed_empty_list_counts_as_empty() {
        let empty = output(Some(json!({"results": {"web": []}})), &[]);
        assert_eq!(
            run(&host_with(Ok(empty)), "x").await,
            ProviderOutcome::Empty
        );
        let unusable = output(
            Some(json!({"results": {"web": [{"title": "t"}]}})),
            &["raw reply"],
        );
        assert_eq!(
            run(&host_with(Ok(unusable)), "x").await,
            ProviderOutcome::UnparsedText("raw reply".to_owned())
        );
        let other_shape = output(Some(json!({"results": {}})), &["words"]);
        assert_eq!(
            run(&host_with(Ok(other_shape)), "x").await,
            ProviderOutcome::UnparsedText("words".to_owned())
        );
        assert_eq!(
            run(&host_with(Ok(output(None, &[]))), "x").await,
            ProviderOutcome::TransportError(ProviderError::new("parse"))
        );
    }

    #[tokio::test]
    async fn tool_errors_never_expose_the_server_text() {
        let mut failed = output(None, &["SECRET-MARKER upstream said no"]);
        failed.is_error = true;
        let outcome = run(&host_with(Ok(failed)), "x").await;
        assert_eq!(
            outcome,
            ProviderOutcome::TransportError(ProviderError::new("tool_error"))
        );
        assert!(!format!("{outcome:?}").contains("SECRET-MARKER"));

        let mut limited = output(None, &["Rate limit exceeded"]);
        limited.is_error = true;
        assert_eq!(
            run(&host_with(Ok(limited)), "x").await,
            ProviderOutcome::TransportError(ProviderError::new("rate_limited"))
        );
    }

    #[tokio::test]
    async fn readiness_is_cached_until_the_protocol_misbehaves() {
        let host = host_with(Ok(output_from(TOOLS_CALL)));
        let provider = YouProvider::with_host(Arc::<FakeHost>::clone(&host));
        let cancel = CancelToken::new();
        let req = request("rust", None);
        let _ = provider.search(&req, deadline(), &cancel).await;
        let _ = provider.search(&req, deadline(), &cancel).await;
        assert_eq!(host.list_calls.load(Ordering::SeqCst), 1);

        let broken = host_with(Err(RemoteError::Protocol("unexpected")));
        let provider = YouProvider::with_host(Arc::<FakeHost>::clone(&broken));
        let _ = provider.search(&req, deadline(), &cancel).await;
        let _ = provider.search(&req, deadline(), &cancel).await;
        assert_eq!(broken.list_calls.load(Ordering::SeqCst), 2);
    }
}
