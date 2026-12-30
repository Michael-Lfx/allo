//! Paid opt-in check. No provider responses, search snippets or user text in logs.
use super::*;
use flowy_http::safe_http::Url;
use serde::Serialize;

const QUERY: &str = "Rust 1.87.0 release blog.rust-lang.org";
const URL: &str = "https://blog.rust-lang.org/2025/05/15/Rust-1.87.0/";
// Armed only by `track`, which runs solely in the network scenario. Keeps the
// extra redacted fields off other acceptance scenarios sharing `call_shape`.
static NETWORK_ACTIVE: AtomicBool = AtomicBool::new(false);

pub(super) fn track(
    ipc: &mut PaIpc,
) -> Check<Arc<std::sync::atomic::AtomicBool>> {
    let ws = &mut Arc::get_mut(&mut ipc.gate)
        .ok_or("startup already running")?
        .workspace;
    let discover = ws.web_search.take().ok_or("search unavailable")?;
    let observed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let sent = observed.clone();
    ws.web_search = Some(Arc::new(move |topic| {
        if topic != QUERY
            || sent.swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            return Box::pin(async {
                Err(crate::web_tools::WebError::Forbidden)
            });
        }
        println!("live_discovery {}", json!({"anonymous":true,"exact":true}));
        discover(topic)
    }));
    NETWORK_ACTIVE.store(true, Ordering::SeqCst);
    Ok(observed)
}

pub(super) fn observe(turn: &str, context: &Context) -> Option<bool> {
    let mut found = false;
    let mut verified = false;
    let with_diag = NETWORK_ACTIVE.load(Ordering::SeqCst);
    for (idx, msg) in context
        .messages
        .iter()
        .enumerate()
        .rev()
        .take_while(|(_, msg)| matches!(msg, rpi_ai::Message::ToolResult(_)))
    {
        let rpi_ai::Message::ToolResult(result) = msg else {
            continue;
        };
        if result.tool_name != "WebFetch" {
            continue;
        }
        found = true;
        let facts = live_web_facts(turn, context, idx, with_diag);
        println!("live_web {facts}");
        if ["untrusted", "official", "body", "publication", "dated"]
            .iter()
            .all(|k| facts[*k] == true)
        {
            verified = true;
        }
    }
    found.then_some(verified)
}

// Booleans, counts-free closed enums and a whitelist-only reason. Never holds
// URLs, tool arguments, page text, guidance or dynamic reason strings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum FetchErrorKind {
    Ok,
    Page,
    Tool,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct FetchDiag {
    matched_request: bool,
    search_has_url: bool,
    search_has_host: bool,
    req_in_candidates: bool,
    req_is_url: bool,
    req_slash_or_case: bool,
    req_same_host: bool,
    error_kind: FetchErrorKind,
    reason: &'static str,
}

fn whitelist_reason(body: &Value) -> &'static str {
    // Must stay in sync with the camelCase names of `crate::web_tools::WebError`.
    match body["reason"].as_str() {
        Some("invalidInput") => "invalidInput",
        Some("forbidden") => "forbidden",
        Some("unavailable") => "unavailable",
        Some("rateLimited") => "rateLimited",
        Some("accessRequired") => "accessRequired",
        Some("unreachable") => "unreachable",
        Some("emptyResults") => "emptyResults",
        Some("noBody") => "noBody",
        Some("unsupported") => "unsupported",
        Some("tooLarge") => "tooLarge",
        Some("redirectLimit") => "redirectLimit",
        Some("timeout") => "timeout",
        Some("cancelled") => "cancelled",
        Some("revoked") => "revoked",
        _ => "unknown",
    }
}

fn url_host(raw: &str) -> Option<String> {
    Url::parse(raw).ok()?.host_str().map(str::to_owned)
}

fn host_is(raw: &str, host: Option<&str>) -> bool {
    let Some(host) = host else {
        return false;
    };
    url_host(raw).is_some_and(|h| h.eq_ignore_ascii_case(host))
}

fn find_call<'a>(
    context: &'a Context,
    range: std::ops::Range<usize>,
    id: &str,
    name: &str,
) -> Option<(usize, &'a rpi_ai::types::ToolCall)> {
    if id.trim().is_empty() {
        return None;
    }
    for idx in (range.start..range.end).rev() {
        let rpi_ai::Message::Assistant(assistant) = &context.messages[idx]
        else {
            continue;
        };
        for item in &assistant.content {
            if let rpi_ai::Content::ToolCall(call) = item
                && call.id == id
                && call.name == name
            {
                return Some((idx, call));
            }
        }
    }
    None
}

// Correlates one trailing WebFetch ToolResult to its exact original call inside
// the current user round, then compares against earlier successful WebSearch
// candidates from that same round. Read-only and independent of `verified`.
fn diagnose_fetch(context: &Context, result_idx: usize) -> FetchDiag {
    let upper = result_idx.min(context.messages.len());
    let round_start = context.messages[..upper]
        .iter()
        .rposition(|m| matches!(m, rpi_ai::Message::User(_)))
        .map_or(0, |i| i + 1);
    let result = context.messages.get(result_idx).and_then(|m| match m {
        rpi_ai::Message::ToolResult(r) if r.tool_name == "WebFetch" => Some(r),
        _ => None,
    });
    let req = result.and_then(|r| {
        find_call(
            context,
            round_start..result_idx.min(context.messages.len()),
            &r.tool_call_id,
            "WebFetch",
        )
    });
    let req_url = req.and_then(|(_, call)| call.arguments["url"].as_str());
    let cutoff = req.map_or(upper, |(pos, _)| pos.min(upper));
    let target_host = url_host(URL);
    let host = target_host.as_deref();
    let (mut search_has_url, mut search_has_host, mut req_in_candidates) =
        (false, false, false);
    for pos in round_start..cutoff {
        let rpi_ai::Message::ToolResult(r) = &context.messages[pos] else {
            continue;
        };
        if r.tool_name != "WebSearch"
            || r.is_error
            || find_call(
                context,
                round_start..pos,
                &r.tool_call_id,
                "WebSearch",
            )
            .is_none()
        {
            continue;
        }
        let raw = rpi_ai::Content::text_only(&r.content, "");
        let Ok(body) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        if body["status"] != "ok" {
            continue;
        }
        let Some(items) = body["results"].as_array() else {
            continue;
        };
        for item in items {
            let Some(candidate) = item["url"].as_str() else {
                continue;
            };
            search_has_url |= candidate == URL;
            search_has_host |= host_is(candidate, host);
            req_in_candidates |= req_url.is_some_and(|req| req == candidate);
        }
    }
    let req_is_url = req_url.is_some_and(|u| u == URL);
    let req_slash_or_case = req_url.is_some_and(|u| {
        !req_is_url
            && u.trim_end_matches('/')
                .eq_ignore_ascii_case(URL.trim_end_matches('/'))
    });
    let req_same_host = req_url.is_some_and(|u| host_is(u, host));
    let (error_kind, reason) = match result {
        None => (FetchErrorKind::Other, "unknown"),
        Some(r) if r.is_error => (FetchErrorKind::Tool, "unknown"),
        Some(r) => {
            let raw = rpi_ai::Content::text_only(&r.content, "");
            match serde_json::from_str::<Value>(&raw) {
                Ok(body)
                    if body["status"] == "error" && body["stage"] == "page" =>
                {
                    (FetchErrorKind::Page, whitelist_reason(&body))
                }
                Ok(body) if body["status"] == "ok" => {
                    (FetchErrorKind::Ok, "unknown")
                }
                _ => (FetchErrorKind::Other, "unknown"),
            }
        }
    };
    FetchDiag {
        matched_request: req.is_some(),
        search_has_url,
        search_has_host,
        req_in_candidates,
        req_is_url,
        req_slash_or_case,
        req_same_host,
        error_kind,
        reason,
    }
}

fn live_web_facts(
    turn: &str,
    context: &Context,
    result_idx: usize,
    with_diag: bool,
) -> Value {
    let Some(rpi_ai::Message::ToolResult(result)) =
        context.messages.get(result_idx)
    else {
        return json!({"turn":turn});
    };
    let raw = rpi_ai::Content::text_only(&result.content, "");
    let evidence = serde_json::from_str::<Value>(&raw).unwrap_or_default();
    let page = &evidence["source"];
    let body = page["text"].as_str().unwrap_or_default();
    let mut facts = json!({
        "turn":turn,
        "untrusted": !result.is_error && evidence["status"]=="ok" && evidence["untrusted"]==true,
        "official":page["finalUrl"]==URL,
        "body":body.contains("rustup update stable") && body.contains("Anonymous pipes"),
        "publication":body.contains("May 15, 2025"),
        "dated":page["fetchedAt"].as_str().is_some_and(|s|s.parse::<jiff::Timestamp>().is_ok()),
    });
    if with_diag {
        facts["diag"] = json!(diagnose_fetch(context, result_idx));
    }
    facts
}

fn facts(text: &str) -> (bool, bool, bool) {
    let link =
        text.split_once(URL.trim_end_matches('/'))
            .is_some_and(|(_, tail)| {
                let tail = tail.strip_prefix('/').unwrap_or(tail);
                tail.is_empty()
                    || tail.starts_with(|c: char| {
                        c.is_whitespace() || ")]>。，,）】".contains(c)
                    })
            });
    let normalized = text
        .replace(URL.trim_end_matches('/'), "")
        .replace([' ', '*'], "")
        .to_ascii_lowercase();
    let date = [
        "2025年5月15日",
        "2025年05月15日",
        "2025-05-15",
        "may15,2025",
    ]
    .iter()
    .any(|s| normalized.contains(s));
    let item = normalized.contains("1.87")
        && [
            "rustupupdatestable",
            "十周年",
            "10周年",
            "十年",
            "10年",
            "匿名管道",
            "anonymouspipe",
            "std::io::pipe",
            "tenyears",
        ]
        .iter()
        .any(|s| normalized.contains(s));
    (link, date, item)
}

#[test]
fn public_facts_require_a_page_a_date_and_article_detail() {
    assert_eq!(facts("Rust 1.87.0"), (false, false, false));
    assert_eq!(facts(&format!("{URL}other")), (false, false, false));
    assert_eq!(
        facts("Rust 1.87.0 2025年5月15日 匿名管道 blog.rust-lang.org"),
        (false, true, true)
    );
    assert_eq!(
        facts(&format!("2025年5月15日 匿名管道 {URL}")),
        (true, true, false)
    );
    assert_eq!(
        facts(&format!(
            "Rust 1.87.0 匿名管道 2025 年 5 月 15 日 [博客]({URL})"
        )),
        (true, true, true)
    );
}

pub(super) async fn verify() -> Check<()> {
    let w = Window::start("network", 16).await?;
    let id = uuid::Uuid::now_v7().to_string();
    let accepted = w
        .submit(&id, &format!("请联网搜索「{QUERY}」"), &[])
        .await
        .is_ok();
    let terminal = accepted
        && w.wait(240, |v| documents::terminal(v, &id))
            .await
            .is_ok_and(|s| {
                s.messages.iter().any(|m| m.id == id && m.status == "done")
                    && s.tasks
                        .iter()
                        .filter(|t| t.source == id)
                        .all(|t| t.status == "done")
            });
    let count = w.gateway.requests();
    let view = || async {
        data(
            w.ipc
                .pa_messages_get(req(
                    &w.epoch,
                    json!({"taskId":null,"cursor":null}),
                ))
                .await,
        )
    };
    let first = view().await;
    let second = view().await;
    let stable =
        first.is_ok() && first == second && count == w.gateway.requests();
    let mut source = false;
    let mut publication = false;
    let mut article = false;
    let mut together = false;
    if let Ok(reply) = first
        && let Some(rows) = reply["items"].as_array()
    {
        for row in rows.iter().filter(|m| {
            m["replyTo"] == id
                && matches!(m["origin"].as_str(), Some("main" | "report"))
        }) {
            let (link, date, details) =
                facts(row["text"].as_str().unwrap_or_default());
            source |= link;
            publication |= date;
            article |= details;
            together |= link && date && details;
        }
    }
    let queried = w
        .discovery
        .as_ref()
        .is_some_and(|sent| sent.load(std::sync::atomic::Ordering::SeqCst));
    let observed = w.gateway.0.turns.lock().is_ok_and(|turns| {
        turns
            .recent
            .iter()
            .filter_map(|r| r.outcome.as_ref()?.get("verifiedWeb"))
            .any(|v| v.as_bool() == Some(true))
    });
    let ok = accepted && terminal && stable && together && queried && observed;
    println!(
        "live_scenario {}",
        json!({"scenario":"network","ok":ok,"checks":{
            "accepted":accepted,"terminal":terminal,"source":source,"publication":publication,"article":article,"stable":stable,"together":together,
            "queried":queried,"observed":observed,
        }})
    );
    w.settle(&[id]).await?;
    ok.then_some(()).ok_or("public source not established")
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIRROR: &str = "https://mirror.example.net/post";
    const OTHER_HOST: &str =
        "https://blog.rust-lang.org/2025/05/15/other-post/";

    fn assistant_with(calls: &[(&str, &str, Value)]) -> rpi_ai::Message {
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

    fn res(id: &str, name: &str, failed: bool, body: &str) -> rpi_ai::Message {
        serde_json::from_value(json!({
            "role":"toolResult","toolCallId":id,"toolName":name,"timestamp":1,"isError":failed,
            "content":[{"type":"text","text":body}]
        }))
        .unwrap()
    }

    fn ok_search(id: &str, urls: &[&str]) -> rpi_ai::Message {
        let hits: Vec<Value> = urls
            .iter()
            .map(|u| json!({"url":u,"title":"Synthetic","snippet":"meta"}))
            .collect();
        res(
            id,
            "WebSearch",
            false,
            &json!({"status":"ok","untrusted":true,"read":false,"results":hits})
                .to_string(),
        )
    }

    fn page_err(id: &str, reason: Value) -> rpi_ai::Message {
        res(
            id,
            "WebFetch",
            false,
            &json!({"status":"error","stage":"page","reason":reason})
                .to_string(),
        )
    }

    fn ok_fetch(id: &str, url: &str) -> rpi_ai::Message {
        res(
            id,
            "WebFetch",
            false,
            &json!({"status":"ok","untrusted":true,"source":{
                "originalUrl":url,"finalUrl":url,"fetchedAt":"2026-01-01T00:00:00Z",
                "text":"May 15, 2025 rustup update stable Anonymous pipes","truncated":false
            }})
            .to_string(),
        )
    }

    fn user(text: &str) -> rpi_ai::Message {
        rpi_ai::Message::User(rpi_ai::UserMessage::new(text.to_owned(), 0))
    }

    fn pos_of(ctx: &Context, id: &str) -> usize {
        ctx.messages
            .iter()
            .rposition(|m| {
                matches!(m, rpi_ai::Message::ToolResult(r) if r.tool_call_id == id)
            })
            .expect("tool result present")
    }

    #[test]
    fn diag_distinguishes_page_and_local_tool_errors_and_whitelists_reason() {
        let timeout_ctx = Context::new(vec![
            assistant_with(&[("f1", "WebFetch", json!({"url":URL}))]),
            page_err("f1", json!("timeout")),
        ]);
        let denied_ctx = Context::new(vec![
            assistant_with(&[("f1", "WebFetch", json!({"url":URL}))]),
            res("f1", "WebFetch", true, "web access denied SECRET_LOCAL"),
        ]);
        // Original five booleans / verifiedWeb cannot tell these apart.
        assert_eq!(observe("t", &timeout_ctx), observe("t", &denied_ctx));
        let a = diagnose_fetch(&timeout_ctx, timeout_ctx.messages.len() - 1);
        let b = diagnose_fetch(&denied_ctx, denied_ctx.messages.len() - 1);
        assert_ne!(a, b);
        assert_eq!(a.error_kind, FetchErrorKind::Page);
        assert_eq!(a.reason, "timeout");
        assert_eq!(b.error_kind, FetchErrorKind::Tool);
        assert_eq!(b.reason, "unknown");
        assert!(!serde_json::to_string(&b).unwrap().contains("SECRET"));

        // An is_error tool result is a local tool failure even if its text
        // happens to embed JSON resembling a page error.
        let fake = Context::new(vec![
            assistant_with(&[("f1", "WebFetch", json!({"url":URL}))]),
            res(
                "f1",
                "WebFetch",
                true,
                &json!({"status":"error","stage":"page","reason":"forbidden"})
                    .to_string(),
            ),
        ]);
        let f = diagnose_fetch(&fake, fake.messages.len() - 1);
        assert_eq!((f.error_kind, f.reason), (FetchErrorKind::Tool, "unknown"));

        for variant in [
            crate::web_tools::WebError::InvalidInput,
            crate::web_tools::WebError::Forbidden,
            crate::web_tools::WebError::Unavailable,
            crate::web_tools::WebError::RateLimited,
            crate::web_tools::WebError::AccessRequired,
            crate::web_tools::WebError::Unreachable,
            crate::web_tools::WebError::EmptyResults,
            crate::web_tools::WebError::NoBody,
            crate::web_tools::WebError::Unsupported,
            crate::web_tools::WebError::TooLarge,
            crate::web_tools::WebError::RedirectLimit,
            crate::web_tools::WebError::Timeout,
            crate::web_tools::WebError::Cancelled,
            crate::web_tools::WebError::Revoked,
        ] {
            let v = serde_json::to_value(variant).unwrap();
            let ctx = Context::new(vec![
                assistant_with(&[("f1", "WebFetch", json!({"url":URL}))]),
                page_err("f1", v.clone()),
            ]);
            let d = diagnose_fetch(&ctx, ctx.messages.len() - 1);
            assert_eq!(d.error_kind, FetchErrorKind::Page);
            assert_eq!(Some(d.reason), v.as_str(), "{variant:?}");
        }

        for bad in [
            json!("ungroundedQuery"),
            json!("Timeout"),
            json!("timeout "),
            json!("SECRET_DYNAMIC_REASON"),
            json!(null),
            json!(42),
        ] {
            let ctx = Context::new(vec![
                assistant_with(&[("f1", "WebFetch", json!({"url":URL}))]),
                page_err("f1", bad),
            ]);
            let d = diagnose_fetch(&ctx, ctx.messages.len() - 1);
            assert_eq!(d.error_kind, FetchErrorKind::Page);
            assert_eq!(d.reason, "unknown");
            assert!(!serde_json::to_string(&d).unwrap().contains("SECRET"));
        }

        let other_stage = Context::new(vec![
            assistant_with(&[("f1", "WebFetch", json!({"url":URL}))]),
            res(
                "f1",
                "WebFetch",
                false,
                &json!({"status":"error","stage":"search","reason":"timeout"})
                    .to_string(),
            ),
        ]);
        let o = diagnose_fetch(&other_stage, other_stage.messages.len() - 1);
        assert_eq!(
            (o.error_kind, o.reason),
            (FetchErrorKind::Other, "unknown")
        );

        let ok_ctx = Context::new(vec![
            assistant_with(&[("f1", "WebFetch", json!({"url":URL}))]),
            ok_fetch("f1", URL),
        ]);
        let ok_d = diagnose_fetch(&ok_ctx, ok_ctx.messages.len() - 1);
        assert_eq!(
            (ok_d.error_kind, ok_d.reason),
            (FetchErrorKind::Ok, "unknown")
        );
    }

    #[test]
    fn diag_correlates_parallel_out_of_order_ids_and_similar_urls() {
        let slashless = URL.trim_end_matches('/');
        let lookalike =
            "https://blog.rust-lang.org.evil.invalid/2025/05/15/Rust-1.87.0/";
        let ctx = Context::new(vec![
            user("round"),
            assistant_with(&[(
                "s1",
                "WebSearch",
                json!({"query":"synthetic query"}),
            )]),
            ok_search("s1", &[URL, MIRROR]),
            assistant_with(&[
                ("f1", "WebFetch", json!({"url":slashless})),
                ("f2", "WebFetch", json!({"url":lookalike})),
                ("f3", "WebFetch", json!({"url":MIRROR})),
            ]),
            // Parallel results arrive in an order unrelated to the calls.
            page_err("f3", json!("noBody")),
            ok_fetch("f1", slashless),
            page_err("f2", json!("forbidden")),
        ]);
        let d1 = diagnose_fetch(&ctx, pos_of(&ctx, "f1"));
        assert!(d1.matched_request && d1.search_has_url && d1.search_has_host);
        assert!(!d1.req_is_url && d1.req_slash_or_case && d1.req_same_host);
        assert!(!d1.req_in_candidates && d1.error_kind == FetchErrorKind::Ok);

        let d2 = diagnose_fetch(&ctx, pos_of(&ctx, "f2"));
        assert!(d2.matched_request);
        assert!(!d2.req_same_host && !d2.req_slash_or_case && !d2.req_is_url);
        assert!(!d2.req_in_candidates);
        assert_eq!(
            (d2.error_kind, d2.reason),
            (FetchErrorKind::Page, "forbidden")
        );

        let d3 = diagnose_fetch(&ctx, pos_of(&ctx, "f3"));
        assert!(d3.matched_request && d3.req_in_candidates);
        assert!(!d3.req_same_host && !d3.req_is_url && !d3.req_slash_or_case);
        assert_eq!(
            (d3.error_kind, d3.reason),
            (FetchErrorKind::Page, "noBody")
        );

        // Same id on a non-WebFetch call must not be matched.
        let wrong_tool = Context::new(vec![
            assistant_with(&[("x1", "WebSearch", json!({"query":URL}))]),
            res("x1", "WebFetch", true, "tool failure"),
        ]);
        let w = diagnose_fetch(&wrong_tool, wrong_tool.messages.len() - 1);
        assert!(!w.matched_request && !w.req_is_url && !w.req_same_host);

        for bad_id in ["", "   "] {
            let orphan = Context::new(vec![
                assistant_with(&[(bad_id, "WebFetch", json!({"url":URL}))]),
                res(bad_id, "WebFetch", true, "tool failure"),
            ]);
            let o = diagnose_fetch(&orphan, orphan.messages.len() - 1);
            assert!(!o.matched_request && !o.req_is_url);
        }
    }

    #[test]
    fn diag_scopes_candidates_to_current_round_before_request() {
        // URL was searched in a prior round only; current round has another host.
        let cross_round = Context::new(vec![
            user("first input"),
            assistant_with(&[("s0", "WebSearch", json!({"query":"q0"}))]),
            ok_search("s0", &[URL]),
            user("second input"),
            assistant_with(&[("s1", "WebSearch", json!({"query":"q1"}))]),
            ok_search("s1", &[MIRROR]),
            assistant_with(&[("f1", "WebFetch", json!({"url":URL}))]),
            page_err("f1", json!("forbidden")),
        ]);
        let c = diagnose_fetch(&cross_round, pos_of(&cross_round, "f1"));
        assert!(c.matched_request && c.req_is_url);
        assert!(
            !c.search_has_url && !c.search_has_host && !c.req_in_candidates
        );

        // Same-host candidate in this round, but not the exact target URL.
        let same_host = Context::new(vec![
            user("first input"),
            assistant_with(&[("s0", "WebSearch", json!({"query":"q0"}))]),
            ok_search("s0", &[URL]),
            user("second input"),
            assistant_with(&[("s1", "WebSearch", json!({"query":"q1"}))]),
            ok_search("s1", &[OTHER_HOST]),
            assistant_with(&[("f1", "WebFetch", json!({"url":URL}))]),
            page_err("f1", json!("forbidden")),
        ]);
        let s = diagnose_fetch(&same_host, pos_of(&same_host, "f1"));
        assert!(!s.search_has_url && s.search_has_host);
        assert!(!s.req_in_candidates && s.req_is_url);

        // A search result that arrives after the fetch request was issued is
        // not a candidate that informed that request, even if both sit in tail.
        let late_search = Context::new(vec![
            user("round"),
            assistant_with(&[
                ("f1", "WebFetch", json!({"url":URL})),
                ("s1", "WebSearch", json!({"query":"q"})),
            ]),
            ok_search("s1", &[URL]),
            page_err("f1", json!("forbidden")),
        ]);
        assert_eq!(observe("t", &late_search), Some(false));
        let l = diagnose_fetch(&late_search, pos_of(&late_search, "f1"));
        assert!(l.matched_request && l.req_is_url);
        assert!(
            !l.search_has_url && !l.search_has_host && !l.req_in_candidates
        );

        // Failed searches and orphan search results never supply candidates.
        let failed_search = Context::new(vec![
            user("round"),
            assistant_with(&[
                ("s1", "WebSearch", json!({"query":"q"})),
                ("s2", "WebSearch", json!({"query":"q"})),
            ]),
            res(
                "s1",
                "WebSearch",
                true,
                &json!({"status":"ok","results":[{"url":URL}]}).to_string(),
            ),
            res(
                "s2",
                "WebSearch",
                false,
                &json!({"status":"error","stage":"search","reason":"rateLimited","results":[{"url":URL}]})
                    .to_string(),
            ),
            ok_search("orphan", &[URL]),
            assistant_with(&[("f1", "WebFetch", json!({"url":URL}))]),
            page_err("f1", json!("forbidden")),
        ]);
        let fs = diagnose_fetch(&failed_search, pos_of(&failed_search, "f1"));
        assert!(
            !fs.search_has_url && !fs.search_has_host && !fs.req_in_candidates
        );

        // A reused call id from an earlier round must not match.
        let reused_id = Context::new(vec![
            user("round 1"),
            assistant_with(&[("f1", "WebFetch", json!({"url":URL}))]),
            ok_fetch("f1", URL),
            user("round 2"),
            res("f1", "WebFetch", false, "{\"status\":\"error\"}"),
        ]);
        let r = diagnose_fetch(&reused_id, reused_id.messages.len() - 1);
        assert!(!r.matched_request && !r.req_is_url);
    }

    #[test]
    fn diag_never_leaks_raw_fields_and_leaves_verified_web_unchanged() {
        let req_url =
            "https://secret-req-host.invalid/SECRET_PATH?token=SECRET_TOKEN";
        let cand_url = "https://secret-cand-host.invalid/SECRET_CAND";
        let ctx = Context::new(vec![
            user("SECRET_USER_INPUT"),
            assistant_with(&[("sSECRET", "WebSearch", json!({"query":"SECRET_QUERY"}))]),
            res(
                "sSECRET",
                "WebSearch",
                false,
                &json!({"status":"ok","untrusted":true,"read":false,"results":[
                    {"url":cand_url,"title":"SECRET_TITLE","snippet":"SECRET_SNIPPET"}
                ]}).to_string(),
            ),
            assistant_with(&[("fSECRET", "WebFetch", json!({"url":req_url,"prompt":"SECRET_PARAM"}))]),
            res(
                "fSECRET",
                "WebFetch",
                false,
                &json!({"status":"error","stage":"page","reason":"SECRET_REASON","guidance":"SECRET_GUIDANCE"}).to_string(),
            ),
        ]);
        let idx = pos_of(&ctx, "fSECRET");
        let d = diagnose_fetch(&ctx, idx);
        let plain = serde_json::to_string(&d).unwrap();
        let entry = live_web_facts("SECRET_TURN", &ctx, idx, true);
        let diag_json = entry["diag"].to_string();
        for secret in [
            "SECRET",
            "secret-req-host",
            "secret-cand-host",
            "token",
            "prompt",
            "guidance",
            "title",
            "snippet",
            "other.invalid",
        ] {
            assert!(!plain.contains(secret), "{secret} in {plain}");
            assert!(!diag_json.contains(secret), "{secret} in {diag_json}");
        }
        assert_eq!(d.reason, "unknown");
        let obj = entry["diag"].as_object().unwrap();
        let mut keys: Vec<&str> = obj.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "errorKind",
                "matchedRequest",
                "reason",
                "reqInCandidates",
                "reqIsUrl",
                "reqSameHost",
                "reqSlashOrCase",
                "searchHasHost",
                "searchHasUrl",
            ]
        );
        for (k, v) in obj {
            if k == "reason" {
                assert!(v == "unknown");
            } else if k == "errorKind" {
                assert!(matches!(
                    v.as_str(),
                    Some("ok" | "page" | "tool" | "other")
                ));
            } else {
                assert!(v.is_boolean(), "{k} must stay a fixed boolean");
            }
        }

        let good = Context::new(vec![
            assistant_with(&[("f1", "WebFetch", json!({"url":URL}))]),
            ok_fetch("f1", URL),
        ]);
        let base = live_web_facts("t", &good, good.messages.len() - 1, false);
        let mut with_diag =
            live_web_facts("t", &good, good.messages.len() - 1, true);
        assert!(base.get("diag").is_none());
        assert_eq!(base["official"], true);
        assert_eq!(base["untrusted"], true);
        assert_eq!(base["body"], true);
        assert_eq!(base["publication"], true);
        assert_eq!(base["dated"], true);
        let diag = with_diag.as_object_mut().unwrap().remove("diag").unwrap();
        assert_eq!(diag["reqIsUrl"], true);
        assert_eq!(diag["errorKind"], "ok");
        assert_eq!(with_diag, base);
        assert_eq!(observe("t", &good), Some(true));
        assert_eq!(observe("t", &ctx), Some(false));
        let no_fetch = Context::new(vec![
            assistant_with(&[("s1", "WebSearch", json!({"query":"q"}))]),
            ok_search("s1", &[URL]),
        ]);
        assert_eq!(observe("t", &no_fetch), None);
    }
}
