//! Paid opt-in check for three sequential quick web lookups in one Main chat.
//! Logs contain only structure, booleans and counts, never queries, web pages,
//! raw replies, personal data or credentials.
use super::*;
use flowy_http::safe_http::Url;
use jiff::{Timestamp, civil::Date, tz::TimeZone};
use serde::Serialize;

const ROUNDS: [(RoundKind, &str); 3] = [
    (RoundKind::ShenzhenWeather, "帮我查一下深圳天气"),
    (RoundKind::WuhanWeather, "还有查一下武汉天气"),
    (RoundKind::AiNews, "还有AI新闻"),
];
const EN_MONTHS: &str = "january february march april may june july august september october november december";
const WEATHER_ZH: &str = "晴 多云 阴 雨 雪 雾 霾 风 湿度 降水 空气质量 紫外线 气温 温度 体感 最高 最低 天气";
const WEATHER_EN: &str = "sunny|cloudy|overcast|rain|rainy|shower|showers|snow|wind|windy|humidity|clear|fog|haze|temperature|forecast|weather";
const WEATHER_FRESH_ZH: &str =
    "实况 实时 今日 今天 当前 最新 更新 预报 截至 明天 未来";
const WEATHER_FRESH_EN: &str = "today|current|live|updated|forecast|as of|now";
const AI_ZH: &str = "人工智能 大模型 语言模型 多模态 生成式 智能体 机器学习 深度学习 神经网络 开源模型 推理模型 算力 语音识别";
const AI_EN: &str = "ai|agi|aigc|llm|llms|artificial intelligence|machine learning|deep learning|generative ai|language model|foundation model|multimodal|neural network|ai agent|ai model|speech recognition";
const GENERIC_ASCII_NEWS: &str = "about after before under between through during where which while today month latest recent report article story update updates model models system systems company companies artificial intelligence speech recognition source https";
const GENERIC_CJK_NEWS: &str = "大语言模型 人工智能 语言模型 机器学习 深度学习 神经网络 大模型 多模态 生成式 智能体 语音识别 科技新闻 最新消息 最新动态 原文链接 查看原文 为您整理 为你整理";
const NON_TEMP_DU_PREFIX: &str = "湿度 能见度 角度 速度 进度 长度 宽度 高度 深度 浓度 密度 亮度 强度 满意度 舒适度 百度";
pub(super) const PROMISE_PHRASES: &str = "创建任务 创建了独立任务 新建了任务 交由独立任务 稍后发给 稍后回复 稍后告知 完成后通知 正在为你查询 正在为您查询 正在帮你查询 正在帮您查询 稍等，我正在 稍候，我正在";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RoundKind {
    ShenzhenWeather,
    WuhanWeather,
    AiNews,
}

impl RoundKind {
    fn weather_city(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::ShenzhenWeather => Some(("深圳", "shenzhen")),
            Self::WuhanWeather => Some(("武汉", "wuhan")),
            Self::AiNews => None,
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct FetchedPage {
    pub(super) original_url: String,
    pub(super) final_url: String,
    fetched_date: Date,
    pub(super) body_digest: [u8; 32],
    pub(super) text: String,
}

#[derive(Clone)]
pub(super) struct SearchEvent {
    pub(super) query_id: [u8; 32],
    pub(super) query: String,
    pub(super) urls: Vec<String>,
}

impl std::fmt::Debug for SearchEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SearchEvent")
            .field("hits", &self.urls.len())
            .finish()
    }
}

#[derive(Clone, Debug)]
pub(super) enum WebEvent {
    Search(SearchEvent),
    Fetch(FetchedPage),
}

#[derive(Clone, Debug, Default, Serialize)]
pub(super) struct TurnWebEvidence {
    #[serde(skip)]
    pub(super) events: Vec<WebEvent>,
    search_ok: bool,
    search_hits: usize,
    fetch_ok: bool,
    fetch_pages: usize,
    #[serde(default, skip_serializing_if = "is_false")]
    search_error_ungrounded: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    search_error_forbidden: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    search_error_rate_limited: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    search_error_other: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

type CollectorMap = BTreeMap<String, TurnWebEvidence>;
static COLLECTOR: Mutex<Option<Arc<Mutex<CollectorMap>>>> = Mutex::new(None);
pub(crate) struct SessionCollector(Arc<Mutex<CollectorMap>>);

impl SessionCollector {
    pub(super) fn install() -> Check<Self> {
        let entries = Arc::new(Mutex::new(BTreeMap::new()));
        let mut slot = COLLECTOR.lock().map_err(|_| "observer unavailable")?;
        if slot.is_some() {
            return Err("observer already active");
        }
        *slot = Some(entries.clone());
        Ok(Self(entries))
    }

    pub(super) fn take_for_turns(
        &self,
        ids: &[String],
    ) -> Check<Vec<TurnWebEvidence>> {
        let mut map = self.0.lock().map_err(|_| "observer unavailable")?;
        Ok(ids.iter().filter_map(|id| map.remove(id)).collect())
    }
}

impl Drop for SessionCollector {
    fn drop(&mut self) {
        if let Ok(mut slot) = COLLECTOR.lock() {
            *slot = None;
        }
    }
}

pub(super) fn observe(turn: &str, context: &Context) -> Option<Value> {
    let evidence = observe_context(context)?;
    let summary = json!(&evidence);
    if !turn.is_empty()
        && let Ok(slot) = COLLECTOR.lock()
        && let Some(entries) = slot.as_ref()
        && let Ok(mut map) = entries.lock()
    {
        map.insert(turn.to_owned(), evidence);
    }
    Some(summary)
}

fn norm_query(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

pub(super) fn observe_context(context: &Context) -> Option<TurnWebEvidence> {
    let tail = context
        .messages
        .iter()
        .rev()
        .take_while(|m| matches!(m, rpi_ai::Message::ToolResult(_)))
        .count();
    let start = context.messages.len().checked_sub(tail)?;
    let Some(rpi_ai::Message::Assistant(assistant)) = (tail > 0)
        .then(|| start.checked_sub(1).and_then(|i| context.messages.get(i)))
        .flatten()
    else {
        return None;
    };
    let (mut saw_web, mut ev) = (false, TurnWebEvidence::default());
    for msg in &context.messages[start..] {
        let rpi_ai::Message::ToolResult(res) = msg else {
            continue;
        };
        if !matches!(res.tool_name.as_str(), "WebSearch" | "WebFetch") {
            continue;
        }
        saw_web = true;
        let Some(call) = assistant.content.iter().find_map(|item| match item {
            rpi_ai::Content::ToolCall(c)
                if !res.tool_call_id.trim().is_empty()
                    && c.id == res.tool_call_id
                    && c.name == res.tool_name =>
            {
                Some(c)
            }
            _ => None,
        }) else {
            continue;
        };
        let raw = rpi_ai::Content::text_only(&res.content, "");
        let Ok(body) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        if res.tool_name == "WebSearch"
            && (res.is_error || body["status"] != "ok")
        {
            match body["reason"].as_str() {
                Some("ungroundedQuery") => ev.search_error_ungrounded = true,
                Some("forbidden") | Some("invalidInput") => {
                    ev.search_error_forbidden = true;
                }
                Some("rateLimited") => ev.search_error_rate_limited = true,
                _ => ev.search_error_other = true,
            }
        }
        if res.is_error || body["status"] != "ok" || body["untrusted"] != true {
            continue;
        }
        if res.tool_name == "WebSearch" {
            let call_q = call.arguments["query"].as_str().map(norm_query);
            let body_q = body["query"].as_str().map(norm_query);
            let ok = body["read"] == false
                && call_q.as_deref().is_some_and(|q| !q.is_empty())
                && call_q.is_some()
                && call_q == body_q;
            let Some(items) = body["results"].as_array().filter(|_| ok) else {
                continue;
            };
            let mut seen = HashSet::new();
            let urls: Vec<String> = items
                .iter()
                .filter_map(|it| it["url"].as_str().and_then(parse_url))
                .filter(|u| seen.insert(u.clone()))
                .collect();
            if let Some(query) = call_q.filter(|_| !urls.is_empty()) {
                let query_id: [u8; 32] =
                    Sha256::digest(query.as_bytes()).into();
                ev.search_ok = true;
                ev.search_hits += urls.len();
                ev.events.push(WebEvent::Search(SearchEvent {
                    query_id,
                    query,
                    urls,
                }));
            }
        } else {
            let src = &body["source"];
            let (Some(req_u), Some(orig), Some(fin), Some(date), Some(text)) = (
                call.arguments["url"].as_str().and_then(parse_url),
                src["originalUrl"].as_str().and_then(parse_url),
                src["finalUrl"].as_str().and_then(parse_url),
                src["fetchedAt"].as_str().and_then(parse_rfc3339_utc_date),
                src["text"].as_str().filter(|t| !t.trim().is_empty()),
            ) else {
                continue;
            };
            if req_u == orig {
                ev.fetch_ok = true;
                ev.fetch_pages += 1;
                ev.events.push(WebEvent::Fetch(FetchedPage {
                    original_url: orig,
                    final_url: fin,
                    fetched_date: date,
                    body_digest: normalized_text_digest(text),
                    text: text.to_owned(),
                }));
            }
        }
    }
    saw_web.then_some(ev)
}

fn normalized_text_digest(text: &str) -> [u8; 32] {
    let mut h = Sha256::new();
    for part in text.split_whitespace() {
        h.update(part.as_bytes());
        h.update(b" ");
    }
    h.finalize().into()
}

fn canonical_url(mut url: Url) -> Option<String> {
    url.host_str().filter(|h| h.contains('.'))?;
    url.set_fragment(None);
    let mut out = url.as_str().to_owned();
    if url.query().is_none() && url.path().len() > 1 && out.ends_with('/') {
        out.pop();
    }
    Some(out)
}

pub(super) fn parse_url(raw: &str) -> Option<String> {
    let text = raw.trim();
    if !crate::web_tools::is_only_url_like(text)
        || text.chars().any(|c| "()[]{}'".contains(c))
    {
        return None;
    }
    let mut urls = crate::web_tools::explicit_urls(text).into_iter();
    let url = urls.next()?;
    urls.next().is_none().then(|| canonical_url(url)).flatten()
}

pub(super) fn extract_reply_urls(reply: &str) -> Vec<String> {
    let parts: Vec<&str> = reply
        .split(|c: char| {
            let hidden = matches!(
                c,
                '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}'
                | '\u{2066}'..='\u{2069}' | '\u{feff}'
            );
            c.is_whitespace()
                || (!c.is_ascii() && !hidden)
                || "()[]{}'`".contains(c)
        })
        .map(|s| {
            s.strip_prefix('<')
                .and_then(|t| t.strip_suffix('>'))
                .or_else(|| {
                    s.strip_prefix('"').and_then(|t| t.strip_suffix('"'))
                })
                .unwrap_or(s)
        })
        .collect();
    let mut seen = HashSet::new();
    crate::web_tools::explicit_urls(&parts.join(" "))
        .into_iter()
        .filter_map(canonical_url)
        .filter(|u| seen.insert(u.clone()))
        .collect()
}

pub(super) fn strip_urls(text: &str) -> String {
    let (mut out, mut rest) = (String::with_capacity(text.len()), text);
    while let Some(ch) = rest.chars().next() {
        let pref = ["https://", "http://"].into_iter().find(|p| {
            rest.get(..p.len())
                .is_some_and(|h| h.eq_ignore_ascii_case(p))
        });
        if let Some(p) = pref {
            let tail = &rest[p.len()..];
            let end = tail
                .find(|c: char| {
                    c.is_whitespace()
                        || !c.is_ascii()
                        || "()[]{}<>\"'`".contains(c)
                })
                .unwrap_or(tail.len());
            out.push(' ');
            rest = &tail[end..];
        } else {
            out.push(ch);
            rest = &rest[ch.len_utf8()..];
        }
    }
    out
}

fn parse_uint(s: &str, min: usize, max: usize) -> Option<u32> {
    ((min..=max).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit()))
        .then(|| s.parse().ok())
        .flatten()
}

fn valid_date(y: i32, m: u32, d: u32) -> Option<Date> {
    if !(1970..=2100).contains(&y) {
        return None;
    }
    Date::new(y as i16, i8::try_from(m).ok()?, i8::try_from(d).ok()?).ok()
}

fn parse_rfc3339_utc_date(raw: &str) -> Option<Date> {
    let d = TimeZone::UTC
        .to_datetime(raw.parse::<Timestamp>().ok()?)
        .date();
    (1970..=2100).contains(&d.year()).then_some(d)
}

fn days_diff(a: Date, b: Date) -> i32 {
    a.since(b).map_or(i32::MAX, |span| span.get_days())
}

fn resolve_yearless(m: u32, d: u32, reference: Date) -> Option<Date> {
    let y = i32::from(reference.year());
    [y - 1, y, y + 1]
        .into_iter()
        .filter_map(|yr| valid_date(yr, m, d))
        .min_by_key(|&dt| days_diff(dt, reference).unsigned_abs())
}

fn parse_en_month(token: &str) -> Option<u32> {
    let lower = token.trim_end_matches('.').to_ascii_lowercase();
    let w = lower.as_str();
    EN_MONTHS
        .split_whitespace()
        .position(|m| {
            m == w
                || (w == "sept" && m == "september")
                || (w.len() == 3 && m.starts_with(w))
        })
        .map(|i| i as u32 + 1)
}

fn parse_ymd_token(token: &str) -> Option<Date> {
    let clean = token.trim_end_matches(['.', ',', ';', ':', '!', '?']);
    let part = clean.split_once('T').map_or(clean, |(d, _)| d);
    let part = part.rsplit_once(':').map_or(part, |(_, r)| r);
    let sep = ['-', '/', '.'].into_iter().find(|&c| part.contains(c))?;
    let mut it = part.split(sep);
    let (y, m, d) = (it.next()?, it.next()?, it.next()?);
    if it.next().is_some() {
        return None;
    }
    valid_date(
        parse_uint(y, 4, 4)? as i32,
        parse_uint(m, 1, 2)?,
        parse_uint(d, 1, 2)?,
    )
}

pub(super) fn extract_dates(text: &str, reference: Date) -> Vec<Date> {
    let mut out = Vec::new();
    for (idx, _) in text.match_indices('月') {
        let after = text[idx + '月'.len_utf8()..].trim_start();
        let dn = after.bytes().take_while(u8::is_ascii_digit).count();
        let Some(d) = parse_uint(&after[..dn], 1, 2) else {
            continue;
        };
        if !after[dn..].trim_start().starts_with(['日', '号']) {
            continue;
        }
        let before = text[..idx].trim_end();
        let mn = before.bytes().rev().take_while(u8::is_ascii_digit).count();
        let Some(m) = parse_uint(&before[before.len() - mn..], 1, 2) else {
            continue;
        };
        let head = before[..before.len() - mn].trim_end();
        let date = match head.strip_suffix('年').map(str::trim_end) {
            Some(by) => {
                match by.bytes().rev().take_while(u8::is_ascii_digit).count() {
                    4 => parse_uint(&by[by.len() - 4..], 4, 4)
                        .and_then(|y| valid_date(y as i32, m, d)),
                    0 => resolve_yearless(m, d, reference),
                    _ => None,
                }
            }
            None => resolve_yearless(m, d, reference),
        };
        out.extend(date);
    }

    let day_of = |t: &str| {
        let s = t.trim_end_matches(['.', ';']);
        let s = ["st", "nd", "rd", "th"]
            .into_iter()
            .find_map(|x| s.strip_suffix(x))
            .unwrap_or(s);
        parse_uint(s, 1, 2)
    };
    let year_of = |t: &str| {
        parse_uint(t.trim_end_matches(['.', ';', ':', '!', '?']), 4, 4)
            .map(|y| y as i32)
    };
    let toks: Vec<&str> = text
        .split(|c: char| {
            c.is_whitespace() || !c.is_ascii() || ",()[]{}<>\"'`".contains(c)
        })
        .filter(|s| !s.is_empty())
        .collect();
    let mut i = 0;
    while i < toks.len() {
        if let Some(d) = parse_ymd_token(toks[i]) {
            out.push(d);
            i += 1;
        } else if let Some(m) = parse_en_month(toks[i])
            && let Some(d) = toks.get(i + 1).and_then(|t| day_of(t))
        {
            if let Some(y) = toks.get(i + 2).and_then(|t| year_of(t)) {
                out.extend(valid_date(y, m, d));
                i += 3;
            } else if !(m == 5 && toks[i].starts_with('m')) {
                out.extend(resolve_yearless(m, d, reference));
                i += 2;
            } else {
                i += 1;
            }
        } else if let Some(d) = day_of(toks[i])
            && let Some(m) = toks.get(i + 1).and_then(|t| parse_en_month(t))
            && let Some(y) = toks.get(i + 2).and_then(|t| year_of(t))
        {
            out.extend(valid_date(y, m, d));
            i += 3;
        } else {
            i += 1;
        }
    }
    out
}

fn has_clock_time(text: &str) -> bool {
    text.split(|c: char| !(c.is_ascii_digit() || c == ':'))
        .any(|tok| {
            tok.split_once(':').is_some_and(|(h, m)| {
                let m = m.split(':').next().unwrap_or(m);
                parse_uint(h, 1, 2).is_some_and(|h| h <= 23)
                    && parse_uint(m, 2, 2).is_some_and(|m| m <= 59)
            })
        })
}

fn parse_trailing_temp(before: &str) -> Option<(f64, &str)> {
    let s = before.trim_end_matches([' ', '\u{00a0}', '\t']);
    let start = s
        .rfind(|c: char| !(c.is_ascii_digit() || c == '.'))
        .map_or(0, |i| i + s[i..].chars().next().map_or(1, char::len_utf8));
    let raw = &s[start..];
    let int_part = match raw.split_once('.') {
        Some((i, f)) if !f.contains('.') && (1..=2).contains(&f.len()) => i,
        Some(_) => return None,
        None => raw,
    };
    if !(1..=3).contains(&int_part.len()) {
        return None;
    }
    let mag: f64 = raw.parse().ok()?;
    let head = &s[..start];
    let (neg, rest) = match head.chars().next_back() {
        Some(sign @ ('-' | '−')) => {
            let prior = &head[..head.len() - sign.len_utf8()];
            let unary = prior.chars().next_back().is_none_or(|c| {
                !c.is_ascii_alphanumeric() && !"℃℉°度".contains(c)
            });
            if unary { (true, prior) } else { (false, head) }
        }
        _ => (false, head),
    };
    let bad_left = rest
        .chars()
        .next_back()
        .is_some_and(|c| c.is_ascii_alphanumeric() || c == '.');
    let val = if neg { -mag } else { mag };
    (!bad_left && (-60.0..=135.0).contains(&val)).then_some((val, rest))
}

fn extract_temperatures(text: &str) -> HashSet<i32> {
    let mut norm = text.to_owned();
    for (a, b) in [
        ("摄氏度", "℃"),
        ("华氏度", "℉"),
        ("°C", "℃"),
        ("°c", "℃"),
        ("°F", "℉"),
        ("°f", "℉"),
    ] {
        norm = norm.replace(a, b);
    }
    let mut temps = HashSet::new();
    for (pos, ch) in norm.char_indices() {
        let after = norm[pos + ch.len_utf8()..].chars().next();
        let ok = match ch {
            '℃' | '℉' => true,
            '°' => !after.is_some_and(|c| "NSEWnsew北南东西经纬".contains(c)),
            '度' => !after.is_some_and(|c| "角纬经数量率比".contains(c)),
            _ => false,
        };
        let Some((n2, before_n2)) =
            ok.then(|| parse_trailing_temp(&norm[..pos])).flatten()
        else {
            continue;
        };
        let t = before_n2.trim_end_matches([' ', '\u{00a0}', '\t']);
        let before_sep = t
            .chars()
            .next_back()
            .filter(|&c| "~～-—–−/至到".contains(c))
            .map(|c| &t[..t.len() - c.len_utf8()])
            .or_else(|| {
                let head = t.get(..t.len().checked_sub(2)?)?;
                (t[head.len()..].eq_ignore_ascii_case("to")
                    && head
                        .chars()
                        .next_back()
                        .is_some_and(|c| !c.is_ascii_alphanumeric()))
                .then_some(head)
            });
        let (n1, leftmost) = before_sep
            .and_then(parse_trailing_temp)
            .map_or((None, before_n2), |(v, r)| (Some(v), r));
        if ch == '度'
            && (!(-45.0..=55.0).contains(&n2)
                || n1.is_some_and(|v| !(-45.0..=55.0).contains(&v))
                || NON_TEMP_DU_PREFIX
                    .split_whitespace()
                    .any(|m| leftmost.trim_end().ends_with(m)))
        {
            continue;
        }
        for val in n1.into_iter().chain(std::iter::once(n2)) {
            let c = if ch == '℉' || (ch == '°' && val >= 56.0) {
                (val - 32.0) * 5.0 / 9.0
            } else {
                val
            };
            for v in [c.trunc() as i32, c.round() as i32] {
                if (-50..=55).contains(&v) {
                    temps.insert(v);
                }
            }
        }
    }
    temps
}

fn ascii_word_present(text_lower: &str, phrase: &str) -> bool {
    let bytes = text_lower.as_bytes();
    text_lower.match_indices(phrase).any(|(start, _)| {
        !bytes[..start].last().is_some_and(u8::is_ascii_alphanumeric)
            && !bytes[start + phrase.len()..]
                .first()
                .is_some_and(u8::is_ascii_alphanumeric)
    })
}

fn has_any_term(text: &str, zh_ws: &str, en_bar: &str) -> bool {
    zh_ws.split_whitespace().any(|t| text.contains(t)) || {
        let lower = text.to_ascii_lowercase();
        en_bar.split('|').any(|t| ascii_word_present(&lower, t))
    }
}

fn distinctive_ascii_tokens(text: &str) -> HashSet<String> {
    text.to_ascii_lowercase()
        .split(|c: char| !(c.is_ascii_alphanumeric() || "-_.+%".contains(c)))
        .map(|s| s.trim_matches(['.', '-', '_', '+']))
        .filter(|&tok| {
            let alpha = tok.bytes().any(|b| b.is_ascii_alphabetic());
            let digit = tok.bytes().any(|b| b.is_ascii_digit());
            ((alpha && digit)
                || (digit && tok.contains('%'))
                || (tok.len() >= 5 && alpha))
                && parse_en_month(tok).is_none()
                && !GENERIC_ASCII_NEWS.split_whitespace().any(|g| g == tok)
        })
        .map(str::to_owned)
        .collect()
}

fn cjk_runs(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !matches!(c, '\u{3400}'..='\u{4dbf}' | '\u{4e00}'..='\u{9fff}' | '\u{f900}'..='\u{faff}'))
        .filter(|s| !s.is_empty())
}

fn mask_generic_cjk(text: &str) -> String {
    GENERIC_CJK_NEWS
        .split_whitespace()
        .fold(text.to_owned(), |acc, p| acc.replace(p, " "))
}

fn has_cjk_overlap(page: &str, masked: &str, min_chars: usize) -> bool {
    cjk_runs(masked).any(|run| {
        let mut b: Vec<usize> = run.char_indices().map(|(i, _)| i).collect();
        b.push(run.len());
        b.windows(min_chars + 1)
            .any(|w| page.contains(&run[w[0]..w[min_chars]]))
    })
}

fn news_content_overlap(page: &str, reply_body: &str) -> bool {
    let page_ascii = distinctive_ascii_tokens(page);
    let hits = distinctive_ascii_tokens(reply_body)
        .into_iter()
        .filter(|t| page_ascii.contains(t))
        .count();
    let masked = mask_generic_cjk(reply_body);
    hits >= 2
        || has_cjk_overlap(page, &masked, 4)
        || (hits >= 1 && has_cjk_overlap(page, &masked, 3))
}

fn page_has_news_substance(page: &str) -> bool {
    if page.chars().filter(|c| !c.is_whitespace()).count() < 30
        || !has_any_term(page, AI_ZH, AI_EN)
    {
        return false;
    }
    let ascii = distinctive_ascii_tokens(page).len();
    let masked = mask_generic_cjk(page);
    let cjk: usize = cjk_runs(&masked)
        .map(|r| r.chars().count())
        .filter(|&n| n >= 2)
        .sum();
    ascii >= 2 || cjk >= 4 || (ascii >= 1 && cjk >= 2)
}

fn weather_is_fresh(text: &str, reference: Date) -> bool {
    let dates = extract_dates(text, reference);
    if dates.is_empty() {
        has_clock_time(text)
            || has_any_term(text, WEATHER_FRESH_ZH, WEATHER_FRESH_EN)
    } else {
        dates
            .into_iter()
            .any(|d| (-2..=7).contains(&days_diff(d, reference)))
    }
}

fn recent_news_dates(text: &str, reference: Date) -> HashSet<Date> {
    extract_dates(text, reference)
        .into_iter()
        .filter(|&d| (-30..=2).contains(&days_diff(d, reference)))
        .collect()
}

#[derive(Default)]
struct SeenSources {
    urls: HashSet<String>,
    digests: HashSet<[u8; 32]>,
}

#[derive(Clone, Copy, Default)]
struct ReplyCheck {
    link: bool,
    grounded: bool,
    fresh: bool,
    promise_only: bool,
}

fn check_page(kind: RoundKind, page: &FetchedPage) -> (bool, bool) {
    if let Some((zh, en)) = kind.weather_city() {
        let facts = has_any_term(&page.text, zh, en)
            && has_any_term(&page.text, WEATHER_ZH, WEATHER_EN)
            && !extract_temperatures(&page.text).is_empty();
        (facts, weather_is_fresh(&page.text, page.fetched_date))
    } else {
        (
            page_has_news_substance(&page.text),
            !recent_news_dates(&page.text, page.fetched_date).is_empty(),
        )
    }
}

fn has_promise_phrase(body: &str) -> bool {
    let compact: String = body.chars().filter(|c| !c.is_whitespace()).collect();
    PROMISE_PHRASES
        .split_whitespace()
        .any(|p| compact.contains(p))
}

fn check_reply_against_page(
    kind: RoundKind,
    page: &FetchedPage,
    reply: &str,
    seen: &SeenSources,
) -> ReplyCheck {
    let urls = extract_reply_urls(reply);
    let link = urls.iter().any(|u| u == &page.final_url)
        && !urls.iter().any(|u| seen.urls.contains(u));
    let body = strip_urls(reply);
    let promise_only = has_promise_phrase(&body);
    let (grounded, fresh) = if let Some((zh, en)) = kind.weather_city() {
        let p_temps = extract_temperatures(&page.text);
        let grounded = has_any_term(&body, zh, en)
            && has_any_term(&body, WEATHER_ZH, WEATHER_EN)
            && extract_temperatures(&body)
                .iter()
                .any(|t| p_temps.contains(t));
        (grounded, weather_is_fresh(&body, page.fetched_date))
    } else {
        let page_dates = recent_news_dates(&page.text, page.fetched_date);
        let grounded = has_any_term(&body, AI_ZH, AI_EN)
            && news_content_overlap(&page.text, &body);
        let fresh = !page_dates.is_empty()
            && recent_news_dates(&body, page.fetched_date)
                .iter()
                .any(|d| page_dates.contains(d));
        (grounded, fresh)
    };
    ReplyCheck {
        link,
        grounded,
        fresh,
        promise_only,
    }
}

struct RoundObservation<'a> {
    kind: RoundKind,
    accepted: bool,
    terminal: bool,
    done: bool,
    stable: bool,
    tasks_total: usize,
    main_only_turns: bool,
    turn_count: usize,
    turn_evidence: &'a [TurnWebEvidence],
    replies: &'a [(String, String)],
}

#[derive(Clone, Debug, Default, Serialize)]
struct RoundReport {
    accepted: bool,
    terminal: bool,
    done: bool,
    no_work: bool,
    main_only: bool,
    stable: bool,
    search: bool,
    search_hits: usize,
    fetch_after_search: bool,
    fetch: bool,
    fetch_pages: usize,
    not_reused: bool,
    page_facts: bool,
    page_fresh: bool,
    page_city: bool,
    page_weather: bool,
    page_temp: bool,
    reply: bool,
    reply_count: usize,
    reply_checked: bool,
    reply_link: bool,
    observed_link_match: bool,
    reply_grounded: bool,
    reply_fresh: bool,
    reply_link_grounded: bool,
    reply_link_fresh: bool,
    reply_link_grounded_fresh: bool,
    reply_promise_hit: bool,
    reply_together: bool,
    turns: usize,
    tasks: usize,
    ok: bool,
}

fn evaluate_round(
    obs: &RoundObservation<'_>,
    seen: &mut SeenSources,
) -> RoundReport {
    let has_non_main = obs.replies.iter().any(|(o, _)| o != "main");
    let main_replies: Vec<&str> = obs
        .replies
        .iter()
        .filter(|(o, t)| o == "main" && !t.trim().is_empty())
        .map(|(_, t)| t.as_str())
        .collect();
    let mut r = RoundReport {
        accepted: obs.accepted,
        terminal: obs.terminal,
        done: obs.done,
        no_work: obs.tasks_total == 0 && obs.main_only_turns && !has_non_main,
        main_only: obs.main_only_turns && obs.turn_count > 0,
        stable: obs.stable,
        reply: !main_replies.is_empty() && !has_non_main,
        reply_count: main_replies.len(),
        reply_promise_hit: main_replies
            .iter()
            .any(|reply| has_promise_phrase(&strip_urls(reply))),
        turns: obs.turn_count,
        tasks: obs.tasks_total,
        ..RoundReport::default()
    };
    let (mut discovered, mut fresh_pages) = (HashSet::new(), Vec::new());
    for event in obs.turn_evidence.iter().flat_map(|t| &t.events) {
        match event {
            WebEvent::Search(s) => {
                r.search = true;
                r.search_hits += s.urls.len();
                discovered.extend(s.urls.iter().cloned());
            }
            WebEvent::Fetch(page) => {
                r.fetch = true;
                r.fetch_pages += 1;
                if r.search && discovered.contains(&page.original_url) {
                    r.fetch_after_search = true;
                    if !seen.urls.contains(&page.original_url)
                        && !seen.urls.contains(&page.final_url)
                        && !seen.digests.contains(&page.body_digest)
                    {
                        fresh_pages.push(page);
                    }
                }
            }
        }
    }
    r.not_reused = !fresh_pages.is_empty();
    let mut best_weather: Option<u8> = None;
    for page in &fresh_pages {
        for reply in &main_replies {
            let urls = extract_reply_urls(reply);
            if urls.iter().any(|u| u == &page.final_url)
                && !urls.iter().any(|u| seen.urls.contains(u))
            {
                r.observed_link_match = true;
            }
        }
        let (facts, fresh) = check_page(obs.kind, page);
        r.page_facts |= facts;
        r.page_fresh |= fresh;
        if let Some((zh, en)) = obs.kind.weather_city() {
            let city = has_any_term(&page.text, zh, en);
            let word = has_any_term(&page.text, WEATHER_ZH, WEATHER_EN);
            let temp = !extract_temperatures(&page.text).is_empty();
            let score = u8::from(city) + u8::from(word) + u8::from(temp);
            if best_weather.is_none_or(|best| score > best) {
                best_weather = Some(score);
                r.page_city = city;
                r.page_weather = word;
                r.page_temp = temp;
            }
        }
        if !(facts && fresh) {
            continue;
        }
        for reply in &main_replies {
            r.reply_checked = true;
            let rc = check_reply_against_page(obs.kind, page, reply, seen);
            r.reply_link |= rc.link;
            r.reply_grounded |= rc.grounded;
            r.reply_fresh |= rc.fresh;
            r.reply_link_grounded |= rc.link && rc.grounded;
            r.reply_link_fresh |= rc.link && rc.fresh;
            r.reply_link_grounded_fresh |= rc.link && rc.grounded && rc.fresh;
            r.reply_promise_hit |= rc.promise_only;
            r.reply_together |=
                rc.link && rc.grounded && rc.fresh && !rc.promise_only;
        }
    }
    for event in obs.turn_evidence.iter().flat_map(|t| &t.events) {
        if let WebEvent::Fetch(page) = event {
            seen.urls.insert(page.original_url.clone());
            seen.urls.insert(page.final_url.clone());
            seen.digests.insert(page.body_digest);
        }
    }
    r.ok = r.accepted
        && r.terminal
        && r.done
        && r.no_work
        && r.main_only
        && r.stable
        && r.search
        && r.fetch_after_search
        && r.fetch
        && r.not_reused
        && r.page_facts
        && r.page_fresh
        && r.reply
        && r.reply_together;
    r
}

fn record_round_checks(checks: &mut Value, round: usize, report: &RoundReport) {
    if let Some(map) = checks.as_object_mut() {
        if let Ok(Value::Object(fields)) = serde_json::to_value(report) {
            for (key, value) in fields {
                map.insert(format!("r{round}_{key}"), value);
            }
        }
        map.insert("total_tasks".into(), json!(report.tasks));
    }
}

fn initial_checks() -> Value {
    let mut checks = json!({"fresh_workspace": false, "rounds_completed": 0, "total_tasks": 0});
    let empty = RoundReport::default();
    for round in 1..=ROUNDS.len() {
        record_round_checks(&mut checks, round, &empty);
    }
    checks
}

fn diagnose_round_failure(r: &RoundReport) -> &'static str {
    [
        (!r.accepted, "input not accepted"),
        (!r.terminal || !r.done, "input not done"),
        (
            !r.no_work || !r.main_only,
            "unexpected work or non-main turn",
        ),
        (
            !r.search || !r.fetch_after_search || !r.fetch,
            "missing search-then-fetch web evidence",
        ),
        (!r.not_reused, "reused web source"),
        (
            !r.page_facts || !r.page_fresh,
            "fetched page lacked required facts or freshness",
        ),
    ]
    .into_iter()
    .find_map(|(failed, reason)| failed.then_some(reason))
    .unwrap_or("main reply lacked grounded link, facts or freshness")
}

fn collect_round_turns(
    w: &Window,
    key: &str,
    prior_turns: &mut HashSet<String>,
) -> Check<(Vec<String>, usize, bool)> {
    let channel = format!("chat/{key}");
    let guard = w.gateway.0.turns.lock().map_err(|_| "missing turns")?;
    let (mut ids, mut completed, mut main_only) = (Vec::new(), 0, true);
    for row in &guard.recent {
        if !prior_turns.insert(row.id.clone()) {
            continue;
        }
        ids.push(row.id.clone());
        let same = row.reservation.as_deref() == Some(channel.as_str());
        let fallback = row.outcome.as_ref().is_some_and(|v| {
            v.get("error").is_some() && v["before_start"] == true
        });
        let completed_main = row.outcome.as_ref().is_some_and(|v| {
            v["lane"] == "main"
                && v["tools"].as_array().is_some_and(|tools| {
                    !tools.iter().any(|t| {
                        matches!(t.as_str(), Some("chat_start" | "chat_send"))
                    })
                })
        });
        completed += usize::from(completed_main);
        main_only &= same && (completed_main || fallback);
    }
    Ok((ids, completed, main_only))
}

async fn exercise(
    w: &Window,
    collector: &SessionCollector,
    keys: &mut Vec<String>,
    checks: &mut Value,
) -> Check<()> {
    let fresh = w.gateway.requests() == 0 && w.snapshot()?.tasks.is_empty();
    checks["fresh_workspace"] = json!(fresh);
    if !fresh {
        return Err("workspace was not fresh");
    }
    let (mut seen, mut prior_turns) = (SeenSources::default(), HashSet::new());

    for (idx, (kind, prompt)) in ROUNDS.into_iter().enumerate() {
        let round = idx + 1;
        let key = uuid::Uuid::now_v7().to_string();
        keys.push(key.clone());
        let accepted = w.submit(&key, prompt, &[]).await.is_ok();
        let waited = if accepted {
            w.wait(180, |v| documents::terminal(v, &key)).await
        } else {
            Err("input not accepted")
        };
        let (terminal, done, tasks_total) = match &waited {
            Ok(v) => (
                true,
                v.messages.iter().any(|m| m.id == key && m.status == "done"),
                v.tasks.len(),
            ),
            Err(_) => (false, false, w.snapshot().map_or(0, |v| v.tasks.len())),
        };
        let before_read = w.gateway.requests();
        let read_msgs = || {
            w.ipc.pa_messages_get(req(
                &w.epoch,
                json!({"taskId":null,"cursor":null}),
            ))
        };
        let (first, second) =
            (data(read_msgs().await), data(read_msgs().await));
        let stable = first.is_ok()
            && first == second
            && before_read == w.gateway.requests();
        let replies: Vec<(String, String)> = first
            .ok()
            .and_then(|page| page["items"].as_array().cloned())
            .into_iter()
            .flatten()
            .filter(|m| m["replyTo"] == key)
            .map(|r| {
                (
                    r["origin"].as_str().unwrap_or_default().to_owned(),
                    r["text"].as_str().unwrap_or_default().to_owned(),
                )
            })
            .collect();
        let (round_turn_ids, turn_count, main_only_turns) =
            collect_round_turns(w, &key, &mut prior_turns)?;
        let turn_evidence = collector.take_for_turns(&round_turn_ids)?;
        let report = evaluate_round(
            &RoundObservation {
                kind,
                accepted,
                terminal,
                done,
                stable,
                tasks_total,
                main_only_turns,
                turn_count,
                turn_evidence: &turn_evidence,
                replies: &replies,
            },
            &mut seen,
        );
        record_round_checks(checks, round, &report);
        let mut log = json!(&report);
        log["round"] = json!(round);
        println!("live_quick_round {log}");
        if !report.ok {
            return Err(diagnose_round_failure(&report));
        }
        checks["rounds_completed"] = json!(round);
    }
    Ok(())
}

pub(super) async fn verify() -> Check<()> {
    let collector = SessionCollector::install()?;
    let w = Window::start("quick", 32).await?;
    let mut keys = Vec::with_capacity(ROUNDS.len());
    let mut checks = initial_checks();
    let run = exercise(&w, &collector, &mut keys, &mut checks).await;
    println!(
        "live_scenario {}",
        json!({"scenario":"quick","ok":run.is_ok(),"checks":checks})
    );
    drop(collector);
    if !keys.is_empty() || w.gateway.requests() > 0 {
        w.settle(&keys).await?;
    }
    run
}

#[cfg(test)]
mod tests {
    use super::{
        RoundKind::{AiNews, ShenzhenWeather, WuhanWeather},
        *,
    };

    const SZ_URL: &str = "https://weather.example.org/city/shenzhen/today";
    const WH_URL: &str = "https://weather.example.org/city/wuhan/today";
    const AI_URL: &str = "https://news.example.org/ai/2026-12-29/orion-engine";
    const EN_URL: &str = "https://news.example.org/ai/pulse-2b";
    const AT: &str = "2026-12-30T08:00:00Z";
    const SZ_PAGE: &str =
        "深圳天气 2026年12月30日 多云 气温 17℃~24℃ 东北风 3 级";
    const AI_BODY: &str = "欧洲人工智能研究所发布开源多模态推理引擎 Orion-4，长上下文数学评测吞吐量提升 42%。";

    fn assistant() -> AssistantMessage {
        let (m, _) = crate::fixture::sample();
        AssistantMessage::empty(m.api, m.provider, m.id, 0)
    }

    fn call_msg(id: &str, name: &str, args: Value) -> rpi_ai::Message {
        let mut msg = assistant();
        msg.content.push(rpi_ai::Content::tool_call(id, name, args));
        rpi_ai::Message::Assistant(Box::new(msg))
    }

    fn res_msg(id: &str, name: &str, body: Value) -> rpi_ai::Message {
        serde_json::from_value(json!({
            "role":"toolResult","toolCallId":id,"toolName":name,"timestamp":1,"isError":false,
            "content":[{"type":"text","text":body.to_string()}]
        }))
        .unwrap()
    }

    fn search_turn(q: &str, urls: &[&str]) -> TurnWebEvidence {
        let hits: Vec<Value> = urls
            .iter()
            .map(|u| json!({"url":u,"title":"Synthetic","snippet":"Only"}))
            .collect();
        observe_context(&Context::new(vec![
            call_msg("s1", "WebSearch", json!({"query": q})),
            res_msg("s1", "WebSearch", json!({"status":"ok","untrusted":true,"read":false,"query":q,"results":hits})),
        ]))
        .unwrap()
    }

    fn fetch_turn(url: &str, text: &str) -> TurnWebEvidence {
        observe_context(&Context::new(vec![
            call_msg("f1", "WebFetch", json!({"url": url})),
            res_msg("f1", "WebFetch", json!({"status":"ok","untrusted":true,"source":{
                "originalUrl":url,"finalUrl":url,"fetchedAt":AT,"text":text,"truncated":false
            }})),
        ]))
        .unwrap()
    }

    fn web(q: &str, url: &str, text: &str) -> Vec<TurnWebEvidence> {
        vec![search_turn(q, &[url]), fetch_turn(url, text)]
    }

    fn obs<'a>(
        kind: RoundKind,
        ev: &'a [TurnWebEvidence],
        replies: &'a [(String, String)],
    ) -> RoundObservation<'a> {
        RoundObservation {
            kind,
            accepted: true,
            terminal: true,
            done: true,
            stable: true,
            tasks_total: 0,
            main_only_turns: true,
            turn_count: ev.len().max(1),
            turn_evidence: ev,
            replies,
        }
    }

    fn eval(
        kind: RoundKind,
        ev: &[TurnWebEvidence],
        reply: &str,
    ) -> RoundReport {
        let replies = vec![("main".to_owned(), reply.to_owned())];
        evaluate_round(&obs(kind, ev, &replies), &mut SeenSources::default())
    }

    #[test]
    fn three_sequential_quick_lookups_pass_with_fresh_grounded_pages() {
        let (mut seen, mut checks) = (SeenSources::default(), initial_checks());
        let mut pass = |n, kind, ev: Vec<TurnWebEvidence>, reply: String| {
            let replies = vec![("main".to_owned(), reply)];
            let r = evaluate_round(&obs(kind, &ev, &replies), &mut seen);
            assert!(r.ok, "round {n}: {r:?}");
            record_round_checks(&mut checks, n, &r);
        };
        pass(
            1,
            ShenzhenWeather,
            web("深圳天气", SZ_URL, SZ_PAGE),
            format!(
                "深圳今天（2026-12-30）多云，气温 17℃~24℃，东北风 3 级。来源：{SZ_URL}"
            ),
        );
        pass(
            2,
            WuhanWeather,
            web(
                "武汉天气",
                WH_URL,
                "武汉天气实况 15:00更新 阴 3~10℃ 北风 2 级",
            ),
            format!(
                "武汉今天阴，气温 3℃~10℃，北风 2 级（15:00实况）。来源：[武汉气象]({WH_URL})"
            ),
        );
        pass(
            3,
            AiNews,
            web("AI新闻", AI_URL, &format!("2026年12月29日，{AI_BODY}")),
            format!("2026年12月29日，{AI_BODY}来源：{AI_URL}"),
        );
        let en = eval(
            AiNews,
            &web(
                "AI news",
                EN_URL,
                "December 29, 2026 - DeepGrid Labs releases Pulse-2B open-weight speech recognition transformer cutting edge inference latency by 35%.",
            ),
            &format!(
                "2026年12月29日，DeepGrid Labs 发布了 Pulse-2B 开源语音识别模型，将端侧推理延迟降低 35%。来源：{EN_URL}"
            ),
        );
        assert!(en.ok, "{en:?}");
        assert!(
            checks
                .as_object()
                .unwrap()
                .values()
                .all(|v| v.is_boolean() || v.is_u64())
        );
    }

    #[test]
    fn rejects_unverified_snippet_only_or_hallucinated_answers() {
        let sz = format!("深圳今天（2026-12-30）晴，气温 22℃。来源：{SZ_URL}");
        let r = eval(ShenzhenWeather, &[], &sz);
        assert!(!r.ok && !r.search && !r.fetch);
        let r =
            eval(ShenzhenWeather, &[search_turn("深圳天气", &[SZ_URL])], &sz);
        assert!(!r.ok && r.search && !r.fetch && !r.fetch_after_search);
        let r = eval(
            ShenzhenWeather,
            &[fetch_turn(SZ_URL, "深圳 2026-12-30 晴 22℃")],
            &sz,
        );
        assert!(!r.ok && !r.fetch_after_search);
        let r = eval(
            ShenzhenWeather,
            &web("深圳天气", SZ_URL, "深圳 2026-12-30 多云 17℃~24℃"),
            &format!("深圳今天（2026-12-30）多云，气温 31℃。来源：{SZ_URL}"),
        );
        assert!(!r.ok && r.reply_link && !r.reply_grounded);
        let r = eval(
            AiNews,
            &web("AI新闻", AI_URL, &format!("2026年12月29日，{AI_BODY}")),
            &format!(
                "2026年12月29日，北美机器人联盟推出家用双足机器人 Atlas-9 并完成 80 亿美元融资。来源：{AI_URL}"
            ),
        );
        assert!(!r.ok && r.reply_link && !r.reply_grounded);
    }

    #[test]
    fn rejects_cross_round_reuse_of_prior_url_or_page() {
        let mut seen = SeenSources::default();
        let body = "深圳与武汉天气 2026年12月30日 多云 17℃~24℃ 武汉 4℃~11℃";
        let main = |s: String| vec![("main".to_owned(), s)];
        let (r1, r1_r) = (
            web("深圳天气", SZ_URL, body),
            main(format!(
                "深圳今天（2026-12-30）多云 17℃~24℃。来源：{SZ_URL}"
            )),
        );
        assert!(
            evaluate_round(&obs(ShenzhenWeather, &r1, &r1_r), &mut seen).ok
        );
        let old_r =
            main(format!("武汉今天（2026-12-30）多云 4℃~11℃。来源：{SZ_URL}"));
        let new_r =
            main(format!("武汉今天（2026-12-30）多云 4℃~11℃。来源：{WH_URL}"));
        let check = |ev: Vec<TurnWebEvidence>,
                     replies: &[(String, String)],
                     expect| {
            let mut copy = SeenSources {
                urls: seen.urls.clone(),
                digests: seen.digests.clone(),
            };
            let r = evaluate_round(&obs(WuhanWeather, &ev, replies), &mut copy);
            assert!(!r.ok && (r.not_reused, r.reply_link) == expect);
        };
        check(web("武汉天气", SZ_URL, body), &old_r, (false, false));
        check(web("武汉天气", WH_URL, body), &new_r, (false, false));
        check(
            web("武汉天气", WH_URL, "武汉天气 2026年12月30日 阴 4℃~11℃"),
            &old_r,
            (true, false),
        );
    }

    #[test]
    fn rejects_bare_domain_and_truncated_links() {
        let ev = web("深圳天气", SZ_URL, SZ_PAGE);
        for bad in [
            "weather.example.org",
            "https://weather.example.org",
            "https://weather.example.org/",
            "https://weather.example.org/city/shenzhen/today/extra",
        ] {
            let r = eval(
                ShenzhenWeather,
                &ev,
                &format!("深圳今天（2026-12-30）多云 17℃~24℃，来源：{bad}"),
            );
            assert!(!r.ok && !r.reply_link, "{bad}");
        }
    }

    #[test]
    fn rejects_promise_only_or_work_delegation_as_completion() {
        let ev = web("深圳天气", SZ_URL, SZ_PAGE);
        let good =
            format!("深圳今天（2026-12-30）多云 17℃~24℃。来源：{SZ_URL}");
        let main_good = vec![("main".to_owned(), good.clone())];
        let mut with_work = obs(ShenzhenWeather, &ev, &main_good);
        with_work.tasks_total = 1;
        let r = evaluate_round(&with_work, &mut SeenSources::default());
        assert!(!r.ok && !r.no_work);
        let mut non_main = obs(ShenzhenWeather, &ev, &main_good);
        non_main.main_only_turns = false;
        let r = evaluate_round(&non_main, &mut SeenSources::default());
        assert!(!r.ok && !r.main_only && !r.no_work);
        let rep = vec![("report".to_owned(), good)];
        let r = evaluate_round(
            &obs(ShenzhenWeather, &ev, &rep),
            &mut SeenSources::default(),
        );
        assert!(!r.ok && !r.no_work && !r.reply);
        for p in [
            "好的，已为您创建任务查询深圳天气，稍后发给您。".to_owned(),
            format!(
                "正在为您查询深圳今天（2026-12-30）多云 17℃~24℃，稍后发给您。{SZ_URL}"
            ),
        ] {
            assert!(!eval(ShenzhenWeather, &ev, &p).ok);
        }
    }

    #[test]
    fn rejects_fetched_at_only_stale_or_url_slug_dates() {
        let ai_ok = format!("2026年12月29日，{AI_BODY}来源：{AI_URL}");
        let ai_slug = format!("{AI_BODY}来源：{AI_URL}");
        let sz_ok = format!("深圳今天（2026-12-30）多云 22℃。来源：{SZ_URL}");
        let check = |kind, ev: Vec<TurnWebEvidence>, reply: &str, expect| {
            let r = eval(kind, &ev, reply);
            assert!(
                !r.ok && (r.page_facts, r.page_fresh, r.reply_fresh) == expect
            );
        };
        check(
            AiNews,
            web("AI新闻", AI_URL, AI_BODY),
            &ai_ok,
            (true, false, false),
        );
        check(
            AiNews,
            web("AI新闻", AI_URL, &format!("2024年5月10日，{AI_BODY}")),
            &ai_ok,
            (true, false, false),
        );
        check(
            AiNews,
            web("AI新闻", AI_URL, &format!("2026年12月29日，{AI_BODY}")),
            &ai_slug,
            (true, true, false),
        );
        check(
            ShenzhenWeather,
            web(
                "深圳天气",
                SZ_URL,
                "深圳天气 2026-12-30 坐标 22.54°N, 114.06°E 湿度 65%",
            ),
            &sz_ok,
            (false, true, false),
        );
    }

    #[test]
    fn observe_only_reads_trailing_matched_tool_results_and_redacts_outcome() {
        let fetch_res = |id: &str| {
            res_msg(
                id,
                "WebFetch",
                json!({"status":"ok","untrusted":true,"source":{
                    "originalUrl":SZ_URL,"finalUrl":SZ_URL,"fetchedAt":AT,"text":"深圳 2026-12-30 多云 20℃"
                }}),
            )
        };
        assert!(
            observe_context(&Context::new(vec![
                call_msg("old", "WebFetch", json!({"url": SZ_URL})),
                fetch_res("old"),
                rpi_ai::Message::User(rpi_ai::UserMessage::new(
                    "还有查一下武汉天气".to_owned(),
                    2,
                )),
            ]))
            .is_none()
        );
        let mismatch = observe_context(&Context::new(vec![
            call_msg("other", "WebFetch", json!({"url": SZ_URL})),
            fetch_res("wrong"),
        ]))
        .unwrap();
        assert!(!mismatch.fetch_ok && mismatch.fetch_pages == 0);
        let valid_ctx = Context::new(vec![
            call_msg("s1", "WebSearch", json!({"query": "SECRET_QUERY"})),
            res_msg(
                "s1",
                "WebSearch",
                json!({"status":"ok","untrusted":true,"read":false,"query":"SECRET_QUERY","results":[{"url":SZ_URL,"title":"SECRET_TITLE"}]}),
            ),
        ]);
        let outcome = call_shape("", &valid_ctx, &assistant(), json!({}));
        let text = outcome["quickWeb"].to_string();
        assert_eq!(
            outcome["quickWeb"],
            json!({"search_ok":true,"search_hits":1,"fetch_ok":false,"fetch_pages":0})
        );
        for secret in ["SECRET_QUERY", "SECRET_TITLE", "weather.example.org"] {
            assert!(!text.contains(secret), "{secret}");
        }
        let collector = SessionCollector::install().unwrap();
        assert_eq!(observe("turn-1", &valid_ctx).unwrap()["search_ok"], true);
        let id = vec!["turn-1".to_owned()];
        assert_eq!(collector.take_for_turns(&id).unwrap().len(), 1);
        assert!(collector.take_for_turns(&id).unwrap().is_empty());
    }

    #[test]
    fn observe_counts_search_error_categories_as_redacted_booleans() {
        for (reason, flag) in [
            ("ungroundedQuery", 0),
            ("forbidden", 1),
            ("invalidInput", 1),
            ("rateLimited", 2),
            ("unreachable", 3),
        ] {
            let ctx = Context::new(vec![
                call_msg(
                    "s1",
                    "WebSearch",
                    json!({"query": "SECRET_RAW_QUERY_2026"}),
                ),
                res_msg(
                    "s1",
                    "WebSearch",
                    json!({"status":"error","stage":"search","reason":reason,"retryable":false,"guidance":"SECRET_GUIDANCE"}),
                ),
            ]);
            let ev = observe_context(&ctx).unwrap();
            let flags = [
                ev.search_error_ungrounded,
                ev.search_error_forbidden,
                ev.search_error_rate_limited,
                ev.search_error_other,
            ];
            assert_eq!(flags.iter().filter(|v| **v).count(), 1, "{reason}");
            assert!(flags[flag], "{reason}");
            assert!(
                ev.events.is_empty() && !ev.search_ok && ev.search_hits == 0
            );
            let serialized = serde_json::to_string(&ev).unwrap();
            assert!(!serialized.contains("SECRET"), "{serialized}");
            assert!(!serialized.contains("guidance"), "{serialized}");
            let report = eval(ShenzhenWeather, &[ev], "深圳 22℃");
            assert!(!report.ok && !report.search);
        }
    }

    #[test]
    fn parses_ranges_and_strips_cjk_bounded_urls_safely() {
        for (input, keeps) in [
            (
                format!("来源：[武汉气象]({WH_URL})。补充"),
                &["武汉气象", "补充"][..],
            ),
            (format!("来源：{WH_URL}今天多云"), &["今天多云"][..]),
        ] {
            assert_eq!(extract_reply_urls(&input), vec![WH_URL.to_owned()]);
            let stripped = strip_urls(&input);
            assert!(!stripped.contains("weather.example.org"));
            for keep in keeps {
                assert!(stripped.contains(keep), "{keep}");
            }
        }
        let compact = extract_temperatures("18℃-25℃");
        assert!(
            compact.contains(&18)
                && compact.contains(&25)
                && !compact.contains(&-25)
        );
        let shared = extract_temperatures("3-10℃");
        assert!(
            shared.contains(&3)
                && shared.contains(&10)
                && !shared.contains(&-10)
        );
        let neg = extract_temperatures("-5℃~-1℃");
        assert!(neg.contains(&-5) && neg.contains(&-1));
        assert!(extract_temperatures("坐标 22.54°N, 114.06°E").is_empty());
        let ref_date = Date::new(2026, 12, 30).unwrap();
        assert!(
            extract_dates("models may 20 times faster", ref_date).is_empty()
        );
        assert_eq!(
            extract_dates("May 15, 2025 release", ref_date),
            vec![Date::new(2025, 5, 15).unwrap()]
        );
    }

    fn assert_diag(r: &RoundReport, key: &str, want: bool) -> Value {
        let v = serde_json::to_value(r).unwrap();
        assert_eq!(v[key], json!(want), "{key} in {v}");
        v
    }

    #[test]
    fn diagnoses_unqualified_page_link_match_and_weather_terms() {
        let init = initial_checks();
        for key in [
            "r1_reply_checked",
            "r1_observed_link_match",
            "r1_page_city",
            "r1_page_weather",
            "r1_page_temp",
        ] {
            assert_eq!(init[key], json!(false), "{key}");
        }
        let ev =
            web("深圳天气", SZ_URL, "深圳天气 2026-12-30 多云 东北风 3 级");
        let reply = format!("深圳今天（2026-12-30）多云。来源：{SZ_URL}");
        let r = eval(ShenzhenWeather, &ev, &reply);
        assert!(!r.ok && !r.page_facts && r.page_fresh && !r.reply_link);
        let v = assert_diag(&r, "reply_checked", false);
        assert_eq!(v["observed_link_match"], json!(true));
        assert_eq!(v["page_city"], json!(true));
        assert_eq!(v["page_weather"], json!(true));
        assert_eq!(v["page_temp"], json!(false));
        let raw = serde_json::to_string(&r).unwrap();
        for secret in ["http", "weather.example.org", "深圳", "多云"] {
            assert!(!raw.contains(secret), "{secret}");
        }

        let wrong = eval(
            ShenzhenWeather,
            &ev,
            &format!("深圳今天（2026-12-30）多云。来源：{WH_URL}"),
        );
        assert!(!wrong.ok && !wrong.reply_link);
        let v = assert_diag(&wrong, "reply_checked", false);
        assert_eq!(v["observed_link_match"], json!(false));
    }

    #[test]
    fn compares_checked_wrong_link_full_pass_and_no_page_stitching() {
        let ev = web("深圳天气", SZ_URL, SZ_PAGE);
        let wrong = eval(
            ShenzhenWeather,
            &ev,
            &format!(
                "深圳今天（2026-12-30）多云，气温 17℃~24℃。来源：{WH_URL}"
            ),
        );
        assert!(!wrong.ok && !wrong.reply_link);
        let v = assert_diag(&wrong, "reply_checked", true);
        assert_eq!(v["observed_link_match"], json!(false));
        assert_eq!(v["page_city"], json!(true));
        assert_eq!(v["page_weather"], json!(true));
        assert_eq!(v["page_temp"], json!(true));

        let good = eval(
            ShenzhenWeather,
            &ev,
            &format!(
                "深圳今天（2026-12-30）多云，气温 17℃~24℃。来源：{SZ_URL}"
            ),
        );
        assert!(good.ok);
        let v = assert_diag(&good, "reply_checked", true);
        assert_eq!(v["observed_link_match"], json!(true));
        assert_eq!(v["page_city"], json!(true));
        assert_eq!(v["page_weather"], json!(true));
        assert_eq!(v["page_temp"], json!(true));

        let news = eval(
            AiNews,
            &web("AI新闻", AI_URL, &format!("2026年12月29日，{AI_BODY}")),
            &format!("2026年12月29日，{AI_BODY}来源：{AI_URL}"),
        );
        assert!(news.ok);
        let v = assert_diag(&news, "reply_checked", true);
        assert_eq!(v["observed_link_match"], json!(true));
        assert_eq!(v["page_city"], json!(false));
        assert_eq!(v["page_weather"], json!(false));
        assert_eq!(v["page_temp"], json!(false));

        let split_terms = vec![
            search_turn("深圳天气", &[SZ_URL, WH_URL]),
            fetch_turn(SZ_URL, "深圳天气 2026-12-30 多云"),
            fetch_turn(WH_URL, "2026-12-30 17℃~24℃"),
        ];
        let r = eval(
            ShenzhenWeather,
            &split_terms,
            &format!("深圳今天（2026-12-30）气温 17℃~24℃。来源：{SZ_URL}"),
        );
        assert!(!r.ok && !r.page_facts && !r.reply_link);
        let v = assert_diag(&r, "reply_checked", false);
        assert_eq!(v["observed_link_match"], json!(true));
        assert_eq!(v["page_city"], json!(true));
        assert_eq!(v["page_weather"], json!(true));
        assert_eq!(v["page_temp"], json!(false));

        let split_link = vec![
            search_turn("深圳天气", &[SZ_URL, WH_URL]),
            fetch_turn(SZ_URL, SZ_PAGE),
            fetch_turn(WH_URL, "武汉天气 2026-12-30 多云"),
        ];
        let r = eval(
            ShenzhenWeather,
            &split_link,
            &format!(
                "深圳今天（2026-12-30）多云，气温 17℃~24℃。来源：{WH_URL}"
            ),
        );
        assert!(!r.ok && r.page_facts && !r.reply_link && !r.reply_together);
        assert!(r.reply_grounded);
        let v = assert_diag(&r, "reply_checked", true);
        assert_eq!(v["observed_link_match"], json!(true));
    }

    #[test]
    fn diagnoses_cross_page_stitching_vs_same_page_promise_hit() {
        let init = initial_checks();
        for key in [
            "r3_reply_link_grounded",
            "r3_reply_link_fresh",
            "r3_reply_link_grounded_fresh",
            "r3_reply_promise_hit",
        ] {
            assert_eq!(init[key], json!(false), "{key}");
        }
        let page_a = format!("2026年12月29日，{AI_BODY}");
        let page_b = "December 28, 2026 - DeepGrid Labs releases Pulse-2B open-weight speech recognition transformer cutting edge inference latency by 35%.";
        let b_fact = "DeepGrid Labs 发布 Pulse-2B 开源语音识别模型，将端侧推理延迟降低 35%。";
        let ev = vec![
            search_turn("AI新闻", &[AI_URL, EN_URL]),
            fetch_turn(AI_URL, &page_a),
            fetch_turn(EN_URL, page_b),
        ];

        // A URL + A facts + B date: split across pages, no same-page triple.
        let a_link_facts_b_date = eval(
            AiNews,
            &ev,
            &format!("2026年12月28日，{AI_BODY}来源：{AI_URL}"),
        );
        assert!(
            !a_link_facts_b_date.ok
                && a_link_facts_b_date.reply_checked
                && a_link_facts_b_date.reply_link
                && a_link_facts_b_date.reply_grounded
                && a_link_facts_b_date.reply_fresh
                && !a_link_facts_b_date.reply_together
        );
        assert!(
            a_link_facts_b_date.reply_link_grounded
                && !a_link_facts_b_date.reply_link_fresh
                && !a_link_facts_b_date.reply_link_grounded_fresh
                && !a_link_facts_b_date.reply_promise_hit
        );

        // A URL + A date + B facts: split across pages, no same-page triple.
        let a_link_date_b_facts = eval(
            AiNews,
            &ev,
            &format!("2026年12月29日，{b_fact}来源：{AI_URL}"),
        );
        assert!(
            !a_link_date_b_facts.ok
                && a_link_date_b_facts.reply_checked
                && a_link_date_b_facts.reply_link
                && a_link_date_b_facts.reply_grounded
                && a_link_date_b_facts.reply_fresh
                && !a_link_date_b_facts.reply_together
        );
        assert!(
            !a_link_date_b_facts.reply_link_grounded
                && a_link_date_b_facts.reply_link_fresh
                && !a_link_date_b_facts.reply_link_grounded_fresh
                && !a_link_date_b_facts.reply_promise_hit
        );

        // A URL + B facts + B date: link and content belong to different pages.
        let a_link_b_both = eval(
            AiNews,
            &ev,
            &format!("2026年12月28日，{b_fact}来源：{AI_URL}"),
        );
        assert!(
            !a_link_b_both.ok
                && a_link_b_both.reply_checked
                && a_link_b_both.reply_link
                && a_link_b_both.reply_grounded
                && a_link_b_both.reply_fresh
                && !a_link_b_both.reply_together
        );
        assert!(
            !a_link_b_both.reply_link_grounded
                && !a_link_b_both.reply_link_fresh
                && !a_link_b_both.reply_link_grounded_fresh
                && !a_link_b_both.reply_promise_hit
        );

        // Same page satisfies link + facts + date, but hits a promise phrase.
        let same_page_promise = eval(
            AiNews,
            &ev,
            &format!(
                "2026年12月29日，{AI_BODY}来源：{AI_URL}。稍后发给您更完整整理。"
            ),
        );
        assert!(
            !same_page_promise.ok
                && same_page_promise.reply_checked
                && same_page_promise.reply_link
                && same_page_promise.reply_grounded
                && same_page_promise.reply_fresh
                && !same_page_promise.reply_together
        );
        assert!(
            same_page_promise.reply_link_grounded
                && same_page_promise.reply_link_fresh
                && same_page_promise.reply_link_grounded_fresh
                && same_page_promise.reply_promise_hit
        );
        let serialized = serde_json::to_value(&same_page_promise).unwrap();
        assert!(
            serialized
                .as_object()
                .unwrap()
                .values()
                .all(|v| v.is_boolean() || v.is_u64())
        );
        let raw = serialized.to_string();
        for secret in
            ["http", "news.example.org", "Orion", "DeepGrid", "稍后发给"]
        {
            assert!(!raw.contains(secret), "{secret}");
        }

        // Separate properly attributed items per source pass cleanly.
        let separated_pass = eval(
            AiNews,
            &ev,
            &format!(
                "- 2026年12月29日，{AI_BODY}来源：{AI_URL}\n- 2026年12月28日，{b_fact}来源：{EN_URL}"
            ),
        );
        assert!(
            separated_pass.ok
                && separated_pass.reply_together
                && separated_pass.reply_link_grounded
                && separated_pass.reply_link_fresh
                && separated_pass.reply_link_grounded_fresh
                && !separated_pass.reply_promise_hit
        );
    }

    #[test]
    fn static_html_inline_temperatures_match_without_crossing_boundaries() {
        let inline = crate::client::static_html(
            "<body><p>深圳 多云 <span>21</span><small>℃</small> \
             <span>17</span>~<span>24</span><sup>°</sup><span>C</span></p>\
             </body>",
        )
        .unwrap();
        let got = extract_temperatures(&inline);
        assert!([21, 17, 24].iter().all(|t| got.contains(t)));
        let separated = crate::client::static_html(
            "<body><p>21</p><p>℃</p><table><tr><td>18</td><td>℃</td></tr>\
             </table><p><span>19</span><br><small>℃</small></p>\
             <p><span>20</span><span hidden>x</span><small>℃</small></p>\
             <p><span>2</span><span>5</span><small>℃</small></p></body>",
        )
        .unwrap();
        assert_eq!(extract_temperatures(&separated), HashSet::from([5]));
    }
}
