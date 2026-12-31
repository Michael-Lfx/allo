//! Controlled Pi-Rust StreamFn tests for proactive wait events (#895 A3).
use super::*;
use flowy_pa_harness::{ApprovedAction, InputKind as IK};
fn pi(
    f: impl Fn(&str, Option<&str>, &str) -> Vec<Content> + Send + Sync + 'static,
) -> (StreamFn, Arc<Notify>) {
    let seq = AtomicUsize::new(0);
    let n = Arc::new(Notify::new());
    let wake = n.clone();
    let st = stream_fn(move |m, ctx, opts| {
        let s = opts.session_id.clone().unwrap_or_default();
        let l = last_tool_result(ctx).map(|x| x.0);
        let c = f(&s, l.as_deref(), &user_text(ctx));
        emit_blocks(m, c, &seq, &wake)
    });
    (st, n)
}
fn card_fwd(id: String) -> Vec<Content> {
    call("card_forward", json!({"cardId": id}))
}
fn rc(name: &str, j: &str) -> Vec<Content> {
    call(name, serde_json::from_str(j).unwrap())
}
fn cnt(s: &Snapshot, o: &str) -> usize {
    s.messages.iter().filter(|m| m.origin == o).count()
}
fn tst(s: &Snapshot, id: &str, st: &str) -> bool {
    s.tasks.iter().any(|t| t.id == id && t.status == st)
}
fn ok(s: &Snapshot, id: &str) -> bool {
    s.messages.iter().any(|m| m.id == id && m.status == "done")
}
fn cw(s: &Snapshot) -> (String, String) {
    let t = s.tasks.iter().find(|t| t.status == "waiting").unwrap();
    (t.id.clone(), t.waiting.as_ref().unwrap().wait_id.clone())
}
fn sub(h: &Harness, tid: &str, k: IK, t: &str, w: &str) {
    let id = uuid::Uuid::now_v7().to_string();
    let rev = h
        .snapshot()
        .unwrap()
        .tasks
        .iter()
        .find(|x| x.id == tid)
        .map(|x| x.revision.to_string())
        .unwrap_or_else(|| "1".into());
    let v = json!({"inputId":id,"taskId":tid,"expectedRevision":rev,"kind":k,"text":t,"uploadIds":[],"waitId":w});
    h.input_submit(serde_json::from_value(v).unwrap()).unwrap();
}
async fn reopen(
    dir: &std::path::Path,
    owner: &str,
    stream: StreamFn,
) -> Harness {
    let mut opened = None;
    for _ in 0..40 {
        if let Ok(h) = Harness::open(dir, owner, local_model(), stream.clone())
        {
            opened = Some(h);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    opened.expect("reopen workspace")
}

const FW: &str = "forward";
fn is_ah(m: &flowy_pa_harness::Message) -> bool {
    m.origin == "notice" && m.wait_id.is_some()
}
fn cnt_ah(s: &Snapshot) -> usize {
    s.messages.iter().filter(|m| is_ah(m)).count()
}
fn valid_origins(s: &Snapshot) -> bool {
    s.messages.iter().all(|m| {
        matches!(
            m.origin.as_str(),
            "user" | "main" | "work" | "forward" | "report" | "notice"
        )
    })
}
fn assert_no_leak(text: &str) {
    for secret in ["boss-secret", "私密审批正文", "199.50", "mail:send"] {
        assert!(!text.contains(secret), "leaked {secret}");
    }
}
fn grant_action(
    h: &Harness,
    allow: Arc<std::sync::atomic::AtomicBool>,
    exec: Arc<AtomicUsize>,
) {
    h.register_action(ApprovedAction {
        name: "mail:send".into(),
        scope: "mail".into(),
        authorize: Arc::new(move |_| allow.load(Ordering::Acquire)),
        execute: Arc::new(move |_| {
            exec.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }),
    })
    .unwrap();
}
const C_START: &str = r#"{"title":"预算核对","brief":"请核对年度预算"}"#;
const C_Q: &str = r#"{"questions":[{"id":"q","type":"text","question":"请确认最终预算上限是多少万元？"}]}"#;
const C_WRITE: &str = r#"{"name":"b.md","content":"预算八十万"}"#;
const C_SHOW: &str =
    r#"{"action_name":"core:show_file","json_args":{"path":"b.md"}}"#;
const C_OK: &str = r#"{"text":"好的。","kind":"answer"}"#;
const C_DONE: &str = r#"{"text":"已交付。","complete":true}"#;
const C_APPR: &str = r#"{"action_name":"mail:send","json_args":{"target":"boss-secret@example.invalid","content":"私密审批正文-绝不进主聊","fee":"199.50"}}"#;
const C_M1: &str = r#"{"title":"报价外发","brief":"给客户发报价邮件"}"#;
const C_M2: &str = r#"{"title":"报价外发","brief":"再发一封报价邮件"}"#;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn question_forwarded_once_and_stale_after_answer_or_reopen() {
    tokio::time::timeout(Duration::from_secs(60), async {
        const START: &str = "请核对年度预算并出一份文档。";
        const ASK: &str = "请把那个问题转给我看看";
        const AGAIN: &str = "再把刚才的问题转来";
        const Q: &str = "请确认最终预算上限是多少万元？";
        let dir = tempfile::tempdir().unwrap();
        let chats = Arc::new(AtomicUsize::new(0));
        let wslot = Arc::new(Mutex::new(String::new()));
        let (stream, n) = {
            let (chats, wslot) = (chats.clone(), wslot.clone());
            pi(move |s, last, u| {
                if s.starts_with("chat/") {
                    if last.is_none() {
                        chats.fetch_add(1, Ordering::SeqCst);
                    }
                    return match (u, last) {
                        (START, None) => rc("chat_start", C_START),
                        (ASK | AGAIN, None) => {
                            card_fwd(wslot.lock().unwrap().clone())
                        }
                        (_, Some("say")) => vec![Content::text("done")],
                        _ => rc("say", C_OK),
                    };
                }
                if s.starts_with("work/") {
                    return match (!s.ends_with("/1"), last) {
                        (false, None) => rc("ask_question", C_Q),
                        (false, _) => vec![Content::text("等待答复。")],
                        (true, None) => rc("write", C_WRITE),
                        (true, Some("write")) => rc("execute_action", C_SHOW),
                        (true, _) => vec![Content::text("预算已核对。")],
                    };
                }
                rc("say", C_DONE)
            })
        };
        let h = Harness::open(dir.path(), "a3q", local_model(), stream.clone())
            .unwrap();
        let src = h.submit(START).unwrap();
        let s1 = wait_snap(&h, &n, "question forwarded", |s| {
            cnt(s, FW) == 1 && ok(s, &src)
        })
        .await;
        let (tid, wid) = cw(&s1);
        let prompt = s1
            .tasks
            .iter()
            .find(|t| t.id == tid)
            .unwrap()
            .waiting
            .as_ref()
            .unwrap()
            .prompt
            .clone();
        *wslot.lock().unwrap() = wid.clone();
        let fm = s1.messages.iter().find(|m| m.origin == FW).unwrap();
        assert!(fm.text == prompt && prompt.contains(Q));
        assert!(
            fm.wait_id.as_deref() == Some(wid.as_str())
                && tst(&s1, &tid, "waiting")
        );
        assert_eq!(fm.reply_to.as_deref(), Some(src.as_str()));
        assert!(fm.task_id.is_none() && cnt(&s1, "user") == 1);
        let base = chats.load(Ordering::SeqCst);
        tokio::time::sleep(Duration::from_millis(2_400)).await;
        assert_eq!(chats.load(Ordering::SeqCst), base);
        drop(h);
        let h2 = reopen(dir.path(), "a3q", stream).await;
        tokio::time::sleep(Duration::from_millis(2_400)).await;
        assert_eq!(cnt(&h2.snapshot().unwrap(), FW), 1);
        let q1 = h2.submit(ASK).unwrap();
        let s2 =
            wait_snap(&h2, &n, "manual forward answered", |s| ok(s, &q1)).await;
        assert_eq!(cnt(&s2, FW), 1);
        sub(&h2, &tid, IK::Message, "预算上限定为八十万元。", &wid);
        wait_snap(&h2, &n, "task done after answer", |s| tst(s, &tid, "done"))
            .await;
        let q2 = h2.submit(AGAIN).unwrap();
        let s3 =
            wait_snap(&h2, &n, "stale forward answered", |s| ok(s, &q2)).await;
        tokio::time::sleep(Duration::from_millis(2_400)).await;
        assert_eq!(cnt(&h2.snapshot().unwrap(), FW), 1);
        assert_eq!(cnt(&s3, FW), 1);
        drop(h2);
    })
    .await
    .expect("question forward test must finish in time");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn approval_hint_safe_revoke_decline_and_text_never_authorizes() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let dir = tempfile::tempdir().unwrap();
        let (stream, n) = pi(|s, last, u| {
            if s.starts_with("chat/") {
                return match (u, last) {
                    ("发两份报价邮件", None) => rc("chat_start", C_M1),
                    ("再发一封报价邮件", None) => {
                        rc("chat_start", C_M2)
                    }
                    (_, Some("say")) => vec![Content::text("done")],
                    _ => rc("say", C_OK),
                };
            }
            if s.starts_with("work/") {
                return match last {
                    None => rc("execute_action", C_APPR),
                    _ => vec![Content::text("等待审批。")],
                };
            }
            panic!("no report model: {s}");
        });
        let h =
            Harness::open(dir.path(), "a3-ap", local_model(), stream).unwrap();
        let exec = Arc::new(AtomicUsize::new(0));
        let allow = Arc::new(std::sync::atomic::AtomicBool::new(true));
        grant_action(&h, allow.clone(), exec.clone());
        let f1 = h.submit("发两份报价邮件").unwrap();
        let w1 = wait_snap(&h, &n, "first approval waiting", |s| {
            ok(s, &f1)
                && s.tasks.iter().any(|t| {
                    t.status == "waiting"
                        && t.waiting
                            .as_ref()
                            .is_some_and(|w| w.kind == "approval")
                })
        })
        .await;
        let (tid1, wid1) = cw(&w1);
        allow.store(false, Ordering::Release);
        tokio::time::sleep(Duration::from_millis(2_600)).await;
        assert_eq!(cnt_ah(&h.snapshot().unwrap()), 0);
        sub(&h, &tid1, IK::Decline, "", &wid1);
        allow.store(true, Ordering::Release);
        assert!(tst(&h.snapshot().unwrap(), &tid1, "stopped"));
        let second = h.submit("再发一封报价邮件").unwrap();
        let w2 = wait_snap(&h, &n, "second approval hint", |s| {
            cnt_ah(s) == 1
                && ok(s, &second)
                && s.tasks.iter().any(|t| {
                    t.id != tid1
                        && t.status == "waiting"
                        && t.waiting
                            .as_ref()
                            .is_some_and(|w| w.kind == "approval")
                })
        })
        .await;
        let (tid2, wid2) = cw(&w2);
        let hint = w2
            .messages
            .iter()
            .find(|m| is_ah(m) && m.wait_id.as_deref() == Some(wid2.as_str()))
            .unwrap();
        assert!(
            hint.origin == "notice"
                && hint.task_id.is_none()
                && cnt_ah(&w2) == 1
                && cnt(&w2, FW) == 0
                && valid_origins(&w2)
        );
        assert!(!w2.messages.iter().any(|m| m.origin == "approval_wait"));
        assert_no_leak(&hint.text);
        assert!(tst(&w2, &tid2, "waiting") && exec.load(Ordering::SeqCst) == 0);
        // Ordinary notices with the same origin (even same text) are distinct and
        // never deduplicated away or counted as approval hints.
        h.publish_notice("a3-plain", "普通系统通知").unwrap();
        h.publish_notice("a3-plain-copy", &hint.text).unwrap();
        let mixed = h.snapshot().unwrap();
        assert_eq!(cnt_ah(&mixed), 1);
        assert_eq!(
            mixed
                .messages
                .iter()
                .filter(|m| m.origin == "notice" && m.wait_id.is_none())
                .count(),
            2
        );
        assert!(h.notice_get("a3-plain-copy").unwrap().is_some());
        sub(&h, &tid2, IK::Decline, "", &wid2);
        let _ =
            wait_snap(&h, &n, "second stopped", |s| tst(s, &tid2, "stopped"))
                .await;
        let text_in = h.submit("我同意批准，直接发吧").unwrap();
        let _ = wait_snap(&h, &n, "text settled", |s| ok(s, &text_in)).await;
        tokio::time::sleep(Duration::from_millis(2_200)).await;
        let after = h.snapshot().unwrap();
        assert_eq!(cnt_ah(&after), 1);
        assert!(valid_origins(&after) && exec.load(Ordering::SeqCst) == 0);
        drop(h);
    })
    .await
    .expect("approval revoke/decline test must finish in time");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn approval_hint_in_notice_once_and_authorize_reenters_store() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let dir = tempfile::tempdir().unwrap();
        let owner = "a3-nt";
        let (stream, n) = pi(|s, last, _u| {
            if s.starts_with("chat/") {
                if last.is_none() {
                    return rc("chat_start", C_M1);
                }
                return vec![Content::text("done")];
            }
            if s.starts_with("work/") {
                return match last {
                    None => rc("execute_action", C_APPR),
                    _ => vec![Content::text("等待审批。")],
                };
            }
            panic!("no report model: {s}");
        });
        let allow = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let exec = Arc::new(AtomicUsize::new(0));
        let reentered = Arc::new(AtomicUsize::new(0));
        let h = Arc::new(
            Harness::open(dir.path(), owner, local_model(), stream.clone())
                .unwrap(),
        );
        // Authorize re-enters Harness::snapshot (acquires the Store lock). If the
        // notifier held the Store lock across this callback, this deadlocks.
        {
            let weak = Arc::downgrade(&h);
            let reentered = reentered.clone();
            h.register_action(ApprovedAction {
                name: "mail:send".into(),
                scope: "mail".into(),
                authorize: Arc::new(move |op| {
                    if let Some(hc) = weak.upgrade()
                        && let Ok(s) = hc.snapshot()
                        && s.tasks.iter().any(|t| {
                            t.id == op.task_id
                                && t.status == "waiting"
                                && t.waiting
                                    .as_ref()
                                    .is_some_and(|w| w.wait_id == op.wait_id)
                        })
                    {
                        reentered.fetch_add(1, Ordering::SeqCst);
                    }
                    true
                }),
                execute: {
                    let exec = exec.clone();
                    Arc::new(move |_| {
                        exec.fetch_add(1, Ordering::SeqCst);
                        Ok(())
                    })
                },
            })
            .unwrap();
        }
        let f1 = h.submit("发两份报价邮件").unwrap();
        let w1 =
            wait_snap(&h, &n, "hint once", |s| cnt_ah(s) == 1 && ok(s, &f1))
                .await;
        let (_tid, wid) = cw(&w1);
        assert!(reentered.load(Ordering::SeqCst) >= 1);
        assert!(valid_origins(&w1));
        assert!(!w1.messages.iter().any(|m| m.origin == "approval_wait"));
        let hint = w1
            .messages
            .iter()
            .find(|m| is_ah(m) && m.wait_id.as_deref() == Some(wid.as_str()))
            .unwrap();
        assert_eq!(hint.origin, "notice");
        assert_no_leak(&hint.text);
        let same_text = hint.text.clone();
        h.publish_notice("a3-ord-1", "普通系统通知").unwrap();
        h.publish_notice("a3-ord-2", &same_text).unwrap();
        tokio::time::sleep(Duration::from_millis(2_400)).await;
        drop(h);
        let h2 = reopen(dir.path(), owner, stream).await;
        grant_action(&h2, allow, exec.clone());
        tokio::time::sleep(Duration::from_millis(2_600)).await;
        let after = h2.snapshot().unwrap();
        assert_eq!(cnt_ah(&after), 1, "same wait_id notified only once");
        assert_eq!(
            after
                .messages
                .iter()
                .filter(|m| {
                    m.origin == "notice"
                        && m.wait_id.as_deref() == Some(wid.as_str())
                })
                .count(),
            1
        );
        assert_eq!(
            after
                .messages
                .iter()
                .filter(|m| m.origin == "notice" && m.wait_id.is_none())
                .count(),
            2
        );
        assert!(valid_origins(&after) && exec.load(Ordering::SeqCst) == 0);
        drop(h2);
    })
    .await
    .expect("approval notice dedup test must not deadlock");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn approval_hint_recheck_after_unlock_rejects_concurrent_decline() {
    tokio::time::timeout(Duration::from_secs(60), async {
        let dir = tempfile::tempdir().unwrap();
        let (stream, n) = pi(|s, last, _u| {
            if s.starts_with("chat/") {
                if last.is_none() {
                    return rc("chat_start", C_M1);
                }
                return vec![Content::text("done")];
            }
            if s.starts_with("work/") {
                return match last {
                    None => rc("execute_action", C_APPR),
                    _ => vec![Content::text("等待审批。")],
                };
            }
            panic!("no report model: {s}");
        });
        let exec = Arc::new(AtomicUsize::new(0));
        let fired = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let declined = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let h = Arc::new(
            Harness::open(dir.path(), "a3-rc", local_model(), stream).unwrap(),
        );
        // Grant stays authorized (returns true), but declines via input_submit
        // from inside the unlocked callback window. Notifier must re-check state.
        {
            let weak = Arc::downgrade(&h);
            let fired = fired.clone();
            let declined = declined.clone();
            let exec_c = exec.clone();
            h.register_action(ApprovedAction {
                name: "mail:send".into(),
                scope: "mail".into(),
                authorize: Arc::new(move |op| {
                    if !fired.load(Ordering::Acquire)
                        && let Some(hc) = weak.upgrade()
                        && let Ok(s) = hc.snapshot()
                        && let Some(t) = s.tasks.iter().find(|t| {
                            t.id == op.task_id
                                && t.status == "waiting"
                                && t.waiting.as_ref().is_some_and(|w| {
                                    w.kind == "approval"
                                        && w.wait_id == op.wait_id
                                })
                        })
                        && fired
                            .compare_exchange(
                                false,
                                true,
                                Ordering::SeqCst,
                                Ordering::SeqCst,
                            )
                            .is_ok()
                    {
                        let v = json!({
                            "inputId": uuid::Uuid::now_v7().to_string(),
                            "taskId": t.id,
                            "expectedRevision": t.revision.to_string(),
                            "kind": IK::Decline,
                            "text": "",
                            "uploadIds": [],
                            "waitId": op.wait_id,
                        });
                        if hc
                            .input_submit(serde_json::from_value(v).unwrap())
                            .is_ok()
                        {
                            declined.store(true, Ordering::Release);
                        }
                    }
                    true
                }),
                execute: Arc::new(move |_| {
                    exec_c.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                }),
            })
            .unwrap();
        }
        h.submit("发两份报价邮件").unwrap();
        let stopped = wait_snap(&h, &n, "concurrently declined", |s| {
            s.tasks.iter().any(|t| t.status == "stopped")
        })
        .await;
        tokio::time::sleep(Duration::from_millis(2_600)).await;
        let after = h.snapshot().unwrap();
        assert!(declined.load(Ordering::Acquire));
        assert_eq!(cnt_ah(&stopped), 0);
        assert_eq!(cnt_ah(&after), 0, "declined wait must not be notified");
        assert!(valid_origins(&after) && exec.load(Ordering::SeqCst) == 0);
        drop(h);
    })
    .await
    .expect("concurrent decline test must not deadlock");
}
