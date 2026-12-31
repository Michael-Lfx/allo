//! H2 chat-delivery decision counterexamples at the public Harness + Pi boundary.
//! Main (the model stream) chooses the goal and delivery form and supplies
//! verbatim evidence from the accepted user input. Rust verifies provenance,
//! scope boundaries and inviolable guards; Work and Report stay isolated.

use super::*;
use flowy_pa_harness::{WebCapabilities, WebOperation};

const RESEARCH_PROMPT: &str = "请建一个独立研究任务，对比 Rust 1.87.0 和 1.88.0 两篇官方发布公告。分别联网检索「Rust 1.87.0 release blog.rust-lang.org」和「Rust 1.88.0 release blog.rust-lang.org」，阅读两篇原文，按版本分别给出发布日期、一个新特性和原文完整链接，说明前者的匿名管道与后者的 let chains 各解决什么问题。最终直接在聊天里回复，不要文件。";
const URL_A: &str = "https://blog.rust-lang.org/2025/05/15/Rust-1.87.0/";
const URL_B: &str = "https://blog.rust-lang.org/2025/06/26/Rust-1.88.0/";
const RESEARCH_ANSWER: &str = "### Rust 1.87.0\n发布日期：2025年5月15日\n新特性：std::io::pipe 提供匿名管道，进程间无需在文件系统创建命名管道即可传递数据。\n原文：https://blog.rust-lang.org/2025/05/15/Rust-1.87.0/\n\n### Rust 1.88.0\n发布日期：2025年6月26日\n新特性：let chains 允许用 && 串联多个 if let 条件，减少嵌套与缩进。\n原文：https://blog.rust-lang.org/2025/06/26/Rust-1.88.0/";

fn tool_result_json(ctx: &Context) -> (String, Value) {
    let r = last_tool(ctx).expect("tool result");
    let text = Content::text_only(&r.content, "");
    (
        r.tool_call_id.clone(),
        serde_json::from_str(&text).unwrap_or(Value::String(text)),
    )
}

fn assert_chat_tools(ctx: &Context, web: bool) {
    assert!(ctx.tools.iter().any(|t| t.name == "ask_question"));
    assert!(ctx.tools.iter().any(|t| t.name == "progress_report"));
    for t in &ctx.tools {
        let ok = matches!(
            t.name.as_str(),
            "ask_question" | "progress_report" | "TodoWrite" | "show_card"
        ) || (web
            && matches!(t.name.as_str(), "WebSearch" | "WebFetch"));
        assert!(ok, "unexpected tool {} on chat-only work", t.name);
    }
}

fn install_research_web(
    h: &Harness,
    enabled: bool,
    searches: Arc<AtomicUsize>,
    fetches: Arc<AtomicUsize>,
) {
    let s_count = searches.clone();
    let f_count = fetches.clone();
    h.register_web(Arc::new(move |_, work| {
        if !enabled || work.is_none() {
            return None;
        }
        let s_count = s_count.clone();
        let f_count = f_count.clone();
        let search: WebOperation = Arc::new(move |q: String, _sig| -> futures_util::future::BoxFuture<'static, Result<String, String>> {
            let counter = s_count.clone();
            Box::pin(async move {
                counter.fetch_add(1, Ordering::SeqCst);
                Ok(json!({"query":q,"results":[{"url":URL_A},{"url":URL_B}]}).to_string())
            })
        });
        let fetch: WebOperation = Arc::new(move |url: String, _sig| -> futures_util::future::BoxFuture<'static, Result<String, String>> {
            let counter = f_count.clone();
            Box::pin(async move {
                counter.fetch_add(1, Ordering::SeqCst);
                let text = if url == URL_A {
                    "Rust 1.87.0 Release Notes May 15, 2025 Anonymous pipes std::io::pipe"
                } else {
                    "Rust 1.88.0 Release Notes June 26, 2025 Let chains if let &&"
                };
                Ok(json!({"status":"ok","source":{"finalUrl":url,"text":text}}).to_string())
            })
        });
        Some(WebCapabilities {
            search: Some(search),
            fetch: Some(fetch),
        })
    }))
    .unwrap();
}

struct ResearchCase {
    source: String,
    brief: &'static str,
    goal: &'static str,
    quote: &'static str,
    answer: &'static str,
    web: bool,
}

fn research_cases() -> Vec<ResearchCase> {
    vec![
        ResearchCase {
            source: RESEARCH_PROMPT.to_owned(),
            brief: "对比 Rust 1.87.0 与 1.88.0 官方发布公告：检索并阅读两篇原文，按版本给出发布日期、一个新特性与原文完整链接，并解释匿名管道与 let chains 各自解决的问题。",
            goal: "对比 Rust 1.87.0 和 1.88.0 两篇官方发布公告。分别联网检索「Rust 1.87.0 release blog.rust-lang.org」和「Rust 1.88.0 release blog.rust-lang.org」，阅读两篇原文，按版本分别给出发布日期、一个新特性和原文完整链接，说明前者的匿名管道与后者的 let chains 各解决什么问题",
            quote: "最终直接在聊天里回复，不要文件",
            answer: RESEARCH_ANSWER,
            web: true,
        },
        ResearchCase {
            source: "请帮我独立核对城市图书馆夜间开放政策与周末预约规则，综合公开信息比较两者差异。把比较结论直接回在这里即可。".into(),
            brief: "核对城市图书馆夜间开放政策与周末预约规则的差异并给出比较结论。",
            goal: "请帮我独立核对城市图书馆夜间开放政策与周末预约规则，综合公开信息比较两者差异",
            quote: "把比较结论直接回在这里即可",
            answer: "夜间开放政策在工作日延长到 22 点，周末预约规则要求提前一天登记；两者的差异在于预约时段与入馆核验方式。",
            web: false,
        },
        ResearchCase {
            source: "Research release notes 2.4.1 and 2.5.0 for the offline sync engine and compare retry behavior. Read the two changelog entries and explain which fix affects delta merges. Just send the findings here, no attachment.".into(),
            brief: "Compare retry fixes and delta-merge impact between offline sync engine 2.4.1 and 2.5.0 from their changelogs.",
            goal: "Research release notes 2.4.1 and 2.5.0 for the offline sync engine and compare retry behavior. Read the two changelog entries and explain which fix affects delta merges",
            quote: "Just send the findings here, no attachment",
            answer: "Version 2.4.1 retried failed chunk uploads without backoff, while 2.5.0 adds bounded backoff. The delta-merge fix landed in 2.5.0, preventing partial merge state after interrupted syncs.",
            web: false,
        },
        ResearchCase {
            source: "请独立评估两种谷物储存湿度区间并核对公开标准说明。直接在这里给出完整结论。不要生成任何文件。".into(),
            brief: "评估两种谷物储存湿度区间并对照公开标准给出完整结论。",
            goal: "请独立评估两种谷物储存湿度区间并核对公开标准说明",
            quote: "直接在这里给出完整结论。不要生成任何文件",
            answer: "第一种谷物的安全储存湿度为 12%–13%，第二种为 13%–14%；公开标准建议分别控制仓湿与粮温，超出上限易霉变。",
            web: false,
        },
    ]
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn summarized_multi_sentence_research_delivers_in_chat_without_files() {
    for case in research_cases() {
        let (_dir, root, trace) = Trace::new("h2-chat-research-");
        let log = trace.clone();
        let source = case.source.clone();
        let brief = case.brief;
        let goal = case.goal;
        let quote = case.quote;
        let answer = case.answer;
        let web = case.web;
        let receipts = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
        let receipts_in = receipts.clone();
        let searches = Arc::new(AtomicUsize::new(0));
        let fetches = Arc::new(AtomicUsize::new(0));
        let progress_seen = Arc::new(AtomicUsize::new(0));
        let progress_in = progress_seen.clone();
        let fetches_in = fetches.clone();
        let model_calls = Arc::new(AtomicUsize::new(0));
        let calls_in = model_calls.clone();

        let stream = stream_fn(move |model, ctx, opts| {
            calls_in.fetch_add(1, Ordering::SeqCst);
            let input = prompt(ctx);
            let last = last_tool(ctx).map(|r| r.tool_name.as_str());
            let content = if last == Some("say") {
                Content::text("done")
            } else if input.starts_with("<task_events>") {
                if last == Some("say") {
                    Content::text("done")
                } else {
                    let event = task_event(&input);
                    assert_eq!(event["answer"], json!(answer));
                    assert_eq!(event["files"], json!([]));
                    assert_eq!(
                        event["reply_in_chat"]["instruction"],
                        json!(quote)
                    );
                    assert_eq!(
                        event["reply_in_chat"]["request"],
                        json!(source)
                    );
                    if !goal.is_empty() {
                        assert_eq!(event["reply_in_chat"]["goal"], json!(goal));
                    }
                    assert_eq!(event["requests"][0]["brief"], json!(brief));
                    Content::tool_call(
                        "approve",
                        "say",
                        json!({"complete":true}),
                    )
                }
            } else if ctx.tools.iter().any(|t| t.name == "chat_start") {
                match last {
                    None => {
                        let mut args =
                            json!({"title":"独立研究核对","brief":brief});
                        args["reply_in_chat"] = json!(quote);
                        if !goal.is_empty() {
                            args["goal_quote"] = json!(goal);
                        }
                        Content::tool_call("start-chat", "chat_start", args)
                    }
                    Some("chat_start") => {
                        let (_, receipt) = tool_result_json(ctx);
                        receipts_in.lock().unwrap().push(receipt);
                        Content::tool_call(
                            "ack",
                            "say",
                            json!({"text":"已记录独立研究任务。","kind":"acknowledgement"}),
                        )
                    }
                    other => panic!("unexpected main tool step {other:?}"),
                }
            } else {
                assert_chat_tools(ctx, web);
                assert!(input.contains(brief));
                match last {
                    None => {
                        progress_in.fetch_add(1, Ordering::SeqCst);
                        Content::tool_call(
                            "plan",
                            "progress_report",
                            json!({"kind":"plan_set","text":"已确定核对计划与来源清单"}),
                        )
                    }
                    Some("progress_report") if web => Content::tool_call(
                        "search",
                        "WebSearch",
                        json!({"query":"release notes"}),
                    ),
                    Some("progress_report") => Content::text(answer),
                    Some("WebSearch") => {
                        let raw = Content::text_only(
                            &last_tool(ctx).unwrap().content,
                            "",
                        );
                        assert!(raw.contains(URL_A) && raw.contains(URL_B));
                        Content::tool_call(
                            "fa",
                            "WebFetch",
                            json!({"url":URL_A}),
                        )
                    }
                    Some("WebFetch")
                        if fetches_in.load(Ordering::SeqCst) == 1 =>
                    {
                        Content::tool_call(
                            "fb",
                            "WebFetch",
                            json!({"url":URL_B}),
                        )
                    }
                    Some("WebFetch") => Content::text(answer),
                    other => panic!("unexpected work step {other:?}"),
                }
            };
            respond(model, content, log.clone(), None, opts.signal.clone())
        });

        let h = open(&root, stream);
        install_research_web(&h, web, searches.clone(), fetches.clone());
        let parent = trace.submit(&h, &case.source);
        let end = trace
            .wait(&h, "chat research finished", |s| {
                s.messages
                    .iter()
                    .any(|m| m.id == parent && m.status == "done")
                    && (s.tasks.is_empty() || terminal(s))
            })
            .await;

        let got_receipts = receipts.lock().unwrap().clone();
        assert_eq!(
            end.tasks.len(),
            1,
            "task not created once: {got_receipts:?}"
        );
        assert_eq!(
            got_receipts.len(),
            1,
            "unexpected extra start receipts: {got_receipts:?}"
        );
        assert!(got_receipts[0]["id"].is_string(), "{got_receipts:?}");
        assert_eq!(searches.load(Ordering::SeqCst), if web { 1 } else { 0 });
        assert_eq!(fetches.load(Ordering::SeqCst), if web { 2 } else { 0 });
        assert_eq!(progress_seen.load(Ordering::SeqCst), 1);

        let task = &end.tasks[0];
        assert_eq!(task.source, parent);
        assert_eq!(task.status, "done");
        assert_eq!((task.revision, task.received), (1, 1));
        assert_eq!(task.report.as_deref(), Some(answer));
        assert!(task.staged.is_empty());

        let original = end.messages.iter().find(|m| m.id == parent).unwrap();
        assert_eq!(original.text, case.source);
        assert!(original.task_id.is_none());

        let reports: Vec<_> = end
            .messages
            .iter()
            .filter(|m| m.origin == "report")
            .collect();
        assert_eq!(reports.len(), 1, "exactly one public report: {end:?}");
        assert_eq!(reports[0].text, answer);
        assert_eq!(reports[0].reply_to.as_deref(), Some(parent.as_str()));
        assert!(reports[0].task_id.is_none());
        assert!(reports[0].assets.is_empty());

        let works: Vec<_> =
            end.messages.iter().filter(|m| m.origin == "work").collect();
        assert_eq!(works.len(), 1);
        assert_eq!(works[0].task_id.as_deref(), Some(task.id.as_str()));
        assert_eq!(works[0].text, answer);
        assert_eq!(works[0].turn_id, reports[0].turn_id);
        assert!(works[0].turn_id.is_some());
        assert!(end.messages.iter().all(|m| m.assets.is_empty()));

        let calls_at_done = model_calls.load(Ordering::SeqCst);
        drop(h);
        let reopened = open(
            &root,
            stream_fn(|_, _, _| panic!("reopen must not run model")),
        );
        let again = reopened.snapshot().unwrap();
        assert_eq!(
            serde_json::to_value(&again).unwrap(),
            serde_json::to_value(&end).unwrap()
        );
        drop(reopened);
        let closed1 = Harness::read_snapshot(&root, OWNER).unwrap();
        let closed2 = Harness::read_snapshot(&root, OWNER).unwrap();
        assert_eq!(
            serde_json::to_value(&closed1).unwrap(),
            serde_json::to_value(&closed2).unwrap()
        );
        assert_eq!(
            serde_json::to_value(&closed1).unwrap(),
            serde_json::to_value(&end).unwrap()
        );
        assert_eq!(model_calls.load(Ordering::SeqCst), calls_at_done);
    }
}

const FALLBACK_BRIEF: &str = "按安全默认方式整理核对说明文档。";
const DOC_BODY: &str =
    "# 核对说明\n\n保留原始核对范围与边界，未授权文字交付。\n";
const CHAT_LEAK: &str = "未经授权的文字交付答案";

struct DenyCase {
    label: &'static str,
    source: String,
    brief: String,
    quote: String,
    goal: Option<String>,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unproven_chat_evidence_is_refused_recoverably_and_falls_back_to_file()
{
    let cases = vec![
        DenyCase {
            label: "truncated negation",
            source: "请比较两种过滤算法的误报率。不要只在主聊回复。".into(),
            brief: "比较两种过滤算法的误报率".into(),
            quote: "只在主聊回复".into(),
            goal: Some("请比较两种过滤算法的误报率".into()),
        },
        DenyCase {
            label: "negated chat quoted whole",
            source: "请比较两种过滤算法的误报率，不要在对话里回复。".into(),
            brief: "比较两种过滤算法的误报率".into(),
            quote: "不要在对话里回复".into(),
            goal: Some("请比较两种过滤算法的误报率".into()),
        },
        DenyCase {
            label: "trailing fragment truncation and attachment",
            source: "请比较两种缓存算法，只在主聊回复两句，另附文件。".into(),
            brief: "比较两种缓存算法".into(),
            quote: "只在主聊回复".into(),
            goal: Some("请比较两种缓存算法".into()),
        },
        DenyCase {
            label: "clause conflict with PDF between goal and quote",
            source: "请比较甲乙方案，请生成一份 PDF 文件，最终直接在聊天里回复。".into(),
            brief: "比较甲乙两个方案".into(),
            quote: "最终直接在聊天里回复".into(),
            goal: Some("请比较甲乙方案".into()),
        },
        DenyCase {
            label: "classic clause conflict with PDF",
            source: "只在主聊回复，同时请提供 PDF 文件。".into(),
            brief: "只在主聊回复，同时请提供 PDF 文件。".into(),
            quote: "只在主聊回复".into(),
            goal: None,
        },
        DenyCase {
            label: "forged paraphrased quote",
            source: "请比较甲乙方案，把结果发到对话里。".into(),
            brief: "比较甲乙两个方案".into(),
            quote: "只在主聊回复".into(),
            goal: Some("请比较甲乙方案".into()),
        },
        DenyCase {
            label: "sibling file goal smuggled with sibling chat quote",
            source: "比较地铁和公交，把比较结论直接回在这里即可。另写一份骑行攻略 Markdown 文件。".into(),
            brief: "另写一份骑行攻略 Markdown 文件。".into(),
            quote: "把比较结论直接回在这里即可".into(),
            goal: Some("另写一份骑行攻略 Markdown 文件".into()),
        },
        DenyCase {
            label: "copied unrelated attachment goal as brief",
            source: "请核对两份气象站月报数据，把比较结论直接回在这里即可。".into(),
            brief: "另写一份北京三日游 HTML 文件".into(),
            quote: "把比较结论直接回在这里即可".into(),
            goal: Some("请核对两份气象站月报数据".into()),
        },
        DenyCase {
            label: "reply requirement only, delegated goal dropped",
            source: "请对比两种索引结构的适用场景。最终直接在聊天里回复，不要文件。".into(),
            brief: "最终直接在聊天里回复，不要文件".into(),
            quote: "最终直接在聊天里回复，不要文件".into(),
            goal: Some("最终直接在聊天里回复，不要文件".into()),
        },
        DenyCase {
            label: "unprovable goal scope when brief is not from this input",
            source: "把比较结论直接回在这里即可。".into(),
            brief: "整理上一轮的无关会议纪要".into(),
            quote: "把比较结论直接回在这里即可".into(),
            goal: None,
        },
        DenyCase {
            label: "postposed file conflict on same goal sentence",
            source: "比较两种方案，结果直接回复在这里，同时请附一份 PDF 文件。".into(),
            brief: "比较两种方案并给出对比结论".into(),
            quote: "结果直接回复在这里".into(),
            goal: Some("比较两种方案".into()),
        },
        DenyCase {
            label: "preposed file conflict on same goal sentence",
            source: "请生成一份 PDF 文件，比较两种方案，结果直接回复在这里。".into(),
            brief: "比较两种方案".into(),
            quote: "结果直接回复在这里".into(),
            goal: Some("比较两种方案".into()),
        },
        DenyCase {
            label: "negation modifies cover not the PDF deliverable",
            source: "比较方案并生成一份不要封面的 PDF 文件，结果直接回复在这里。".into(),
            brief: "比较方案并给出报告".into(),
            quote: "结果直接回复在这里".into(),
            goal: Some("比较方案并生成一份不要封面的 PDF 文件".into()),
        },
        DenyCase {
            label: "here inside where is not reply evidence",
            source: "Summarize the release notes, show where they apply.".into(),
            brief: "Summarize the release notes and their applicability".into(),
            quote: "show where they apply".into(),
            goal: Some("Summarize the release notes".into()),
        },
        DenyCase {
            label: "chat inside chatbot is not reply evidence",
            source: "Compare the two sync tools, describe chatbot retry behavior.".into(),
            brief: "Compare the two sync tools and chatbot retry behavior".into(),
            quote: "describe chatbot retry behavior".into(),
            goal: Some("Compare the two sync tools".into()),
        },
    ];

    for case in cases {
        let (_dir, root, trace) = Trace::new("h2-chat-deny-");
        let log = trace.clone();
        let brief = case.brief.clone();
        let quote = case.quote.clone();
        let goal = case.goal.clone();
        let first =
            Arc::new(std::sync::Mutex::new(Vec::<(bool, Value)>::new()));
        let first_in = first.clone();

        let stream = stream_fn(move |model, ctx, opts| {
            let input = prompt(ctx);
            let last = last_tool(ctx).map(|r| r.tool_name.as_str());
            let c = if input.starts_with("<task_events>") {
                if last.is_some() {
                    Content::text("done")
                } else {
                    let event = task_event(&input);
                    assert_ne!(
                        event["answer"],
                        json!(CHAT_LEAK),
                        "{} leaked private work into review",
                        case.label
                    );
                    if event.get("reply_in_chat").is_some() {
                        Content::tool_call(
                            "pub-chat",
                            "say",
                            json!({"text":CHAT_LEAK,"complete":true}),
                        )
                    } else {
                        Content::tool_call(
                            "pub-file",
                            "say",
                            json!({"text":"核对说明文档已整理好。","complete":true}),
                        )
                    }
                }
            } else if ctx.tools.iter().any(|t| t.name == "chat_start") {
                match last {
                    None => {
                        let mut args = json!({"title":"核对任务","brief":brief,"reply_in_chat":quote});
                        if let Some(g) = goal.as_ref() {
                            args["goal_quote"] = json!(g);
                        }
                        Content::tool_call("bad-start", "chat_start", args)
                    }
                    Some("chat_start") => {
                        let (id, receipt) = tool_result_json(ctx);
                        if id == "bad-start" {
                            let applied_false = receipt["applied"] == false;
                            first_in
                                .lock()
                                .unwrap()
                                .push((applied_false, receipt.clone()));
                            if applied_false {
                                Content::tool_call(
                                    "fallback-start",
                                    "chat_start",
                                    json!({"title":"核对说明文档","brief":FALLBACK_BRIEF}),
                                )
                            } else {
                                Content::tool_call(
                                    "ack-leak",
                                    "say",
                                    json!({"text":"已按聊天回复记录。","kind":"acknowledgement"}),
                                )
                            }
                        } else {
                            Content::tool_call(
                                "ack",
                                "say",
                                json!({"text":"已记录核对说明文档。","kind":"acknowledgement"}),
                            )
                        }
                    }
                    Some("say") => Content::text("done"),
                    other => panic!("unexpected main step {other:?}"),
                }
            } else if ctx.tools.is_empty() {
                Content::text(WORK_REPLY)
            } else if ctx.tools.iter().any(|t| t.name == "write") {
                make_file(last, "notes.md", DOC_BODY)
            } else {
                assert_chat_tools(ctx, false);
                Content::text(CHAT_LEAK)
            };
            respond(model, c, log.clone(), None, opts.signal.clone())
        });

        let h = open(&root, stream);
        let parent = trace.submit(&h, &case.source);
        let end = trace
            .wait(&h, "refusal settled", |s| {
                let settled = s.messages.iter().any(|m| {
                    m.id == parent
                        && matches!(m.status.as_str(), "done" | "interrupted")
                });
                settled && (s.tasks.is_empty() || terminal(s))
            })
            .await;

        let recorded = first.lock().unwrap().clone();
        assert!(
            recorded.iter().all(|(ok, _)| *ok),
            "{}: refusal must be non-fatal applied:false feedback, got {recorded:?}",
            case.label
        );
        assert_eq!(end.tasks.len(), 1, "{}: {recorded:?} {end:?}", case.label);
        let task = &end.tasks[0];
        assert_eq!(task.status, "done", "{}: {end:?}", case.label);
        assert_eq!(task.received, 1);
        assert!(
            !end.messages.iter().any(|m| m.text.contains(CHAT_LEAK)),
            "{}: unauthorized chat text published",
            case.label
        );
        let asset_replies: Vec<_> = end
            .messages
            .iter()
            .filter(|m| {
                m.reply_to.as_deref() == Some(parent.as_str())
                    && !m.assets.is_empty()
            })
            .collect();
        assert_eq!(
            asset_replies.len(),
            1,
            "{}: fallback must deliver a real file, not text",
            case.label
        );
        assert_eq!(asset_replies[0].assets.len(), 1);
        assert_eq!(
            h.open_asset(&parent, &asset_replies[0].assets[0].id)
                .unwrap(),
            DOC_BODY.as_bytes()
        );
    }
}

const TEA_INPUT: &str = "请核对绿茶冲泡水温范围，只在主聊回复";
const TEA_ANSWER: &str = "绿茶建议 80–85°C 冲泡，避免高温破坏鲜爽口感。";
const COFFEE_INPUT: &str =
    "再把咖啡手冲粉水比例算一下，把结论直接回在这里即可。";
const COFFEE_ANSWER: &str =
    "手冲咖啡建议粉水比 1:15，15 克粉对应约 225 克水，分三段注水。";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cross_input_quotes_and_neutral_edits_cannot_borrow_or_widen_scope() {
    let (_dir, root, trace) = Trace::new("h2-chat-xsrc-");
    let log = trace.clone();
    let cross_seen = Arc::new(std::sync::Mutex::new(None::<(bool, Value)>));
    let cross_in = cross_seen.clone();
    let widen_seen = Arc::new(std::sync::Mutex::new(None::<(bool, Value)>));
    let widen_in = widen_seen.clone();

    let stream = stream_fn(move |model, ctx, opts| {
        let input = prompt(ctx);
        let last = last_tool(ctx).map(|r| r.tool_name.as_str());
        let c = if last == Some("say") {
            Content::text("done")
        } else if input.starts_with("<task_events>") {
            let event = task_event(&input);
            if let Some(chat) = event.get("reply_in_chat") {
                if chat.get("update").is_some() {
                    let for_input = chat["update"]["for_input"]
                        .as_str()
                        .unwrap()
                        .to_owned();
                    assert_eq!(chat["update"]["allow_reply"], true);
                    assert_eq!(chat["update"]["allow_document"], false);
                    Content::tool_call(
                        "pub-upd",
                        "say",
                        json!({"complete":true,"reply_for":for_input}),
                    )
                } else {
                    Content::tool_call(
                        "pub-ok",
                        "say",
                        json!({"complete":true}),
                    )
                }
            } else {
                panic!("unexpected document review {event}");
            }
        } else if ctx.tools.iter().any(|t| t.name == "chat_start") {
            match (input.as_str(), last) {
                (TEA_INPUT, None) => Content::tool_call(
                    "tea-start",
                    "chat_start",
                    json!({"title":"水温核对","brief":TEA_INPUT,"reply_in_chat":"只在主聊回复"}),
                ),
                (TEA_INPUT, Some("chat_start")) => Content::tool_call(
                    "tea-ack",
                    "say",
                    json!({"text":"已记录水温核对。","kind":"acknowledgement"}),
                ),
                (COFFEE_INPUT, None) => Content::tool_call(
                    "cross-start",
                    "chat_start",
                    json!({"title":"比例核对","brief":COFFEE_INPUT,"reply_in_chat":"只在主聊回复"}),
                ),
                (COFFEE_INPUT, Some("chat_start")) => {
                    let is_err = last_tool(ctx).unwrap().is_error;
                    let (id, receipt) = tool_result_json(ctx);
                    if id == "cross-start" {
                        *cross_in.lock().unwrap() = Some((
                            receipt["applied"] == false && !is_err,
                            receipt,
                        ));
                        Content::tool_call(
                            "coffee-start",
                            "chat_start",
                            json!({"title":"比例核对","brief":COFFEE_INPUT,"reply_in_chat":"把结论直接回在这里即可","goal_quote":"再把咖啡手冲粉水比例算一下"}),
                        )
                    } else {
                        Content::tool_call(
                            "coffee-ack",
                            "say",
                            json!({"text":"已记录咖啡比例核对。","kind":"acknowledgement"}),
                        )
                    }
                }
                ("把咖啡那项再精简一句。", None) => {
                    Content::tool_call(
                        "find-b",
                        "chat_list",
                        json!({"includeEnded": true}),
                    )
                }
                ("把咖啡那项再精简一句。", Some("chat_list")) => {
                    let raw = Content::text_only(
                        &last_tool(ctx).unwrap().content,
                        "",
                    );
                    let rows: Vec<Value> = serde_json::from_str(&raw).unwrap();
                    let b = rows
                        .iter()
                        .find(|t| t["title"] == "比例核对")
                        .expect("listed coffee task");
                    Content::tool_call(
                        "widen-send",
                        "chat_send",
                        json!({"chatId":b["id"],"text":"把结论精简为一句。","deliver_as_file":true}),
                    )
                }
                ("把咖啡那项再精简一句。", Some("chat_send")) => {
                    let (id, receipt) = tool_result_json(ctx);
                    let is_err = last_tool(ctx).unwrap().is_error;
                    if id == "widen-send" {
                        *widen_in.lock().unwrap() = Some((
                            receipt["applied"] == false && !is_err,
                            receipt.clone(),
                        ));
                        if receipt["applied"] == false {
                            let raw = Content::text_only(
                                &ctx.messages
                                    .iter()
                                    .rev()
                                    .find_map(|m| match m {
                                        Message::ToolResult(r)
                                            if r.tool_name == "chat_list" =>
                                        {
                                            Some(r.clone())
                                        }
                                        _ => None,
                                    })
                                    .unwrap()
                                    .content,
                                "",
                            );
                            let rows: Vec<Value> =
                                serde_json::from_str(&raw).unwrap();
                            let b = rows
                                .iter()
                                .find(|t| t["title"] == "比例核对")
                                .unwrap();
                            Content::tool_call(
                                "neutral-send",
                                "chat_send",
                                json!({"chatId":b["id"],"text":"把结论精简为一句。"}),
                            )
                        } else {
                            Content::tool_call(
                                "bad-ack",
                                "say",
                                json!({"text":"已改为文件交付。","kind":"acknowledgement"}),
                            )
                        }
                    } else {
                        Content::tool_call(
                            "edit-ack",
                            "say",
                            json!({"text":"已排入精简修改。","kind":"acknowledgement"}),
                        )
                    }
                }
                _ => panic!("unexpected main input {input} last {last:?}"),
            }
        } else {
            assert_chat_tools(ctx, false);
            if input.contains("绿茶") {
                Content::text(TEA_ANSWER)
            } else if input.contains("精简为一句") {
                Content::text("咖啡粉水比建议 1:15。")
            } else {
                assert!(input.contains("咖啡"));
                Content::text(COFFEE_ANSWER)
            }
        };
        respond(model, c, log.clone(), None, opts.signal.clone())
    });

    let h = open(&root, stream);
    let tea_parent = trace.submit(&h, TEA_INPUT);
    trace
        .wait(&h, "tea chat delivered", |s| {
            s.tasks.iter().any(|t| t.status == "done")
                && s.messages
                    .iter()
                    .any(|m| m.origin == "report" && m.text == TEA_ANSWER)
        })
        .await;
    let coffee_parent = trace.submit(&h, COFFEE_INPUT);
    trace
        .wait(&h, "coffee chat delivered", |s| {
            s.tasks.iter().filter(|t| t.status == "done").count() == 2
                && s.messages
                    .iter()
                    .any(|m| m.origin == "report" && m.text == COFFEE_ANSWER)
                && s.messages
                    .iter()
                    .any(|m| m.id == coffee_parent && m.status == "done")
        })
        .await;
    {
        let cross = cross_seen.lock().unwrap().clone().expect("cross receipt");
        assert!(cross.0, "cross-input quote must be refused: {cross:?}");
    }
    let edit_parent = trace.submit(&h, "把咖啡那项再精简一句。");
    let end = trace
        .wait(&h, "neutral revision delivered", |s| {
            s.tasks
                .iter()
                .any(|t| t.revision == 2 && t.status == "done")
                && s.messages
                    .iter()
                    .any(|m| m.id == edit_parent && m.status == "done")
                && s.messages.iter().any(|m| m.text == "咖啡粉水比建议 1:15。")
        })
        .await;

    let cross = cross_seen.lock().unwrap().clone().unwrap();
    assert!(cross.0 && !cross.1.get("id").is_some(), "{cross:?}");
    let widen = widen_seen.lock().unwrap().clone().expect("widen receipt");
    assert!(
        widen.0,
        "file switch without file request must be refused: {widen:?}"
    );

    let coffee = end
        .tasks
        .iter()
        .find(|t| t.source == coffee_parent)
        .expect("coffee task");
    assert_eq!(
        coffee.revision, 2,
        "refused chat_send must not advance revision"
    );
    assert_eq!(coffee.received, 2);
    assert_eq!(coffee.requests.len(), 2, "{coffee:?}");
    assert_eq!(end.tasks.len(), 2);
    assert!(end.messages.iter().all(|m| m.assets.is_empty()));
    assert_eq!(
        end.messages
            .iter()
            .filter(|m| m.origin == "report" && m.text == TEA_ANSWER)
            .count(),
        1
    );
    assert!(end.messages.iter().any(|m| m.origin == "report"
        && m.text == TEA_ANSWER
        && m.reply_to.as_deref() == Some(tea_parent.as_str())));
    assert!(!end.messages.iter().any(|m| m.text == "已改为文件交付。"));
}

const ADJ_CHAT_GOAL: &str = "比较两种方案";
const ADJ_CHAT_QUOTE: &str = "结果直接回复在这里";
const ADJ_DOC_PART: &str = "另写一份骑行攻略 Markdown 文件。";
const ADJ_DOC_BODY: &str = "# 骑行要点\n\n行前检查车辆。";
const ADJ_CHAT_ANSWER: &str = "方案甲上线快，方案乙维护省心。";

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn adjacent_independent_file_task_keeps_chat_task_chat_only() {
    let (_dir, root, trace) = Trace::new("h2-adj-scope-");
    let log = trace.clone();
    let source = format!("{ADJ_CHAT_GOAL}，{ADJ_CHAT_QUOTE}。{ADJ_DOC_PART}");
    let submitted = source.clone();
    let stream = stream_fn(move |model, ctx, opts| {
        let input = prompt(ctx);
        let last = last_tool(ctx).map(|r| r.tool_name.as_str());
        let steps = if last == Some("say") {
            vec![Content::text("done")]
        } else if input.starts_with("<task_events>") {
            let event = task_event(&input);
            if event.get("reply_in_chat").is_some() {
                assert_eq!(
                    event["reply_in_chat"]["goal"],
                    json!(ADJ_CHAT_GOAL)
                );
                assert_eq!(event["reply_in_chat"]["request"], json!(submitted));
                assert_eq!(event["files"], json!([]));
                vec![approve_current(&event)]
            } else {
                assert_eq!(event["files"].as_array().map(Vec::len), Some(1));
                vec![Content::tool_call(
                    "pub-file",
                    "say",
                    json!({"text":"骑行攻略已整理好。","complete":true}),
                )]
            }
        } else if ctx.tools.iter().any(|t| t.name == "chat_start") {
            match last {
                None => vec![
                    Content::tool_call(
                        "a",
                        "chat_start",
                        json!({"title":"方案比较","brief":"比较两种方案并给出结论","goal_quote":ADJ_CHAT_GOAL,"reply_in_chat":ADJ_CHAT_QUOTE}),
                    ),
                    Content::tool_call(
                        "b",
                        "chat_start",
                        json!({"title":"骑行攻略","brief":"另写一份骑行攻略 Markdown 文件"}),
                    ),
                ],
                Some("chat_start") => vec![Content::tool_call(
                    "ack",
                    "say",
                    json!({"text":"两项任务已记录。","kind":"acknowledgement"}),
                )],
                other => panic!("unexpected main step {other:?}"),
            }
        } else if ctx.tools.iter().any(|t| t.name == "write")
            || last == Some("execute_action")
        {
            vec![make_file(last, "cycling.md", ADJ_DOC_BODY)]
        } else {
            assert_chat_tools(ctx, false);
            vec![Content::text(ADJ_CHAT_ANSWER)]
        };
        respond_batch(model, steps, log.clone(), None, opts.signal.clone())
    });

    let h = open(&root, stream);
    let parent = trace.submit(&h, &source);
    let end = trace
        .wait(&h, "both adjacent tasks delivered", |s| {
            s.tasks.len() == 2 && terminal(s)
        })
        .await;
    assert!(end.tasks.iter().all(|t| t.status == "done"), "{end:?}");
    let reports: Vec<_> = end
        .messages
        .iter()
        .filter(|m| m.origin == "report" && m.assets.is_empty())
        .collect();
    assert_eq!(reports.len(), 1, "{end:?}");
    assert_eq!(reports[0].text, ADJ_CHAT_ANSWER);
    assert_eq!(reports[0].reply_to.as_deref(), Some(parent.as_str()));
    let files: Vec<_> = end
        .messages
        .iter()
        .filter(|m| !m.assets.is_empty())
        .collect();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].assets.len(), 1);
    assert_eq!(
        h.open_asset(&parent, &files[0].assets[0].id).unwrap(),
        ADJ_DOC_BODY.as_bytes()
    );
}

const PDF_INIT: &str = "请比较高铁和飞机，只在主聊回复，不创建文件。";
const PDF_INIT_ANSWER: &str = "高铁适合中短途，飞机适合远程。";
const PDF_SWITCH_USER: &str = "请把比较结果导出成一份 PDF 文件。";
const PDF_DRAFT: &str = "高铁与飞机的比较文字草稿，不应直接交付。";
const PDF_BODY: &str = "PDF 导出内容：高铁与飞机对比。";
const NEUTRAL_USER: &str = "标题改短一点。";
const NEUTRAL_RELAY: &str = "把这项任务的标题精简一下";

#[derive(Default)]
struct SwitchObservations {
    omit_refused: Vec<bool>,
    omit_count: usize,
    fix_revs: Vec<u64>,
    neutral_ok: Vec<bool>,
    review_updates: Vec<(usize, bool, bool, bool, bool)>,
    file_work_turns: usize,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn omitted_deliver_as_file_refused_and_corrected_without_duplicate_or_chat_leak()
 {
    // (relay_brief, scenario): 0 = plain say on rev2, 1 = say with reply_for on rev2,
    // 2 = subsequent neutral edit then document_for redo and real file delivery.
    for (relay_brief, scenario) in [
        (PDF_SWITCH_USER, 0u8),
        ("把比较结果导出为 PDF", 1u8),
        ("把比较结果导出为 PDF", 2u8),
    ] {
        let (_dir, root, trace) = Trace::new("h2-pdf-switch-");
        let log = trace.clone();
        let obs =
            Arc::new(std::sync::Mutex::new(SwitchObservations::default()));
        let obs_in = obs.clone();
        let task_id = Arc::new(std::sync::Mutex::new(String::new()));
        let tid_in = task_id.clone();
        let chat_work = Arc::new(AtomicUsize::new(0));
        let chat_work_in = chat_work.clone();

        let stream = stream_fn(move |model, ctx, opts| {
            let input = prompt(ctx);
            let last = last_tool(ctx).map(|r| r.tool_name.as_str());
            let last_id = last_tool(ctx).map(|r| r.tool_call_id.as_str());
            let list_ids = |ctx: &Context| -> String {
                let raw =
                    Content::text_only(&last_tool(ctx).unwrap().content, "");
                let rows: Vec<Value> =
                    serde_json::from_str(&raw).unwrap_or_default();
                rows.iter()
                    .find(|t| t["title"] == "出行比较")
                    .and_then(|t| t["id"].as_str())
                    .unwrap_or("")
                    .to_owned()
            };
            let c = if last == Some("say") {
                Content::text("done")
            } else if input.starts_with("<task_events>") {
                let event = task_event(&input);
                if let Some(chat) = event.get("reply_in_chat") {
                    let update = &chat["update"];
                    if update.is_object() {
                        let reqs_len =
                            event["requests"].as_array().map_or(0, Vec::len);
                        let say_schema = ctx
                            .tools
                            .iter()
                            .find(|t| t.name == "say")
                            .unwrap()
                            .parameters
                            .as_value()
                            .clone();
                        let send_schema = ctx
                            .tools
                            .iter()
                            .find(|t| t.name == "chat_send")
                            .unwrap()
                            .parameters
                            .as_value()
                            .clone();
                        obs_in.lock().unwrap().review_updates.push((
                            reqs_len,
                            update["allow_reply"] == true,
                            update["allow_document"] == true,
                            say_schema["properties"].get("reply_for").is_some(),
                            send_schema["properties"]
                                .get("document_for")
                                .is_some(),
                        ));
                        if reqs_len == 1 {
                            approve_current(&event)
                        } else if scenario < 2 {
                            let args = if scenario == 0 {
                                json!({"complete":true})
                            } else {
                                json!({"complete":true,"reply_for":update["for_input"]})
                            };
                            Content::tool_call("bad-say", "say", args)
                        } else if reqs_len == 2 {
                            Content::text("awaiting later user turn")
                        } else if update["allow_document"] == true {
                            Content::tool_call(
                                "redo-doc",
                                "chat_send",
                                json!({"chatId":event["task"],"document_for":update["for_input"],"text":"按本次要求导出 PDF 文件"}),
                            )
                        } else {
                            Content::text("format unresolved")
                        }
                    } else {
                        approve_current(&event)
                    }
                } else if event["files"]
                    .as_array()
                    .is_some_and(|f| !f.is_empty())
                {
                    Content::tool_call(
                        "pub-pdf",
                        "say",
                        json!({"text":"PDF 文件已生成，请查看。","complete":true}),
                    )
                } else {
                    Content::tool_call(
                        "pub-empty",
                        "say",
                        json!({"text":"","complete":true}),
                    )
                }
            } else if ctx.tools.iter().any(|t| t.name == "chat_start") {
                if input == PDF_INIT {
                    match last {
                        None => Content::tool_call(
                            "init-start",
                            "chat_start",
                            json!({"title":"出行比较","brief":PDF_INIT,"reply_in_chat":"只在主聊回复，不创建文件"}),
                        ),
                        Some("chat_start") => Content::tool_call(
                            "init-ack",
                            "say",
                            json!({"text":"已记录比较。","kind":"acknowledgement"}),
                        ),
                        _ => Content::text("done"),
                    }
                } else if input == PDF_SWITCH_USER {
                    match last_id {
                        None => Content::tool_call(
                            "list-pdf",
                            "chat_list",
                            json!({"includeEnded": true}),
                        ),
                        Some("list-pdf") => {
                            let tid = list_ids(ctx);
                            *tid_in.lock().unwrap() = tid.clone();
                            Content::tool_call(
                                "omit-file",
                                "chat_send",
                                json!({"chatId":tid,"text":relay_brief}),
                            )
                        }
                        Some("omit-file") => {
                            let (id, receipt) = tool_result_json(ctx);
                            let is_err = last_tool(ctx).unwrap().is_error;
                            let tid = tid_in.lock().unwrap().clone();
                            let mut o = obs_in.lock().unwrap();
                            o.omit_count += 1;
                            let refused =
                                receipt["applied"] == false && !is_err;
                            o.omit_refused.push(refused);
                            drop(o);
                            if refused && id == "omit-file" {
                                Content::tool_call(
                                    "fix-file",
                                    "chat_send",
                                    json!({"chatId":tid,"text":relay_brief,"deliver_as_file":true}),
                                )
                            } else {
                                Content::tool_call(
                                    "bad-ack",
                                    "say",
                                    json!({"text":"已改为文件。","kind":"answer"}),
                                )
                            }
                        }
                        Some("fix-file") => {
                            let (_, receipt) = tool_result_json(ctx);
                            obs_in.lock().unwrap().fix_revs.push(
                                receipt["revision"].as_u64().unwrap_or(0),
                            );
                            Content::tool_call(
                                "fix-ack",
                                "say",
                                json!({"text":"已安排导出文件。","kind":"acknowledgement"}),
                            )
                        }
                        _ => Content::text("done"),
                    }
                } else if input == NEUTRAL_USER {
                    match last_id {
                        None => Content::tool_call(
                            "list-neutral",
                            "chat_list",
                            json!({}),
                        ),
                        Some("list-neutral") => {
                            let tid = tid_in.lock().unwrap().clone();
                            Content::tool_call(
                                "neutral-send",
                                "chat_send",
                                json!({"chatId":tid,"text":NEUTRAL_RELAY}),
                            )
                        }
                        Some("neutral-send") => {
                            let (_, receipt) = tool_result_json(ctx);
                            obs_in.lock().unwrap().neutral_ok.push(
                                receipt["id"].is_string()
                                    && receipt["applied"] != false,
                            );
                            Content::tool_call(
                                "neutral-ack",
                                "say",
                                json!({"text":"已记录修改。","kind":"acknowledgement"}),
                            )
                        }
                        _ => Content::text("done"),
                    }
                } else {
                    Content::text("done")
                }
            } else if ctx.tools.iter().any(|t| t.name == "write")
                || last == Some("execute_action")
            {
                if last.is_none() {
                    obs_in.lock().unwrap().file_work_turns += 1;
                }
                make_file(last, "report.md", PDF_BODY)
            } else {
                assert_chat_tools(ctx, false);
                let n = chat_work_in.fetch_add(1, Ordering::SeqCst);
                Content::text(if n == 0 { PDF_INIT_ANSWER } else { PDF_DRAFT })
            };
            respond(model, c, log.clone(), None, opts.signal.clone())
        });

        let h = open(&root, stream);
        let init_parent = trace.submit(&h, PDF_INIT);
        trace
            .wait(&h, "initial chat answer", |s| {
                s.tasks.iter().any(|t| t.status == "done")
                    && s.messages.iter().any(|m| {
                        m.text == PDF_INIT_ANSWER && m.origin == "report"
                    })
            })
            .await;

        let pdf_parent = trace.submit(&h, PDF_SWITCH_USER);
        if scenario < 2 {
            let end = trace
                .wait(&h, "unapproved chat text refused", |s| {
                    s.messages
                        .iter()
                        .any(|m| m.id == pdf_parent && m.status == "done")
                        && terminal(s)
                })
                .await;
            let o = obs.lock().unwrap();
            assert_eq!(o.omit_count, 1, "omit-file must be attempted once");
            assert_eq!(
                o.omit_refused,
                vec![true],
                "omit deliver_as_file must be refused"
            );
            assert_eq!(
                o.fix_revs,
                vec![2],
                "correction applies exactly one amendment"
            );
            let task = &end.tasks[0];
            assert_ne!(
                task.status, "done",
                "text without PDF must not publish: {end:?}"
            );
            assert_eq!(task.revision, 2);
            assert_eq!(
                task.requests.len(),
                2,
                "refused send must not be recorded: {task:?}"
            );
            assert_eq!(
                task.requests
                    .iter()
                    .filter(|r| r.parent == pdf_parent)
                    .count(),
                1
            );
            assert!(
                !end.messages
                    .iter()
                    .any(|m| m.text == PDF_DRAFT || !m.assets.is_empty())
            );
            assert!(o.review_updates.iter().any(
                |(reqs, reply, doc, reply_prop, doc_prop)| {
                    *reqs == 2 && !*reply && *doc && !*reply_prop && *doc_prop
                }
            ));
            continue;
        }

        trace
            .wait(&h, "file switch amendment landed", |s| {
                s.messages
                    .iter()
                    .any(|m| m.id == pdf_parent && m.status == "done")
                    && s.tasks.iter().any(|t| t.revision == 2)
            })
            .await;
        let neutral_parent = trace.submit(&h, NEUTRAL_USER);
        let end = trace
            .wait(&h, "real PDF delivered after neutral edit", |s| {
                s.tasks.iter().any(|t| {
                    t.status == "done"
                        && t.requests.iter().any(|r| r.parent == neutral_parent)
                }) && s
                    .messages
                    .iter()
                    .any(|m| m.id == neutral_parent && m.status == "done")
            })
            .await;

        let o = obs.lock().unwrap();
        assert_eq!(o.omit_count, 1);
        assert_eq!(o.omit_refused, vec![true]);
        assert_eq!(o.fix_revs, vec![2]);
        assert_eq!(o.neutral_ok, vec![true]);
        assert_eq!(
            o.file_work_turns, 1,
            "file Work must run once for the switch"
        );
        assert!(
            o.review_updates.iter().any(|(reqs, reply, doc, _, _)| {
                *reqs == 3 && !*reply && *doc
            }),
            "neutral follow-up must keep pending file requirement: {:?}",
            o.review_updates
        );
        let task = &end.tasks[0];
        assert_eq!((task.revision, task.received), (4, 4));
        assert_eq!(task.requests.len(), 3, "{task:?}");
        assert_eq!(task.requests[0].parent, init_parent);
        assert_eq!(task.requests[1].parent, pdf_parent);
        assert_eq!(task.requests[2].parent, neutral_parent);
        assert!(
            serde_json::to_value(task)
                .unwrap()
                .get("chat_reply")
                .is_none()
        );
        assert!(!end.messages.iter().any(|m| m.text == PDF_DRAFT));
        let files: Vec<_> = end
            .messages
            .iter()
            .filter(|m| !m.assets.is_empty())
            .collect();
        assert_eq!(files.len(), 1, "{end:?}");
        assert_eq!(files[0].assets.len(), 1);
        assert_eq!(files[0].reply_to.as_deref(), Some(neutral_parent.as_str()));
        assert_eq!(
            h.open_asset(&neutral_parent, &files[0].assets[0].id)
                .unwrap(),
            PDF_BODY.as_bytes()
        );
        let main_reports: Vec<_> = end
            .messages
            .iter()
            .filter(|m| m.origin == "report" && m.assets.is_empty())
            .collect();
        assert_eq!(main_reports.len(), 1);
        assert_eq!(main_reports[0].text, PDF_INIT_ANSWER);
        drop(h);
        let reopened = open(
            &root,
            stream_fn(|_, _, _| panic!("reopen must not call model")),
        );
        assert_eq!(
            serde_json::to_value(reopened.snapshot().unwrap()).unwrap(),
            serde_json::to_value(&end).unwrap()
        );
    }
}

const GUARD_INIT: &str = "请比较方案，只在主聊回复。";
const GUARD_INIT_ANSWER: &str = "方案甲实施更快，方案乙长期维护成本更低。";
const GUARD_PDF_SAVE: &str = "把比较结果保存成 PDF 文件。";
const GUARD_MIXED_SEND: &str = "请生成一份 PDF 文件。只在主聊回复。";
const GUARD_WITHDRAW_CHAT: &str = "不要在聊天里回复了，把第三点改短。";
const GUARD_UNSENT_DRAFT: &str = "未切换为真实文件前的文字草稿，禁止直接交付。";

#[derive(Default)]
struct GuardBoundaryObs {
    start_refusals: Vec<(&'static str, bool, Value)>,
    mixed_send_refused: Option<(bool, Value)>,
    withdraw_send_refused: Option<(bool, Value)>,
    omit_save_refused: Option<(bool, Value)>,
    conflict_resend: Option<(bool, Value)>,
    idempotent_resend_rev: Option<u64>,
    review_saw_doc_only: bool,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn conservative_delivery_guards_and_duplicate_update_conflict_at_public_boundary()
 {
    let (_dir, root, trace) = Trace::new("h2-guard-boundary-");
    let log = trace.clone();
    let obs = Arc::new(std::sync::Mutex::new(GuardBoundaryObs::default()));
    let obs_in = obs.clone();
    let task_id = Arc::new(std::sync::Mutex::new(String::new()));
    let tid_in = task_id.clone();

    let bad_starts: &[(
        &'static str,
        &'static str,
        &'static str,
        &'static str,
        Option<&'static str>,
    )] = &[
        (
            "negated-md-pdf",
            "请比较方案。不要 Markdown 而生成 PDF 文件。",
            "比较方案",
            "不要 Markdown 而生成 PDF 文件",
            Some("请比较方案"),
        ),
        (
            "negated-zh-here",
            "请比较方案，不要发在这里。",
            "比较方案",
            "不要发在这里",
            Some("请比较方案"),
        ),
        (
            "negated-en-here",
            "Compare options, do not post here.",
            "Compare options",
            "do not post here",
            Some("Compare options"),
        ),
        (
            "bare-en-here",
            "Analyze customer reply latency, here are the constraints.",
            "Analyze customer reply latency",
            "here are the constraints",
            Some("Analyze customer reply latency"),
        ),
        (
            "late-en-negation",
            "Answer this and do not reply in chat",
            "Answer this and do not reply in chat",
            "Answer this and do not reply in chat",
            None,
        ),
        (
            "give-pdf-conflict",
            "请比较方案，同时给我一份 PDF 文件，结果直接回复在这里。",
            "比较方案",
            "结果直接回复在这里",
            Some("请比较方案"),
        ),
    ];
    let bad_lookup: Vec<_> = bad_starts.to_vec();

    let stream = stream_fn(move |model, ctx, opts| {
        let input = prompt(ctx);
        let last = last_tool(ctx).map(|r| r.tool_name.as_str());
        let last_id = last_tool(ctx).map(|r| r.tool_call_id.as_str());
        let c = if last == Some("say") {
            Content::text("done")
        } else if input.starts_with("<task_events>") {
            let event = task_event(&input);
            let update = &event["reply_in_chat"]["update"];
            if update.is_object() {
                let say_schema = ctx
                    .tools
                    .iter()
                    .find(|t| t.name == "say")
                    .unwrap()
                    .parameters
                    .as_value();
                let send_schema = ctx
                    .tools
                    .iter()
                    .find(|t| t.name == "chat_send")
                    .unwrap()
                    .parameters
                    .as_value();
                if update["allow_reply"] == false
                    && update["allow_document"] == true
                    && say_schema["properties"].get("reply_for").is_none()
                    && send_schema["properties"].get("document_for").is_some()
                {
                    obs_in.lock().unwrap().review_saw_doc_only = true;
                }
                Content::tool_call(
                    "hold-for-doc",
                    "say",
                    json!({"complete":false,"gap":"confirmation","text":""}),
                )
            } else {
                approve_current(&event)
            }
        } else if ctx.tools.iter().any(|t| t.name == "chat_start") {
            if let Some(&(label, _, brief, quote, goal)) =
                bad_lookup.iter().find(|(_, src, _, _, _)| *src == input)
            {
                match last {
                    None => {
                        let mut args = json!({
                            "title": "核对",
                            "brief": brief,
                            "reply_in_chat": quote
                        });
                        if let Some(g) = goal {
                            args["goal_quote"] = json!(g);
                        }
                        Content::tool_call("bad-start", "chat_start", args)
                    }
                    Some("chat_start") => {
                        let is_err = last_tool(ctx).unwrap().is_error;
                        let (_, receipt) = tool_result_json(ctx);
                        obs_in.lock().unwrap().start_refusals.push((
                            label,
                            receipt["applied"] == false && !is_err,
                            receipt,
                        ));
                        Content::tool_call(
                            "clarify",
                            "say",
                            json!({"text":"请确认是否需要以文件形式交付。","kind":"clarification"}),
                        )
                    }
                    other => panic!("unexpected bad-start step {other:?}"),
                }
            } else if input == GUARD_INIT {
                match last {
                    None => Content::tool_call(
                        "init-start",
                        "chat_start",
                        json!({"title":"方案比较","brief":GUARD_INIT,"reply_in_chat":"只在主聊回复"}),
                    ),
                    Some("chat_start") => {
                        let (_, receipt) = tool_result_json(ctx);
                        *tid_in.lock().unwrap() =
                            receipt["id"].as_str().unwrap_or("").to_owned();
                        Content::tool_call(
                            "init-ack",
                            "say",
                            json!({"text":"已记录方案比较。","kind":"acknowledgement"}),
                        )
                    }
                    other => panic!("unexpected init step {other:?}"),
                }
            } else if input == GUARD_MIXED_SEND {
                let tid = tid_in.lock().unwrap().clone();
                match last {
                    None => Content::tool_call(
                        "mixed-send",
                        "chat_send",
                        json!({"chatId":tid,"text":"只在主聊回复","reply_in_chat":"只在主聊回复"}),
                    ),
                    Some("chat_send") => {
                        let is_err = last_tool(ctx).unwrap().is_error;
                        let (_, receipt) = tool_result_json(ctx);
                        obs_in.lock().unwrap().mixed_send_refused = Some((
                            receipt["applied"] == false && !is_err,
                            receipt,
                        ));
                        Content::tool_call(
                            "mixed-clarify",
                            "say",
                            json!({"text":"请确认是需要 PDF 文件还是主聊回复。","kind":"clarification"}),
                        )
                    }
                    other => panic!("unexpected mixed step {other:?}"),
                }
            } else if input == GUARD_WITHDRAW_CHAT {
                let tid = tid_in.lock().unwrap().clone();
                match last {
                    None => Content::tool_call(
                        "withdraw-send",
                        "chat_send",
                        json!({"chatId":tid,"text":"把第三点改短。"}),
                    ),
                    Some("chat_send") => {
                        let is_err = last_tool(ctx).unwrap().is_error;
                        let (_, receipt) = tool_result_json(ctx);
                        obs_in.lock().unwrap().withdraw_send_refused = Some((
                            receipt["applied"] == false && !is_err,
                            receipt,
                        ));
                        Content::tool_call(
                            "withdraw-clarify",
                            "say",
                            json!({"text":"已暂停按聊天回复，请确认是否改为文件交付。","kind":"clarification"}),
                        )
                    }
                    other => panic!("unexpected withdraw step {other:?}"),
                }
            } else if input == GUARD_PDF_SAVE {
                let tid = tid_in.lock().unwrap().clone();
                match last_id {
                    None => Content::tool_call(
                        "omit-save",
                        "chat_send",
                        json!({"chatId":tid,"text":"把比较结果保存成 PDF"}),
                    ),
                    Some("omit-save") => {
                        let is_err = last_tool(ctx).unwrap().is_error;
                        let (_, receipt) = tool_result_json(ctx);
                        obs_in.lock().unwrap().omit_save_refused = Some((
                            receipt["applied"] == false && !is_err,
                            receipt,
                        ));
                        Content::tool_call(
                            "explicit-save",
                            "chat_send",
                            json!({"chatId":tid,"text":"把比较结果保存成 PDF","deliver_as_file":true}),
                        )
                    }
                    Some("explicit-save") => Content::tool_call(
                        "conflict-resend",
                        "chat_send",
                        json!({"chatId":tid,"text":"把比较结果保存成 PDF"}),
                    ),
                    Some("conflict-resend") => {
                        let is_err = last_tool(ctx).unwrap().is_error;
                        let (_, receipt) = tool_result_json(ctx);
                        obs_in.lock().unwrap().conflict_resend = Some((
                            receipt["applied"] == false && !is_err,
                            receipt,
                        ));
                        Content::tool_call(
                            "same-resend",
                            "chat_send",
                            json!({"chatId":tid,"text":"把比较结果保存成 PDF","deliver_as_file":true}),
                        )
                    }
                    Some("same-resend") => {
                        let (_, receipt) = tool_result_json(ctx);
                        obs_in.lock().unwrap().idempotent_resend_rev =
                            receipt["revision"].as_u64();
                        Content::tool_call(
                            "save-ack",
                            "say",
                            json!({"text":"已记录保存为 PDF 文件。","kind":"acknowledgement"}),
                        )
                    }
                    other => panic!("unexpected save step {other:?}"),
                }
            } else {
                panic!("unexpected main input {input}");
            }
        } else {
            assert_chat_tools(ctx, false);
            if input.contains("保存成 PDF") {
                Content::text(GUARD_UNSENT_DRAFT)
            } else {
                Content::text(GUARD_INIT_ANSWER)
            }
        };
        respond(model, c, log.clone(), None, opts.signal.clone())
    });

    let h = open(&root, stream);
    for &(_, source, _, _, _) in bad_starts {
        let p = trace.submit(&h, source);
        let snap = trace
            .wait(&h, "bad start clarified", |s| {
                s.messages.iter().any(|m| m.id == p && m.status == "done")
            })
            .await;
        assert!(
            snap.tasks.is_empty(),
            "refused input must create zero tasks: {source}"
        );
    }

    let init_parent = trace.submit(&h, GUARD_INIT);
    trace
        .wait(&h, "initial chat done", |s| {
            s.tasks.len() == 1
                && s.tasks[0].status == "done"
                && s.messages
                    .iter()
                    .any(|m| m.id == init_parent && m.status == "done")
        })
        .await;

    let mixed_parent = trace.submit(&h, GUARD_MIXED_SEND);
    let after_mixed = trace
        .wait(&h, "mixed send clarified", |s| {
            s.messages
                .iter()
                .any(|m| m.id == mixed_parent && m.status == "done")
        })
        .await;
    assert_eq!(after_mixed.tasks[0].revision, 1);

    let withdraw_parent = trace.submit(&h, GUARD_WITHDRAW_CHAT);
    let after_withdraw = trace
        .wait(&h, "withdraw send clarified", |s| {
            s.messages
                .iter()
                .any(|m| m.id == withdraw_parent && m.status == "done")
        })
        .await;
    assert_eq!(after_withdraw.tasks[0].revision, 1);

    let save_parent = trace.submit(&h, GUARD_PDF_SAVE);
    let end = trace
        .wait(&h, "save switch reviewed", |s| {
            s.messages
                .iter()
                .any(|m| m.id == save_parent && m.status == "done")
                && s.tasks[0].revision == 2
                && terminal(s)
        })
        .await;

    let o = obs.lock().unwrap();
    assert_eq!(o.start_refusals.len(), bad_starts.len());
    for (label, refused, receipt) in &o.start_refusals {
        assert!(
            *refused,
            "{label} must be refused with applied:false, got {receipt:?}"
        );
    }
    let mixed = o.mixed_send_refused.as_ref().expect("mixed refusal");
    assert!(mixed.0, "mixed chat_send must be refused: {mixed:?}");
    let withdraw = o.withdraw_send_refused.as_ref().expect("withdraw refusal");
    assert!(
        withdraw.0,
        "omitted-flag chat negation must be refused: {withdraw:?}"
    );
    let omit = o.omit_save_refused.as_ref().expect("omit save refusal");
    assert!(
        omit.0,
        "omitted deliver_as_file on save-PDF must be refused: {omit:?}"
    );
    let conflict = o.conflict_resend.as_ref().expect("conflict resend");
    assert!(
        conflict.0 && conflict.1["error"] == "delivery_conflict",
        "conflicting duplicate chat_send must return delivery_conflict: {conflict:?}"
    );
    assert_eq!(o.idempotent_resend_rev, Some(2));
    assert!(o.review_saw_doc_only);

    let task = &end.tasks[0];
    assert_eq!(task.revision, 2);
    assert_eq!(task.requests.len(), 2);
    assert_eq!(task.status, "incomplete");
    assert!(!end.messages.iter().any(|m| m.text == GUARD_UNSENT_DRAFT));
    assert!(end.messages.iter().all(|m| m.assets.is_empty()));
    drop(h);
    let closed = Harness::read_snapshot(&root, OWNER).unwrap();
    assert_eq!(
        serde_json::to_value(&closed).unwrap(),
        serde_json::to_value(&end).unwrap()
    );
}
