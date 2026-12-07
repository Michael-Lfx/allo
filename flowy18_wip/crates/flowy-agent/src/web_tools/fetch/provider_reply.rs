//! Parse provider replies strictly; error prose never becomes page content.

use flowy_mcp::remote::CallToolOutput;
use serde_json::Value;
use url::Url;

use super::extract::MAX_DECODED_BYTES;
use super::providers::FetchSource;
use super::service::FetchedPage;
use crate::web_tools::search::remote_adapter::looks_rate_limited;
use crate::web_tools::types::ProviderError;

pub(super) fn parse_reply(
    source: FetchSource,
    requested: &Url,
    output: CallToolOutput,
) -> Result<FetchedPage, ProviderError> {
    if output.is_error {
        return Err(ProviderError::new(if looks_rate_limited(&output.text) {
            "rate_limited"
        } else {
            "tool_error"
        }));
    }
    let payloads = output.structured.iter().cloned().chain(
        output
            .text
            .iter()
            .filter_map(|block| serde_json::from_str::<Value>(block).ok()),
    );
    for payload in payloads {
        let page = match source {
            FetchSource::Parallel | FetchSource::Exa => payload
                .get("results")
                .and_then(Value::as_array)
                .and_then(|results| {
                    results.iter().find(|page| matches_url(page, requested))
                }),
            FetchSource::You => payload
                .get("output")
                .filter(|page| matches_url(page, requested)),
        };
        if let Some(page) = page {
            let body = match source {
                FetchSource::Parallel => page.get("full_content"),
                FetchSource::Exa => page.get("text"),
                FetchSource::You => {
                    page.pointer("/contents/full_page/markdown")
                }
            }
            .and_then(Value::as_str);
            if let Some(body) = body {
                return make_page(
                    source,
                    requested,
                    page.get("title").and_then(Value::as_str),
                    body,
                );
            }
        }
    }
    if matches!(source, FetchSource::Exa) {
        return parse_exa_text(requested, &output.text);
    }
    Err(ProviderError::new("no_content"))
}

fn matches_url(page: &Value, requested: &Url) -> bool {
    page.get("url")
        .and_then(Value::as_str)
        .and_then(|raw| Url::parse(raw).ok())
        .is_some_and(|mut url| {
            url.set_fragment(None);
            let mut requested = requested.clone();
            requested.set_fragment(None);
            url == requested
        })
}

fn make_page(
    source: FetchSource,
    requested: &Url,
    title: Option<&str>,
    body: &str,
) -> Result<FetchedPage, ProviderError> {
    if body.trim().is_empty() {
        return Err(ProviderError::new("no_content"));
    }
    if body.len() > MAX_DECODED_BYTES {
        return Err(ProviderError::new("too_large"));
    }
    Ok(FetchedPage {
        requested_url: requested.clone(),
        // These MCP contracts return the URL associated with the result,
        // not a verified redirect chain. Never claim a different final URL.
        final_url: requested.clone(),
        title: title.map(|title| title.chars().take(200).collect()),
        markdown: body.to_owned(),
        extractor: source.extractor(),
    })
}

/// Exa's official formatter emits '# title', 'URL: ...', optional metadata,
/// a blank line, then the document text. Only accept that exact header.
fn parse_exa_text(
    requested: &Url,
    blocks: &[String],
) -> Result<FetchedPage, ProviderError> {
    for block in blocks {
        let normalized = block.replace("\r\n", "\n");
        let Some((header, body)) = normalized.split_once("\n\n") else {
            continue;
        };
        let mut lines = header.lines();
        let Some(title) = lines.next().and_then(|line| line.strip_prefix("# "))
        else {
            continue;
        };
        let Some(raw_url) =
            lines.next().and_then(|line| line.strip_prefix("URL: "))
        else {
            continue;
        };
        if !matches_url(&serde_json::json!({"url": raw_url}), requested) {
            continue;
        }
        if lines.any(|line| {
            !line.starts_with("Published: ") && !line.starts_with("Author: ")
        }) {
            continue;
        }
        return make_page(FetchSource::Exa, requested, Some(title), body);
    }
    Err(ProviderError::new("no_content"))
}
