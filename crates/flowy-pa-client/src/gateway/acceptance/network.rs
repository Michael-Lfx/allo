//! Paid opt-in check. No provider responses, search snippets or user text in logs.
use super::*;

const QUERY: &str = "Rust 1.87.0 release blog.rust-lang.org";
const URL: &str = "https://blog.rust-lang.org/2025/05/15/Rust-1.87.0/";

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
    Ok(observed)
}

pub(super) fn observe(turn: &str, context: &Context) -> Option<bool> {
    let result = context
        .messages
        .iter()
        .rev()
        .take_while(|msg| matches!(msg, rpi_ai::Message::ToolResult(_)))
        .find_map(|msg| match msg {
            rpi_ai::Message::ToolResult(r) if r.tool_name == "web_read" => {
                Some(r)
            }
            _ => None,
        })?;
    let raw = rpi_ai::Content::text_only(&result.content, "");
    let evidence = serde_json::from_str::<Value>(&raw).unwrap_or_default();
    let page = &evidence["source"];
    let body = page["text"].as_str().unwrap_or_default();
    let facts = json!({
        "turn":turn,
        "untrusted": !result.is_error && evidence["status"]=="ok" && evidence["untrusted"]==true,
        "official":page["finalUrl"]==URL,
        "body":body.contains("rustup update stable") && body.contains("Anonymous pipes"),
        "publication":body.contains("May 15, 2025"),
        "dated":page["fetchedAt"].as_str().is_some_and(|s|s.parse::<jiff::Timestamp>().is_ok()),
    });
    println!("live_web {facts}");
    Some(
        ["untrusted", "official", "body", "publication", "dated"]
            .iter()
            .all(|k| facts[*k] == true),
    )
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
        let mut proofs = turns
            .recent
            .iter()
            .filter_map(|r| r.outcome.as_ref()?.get("verifiedWeb"));
        proofs.next().and_then(Value::as_bool) == Some(true)
            && proofs.next().is_none()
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
