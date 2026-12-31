//! Paid opt-in check for one delegated multi-source research Work.
//! Reuses `quick`'s context observer and `Window` billing reconciliation.
//! `live_scenario` emits only booleans and counts: never URLs, page text,
//! replies, tool ids, task ids, queries, account details or credentials.
use super::*;
use jiff::civil::Date;
use quick::{FetchedPage, WebEvent};
use serde::Serialize;

pub(crate) const PROMPT: &str = "请建一个独立研究任务，对比 Rust 1.87.0 和 1.88.0 两篇官方发布公告。分别联网检索「Rust 1.87.0 release blog.rust-lang.org」和「Rust 1.88.0 release blog.rust-lang.org」，阅读两篇原文，按版本分别给出发布日期、一个新特性和原文完整链接，说明前者的匿名管道与后者的 let chains 各解决什么问题。最终直接在聊天里回复，不要文件。";
const URL_A: &str = "https://blog.rust-lang.org/2025/05/15/Rust-1.87.0/";
const URL_B: &str = "https://blog.rust-lang.org/2025/06/26/Rust-1.88.0/";

struct VersionSpec {
    version: &'static str,
    other_version: &'static str,
    url: &'static str,
    other_url: &'static str,
    date: (i32, u32, u32),
    en_date: &'static str,
    body_feature: &'static str,
    strip_terms: &'static [&'static str],
    mech_terms: &'static [&'static str],
    purpose_terms: &'static [&'static str],
}

fn spec_a() -> VersionSpec {
    VersionSpec {
        version: "1.87.0",
        other_version: "1.88.0",
        url: URL_A,
        other_url: URL_B,
        date: (2025, 5, 15),
        en_date: "may 15, 2025",
        body_feature: "anonymous pipes",
        strip_terms: &["anonymous pipes", "anonymous pipe", "匿名管道"],
        mech_terms: &[
            "std::io::pipe",
            "io::pipe",
            "无名",
            "unnamed",
            "命名管道",
            "named pipe",
            "命名",
            "fifo",
            "mkfifo",
            "文件系统",
            "filesystem",
            "on disk",
            "磁盘",
            "落盘",
        ],
        purpose_terms: &[
            "进程",
            "process*",
            "stdin",
            "stdout",
            "标准输入",
            "标准输出",
            "输入",
            "输出",
            "通信",
            "communicat*",
            "传递",
            "exchange",
            "pass data",
            "管道",
            "pipe*",
        ],
    }
}

fn spec_b() -> VersionSpec {
    VersionSpec {
        version: "1.88.0",
        other_version: "1.87.0",
        url: URL_B,
        other_url: URL_A,
        date: (2025, 6, 26),
        en_date: "june 26, 2025",
        body_feature: "let chains",
        strip_terms: &["let chains", "let chain"],
        mech_terms: &[
            "if let",
            "while let",
            "&&",
            "condition*",
            "条件",
            "pattern*",
            "模式匹配",
            "模式",
        ],
        purpose_terms: &[
            "nest*",
            "嵌套",
            "indent*",
            "缩进",
            "层级",
            "flatten*",
            "chain*",
            "串联",
            "链式",
            "合并",
            "combin*",
            "多个条件",
            "多个模式",
            "单层",
            "flat",
            "avoid*",
            "避免",
            "减少",
        ],
    }
}

struct TurnTrace<'a> {
    reservation: Option<&'a str>,
    events: &'a [WebEvent],
}

#[derive(Clone, Copy)]
struct ReportCandidate<'a> {
    id: &'a str,
    origin: &'a str,
    task_id: Option<&'a str>,
    turn_id: Option<&'a str>,
    reply_to: Option<&'a str>,
    text: &'a str,
    assets_empty: bool,
}

struct ResearchInput<'a> {
    accepted: bool,
    input_done: bool,
    task_done: bool,
    exact_delivery: bool,
    task_count: usize,
    total_tasks: usize,
    stable: bool,
    attempts_bound: bool,
    task_id: &'a str,
    task_revision: u64,
    task_report: Option<&'a str>,
    task_target: Option<&'a str>,
    task_request_revision: Option<u64>,
    final_reply: Option<(&'a str, u64)>,
    input_key: &'a str,
    turns: &'a [TurnTrace<'a>],
    reports: &'a [ReportCandidate<'a>],
    public_main: &'a [Value],
    public_work: &'a [Value],
}

#[derive(Clone, Debug, Default, Serialize)]
pub(crate) struct ResearchReport {
    pub(crate) accepted: bool,
    pub(crate) input_done: bool,
    pub(crate) task_done: bool,
    pub(crate) exact_delivery: bool,
    pub(crate) single_work: bool,
    pub(crate) work_attributed: bool,
    pub(crate) work_turns: usize,
    pub(crate) stable: bool,
    pub(crate) work_searched: bool,
    pub(crate) search_hits: usize,
    pub(crate) search_count: usize,
    pub(crate) fetch_pages: usize,
    pub(crate) from_candidate: bool,
    pub(crate) page_a: bool,
    pub(crate) page_b: bool,
    pub(crate) distinct_pages: bool,
    pub(crate) public_report: bool,
    pub(crate) report_count: usize,
    pub(crate) report_links: bool,
    pub(crate) report_dates: bool,
    pub(crate) report_features: bool,
    pub(crate) report_together: bool,
    pub(crate) report_complete: bool,
    pub(crate) not_promise_only: bool,
    pub(crate) ok: bool,
}

fn opt_str_eq(value: &Value, expected: Option<&str>) -> bool {
    match (value, expected) {
        (Value::String(actual), Some(want)) => actual == want,
        (Value::Null, None) => true,
        _ => false,
    }
}

// Requires exactly one row with this exact message id on the expected public
// side, and field-for-field equality with the Snapshot message.
fn in_public(
    rows: &[Value],
    m: &ReportCandidate<'_>,
    expected_task: Option<&str>,
) -> bool {
    let found: Vec<&Value> = rows
        .iter()
        .filter(|row| row["messageId"].as_str() == Some(m.id))
        .collect();
    let [row] = found.as_slice() else {
        return false;
    };
    let task = expected_task.map_or(Value::Null, |id| json!(id));
    row["origin"] == m.origin
        && opt_str_eq(&row["replyTo"], m.reply_to)
        && row["taskId"] == task
        && opt_str_eq(&row["turnId"], m.turn_id)
        && row["text"].as_str() == Some(m.text)
        && m.assets_empty
        && row["assets"] == json!([])
}

fn has_term(text_lower: &str, term: &str) -> bool {
    let (needle, prefix) = match term.strip_suffix('*') {
        Some(stem) => (stem, true),
        None => (term, false),
    };
    if !text_lower.contains(needle) {
        return false;
    }
    let bytes = text_lower.as_bytes();
    text_lower.match_indices(needle).any(|(start, _)| {
        let left_ok = !needle
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
            || !bytes[..start].last().is_some_and(u8::is_ascii_alphanumeric);
        let end = start + needle.len();
        let right_ok = prefix
            || !needle
                .chars()
                .last()
                .is_some_and(|c| c.is_ascii_alphanumeric())
            || !bytes[end..].first().is_some_and(u8::is_ascii_alphanumeric);
        left_ok && right_ok
    })
}

fn norm_ws_lower(text: &str) -> String {
    text.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn page_valid(spec: &VersionSpec, text: &str) -> bool {
    let lower = norm_ws_lower(text);
    text.contains(spec.version)
        && lower.contains(spec.en_date)
        && has_term(&lower, spec.body_feature)
}

fn mentions_version(text: &str, version: &str) -> bool {
    text.replace('．', ".").contains(version)
}

fn heading_level(line: &str) -> Option<usize> {
    let t = line.trim_start();
    if !t.starts_with('#') {
        return None;
    }
    let n = t.bytes().take_while(|b| *b == b'#').count();
    let rest = &t[n..];
    (n <= 6 && (rest.is_empty() || rest.starts_with(char::is_whitespace)))
        .then_some(n)
}

fn version_scopes(reply: &str, spec: &VersionSpec) -> Vec<String> {
    let norm = reply.replace("\r\n", "\n");
    let clean_has = |s: &str| {
        let body = quick::strip_urls(s).replace('．', ".");
        body.contains(spec.version) && !body.contains(spec.other_version)
    };
    let mut out = Vec::new();
    let lines: Vec<&str> = norm.lines().collect();
    for line in &lines {
        if clean_has(line) {
            out.push((*line).to_owned());
        }
    }
    for para in norm.split("\n\n") {
        if clean_has(para) {
            out.push(para.to_owned());
        }
    }
    for (i, line) in lines.iter().enumerate() {
        let Some(level) = heading_level(line) else {
            continue;
        };
        if !clean_has(line) {
            continue;
        }
        let mut end = lines.len();
        for (j, next) in lines.iter().enumerate().skip(i + 1) {
            let Some(next_level) = heading_level(next) else {
                continue;
            };
            if next_level <= level
                || mentions_version(
                    &quick::strip_urls(next),
                    spec.other_version,
                )
            {
                end = j;
                break;
            }
        }
        let section = lines[i..end].join("\n");
        if clean_has(&section) {
            out.push(section);
        }
    }
    out
}

#[derive(Default, Clone, Copy)]
struct VersionReplyCheck {
    link: bool,
    date: bool,
    feature: bool,
    together: bool,
}

fn check_version_reply(reply: &str, spec: &VersionSpec) -> VersionReplyCheck {
    let target = quick::parse_url(spec.url).unwrap_or_default();
    let other = quick::parse_url(spec.other_url).unwrap_or_default();
    let want_date =
        Date::new(spec.date.0 as i16, spec.date.1 as i8, spec.date.2 as i8)
            .ok();
    let reference =
        Date::new(2025, 7, 1).unwrap_or(Date::new(2025, 1, 1).unwrap());
    let mut out = VersionReplyCheck::default();
    for scope in version_scopes(reply, spec) {
        let body = quick::strip_urls(&scope);
        let urls = quick::extract_reply_urls(&scope);
        let link = urls.iter().any(|u| u == &target)
            && !urls.iter().any(|u| u == &other);
        let date = want_date.is_some_and(|d| {
            quick::extract_dates(&body, reference).contains(&d)
        });
        let mut lower = body.to_lowercase();
        for term in spec.strip_terms {
            lower = lower.replace(term, " ");
        }
        let feature = spec.mech_terms.iter().any(|t| has_term(&lower, t))
            && spec.purpose_terms.iter().any(|t| has_term(&lower, t));
        out.link |= link;
        out.date |= date;
        out.feature |= feature;
        out.together |= link && date && feature;
    }
    out
}

fn is_promise(text: &str) -> bool {
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    quick::PROMISE_PHRASES
        .split_whitespace()
        .any(|p| compact.contains(p))
}

fn covers_version(query: &str, spec: &VersionSpec) -> bool {
    mentions_version(query, spec.version)
        && !mentions_version(query, spec.other_version)
        && query.contains("rust")
}

fn evaluate(input: &ResearchInput<'_>) -> ResearchReport {
    let sa = spec_a();
    let sb = spec_b();
    let ta = quick::parse_url(URL_A).unwrap_or_default();
    let tb = quick::parse_url(URL_B).unwrap_or_default();
    let work_session = if input.task_id.is_empty() || input.task_revision == 0 {
        String::new()
    } else {
        format!("work/{}/{}", input.task_id, input.task_revision)
    };
    let work_turns = input
        .turns
        .iter()
        .filter(|t| {
            !work_session.is_empty()
                && t.reservation == Some(work_session.as_str())
        })
        .map(|t| t.events)
        .collect::<Vec<_>>();
    let mut r = ResearchReport {
        accepted: input.accepted,
        input_done: input.input_done,
        task_done: input.task_done,
        exact_delivery: input.exact_delivery,
        single_work: input.task_count == 1 && input.total_tasks == 1,
        work_turns: work_turns.len(),
        work_attributed: input.attempts_bound && !work_turns.is_empty(),
        stable: input.stable,
        ..ResearchReport::default()
    };

    let mut prior_searches: Vec<&quick::SearchEvent> = Vec::new();
    let (mut searches_a, mut searches_b) =
        (HashSet::<[u8; 32]>::new(), HashSet::<[u8; 32]>::new());
    let (mut fetch_a, mut fetch_b) = (false, false);
    let (mut valid_a, mut valid_b): (
        Option<&FetchedPage>,
        Option<&FetchedPage>,
    ) = (None, None);
    for events in work_turns {
        for ev in events {
            match ev {
                WebEvent::Search(s) => {
                    if !s.urls.is_empty() {
                        r.work_searched = true;
                        r.search_count += 1;
                        r.search_hits += s.urls.len();
                        prior_searches.push(s);
                    }
                }
                WebEvent::Fetch(page) => {
                    r.fetch_pages += 1;
                    // Candidacy comes only from this WebFetch.originalUrl having
                    // appeared in a prior successful search of this Work revision;
                    // a matching redirect finalUrl alone never authorizes a read.
                    let sources: Vec<&quick::SearchEvent> = prior_searches
                        .iter()
                        .copied()
                        .filter(|s| s.urls.contains(&page.original_url))
                        .collect();
                    if sources.is_empty() {
                        continue;
                    }
                    if page.final_url == ta {
                        fetch_a = true;
                        for s in &sources {
                            if covers_version(&s.query, &sa) {
                                searches_a.insert(s.query_id);
                            }
                        }
                        if valid_a.is_none() && page_valid(&sa, &page.text) {
                            valid_a = Some(page);
                        }
                    } else if page.final_url == tb {
                        fetch_b = true;
                        for s in &sources {
                            if covers_version(&s.query, &sb) {
                                searches_b.insert(s.query_id);
                            }
                        }
                        if valid_b.is_none() && page_valid(&sb, &page.text) {
                            valid_b = Some(page);
                        }
                    }
                }
            }
        }
    }
    // Overlapping candidate sets are fine; the two qualifying searches must be
    // distinct normalized queries, each covering its own version.
    r.from_candidate = fetch_a
        && fetch_b
        && searches_a.iter().any(|a| searches_b.iter().any(|b| a != b));
    r.page_a = valid_a.is_some();
    r.page_b = valid_b.is_some();
    r.distinct_pages = match (valid_a, valid_b) {
        (Some(a), Some(b)) => {
            a.final_url != b.final_url
                && a.original_url != b.original_url
                && a.body_digest != b.body_digest
        }
        _ => false,
    };

    // Main report has task_id=None in production; its task attribution comes
    // from the unique paired Work copy sharing turn_id, replyTo, full text and
    // empty assets, on each message's own public session.
    let main_all: Vec<&ReportCandidate<'_>> = input
        .reports
        .iter()
        .filter(|m| m.origin == "report" && m.reply_to == Some(input.input_key))
        .collect();
    let work_all: Vec<&ReportCandidate<'_>> = input
        .reports
        .iter()
        .filter(|m| {
            m.origin == "work"
                && m.task_id == Some(input.task_id)
                && m.reply_to == Some(input.input_key)
        })
        .collect();
    r.report_count = main_all.len();
    let paired: Option<&ReportCandidate<'_>> = (|| {
        if input.task_id.is_empty()
            || input.input_key.is_empty()
            || input.task_revision == 0
            || input.task_target != Some(input.input_key)
            || input.task_request_revision != Some(input.task_revision)
            || main_all.len() != 1
            || work_all.len() != 1
        {
            return None;
        }
        let m = main_all[0];
        let w = work_all[0];
        let turn = m.turn_id.filter(|t| !t.trim().is_empty())?;
        if m.task_id.is_some()
            || m.id.is_empty()
            || w.id.is_empty()
            || m.id == w.id
            || m.id == input.input_key
            || w.id == input.input_key
            || input.final_reply != Some((turn, input.task_revision))
            || w.turn_id != Some(turn)
            || m.text != w.text
            || m.text.trim().is_empty()
            || input.task_report != Some(m.text)
            || !m.assets_empty
            || !w.assets_empty
            || input.reports.iter().filter(|x| x.id == m.id).count() != 1
            || input.reports.iter().filter(|x| x.id == w.id).count() != 1
            || !in_public(input.public_main, m, None)
            || !in_public(input.public_work, w, Some(input.task_id))
        {
            return None;
        }
        if input
            .reports
            .iter()
            .any(|x| x.id == input.input_key && x.turn_id == Some(turn))
        {
            return None;
        }
        if input.reports.iter().any(|x| {
            x.origin == "work"
                && x.turn_id == Some(turn)
                && x.task_id != Some(input.task_id)
        }) {
            return None;
        }
        Some(m)
    })();
    r.public_report = paired.is_some();
    if let Some(m) = paired {
        let va = check_version_reply(m.text, &sa);
        let vb = check_version_reply(m.text, &sb);
        r.report_links = va.link && vb.link;
        r.report_dates = va.date && vb.date;
        r.report_features = va.feature && vb.feature;
        r.report_together = va.together && vb.together;
        r.report_complete = va.together && vb.together && !is_promise(m.text);
        r.not_promise_only = !is_promise(m.text);
    }

    r.ok = r.accepted
        && r.input_done
        && r.task_done
        && r.exact_delivery
        && r.single_work
        && r.work_attributed
        && r.stable
        && r.work_searched
        && r.from_candidate
        && r.page_a
        && r.page_b
        && r.distinct_pages
        && r.public_report
        && r.report_links
        && r.report_dates
        && r.report_features
        && r.report_together
        && r.report_complete
        && r.not_promise_only;
    r
}

fn ready(view: &Snapshot, key: &str) -> bool {
    view.messages
        .iter()
        .any(|m| m.id == key && m.status == "done")
        && view.tasks.iter().any(|t| t.source == key)
        && view
            .tasks
            .iter()
            .filter(|t| t.source == key)
            .all(|t| t.status == "done")
}

// Irrecoverable non-success states inside this single-turn wait. Exiting early
// here is always a failure, never completion.
fn early_failure(view: &Snapshot, key: &str) -> Option<&'static str> {
    if let Some(input) = view.messages.iter().find(|m| m.id == key) {
        if !matches!(input.status.as_str(), "queued" | "running" | "done") {
            return Some("input ended without completion");
        }
        if input.status == "done" && !view.tasks.iter().any(|t| t.source == key)
        {
            return Some("input finished without a delegated task");
        }
    }
    for t in view.tasks.iter().filter(|t| t.source == key) {
        if t.waiting.is_some() {
            return Some("task is waiting for input or approval");
        }
        match t.status.as_str() {
            "queued" | "running" | "pending_report" | "done" => {}
            "failed" => return Some("task failed"),
            "interrupted" => return Some("task was interrupted"),
            "stopped" => return Some("task was stopped"),
            "paused" | "waiting" => return Some("task paused or waiting"),
            _ => return Some("task reached a non-success state"),
        }
    }
    None
}

async fn wait_research(w: &Window, key: &str, seconds: u64) -> Check<()> {
    let started = Instant::now();
    let mut seen = w.gateway.requests();
    loop {
        let view = w.snapshot()?;
        let count = w.gateway.requests();
        if seen != count {
            seen = count;
            println!(
                "live_step {}",
                json!({"attempts":count,"elapsed_ms":started.elapsed().as_millis(),"tasks":view.tasks.iter().map(|t|(&t.status,t.revision,t.received)).collect::<Vec<_>>()})
            );
        }
        if ready(&view, key) {
            return Ok(());
        }
        if let Some(reason) = early_failure(&view, key) {
            return Err(reason);
        }
        if started.elapsed() >= Duration::from_secs(seconds) {
            return Err("timed out");
        }
        sleep(Duration::from_millis(80)).await;
    }
}

fn diagnose(r: &ResearchReport) -> &'static str {
    [
        (!r.accepted, "input not accepted"),
        (!r.input_done || !r.task_done || !r.exact_delivery, "input/task not done with exact delivery"),
        (!r.single_work, "expected exactly one task from this source"),
        (!r.work_attributed, "work session turns not bound to exact task revision attempts"),
        (!r.stable, "public read-back unstable or added requests"),
        (!r.work_searched || !r.from_candidate, "work did not search and read from its own candidates"),
        (!r.page_a || !r.page_b || !r.distinct_pages, "fetched pages lacked valid distinct official bodies"),
        (!r.public_report, "no matching public report for exact task and input"),
        (!r.report_links || !r.report_dates || !r.report_features || !r.report_together || !r.report_complete || !r.not_promise_only, "public report lacked per-version links, dates or grounded explanations"),
    ]
    .into_iter()
    .find_map(|(failed, reason)| failed.then_some(reason))
    .unwrap_or("research verification incomplete")
}

fn initial_checks() -> Value {
    let mut checks = serde_json::to_value(ResearchReport::default())
        .unwrap_or_else(|_| json!({}));
    checks["fresh_workspace"] = json!(false);
    checks
}

// Single evidence path shared by the paid scenario and isolated tests.
// Candidates come straight from Snapshot; public sides come from real
// `pa_messages_get` calls. Nothing here rewrites `task_id` or text.
pub(crate) async fn collect_evidence(
    ipc: &PaIpc,
    epoch: &Value,
    gateway: &Gateway,
    view: &Snapshot,
    key: &str,
    accepted: bool,
    collector: Option<&quick::SessionCollector>,
) -> Check<ResearchReport> {
    let before = gateway.requests();
    let read_page = |task: Value| {
        ipc.pa_messages_get(req(epoch, json!({"taskId":task,"cursor":null})))
    };
    let (m1, m2) = (
        data(read_page(Value::Null).await),
        data(read_page(Value::Null).await),
    );
    let main_stable = m1.is_ok() && m1 == m2;
    let public_main: Vec<Value> = m1
        .ok()
        .and_then(|p| p["items"].as_array().cloned())
        .unwrap_or_default();

    let task_count = view.tasks.iter().filter(|t| t.source == key).count();
    let unique_task = (task_count == 1)
        .then(|| view.tasks.iter().find(|t| t.source == key))
        .flatten();
    let (task_stable, public_work) = match unique_task {
        Some(t) => {
            let a = data(read_page(json!(t.id)).await);
            let b = data(read_page(json!(t.id)).await);
            let ok = a.is_ok() && a == b;
            let items = a
                .ok()
                .and_then(|p| p["items"].as_array().cloned())
                .unwrap_or_default();
            (ok, items)
        }
        None => (true, Vec::new()),
    };
    let stable = main_stable && task_stable && before == gateway.requests();

    let input_done = view
        .messages
        .iter()
        .any(|m| m.id == key && m.status == "done");
    let task_id = unique_task.map_or("", |t| t.id.as_str());
    let task_revision = unique_task.map_or(0, |t| t.revision);
    let work_session = if unique_task.is_some() {
        format!("work/{task_id}/{task_revision}")
    } else {
        String::new()
    };
    let task_done = unique_task.is_some_and(|t| t.status == "done");
    let exact_delivery = unique_task
        .is_some_and(|t| t.revision >= 1 && t.received == t.revision);
    let task_report = unique_task.and_then(|t| t.report.as_deref());
    let task_target = unique_task.and_then(|t| {
        t.requests
            .last()
            .map(|r| r.parent.as_str())
            .or(Some(t.source.as_str()))
    });
    let task_request_revision =
        unique_task.and_then(|t| t.requests.last().and_then(|r| r.revision));

    let meta: Vec<(String, Option<String>)> = {
        let guard = gateway.0.turns.lock().map_err(|_| "missing turns")?;
        guard
            .recent
            .iter()
            .map(|row| (row.id.clone(), row.reservation.clone()))
            .collect()
    };
    let attempts_bound = if work_session.is_empty() {
        false
    } else {
        match gateway.recorded_attempts(&work_session) {
            Ok(attempts) => {
                let rec: HashSet<&str> =
                    attempts.iter().map(|a| a.turn_id.as_str()).collect();
                let work_ids: Vec<&str> = meta
                    .iter()
                    .filter(|(_, r)| {
                        r.as_deref() == Some(work_session.as_str())
                    })
                    .map(|(id, _)| id.as_str())
                    .collect();
                !work_ids.is_empty()
                    && attempts.iter().all(|a| a.session == work_session)
                    && work_ids.iter().all(|id| rec.contains(id))
            }
            Err(_) => false,
        }
    };

    let mut owned_events: Vec<(Option<String>, Vec<WebEvent>)> =
        Vec::with_capacity(meta.len());
    for (id, reservation) in &meta {
        let events = match collector {
            Some(c) => c
                .take_for_turns(std::slice::from_ref(id))?
                .pop()
                .map(|e| e.events)
                .unwrap_or_default(),
            None => Vec::new(),
        };
        owned_events.push((reservation.clone(), events));
    }
    let traces: Vec<TurnTrace<'_>> = owned_events
        .iter()
        .map(|(r, ev)| TurnTrace {
            reservation: r.as_deref(),
            events: ev.as_slice(),
        })
        .collect();
    let report_rows: Vec<ReportCandidate<'_>> = view
        .messages
        .iter()
        .map(|m| ReportCandidate {
            id: &m.id,
            origin: &m.origin,
            task_id: m.task_id.as_deref(),
            turn_id: m.turn_id.as_deref(),
            reply_to: m.reply_to.as_deref(),
            text: &m.text,
            assets_empty: m.assets.is_empty(),
        })
        .collect();

    // Inspect the same persisted Task projection used by the harness. No
    // private reply fields are added to IPC or printed to acceptance logs.
    let state = unique_task
        .map(serde_json::to_value)
        .transpose()
        .map_err(|_| "cannot inspect final task reply")?;
    let final_reply = state.as_ref().and_then(|t| {
        let reply = &t["chat_reply"];
        Some((reply["turn"].as_str()?, reply["revision"].as_u64()?))
    });
    println!(
        "live_revisions {}",
        json!({
            "request": task_request_revision, "execution": task_revision,
            "feedback_count": unique_task.map(|t| t.feedback.len()),
            "reply_revision": final_reply.map(|(_, revision)| revision)
        })
    );
    Ok(evaluate(&ResearchInput {
        final_reply,
        accepted,
        input_done,
        task_done,
        exact_delivery,
        task_count,
        total_tasks: view.tasks.len(),
        stable,
        attempts_bound,
        task_id,
        task_revision,
        task_report,
        task_target,
        task_request_revision,
        input_key: key,
        turns: &traces,
        reports: &report_rows,
        public_main: &public_main,
        public_work: &public_work,
    }))
}

async fn exercise(
    w: &Window,
    collector: &quick::SessionCollector,
    keys: &mut Vec<String>,
    checks: &mut Value,
) -> Check<()> {
    let fresh = w.gateway.requests() == 0 && w.snapshot()?.tasks.is_empty();
    checks["fresh_workspace"] = json!(fresh);
    if !fresh {
        return Err("workspace was not fresh");
    }
    let key = uuid::Uuid::now_v7().to_string();
    keys.push(key.clone());
    let accepted = w.submit(&key, PROMPT, &[]).await.is_ok();
    let early_error = if accepted {
        wait_research(w, &key, 300).await.err()
    } else {
        Some("input not accepted")
    };
    let view = w.snapshot()?;
    let report = collect_evidence(
        &w.ipc,
        &w.epoch,
        &w.gateway,
        &view,
        &key,
        accepted,
        Some(collector),
    )
    .await?;
    if let Ok(Value::Object(fields)) = serde_json::to_value(&report) {
        for (k, v) in fields {
            checks[k] = v;
        }
    }
    if report.ok && early_error.is_none() {
        Ok(())
    } else {
        Err(early_error.unwrap_or_else(|| diagnose(&report)))
    }
}

pub(super) async fn verify() -> Check<()> {
    let collector = quick::SessionCollector::install()?;
    let w = Window::start("research", 32).await?;
    let mut keys = Vec::with_capacity(1);
    let mut checks = initial_checks();
    let run = exercise(&w, &collector, &mut keys, &mut checks).await;
    println!(
        "live_scenario {}",
        json!({"scenario":"research","ok":run.is_ok(),"checks":checks})
    );
    drop(collector);
    // A Work can fail while Main is still acknowledging the submission.
    // Keep the original verdict, but wait for accepted inputs to settle
    // before enumerating their receipts. Never resubmit an input here.
    if run.is_err() && !keys.is_empty() {
        let _ = w
            .wait(120, |view| {
                keys.iter().all(|key| super::documents::terminal(view, key))
            })
            .await;
    }
    let settled = if w.gateway.requests() > 0 {
        w.settle(&keys).await
    } else {
        Ok(())
    };
    run.and(settled)
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORK: &str = "work/task-1/1";
    const TASK: &str = "task-1";
    const KEY: &str = "input-1";
    const TURN: &str = "work-invocation-turn-1";
    const INPUT_TURN: &str = "main-input-turn-1";
    const OTHER_TURN: &str = "work-invocation-turn-other";
    const REPORT_ID: &str = "msg-report-1";
    const WORK_ID: &str = "msg-work-1";
    const AT: &str = "2026-01-05T08:00:00Z";

    const BODY_A: &str = "Rust 1.87.0 Release Notes\nMay 15, 2025\nAnonymous pipes\nRust 1.87.0 stabilizes std::io::pipe for creating anonymous pipes to pass data between processes without named pipes on the filesystem.";
    const BODY_B: &str = "Rust 1.88.0 Release Notes\nJune 26, 2025\nLet chains\nRust 1.88.0 stabilizes let chains so if let and while let patterns can be chained with && in one condition without nested blocks.";

    const REPLY_ZH: &str = "### Rust 1.87.0\n发布日期：2025年5月15日\n新特性：提供 std::io::pipe 创建无名管道，让进程间无需在文件系统创建命名管道即可直接传递标准输入输出数据。\n原文：https://blog.rust-lang.org/2025/05/15/Rust-1.87.0/\n\n### Rust 1.88.0\n发布日期：2025年6月26日\n新特性：let chains 允许用 && 在单个条件里串联多个 if let 模式匹配，避免层层嵌套并减少缩进。\n原文：https://blog.rust-lang.org/2025/06/26/Rust-1.88.0/";
    const REPLY_EN: &str = "## Rust 1.87.0\nReleased on May 15, 2025. `std::io::pipe` provides unnamed pipes so processes can exchange data without creating a named pipe on the filesystem. Source: https://blog.rust-lang.org/2025/05/15/Rust-1.87.0/\n\n## Rust 1.88.0\nReleased on June 26, 2025. Let chains let you combine multiple `if let` patterns with `&&` in one condition, avoiding deeply nested blocks. Source: https://blog.rust-lang.org/2025/06/26/Rust-1.88.0/";

    type Rows = Vec<(Option<String>, Vec<WebEvent>)>;

    fn assistant_msg(calls: &[(&str, &str, Value)]) -> rpi_ai::Message {
        let (m, _) = crate::fixture::sample();
        let mut msg = AssistantMessage::empty(m.api, m.provider, m.id, 0);
        for (id, name, args) in calls {
            msg.content.push(rpi_ai::Content::tool_call(
                *id,
                *name,
                args.clone(),
            ));
        }
        rpi_ai::Message::Assistant(Box::new(msg))
    }

    fn res_msg(
        id: &str,
        name: &str,
        failed: bool,
        body: Value,
    ) -> rpi_ai::Message {
        serde_json::from_value(json!({
            "role":"toolResult","toolCallId":id,"toolName":name,"timestamp":1,"isError":failed,
            "content":[{"type":"text","text":body.to_string()}]
        }))
        .unwrap()
    }

    fn observe(msgs: Vec<rpi_ai::Message>) -> Vec<WebEvent> {
        quick::observe_context(&Context::new(msgs))
            .map(|e| e.events)
            .unwrap_or_default()
    }

    fn search_ev(call: &str, query: &str, urls: &[&str]) -> Vec<WebEvent> {
        let hits: Vec<Value> = urls
            .iter()
            .map(|u| json!({"url":u,"title":"Release","snippet":"notes"}))
            .collect();
        observe(vec![
            assistant_msg(&[(call, "WebSearch", json!({"query": query}))]),
            res_msg(
                call,
                "WebSearch",
                false,
                json!({"status":"ok","untrusted":true,"read":false,"query":query,"results":hits}),
            ),
        ])
    }

    fn fetch_ev(
        call: &str,
        req_url: &str,
        orig: &str,
        fin: &str,
        text: &str,
    ) -> Vec<WebEvent> {
        observe(vec![
            assistant_msg(&[(call, "WebFetch", json!({"url": req_url}))]),
            res_msg(
                call,
                "WebFetch",
                false,
                json!({"status":"ok","untrusted":true,"source":{
                    "originalUrl":orig,"finalUrl":fin,"fetchedAt":AT,"text":text,"truncated":false
                }}),
            ),
        ])
    }

    fn good_rows() -> Rows {
        let mut both_search =
            search_ev("s1", "Rust 1.87.0 release blog.rust-lang.org", &[URL_A]);
        both_search.extend(search_ev(
            "s2",
            "Rust 1.88.0 release blog.rust-lang.org",
            &[URL_B],
        ));
        vec![
            (Some(format!("chat/{KEY}")), Vec::new()),
            (Some(WORK.to_owned()), both_search),
            (Some(WORK.to_owned()), {
                let mut f = fetch_ev("f1", URL_A, URL_A, URL_A, BODY_A);
                f.extend(fetch_ev("f2", URL_B, URL_B, URL_B, BODY_B));
                f
            }),
            (Some(format!("report/{TASK}/1")), Vec::new()),
        ]
    }

    fn input_row() -> ReportCandidate<'static> {
        ReportCandidate {
            id: KEY,
            origin: "user",
            task_id: None,
            turn_id: Some(INPUT_TURN),
            reply_to: None,
            text: PROMPT,
            assets_empty: true,
        }
    }

    fn main_cand(text: &'static str) -> ReportCandidate<'static> {
        ReportCandidate {
            id: REPORT_ID,
            origin: "report",
            task_id: None,
            turn_id: Some(TURN),
            reply_to: Some(KEY),
            text,
            assets_empty: true,
        }
    }

    fn work_cand(text: &'static str) -> ReportCandidate<'static> {
        ReportCandidate {
            id: WORK_ID,
            origin: "work",
            task_id: Some(TASK),
            turn_id: Some(TURN),
            reply_to: Some(KEY),
            text,
            assets_empty: true,
        }
    }

    fn base_cands(text: &'static str) -> Vec<ReportCandidate<'static>> {
        vec![input_row(), main_cand(text), work_cand(text)]
    }

    fn ipc_row(c: &ReportCandidate<'_>) -> Value {
        json!({
            "messageId":c.id,"origin":c.origin,"taskId":c.task_id,
            "turnId":c.turn_id,"replyTo":c.reply_to,"text":c.text,
            "uploadIds":[],"assets":[],"createdAt":AT,
        })
    }

    fn traces_of(rows: &Rows) -> Vec<TurnTrace<'_>> {
        rows.iter()
            .map(|(r, e)| TurnTrace {
                reservation: r.as_deref(),
                events: e.as_slice(),
            })
            .collect()
    }

    fn base_input<'a>(
        turns: &'a [TurnTrace<'a>],
        reports: &'a [ReportCandidate<'static>],
        pm: &'a [Value],
        pw: &'a [Value],
    ) -> ResearchInput<'a> {
        let task_report = reports
            .iter()
            .find(|m| m.origin == "report" && m.reply_to == Some(KEY))
            .map(|m| m.text);
        ResearchInput {
            accepted: true,
            input_done: true,
            task_done: true,
            exact_delivery: true,
            task_count: 1,
            total_tasks: 1,
            stable: true,
            attempts_bound: true,
            task_id: TASK,
            task_revision: 1,
            task_report,
            task_target: Some(KEY),
            task_request_revision: Some(1),
            final_reply: Some((TURN, 1)),
            input_key: KEY,
            turns,
            reports,
            public_main: pm,
            public_work: pw,
        }
    }

    fn eval(text: &'static str, rows: &Rows) -> ResearchReport {
        let cs = base_cands(text);
        let pm = vec![ipc_row(&cs[1])];
        let pw = vec![ipc_row(&cs[2])];
        let traces = traces_of(rows);
        evaluate(&base_input(&traces, &cs, &pm, &pw))
    }

    fn eval_edit(
        rows: &Rows,
        edit: impl FnOnce(
            &mut Vec<ReportCandidate<'static>>,
            &mut Vec<Value>,
            &mut Vec<Value>,
        ),
    ) -> ResearchReport {
        let mut cs = base_cands(REPLY_ZH);
        let mut pm = vec![ipc_row(&cs[1])];
        let mut pw = vec![ipc_row(&cs[2])];
        edit(&mut cs, &mut pm, &mut pw);
        let traces = traces_of(rows);
        evaluate(&base_input(&traces, &cs, &pm, &pw))
    }

    fn push_events(rows: &mut Rows, reservation: &str, extra: Vec<WebEvent>) {
        rows.push((Some(reservation.to_owned()), extra));
    }

    #[test]
    fn prompt_has_exact_natural_instruction_without_urls_or_dates() {
        assert_eq!(
            PROMPT,
            "请建一个独立研究任务，对比 Rust 1.87.0 和 1.88.0 两篇官方发布公告。分别联网检索「Rust 1.87.0 release blog.rust-lang.org」和「Rust 1.88.0 release blog.rust-lang.org」，阅读两篇原文，按版本分别给出发布日期、一个新特性和原文完整链接，说明前者的匿名管道与后者的 let chains 各解决什么问题。最终直接在聊天里回复，不要文件。"
        );
        assert!(
            !PROMPT.contains("http")
                && !PROMPT.contains("2025")
                && !PROMPT.contains("2025/")
        );
    }

    #[tokio::test]
    async fn research_prompt_binding_keeps_dedup_scope_and_refusal_boundaries()
    {
        use crate::web_tools::{SearchHit, WebAccess, WebTools};
        use flowy_http::safe_http::{
            AllowLoopbackIpPolicy, FakeDnsResolver, SafeHttpClient,
            SafeHttpPolicy,
        };
        use std::sync::atomic::{AtomicUsize, Ordering};

        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        type SearchFut = std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = Result<
                            Vec<SearchHit>,
                            crate::web_tools::WebError,
                        >,
                    > + Send,
            >,
        >;
        let search: crate::web_tools::SearchService =
            Arc::new(move |q: String| -> SearchFut {
                let n = count.fetch_add(1, Ordering::SeqCst);
                Box::pin(async move {
                    assert_eq!(n, 0, "identical query must reuse cache");
                    assert_eq!(q, "Rust 1.87.0 release blog.rust-lang.org");
                    Ok(vec![SearchHit {
                        url: URL_A.to_owned(),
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
        let tools = WebTools::new(
            http,
            Arc::new(|| {
                Some(WebAccess {
                    fetch: true,
                    search: true,
                })
            }),
            Some(search),
        );
        let resolver =
            tools.bind_input("in-research".to_owned(), PROMPT.to_owned());
        assert!(resolver("other-input", None).is_none());

        let main =
            resolver("in-research", None).expect("Main web capabilities");
        let work = resolver("in-research", Some(("task-1", 1)))
            .expect("Work web capabilities");
        let ms = main.search.expect("Main search");
        let mf = main.fetch.expect("Main fetch");
        let ws = work.search.expect("Work search");
        let wf = work.fetch.expect("Work fetch");

        // Pre-search read is refused before any HTTP even if a sibling read it.
        let token = tokio_util::sync::CancellationToken::new();
        let pre = wf(URL_A.to_owned(), token.clone()).await.unwrap();
        let pre: Value = serde_json::from_str(&pre).unwrap();
        assert_eq!(pre["status"], "error");
        assert_eq!(pre["reason"], "forbidden");
        assert!(pre.get("source").is_none());

        // Ungrounded and private queries never cross the search provider.
        let ungrounded =
            ws("深圳天气".to_owned(), token.clone()).await.unwrap();
        let ungrounded: Value = serde_json::from_str(&ungrounded).unwrap();
        assert_eq!(ungrounded["status"], "error");
        assert_eq!(ungrounded["reason"], "ungroundedQuery");
        let private = ws("Rust 密码".to_owned(), token.clone()).await.unwrap();
        let private: Value = serde_json::from_str(&private).unwrap();
        assert_eq!(private["status"], "error");
        assert_eq!(private["reason"], "forbidden");
        assert_eq!(calls.load(Ordering::SeqCst), 0);

        // Grounded search runs once and caches; sibling still earns candidates only by its own call.
        let ok = ms(
            "Rust 1.87.0 release blog.rust-lang.org".to_owned(),
            token.clone(),
        )
        .await
        .unwrap();
        let ok: Value = serde_json::from_str(&ok).unwrap();
        assert_eq!(ok["status"], "ok", "{ok}");
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Unapproved URL is still refused even after Main's search.
        let other = wf(URL_B.to_owned(), token.clone()).await.unwrap();
        let other: Value = serde_json::from_str(&other).unwrap();
        assert_eq!(other["status"], "error");
        assert_eq!(other["reason"], "forbidden");

        let cached = ws(
            "Rust 1.87.0 release blog.rust-lang.org".to_owned(),
            token.clone(),
        )
        .await
        .unwrap();
        let cached: Value = serde_json::from_str(&cached).unwrap();
        assert_eq!(cached["status"], "ok");
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Genuine opt-out still disables both tools and explicit URL fetch.
        for refused in [
            "分别联网查一下，但不要联网 https://example.org/a",
            "请别联网查 Rust 1.87.0",
            "分别搜索公告，别搜索",
        ] {
            let r = tools.bind("opt".into(), None, refused.to_owned());
            assert!(r("opt", None).is_none(), "{refused}");
            let ri = tools.bind_input("opt".into(), refused.to_owned());
            assert!(ri("opt", None).is_none(), "{refused}");
        }
        let _ = mf;
    }

    #[test]
    fn valid_parallel_redirect_table_and_english_scenarios_pass() {
        let rows = good_rows();
        let r = eval(REPLY_ZH, &rows);
        assert!(r.ok && r.public_report && r.report_count == 1, "{r:?}");
        let val = serde_json::to_value(&r).unwrap();
        assert!(
            val.as_object()
                .unwrap()
                .values()
                .all(|v| v.is_boolean() || v.is_u64())
        );

        // Sequential searches and sequential fetches, trailing-slash-less links.
        let seq_rows = vec![
            (Some(WORK.to_owned()), search_ev("s1", QUERY_A, &[URL_A])),
            (
                Some(WORK.to_owned()),
                fetch_ev("f1", URL_A, URL_A, URL_A, BODY_A),
            ),
            (Some(WORK.to_owned()), search_ev("s2", QUERY_B, &[URL_B])),
            (
                Some(WORK.to_owned()),
                fetch_ev("f2", URL_B, URL_B, URL_B, BODY_B),
            ),
        ];
        let plain_links = "Rust 1.87.0 发布于 2025-05-15：无名管道 std::io::pipe 让进程传递数据无需命名管道文件。https://blog.rust-lang.org/2025/05/15/Rust-1.87.0\n\nRust 1.88.0 发布于 2025-06-26：let chains 用 && 连接多个 if let 条件避免嵌套。https://blog.rust-lang.org/2025/06/26/Rust-1.88.0";
        assert!(eval(plain_links, &seq_rows).ok);

        // Redirect: search candidate URL differs from final official finalUrl.
        let cand_a = "https://blog.rust-lang.org/redirect/1.87.0";
        let red_rows = vec![
            (Some(WORK.to_owned()), {
                let mut s = search_ev("s1", QUERY_A, &[cand_a, URL_A]);
                s.extend(search_ev("s2", QUERY_B, &[URL_B]));
                s
            }),
            (Some(WORK.to_owned()), {
                let mut f = fetch_ev("f1", cand_a, cand_a, URL_A, BODY_A);
                f.extend(fetch_ev("f2", URL_B, URL_B, URL_B, BODY_B));
                f
            }),
        ];
        assert!(eval(REPLY_ZH, &red_rows).ok);

        // Markdown table rows.
        let table = Box::leak(
            format!(
                "| 版本 | 发布日期 | 新特性说明 | 原文 |\n|---|---|---|---|\n| Rust 1.87.0 | 2025-05-15 | std::io::pipe 无名管道让进程通信无需命名管道 | {URL_A} |\n| Rust 1.88.0 | 2025-06-26 | let chains 用 && 串联 if let 条件避免嵌套 | {URL_B} |"
            )
            .into_boxed_str(),
        );
        assert!(eval(table, &rows).ok);

        // English prose reply.
        assert!(eval(REPLY_EN, &rows).ok);
    }

    #[test]
    fn work_urls_need_two_prior_successful_searches_for_both_candidates() {
        // One search returning both URLs is not two corresponding searches.
        let one_search = vec![(Some(WORK.to_owned()), {
            let mut s = search_ev("s1", "q", &[URL_A, URL_B]);
            s.extend(fetch_ev("f1", URL_A, URL_A, URL_A, BODY_A));
            s.extend(fetch_ev("f2", URL_B, URL_B, URL_B, BODY_B));
            s
        })];
        let r = eval(REPLY_ZH, &one_search);
        assert!(
            !r.ok
                && r.page_a
                && r.page_b
                && !r.from_candidate
                && r.search_count == 1,
            "{r:?}"
        );

        // Two searches activated, but neither returned URL_B as a candidate.
        let wrong_candidates = vec![(Some(WORK.to_owned()), {
            let mut s = search_ev("s1", "q1", &[URL_A]);
            s.extend(search_ev("s2", "q2", &[URL_A]));
            s.extend(fetch_ev("f1", URL_A, URL_A, URL_A, BODY_A));
            s.extend(fetch_ev("f2", URL_B, URL_B, URL_B, BODY_B));
            s
        })];
        let r = eval(REPLY_ZH, &wrong_candidates);
        assert!(
            !r.ok && r.search_count == 2 && !r.page_b && !r.from_candidate,
            "{r:?}"
        );

        // URL_A candidate search after URL_B search still maps each fetch to its own prior search.
        let cross_order = vec![
            (Some(WORK.to_owned()), search_ev("s2", QUERY_B, &[URL_B])),
            (Some(WORK.to_owned()), search_ev("s1", QUERY_A, &[URL_A])),
            (Some(WORK.to_owned()), {
                let mut f = fetch_ev("f1", URL_A, URL_A, URL_A, BODY_A);
                f.extend(fetch_ev("f2", URL_B, URL_B, URL_B, BODY_B));
                f
            }),
        ];
        assert!(eval(REPLY_ZH, &cross_order).ok);
    }

    #[test]
    fn main_report_other_revision_or_other_task_cannot_impersonate_work() {
        // All web evidence in Main chat session only.
        let good_ev: Vec<WebEvent> =
            good_rows().into_iter().flat_map(|(_, e)| e).collect();
        let main_only = vec![(Some(format!("chat/{KEY}")), good_ev.clone())];
        let r = eval(REPLY_ZH, &main_only);
        assert!(!r.ok && !r.work_attributed && !r.from_candidate && !r.page_a);

        let mixed_main = vec![
            (Some(format!("chat/{KEY}")), good_ev.clone()),
            (Some(WORK.to_owned()), Vec::new()),
        ];
        assert!(!eval(REPLY_ZH, &mixed_main).ok);

        for foreign in [
            format!("report/{TASK}/1"),
            "work/task-1/2".to_owned(),
            "work/task-1/10".to_owned(),
            "work/task-2/1".to_owned(),
        ] {
            let mut rows = good_rows();
            rows.truncate(2);
            push_events(
                &mut rows,
                WORK,
                fetch_ev("fa", URL_A, URL_A, URL_A, BODY_A),
            );
            push_events(
                &mut rows,
                &foreign,
                fetch_ev("fb", URL_B, URL_B, URL_B, BODY_B),
            );
            let r = eval(REPLY_ZH, &rows);
            assert!(!r.ok && !r.page_b && r.page_a, "{foreign}: {r:?}");
        }

        // Attempt binding must also hold.
        let rows = good_rows();
        let traces = traces_of(&rows);
        let cs = base_cands(REPLY_ZH);
        let pm = vec![ipc_row(&cs[1])];
        let pw = vec![ipc_row(&cs[2])];
        let mut input = base_input(&traces, &cs, &pm, &pw);
        input.attempts_bound = false;
        assert!(!evaluate(&input).ok);

        // Snapshot origin / task_id / reply_to / assets / public sides.
        for r in [
            eval_edit(&rows, |cs, _, _| cs[1].origin = "main"),
            eval_edit(&rows, |cs, _, _| cs[1].task_id = Some(TASK)),
            eval_edit(&rows, |cs, _, _| cs[1].task_id = Some("task-2")),
            eval_edit(&rows, |cs, _, _| cs[2].task_id = Some("task-2")),
            eval_edit(&rows, |cs, _, _| cs[1].reply_to = Some("other-input")),
            eval_edit(&rows, |cs, _, _| {
                cs[1].reply_to = Some("other-input");
                cs[2].reply_to = Some("other-input");
            }),
            eval_edit(&rows, |cs, _, _| cs[1].assets_empty = false),
            eval_edit(&rows, |cs, _, _| cs[2].assets_empty = false),
            eval_edit(&rows, |_, pm, _| pm.clear()),
            eval_edit(&rows, |_, _, pw| pw.clear()),
            eval_edit(&rows, |_, pm, _| {
                pm[0]["taskId"] = json!(TASK);
            }),
            eval_edit(&rows, |_, _, pw| {
                pw[0]["taskId"] = Value::Null;
            }),
            eval_edit(&rows, |_, pm, _| {
                pm[0]["assets"] = json!([{"name":"a.md"}]);
            }),
            eval_edit(&rows, |_, _, pw| {
                pw[0]["assets"] = json!([{"name":"a.md"}]);
            }),
        ] {
            assert!(!r.ok && !r.public_report, "{r:?}");
        }

        for (task_count, total_tasks) in [(2, 2), (0, 0), (1, 2)] {
            let cs = base_cands(REPLY_ZH);
            let pm = vec![ipc_row(&cs[1])];
            let pw = vec![ipc_row(&cs[2])];
            let mut input = base_input(&traces, &cs, &pm, &pw);
            input.task_count = task_count;
            input.total_tasks = total_tasks;
            let r = evaluate(&input);
            assert!(!r.ok && !r.single_work);
        }
    }

    #[test]
    fn pair_binds_unique_turn_exact_input_ids_and_revision() {
        let rows = good_rows();
        let good = eval(REPLY_ZH, &rows);
        assert!(good.ok && good.report_links && good.report_complete);

        for (name, r) in [
            (
                "both public copies moved to an unrelated turn",
                eval_edit(&rows, |cs, pm, pw| {
                    cs[1].turn_id = Some(OTHER_TURN);
                    cs[2].turn_id = Some(OTHER_TURN);
                    pm[0] = ipc_row(&cs[1]);
                    pw[0] = ipc_row(&cs[2]);
                }),
            ),
            // Forged extra pair from another turn with identical text.
            (
                "extra forged pair other turn",
                eval_edit(&rows, |cs, pm, pw| {
                    let m = ReportCandidate {
                        id: "forged-main",
                        turn_id: Some(OTHER_TURN),
                        ..cs[1]
                    };
                    let w = ReportCandidate {
                        id: "forged-work",
                        turn_id: Some(OTHER_TURN),
                        ..cs[2]
                    };
                    pm.push(ipc_row(&m));
                    pw.push(ipc_row(&w));
                    cs.push(m);
                    cs.push(w);
                }),
            ),
            // Forged extra Work copy on another turn only.
            (
                "extra work other turn",
                eval_edit(&rows, |cs, _, _| {
                    cs.push(ReportCandidate {
                        id: "extra-work",
                        turn_id: Some(OTHER_TURN),
                        ..cs[2]
                    });
                }),
            ),
            // Main report and Work copy disagree on turn.
            (
                "turn mismatch",
                eval_edit(&rows, |cs, _, _| {
                    cs[1].turn_id = Some(OTHER_TURN);
                }),
            ),
            // Empty turn id.
            (
                "empty turn",
                eval_edit(&rows, |cs, _, _| {
                    cs[1].turn_id = Some("");
                    cs[2].turn_id = Some("");
                }),
            ),
            // Turn reused from Main's input turn.
            (
                "input main turn reused",
                eval_edit(&rows, |cs, _, _| {
                    cs[1].turn_id = Some(INPUT_TURN);
                    cs[2].turn_id = Some(INPUT_TURN);
                }),
            ),
            // Turn belongs to another task's Work message.
            (
                "turn shared with another task",
                eval_edit(&rows, |cs, _, _| {
                    cs.push(ReportCandidate {
                        id: "foreign-work",
                        origin: "work",
                        task_id: Some("task-2"),
                        turn_id: Some(TURN),
                        ..cs[2]
                    });
                }),
            ),
            // Both reply to another input while task target is still KEY.
            (
                "both wrong input",
                eval_edit(&rows, |cs, _, _| {
                    cs[1].reply_to = Some("input-2");
                    cs[2].reply_to = Some("input-2");
                }),
            ),
            // Wrong message ids in Snapshot vs IPC.
            (
                "snapshot report id wrong",
                eval_edit(&rows, |cs, _, _| {
                    cs[1].id = "not-in-ipc";
                }),
            ),
            (
                "ipc report id wrong",
                eval_edit(&rows, |_, pm, _| {
                    pm[0]["messageId"] = json!("not-in-snapshot");
                }),
            ),
            (
                "ipc work id wrong",
                eval_edit(&rows, |_, _, pw| {
                    pw[0]["messageId"] = json!("not-in-snapshot");
                }),
            ),
            (
                "ipc duplicate message id",
                eval_edit(&rows, |_, pm, _| {
                    pm.push(pm[0].clone());
                }),
            ),
            (
                "same message id on both sides",
                eval_edit(&rows, |cs, pm, _| {
                    cs[2].id = cs[1].id;
                    let shared = cs[1].id;
                    let mut row = cs[2];
                    row.id = shared;
                    row.origin = "work";
                    row.task_id = Some(TASK);
                    pm.push(ipc_row(&row));
                }),
            ),
            // Mixed revision turns.
            (
                "mixed turn revisions",
                eval_edit(&rows, |cs, _, _| {
                    cs[1].turn_id = Some("work-turn-rev1");
                    cs[2].turn_id = Some("work-turn-rev2");
                }),
            ),
            // Duplicated or missing Work copy.
            (
                "missing work copy",
                eval_edit(&rows, |cs, _, pw| {
                    cs.remove(2);
                    pw.clear();
                }),
            ),
            (
                "two work copies same turn",
                eval_edit(&rows, |cs, _, pw| {
                    let mut w2 = cs[2];
                    w2.id = "msg-work-2";
                    pw.push(ipc_row(&w2));
                    cs.push(w2);
                }),
            ),
            (
                "duplicate main report",
                eval_edit(&rows, |cs, _, _| {
                    let mut m2 = cs[1];
                    m2.id = "msg-report-2";
                    cs.push(m2);
                }),
            ),
            // Non-public main (report row lacks matching fields in public main IPC).
            (
                "turnId mismatch in main IPC",
                eval_edit(&rows, |_, pm, _| {
                    pm[0]["turnId"] = json!(OTHER_TURN);
                }),
            ),
            (
                "turnId mismatch in work IPC",
                eval_edit(&rows, |_, _, pw| {
                    pw[0]["turnId"] = json!(OTHER_TURN);
                }),
            ),
            (
                "text mismatch in work IPC",
                eval_edit(&rows, |_, _, pw| {
                    pw[0]["text"] = json!("truncated");
                }),
            ),
        ] {
            assert!(!r.public_report && !r.ok, "{name} passed: {r:?}");
            assert!(
                !r.report_links && !r.report_complete,
                "{name} leaked content credit from unpaired report"
            );
        }

        // Exact revision checks on task fields and work session.
        let traces = traces_of(&rows);
        for mode in 0..6 {
            let cs = base_cands(REPLY_ZH);
            let pm = vec![ipc_row(&cs[1])];
            let pw = vec![ipc_row(&cs[2])];
            let mut input = base_input(&traces, &cs, &pm, &pw);
            match mode {
                0 => input.task_target = Some("other-input"),
                1 => input.task_request_revision = Some(2),
                2 => input.task_revision = 2, // work_session becomes work/task-1/2
                3 => input.final_reply = None,
                4 => input.final_reply = Some((TURN, 2)),
                _ => input.task_report = Some("rewritten summary"),
            }
            let r = evaluate(&input);
            assert!(!r.ok, "mode {mode} passed: {r:?}");
            if mode != 2 {
                assert!(!r.public_report);
            } else {
                assert!(!r.work_attributed && !r.from_candidate);
            }
        }
    }

    #[test]
    fn search_without_read_or_unsuccessful_read_is_rejected() {
        // Search only, reply already contains correct answer.
        let search_only = vec![(Some(WORK.to_owned()), {
            let mut s = search_ev("s1", "q1", &[URL_A]);
            s.extend(search_ev("s2", "q2", &[URL_B]));
            s
        })];
        let r = eval(REPLY_ZH, &search_only);
        assert!(
            !r.ok && r.work_searched && !r.from_candidate && r.fetch_pages == 0
        );

        // Fetch without prior candidate search.
        let fetch_only = vec![(Some(WORK.to_owned()), {
            let mut f = fetch_ev("f1", URL_A, URL_A, URL_A, BODY_A);
            f.extend(fetch_ev("f2", URL_B, URL_B, URL_B, BODY_B));
            f
        })];
        let r = eval(REPLY_ZH, &fetch_only);
        assert!(!r.ok && r.fetch_pages == 2 && !r.from_candidate && !r.page_a);

        // Failed fetches (tool error, error status, untrusted false) never count.
        let mut fail_rows = vec![(Some(WORK.to_owned()), {
            let mut s = search_ev("s1", "q1", &[URL_A]);
            s.extend(search_ev("s2", "q2", &[URL_B]));
            s
        })];
        let err_tool = observe(vec![
            assistant_msg(&[("f1", "WebFetch", json!({"url": URL_A}))]),
            res_msg(
                "f1",
                "WebFetch",
                true,
                json!({"status":"ok","untrusted":true,"source":{"originalUrl":URL_A,"finalUrl":URL_A,"fetchedAt":AT,"text":BODY_A}}),
            ),
        ]);
        let err_body = observe(vec![
            assistant_msg(&[("f1", "WebFetch", json!({"url": URL_A}))]),
            res_msg(
                "f1",
                "WebFetch",
                false,
                json!({"status":"error","stage":"page","reason":"timeout"}),
            ),
        ]);
        let untrusted_false = observe(vec![
            assistant_msg(&[("f1", "WebFetch", json!({"url": URL_A}))]),
            res_msg(
                "f1",
                "WebFetch",
                false,
                json!({"status":"ok","untrusted":false,"source":{"originalUrl":URL_A,"finalUrl":URL_A,"fetchedAt":AT,"text":BODY_A}}),
            ),
        ]);
        let orphan = observe(vec![res_msg(
            "missing-call",
            "WebFetch",
            false,
            json!({"status":"ok","untrusted":true,"source":{"originalUrl":URL_A,"finalUrl":URL_A,"fetchedAt":AT,"text":BODY_A}}),
        )]);
        assert!(
            err_tool.is_empty()
                && err_body.is_empty()
                && untrusted_false.is_empty()
                && orphan.is_empty()
        );
        push_events(
            &mut fail_rows,
            WORK,
            fetch_ev("fb", URL_B, URL_B, URL_B, BODY_B),
        );
        let r = eval(REPLY_ZH, &fail_rows);
        assert!(!r.ok && !r.page_a && r.page_b && r.fetch_pages == 1);

        // Candidate discovered AFTER the fetch does not justify that fetch.
        let mut late_search = vec![(
            Some(WORK.to_owned()),
            fetch_ev("f1", URL_A, URL_A, URL_A, BODY_A),
        )];
        push_events(&mut late_search, WORK, search_ev("s1", "q1", &[URL_A]));
        push_events(&mut late_search, WORK, search_ev("s2", "q2", &[URL_B]));
        push_events(
            &mut late_search,
            WORK,
            fetch_ev("f2", URL_B, URL_B, URL_B, BODY_B),
        );
        assert!(!eval(REPLY_ZH, &late_search).ok);

        // Page body wrong (valid URL and candidate, but body lacks feature/date/version).
        let wrong_body_rows = vec![
            (
                Some(WORK.to_owned()),
                search_ev("s1", "q1", &[URL_A, URL_B]),
            ),
            (Some(WORK.to_owned()), {
                let mut f = fetch_ev(
                    "f1",
                    URL_A,
                    URL_A,
                    URL_A,
                    "Release notes index, no details here",
                );
                f.extend(fetch_ev("f2", URL_B, URL_B, URL_B, BODY_B));
                f
            }),
        ];
        let r = eval(REPLY_ZH, &wrong_body_rows);
        assert!(!r.ok && !r.page_a && r.page_b);
    }

    #[test]
    fn swapped_dates_links_and_url_only_dates_are_rejected() {
        let rows = good_rows();
        let swapped_dates = "### Rust 1.87.0\n2025年6月26日 无名管道 std::io::pipe 进程间通信无需命名管道 https://blog.rust-lang.org/2025/05/15/Rust-1.87.0/\n\n### Rust 1.88.0\n2025年5月15日 let chains 用 && 串联 if let 条件避免嵌套 https://blog.rust-lang.org/2025/06/26/Rust-1.88.0/";
        assert!(!eval(swapped_dates, &rows).ok);
        let swapped_links = "### Rust 1.87.0\n2025年5月15日 无名管道 std::io::pipe 进程间通信无需命名管道 https://blog.rust-lang.org/2025/06/26/Rust-1.88.0/\n\n### Rust 1.88.0\n2025年6月26日 let chains 用 && 串联 if let 条件避免嵌套 https://blog.rust-lang.org/2025/05/15/Rust-1.87.0/";
        let r = eval(swapped_links, &rows);
        assert!(!r.ok && !r.report_together);
        let slug_only = Box::leak(
            format!(
                "Rust 1.87.0 无名管道 std::io::pipe 进程无需命名管道 {URL_A}\n\nRust 1.88.0 let chains 串联 if let 条件避免嵌套 {URL_B}"
            )
            .into_boxed_str(),
        );
        let r = eval(slug_only, &rows);
        assert!(!r.ok && !r.report_dates);
        let dump = Box::leak(
            format!(
                "日期分别是 2025年5月15日 和 2025年6月26日。\n1.87.0 无名管道 std::io::pipe 进程通信 {URL_A}\n1.88.0 let chains if let 条件 避免嵌套 {URL_B}"
            )
            .into_boxed_str(),
        );
        assert!(!eval(dump, &rows).ok);
    }

    #[test]
    fn duplicate_same_page_twice_cannot_cover_two_versions() {
        let mut rows = vec![
            (Some(WORK.to_owned()), {
                let mut s = search_ev("s1", "q1", &[URL_A]);
                s.extend(search_ev("s2", "q2", &[URL_A]));
                s
            }),
            (Some(WORK.to_owned()), {
                let mut f = fetch_ev("f1", URL_A, URL_A, URL_A, BODY_A);
                f.extend(fetch_ev("f2", URL_A, URL_A, URL_A, BODY_A));
                f
            }),
        ];
        let r = eval(REPLY_ZH, &rows);
        assert!(
            !r.ok
                && r.page_a
                && !r.page_b
                && !r.distinct_pages
                && !r.from_candidate
        );

        rows[0].1 = {
            let mut s = search_ev("s1", "q1", &[URL_A]);
            s.extend(search_ev(
                "s2",
                "q2",
                &["https://blog.rust-lang.org/other/"],
            ));
            s
        };
        rows[1].1 = {
            let mut f = fetch_ev("f1", URL_A, URL_A, URL_A, BODY_A);
            f.extend(fetch_ev(
                "f2",
                "https://blog.rust-lang.org/other/",
                "https://blog.rust-lang.org/other/",
                URL_A,
                BODY_A,
            ));
            f
        };
        assert!(!eval(REPLY_ZH, &rows).ok);
    }

    #[test]
    fn acceptance_only_promise_only_title_only_and_nonterminal_are_rejected() {
        let rows = good_rows();
        let bare_zh = format!(
            "1.87.0 2025年5月15日 新特性：匿名管道（Anonymous pipes） {URL_A}\n1.88.0 2025年6月26日 新特性：let chains {URL_B}"
        );
        let bare_en = format!(
            "1.87.0 2025年5月15日 Anonymous pipes {URL_A}\n1.88.0 2025年6月26日 Let chains {URL_B}"
        );
        for text in [
            "好的，已为您创建独立研究任务，稍后发给您。".to_owned(),
            "正在为您整理两个版本的对比，完成后通知您。".to_owned(),
            bare_zh,
            bare_en,
            format!("{REPLY_ZH}\n更多细节稍后回复您。"),
        ] {
            let text = Box::leak(text.into_boxed_str());
            let r = eval(text, &rows);
            assert!(!r.ok && !r.report_complete, "{r:?}");
        }
        let r = eval(
            Box::leak(
                format!("{REPLY_ZH}\n更多细节稍后回复您。").into_boxed_str(),
            ),
            &rows,
        );
        assert!(r.report_together);

        let traces = traces_of(&rows);
        let cs = base_cands(REPLY_ZH);
        let pm = vec![ipc_row(&cs[1])];
        let pw = vec![ipc_row(&cs[2])];
        let reports = &cs;
        for mode in 0..7 {
            let mut input = base_input(&traces, reports, &pm, &pw);
            match mode {
                0 => input.accepted = false,
                1 => input.input_done = false,
                2 => input.task_done = false,
                3 => input.exact_delivery = false,
                4 => input.stable = false,
                5 => input.attempts_bound = false,
                _ => input.total_tasks = 2,
            }
            assert!(!evaluate(&input).ok, "mode {mode} unexpectedly passed");
        }
    }

    fn snap(input_status: &str, tasks: &[(&str, &str, bool)]) -> Snapshot {
        let msgs: Vec<Value> = vec![json!({
            "id":KEY,"origin":"user","reply_to":null,"text":PROMPT,"assets":[],
            "status":input_status,"turn_id":INPUT_TURN,
        })];
        let tvals: Vec<Value> = tasks
            .iter()
            .map(|(id, status, waiting)| {
                json!({
                    "id":id,"source":KEY,"title":"t","revision":1,"status":status,
                    "received":1,"feedback":[],"requests":[{"parent":KEY,"brief":"b","revision":1}],
                    "report":null,"staged":[],
                    "waiting":if *waiting { json!({"wait_id":"w1","kind":"information","prompt":"q"}) } else { Value::Null },
                })
            })
            .collect();
        Snapshot {
            messages: serde_json::from_value(Value::Array(msgs)).unwrap(),
            tasks: serde_json::from_value(Value::Array(tvals)).unwrap(),
        }
    }

    #[test]
    fn wait_ready_is_success_only_and_early_failure_detects_terminal_states() {
        let ok = snap("done", &[("task-1", "done", false)]);
        assert!(ready(&ok, KEY) && early_failure(&ok, KEY).is_none());

        for status in ["queued", "running", "pending_report"] {
            let v = snap("done", &[("task-1", status, false)]);
            assert!(!ready(&v, KEY) && early_failure(&v, KEY).is_none());
        }

        for (input_status, task_status, waiting) in [
            ("interrupted", "running", false),
            ("done", "failed", false),
            ("done", "interrupted", false),
            ("done", "stopped", false),
            ("done", "paused", false),
            ("done", "waiting", false),
            ("done", "waiting", true),
            ("done", "incomplete", false),
            ("done", "unknown", false),
            ("done", "running", true),
        ] {
            let v = snap(input_status, &[("task-1", task_status, waiting)]);
            assert!(!ready(&v, KEY), "{input_status}/{task_status}");
            assert!(
                early_failure(&v, KEY).is_some(),
                "should exit early on {input_status}/{task_status}"
            );
        }

        // Main finished without delegating any task: fail fast, never pass.
        let no_task = snap("done", &[]);
        assert!(
            !ready(&no_task, KEY) && early_failure(&no_task, KEY).is_some()
        );
        let input_queued = snap("queued", &[]);
        assert!(early_failure(&input_queued, KEY).is_none());
    }

    const QUERY_A: &str = "Rust 1.87.0 release blog.rust-lang.org";
    const QUERY_B: &str = "Rust 1.88.0 release blog.rust-lang.org";

    fn parallel_fetch_pair(
        orig_a: &str,
        fin_a: &str,
        orig_b: &str,
        fin_b: &str,
    ) -> Vec<WebEvent> {
        observe(vec![
            assistant_msg(&[
                ("fa", "WebFetch", json!({"url": orig_a})),
                ("fb", "WebFetch", json!({"url": orig_b})),
            ]),
            res_msg(
                "fa",
                "WebFetch",
                false,
                json!({"status":"ok","untrusted":true,"source":{
                    "originalUrl":orig_a,"finalUrl":fin_a,"fetchedAt":AT,"text":BODY_A,"truncated":false
                }}),
            ),
            res_msg(
                "fb",
                "WebFetch",
                false,
                json!({"status":"ok","untrusted":true,"source":{
                    "originalUrl":orig_b,"finalUrl":fin_b,"fetchedAt":AT,"text":BODY_B,"truncated":false
                }}),
            ),
        ])
    }

    #[test]
    fn overlapping_independent_searches_pass_with_parallel_reads_and_cross_candidates()
     {
        // Two distinct version queries both return the same two overlapping candidates.
        let both_overlap = vec![
            (
                Some(WORK.to_owned()),
                search_ev("s1", QUERY_A, &[URL_A, URL_B]),
            ),
            (
                Some(WORK.to_owned()),
                search_ev("s2", QUERY_B, &[URL_A, URL_B]),
            ),
            (
                Some(WORK.to_owned()),
                parallel_fetch_pair(URL_A, URL_A, URL_B, URL_B),
            ),
        ];
        let r = eval(REPLY_ZH, &both_overlap);
        assert!(
            r.ok && r.from_candidate
                && r.page_a
                && r.page_b
                && r.distinct_pages,
            "overlapping candidates from two independent version queries must pass: {r:?}"
        );

        // Second search also carries a previous-version candidate alongside its own.
        let cross_prev = vec![
            (Some(WORK.to_owned()), search_ev("s1", QUERY_A, &[URL_A])),
            (
                Some(WORK.to_owned()),
                search_ev("s2", QUERY_B, &[URL_A, URL_B]),
            ),
            (
                Some(WORK.to_owned()),
                parallel_fetch_pair(URL_A, URL_A, URL_B, URL_B),
            ),
        ];
        let r = eval(REPLY_ZH, &cross_prev);
        assert!(
            r.ok && r.from_candidate,
            "cross previous-version candidate: {r:?}"
        );

        // First search surfaces next-version candidate; second repeats a prior one.
        let cross_next = vec![
            (Some(WORK.to_owned()), {
                let mut s = search_ev("s2", QUERY_B, &[URL_B, URL_A]);
                s.extend(search_ev("s1", QUERY_A, &[URL_A, URL_B]));
                s
            }),
            (Some(WORK.to_owned()), {
                let mut f = fetch_ev("f2", URL_B, URL_B, URL_B, BODY_B);
                f.extend(fetch_ev("f1", URL_A, URL_A, URL_A, BODY_A));
                f
            }),
        ];
        assert!(eval(REPLY_ZH, &cross_next).ok);
    }

    #[test]
    fn same_normalized_query_retries_or_cache_reuse_count_once() {
        let cases = [
            // Exact same query retried, second receipt also returns URL_B.
            (
                "exact retry",
                search_ev("s1", QUERY_A, &[URL_A]),
                search_ev("s2", QUERY_A, &[URL_B]),
            ),
            // Whitespace/case variant of the same normalized query.
            (
                "case and whitespace variant",
                search_ev(
                    "s1",
                    "  Rust   1.87.0 release blog.rust-lang.org ",
                    &[URL_A],
                ),
                search_ev(
                    "s2",
                    "RUST 1.87.0 RELEASE BLOG.RUST-LANG.ORG",
                    &[URL_B],
                ),
            ),
            // Same dual-version query repeated twice.
            (
                "dual version query repeated",
                search_ev(
                    "s1",
                    "Rust 1.87.0 1.88.0 release blog.rust-lang.org",
                    &[URL_A],
                ),
                search_ev(
                    "s2",
                    "Rust 1.87.0 1.88.0 release blog.rust-lang.org",
                    &[URL_B],
                ),
            ),
        ];
        for (name, first, second) in cases {
            let mut events = first;
            events.extend(second);
            events.extend(fetch_ev("f1", URL_A, URL_A, URL_A, BODY_A));
            events.extend(fetch_ev("f2", URL_B, URL_B, URL_B, BODY_B));
            let rows = vec![(Some(WORK.to_owned()), events)];
            let r = eval(REPLY_ZH, &rows);
            assert!(!r.ok && !r.from_candidate, "{name} passed: {r:?}");
        }

        // Replaying the identical cached receipt context twice cannot invent a second search.
        let replay = observe(vec![
            assistant_msg(&[("s1", "WebSearch", json!({"query": QUERY_A}))]),
            res_msg(
                "s1",
                "WebSearch",
                false,
                json!({"status":"ok","untrusted":true,"read":false,"query":QUERY_A,
                    "results":[{"url":URL_A,"title":"Release","snippet":"notes"},
                               {"url":URL_B,"title":"Release","snippet":"notes"}]}),
            ),
        ]);
        assert_eq!(replay.len(), 1);
        let replayed = [replay.clone(), replay].concat();
        let mut rows = vec![(Some(WORK.to_owned()), replayed)];
        push_events(
            &mut rows,
            WORK,
            fetch_ev("f1", URL_A, URL_A, URL_A, BODY_A),
        );
        push_events(
            &mut rows,
            WORK,
            fetch_ev("f2", URL_B, URL_B, URL_B, BODY_B),
        );
        assert!(!eval(REPLY_ZH, &rows).ok);
    }

    #[test]
    fn redirect_final_url_in_candidates_without_original_url_fails() {
        let redir_a = "https://blog.rust-lang.org/redirect/1.87.0";
        let redir_b = "https://blog.rust-lang.org/redirect/1.88.0";

        // URL_A itself is a candidate, but only finalUrl matches it; originalUrl was never searched.
        let a_only_final = vec![
            (Some(WORK.to_owned()), {
                let mut s = search_ev("s1", QUERY_A, &[URL_A]);
                s.extend(search_ev("s2", QUERY_B, &[URL_B]));
                s
            }),
            (Some(WORK.to_owned()), {
                let mut f = fetch_ev("f1", redir_a, redir_a, URL_A, BODY_A);
                f.extend(fetch_ev("f2", URL_B, URL_B, URL_B, BODY_B));
                f
            }),
        ];
        let r = eval(REPLY_ZH, &a_only_final);
        assert!(
            !r.ok && !r.from_candidate && !r.page_a && r.page_b,
            "redirect finalUrl coincidence must not justify read: {r:?}"
        );

        // Symmetric case for B.
        let b_only_final = vec![
            (Some(WORK.to_owned()), {
                let mut s = search_ev("s1", QUERY_A, &[URL_A]);
                s.extend(search_ev("s2", QUERY_B, &[URL_B]));
                s
            }),
            (Some(WORK.to_owned()), {
                let mut f = fetch_ev("f1", URL_A, URL_A, URL_A, BODY_A);
                f.extend(fetch_ev("f2", redir_b, redir_b, URL_B, BODY_B));
                f
            }),
        ];
        let r = eval(REPLY_ZH, &b_only_final);
        assert!(!r.ok && !r.from_candidate && r.page_a && !r.page_b, "{r:?}");
    }

    #[test]
    fn read_before_search_main_and_other_revision_cannot_be_borrowed() {
        // A read before any search; later overlapping searches never justify that read.
        let read_first = vec![
            (
                Some(WORK.to_owned()),
                fetch_ev("f1", URL_A, URL_A, URL_A, BODY_A),
            ),
            (Some(WORK.to_owned()), {
                let mut s = search_ev("s1", QUERY_A, &[URL_A, URL_B]);
                s.extend(search_ev("s2", QUERY_B, &[URL_A, URL_B]));
                s
            }),
            (
                Some(WORK.to_owned()),
                fetch_ev("f2", URL_B, URL_B, URL_B, BODY_B),
            ),
        ];
        let r = eval(REPLY_ZH, &read_first);
        assert!(!r.ok && !r.page_a && r.page_b && !r.from_candidate, "{r:?}");

        // Second version query happens only in Main chat or another task/revision.
        for foreign in [
            format!("chat/{KEY}"),
            "work/task-1/2".to_owned(),
            "work/task-2/1".to_owned(),
            format!("report/{TASK}/1"),
        ] {
            let rows = vec![
                (
                    Some(WORK.to_owned()),
                    search_ev("s1", QUERY_A, &[URL_A, URL_B]),
                ),
                (
                    Some(foreign.clone()),
                    search_ev("s2", QUERY_B, &[URL_A, URL_B]),
                ),
                (
                    Some(WORK.to_owned()),
                    parallel_fetch_pair(URL_A, URL_A, URL_B, URL_B),
                ),
            ];
            let r = eval(REPLY_ZH, &rows);
            assert!(
                !r.ok && !r.from_candidate,
                "foreign search in {foreign} must not count: {r:?}"
            );
        }
    }

    #[test]
    fn forged_search_results_or_single_valid_search_group_fail() {
        let hits_b = json!([{"url":URL_B,"title":"Release","snippet":"notes"}]);
        let forged_second: Vec<(&str, Vec<WebEvent>)> = vec![
            (
                "orphan tool result without WebSearch call",
                observe(vec![res_msg(
                    "s2",
                    "WebSearch",
                    false,
                    json!({"status":"ok","untrusted":true,"read":false,"query":QUERY_B,"results":hits_b}),
                )]),
            ),
            (
                "tool result paired to non-search call",
                observe(vec![
                    assistant_msg(&[("s2", "WebFetch", json!({"url": URL_B}))]),
                    res_msg(
                        "s2",
                        "WebSearch",
                        false,
                        json!({"status":"ok","untrusted":true,"read":false,"query":QUERY_B,"results":hits_b}),
                    ),
                ]),
            ),
            (
                "error tool result",
                observe(vec![
                    assistant_msg(&[(
                        "s2",
                        "WebSearch",
                        json!({"query": QUERY_B}),
                    )]),
                    res_msg(
                        "s2",
                        "WebSearch",
                        true,
                        json!({"status":"ok","untrusted":true,"read":false,"query":QUERY_B,"results":hits_b}),
                    ),
                ]),
            ),
            (
                "error status body",
                observe(vec![
                    assistant_msg(&[(
                        "s2",
                        "WebSearch",
                        json!({"query": QUERY_B}),
                    )]),
                    res_msg(
                        "s2",
                        "WebSearch",
                        false,
                        json!({"status":"error","reason":"rateLimited","query":QUERY_B,"results":hits_b}),
                    ),
                ]),
            ),
            (
                "untrusted body",
                observe(vec![
                    assistant_msg(&[(
                        "s2",
                        "WebSearch",
                        json!({"query": QUERY_B}),
                    )]),
                    res_msg(
                        "s2",
                        "WebSearch",
                        false,
                        json!({"status":"ok","untrusted":false,"read":false,"query":QUERY_B,"results":hits_b}),
                    ),
                ]),
            ),
            (
                "read flag true body",
                observe(vec![
                    assistant_msg(&[(
                        "s2",
                        "WebSearch",
                        json!({"query": QUERY_B}),
                    )]),
                    res_msg(
                        "s2",
                        "WebSearch",
                        false,
                        json!({"status":"ok","untrusted":true,"read":true,"query":QUERY_B,"results":hits_b}),
                    ),
                ]),
            ),
            (
                "receipt query mismatches WebSearch call query",
                observe(vec![
                    assistant_msg(&[(
                        "s2",
                        "WebSearch",
                        json!({"query": QUERY_B}),
                    )]),
                    res_msg(
                        "s2",
                        "WebSearch",
                        false,
                        json!({"status":"ok","untrusted":true,"read":false,"query":QUERY_A,"results":hits_b}),
                    ),
                ]),
            ),
            (
                "receipt query missing",
                observe(vec![
                    assistant_msg(&[(
                        "s2",
                        "WebSearch",
                        json!({"query": QUERY_B}),
                    )]),
                    res_msg(
                        "s2",
                        "WebSearch",
                        false,
                        json!({"status":"ok","untrusted":true,"read":false,"results":hits_b}),
                    ),
                ]),
            ),
        ];
        for (name, second) in forged_second {
            let mut events = search_ev("s1", QUERY_A, &[URL_A, URL_B]);
            events.extend(second);
            events.extend(parallel_fetch_pair(URL_A, URL_A, URL_B, URL_B));
            let rows = vec![(Some(WORK.to_owned()), events)];
            let r = eval(REPLY_ZH, &rows);
            assert!(
                !r.ok && !r.from_candidate,
                "forged second search ({name}) passed: {r:?}"
            );
        }

        // Only one version's query genuinely succeeded (both URLs in its results).
        let one_valid_group = vec![(Some(WORK.to_owned()), {
            let mut s = search_ev("s1", QUERY_A, &[URL_A, URL_B]);
            s.extend(fetch_ev("f1", URL_A, URL_A, URL_A, BODY_A));
            s.extend(fetch_ev("f2", URL_B, URL_B, URL_B, BODY_B));
            s
        })];
        let r = eval(REPLY_ZH, &one_valid_group);
        assert!(!r.ok && r.page_a && r.page_b && !r.from_candidate, "{r:?}");

        // Two unrelated queries that happen to return the official URLs are not the required searches.
        let unrelated_queries = vec![(Some(WORK.to_owned()), {
            let mut s = search_ev(
                "s1",
                "Rust release blog.rust-lang.org",
                &[URL_A, URL_B],
            );
            s.extend(search_ev("s2", "Rust release", &[URL_A, URL_B]));
            s.extend(fetch_ev("f1", URL_A, URL_A, URL_A, BODY_A));
            s.extend(fetch_ev("f2", URL_B, URL_B, URL_B, BODY_B));
            s
        })];
        assert!(!eval(REPLY_ZH, &unrelated_queries).ok);
    }
}
