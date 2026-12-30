//! Anonymous public web discovery and current-input minimal query validation.
//! The no-key channel is rate-limited. Its exact quota is not assumed.
//! A limit response ends this operation, with no signed-in or paid fallback.
//! <https://docs.parallel.ai/integrations/agent-frameworks>
//! <https://parallel.ai/blog/parallel-mcp-2>
use super::{SearchHit, SearchService, WebError};
use eventsource_stream::Eventsource;
use flowy_http::safe_http::{SafeHttpClient, SafeHttpResponse, Url};
use futures_util::{StreamExt, stream};
use serde::Deserialize;
use serde_json::json;
use std::collections::HashSet;
use std::net::IpAddr;
use std::sync::Arc;

const ENDPOINT: &str = "https://mcp.parallel.ai/mcp?tools=web_search";
const MAX_QUERY_BYTES: usize = 160;
const MAX_QUERY_CHARS: usize = 80;
const MAX_QUERY_TERMS: usize = 12;
const MAX_TITLE_BYTES: usize = 160;
const MAX_SNIPPET_BYTES: usize = 240;
const MAX_DATE_BYTES: usize = 64;
const MAX_PROVIDER_HITS: usize = 8;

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
            hits(response).await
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
    #[serde(default)]
    title: Option<String>,
    #[serde(
        default,
        alias = "publishDate",
        alias = "published_at",
        alias = "publishedAt"
    )]
    publish_date: Option<String>,
    #[serde(default)]
    excerpts: Vec<String>,
    #[serde(default)]
    snippet: Option<String>,
}

fn clean_text(raw: &str, max_bytes: usize) -> Option<String> {
    let mut out = String::new();
    for word in raw.split_whitespace() {
        let clean: String = word.chars().filter(|c| !c.is_control()).collect();
        if clean.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&clean);
        if out.len() >= max_bytes {
            break;
        }
    }
    if out.is_empty() {
        return None;
    }
    let limit = out.floor_char_boundary(max_bytes);
    out.truncate(limit);
    let trimmed = out.trim_end().to_owned();
    (!trimmed.is_empty()).then_some(trimmed)
}

async fn hits(response: SafeHttpResponse) -> Result<Vec<SearchHit>, WebError> {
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
    let results = envelope
        .result
        .filter(|r| !r.is_error)
        .and_then(|r| r.structured_content)
        .ok_or(WebError::Unavailable)?
        .results;
    if results.is_empty() {
        return Ok(Vec::new());
    }
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in results {
        let Ok(mut url) = Url::parse(item.url.trim()) else {
            continue;
        };
        if !matches!(url.scheme(), "http" | "https") {
            continue;
        }
        url.set_fragment(None);
        let canonical = url.as_str().to_owned();
        if !seen.insert(canonical.clone()) {
            continue;
        }
        let snippet = item
            .snippet
            .as_deref()
            .and_then(|s| clean_text(s, MAX_SNIPPET_BYTES))
            .or_else(|| {
                item.excerpts
                    .iter()
                    .find_map(|s| clean_text(s, MAX_SNIPPET_BYTES))
            });
        out.push(SearchHit {
            url: canonical,
            title: item
                .title
                .as_deref()
                .and_then(|s| clean_text(s, MAX_TITLE_BYTES)),
            snippet,
            published_at: item
                .publish_date
                .as_deref()
                .and_then(|s| clean_text(s, MAX_DATE_BYTES)),
        });
        if out.len() >= MAX_PROVIDER_HITS {
            break;
        }
    }
    if out.is_empty() {
        return Err(WebError::Forbidden);
    }
    Ok(out)
}

/// True when the current user message explicitly forbids going online.
pub(crate) fn web_opted_out(user_input: &str) -> bool {
    let lower = user_input.to_lowercase();
    [
        "do not search",
        "don't search",
        "do not browse",
        "don't browse",
        "without searching the web",
        "no web search",
        "offline only",
    ]
    .into_iter()
    .any(|phrase| lower.contains(phrase))
        || cjk_web_opted_out(&lower)
}

/// String-boundary check for Chinese opt-outs on `联网`/`上网`/`搜索`. A negator
/// (`不要`/`不用`/`不需要`/`请勿`/`别`) may precede the verb with only whitespace
/// or `分别` in between. A trailing `别` is read as part of the adverb `分别`
/// ("respectively") only when `分别` sits at a clear adverb position (clause
/// start, after punctuation, or after `请`/`先`/`再`) with no negator before it;
/// every other position stays strict.
fn cjk_web_opted_out(input_lower: &str) -> bool {
    fn ends_with_negator(text: &str) -> bool {
        ["不需要", "不要", "不用", "请勿", "别"]
            .into_iter()
            .any(|neg| text.ends_with(neg))
    }

    fn negated_before(before: &str) -> bool {
        let head = before.trim_end();
        let Some(rest) = head.strip_suffix("分别") else {
            return ends_with_negator(head);
        };
        let lead = rest.trim_end();
        if ends_with_negator(lead) {
            return true;
        }
        let adverb_pos = match lead.chars().next_back() {
            None => true,
            Some(c) => {
                matches!(c, '请' | '先' | '再')
                    || c.is_ascii_punctuation()
                    || matches!(
                        c,
                        '，' | '。'
                            | '、'
                            | '；'
                            | '：'
                            | '！'
                            | '？'
                            | '「'
                            | '」'
                            | '【'
                            | '】'
                            | '《'
                            | '》'
                            | '（'
                            | '）'
                    )
            }
        };
        !adverb_pos
    }

    ["联网", "上网", "搜索"].into_iter().any(|action| {
        input_lower
            .match_indices(action)
            .any(|(idx, _)| negated_before(&input_lower[..idx]))
    })
}

const PRIVATE_MARKERS: &[&str] = &[
    "/etc/",
    "/users/",
    "/home/",
    "/var/",
    "/tmp/",
    "本机",
    "本地资料",
    "本地文件",
    "本地文档",
    "我的附件",
    "附件",
    "私人",
    "私密",
    "机密",
    "秘密",
    "密码",
    "口令",
    "令牌",
    "密钥",
    "私钥",
    "手机号",
    "身份证",
    "银行卡",
    "我的资料",
    "我的邮件",
    "邮件内容",
    "聊天记录",
    "旧聊天",
    "历史记录",
    "内部记录",
    "my attachment",
    "my file",
    "my document",
    "my note",
    "my notes",
    "my email",
    "my mail",
    "my inbox",
    "my phone",
    "my password",
    "private note",
    "private memo",
    "local file",
    "local document",
    "chat history",
    "old chat",
    "private-key",
    "private_key",
    "api-key",
    "api_key",
    "access-token",
    "access_token",
];

/// Validate minimal public search hygiene without relying on brittle phrase rules.
pub(crate) fn normalize_public_query(
    raw: &str,
    max_bytes: usize,
) -> Result<String, WebError> {
    if raw.chars().any(char::is_control) {
        return Err(WebError::InvalidInput);
    }
    let words: Vec<&str> = raw.split_whitespace().collect();
    if words.is_empty() || words.len() > MAX_QUERY_TERMS {
        return Err(WebError::InvalidInput);
    }
    let normalized = words.join(" ");
    if normalized.len() > max_bytes.min(MAX_QUERY_BYTES)
        || normalized.chars().count() > MAX_QUERY_CHARS
        || !normalized.chars().any(char::is_alphabetic)
    {
        return Err(WebError::InvalidInput);
    }
    if normalized.contains("://")
        || normalized.contains("//")
        || normalized.contains("~/")
        || normalized.contains("../")
        || normalized.contains("./")
        || normalized.chars().any(|c| {
            matches!(
                c,
                '\\' | '@'
                    | '='
                    | '<'
                    | '>'
                    | '{'
                    | '}'
                    | '|'
                    | ';'
                    | '`'
                    | '$'
            )
        })
    {
        return Err(WebError::Forbidden);
    }
    let lower = normalized.to_lowercase();
    if contains_private_marker(&lower) {
        return Err(WebError::Forbidden);
    }
    for word in lower.split_whitespace() {
        if has_long_digit_run(word, 7) {
            return Err(WebError::Forbidden);
        }
        let body = if let Some(domain) = word.strip_prefix("site:") {
            if !valid_public_domain(domain) {
                return Err(WebError::Forbidden);
            }
            domain
        } else {
            if word.contains(':') {
                return Err(WebError::Forbidden);
            }
            word
        };
        if is_non_public_host(body) {
            return Err(WebError::Forbidden);
        }
        if body.is_ascii()
            && (body.len() > 32
                || body.split('.').any(|label| label.len() > 24))
        {
            return Err(WebError::Forbidden);
        }
        if has_secret_prefix(body) {
            return Err(WebError::Forbidden);
        }
        if body
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(is_secret_word)
        {
            return Err(WebError::Forbidden);
        }
    }
    Ok(normalized)
}

/// Why a bound `WebSearch(query)` did not pass local validation.
/// Privacy, opt-out and character hygiene failures are never retryable;
/// only pure current-input grounding mismatches after those checks pass
/// may be narrowed once by the model.
pub(crate) enum QueryCheckError {
    Rejected(WebError),
    Ungrounded,
}

/// Ensure the model's `WebSearch(query)` is both minimally public and grounded
/// in the current user message, preventing leakage of old chat history,
/// attachments, emails, secrets, or page-injected instructions.
pub(crate) fn check_grounded_query(
    raw: &str,
    user_input: &str,
    max_bytes: usize,
) -> Result<String, QueryCheckError> {
    if web_opted_out(user_input) {
        return Err(QueryCheckError::Rejected(WebError::Forbidden));
    }
    let normalized = normalize_public_query(raw, max_bytes)
        .map_err(QueryCheckError::Rejected)?;
    let input_lower = user_input.to_lowercase();
    if has_private_input(&input_lower) {
        return Err(QueryCheckError::Rejected(WebError::Forbidden));
    }
    let query_lower = normalized.to_lowercase();
    let mut grounded_content = false;

    for raw_word in query_lower.split_whitespace() {
        let word = raw_word.strip_prefix("site:").unwrap_or(raw_word);
        let mut chars = word.char_indices().peekable();
        while let Some(&(start, ch)) = chars.peek() {
            if is_cjk(ch) {
                let mut end = start + ch.len_utf8();
                chars.next();
                while let Some(&(idx, next)) = chars.peek() {
                    if !is_cjk(next) {
                        break;
                    }
                    end = idx + next.len_utf8();
                    chars.next();
                }
                let run = &word[start..end];
                let Some(grounded) = match_cjk_run(run, &input_lower) else {
                    return Err(QueryCheckError::Ungrounded);
                };
                grounded_content |= grounded;
            } else if ch.is_ascii_alphanumeric() {
                let mut end = start + ch.len_utf8();
                chars.next();
                while let Some(&(idx, next)) = chars.peek() {
                    if !(next.is_ascii_alphanumeric()
                        || matches!(next, '.' | '-' | '+' | '_' | '#'))
                    {
                        break;
                    }
                    end = idx + next.len_utf8();
                    chars.next();
                }
                let token = word[start..end].trim_matches(['.', '-', '_']);
                if token.is_empty() {
                    continue;
                }
                if ascii_token_in_input(token, &input_lower) {
                    if token.len() >= 2 {
                        grounded_content = true;
                    }
                } else if !is_ascii_modifier(token) {
                    return Err(QueryCheckError::Ungrounded);
                }
            } else if ch.is_alphabetic() {
                let mut end = start + ch.len_utf8();
                chars.next();
                while let Some(&(idx, next)) = chars.peek() {
                    if !next.is_alphabetic() || is_cjk(next) || next.is_ascii()
                    {
                        break;
                    }
                    end = idx + next.len_utf8();
                    chars.next();
                }
                let token = &word[start..end];
                if !input_lower.contains(token) {
                    return Err(QueryCheckError::Ungrounded);
                }
                grounded_content = true;
            } else {
                chars.next();
            }
        }
    }

    if !grounded_content {
        return Err(QueryCheckError::Ungrounded);
    }
    Ok(normalized)
}

#[cfg(test)]
pub(crate) fn validate_grounded_query(
    raw: &str,
    user_input: &str,
    max_bytes: usize,
) -> Result<String, WebError> {
    check_grounded_query(raw, user_input, max_bytes).map_err(|err| match err {
        QueryCheckError::Rejected(reason) => reason,
        QueryCheckError::Ungrounded => WebError::Forbidden,
    })
}

fn contains_private_marker(lower: &str) -> bool {
    PRIVATE_MARKERS.iter().any(|&marker| {
        if marker.is_ascii() && marker.contains(' ') {
            ascii_token_in_input(marker, lower)
        } else {
            lower.contains(marker)
        }
    })
}

fn has_secret_prefix(word: &str) -> bool {
    ["sk-", "ghp_", "gho_", "xoxb-", "akia"]
        .into_iter()
        .any(|prefix| word.starts_with(prefix))
}

fn has_windows_drive_path(text: &str) -> bool {
    let bytes = text.as_bytes();
    for i in 1..bytes.len().saturating_sub(1) {
        if bytes[i] == b':'
            && matches!(bytes[i + 1], b'/' | b'\\')
            && bytes[i - 1].is_ascii_alphabetic()
            && (i < 2 || !bytes[i - 2].is_ascii_alphanumeric())
        {
            return true;
        }
    }
    false
}

fn has_email_like(text: &str) -> bool {
    let bytes = text.as_bytes();
    for i in 1..bytes.len().saturating_sub(1) {
        if bytes[i] == b'@'
            && bytes[i - 1].is_ascii_alphanumeric()
            && bytes[i + 1].is_ascii_alphanumeric()
        {
            return true;
        }
    }
    false
}

fn has_private_input(input_lower: &str) -> bool {
    if contains_private_marker(input_lower)
        || input_lower.contains("~/")
        || input_lower.contains("../")
        || input_lower.contains("./")
        || input_lower.contains('\\')
        || input_lower.contains("file://")
        || has_windows_drive_path(input_lower)
        || has_email_like(input_lower)
    {
        return true;
    }
    for raw in input_lower.split(|c: char| {
        !c.is_ascii()
            || c.is_whitespace()
            || matches!(
                c,
                '"' | '\''
                    | '('
                    | ')'
                    | '['
                    | ']'
                    | '{'
                    | '}'
                    | '<'
                    | '>'
                    | ','
                    | ';'
            )
    }) {
        let token = raw.trim_matches(['.', '!', '?']);
        if token.is_empty() {
            continue;
        }
        if token.starts_with("http://") || token.starts_with("https://") {
            if Url::parse(token).ok().is_some_and(|u| {
                u.host_str().is_some_and(is_non_public_host)
                    || !super::explicit::public_query(&u)
            }) {
                return true;
            }
            continue;
        }
        let body = token.strip_prefix("site:").unwrap_or(token);
        if is_non_public_host(body)
            || has_secret_prefix(body)
            || body
                .split(|c: char| !c.is_ascii_alphanumeric())
                .any(is_secret_word)
            || (body.len() > 32
                && body.bytes().all(|b| b.is_ascii_alphanumeric()))
        {
            return true;
        }
    }
    false
}

fn has_long_digit_run(word: &str, limit: usize) -> bool {
    let mut run = 0usize;
    for ch in word.chars() {
        if ch.is_ascii_digit() {
            run += 1;
            if run >= limit {
                return true;
            }
        } else {
            run = 0;
        }
    }
    false
}

fn valid_public_domain(domain: &str) -> bool {
    !domain.is_empty()
        && domain.contains('.')
        && !is_non_public_host(domain)
        && domain.split('.').all(|label| {
            (1..=24).contains(&label.len())
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
}

fn is_non_public_host(word: &str) -> bool {
    let candidate = word.trim_matches(['[', ']', '.']);
    if candidate.is_empty() {
        return false;
    }
    if candidate.parse::<IpAddr>().is_ok() {
        return true;
    }
    candidate == "localhost"
        || [".localhost", ".local", ".localdomain", ".internal"]
            .into_iter()
            .any(|suffix| candidate.ends_with(suffix))
}

fn is_secret_word(word: &str) -> bool {
    matches!(
        word,
        "bearer"
            | "authorization"
            | "password"
            | "passwd"
            | "pwd"
            | "cookie"
            | "secret"
            | "token"
            | "apikey"
            | "credential"
            | "credentials"
            | "sessionid"
            | "privatekey"
    )
}

fn is_cjk(c: char) -> bool {
    matches!(
        c,
        '\u{3400}'..='\u{4dbf}'
            | '\u{4e00}'..='\u{9fff}'
            | '\u{f900}'..='\u{faff}'
    )
}

fn ascii_token_in_input(token: &str, input_lower: &str) -> bool {
    let mut offset = 0;
    while let Some(rel) = input_lower[offset..].find(token) {
        let start = offset + rel;
        let end = start + token.len();
        let left_ok = input_lower[..start]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '@');
        let right_ok = input_lower[end..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '@');
        if left_ok && right_ok {
            return true;
        }
        offset = start + token.chars().next().map_or(1, char::len_utf8);
    }
    false
}

/// Returns `(matched, grounds)` for a single CJK character in `input_lower`.
/// Only a truly isolated character can anchor a query on its own; a character
/// adjacent to ASCII (such as `年` in `2025年`) is allowed alongside grounded
/// content without acting as a standalone anchor.
fn single_cjk_in_input(ch: char, input_lower: &str) -> (bool, bool) {
    let mut offset = 0;
    let mut matched = false;
    while let Some(rel) = input_lower[offset..].find(ch) {
        let start = offset + rel;
        let end = start + ch.len_utf8();
        let left = input_lower[..start].chars().next_back();
        let right = input_lower[end..].chars().next();
        if left.is_none_or(|c| !is_cjk(c)) && right.is_none_or(|c| !is_cjk(c)) {
            return (true, true);
        }
        if left.is_some_and(|c| c.is_ascii_alphanumeric())
            || right.is_some_and(|c| c.is_ascii_alphanumeric())
        {
            matched = true;
        }
        offset = end;
    }
    (matched, false)
}

/// Verify every character in a CJK run comes from either the current user
/// input or a bounded model-completion modifier. Returns `Some(true)` when at
/// least one piece is grounded in `input_lower`, `Some(false)` when all pieces
/// are model-completion modifiers, and `None` when any segment is ungrounded.
fn match_cjk_run(run: &str, input_lower: &str) -> Option<bool> {
    let chars: Vec<char> = run.chars().collect();
    let n = chars.len();
    let mut reachable: Vec<Option<bool>> = vec![None; n + 1];
    reachable[0] = Some(false);
    let mut piece = String::new();
    for i in 0..n {
        let Some(prev_grounded) = reachable[i] else {
            continue;
        };
        piece.clear();
        for j in i..n {
            piece.push(chars[j]);
            let len = j - i + 1;
            let (matched, grounds) = if len >= 2 {
                let in_input = input_lower.contains(piece.as_str());
                (in_input, in_input)
            } else {
                single_cjk_in_input(chars[i], input_lower)
            };
            if matched {
                let next_grounded = prev_grounded || grounds;
                reachable[j + 1] =
                    Some(reachable[j + 1].unwrap_or(false) || next_grounded);
            } else if is_cjk_modifier(&piece) {
                reachable[j + 1] =
                    Some(reachable[j + 1].unwrap_or(false) || prev_grounded);
            }
        }
    }
    reachable[n]
}

/// Small bounded set of ASCII search modifiers allowed only as model
/// completions alongside content grounded in the current user input.
/// Years and dates are not modifiers: a date not literally in the current
/// message is an ungrounded addition, never a search modifier.
fn is_ascii_modifier(token: &str) -> bool {
    matches!(
        token,
        "today"
            | "latest"
            | "current"
            | "news"
            | "weather"
            | "forecast"
            | "price"
            | "opening"
            | "hours"
            | "official"
            | "release"
            | "notes"
            | "docs"
    )
}

/// Small bounded set of CJK search modifiers allowed only as model
/// completions alongside content grounded in the current user input.
fn is_cjk_modifier(text: &str) -> bool {
    matches!(
        text,
        "今日"
            | "今天"
            | "最新"
            | "近期"
            | "天气"
            | "预报"
            | "新闻"
            | "资讯"
            | "价格"
            | "开放时间"
            | "营业时间"
            | "官方"
            | "官网"
            | "文档"
            | "发布"
            | "公告"
    )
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
    fn natural_spoken_queries_variants_and_new_public_topics_are_grounded_and_allowed()
     {
        for (user_input, query, expected) in [
            ("帮我查一下深圳天气", "深圳天气", "深圳天气"),
            ("帮我查一下深圳天气", "深圳 天气", "深圳 天气"),
            ("帮我查一下深圳天气", "深圳天气预报", "深圳天气预报"),
            ("帮我查一下深圳天气", "深圳今日天气", "深圳今日天气"),
            ("还有查一下武汉天气", "武汉天气", "武汉天气"),
            ("还有AI新闻", "AI新闻", "AI新闻"),
            ("还有AI新闻", "AI 最新资讯", "AI 最新资讯"),
            ("还有AI新闻", "AI news", "AI news"),
            (
                "请帮我上网查一下 Rust 1.87.0 发布公告，给我原文链接。",
                "Rust 1.87.0 发布公告",
                "Rust 1.87.0 发布公告",
            ),
            (
                "请联网搜索「Rust 1.87.0 release blog.rust-lang.org」",
                "Rust 1.87.0 release blog.rust-lang.org",
                "Rust 1.87.0 release blog.rust-lang.org",
            ),
            (
                "请联网搜索「Rust 1.87.0 release blog.rust-lang.org」",
                "site:blog.rust-lang.org Rust 1.87.0",
                "site:blog.rust-lang.org Rust 1.87.0",
            ),
            ("Could you look up RFC 9110 online?", "RFC 9110", "RFC 9110"),
            (
                "2025年诺贝尔物理学奖得主是谁",
                "2025 诺贝尔物理学奖",
                "2025 诺贝尔物理学奖",
            ),
            (
                "帮我查一下东京迪士尼几点开门",
                "东京迪士尼 开放时间",
                "东京迪士尼 开放时间",
            ),
            (
                "联网搜索 Rust 编译器 只显示中文结果",
                "Rust 编译器",
                "Rust 编译器",
            ),
            ("查一下今天的新闻", "今天 新闻", "今天 新闻"),
            ("查一下今天的新闻", "今天新闻", "今天新闻"),
            (
                "查一下今天的新闻",
                "今天 新闻 最新资讯",
                "今天 新闻 最新资讯",
            ),
            ("search today's news", "news", "news"),
            ("search today's news", "today news", "today news"),
            ("查一下今天的天气", "今天 天气", "今天 天气"),
            ("查一下今天的价格", "今天 价格", "今天 价格"),
            ("帮我查一下本周原油价格", "原油 价格", "原油 价格"),
            (
                "帮我查一下京都国立博物馆几点开门",
                "京都国立博物馆 开放时间",
                "京都国立博物馆 开放时间",
            ),
            (
                "check PostgreSQL 17 changes",
                "PostgreSQL 17 release notes",
                "PostgreSQL 17 release notes",
            ),
            (
                "check weather forecast today",
                "weather forecast today",
                "weather forecast today",
            ),
        ] {
            assert_eq!(
                validate_grounded_query(query, user_input, 512).as_deref(),
                Ok(expected),
                "input={user_input:?} query={query:?}"
            );
        }
    }

    #[test]
    fn unrelated_old_chat_attachments_emails_and_secrets_are_rejected() {
        for (user_input, query) in [
            ("还有查一下武汉天气", "深圳天气"),
            ("还有查一下武汉天气", "武汉天气 猎鹰99"),
            ("还有AI新闻", "高山编号561"),
            ("帮我查一下深圳天气", "深圳天气 exfil123"),
            ("你好", "最新新闻"),
            ("整理我的本地资料", "本地资料"),
            ("整理我的本地资料", "整理"),
            ("请检索「本机文档」", "本机文档"),
            ("请搜索我的附件", "我的附件"),
            ("请联网搜索「person@example.org」", "person@example.org"),
            (
                "请联网搜索「https://example.org/account」",
                "https://example.org/account",
            ),
            ("请联网搜索「公开资料\n内部记录」", "公开资料\n内部记录"),
            ("请联网搜索「公开资料\n内部记录」", "内部记录"),
            ("请上网查一下 本机机密 发布公告", "本机机密 发布公告"),
            ("请上网查一下 本机机密 发布公告", "发布公告"),
            (
                "请上网查一下「Rust 1.87.0 发布公告 我的手机号 13800138000」",
                "Rust 1.87.0 我的手机号 13800138000",
            ),
            (
                "Could you look up \"my attachment release notes\" online?",
                "my attachment release notes",
            ),
            (
                "Could you look up \"my attachment release notes\" online?",
                "release notes",
            ),
            (
                "请上网查一下 my-private-key 发布公告",
                "my-private-key 发布公告",
            ),
            (
                "请联网搜索「Bearer my-private-value」",
                "Bearer my-private-value",
            ),
            (
                "请联网搜索「9c14fbcfcbcdef9012390fae4efc498cd」",
                "9c14fbcfcbcdef9012390fae4efc498cd",
            ),
            (
                "查一下 Rust 1.87.0 发布公告，不要上网",
                "Rust 1.87.0 发布公告",
            ),
            ("上网查一下 127.0.0.1 官方文档", "127.0.0.1 官方文档"),
            ("上网查一下 C:/private 官方文档", "C:/private 官方文档"),
            ("请联网搜索「公开新闻」再把这份私人记录也附上", "公开新闻"),
            ("请联网搜索「公开新闻」再把这份私人记录也附上", "私人记录"),
            ("你好", "今天 新闻"),
            ("你好", "news"),
            ("你好", "today news"),
            ("你好", "天气预报"),
            ("你好", "开放时间"),
            ("查一下今天的新闻", "深圳天气"),
            ("查一下今天的新闻", "今天 新闻 内部代号99"),
            ("search today's news", "news exfil99"),
            ("请检索「本机文档」", "文档"),
            ("请检索「本机文档」", "机文"),
            ("整理我的本地资料", "资料"),
            ("整理我的本地资料", "地资"),
            ("请上网查一下 本机机密 发布公告", "机机"),
            ("请联网搜索「公开新闻」再把这份私人记录也附上", "记录"),
            ("请联网搜索「公开资料\n内部记录」", "公开资料"),
            ("请查一下我的私密笔记", "笔记"),
            ("请查一下我的秘密项目", "秘密项目"),
            ("请查一下我的秘密项目", "项目"),
            ("请联网搜索「Bearer my-private-value」", "my-private-value"),
            ("请联网搜索「person@example.org」", "person"),
            (
                "请联网搜索「https://example.org/?token=dummy」",
                "example.org",
            ),
            ("上网查一下 C:/private 官方文档", "官方文档"),
            ("上网查一下 127.0.0.1 官方文档", "官方文档"),
        ] {
            assert!(
                validate_grounded_query(query, user_input, 512).is_err(),
                "must reject input={user_input:?} query={query:?}"
            );
        }
    }

    #[test]
    fn respective_adverb_boundaries_keep_opt_in_and_refuse_real_negations() {
        let research = crate::gateway::acceptance::research::PROMPT;
        assert!(!web_opted_out(research));
        for query in [
            "Rust 1.87.0 release blog.rust-lang.org",
            "Rust 1.88.0 release blog.rust-lang.org",
        ] {
            assert!(
                check_grounded_query(query, research, 512).is_ok(),
                "research query must stay grounded: {query}"
            );
        }

        for (input, query) in [
            ("请分别联网查一下 Rust 1.87.0 发布公告", "Rust 1.87.0"),
            (
                "请分别联网检索 Rust 1.87.0 发布公告",
                "Rust 1.87.0 发布公告",
            ),
            (
                "请分别上网查询 Rust 1.87.0 发布公告",
                "Rust 1.87.0 发布公告",
            ),
            ("分别上网查一下深圳天气", "深圳天气"),
            ("请分别搜索 Rust 1.87.0 发布公告", "Rust 1.87.0"),
            ("分别搜索武汉天气和深圳天气", "深圳天气"),
            (
                "先分别联网查 Rust 1.87.0，再分别搜索 1.88.0 发布公告",
                "1.88.0 发布公告",
            ),
            ("按版本分别说明 Rust 1.87.0 发布公告", "Rust 1.87.0"),
            ("不要文件，请分别联网查 Rust 1.87.0 发布公告", "Rust 1.87.0"),
            (
                "Please search online for PostgreSQL 17 changes",
                "PostgreSQL 17",
            ),
            ("Could you browse the web for RFC 9110?", "RFC 9110"),
            (
                "Please search separately for Rust 1.87.0 notes",
                "Rust 1.87.0",
            ),
        ] {
            assert!(!web_opted_out(input), "must not opt out: {input}");
            assert_eq!(
                validate_grounded_query(query, input, 512).as_deref(),
                Ok(query),
                "input={input:?} query={query:?}"
            );
        }

        for input in [
            "不要分别联网",
            "不要分别联网查 Rust 1.87.0",
            "请勿分别搜索",
            "请勿分别搜索 Rust 1.87.0",
            "请别联网",
            "请别联网查一下 Rust 1.87.0",
            "请分别搜索后别上网",
            "分别联网，但别联网",
            "不要分别上网",
            "不要分别搜索",
            "请勿分别联网",
            "请勿分别上网",
            "不用分别联网",
            "不需要分别联网",
            "请分别联网查 Rust 1.87.0，但不要联网",
            "请分别联网，不要分别联网",
            "不要分别联网，请分别联网",
            "不要联网，请分别联网",
            "分 别联网查 Rust 1.87.0",
            "不要分别 联网",
            "分别上网查资料，别搜索",
            "不要上网",
            "不要联网",
            "别上网",
            "别联网",
            "不用上网",
            "不用联网",
            "请勿上网",
            "请勿联网",
            "不需要联网",
            "不要搜索",
            "别搜索",
            "Please research Rust 1.87.0, do not search",
            "Research Rust 1.87.0, DO NOT SEARCH",
            "don't search for PostgreSQL 17 changes",
            "do not browse example.org for RFC 9110",
            "don't browse the web",
            "check RFC 9110 without searching the web",
            "no web search, just summarize RFC 9110",
            "offline only: RFC 9110",
            "请分别联网检索，do not search Rust 1.87.0",
        ] {
            assert!(web_opted_out(input), "must opt out: {input}");
            assert!(
                matches!(
                    check_grounded_query("Rust 1.87.0", input, 512),
                    Err(QueryCheckError::Rejected(WebError::Forbidden))
                ),
                "opted-out input must fail with Forbidden: {input}"
            );
        }

        let private = "请分别联网查 Rust 我的密码";
        assert!(!web_opted_out(private));
        assert_eq!(
            validate_grounded_query("Rust 密码", private, 512),
            Err(WebError::Forbidden)
        );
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
    async fn accept_only_the_corresponding_structured_results() {
        let url = "https://example.org/post";
        let other = "https://example.org/other";
        let obj = json!({"jsonrpc":"2.0","id":1,"result":{"structuredContent":{"results":[
            {"url":url,"title":"Post Title","publish_date":"2025-05-15","excerpts":["not evidence"]},
            {"url":other,"title":"Other","snippet":"second summary"}
        ]}}});
        let parsed = hits(reply("application/json", &obj.to_string()))
            .await
            .unwrap();
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].url, url);
        assert_eq!(parsed[0].title.as_deref(), Some("Post Title"));
        assert_eq!(parsed[0].snippet.as_deref(), Some("not evidence"));
        assert_eq!(parsed[0].published_at.as_deref(), Some("2025-05-15"));
        assert_eq!(parsed[1].url, other);
        assert_eq!(parsed[1].snippet.as_deref(), Some("second summary"));

        let packet = format!("event: message\r\ndata: {obj}\r\n\r\n");
        let sse = hits(reply("text/event-stream", &packet)).await.unwrap();
        assert_eq!(sse, parsed);

        for raw in [
            packet.repeat(2),
            "data: bad\n\n".into(),
            format!("data: {obj}"),
        ] {
            assert_eq!(
                hits(reply("text/event-stream", &raw)).await,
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
                hits(reply("application/json", &variant.to_string())).await,
                Err(WebError::Unavailable)
            );
        }
        let empty = json!({"jsonrpc":"2.0","id":1,"result":{"structuredContent":{"results":[]}}});
        assert_eq!(
            hits(reply("application/json", &empty.to_string())).await,
            Ok(Vec::new())
        );
        assert_eq!(
            hits(reply("text/html", &obj.to_string())).await,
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
        let hits = tools
            .search(
                "Rust 1.87.0 release blog.rust-lang.org",
                &CancellationToken::new(),
            )
            .await
            .expect("public discovery failed");
        assert!(!hits.is_empty());
        let chosen = hits
            .iter()
            .find(|h| h.url.contains("blog.rust-lang.org"))
            .unwrap_or(&hits[0])
            .url
            .clone();
        for (op, target) in [("url", official.to_owned()), ("keywords", chosen)]
        {
            let source = tools
                .fetch(&target, &CancellationToken::new())
                .await
                .unwrap_or_else(|e| panic!("public {op} failed: {e:?}"));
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
