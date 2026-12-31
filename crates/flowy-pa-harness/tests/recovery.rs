#![cfg(test)]
//! The child owns the live store. Its parent kills that exact process at a
//! witnessed Pi boundary, then opens the same files through a fresh Harness.
use std::{
    path::Path,
    process::{Child, Command},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use flowy_pa_harness::{Harness, Snapshot};
use flowy_platform::fs;
use rpi_agent::stream_fn;
use rpi_ai::{
    Api, AssistantMessage, AssistantMessageEvent, Content, DoneReason, Message,
    Model, UserContent, event_stream::create_assistant_message_event_stream,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::sync::Notify;

const OWNER: &str = "recovery-fixture";
const CHILD: &str = "FLOWY_PA_RECOVERY_CHILD";
const LIMIT: Duration = Duration::from_secs(25);
const ORDER: &str = "请写一份文本通知，星岚读书会2月16日在三楼西厅举行。";
const HOLD: &str = "这份通知先不要发。";
const RESEND: &str = "现在请把已经写好的星岚通知发给我，不要重写。";
const QUERY: &str = "星岚通知目前是什么状态？";
const NAME: &str = "星岚.txt";
const BODY: &str = "星岚读书会将于2月16日在三楼西厅举行。";
const REPORT: &str = "已写好星岚读书会通知。";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Cut {
    BeforeWrite,
    AfterWrite,
    AfterShow,
    PendingReport,
    MainEof,
    ResumedReview,
    LostSubmit,
}

impl Cut {
    const fn report_ready(self) -> bool {
        matches!(
            self,
            Self::PendingReport
                | Self::MainEof
                | Self::ResumedReview
                | Self::LostSubmit
        )
    }
}

#[derive(Default)]
struct Probe {
    blocked: Notify,
    calls: Mutex<Vec<Value>>,
}

fn now() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_micros()
}

fn open(root: &Path, cut: Option<Cut>, probe: &Arc<Probe>) -> Harness {
    let probe = Arc::clone(probe);
    let mut model = Model::new(
        "controlled",
        "Controlled",
        Api::Other("local".into()),
        "local",
        "",
    );
    model.context_window = 64_000;
    model.max_tokens = 4096;
    let stream = stream_fn(move |model, ctx, options| {
        let Message::User(first) = &ctx.messages[0] else {
            panic!("missing input")
        };
        let input = match &first.content {
            UserContent::Text(text) => text.clone(),
            UserContent::Blocks(parts) => Content::text_only(parts, ""),
        };
        let (last, receipt) = match ctx.messages.last().unwrap() {
            Message::User(_) => ("", String::new()),
            Message::ToolResult(t) => {
                assert!(!t.is_error, "{t:?}");
                (t.tool_name.as_str(), Content::text_only(&t.content, ""))
            }
            Message::Assistant(_) => panic!("unexpected assistant input"),
        };
        // Pi removes all tools once show_file has sealed a copy.
        let work = last == "execute_action"
            || ctx.tools.iter().any(|t| t.name == "write");
        let report = input.starts_with("<task_events>");
        let role = if work {
            "work"
        } else if report {
            "report"
        } else {
            "main"
        };
        probe.calls.lock().unwrap().push(json!({
            "at_us":now(),"role":role,"input":input,"tool":last,"receipt":receipt
        }));
        let (mut tx, rx) = create_assistant_message_event_stream();
        let at_cut = match cut {
            Some(Cut::BeforeWrite) => work && last.is_empty(),
            Some(Cut::AfterWrite) => work && last == "write",
            Some(Cut::AfterShow) => work && last == "execute_action",
            Some(_) => report && last.is_empty(),
            None => false,
        };
        if at_cut {
            // Hold the provider reply, not the DB. For AfterShow the local
            // tool receipt exists, but no assistant summary has come back.
            let signal = options.signal.clone();
            tokio::spawn(async move {
                signal.cancelled().await;
                drop(tx);
            });
            probe.blocked.notify_one();
            return rx;
        }
        if input == HOLD {
            assert!(matches!(cut, Some(Cut::MainEof | Cut::ResumedReview)));
            drop(tx);
            return rx;
        }
        let call = |name: &str, args| Content::tool_call(name, name, args);
        let content = match last {
            "" if work => {
                assert!(cut.is_some(), "unexpected writer after restart");
                assert_eq!(input, ORDER);
                call("write", json!({"name":NAME,"content":BODY}))
            }
            "write" => {
                let result: Value = serde_json::from_str(&receipt).unwrap();
                assert_eq!(result["path"], NAME);
                call(
                    "execute_action",
                    json!({"action_name":"core:show_file","json_args":{"path":result["path"]}}),
                )
            }
            "execute_action" => Content::text(REPORT),
            "" if report => {
                call("say", json!({"text":"请查看通知。","complete":true}))
            }
            "" if input == ORDER => {
                assert!(cut.is_some(), "original message replayed");
                call("chat_start", json!({"title":"星岚通知","brief":input}))
            }
            "" if input == RESEND => call("chat_list", json!({})),
            "" if input == QUERY => {
                call("chat_list", json!({"includeEnded":true}))
            }
            "chat_list" => {
                let tasks: Vec<Value> = serde_json::from_str(&receipt).unwrap();
                assert_eq!(tasks.len(), 1);
                let task = &tasks[0];
                if input == RESEND {
                    assert_eq!(task["status"], "interrupted");
                    assert_eq!(task["report"], REPORT);
                    call("chat_resume", json!({"task":task["id"]}))
                } else {
                    let answer = match task["status"].as_str() {
                        Some("interrupted") => "任务中断，交付尚未确认。",
                        Some("done") => "通知已交付。",
                        other => panic!("unexpected status {other:?}"),
                    };
                    call("say", json!({"text":answer,"kind":"answer"}))
                }
            }
            "say" | "chat_start" | "chat_resume" => Content::text("done"),
            _ => panic!("unexpected request {input} after {last}"),
        };
        let reason = if matches!(content, Content::ToolCall(_)) {
            DoneReason::ToolUse
        } else {
            DoneReason::Stop
        };
        let mut message = AssistantMessage::empty(
            model.api.clone(),
            model.provider.clone(),
            model.id.clone(),
            0,
        );
        message.stop_reason = reason.into();
        message.content.push(content);
        tokio::spawn(async move {
            tx.push(AssistantMessageEvent::Done { reason, message })
                .await;
        });
        rx
    });
    Harness::open(&root.join("product"), OWNER, model, stream).unwrap()
}

async fn wait(h: &Harness, ready: impl Fn(&Snapshot) -> bool) -> Snapshot {
    let start = Instant::now();
    loop {
        let s = h.snapshot().unwrap();
        if ready(&s) {
            return s;
        }
        assert!(start.elapsed() < LIMIT, "last snapshot {s:?}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn save(root: &Path, name: &str, s: &Snapshot, probe: &Probe) {
    let record = json!({"at_us":now(),"pid":std::process::id(),"snapshot":s,
        "calls":*probe.calls.lock().unwrap()});
    fs::write(root.join(name), record.to_string()).unwrap();
}

async fn child(root: &Path, cut: Cut) {
    fs::create_dir(root.join("product")).expect("fresh isolated account root");
    let probe = Arc::new(Probe::default());
    let h = open(root, Some(cut), &probe);
    if cut == Cut::LostSubmit {
        let key = fs::read_to_string(root.join("client-key")).unwrap();
        // The caller keeps only the key. No message ID crosses this boundary.
        drop(h.submit_once(&key, ORDER).unwrap());
    } else {
        h.submit(ORDER).unwrap();
    }
    tokio::time::timeout(LIMIT, probe.blocked.notified())
        .await
        .unwrap();
    let settled = wait(&h, |s| s.messages[0].status == "done").await;
    let s = if matches!(cut, Cut::MainEof | Cut::ResumedReview) {
        let hold = h.submit(HOLD).unwrap();
        let held = wait(&h, |s| {
            s.messages
                .iter()
                .any(|m| m.id == hold && m.status == "interrupted")
        })
        .await;
        assert_eq!(held.tasks[0].status, "interrupted");
        assert_eq!(held.tasks[0].pending_input.as_ref(), Some(&hold));
        held
    } else {
        settled
    };
    let s = if cut == Cut::ResumedReview {
        save(root, "held.json", &s, &probe);
        let request = h.submit(RESEND).unwrap();
        tokio::time::timeout(LIMIT, probe.blocked.notified())
            .await
            .unwrap();
        let resumed = wait(&h, |s| {
            s.messages
                .iter()
                .any(|m| m.id == request && m.status == "done")
        })
        .await;
        // A new review owns exactly the same sealed draft, never a new Work revision.
        let mut expected = json!(&s.tasks[0]);
        expected["status"] = json!("pending_report");
        expected["pending_input"] = Value::Null;
        expected["review_attempt"] =
            json!(expected["review_attempt"].as_u64().unwrap() + 1);
        assert_eq!(json!(&resumed.tasks[0]), expected);
        resumed
    } else {
        s
    };
    assert_eq!(s.tasks.len(), 1);
    let task = &s.tasks[0];
    assert_eq!(task.source, s.messages[0].id);
    assert_eq!(task.requests.len(), 1);
    assert_eq!(task.requests[0].brief, ORDER);
    assert_eq!(task.requests[0].parent, task.source);
    assert_eq!((task.received, task.revision), (1, 1));
    assert_eq!(
        task.status,
        match cut {
            Cut::MainEof => "interrupted",
            Cut::PendingReport | Cut::ResumedReview | Cut::LostSubmit =>
                "pending_report",
            _ => "running",
        }
    );
    assert_eq!(task.report.as_deref(), cut.report_ready().then_some(REPORT));
    assert_eq!(
        task.staged.len(),
        usize::from(cut.report_ready() || cut == Cut::AfterShow)
    );
    {
        let calls = probe.calls.lock().unwrap();
        let count =
            |tool: &str| calls.iter().filter(|e| e["tool"] == tool).count();
        assert_eq!(count("chat_start"), 1);
        assert_eq!(count("write"), usize::from(cut != Cut::BeforeWrite));
        assert_eq!(count("execute_action"), task.staged.len());
        assert_eq!(
            count("chat_resume"),
            usize::from(cut == Cut::ResumedReview)
        );
        assert_eq!(
            calls.iter().filter(|e| e["role"] == "report").count(),
            usize::from(cut.report_ready())
                + usize::from(cut == Cut::ResumedReview)
        );
    }
    assert!(s.messages.iter().all(|m| m.assets.is_empty()));
    for a in &task.staged {
        assert!(h.open_asset(&task.source, &a.id).is_err());
    }
    save(root, "cut.json", &s, &probe);
    fs::write(root.join("ready"), []).unwrap();
    std::future::pending::<()>().await;
}

struct Reap(Child);

impl Drop for Reap {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn interrupt(root: &Path, test: &str) -> Value {
    let mut child = Reap(
        Command::new(std::env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env(CHILD, root)
            .spawn()
            .unwrap(),
    );
    let start = Instant::now();
    while !fs::is_file(root.join("ready")) {
        assert!(
            child.0.try_wait().unwrap().is_none(),
            "child exited before {test}"
        );
        assert!(start.elapsed() < LIMIT, "child missed {test}");
        std::thread::sleep(Duration::from_millis(5));
    }
    let before: Value =
        serde_json::from_slice(&fs::read(root.join("cut.json")).unwrap())
            .unwrap();
    assert_eq!(before["pid"], child.0.id());
    child.0.kill().unwrap();
    let exit = child.0.wait().unwrap();
    assert!(!exit.success());
    fs::write(
        root.join("kill.json"),
        json!({"pid":child.0.id(),"at_us":now(),"exit":exit.to_string()})
            .to_string(),
    )
    .unwrap();
    before
}

// Inspect the synthetic work tree independently of the application's receipts.
fn inventory(root: &Path) -> Value {
    let home = root
        .join("product")
        .join(format!("{:x}", Sha256::digest(OWNER.as_bytes())));
    let mut dirs = vec![home.join("work"), home.join("assets")];
    let mut files = serde_json::Map::new();
    while let Some(dir) = dirs.pop() {
        if !fs::exists(&dir).unwrap() {
            continue;
        }
        for entry in fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let path = entry.path();
            let meta = entry.metadata().unwrap();
            assert!(!meta.is_symlink() && !fs::is_windows_reparse_point(&meta));
            if meta.is_dir() {
                dirs.push(path);
                continue;
            }
            let name = path
                .strip_prefix(&home)
                .unwrap()
                .to_str()
                .unwrap()
                .replace('\\', "/");
            let bytes = fs::read(&path).unwrap();
            assert_eq!(bytes, BODY.as_bytes());
            files.insert(
                name,
                json!({"sha256":format!("{:x}", Sha256::digest(&bytes)),
                "size":bytes.len(),"readonly":meta.permissions().readonly(),
                "modified":meta.modified().unwrap()}),
            );
        }
    }
    Value::Object(files)
}

fn check_files(files: &Value, cut: Cut, s: &Snapshot) {
    let t = &s.tasks[0];
    let count = usize::from(cut != Cut::BeforeWrite) + t.staged.len();
    assert_eq!(files.as_object().unwrap().len(), count);
    let digest = format!("{:x}", Sha256::digest(BODY.as_bytes()));
    if cut != Cut::BeforeWrite {
        assert_eq!(files[format!("work/{}/1/{NAME}", t.id)]["sha256"], digest);
    }
    for a in &t.staged {
        assert_eq!(a.task, t.id);
        assert_eq!(a.revision, 1);
        assert_eq!(a.name, NAME);
        assert_eq!(a.sha256, digest);
        let copy = &files[format!("assets/{}/1/{}/{NAME}", t.id, a.id)];
        assert_eq!(copy["sha256"], digest);
        assert_eq!(copy["readonly"], true);
    }
}

async fn run(cut: Cut, test: &str) {
    if let Some(root) = std::env::var_os(CHILD) {
        child(Path::new(&root), cut).await;
        return;
    }
    let mut builder = tempfile::Builder::new();
    let prefix = format!("recovery-{test}-");
    builder.prefix(&prefix);
    let dir = if let Some(base) = std::env::var_os("FLOWY_PA_EVIDENCE") {
        assert!(Path::new(&base).is_absolute());
        fs::create_dir_all(&base).unwrap();
        builder.disable_cleanup(true).tempdir_in(base)
    } else {
        builder.tempdir()
    }
    .unwrap();
    let root = dir.path();
    eprintln!("Recovery evidence: {}", root.display());
    let key = uuid::Uuid::now_v7().to_string();
    if cut == Cut::LostSubmit {
        fs::write(root.join("client-key"), &key).unwrap();
    }
    let before = interrupt(root, test);
    let files = inventory(root);
    fs::write(root.join("files-before.json"), files.to_string()).unwrap();

    let probe = Arc::new(Probe::default());
    let h = open(root, None, &probe);
    let saved = h.snapshot().unwrap();
    save(root, "reopened.json", &saved, &probe);
    let mut expected = before["snapshot"].clone();
    expected["tasks"][0]["status"] = json!("interrupted");
    assert_eq!(json!(saved), expected);
    check_files(&files, cut, &saved);
    let t = &saved.tasks[0];
    for copy in &t.staged {
        assert!(h.open_asset(&t.source, &copy.id).is_err());
    }
    if cut == Cut::LostSubmit {
        assert!(h.submit_once(&t.id, ORDER).is_err());
        assert!(h.submit_once("invalid", ORDER).is_err());
        let id = h.submit_once(&key, ORDER).unwrap();
        assert_eq!(id, t.source);
        let conflict = h.submit_once(&key, "另写一份会议纪要").unwrap_err();
        fs::write(
            root.join("retry.json"),
            json!({"id":id,"conflict":conflict,"at_us":now()}).to_string(),
        )
        .unwrap();
        assert_eq!(json!(h.snapshot().unwrap()), expected);
    }
    // A normal inventory question exercises the new inbox. No work, pending
    // report or stale user turn is allowed to replay before explicit repair.
    let query = h.submit(QUERY).unwrap();
    let checked = wait(&h, |s| {
        s.messages
            .iter()
            .any(|m| m.id == query && m.status == "done")
    })
    .await;
    save(root, "before-repair.json", &checked, &probe);
    assert_eq!(json!(checked.tasks), json!(saved.tasks));
    assert!(checked.messages.iter().all(|m| m.assets.is_empty()));
    assert!(
        checked
            .messages
            .iter()
            .any(|m| m.reply_to.as_ref() == Some(&query)
                && m.text == "任务中断，交付尚未确认。")
    );
    assert_eq!(inventory(root), files);
    assert!(
        probe
            .calls
            .lock()
            .unwrap()
            .iter()
            .all(|e| e["input"] == QUERY)
    );

    let after = if cut.report_ready() {
        let request = h.submit(RESEND).unwrap();
        let done = wait(&h, |s| {
            s.tasks[0].status == "done"
                && s.messages
                    .iter()
                    .any(|m| m.id == request && m.status == "done")
        })
        .await;
        assert_eq!(done.tasks.len(), 1);
        assert_eq!(done.tasks[0].id, t.id);
        assert_eq!(done.tasks[0].revision, t.revision);
        assert_eq!(done.tasks[0].received, t.received);
        assert_eq!(json!(done.tasks[0].requests), json!(t.requests));
        assert_eq!(done.tasks[0].staged.len(), 0);
        let mut reports = done.messages.iter().filter(|m| !m.assets.is_empty());
        let reply = reports.next().unwrap();
        assert!(reports.next().is_none());
        assert_eq!(reply.reply_to.as_ref(), Some(&t.source));
        assert_eq!(reply.status, "sent");
        assert_eq!(reply.assets, t.staged);
        assert_eq!(
            h.open_asset(&t.source, &t.staged[0].id).unwrap(),
            BODY.as_bytes()
        );
        assert!(h.open_asset(&request, &t.staged[0].id).is_err());
        done
    } else {
        // No verified report means no automatic completion or rewrite.
        checked
    };
    save(root, "after.json", &after, &probe);
    drop(h);
    let reopened = open(root, None, &probe);
    if cut == Cut::LostSubmit {
        assert_eq!(reopened.submit_once(&key, ORDER).unwrap(), t.source);
    }
    let last = reopened.snapshot().unwrap();
    assert_eq!(json!(last), json!(after));
    let last = if cut == Cut::LostSubmit {
        // Exercise the FIFO after replaying the key of an already delivered
        // task. An immediate read alone cannot exclude a second dispatch.
        let id = reopened.submit(QUERY).unwrap();
        let drained = wait(&reopened, |s| {
            s.messages.iter().any(|m| m.id == id && m.status == "done")
        })
        .await;
        assert_eq!(json!(drained.tasks), json!(last.tasks));
        assert_eq!(drained.messages.len(), last.messages.len() + 2);
        assert!(
            drained
                .messages
                .iter()
                .any(|m| m.reply_to.as_ref() == Some(&id)
                    && m.text == "通知已交付。"
                    && m.assets.is_empty())
        );
        drained
    } else {
        last
    };
    if cut.report_ready() {
        let bytes = reopened.open_asset(&t.source, &t.staged[0].id).unwrap();
        assert_eq!(bytes, BODY.as_bytes());
        fs::write(root.join("opened.txt"), bytes).unwrap();
    }
    let final_files = inventory(root);
    fs::write(root.join("files-after.json"), final_files.to_string()).unwrap();
    assert_eq!(final_files, files);
    save(root, "final.json", &last, &probe);
    let calls = probe.calls.lock().unwrap();
    assert!(calls.iter().all(|e| e["role"] != "work"
        && e["input"] != ORDER
        && e["input"] != HOLD));
    assert_eq!(
        calls.iter().filter(|e| e["tool"] == "chat_resume").count(),
        usize::from(cut.report_ready())
    );
}

macro_rules! recovery_case {
    ($name:ident, $cut:ident) => {
        #[tokio::test]
        async fn $name() {
            run(Cut::$cut, stringify!($name)).await;
        }
    };
}

recovery_case!(task_interrupted_before_write, BeforeWrite);
recovery_case!(written_before_show, AfterWrite);
recovery_case!(shown_before_provider_reply, AfterShow);
recovery_case!(pending_report, PendingReport);
recovery_case!(main_eof, MainEof);
recovery_case!(lost_submit_response, LostSubmit);
recovery_case!(interrupted_during_explicit_resend, ResumedReview);
