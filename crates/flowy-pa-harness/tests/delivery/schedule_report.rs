use super::*;
use flowy_pa_harness::{
    DueTask, ScheduleGrant, ScheduleRejection, ScheduledDispatch,
    TaskScheduleSpec,
};
use jiff::{Timestamp, tz::TimeZone};

const SCHEDULE_TITLE: &str = "服务状态巡检";
const SCHEDULE_GOAL: &str =
    "请巡检服务状态与公告变化，只在主聊回复，不创建文件。";
const SCHEDULE_QUOTE: &str = "只在主聊回复，不创建文件";
const SCHEDULE_ACK: &str = "已开始服务状态巡检。";
const SECRET_BRIEF: &str = "PRIVATE_SCHEDULE_BRIEF_895_H3";
const INITIAL_ANSWER: &str = "首次巡检完成：服务正常，无异常公告。";
const NO_CHANGE_ANSWER: &str =
    "当日复检与上次一致：服务正常，无新增公告或异常。";
const ALERT_ANSWER: &str = "发现异常：支付回调延迟升高并新增一条维护公告。";

const EVERY_RUN_ANSWERS: [&str; 2] = [INITIAL_ANSWER, NO_CHANGE_ANSWER];
const WHEN_IT_MATTERS_ANSWERS: [&str; 3] =
    [INITIAL_ANSWER, NO_CHANGE_ANSWER, ALERT_ANSWER];

#[derive(Clone, Debug)]
struct CapturedReport {
    revision: u64,
    raw_input: String,
    system: String,
    event: Value,
    has_say: bool,
    has_chat_start: bool,
}

#[derive(Clone, Debug)]
struct CapturedWork {
    revision: u64,
    read_only_tools: bool,
    saw_secret_brief: bool,
}

#[derive(Clone, Debug)]
struct AuthState {
    owner: String,
    generation: String,
}

#[derive(Default)]
struct Rev2Gates {
    work: Option<Arc<Pause>>,
    report: Option<Arc<Pause>>,
}

struct ScheduleCase {
    harness: Harness,
    trace: Arc<Trace>,
    review: tokio::sync::watch::Receiver<u64>,
    source: String,
    task_id: String,
    schedule_version: u64,
    init_main_ids: Vec<String>,
    auth: Arc<Mutex<Option<AuthState>>>,
    reports: Arc<Mutex<Vec<CapturedReport>>>,
    works: Arc<Mutex<Vec<CapturedWork>>>,
    reminders: Arc<AtomicUsize>,
    _dir: tempfile::TempDir,
}

impl ScheduleCase {
    async fn wait_for_review(
        &self,
        revision: u64,
        stage: &str,
        ready: impl Fn(&Snapshot) -> bool + Send + Sync,
    ) -> Snapshot {
        let start = Instant::now();
        let mut review = self.review.clone();
        let result = tokio::time::timeout(STEP, async {
            let seen = *review.wait_for(|&r| r >= revision).await.ok()?;
            assert_eq!(seen, revision, "superseded review at {stage}");
            Some(self.trace.wait(&self.harness, stage, ready).await)
        })
        .await;
        if let Ok(Some(snapshot)) = result {
            return snapshot;
        }
        let snapshot = self.harness.snapshot().unwrap();
        let task = only_task(&snapshot);
        let work = self.works.lock().unwrap().last().map(|w| w.revision);
        panic!(
            "missing {stage} after {:?}: expected={revision}, revision={}, received={}, status={}, work={work:?}, review={}",
            start.elapsed(),
            task.revision,
            task.received,
            task.status,
            *review.borrow()
        );
    }
}

fn ts(raw: &str) -> Timestamp {
    raw.parse().expect("valid UTC timestamp")
}

fn utc() -> TimeZone {
    TimeZone::get("UTC").expect("UTC timezone")
}

fn session_revision(session: &str) -> u64 {
    session
        .rsplit('/')
        .next()
        .and_then(|part| part.parse::<u64>().ok())
        .unwrap_or_else(|| panic!("missing revision in session {session}"))
}

fn parse_task_event(input: &str) -> Value {
    let raw = input
        .strip_prefix("<task_events>")
        .and_then(|s| s.strip_suffix("</task_events>"))
        .expect("task_events envelope")
        .trim();
    serde_json::from_str(raw).expect("valid task_events json")
}

fn only_task(s: &Snapshot) -> &Task {
    assert_eq!(s.tasks.len(), 1, "expected one original task");
    &s.tasks[0]
}

fn user_input_ids(s: &Snapshot) -> Vec<&str> {
    s.messages
        .iter()
        .filter(|m| m.reply_to.is_none() || m.origin == "user")
        .map(|m| m.id.as_str())
        .collect()
}

fn main_chat_ids(s: &Snapshot) -> Vec<String> {
    s.messages
        .iter()
        .filter(|m| m.task_id.is_none())
        .map(|m| m.id.clone())
        .collect()
}

fn main_report_texts(s: &Snapshot) -> Vec<&str> {
    s.messages
        .iter()
        .filter(|m| m.origin == "report" && m.task_id.is_none())
        .map(|m| m.text.as_str())
        .collect()
}

fn take_report(
    reports: &Mutex<Vec<CapturedReport>>,
    revision: u64,
    task_id: &str,
    expected_answer: &str,
    snap: &Snapshot,
) -> CapturedReport {
    let guard = reports.lock().expect("captured reports lock");
    let matching: Vec<_> = guard
        .iter()
        .filter(|r| r.revision == revision)
        .cloned()
        .collect();
    assert_eq!(
        matching.len(),
        1,
        "expected one <task_events> review for rev {revision}, got {}",
        matching.len()
    );
    let report = matching.into_iter().next().unwrap();
    assert!(report.has_say && !report.has_chat_start);
    assert_eq!(report.event["task"], task_id);
    assert_eq!(report.event["answer"], expected_answer);
    assert_eq!(report.event["files"], json!([]));
    assert_eq!(report.event["reply_in_chat"]["instruction"], SCHEDULE_QUOTE);
    assert!(
        !report.raw_input.contains(SECRET_BRIEF),
        "scheduled <task_events> must not contain private schedule brief"
    );
    assert!(
        !report.system.contains(SECRET_BRIEF),
        "report system prompt must not contain private schedule brief"
    );
    assert!(
        !serde_json::to_string(snap)
            .expect("serialize snapshot")
            .contains(SECRET_BRIEF),
        "public snapshot must not contain private schedule brief"
    );
    report
}

fn assert_work_runs(works: &Mutex<Vec<CapturedWork>>, expected_revs: &[u64]) {
    let guard = works.lock().expect("captured works lock");
    let revs: Vec<u64> = guard.iter().map(|w| w.revision).collect();
    assert_eq!(revs, expected_revs);
    for run in guard.iter() {
        assert!(
            run.read_only_tools,
            "reply_in_chat work rev {} must stay read-only",
            run.revision
        );
        assert_eq!(
            run.saw_secret_brief,
            run.revision > 1,
            "only scheduled work revisions should receive private brief (rev {})",
            run.revision
        );
    }
}

fn dispatch_day(
    case: &ScheduleCase,
    expected_revision: u64,
    now: Timestamp,
    tz: &TimeZone,
) -> (DueTask, ScheduleGrant) {
    let due = case
        .harness
        .due_authorized_tasks(now, tz)
        .expect("query due authorized tasks");
    assert_eq!(
        due.len(),
        1,
        "expected one due authorized task at {now}, got {}",
        due.len()
    );
    let (item, grant) = due.into_iter().next().unwrap();
    assert_eq!(item.task_id(), case.task_id);
    assert_eq!(item.schedule_version(), case.schedule_version);
    assert_eq!(
        case.harness
            .dispatch_scheduled_task(&item, &grant, now, tz, || false)
            .expect("dispatch scheduled task"),
        ScheduledDispatch::Dispatched {
            task_id: case.task_id.clone(),
            revision: expected_revision,
        }
    );
    (item, grant)
}

fn assert_no_same_day_repeat(
    h: &Harness,
    stale_due: &DueTask,
    stale_grant: &ScheduleGrant,
    same_day: Timestamp,
    later_same_day: Timestamp,
    tz: &TimeZone,
) {
    assert!(
        h.due_authorized_tasks(same_day, tz)
            .expect("same instant due check")
            .is_empty(),
        "scheduled task must not become due again on the same UTC date"
    );
    assert!(
        h.due_authorized_tasks(later_same_day, tz)
            .expect("later same-day due check")
            .is_empty(),
        "scheduled task must not repeat later on the same UTC date"
    );
    let replay = h
        .dispatch_scheduled_task(
            stale_due,
            stale_grant,
            later_same_day,
            tz,
            || false,
        )
        .expect("replay stale same-day ticket");
    assert!(
        matches!(
            replay,
            ScheduledDispatch::Rejected(
                ScheduleRejection::StaleTicket
                    | ScheduleRejection::AlreadyRanLocalDate
            )
        ),
        "replaying same-day ticket must be rejected, got {replay:?}"
    );
}

fn assert_delivered_scheduled_say(
    case: &ScheduleCase,
    snap: &Snapshot,
    expected_answer: &str,
) {
    let task = only_task(snap);
    assert_eq!(task.id, case.task_id);
    assert_eq!(task.source, case.source);
    assert_eq!(task.status, "done");
    assert_eq!(task.requests.len(), 1);
    assert_eq!(task.requests[0].parent, case.source);
    assert_eq!(user_input_ids(snap), vec![case.source.as_str()]);
    assert_eq!(
        main_report_texts(snap),
        vec![INITIAL_ANSWER, expected_answer]
    );
    assert_eq!(main_chat_ids(snap).len(), case.init_main_ids.len() + 1);
    assert!(
        snap.messages
            .iter()
            .filter(|m| m.origin == "report" && m.task_id.is_none())
            .all(|m| m.reply_to.as_deref() == Some(case.source.as_str()))
    );
    assert!(snap.messages.iter().all(|m| m.assets.is_empty()));
    assert_eq!(case.reminders.load(Ordering::SeqCst), 0);
}

async fn setup_case(
    tag: &str,
    report_policy: &'static str,
    rev2_reply: Option<&'static str>,
    work_answers: &'static [&'static str],
) -> ScheduleCase {
    setup_case_with_gates(
        tag,
        report_policy,
        rev2_reply,
        work_answers,
        Rev2Gates::default(),
    )
    .await
}

async fn setup_case_with_gates(
    tag: &str,
    report_policy: &'static str,
    rev2_reply: Option<&'static str>,
    work_answers: &'static [&'static str],
    gates: Rev2Gates,
) -> ScheduleCase {
    let (dir, root, trace) = Trace::new(tag);
    let reports = Arc::new(Mutex::new(Vec::<CapturedReport>::new()));
    let works = Arc::new(Mutex::new(Vec::<CapturedWork>::new()));
    let reminders = Arc::new(AtomicUsize::new(0));

    let log = Arc::clone(&trace);
    let (review_tx, review) = tokio::sync::watch::channel(0);
    let report_log = Arc::clone(&reports);
    let work_log = Arc::clone(&works);
    let reminder_count = Arc::clone(&reminders);
    let rev2_work_gate = gates.work;
    let rev2_report_gate = gates.report;

    let stream = stream_fn(move |model, ctx, opts| {
        log.record(json!({"model_request": ctx}));
        let input = prompt(ctx);
        let last = last_tool(ctx).map(|r| r.tool_name.as_str());
        let session = opts.session_id.as_deref().unwrap_or_default();

        let (content, gate) = if input.starts_with("<reminder>") {
            reminder_count.fetch_add(1, Ordering::SeqCst);
            (Content::text("done"), None)
        } else if input.starts_with("<task_events>") {
            if last == Some("say") {
                (Content::text("done"), None)
            } else {
                let rev = session_revision(session);
                report_log.lock().expect("report log lock").push(
                    CapturedReport {
                        revision: rev,
                        raw_input: input.clone(),
                        system: ctx
                            .system_prompt
                            .as_deref()
                            .unwrap_or_default()
                            .to_owned(),
                        event: parse_task_event(&input),
                        has_say: ctx.tools.iter().any(|t| t.name == "say"),
                        has_chat_start: ctx
                            .tools
                            .iter()
                            .any(|t| t.name == "chat_start"),
                    },
                );
                let reply = if rev == 2
                    && let Some(reply) = rev2_reply
                {
                    Content::text(reply)
                } else {
                    Content::tool_call(
                        "publish",
                        "say",
                        json!({"complete": true}),
                    )
                };
                let gate = (rev == 2)
                    .then(|| rev2_report_gate.as_ref().map(Pause::enter))
                    .flatten();
                review_tx.send_replace(rev);
                (reply, gate)
            }
        } else if ctx.tools.iter().any(|t| t.name == "chat_start") {
            let reply = match last {
                None => {
                    let tool = ctx
                        .tools
                        .iter()
                        .find(|t| t.name == "chat_start")
                        .expect("chat_start tool");
                    assert!(
                        tool.parameters.as_value()["properties"]
                            ["reply_in_chat"]
                            .is_object()
                    );
                    Content::tool_call(
                        "delegate",
                        "chat_start",
                        json!({
                            "title": SCHEDULE_TITLE,
                            "brief": SCHEDULE_GOAL,
                            "reply_in_chat": SCHEDULE_QUOTE,
                        }),
                    )
                }
                Some("chat_start") => Content::tool_call(
                    "ack",
                    "say",
                    json!({"text": SCHEDULE_ACK}),
                ),
                Some("say") => Content::text("done"),
                other => panic!("unexpected main step: {other:?}"),
            };
            (reply, None)
        } else {
            let rev = session_revision(session);
            let read_only_tools =
                ctx.tools.iter().any(|t| t.name == "ask_question")
                    && ctx.tools.iter().all(|t| {
                        matches!(
                            t.name.as_str(),
                            "ask_question"
                                | "progress_report"
                                | "TodoWrite"
                                | "show_card"
                        )
                    });
            let saw_secret_brief = serde_json::to_string(&ctx.messages)
                .expect("serialize work messages")
                .contains(SECRET_BRIEF);
            work_log.lock().expect("work log lock").push(CapturedWork {
                revision: rev,
                read_only_tools,
                saw_secret_brief,
            });
            let idx =
                usize::try_from(rev.saturating_sub(1)).unwrap_or(usize::MAX);
            let answer = work_answers
                .get(idx)
                .copied()
                .unwrap_or_else(|| panic!("unexpected work revision {rev}"));
            let gate = (rev == 2)
                .then(|| rev2_work_gate.as_ref().map(Pause::enter))
                .flatten();
            (Content::text(answer), gate)
        };

        respond(model, content, Arc::clone(&log), gate, opts.signal.clone())
    });

    let harness = open(&root, stream);
    let source = trace.submit(&harness, SCHEDULE_GOAL);
    let init = trace
        .wait(&harness, "initial reply_in_chat delivery", |s| {
            s.tasks.len() == 1
                && s.tasks[0].revision == 1
                && s.tasks[0].received == 1
                && s.tasks[0].status == "done"
                && s.messages
                    .iter()
                    .any(|m| m.id == source && m.status == "done")
        })
        .await;

    let task = only_task(&init);
    let task_id = task.id.clone();
    assert_eq!(task.source, source);
    assert_eq!(task.title, SCHEDULE_TITLE);
    assert_eq!(task.requests.len(), 1);
    assert_eq!(task.report.as_deref(), Some(INITIAL_ANSWER));
    assert!(init.messages.iter().all(|m| m.assets.is_empty()));
    assert_eq!(user_input_ids(&init), vec![source.as_str()]);
    assert_eq!(main_report_texts(&init), vec![INITIAL_ANSWER]);

    let rev1_report = take_report(&reports, 1, &task_id, INITIAL_ANSWER, &init);
    assert!(
        rev1_report.event.get("report").is_none(),
        "ordinary run <task_events> must not set report: {}",
        rev1_report.event
    );

    let tz = utc();
    let auth = Arc::new(Mutex::new(Some(AuthState {
        owner: "synthetic-owner".into(),
        generation: "synthetic-gen-1".into(),
    })));
    let auth_ref = Arc::clone(&auth);
    harness
        .register_schedule_authorizer(Arc::new(move |scope| {
            let state = auth_ref.lock().expect("auth state lock").clone()?;
            Some(ScheduleGrant {
                owner: state.owner,
                generation: state.generation,
                task_id: scope.task_id.clone(),
                schedule_version: scope.schedule_version,
            })
        }))
        .expect("register synthetic schedule authorizer");
    let spec = TaskScheduleSpec {
        at: "09:00".into(),
        tzid: Some("UTC".into()),
        days: None,
        brief: Some(SECRET_BRIEF.into()),
        report: Some(report_policy.into()),
    };
    let schedule_version = harness
        .set_task_schedule(
            &task_id,
            Some(&spec),
            false,
            ts("2026-04-06T08:00:00Z"),
            &tz,
        )
        .expect("set daily UTC schedule");
    assert_eq!(schedule_version, 1);
    assert!(
        harness
            .due_authorized_tasks(ts("2026-04-06T08:59:59Z"), &tz)
            .expect("not due before 09:00 UTC")
            .is_empty()
    );

    ScheduleCase {
        harness,
        trace,
        review,
        source,
        task_id,
        schedule_version,
        init_main_ids: main_chat_ids(&init),
        auth,
        reports,
        works,
        reminders,
        _dir: dir,
    }
}

async fn exercise_every_run() {
    let tz = utc();
    let day1 = ts("2026-04-06T09:00:00Z");
    let day1_later = ts("2026-04-06T18:00:00Z");
    let case = setup_case(
        "schedule-every-run-",
        "every_run",
        None,
        &EVERY_RUN_ANSWERS,
    )
    .await;

    let (day1_due, day1_grant) = dispatch_day(&case, 2, day1, &tz);
    let day1_snap = case
        .wait_for_review(2, "every_run day1 delivered", |s| {
            let t = only_task(s);
            t.revision == 2 && t.received == 2 && t.status == "done"
        })
        .await;

    let day1_report = take_report(
        &case.reports,
        2,
        &case.task_id,
        NO_CHANGE_ANSWER,
        &day1_snap,
    );
    assert!(
        day1_report.event.get("report").is_none(),
        "every_run scheduled <task_events> must not carry report field: {}",
        day1_report.event
    );
    assert_delivered_scheduled_say(&case, &day1_snap, NO_CHANGE_ANSWER);
    assert_no_same_day_repeat(
        &case.harness,
        &day1_due,
        &day1_grant,
        day1,
        day1_later,
        &tz,
    );
    assert_work_runs(&case.works, &[1, 2]);
}

async fn exercise_when_it_matters() {
    let tz = utc();
    let day1 = ts("2026-04-06T09:00:00Z");
    let day1_later = ts("2026-04-06T18:00:00Z");
    let day2 = ts("2026-04-07T09:00:00Z");
    let day2_later = ts("2026-04-07T18:00:00Z");
    let case = setup_case(
        "schedule-when-it-matters-",
        "when_it_matters",
        Some("done"),
        &WHEN_IT_MATTERS_ANSWERS,
    )
    .await;

    // Day 1: no change -> Main returns plain-text `done` silently.
    let (day1_due, day1_grant) = dispatch_day(&case, 2, day1, &tz);
    let day1_snap = case
        .wait_for_review(2, "when_it_matters day1 settled", |s| {
            let t = only_task(s);
            t.revision == 2
                && t.received == 2
                && matches!(
                    t.status.as_str(),
                    "done" | "unreported" | "interrupted" | "incomplete"
                )
        })
        .await;

    let day1_task = only_task(&day1_snap);
    let day1_report = take_report(
        &case.reports,
        2,
        &case.task_id,
        NO_CHANGE_ANSWER,
        &day1_snap,
    );
    let day2_due_preview = case
        .harness
        .due_authorized_tasks(day2, &tz)
        .expect("preview day2 due")
        .len();
    assert_eq!(
        day1_report.event.get("report").and_then(Value::as_str),
        Some("when_it_matters"),
        "missing H3 report tag on when_it_matters <task_events> (after plain-text done: status={}, day2_due={day2_due_preview}): {}",
        day1_task.status,
        day1_report.event
    );
    assert_eq!(
        case.reminders.load(Ordering::SeqCst),
        0,
        "plain-text done must not trigger a reminder turn"
    );
    assert_eq!(day1_task.id, case.task_id);
    assert_eq!(day1_task.source, case.source);
    assert_eq!(day1_task.requests.len(), 1);
    assert_eq!(day1_task.requests[0].parent, case.source);
    assert_eq!(
        day1_task.status, "done",
        "when_it_matters plain-text done must settle task to done so the next occurrence can wake"
    );
    assert_eq!(user_input_ids(&day1_snap), vec![case.source.as_str()]);
    assert_eq!(main_chat_ids(&day1_snap), case.init_main_ids);
    assert_eq!(main_report_texts(&day1_snap), vec![INITIAL_ANSWER]);
    assert!(day1_snap.messages.iter().all(|m| m.assets.is_empty()));
    assert_no_same_day_repeat(
        &case.harness,
        &day1_due,
        &day1_grant,
        day1,
        day1_later,
        &tz,
    );

    // Day 2: news/alert arrives -> original task wakes and `say` publishes once.
    let (day2_due, day2_grant) = dispatch_day(&case, 3, day2, &tz);
    let day2_snap = case
        .wait_for_review(3, "when_it_matters day2 delivered", |s| {
            let t = only_task(s);
            t.revision == 3 && t.received == 3 && t.status == "done"
        })
        .await;

    let day2_report =
        take_report(&case.reports, 3, &case.task_id, ALERT_ANSWER, &day2_snap);
    assert_eq!(
        day2_report.event.get("report").and_then(Value::as_str),
        Some("when_it_matters"),
        "day2 when_it_matters <task_events> must carry report:\"when_it_matters\": {}",
        day2_report.event
    );
    assert_delivered_scheduled_say(&case, &day2_snap, ALERT_ANSWER);
    assert!(
        day2_snap
            .messages
            .iter()
            .filter(|m| m.task_id.is_none())
            .all(|m| m.text != NO_CHANGE_ANSWER),
        "silenced day1 answer must never appear in main chat"
    );
    assert_no_same_day_repeat(
        &case.harness,
        &day2_due,
        &day2_grant,
        day2,
        day2_later,
        &tz,
    );
    assert_work_runs(&case.works, &[1, 2, 3]);
}

async fn exercise_when_it_matters_empty_reply_not_silent() {
    let tz = utc();
    let day1 = ts("2026-04-06T09:00:00Z");
    let day2 = ts("2026-04-07T09:00:00Z");
    let case = setup_case(
        "schedule-when-it-matters-empty-",
        "when_it_matters",
        Some(""),
        &EVERY_RUN_ANSWERS,
    )
    .await;

    dispatch_day(&case, 2, day1, &tz);
    let day1_snap = case
        .wait_for_review(2, "when_it_matters empty reply settled", |s| {
            let t = only_task(s);
            t.revision == 2
                && t.received == 2
                && matches!(
                    t.status.as_str(),
                    "done" | "unreported" | "interrupted" | "incomplete"
                )
        })
        .await;

    let day1_task = only_task(&day1_snap);
    let day1_report = take_report(
        &case.reports,
        2,
        &case.task_id,
        NO_CHANGE_ANSWER,
        &day1_snap,
    );
    assert_eq!(
        day1_report.event.get("report").and_then(Value::as_str),
        Some("when_it_matters")
    );
    assert_eq!(
        day1_task.status, "unreported",
        "empty review reply must never be interpreted as silent done"
    );
    assert_eq!(main_chat_ids(&day1_snap), case.init_main_ids);
    assert_eq!(case.reminders.load(Ordering::SeqCst), 0);
    assert!(
        case.harness
            .due_authorized_tasks(day2, &tz)
            .expect("day2 due check after empty reply")
            .is_empty(),
        "unreported empty reply must not advance to day2 wake"
    );
}

fn assert_rejected_stale_report(
    case: &ScheduleCase,
    snap: &Snapshot,
    day2: Timestamp,
    tz: &TimeZone,
    extra_secrets: &[&str],
) {
    let task = only_task(snap);
    assert_eq!(task.id, case.task_id);
    assert_eq!(task.source, case.source);
    assert_eq!(task.requests.len(), 1);
    assert_eq!(
        task.status, "interrupted",
        "stale scheduled report must be rejected as interrupted, never done"
    );
    assert_eq!(main_chat_ids(snap), case.init_main_ids);
    assert_eq!(main_report_texts(snap), vec![INITIAL_ANSWER]);
    assert!(
        snap.messages.iter().all(|m| m.text != NO_CHANGE_ANSWER),
        "stale scheduled answer must never be published or silently recorded"
    );
    assert_eq!(case.reminders.load(Ordering::SeqCst), 0);
    assert!(
        case.harness
            .due_authorized_tasks(day2, tz)
            .expect("day2 due check after stale report rejection")
            .is_empty(),
        "rejected stale scheduled run must not auto-wake on day2"
    );
    let snap_json = serde_json::to_string(snap).expect("serialize snapshot");
    let snap_debug = format!("{snap:?}");
    for secret in ["synthetic-owner", "synthetic-gen-1", SECRET_BRIEF]
        .into_iter()
        .chain(extra_secrets.iter().copied())
    {
        assert!(
            !snap_json.contains(secret) && !snap_debug.contains(secret),
            "snapshot must never leak private grant or schedule material ({secret})"
        );
    }
}

async fn exercise_stale_review_rejection(
    tag: &str,
    report_policy: &'static str,
    rev2_reply: Option<&'static str>,
    mutate: impl FnOnce(&ScheduleCase, &TimeZone),
    extra_secrets: &[&str],
) {
    let tz = utc();
    let day1 = ts("2026-04-06T09:00:00Z");
    let day2 = ts("2026-04-07T09:00:00Z");
    let report_gate = Arc::new(Pause::default());
    let case = setup_case_with_gates(
        tag,
        report_policy,
        rev2_reply,
        &EVERY_RUN_ANSWERS,
        Rev2Gates {
            work: None,
            report: Some(Arc::clone(&report_gate)),
        },
    )
    .await;

    dispatch_day(&case, 2, day1, &tz);
    case.wait_for_review(2, "rev2 review entered before mutation", |_| {
        report_gate.entered()
    })
    .await;
    mutate(&case, &tz);
    report_gate.release.notify_one();

    let day1_snap = case
        .trace
        .wait(&case.harness, "stale rev2 review settled", |s| {
            let t = only_task(s);
            t.revision == 2
                && t.received == 2
                && matches!(
                    t.status.as_str(),
                    "done" | "unreported" | "interrupted" | "incomplete"
                )
        })
        .await;
    take_report(
        &case.reports,
        2,
        &case.task_id,
        NO_CHANGE_ANSWER,
        &day1_snap,
    );
    assert_rejected_stale_report(&case, &day1_snap, day2, &tz, extra_secrets);
    assert_work_runs(&case.works, &[1, 2]);
}

async fn exercise_in_flight_work_generation_change_skips_review() {
    let tz = utc();
    let day1 = ts("2026-04-06T09:00:00Z");
    let day2 = ts("2026-04-07T09:00:00Z");
    let work_gate = Arc::new(Pause::default());
    let case = setup_case_with_gates(
        "schedule-stale-work-gen-",
        "every_run",
        None,
        &EVERY_RUN_ANSWERS,
        Rev2Gates {
            work: Some(Arc::clone(&work_gate)),
            report: None,
        },
    )
    .await;

    dispatch_day(&case, 2, day1, &tz);
    case.trace
        .wait(&case.harness, "rev2 work entered before gen rotate", |_| {
            work_gate.entered()
        })
        .await;
    case.auth
        .lock()
        .expect("auth lock")
        .as_mut()
        .expect("auth state")
        .generation = "synthetic-gen-2".into();
    work_gate.release.notify_one();

    let day1_snap = case
        .trace
        .wait(&case.harness, "stale rev2 work settled", |s| {
            let t = only_task(s);
            t.revision == 2
                && t.received == 2
                && matches!(
                    t.status.as_str(),
                    "done" | "unreported" | "interrupted" | "incomplete"
                )
        })
        .await;
    assert_rejected_stale_report(
        &case,
        &day1_snap,
        day2,
        &tz,
        &["synthetic-gen-2"],
    );
    assert!(
        only_task(&day1_snap).report.is_none(),
        "stale in-flight work must not save old report"
    );
    assert_eq!(
        case.reports.lock().expect("reports lock").len(),
        1,
        "stale in-flight work must not invoke a paid Main review"
    );
    assert_work_runs(&case.works, &[1, 2]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn schedule_report_when_it_matters_silences_done_and_contrasts_every_run()
{
    exercise_every_run().await;
    exercise_when_it_matters().await;
    exercise_when_it_matters_empty_reply_not_silent().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stale_scheduled_reports_are_rejected_on_generation_owner_and_schedule_change()
 {
    // Same account, non-empty generation rotated during when_it_matters silent review.
    exercise_stale_review_rejection(
        "schedule-stale-silent-gen-",
        "when_it_matters",
        Some("done"),
        |case, _| {
            case.auth
                .lock()
                .expect("auth lock")
                .as_mut()
                .expect("auth state")
                .generation = "synthetic-gen-2".into();
        },
        &["synthetic-gen-2"],
    )
    .await;

    // Account owner switched during when_it_matters silent review.
    exercise_stale_review_rejection(
        "schedule-stale-silent-owner-",
        "when_it_matters",
        Some("done"),
        |case, _| {
            case.auth
                .lock()
                .expect("auth lock")
                .as_mut()
                .expect("auth state")
                .owner = "synthetic-owner-2".into();
        },
        &["synthetic-owner-2"],
    )
    .await;

    // Schedule replaced (version + policy_version bumped) during when_it_matters silent review.
    exercise_stale_review_rejection(
        "schedule-stale-silent-version-",
        "when_it_matters",
        Some("done"),
        |case, tz| {
            let replacement = TaskScheduleSpec {
                at: "10:00".into(),
                tzid: Some("UTC".into()),
                days: None,
                brief: Some("REPLACED_SCHEDULE_BRIEF_895".into()),
                report: Some("when_it_matters".into()),
            };
            let next_ver = case
                .harness
                .set_task_schedule(
                    &case.task_id,
                    Some(&replacement),
                    false,
                    ts("2026-04-06T09:05:00Z"),
                    tz,
                )
                .expect("replace schedule during review");
            assert_eq!(next_ver, 3);
        },
        &["REPLACED_SCHEDULE_BRIEF_895"],
    )
    .await;

    // Same account, non-empty generation rotated during every_run say(complete:true) publish.
    exercise_stale_review_rejection(
        "schedule-stale-publish-gen-",
        "every_run",
        None,
        |case, _| {
            case.auth
                .lock()
                .expect("auth lock")
                .as_mut()
                .expect("auth state")
                .generation = "synthetic-gen-2".into();
        },
        &["synthetic-gen-2"],
    )
    .await;

    // Non-empty generation rotated while rev2 Work is in flight: drops before paid Main review.
    exercise_in_flight_work_generation_change_skips_review().await;
}
