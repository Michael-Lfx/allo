use async_trait::async_trait;

use crate::provider::SearchProvider;
use crate::types::{SearchHit, SearchQuery, SearchResult, WebError, MAX_SEARCH_COUNT};

/// DuckDuckGo 人机验证挑战页的正文标记（ac16，2026-12-04 真机存档
/// `%LOCALAPPDATA%/Temp/ac-live-probe/ac16-search-probe/pages/mvcc-2.html`）。
/// 挑战页以 HTTP 202 + 该正文返回，旧逻辑只判 `is_success()`——202 被当
/// 成功解析成零结果，「被封」与「没结果」不可区分。
const CHALLENGE_MARKER: &str = "Unfortunately, bots use DuckDuckGo too";

/// 挑战页判定（ac16）：非 200 状态或正文带人机验证标记 = 搜索不可用
/// （[`WebError::Challenge`]），不是「零结果」——真正的「200 无结果」仍
/// 是 `Ok` 空命中。纯函数面，测试不触网络。
fn is_challenge(status: reqwest::StatusCode, body: &str) -> bool {
    status != reqwest::StatusCode::OK || body.contains(CHALLENGE_MARKER)
}

pub struct DuckDuckGoSearchProvider {
    client: reqwest::Client,
    timeout: std::time::Duration,
}

impl DuckDuckGoSearchProvider {
    pub fn try_new() -> Result<Self, WebError> {
        let client = nomifun_net::proxy::apply_detected_proxy(reqwest::Client::builder())
            .user_agent("FlowyWeb/0.1 (+https://github.com/flowy)")
            .build()
            .map_err(|error| WebError::Network(format!("failed to build DuckDuckGo client: {error}")))?;
        Ok(Self {
            client,
            timeout: std::time::Duration::from_secs(15),
        })
    }
}

#[async_trait]
impl SearchProvider for DuckDuckGoSearchProvider {
    fn name(&self) -> &str {
        "duckduckgo"
    }

    async fn search(&self, query: SearchQuery) -> Result<SearchResult, WebError> {
        let q = query.query.trim();
        if q.is_empty() {
            return Err(WebError::InvalidArgument("query must not be empty".into()));
        }
        let count = query.count.clamp(1, MAX_SEARCH_COUNT);
        let url = format!(
            "https://html.duckduckgo.com/html/?q={}",
            urlencoding_encode(q)
        );
        let response = self
            .client
            .get(&url)
            .timeout(self.timeout)
            .send()
            .await
            .map_err(|e| {
                if e.is_timeout() {
                    WebError::Timeout(e.to_string())
                } else {
                    WebError::Network(e.to_string())
                }
            })?;
        if !response.status().is_success() {
            return Err(WebError::Provider(format!(
                "duckduckgo HTTP {}",
                response.status()
            )));
        }
        // 先取状态再读正文（`text()` 消费 response）。
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|e| WebError::Network(e.to_string()))?;
        // ac16：只认 HTTP 200。挑战页以 202（is_success 之内）+ 人机验证
        // 正文返回——按「搜索不可用」上抛，绝不解析成零结果；4xx/5xx 在
        // 上面保持 Provider（上游/传输错误），与挑战臂可区分。
        if is_challenge(status, &body) {
            return Err(WebError::Challenge(format!(
                "duckduckgo challenge page (HTTP {status})"
            )));
        }
        let hits = parse_ddg_html(&body, count);
        Ok(SearchResult {
            provider: self.name().to_owned(),
            hits,
        })
    }
}

/// Minimal percent-encoding for query strings (space → `+`, reserve unreserved).
fn urlencoding_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Minimal percent-decoding for query values ([`urlencoding_encode`] 的逆）：
/// `%XX` → 字节、`+` → 空格；非法序列原样保留（fail-open）。
fn urlencoding_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'%'
                if index + 2 < bytes.len()
                    && bytes[index + 1].is_ascii_hexdigit()
                    && bytes[index + 2].is_ascii_hexdigit() =>
            {
                let hex = std::str::from_utf8(&bytes[index + 1..index + 3])
                    .unwrap_or_default();
                match u8::from_str_radix(hex, 16) {
                    Ok(byte) => {
                        out.push(byte);
                        index += 3;
                    }
                    Err(_) => {
                        out.push(b'%');
                        index += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                index += 1;
            }
            byte => {
                out.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// DDG 把真实结果包在跳转链接里（`//duckduckgo.com/l/?uddg=<编码目标>&rut=…`
/// ——ac16 真机实测形态）。剥出目标 URL：按主机分级的来源分级、取全文、
/// 证据出处都吃真实主机，吃不到这一层就是全量「一般网页」。**所有提供方
/// 消费方**（含铸名门证据、图课参考来源）自此拿到的是最终 URL，不再是
/// `duckduckgo.com/l/?uddg=` 跳转链接。解码结果不像 http(s) URL 时原样
/// 保留（fail-open）。
fn decode_ddg_redirect(url: &str) -> String {
    let Some(index) = url.find("uddg=") else {
        return url.to_owned();
    };
    // href 体内是 HTML 转义（`&amp;rut=…`，真机实测）——先还原再取参数值。
    let raw = url[index + "uddg=".len()..].replace("&amp;", "&");
    let end = raw.find('&').unwrap_or(raw.len());
    let decoded = urlencoding_decode(&raw[..end]);
    if decoded.starts_with("http://") || decoded.starts_with("https://") {
        decoded
    } else {
        url.to_owned()
    }
}

pub(crate) fn parse_ddg_html(html: &str, limit: u32) -> Vec<SearchHit> {
    let mut hits = Vec::new();
    let mut rest = html;
    while hits.len() < limit as usize {
        let Some(a_idx) = rest.find("result__a") else {
            break;
        };
        let after_class = &rest[a_idx..];
        let Some(href_rel) = after_class.find("href=\"") else {
            rest = &after_class[1..];
            continue;
        };
        let href_start = href_rel + "href=\"".len();
        let href_body = &after_class[href_start..];
        let Some(href_end) = href_body.find('"') else {
            break;
        };
        let url = href_body[..href_end].to_owned();
        let after_href = &href_body[href_end + 1..];
        let Some(gt) = after_href.find('>') else {
            break;
        };
        let title_body = &after_href[gt + 1..];
        let Some(close) = title_body.find('<') else {
            break;
        };
        let title = title_body[..close]
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let after_title = &title_body[close..];
        let snippet = after_title
            .find("result__snippet")
            .and_then(|i| {
                let s = &after_title[i..];
                let gt = s.find('>')?;
                let body = &s[gt + 1..];
                let end = body.find('<')?;
                Some(
                    body[..end]
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" "),
                )
            })
            .unwrap_or_default();
        if !url.is_empty() && !title.is_empty() {
            hits.push(SearchHit {
                title,
                url: decode_ddg_redirect(&url),
                snippet,
                published_at: None,
                rank: (hits.len() as u32) + 1,
            });
        }
        rest = after_title;
    }
    hits
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fixture_hits() {
        let html = include_str!("../../tests/fixtures/ddg_sample.html");
        let hits = parse_ddg_html(html, 5);
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].title, "Alpha Title");
        assert_eq!(hits[0].url, "https://example.com/a");
        assert!(hits[0].snippet.contains("Alpha"));
        assert_eq!(hits[0].rank, 1);
    }

    /// 真机挑战页的最小内嵌夹具（ac16，存档
    /// `%LOCALAPPDATA%/Temp/ac-live-probe/ac16-search-probe/pages/mvcc-2.html`
    /// 摘录）：HTTP 202 + 人机验证正文。完整页面不进树——标记与结构已足够。
    const CHALLENGE_FIXTURE: &str = "<!DOCTYPE html><html lang=\"en\"><head><title>DuckDuckGo</title></head>\
         <body><div>Unfortunately, bots use DuckDuckGo too.</div>\
         <div>Please complete the following challenge to confirm this search was made by a human.</div>\
         <form class=\"challenge-form\" action=\"//duckduckgo.com/anomaly.js\"></form></body></html>";

    /// ac16 旧病灶钉：挑战页此前被当成功解析成「零结果」——现在解析器
    /// 对该正文仍得零命中（行为不变），但 `is_challenge` 必须把它判成
    /// 挑战页，「被封」与「没结果」从此可区分。
    #[test]
    fn challenge_page_is_detected_and_not_parsed_as_zero_results() {
        // 旧世界：HTTP 202（is_success 之内）+ 挑战正文 → 解析成零结果。
        let hits = parse_ddg_html(CHALLENGE_FIXTURE, 5);
        assert!(hits.is_empty(), "挑战页本就无结果锚点——旧病灶是把它当成功");
        // 新世界：非 200 状态判挑战；200 + 正文标记同样判挑战。
        assert!(is_challenge(
            reqwest::StatusCode::ACCEPTED,
            CHALLENGE_FIXTURE
        ));
        assert!(is_challenge(reqwest::StatusCode::OK, CHALLENGE_FIXTURE));
        // 真正的「200 无结果」仍是 Ok 空命中——不是挑战。
        assert!(!is_challenge(reqwest::StatusCode::OK, "<html><body>no results</body></html>"));
        assert!(!is_challenge(reqwest::StatusCode::OK, ""));
    }

    /// 判定矩阵（ac16）：4xx/5xx 走 Provider 臂（上游/传输错误，与挑战臂
    /// 可区分——调用方据此决定冷却还是普通 fail-open），2xx 非 200 一律
    /// 挑战（202 是实测反爬形态）。
    #[test]
    fn challenge_matrix_keeps_transport_errors_distinct() {
        for status in [
            reqwest::StatusCode::ACCEPTED,
            reqwest::StatusCode::NO_CONTENT,
            reqwest::StatusCode::CREATED,
        ] {
            assert!(is_challenge(status, ""), "{status} = 挑战（2xx 非 200）");
        }
        // 4xx/5xx 在 is_challenge 也为真，但 search() 的成功判定先拦下
        // （Provider 臂）——这里钉纯函数对它们的兜底判定。
        assert!(is_challenge(reqwest::StatusCode::INTERNAL_SERVER_ERROR, ""));
        assert!(is_challenge(reqwest::StatusCode::TOO_MANY_REQUESTS, ""));
    }

    /// DDG 跳转链接剥壳（ac16 真机实测形态）：`uddg=` 参数百分号解码出
    /// 真实目标——来源分级、取全文、证据出处都吃真实主机。普通直链不
    /// 动；解码不像 http(s) 时原样保留。
    #[test]
    fn parses_redirect_links_into_real_target_urls() {
        let html = r#"<html><body>
            <a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fwww.postgresql.org%2Fdocs%2Fcurrent%2Ftransaction-iso.html&amp;rut=62d5332d">First-updater-wins</a>
            <a class="result__snippet">snippet mentions first-updater-wins</a>
            <a class="result__a" href="https://example.com/direct">Direct Link</a>
            <a class="result__snippet">direct</a>
        </body></html>"#;
        let hits = parse_ddg_html(html, 5);
        assert_eq!(hits.len(), 2);
        assert_eq!(
            hits[0].url,
            "https://www.postgresql.org/docs/current/transaction-iso.html"
        );
        assert_eq!(hits[1].url, "https://example.com/direct");
        // 破损形态 fail-open：uddg 解码不出 http(s) → 保留原 href。
        assert_eq!(
            decode_ddg_redirect("//duckduckgo.com/l/?uddg=not-a-url&rut=x"),
            "//duckduckgo.com/l/?uddg=not-a-url&rut=x"
        );
        assert_eq!(decode_ddg_redirect("https://example.com/plain"), "https://example.com/plain");
    }
}
