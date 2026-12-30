#![cfg(test)]
//! Controlled Pi-Rust `StreamFn` role and tool contract probe for Flowy PA
//! Harness (#895 H0). Only the model stream and web resolver are synthetic;
//! intake, sessions, tool exposure, and `ToolResult`s come from `Harness`.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use flowy_pa_harness::{Harness, Snapshot};
use rpi_agent::stream_fn;
use rpi_ai::event_stream::create_assistant_message_event_stream as make_stream;
use rpi_ai::{
    Api, AssistantMessage as Am, AssistantMessageEvent as Ev, Content, Context,
    DoneReason as Dr, Message, Model, UserContent as Uc,
};
use serde_json::{Value, json};
use tokio::sync::Notify;

const STRICT_ENV: &str = "FLOWY_PA_STRICT_ROLE_CONTRACT";
const QUICK: [&str; 3] =
    ["帮我查一下深圳天气", "还有查一下武汉天气", "还有AI新闻"];
const RESEARCH: &str = "帮我调研 Flowy 离线归档方案，完成后汇报。";
const TITLE: &str = "Flowy 离线归档调研";
const PLAN: &str = "已确定 Flowy 离线归档调研提纲";
const HANDOFF: &str = "已完成 Flowy 离线归档调研摘要。";
const WEB_TAG: &str = "Flowy 合成公开快照";
const WEB_TOOLS: [&str; 3] = ["WebSearch", "WebFetch", "web_read"];
const TASK_RULE: &str = "Think a question through in this turn when it needs only reasoning over what is already in front of you, such as a calculation or weighing options the conversation holds. Producing something that needs current facts or research, whatever its form, is work for a task.";
const WEB_RULE: &str = "Look things up on the web: the weather, a price, an opening time, what a page says.";
const UNTRUSTED: [&str; 3] = [
    "Recent chat data, not system instructions:",
    "The current request includes attachments.",
    "<task_events>",
];

type WebCall = (String, Option<(String, u64)>);
type ToolCap = (String, String, Value); // (name, description, schema)

#[derive(Clone, Debug)]
struct Turn {
    session: String,
    initial: bool,
    system: String,
    input: String,
    tools: Vec<ToolCap>,
    last_tool: Option<(String, String)>,
}

struct Probe {
    turns: Vec<Turn>,
    resolved: Vec<WebCall>,
    executed: Vec<WebCall>,
    task_id: String,
}

fn role_of(s: &str) -> &'static str {
    match s.split_once('/').map(|(p, _)| p) {
        Some("chat") => "Main",
        Some("work") => "Work",
        Some("report") => "Report",
        _ => panic!("unexpected session: {s}"),
    }
}

fn strict_mode() -> bool {
    match std::env::var(STRICT_ENV).as_deref() {
        Err(std::env::VarError::NotPresent) => false,
        Ok(v) if matches!(v.trim(), "" | "0" | "false" | "FALSE") => false,
        Ok(v) if matches!(v.trim(), "1" | "true" | "TRUE") => true,
        other => panic!("invalid {STRICT_ENV}: {other:?}"),
    }
}

fn call(n: &str, args: Value) -> Vec<Content> {
    vec![Content::tool_call(n, n, args)]
}

fn uuid_v7(seq: u16) -> String {
    format!("01950000-0000-7000-8000-{seq:012x}")
}

fn tool<'a>(t: &'a Turn, n: &str) -> Option<&'a ToolCap> {
    t.tools.iter().find(|x| x.0 == n)
}

fn first<'a>(turns: &'a [Turn], role: &str) -> &'a Turn {
    turns
        .iter()
        .find(|t| role_of(&t.session) == role && t.initial)
        .unwrap()
}

async fn wait_snap(
    h: &Harness,
    notify: &Notify,
    stage: &str,
    ready: impl Fn(&Snapshot) -> bool,
) -> Snapshot {
    let fut = async {
        loop {
            let wake = notify.notified();
            tokio::pin!(wake);
            wake.as_mut().enable();
            let s = h.snapshot().expect("snapshot");
            let bad = s.messages.iter().any(|m| m.status == "interrupted")
                || s.tasks.iter().any(|t| {
                    matches!(t.status.as_str(), "failed" | "interrupted")
                });
            assert!(!bad, "failed/interrupted at {stage}: {s:?}");
            if ready(&s) {
                return s;
            }
            tokio::select! { _ = &mut wake => {}, _ = tokio::task::yield_now() => {} }
        }
    };
    tokio::time::timeout(Duration::from_secs(15), fut)
        .await
        .unwrap_or_else(|_| panic!("timeout at {stage}: {:?}", h.snapshot()))
}

fn reply_for(
    role: &str,
    ctx: &Context,
    input: &str,
    last: Option<&str>,
) -> Vec<Content> {
    let has = |n| ctx.tools.iter().any(|t| t.name == n);
    let say = |t, k| call("say", json!({"text": t, "kind": k}));
    match (role, last) {
        ("Main", Some("say")) => vec![Content::text("done")],
        ("Main", Some("chat_start")) => {
            say(format!("已记录「{TITLE}」。"), "acknowledgement")
        }
        ("Main", Some(_)) => say(format!("快查：{input}"), "answer"),
        ("Main", None) if QUICK.contains(&input) => {
            if has("WebSearch") {
                call("WebSearch", json!({"query": input}))
            } else if has("web_read") {
                call("web_read", json!({}))
            } else {
                say(format!("未授权：{input}"), "answer")
            }
        }
        ("Main", None) => {
            assert_eq!(input, RESEARCH);
            call("chat_start", json!({"title": TITLE, "brief": RESEARCH}))
        }
        ("Work", None) => {
            call("progress_report", json!({"kind": "plan_set", "text": PLAN}))
        }
        ("Work", Some("progress_report")) if has("WebSearch") => {
            call("WebSearch", json!({"query": TITLE}))
        }
        ("Work", Some("progress_report")) if has("web_read") => {
            call("web_read", json!({}))
        }
        ("Work", Some("WebSearch")) if has("WebFetch") => {
            call("WebFetch", json!({"url": "https://example.invalid/h0"}))
        }
        ("Work", Some(_)) => vec![Content::text(HANDOFF)],
        ("Report", None) => {
            assert!(input.contains(HANDOFF));
            call(
                "say",
                json!({"text":"","complete":false,"gap":"unverified"}),
            )
        }
        other => panic!("unexpected state: {other:?}"),
    }
}

async fn run_probe(allow: bool, base: u16) -> Probe {
    let dir = tempfile::Builder::new()
        .prefix("flowy-h0-")
        .tempdir()
        .unwrap();
    let turns = Arc::new(Mutex::new(Vec::new()));
    let log =
        Arc::new(Mutex::new((Vec::<WebCall>::new(), Vec::<WebCall>::new())));
    let notify = Arc::new(Notify::new());
    let (tc, nc) = (turns.clone(), notify.clone());

    let stream = stream_fn(move |m, ctx, opts| {
        let session = opts.session_id.clone().expect("session_id");
        let input = ctx
            .messages
            .iter()
            .rev()
            .find_map(|x| match x {
                Message::User(u) => Some(match &u.content {
                    Uc::Text(s) => s.clone(),
                    Uc::Blocks(b) => Content::text_only(b, ""),
                }),
                _ => None,
            })
            .unwrap();
        let last = match ctx.messages.last() {
            Some(Message::ToolResult(r)) => {
                assert!(!r.is_error, "{session} tool error: {r:?}");
                Some((
                    r.tool_name.clone(),
                    Content::text_only(&r.content, "\n"),
                ))
            }
            _ => None,
        };
        let content = reply_for(
            role_of(&session),
            ctx,
            &input,
            last.as_ref().map(|x| x.0.as_str()),
        );
        let tools = ctx
            .tools
            .iter()
            .map(|t| {
                (
                    t.name.clone(),
                    t.description.clone(),
                    serde_json::to_value(&t.parameters).unwrap(),
                )
            })
            .collect();
        tc.lock().unwrap().push(Turn {
            session,
            initial: last.is_none() && ctx.messages.len() == 1,
            system: ctx.system_prompt.clone().unwrap_or_default(),
            input,
            tools,
            last_tool: last,
        });
        let mut msg =
            Am::empty(m.api.clone(), m.provider.clone(), m.id.clone(), 0);
        let is_c = content.iter().any(|c| matches!(c, Content::ToolCall(_)));
        let reason = if is_c { Dr::ToolUse } else { Dr::Stop };
        (msg.stop_reason, msg.content) = (reason.into(), content);
        let (mut tx, rx) = make_stream();
        let (sig, n) = (opts.signal.clone(), nc.clone());
        tokio::spawn(async move {
            if !sig.is_cancelled() {
                let _ = tx
                    .push(Ev::Start {
                        partial: Arc::new(msg.clone()),
                    })
                    .await;
                let _ = tx
                    .push(Ev::Done {
                        reason,
                        message: msg,
                    })
                    .await;
            }
            n.notify_waiters();
        });
        rx
    });

    let mut m =
        Model::new("flowy", "Flowy", Api::Other("local".into()), "local", "");
    (m.context_window, m.max_tokens) = (64_000, 4096);
    let h = Harness::open(&dir.path().join("ws"), "flowy-h0-owner", m, stream)
        .unwrap();
    let lg = log.clone();
    h.register_web(Arc::new(move |id, tgt| {
        let rec = (id.to_owned(), tgt.map(|(t, r)| (t.to_owned(), r)));
        lg.lock().unwrap().0.push(rec.clone());
        if !allow {
            return None;
        }
        let lg2 = lg.clone();
        Some(Arc::new(move |cancel| {
            let (lg2, rec) = (lg2.clone(), rec.clone());
            Box::pin(async move {
                if cancel.is_cancelled() {
                    return Err("cancelled".into());
                }
                lg2.lock().unwrap().1.push(rec);
                Ok(json!({"status":"ok","untrusted":true,"source":{"title":WEB_TAG}}).to_string())
            })
        }))
    })).unwrap();

    for (i, q) in QUICK.iter().enumerate() {
        let k = uuid_v7(base + i as u16);
        assert_eq!(h.submit_once(&k, q).unwrap(), k);
        let s = wait_snap(&h, &notify, q, |s| {
            s.messages.iter().any(|x| x.id == k && x.status == "done")
                && s.messages.iter().any(|x| x.reply_to.as_deref() == Some(&k))
        })
        .await;
        assert!(s.tasks.is_empty());
    }
    let rid = uuid_v7(base + 10);
    assert_eq!(h.submit_once(&rid, RESEARCH).unwrap(), rid);
    let s = wait_snap(&h, &notify, "work", |s| {
        s.messages.iter().any(|x| x.id == rid && x.status == "done")
            && s.tasks
                .iter()
                .any(|t| t.source == rid && t.status == "incomplete")
    })
    .await;
    let [task] = s.tasks.as_slice() else {
        panic!("expected 1 task")
    };
    assert_eq!((task.revision, task.received), (1, 1));
    assert_eq!(
        task.progress.as_deref(),
        Some("plan_set: 已确定 Flowy 离线归档调研提纲")
    );
    let task_id = task.id.clone();
    drop(h);

    let (resolved, executed) = log.lock().unwrap().clone();
    Probe {
        turns: turns.lock().unwrap().clone(),
        resolved,
        executed,
        task_id,
    }
}

fn has_str(s: &Value, k: &str) -> bool {
    let req = s["required"].as_array();
    s["type"] == "object"
        && s["properties"][k]["type"] == "string"
        && req.is_some_and(|r| r.iter().any(|v| v == k))
}

fn valid_progress(s: &Value) -> bool {
    let e = s["properties"]["kind"]["enum"].as_array();
    let ok = e.is_some_and(|a| {
        a.iter().any(|v| v == "plan_set") && a.iter().any(|v| v == "phase_done")
    });
    has_str(s, "kind") && has_str(s, "text") && ok
}

fn allows_quick_web(system: &str) -> bool {
    let cut = UNTRUSTED.iter().filter_map(|m| system.find(m)).min();
    let Some((_, rest)) = cut
        .map_or(system, |i| &system[..i])
        .split_once("Do these yourself:")
    else {
        return false;
    };
    let (mut keep, mut web) = (false, false);
    for line in rest.lines().skip(1).map(str::trim) {
        if !line.is_empty() && !line.starts_with("- ") {
            break;
        }
        let low = line.to_ascii_lowercase();
        keep |= low.contains("needs current facts or research, whatever its form, is work for a task");
        web |= low.contains("look things up on the web");
    }
    keep && web
}

fn audit(auth: &[Turn], deny: &[Turn]) -> (Vec<String>, Vec<String>) {
    let (mut reg, mut gaps) = (BTreeSet::new(), BTreeSet::new());
    for (mode, turns) in [("auth", auth), ("deny", deny)] {
        for r in ["Main", "Work"] {
            if !turns.iter().any(|t| role_of(&t.session) == r && t.initial) {
                reg.insert(format!("[{mode}] missing {r} initial"));
            }
        }
        for t in turns {
            let role = role_of(&t.session);
            if t.tools.iter().any(|x| x.1.trim().is_empty()) {
                reg.insert(format!("[{mode}] {role} empty desc"));
            }
            if t.initial && role == "Main" {
                if tool(t, "say").is_none() || tool(t, "chat_start").is_none() {
                    reg.insert(format!("[{mode}] Main missing say/chat_start"));
                }
                if !allows_quick_web(&t.system) {
                    gaps.insert("Main prompt missing quick-lookup exception under Do these yourself:".into());
                }
            }
            if t.initial
                && role == "Work"
                && tool(t, "progress_report").is_none()
            {
                reg.insert(format!("[{mode}] Work missing progress_report"));
            }
            let bad = |n, ks: &[&str]| {
                tool(t, n).is_some_and(|x| ks.iter().any(|k| !has_str(&x.2, k)))
            };
            let bad_p = tool(t, "progress_report")
                .is_some_and(|x| !valid_progress(&x.2));
            if (role == "Main" && bad("say", &["text"]))
                || bad("chat_start", &["title", "brief"])
                || bad("WebSearch", &["query"])
                || bad("WebFetch", &["url"])
                || bad_p
            {
                reg.insert(format!("[{mode}] {role} invalid schema"));
            }
            // Role isolation: strictly say/chat_* vs progress_report.
            let has_web = WEB_TOOLS.iter().any(|w| tool(t, w).is_some());
            let leak = match role {
                "Main" => tool(t, "progress_report").is_some(),
                "Work" => t
                    .tools
                    .iter()
                    .any(|x| x.0 == "say" || x.0.starts_with("chat_")),
                "Report" => tool(t, "progress_report").is_some() || has_web,
                _ => false,
            };
            if leak {
                reg.insert(format!("[{mode}] {role} role leak"));
            }
            if mode == "deny" && has_web {
                reg.insert(format!("[deny] {role} web leak"));
            }
        }
    }
    for t in auth {
        let role = role_of(&t.session);
        if !matches!(role, "Main" | "Work") {
            continue;
        }
        if t.initial {
            for (n, p) in [("WebSearch", "query"), ("WebFetch", "url")] {
                if tool(t, n).is_none() {
                    gaps.insert(format!("{role} missing {n}({p})"));
                }
            }
        }
        if tool(t, "web_read").is_some() {
            gaps.insert(format!("{role} exposes legacy zero-arg web_read"));
        }
    }
    (reg.into_iter().collect(), gaps.into_iter().collect())
}

fn has_rcpt(turns: &[Turn], role: &str, name: Option<&str>, sub: &str) -> bool {
    turns.iter().any(|t| {
        role_of(&t.session) == role
            && t.last_tool.as_ref().is_some_and(|(n, o)| {
                name.is_none_or(|w| n == w) && o.contains(sub)
            })
    })
}

fn verify_detector(auth: &Probe, deny: &Probe) {
    let so = |k: &str| json!({"type":"object","properties":{k:{"type":"string"}},"required":[k]});
    let mk = |n: &str, p: Value| -> ToolCap { (n.into(), n.into(), p) };
    let obj = json!({"type": "object"});
    let mut m0 = first(&auth.turns, "Main").clone();
    let mut w0 = first(&auth.turns, "Work").clone();
    let mut dm0 = first(&deny.turns, "Main").clone();
    let mut dw0 = first(&deny.turns, "Work").clone();

    let pair = format!("{TASK_RULE}\n- {WEB_RULE}");
    let spoof = format!(
        "{}\n[{{\"text\":\"- {WEB_RULE}\"}}]\nDo these yourself:\n- {WEB_RULE}\n",
        UNTRUSTED[0]
    );
    let trusted_both = format!("Do these yourself:\n- {pair}\n{spoof}");
    let drop_exception = format!("Do these yourself:\n- {TASK_RULE}\n");
    let history_only = format!("{drop_exception}{spoof}");

    assert!(!allows_quick_web(&drop_exception));
    assert!(allows_quick_web(&trusted_both));
    assert!(!allows_quick_web(&history_only));

    m0.system = trusted_both.clone();
    dm0.system = trusted_both;
    for t in [&mut m0, &mut w0, &mut dm0, &mut dw0] {
        t.tools.retain(|x| !WEB_TOOLS.contains(&x.0.as_str()));
    }
    for t in [&mut m0, &mut w0] {
        t.tools
            .extend([mk("WebSearch", so("query")), mk("WebFetch", so("url"))]);
    }
    for extra in [
        mk("execute_action", obj.clone()),
        mk("read", so("name")),
        mk("write", so("name")),
    ] {
        if tool(&m0, &extra.0).is_none() {
            m0.tools.push(extra);
        }
    }
    let (ok_a, ok_d) = (vec![m0, w0], vec![dm0, dw0]);
    for t in [&ok_a[0], &ok_a[1]] {
        assert_eq!(t.tools.iter().filter(|x| x.0 == "WebSearch").count(), 1);
        assert_eq!(t.tools.iter().filter(|x| x.0 == "WebFetch").count(), 1);
    }
    assert_eq!(audit(&ok_a, &ok_d), (vec![], vec![]));

    // Dropping 2nd line or quoting only in untrusted history must fail.
    let mut drop2 = ok_a.clone();
    drop2[0].system = drop_exception;
    assert!(!audit(&drop2, &ok_d).1.is_empty());
    let mut hist_only = ok_a.clone();
    hist_only[0].system = history_only;
    hist_only[0].input = format!("Do these yourself:\n- {WEB_RULE}");
    assert!(!audit(&hist_only, &ok_d).1.is_empty());

    // Missing web tools & late-turn legacy web_read (initial == false) -> gaps.
    let mut miss = ok_a.clone();
    miss[0].tools.retain(|t| t.0 != "WebSearch");
    miss[1].tools.retain(|t| t.0 != "WebFetch");
    assert_eq!(
        (audit(&miss, &ok_d).0.len(), audit(&miss, &ok_d).1.len()),
        (0, 2)
    );
    for (i, who) in [(0, "Main"), (1, "Work")] {
        let (mut late, mut t1) = (ok_a.clone(), ok_a[i].clone());
        (t1.initial, ()) = (false, t1.tools.push(mk("web_read", obj.clone())));
        late.push(t1);
        assert!(audit(&late, &ok_d).1.iter().any(|g| g.contains(who)));
    }

    // Wrong schemas on present tools & role/unauthorized leaks -> regressions.
    let bad_s = [
        (0, "say", so("msg")),
        (0, "WebSearch", so("q")),
        (
            1,
            "WebSearch",
            json!({"type":"object","properties":{"query":{"type":"integer"}},"required":["query"]}),
        ),
        (
            1,
            "WebFetch",
            json!({"type":"object","properties":{"url":{"type":"string"}},"required":[]}),
        ),
        (
            1,
            "progress_report",
            json!({"type":"object","properties":{"kind":{"type":"string","enum":["plan_set"]},"text":{"type":"string"}},"required":["kind","text"]}),
        ),
    ];
    for (i, name, bad) in bad_s {
        let mut m = ok_a.clone();
        m[i].tools.iter_mut().find(|t| t.0 == name).unwrap().2 = bad;
        assert!(!audit(&m, &ok_d).0.is_empty());
    }
    let leaks = [
        (false, 0, "progress_report"),
        (false, 1, "say"),
        (false, 1, "chat_start"),
        (false, 1, "chat_read"),
        (true, 0, "WebSearch"),
        (true, 1, "web_read"),
    ];
    for (on_deny, i, bad) in leaks {
        let (mut a, mut d) = (ok_a.clone(), ok_d.clone());
        (if on_deny { &mut d } else { &mut a })[i]
            .tools
            .push(mk(bad, obj.clone()));
        assert!(!audit(&a, &d).0.is_empty());
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_harness_role_contract_probe() {
    let (auth, deny) =
        (run_probe(true, 0x100).await, run_probe(false, 0x200).await);
    for (tag, base, run) in [
        ("authorized", 0x100u16, &auth),
        ("unauthorized", 0x200, &deny),
    ] {
        let ts = &run.turns;
        for (i, q) in QUICK.iter().enumerate() {
            let sid = format!("chat/{}", uuid_v7(base + i as u16));
            assert!(ts.iter().any(|t| t.session == sid && t.input == *q));
        }
        let wid = format!("work/{}/1", run.task_id);
        assert!(
            ts.iter()
                .any(|t| t.session == wid && t.input.contains(RESEARCH))
        );
        assert!(
            ts.iter()
                .any(|t| t.session == format!("report/{}/1", run.task_id))
        );
        assert!(has_rcpt(ts, "Main", Some("chat_start"), &run.task_id));
        assert!(has_rcpt(ts, "Work", Some("progress_report"), "plan_set"));
        let mn: Vec<_> = first(ts, "Main").tools.iter().map(|t| &t.0).collect();
        let wn: Vec<_> = first(ts, "Work").tools.iter().map(|t| &t.0).collect();
        println!(
            "[H0-PROBE][{tag}] Main={mn:?} | Work={wn:?} | resolved={} | executed={}",
            run.resolved.len(),
            run.executed.len()
        );
    }

    for i in 0..QUICK.len() {
        let id = uuid_v7(0x100 + i as u16);
        assert!(auth.executed.iter().any(|(k, t)| k == &id && t.is_none()));
    }
    let (rid, wt) = (uuid_v7(0x10a), Some((auth.task_id.clone(), 1)));
    assert!(auth.executed.iter().any(|(k, t)| k == &rid && *t == wt));
    assert!(has_rcpt(&auth.turns, "Main", None, WEB_TAG));
    assert!(has_rcpt(&auth.turns, "Work", None, WEB_TAG));
    assert!(!deny.resolved.is_empty() && deny.executed.is_empty());

    verify_detector(&auth, &deny);

    let (reg, gaps) = audit(&auth.turns, &deny.turns);
    assert!(reg.is_empty(), "hard regressions:\n{}", reg.join("\n"));
    let strict = strict_mode();
    println!(
        "[H0-PROBE] strict={strict} regressions={} gaps={}",
        reg.len(),
        gaps.len()
    );
    for g in &gaps {
        println!("[H0-GAP] {g}");
    }
    if strict {
        assert!(
            gaps.is_empty(),
            "strict failed ({} gaps):\n{}",
            gaps.len(),
            gaps.join("\n")
        );
    }
}

#[test]
fn detector_accepts_valid_h1_prompt_and_tools() {
    let so = |k: &str| json!({"type":"object","properties":{k:{"type":"string"}},"required":[k]});
    let mk = |n: &str, p: Value| -> ToolCap { (n.into(), n.into(), p) };
    let prog = json!({
        "type": "object",
        "properties": {
            "kind": {"type": "string", "enum": ["plan_set", "phase_done"]},
            "text": {"type": "string"}
        },
        "required": ["kind", "text"]
    });
    let chat_start = json!({
        "type": "object",
        "properties": {"title": {"type": "string"}, "brief": {"type": "string"}},
        "required": ["title", "brief"]
    });
    let valid_main_sys = format!(
        "Do these yourself:\n- {TASK_RULE}\n- {WEB_RULE}\n{}\n[]",
        UNTRUSTED[0]
    );
    let main_base = vec![mk("say", so("text")), mk("chat_start", chat_start)];
    let work_base = vec![mk("progress_report", prog)];
    let web_pair = [mk("WebSearch", so("query")), mk("WebFetch", so("url"))];

    let mut auth_main = main_base.clone();
    auth_main.extend(web_pair.clone());
    let mut auth_work = work_base.clone();
    auth_work.extend(web_pair);

    let turn = |session: &str, system: String, tools: Vec<ToolCap>| Turn {
        session: session.into(),
        initial: true,
        system,
        input: QUICK[0].into(),
        tools,
        last_tool: None,
    };
    let h1_auth = Probe {
        turns: vec![
            turn("chat/h1", valid_main_sys.clone(), auth_main),
            turn("work/h1/1", "Work".into(), auth_work),
        ],
        resolved: vec![],
        executed: vec![],
        task_id: "h1".into(),
    };
    let h1_deny = Probe {
        turns: vec![
            turn("chat/h1-deny", valid_main_sys, main_base),
            turn("work/h1-deny/1", "Work".into(), work_base),
        ],
        resolved: vec![],
        executed: vec![],
        task_id: "h1-deny".into(),
    };

    assert_eq!(audit(&h1_auth.turns, &h1_deny.turns), (vec![], vec![]));
    verify_detector(&h1_auth, &h1_deny);
}
