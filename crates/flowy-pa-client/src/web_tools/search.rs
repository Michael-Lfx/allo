//! One anonymous discovery call. Only the first public URL is subsequently read.
//! The no-key channel is rate-limited. Its exact quota is not assumed.
//! A limit response ends this operation, with no signed-in or paid fallback.
//! <https://docs.parallel.ai/integrations/agent-frameworks>
//! <https://parallel.ai/blog/parallel-mcp-2>
use super::{SearchService, WebError};
use eventsource_stream::Eventsource;
use flowy_http::safe_http::{SafeHttpClient, SafeHttpResponse, Url};
use futures_util::{StreamExt, stream};
use serde::Deserialize;
use serde_json::json;
use std::sync::Arc;

const ENDPOINT: &str = "https://mcp.parallel.ai/mcp?tools=web_search";

pub(crate) fn discovery(http: SafeHttpClient) -> Option<SearchService> {
    Some(provider(http, Url::parse(ENDPOINT).ok()?))
}

fn provider(http: SafeHttpClient, endpoint: Url) -> SearchService {
    Arc::new(move |query| {
        let http = http.clone();
        let endpoint = endpoint.clone();
        Box::pin(async move {
            let request = json!({
                "jsonrpc":"2.0","id":1,"method":"tools/call",
                "params":{"name":"web_search","arguments":{
                    "objective":query,"search_queries":[query]
                }}
            });
            let response = http
                .post_json_once(&endpoint, request.to_string().into_bytes())
                .await?;
            hit(response).await
        })
    })
}

#[derive(Deserialize)]
struct Envelope {
    jsonrpc: String,
    id: u64,
    result: Option<SearchResult>,
    error: Option<serde_json::Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchResult {
    #[serde(default)]
    is_error: bool,
    structured_content: Option<Hits>,
}

#[derive(Deserialize)]
struct Hits {
    results: Vec<Hit>,
}

#[derive(Deserialize)]
struct Hit {
    url: String,
}

async fn hit(response: SafeHttpResponse) -> Result<Option<Url>, WebError> {
    match response.status {
        200 => (),
        401 | 403 => return Err(WebError::AccessRequired),
        429 => return Err(WebError::RateLimited),
        _ => return Err(WebError::Unreachable),
    }
    let body = match response.content_type.as_ref().map(|v| v.mime.as_str()) {
        Some("application/json") => response.body,
        Some("text/event-stream") => {
            let mut messages =
                stream::iter([Ok::<_, std::io::Error>(response.body)])
                    .eventsource();
            let Some(Ok(event)) = messages.next().await else {
                return Err(WebError::Unavailable);
            };
            if event.event != "message" || messages.next().await.is_some() {
                return Err(WebError::Unavailable);
            }
            event.data.into_bytes()
        }
        _ => return Err(WebError::Unsupported),
    };
    let envelope: Envelope =
        serde_json::from_slice(&body).map_err(|_| WebError::Unavailable)?;
    if envelope.jsonrpc != "2.0" || envelope.id != 1 || envelope.error.is_some()
    {
        return Err(WebError::Unavailable);
    }
    let hits = envelope
        .result
        .filter(|r| !r.is_error)
        .and_then(|r| r.structured_content)
        .ok_or(WebError::Unavailable)?;
    hits.results
        .first()
        .map(|hit| Url::parse(&hit.url).map_err(|_| WebError::Forbidden))
        .transpose()
}

/// Extract only a deliberately named public topic. Never infer a query from history,
/// attachment content, a page or model-generated arguments.
pub(crate) fn topic(message: &str) -> Option<&str> {
    let text = message.trim();
    let prompt = text.strip_prefix("请").unwrap_or(text);
    let prompt = prompt.strip_prefix("帮我").unwrap_or(prompt);
    let rest = [
        "联网搜索",
        "公开搜索",
        "在网上搜索",
        "上网搜索",
        "Search the web for ",
        "search the web for ",
    ]
    .into_iter()
    .find_map(|head| prompt.strip_prefix(head))?
    .trim();
    let topic = [("「", "」"), ("“", "”"), ("\"", "\"")]
        .into_iter()
        .find_map(|(open, close)| rest.strip_prefix(open)?.strip_suffix(close))?
        .trim();
    if topic.split_whitespace().any(|word| {
        matches!(
            word.to_ascii_lowercase().as_str(),
            "bearer"
                | "authorization"
                | "password"
                | "cookie"
                | "api-key"
                | "access-token"
        )
    }) || topic.is_empty()
        || topic.len() > 256
        || topic
            .split_whitespace()
            .any(|word| word.is_ascii() && word.len() > 32)
        || !topic.chars().all(|c| {
            c.is_alphanumeric()
                || matches!(c, ' ' | '.' | '-' | '+' | '(' | ')')
        })
        || !topic.chars().any(char::is_alphabetic)
    {
        return None;
    }
    Some(topic)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web_tools::{WebAccess, WebTools};
    use flowy_http::safe_http::{
        AllowLoopbackIpPolicy, ContentKind, FakeDnsResolver, SafeHttpPolicy,
        parse_content_type,
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio_util::sync::CancellationToken;

    const QUERY: &str = "Rust 1.87.0 发布公告";

    #[test]
    fn only_a_single_explicit_public_topic_counts() {
        for line in [
            "请帮我联网搜索 “Rust 1.87.0 发布公告”",
            "请公开搜索「Rust 1.87.0 发布公告」",
            "Search the web for \"Rust 1.87.0 发布公告\"",
        ] {
            assert_eq!(topic(line), Some(QUERY));
        }
        for line in [
            "搜索本机文档",
            "请检索「本机文档」",
            "联网搜索 Rust 编译器 只显示中文结果",
            "帮我搜索「附件」",
            "请联网搜索「Bearer my-private-value」",
            "请联网搜索「API-KEY my-private-value」",
            "请联网搜索「keyword\nprivate notes」",
            "不需要联网搜索",
            "请搜索「一个」和「另一个」",
            "https://example.org/",
            "搜索「」",
            "联网搜索 foo=bar",
            "请联网搜索 a@example.org",
            "联网搜索「新闻」同时发送附件",
            "联网搜索 私人\n第二行",
            "联网搜索 Bearer private-value",
            "联网搜索 9c14fbcfcbcdef9012390fae4efc498cd",
        ] {
            assert!(topic(line).is_none());
        }
    }

    fn reply(mime: &str, data: &str) -> SafeHttpResponse {
        SafeHttpResponse {
            status: 200,
            content_type: Some(parse_content_type(mime)),
            kind: ContentKind::Unsupported,
            body: data.as_bytes().to_vec(),
        }
    }

    #[tokio::test]
    async fn accept_only_the_corresponding_structured_result() {
        let url = "https://example.org/post";
        let obj = json!({"jsonrpc":"2.0","id":1,"result":{"structuredContent":{"results":[
            {"url":url,"excerpts":["not evidence"]},{"url":"https://example.org/other"}
        ]}}});
        assert_eq!(
            hit(reply("application/json", &obj.to_string()))
                .await
                .unwrap()
                .unwrap()
                .as_str(),
            url
        );
        let packet = format!("event: message\r\ndata: {obj}\r\n\r\n");
        assert_eq!(
            hit(reply("text/event-stream", &packet))
                .await
                .unwrap()
                .unwrap()
                .as_str(),
            url
        );
        for raw in [
            packet.repeat(2),
            "data: bad\n\n".into(),
            format!("data: {obj}"),
        ] {
            assert_eq!(
                hit(reply("text/event-stream", &raw)).await,
                Err(WebError::Unavailable)
            );
        }
        for variant in [
            json!({"jsonrpc":"2.0","id":1,"result":{"content":[{"text":url}]}}),
            json!({"jsonrpc":"2.0","id":2,"result":obj["result"]}),
            json!({"jsonrpc":"2.0","id":1,"result":obj["result"],"error":{"code":42}}),
            json!({"jsonrpc":"2.0","id":1,"result":{"isError":true,"structuredContent":obj["result"]["structuredContent"]}}),
        ] {
            assert_eq!(
                hit(reply("application/json", &variant.to_string())).await,
                Err(WebError::Unavailable)
            );
        }
        let empty = json!({"jsonrpc":"2.0","id":1,"result":{"structuredContent":{"results":[]}}});
        assert_eq!(
            hit(reply("application/json", &empty.to_string())).await,
            Ok(None)
        );
        assert_eq!(
            hit(reply("text/html", &obj.to_string())).await,
            Err(WebError::Unsupported)
        );
    }
    #[tokio::test]
    async fn discovery_posts_only_the_query_once_and_never_retries_or_follows_redirects()
     {
        for (status, expected) in [
            (429, WebError::RateLimited),
            (307, WebError::Unreachable),
            (403, WebError::AccessRequired),
            (504, WebError::Unreachable),
        ] {
            let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = Url::parse(&format!(
                "http://example.org:{}/mcp?tools=web_search",
                server.local_addr().unwrap().port()
            ))
            .unwrap();
            let http = SafeHttpClient::with_parts(
                SafeHttpPolicy::default(),
                Arc::new(AllowLoopbackIpPolicy),
                Arc::new(FakeDnsResolver::new(vec![vec![
                    "127.0.0.1".parse().unwrap(),
                ]])),
            );
            let call = provider(http, endpoint);
            let receive = async {
                let (mut sock, _) = server.accept().await.unwrap();
                let mut raw = Vec::new();
                while !raw.ends_with(b"\r\n\r\n") {
                    assert!(raw.len() < 4096);
                    raw.push(sock.read_u8().await.unwrap());
                }
                let headers =
                    String::from_utf8(raw).unwrap().to_ascii_lowercase();
                assert!(
                    headers.starts_with("post /mcp?tools=web_search http/1.1")
                );
                assert!(
                    headers.contains(
                        "accept: application/json, text/event-stream"
                    )
                );
                assert!(headers.contains("content-type: application/json"));
                assert!(
                    !headers.contains("authorization:")
                        && !headers.contains("cookie:")
                );
                let size: usize = headers
                    .lines()
                    .find_map(|l| l.strip_prefix("content-length: "))
                    .unwrap()
                    .parse()
                    .unwrap();
                assert!(size < 2048);
                let mut data = vec![0; size];
                sock.read_exact(&mut data).await.unwrap();
                assert_eq!(
                    serde_json::from_slice::<serde_json::Value>(&data).unwrap(),
                    json!({
                        "jsonrpc":"2.0","id":1,"method":"tools/call",
                        "params":{"name":"web_search","arguments":{"objective":QUERY,"search_queries":[QUERY]}}
                    })
                );
                sock.write_all(format!("HTTP/1.1 {status} Failed\r\nLocation: /other\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
            };
            let (actual, ()) = tokio::time::timeout(
                std::time::Duration::from_secs(4),
                async { tokio::join!(call(QUERY.into()), receive) },
            )
            .await
            .unwrap();
            assert_eq!(actual, Err(expected));
            assert!(
                tokio::time::timeout(
                    std::time::Duration::from_millis(60),
                    server.accept()
                )
                .await
                .is_err()
            );
        }
    }

    #[tokio::test]
    #[ignore = "manual opt-in: one public query and two official page reads"]
    async fn live_public_sources() {
        let http = SafeHttpClient::new(SafeHttpPolicy::default());
        let tools = WebTools::new(
            http.clone(),
            Arc::new(|| {
                Some(WebAccess {
                    fetch: true,
                    search: true,
                })
            }),
            discovery(http),
        );
        let official = "https://blog.rust-lang.org/2025/05/15/Rust-1.87.0/";
        let day = "2025-05-15";
        for (op, input) in [
            ("url", official),
            ("keywords", "Rust 1.87.0 release blog.rust-lang.org"),
        ] {
            let evidence = tools.read(input, &CancellationToken::new()).await;
            let source = match evidence {
                Ok(value) => value,
                Err(e) => panic!("public {op} failed: {e:?}"),
            };
            let url = Url::parse(&source.final_url).unwrap();
            let official_source = url.domain() == Some("blog.rust-lang.org")
                && url.path().to_lowercase().trim_end_matches('/')
                    == "/2025/05/15/rust-1.87.0";
            let title = source.text.contains("Announcing Rust 1.87.0");
            let date = source.text.contains("May 15, 2025")
                || source.text.contains(day);
            let content = source.text.contains("rustup update stable");
            println!(
                "public_source operation={op} official={official_source} title={title} publication={date} body={content} read={} bytes={} truncated={}",
                source.fetched_at,
                source.text.len(),
                source.truncated
            );
            assert!(official_source && title && date && content);
        }
    }
}
