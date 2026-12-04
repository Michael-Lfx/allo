//! Exa adapter for `web_search`.
//!
//! Protocol facts come from the probe of 2026-12-02 (fixtures in
//! `tests/fixtures/web_tools/exa/`): no `initialize`, SSE replies, and a
//! `web_search_exa` tool taking `query` + `objective` (both required) and an
//! optional `numResults`. The schema forbids extra properties. Replies carry
//! no `structuredContent`: one text block with `Title:` / `URL:` /
//! `Published:` / `Author:` / `Highlights:` records separated by `---`.
//! Quota problems arrive as an `isError` tool result, not as HTTP 429. The
//! server also offers `web_fetch_exa`; this adapter never calls it.
//!
//! The shape of an empty result was not observed, so this adapter never
//! reports `Empty`: an unrecognised reply is `UnparsedText`.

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
use super::remote_adapter::{ReadyCache, looks_rate_limited};
use crate::web_tools::types::{
    ProviderError, ProviderOutcome, SearchProvider, SearchRequest, SearchResult,
};

/// Public Exa MCP endpoint (free tier, no key).
pub const EXA_ENDPOINT: &str = "https://mcp.exa.ai/mcp";

const PROVIDER_ID: &str = "exa";
const TOOL_NAME: &str = "web_search_exa";
const ARG_QUERY: &str = "query";
const ARG_OBJECTIVE: &str = "objective";
const ARG_COUNT: &str = "numResults";
/// Per-result cap before the shared wrapper applies its own, tighter limit.
const MAX_SNIPPET_CHARS: usize = 1_200;

/// Exa search backend.
pub struct ExaProvider {
    host: Arc<dyn RemoteToolHost>,
    ready: ReadyCache,
}

impl fmt::Debug for ExaProvider {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExaProvider").finish_non_exhaustive()
    }
}

impl ExaProvider {
    /// Provider talking to the real endpoint. Building it does not touch the
    /// network.
    ///
    /// # Errors
    /// Fails when the HTTP client cannot be built.
    pub fn new() -> Result<Self, RemoteError> {
        let client =
            RemoteMcpClient::new(EXA_ENDPOINT, RemoteProfile::default())?;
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
impl SearchProvider for ExaProvider {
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
        || !type_is(ARG_OBJECTIVE, "string")
        || !type_is(ARG_COUNT, "number")
    {
        return Err(mismatch);
    }
    // A new required argument would make every call fail; refuse up front.
    let unknown_required = schema
        .get("required")
        .and_then(Value::as_array)
        .is_some_and(|required| {
            required.iter().any(|name| {
                !matches!(
                    name.as_str(),
                    Some(ARG_QUERY | ARG_OBJECTIVE | ARG_COUNT)
                )
            })
        });
    if unknown_required {
        return Err(mismatch);
    }
    Ok(())
}

/// Exactly the three documented arguments; the schema rejects anything else.
fn build_arguments(request: &SearchRequest) -> Value {
    json!({
        ARG_QUERY: request.query(),
        ARG_OBJECTIVE: format!(
            "Find the most relevant pages for: {}",
            request.query()
        ),
        ARG_COUNT: request.max_results(),
    })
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
    let text = output.text.join("\n");
    let results: Vec<SearchResult> =
        parse_text(&text).into_iter().take(max_results).collect();
    if !results.is_empty() {
        ProviderOutcome::Parsed(results)
    } else if text.trim().is_empty() {
        ProviderOutcome::TransportError(ProviderError::new("parse"))
    } else {
        ProviderOutcome::UnparsedText(text)
    }
}

/// A record starts at a `Title: ` line that is directly followed by a
/// `URL: ` line, so highlight text that merely contains "Title: " does not
/// split a record.
fn parse_text(text: &str) -> Vec<SearchResult> {
    let lines: Vec<&str> = text.lines().collect();
    let starts: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter(|(index, line)| {
            line.starts_with("Title: ")
                && lines
                    .get(index + 1)
                    .is_some_and(|next| next.starts_with("URL: "))
        })
        .map(|(index, _)| index)
        .collect();
    starts
        .iter()
        .enumerate()
        .filter_map(|(position, &start)| {
            let end = starts.get(position + 1).copied().unwrap_or(lines.len());
            parse_block(&lines[start..end])
        })
        .collect()
}

fn parse_block(lines: &[&str]) -> Option<SearchResult> {
    let title = lines.first()?.strip_prefix("Title: ")?.trim();
    let url = lines.get(1)?.strip_prefix("URL: ")?.trim();
    if url.is_empty() {
        return None;
    }
    let mut published_at = None;
    let mut body_start = lines.len();
    for (index, line) in lines.iter().enumerate().skip(2) {
        if let Some(date) = line.strip_prefix("Published: ") {
            let date = date.trim();
            if !date.is_empty() && !date.eq_ignore_ascii_case("n/a") {
                published_at = Some(date.to_owned());
            }
        } else if line.trim() == "Highlights:" {
            body_start = index + 1;
            break;
        }
    }
    let body = lines[body_start..].join("\n");
    let body = body.trim_end();
    let body = body.strip_suffix("---").unwrap_or(body);
    let snippet: String = body
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_SNIPPET_CHARS)
        .collect();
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
        include_str!("../../../tests/fixtures/web_tools/exa/tools_list.json");
    const TOOLS_CALL: &str = include_str!(
        "../../../tests/fixtures/web_tools/exa/tools_call_search.json"
    );
    const RATE_LIMITED: &str = include_str!(
        "../../../tests/fixtures/web_tools/exa/tools_call_rate_limited.json"
    );

    fn host_with(reply: Result<CallToolOutput, RemoteError>) -> Arc<FakeHost> {
        FakeHost::new(tools_from(TOOLS_LIST), reply)
    }

    async fn run(host: &Arc<FakeHost>, query: &str) -> ProviderOutcome {
        ExaProvider::with_host(Arc::<FakeHost>::clone(host))
            .search(&request(query, None), deadline(), &CancelToken::new())
            .await
    }

    #[tokio::test]
    async fn recorded_tools_list_passes_the_readiness_check() {
        let host = host_with(Ok(output_from(TOOLS_CALL)));
        let provider = ExaProvider::with_host(host);
        assert_eq!(
            provider.ensure_ready(deadline(), &CancelToken::new()).await,
            Ok(())
        );
        assert_eq!(provider.id(), "exa");
    }

    #[tokio::test]
    async fn missing_tool_or_changed_schema_makes_the_provider_unavailable() {
        let both = json!({"properties": {
            "query": {"type": "string"},
            "objective": {"type": "string"},
            "numResults": {"type": "number"}}});
        let mut extra_required = both.clone();
        extra_required["required"] = json!(["query", "objective", "region"]);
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
    async fn sends_exactly_the_documented_arguments() {
        let host = host_with(Ok(output_from(TOOLS_CALL)));
        let _ = run(&host, "rust async book").await;
        let calls = host.recorded_calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0, "web_search_exa");
        assert_eq!(
            calls[0].1,
            json!({
                "query": "rust async book",
                "objective":
                    "Find the most relevant pages for: rust async book",
                "numResults": 5,
            })
        );
    }

    #[tokio::test]
    async fn parses_the_recorded_text_reply() {
        let host = host_with(Ok(output_from(TOOLS_CALL)));
        let ProviderOutcome::Parsed(results) = run(&host, "rust").await else {
            panic!("expected parsed results");
        };
        assert_eq!(results.len(), 3);
        assert_eq!(results[0].url, "https://rust-lang.org/");
        assert_eq!(results[0].title, "Rust Programming Language");
        assert_eq!(results[0].published_at, None, "`N/A` is no date");
        assert!(results[0].snippet.contains("blazingly"));
        assert!(results[0].snippet.chars().count() <= MAX_SNIPPET_CHARS);
        assert!(!results[0].snippet.contains("---"));
        assert_eq!(results[2].url, "https://rust-lang.org/learn/get-started/");
    }

    #[tokio::test]
    async fn result_count_is_truncated_to_the_request() {
        let host = host_with(Ok(output_from(TOOLS_CALL)));
        let provider = ExaProvider::with_host(host);
        let outcome = provider
            .search(&request("rust", Some(2)), deadline(), &CancelToken::new())
            .await;
        let ProviderOutcome::Parsed(results) = outcome else {
            panic!("expected parsed results");
        };
        assert_eq!(results.len(), 2);
    }

    #[test]
    fn highlight_text_does_not_split_records_and_dates_are_kept() {
        let text = "Title: A\nURL: https://a.example/\nPublished: 2026-01-02\n\
            Author: N/A\nHighlights:\nline one\nTitle: not a header\n\
            line two\n\n---\n\nTitle: B\nURL: https://b.example/\n\
            Published: N/A\nAuthor: N/A\nHighlights:\nb body\n\n---\n\n";
        let results = parse_text(text);
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].published_at.as_deref(), Some("2026-01-02"));
        assert_eq!(results[0].snippet, "line one Title: not a header line two");
        assert_eq!(results[1].snippet, "b body");
        assert_eq!(results[1].published_at, None);
    }

    #[tokio::test]
    async fn quota_reply_is_a_rate_limit_and_never_exposes_its_text() {
        let host = host_with(Ok(output_from(RATE_LIMITED)));
        let outcome = run(&host, "rust").await;
        assert_eq!(
            outcome,
            ProviderOutcome::TransportError(ProviderError::new("rate_limited"))
        );
        let shown = format!("{outcome:?}");
        assert!(!shown.contains("dashboard") && !shown.contains("apiKey"));
    }

    #[tokio::test]
    async fn other_tool_errors_are_a_generic_tool_error() {
        let mut failed = output(None, &["SECRET-MARKER broke"]);
        failed.is_error = true;
        let host = host_with(Ok(failed));
        let outcome = run(&host, "x").await;
        assert_eq!(
            outcome,
            ProviderOutcome::TransportError(ProviderError::new("tool_error"))
        );
        assert!(!format!("{outcome:?}").contains("SECRET-MARKER"));
    }

    #[tokio::test]
    async fn unrecognised_replies_are_never_reported_as_empty() {
        let host = host_with(Ok(output(None, &["No results found"])));
        assert_eq!(
            run(&host, "x").await,
            ProviderOutcome::UnparsedText("No results found".to_owned())
        );
        let host = host_with(Ok(output(None, &[])));
        assert_eq!(
            run(&host, "x").await,
            ProviderOutcome::TransportError(ProviderError::new("parse"))
        );
    }

    #[tokio::test]
    async fn transport_failures_keep_category_and_retry_after() {
        let host = host_with(Err(RemoteError::RateLimited {
            retry_after_secs: Some(9),
        }));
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
        let host = host_with(Ok(output_from(TOOLS_CALL)));
        let provider = ExaProvider::with_host(Arc::<FakeHost>::clone(&host));
        let cancel = CancelToken::new();
        let req = request("rust", None);
        let _ = provider.search(&req, deadline(), &cancel).await;
        let _ = provider.search(&req, deadline(), &cancel).await;
        assert_eq!(host.list_calls.load(Ordering::SeqCst), 1);

        let broken = host_with(Err(RemoteError::Protocol("unexpected")));
        let provider = ExaProvider::with_host(Arc::<FakeHost>::clone(&broken));
        let _ = provider.search(&req, deadline(), &cancel).await;
        let _ = provider.search(&req, deadline(), &cancel).await;
        assert_eq!(broken.list_calls.load(Ordering::SeqCst), 2);
    }
}
