use super::*;
use serde::Serialize;

const RESEARCH: &str =
    "写一份 SQLite FTS5 检索入门 Markdown，含建表和 MATCH 示例";
const GUIDE: &str = "做一份深圳三日游静态 HTML，每天标地点、餐食和交通";
const STATUS: &str = "这两件事各自到哪一步了？";
const CHANGE: &str = "只改深圳攻略，第三天改吃盐田海鲜粥，其余安排不变。";
const DATA_A: &str = "图书馆培训需求\n使用一张名为 library_search 的 FTS5 虚拟表，字段 title 与 body。示例语料包含三本书的英文标题和内容，分别讲园艺、烹饪和历史，园艺书正文含 garden。给零基础读者一套可以在空数据库顺次执行的 SQL，分别讲解单词检索、短语、前缀、布尔、列过滤和排序，逐条写出预期命中项与原因。最后给两个常见报错和检查过程，解释中文切词局限。每节都给出可独立复核的小练习和解析，展示至少两个查询条件的对照结果及扩充资料时如何避免误读。再讲解 NEAR 邻近检索、片段高亮、相关度排序、常见特殊字符，给出排序前后的结果样例。使用独立的 sql 围栏写可运行代码，错误示例只用文字解释。无需联网。";
const DATA_B: &str = "深圳城市漫步，三天都从会展中心地铁站出发，晚上回到原站。第一天早上莲花山公园，下午市民中心，晚餐椰子鸡。第二天上午大芬油画村，下午东门，晚餐牛肉火锅。第三天上午大梅沙，下午海滨栈道，晚餐窑鸡。按天给出出发到返程的详细路线、地铁换乘、步行方向、午餐和晚餐，以及雨天备选。每段列出预计时长和注意事项。给每一天各写一份有逐小时安排、具体步行衔接和就餐建议的表格，再各配一份能独立执行的下雨行程、同行老人注意事项和当天分项花费预估。上午、下午、晚间各给一条现场实用提示，每天至少八段行程，不要压成景点列表。页面需包含三天独立的清晰时间表，手机可读，纯静态 HTML，样式内嵌，无脚本和远程资源。无需联网。";

#[derive(Default, Serialize)]
struct Checks {
    both_received: bool,
    answer_during_both: bool,
    progress_during_both: bool,
    work_continued: bool,
    edit_before_delivery: bool,
    source_materials: bool,
    independent_files: bool,
    exact_revision: bool,
}

fn running(t: &Task) -> bool {
    t.status == "running" && t.revision == 1 && t.received == 1
}

fn observe(s: &Snapshot, keys: &[String; 5], at: Instant, event: &str) -> bool {
    let seen = [&keys[0], &keys[1]].map(|id| task(s, id).ok());
    let state = seen.map(|t| t.map(|t| (&t.status, t.revision, t.received)));
    println!(
        "live_observation {}",
        json!({"event":event,"ms":at.elapsed().as_millis(),"tasks":state})
    );
    seen.into_iter().all(|t| t.is_some_and(running))
}

fn work_pending(gateway: &Gateway, t: &Task) -> Check<bool> {
    let work = format!("work/{}/{}", t.id, t.revision);
    let attempts = gateway
        .recorded_attempts(&work)
        .map_err(|_| "no work attempts")?;
    let turns = gateway.0.turns.lock().map_err(|_| "no attempt state")?;
    Ok(attempts.iter().any(|a| {
        turns
            .recent
            .iter()
            .any(|turn| turn.id == a.turn_id && turn.outcome.is_none())
    }))
}

fn both_active(
    window: &Window,
    s: &Snapshot,
    keys: &[String; 5],
    at: Instant,
    event: &str,
) -> Check<bool> {
    if !observe(s, keys, at, event) {
        return Ok(false);
    }
    let pending = [
        work_pending(&window.gateway, task(s, &keys[0])?)?,
        work_pending(&window.gateway, task(s, &keys[1])?)?,
    ];
    println!(
        "live_work {}",
        json!({"event":event,"request_pending":pending})
    );
    Ok(pending == [true, true])
}

fn alone(work: &Task, upload: &Material) -> bool {
    work.requests
        .first()
        .is_some_and(|r| r.upload_ids == std::slice::from_ref(&upload.id))
        && work
            .requests
            .iter()
            .skip(1)
            .all(|r| r.upload_ids.is_empty())
}

fn expected_execution(
    input: u64,
    revision: u64,
    received: u64,
    feedback: usize,
) -> bool {
    feedback <= 2
        && input.checked_add(feedback as u64) == Some(revision)
        && revision == received
}

#[test]
fn review_revisions_never_count_as_extra_user_requests() {
    assert!(expected_execution(1, 1, 1, 0));
    assert!(expected_execution(2, 3, 3, 1));
    assert!(expected_execution(2, 4, 4, 2));
    assert!(!expected_execution(2, 3, 3, 0));
    assert!(!expected_execution(2, 3, 2, 1));
    assert!(!expected_execution(2, 2, 2, 1));
    assert!(!expected_execution(2, 5, 5, 3));
}

fn current_link(link: &Value, id: &str, input: &str, received: u64) -> bool {
    link["taskId"] == id
        && link["revision"] == input
        && link["received"].as_str() == Some(received.to_string().as_str())
}

#[test]
fn the_public_link_preserves_the_user_input_version_after_correction() {
    let link = json!({"taskId":"guide","revision":"2","received":"3"});
    assert!(current_link(&link, "guide", "2", 3));
    assert!(!current_link(&link, "guide", "3", 3));
    assert!(!current_link(&link, "guide", "2", 2));
    assert!(!current_link(&link, "other", "2", 3));
}

impl Window {
    async fn answer(&self, key: &str) -> Check<String> {
        self.wait(125, |s| {
            s.messages.iter().any(|m| {
                (m.reply_to.as_deref() == Some(key) && m.origin == "main")
                    || (m.id == key && m.status == "interrupted")
            })
        })
        .await?;
        let messages = data(
            self.ipc
                .pa_messages_get(req(
                    &self.epoch,
                    json!({"taskId":null,"cursor":null}),
                ))
                .await,
        )?;
        let mut answers = messages["items"]
            .as_array()
            .ok_or("messages")?
            .iter()
            .filter(|m| m["replyTo"] == key && m["origin"] == "main");
        let response = answers.next().ok_or("no public answer")?["text"]
            .as_str()
            .ok_or("empty")?;
        check(
            !response.is_empty() && answers.next().is_none(),
            "ambiguous answer",
        )?;
        Ok(response.to_owned())
    }

    // An internal correction advances execution, never the user's input count.
    pub(super) fn verified_execution(
        &self,
        task: &Task,
        input: u64,
    ) -> Check<bool> {
        if !expected_execution(
            input,
            task.revision,
            task.received,
            task.feedback.len(),
        ) || task.requests.last().and_then(|r| r.revision) != Some(input)
        {
            return Ok(false);
        }
        for revision in input..task.revision {
            if !self.looked_up(
                &format!("report/{}/{revision}", task.id),
                "chat_send",
            )? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    fn looked_up(&self, key: &str, tool: &str) -> Check<bool> {
        self.observed(key, |o| {
            o["tools"]
                .as_array()
                .is_some_and(|l| l.iter().any(|name| name == tool))
        })
    }

    pub(super) fn observed(
        &self,
        key: &str,
        predicate: impl Fn(&Value) -> bool,
    ) -> Check<bool> {
        let attempts = self
            .gateway
            .recorded_attempts(key)
            .map_err(|_| "attempt attribution")?;
        let book = self.gateway.0.turns.lock().map_err(|_| "usage")?;
        Ok(attempts.iter().any(|a| {
            book.recent
                .iter()
                .filter(|t| t.id == a.turn_id)
                .filter_map(|t| t.outcome.as_ref())
                .any(&predicate)
        }))
    }
}

fn status_mentions_both(answer: &str) -> bool {
    let lower = answer.to_lowercase();
    let found = |options: &[&str]| options.iter().any(|s| lower.contains(s));
    found(&["sqlite", "fts5", "检索"])
        && found(&["深圳", "三日游"])
        && found(&[
            "写",
            "进行",
            "处理",
            "制作",
            "整理",
            "准备",
            "生成",
            "撰",
            "工作",
            "开发",
            "执行",
            "起草",
            "调研",
            "正在做",
            "还在跑",
            "在推进",
        ])
        && !found(&[
            "已交付",
            "已经完成",
            "已完成",
            "已发给",
            "正在排队",
            "等待确认",
            "暂停",
            "没有在",
            "不是正在",
            "无法确认",
            "不能确认",
            "是否正在",
            "已结束",
            "已中断",
        ])
}

#[test]
fn status_requires_both_topics_and_live_activity() {
    assert!(status_mentions_both("SQLite 入门和深圳三日游都在撰写中"));
    assert!(status_mentions_both(
        "两个都还在跑，SQLite 和深圳三日游都已经收到资料，正在做，还没出结果"
    ));
    assert!(status_mentions_both("SQLite、深圳都还在跑。"));
    assert!(status_mentions_both("SQLite 和深圳正在做。"));
    for text in [
        "深圳攻略正在写",
        "SQLite 和深圳都没有在跑",
        "SQLite 和深圳都不是正在做",
        "暂时无法确认 SQLite 和深圳是否正在进行",
        "SQLite 已结束，深圳三日游还在跑",
        "两个任务都在进行",
        "SQLite 和深圳三日游已完成",
        "SQLite 和深圳三日游已交付，正在整理",
    ] {
        assert!(!status_mentions_both(text));
    }
}

async fn run(
    window: &Window,
    keys: &[String; 5],
    materials: &[Material; 2],
    checks: &mut Checks,
) -> Check<[(Value, String); 2]> {
    let at = Instant::now();
    let [a, b, q, p, edit] = keys;
    for (key, description, upload) in
        [(a, RESEARCH, &materials[0]), (b, GUIDE, &materials[1])]
    {
        window
            .submit(key, description, std::slice::from_ref(&upload.id))
            .await?;
        observe(
            &window.snapshot()?,
            keys,
            at,
            if key == a { "a_accepted" } else { "b_accepted" },
        );
    }
    let view = window
        .wait(110, |s| {
            [a, b]
                .iter()
                .all(|k| task(s, k).is_ok_and(|t| t.received > 0))
                || terminal(s, a)
                || terminal(s, b)
        })
        .await?;
    checks.both_received = observe(&view, keys, at, "both_received");
    check(checks.both_received, "missing overlap before question")?;
    observe(&view, keys, at, "question_asked");
    window.submit(q, LEAP, &[]).await?;
    let answer = window.answer(q).await?;
    let at_answer =
        both_active(window, &window.snapshot()?, keys, at, "question_visible")?;
    checks.answer_during_both =
        checks.both_received && at_answer && leap_answer(&answer);
    let at_progress = observe(&window.snapshot()?, keys, at, "progress_asked");
    window.submit(p, STATUS, &[]).await?;
    let progress = window.answer(p).await?;
    let seen =
        both_active(window, &window.snapshot()?, keys, at, "progress_visible")?;
    let lookup = window.looked_up(p, "chat_list")?;
    checks.progress_during_both =
        at_progress && seen && lookup && status_mentions_both(&progress);
    println!(
        "live_answers {}",
        json!({"answer_29":leap_answer(&answer),"lookup":lookup,"both_topics":status_mentions_both(&progress)})
    );

    let before = window.snapshot()?;
    let guide = task(&before, b)?;
    let name = guide.id.clone();
    let provisional =
        matches!(guide.status.as_str(), "running" | "pending_report")
            && guide.revision == 1
            && guide.received == 1
            && !before
                .messages
                .iter()
                .flat_map(|m| &m.assets)
                .any(|file| file.task == name);
    observe(&before, keys, at, "change_asked");
    window.submit(edit, CHANGE, &[]).await?;
    let accepted = window.snapshot()?;
    observe(&accepted, keys, at, "change_accepted");
    checks.edit_before_delivery = provisional
        && !accepted
            .messages
            .iter()
            .flat_map(|m| &m.assets)
            .any(|file| file.task == name);
    let received_edit = |t: &Task| {
        t.id == name
            && t.requests.last().is_some_and(|r| {
                r.parent == *edit
                    && r.revision.is_some_and(|v| v >= 2 && v <= t.received)
            })
    };
    let revised = window
        .wait(160, |s| {
            task(s, b).is_ok_and(received_edit)
                || (terminal(s, edit)
                    && task(s, b).ok().is_none_or(|t| t.revision <= 1))
        })
        .await?;
    observe(
        &revised,
        keys,
        at,
        if task(&revised, b).is_ok_and(received_edit) {
            "change_landed"
        } else {
            "change_unconfirmed"
        },
    );
    let final_view = window
        .wait(500, |s| keys.iter().all(|k| terminal(s, k)))
        .await?;
    observe(&final_view, keys, at, "settled");
    let left = task(&final_view, a)?;
    let right = task(&final_view, b)?;
    let foreign = final_view
        .tasks
        .iter()
        .any(|t| [q, p, edit].contains(&&t.source));
    let historical = final_view
        .messages
        .iter()
        .flat_map(|m| &m.assets)
        .filter(|asset| {
            (asset.task == name && asset.revision != right.revision)
                || (asset.task == left.id && asset.revision != left.revision)
        })
        .count();
    let current_file = |task: &Task| -> Check<bool> {
        let key = format!("work/{}/{}", task.id, task.revision);
        Ok(window.looked_up(&key, "write")?
            || window.looked_up(&key, "edit")?)
    };
    checks.work_continued = left.status == "done"
        && right.status == "done"
        && at_answer
        && seen
        && window.looked_up(&format!("work/{}/1", left.id), "write")?
        && (window.looked_up(&format!("work/{}/2", right.id), "write")?
            || window.looked_up(&format!("work/{}/2", right.id), "edit")?)
        && current_file(left)?
        && current_file(right)?;
    checks.edit_before_delivery &= historical == 0;
    println!(
        "live_revisions {}",
        json!({
            "a_execution": left.revision, "b_execution": right.revision,
            "a_feedback": left.feedback.len(), "b_feedback": right.feedback.len(),
            "b_edit_received": received_edit(right)
        })
    );
    checks.exact_revision = received_edit(right)
        && left.id != name
        && right.id == name
        && !foreign
        && left.requests.len() == 1
        && left.requests[0].parent == *a
        && right.requests.len() == 2
        && right.requests[0].parent == *b
        && right.requests[0].revision == Some(1)
        && window.verified_execution(left, 1)?
        && window.verified_execution(right, 2)?
        && right.requests.last().is_some_and(|r| {
            r.parent == *edit && r.brief.contains("盐田海鲜粥")
        });
    println!(
        "live_links {}",
        json!({"a_requests":left.requests.len(),"b_requests":right.requests.len(),"extra_task":foreign,"earlier_deliveries":historical,"revision_landed":checks.exact_revision})
    );
    for (key, material) in [(a, &materials[0]), (b, &materials[1])] {
        window.original(key, material).await?;
    }
    checks.source_materials = materials[0].id != materials[1].id
        && materials[0].path.file_name() == materials[1].path.file_name()
        && alone(left, &materials[0])
        && alone(right, &materials[1]);
    let markdown = window.latest(left, a, "text/markdown").await?;
    let html = window.latest(right, edit, "text/html").await?;
    let messages = data(
        window
            .ipc
            .pa_messages_get(req(
                &window.epoch,
                json!({"taskId":null,"cursor":null}),
            ))
            .await,
    )?;
    for (key, asset) in [(a, &markdown.0), (edit, &html.0)] {
        let matches = messages["items"]
            .as_array()
            .ok_or("messages")?
            .iter()
            .filter(|m| {
                m["origin"] == "report"
                    && m["replyTo"] == *key
                    && m["assets"][0] == *asset
            })
            .count();
        check(matches == 1, "missing or repeated public delivery")?;
    }
    for (key, task, input) in
        [(a, left, "1"), (b, right, "1"), (edit, right, "2")]
    {
        let receipt = data(
            window
                .ipc
                .pa_input_get(req(&window.epoch, json!({"inputId":key})))
                .await,
        )?;
        let links = receipt["links"].as_array().ok_or("missing link")?;
        check(
            receipt["messageId"] == *key
                && links.len() == 1
                && current_link(&links[0], &task.id, input, task.received),
            "task association",
        )?;
    }
    Ok([markdown, html])
}

fn guide_matches(html: &str, preview: &str) -> bool {
    let lower = html.to_lowercase();
    lower.contains("<html")
        && lower.contains("</html>")
        && !lower.contains("<script")
        && !lower.contains("library_search")
        && !lower.contains("fts5")
        && !html.contains("窑鸡")
        && !preview.contains("窑鸡")
        && third_day_dinner(html, "盐田海鲜粥")
        && crate::client::static_html(html).is_ok_and(|s| s == preview)
        && [
            "莲花山",
            "大芬",
            "大梅沙",
            "椰子鸡",
            "牛肉火锅",
            "盐田海鲜粥",
        ]
        .iter()
        .all(|s| html.contains(s) && preview.contains(s))
}

#[test]
fn third_day_dinner_needs_a_meal_cell_not_a_cost_heading() {
    let dish = "盐田海鲜粥";
    let check = |rows: &str| {
        third_day_dinner(&format!("<h2>第3天</h2><table>{rows}</table>"), dish)
    };
    let heading = "<tr><th>交通</th><th>午餐</th><th>晚餐（盐田海鲜粥）</th><th>合计</th></tr>";
    let meal = "<tr><td>18:00</td><td>晚餐：盐田海鲜粥</td></tr>";
    assert!(check(&format!("{meal}{heading}")));
    assert!(!check(heading));
    assert!(!check(
        "<tr><td>晚餐：炒饭</td><td>备注：盐田海鲜粥仅备选</td></tr>"
    ));
    assert!(!check("<tr><th>晚餐：盐田海鲜粥</th></tr>"));
    assert!(!check(
        "<tr><td>盐田海鲜粥</td><td>晚餐</td><td>炒饭</td></tr>"
    ));
    assert!(!check(
        "<tr><th>午餐</th><th>晚餐</th></tr><tr><td>盐田海鲜粥</td><td>盐田海鲜粥</td></tr>"
    ));
    assert!(check("<tr><th>晚餐</th><td>盐田海鲜粥</td></tr>"));
}

#[test]
fn third_day_dinner_cannot_be_displaced_by_an_extra_lunch_or_title() {
    const PAGE: &str = "<html><body><h2>第一天</h2>莲花山 椰子鸡<h2>第二天</h2>大芬 牛肉火锅<h2>第三天</h2>大梅沙<table><tr><td>午餐</td><td>蒸米粉</td></tr><tr><td>18:00</td><td>晚餐</td><td>盐田海鲜粥</td></tr></table></body></html>";
    let read = |html: &str| crate::client::static_html(html).unwrap();
    assert!(guide_matches(PAGE, &read(PAGE)));
    for other in [
        PAGE.replace("<body>","<body><h1>大梅沙三日行</h1>").replace("盐田海鲜粥","蒸鱼").replace("大芬 牛肉火锅","大芬 牛肉火锅<table><tr><td>晚餐：盐田海鲜粥</td></tr></table>"),
        PAGE.replace("盐田海鲜粥", "窑鸡")
            .replace("蒸米粉", "盐田海鲜粥"),
        PAGE.replace("盐田海鲜粥", "窑鸡")
            .replace("第三天", "第三天 盐田海鲜粥"),
        PAGE.replace("盐田海鲜粥", "蒸米粉")
            .replace("蒸米粉</td></tr><tr>", "盐田海鲜粥</td></tr><tr>"),
        PAGE.replace("大芬", "大芬 盐田海鲜粥")
            .replace("<td>盐田海鲜粥", "<td>鱼片"),
    ] {
        assert!(
            !guide_matches(&other, &read(&other)),
            "an unrelated occurrence cannot establish the requested change"
        );
        assert!(
            !guide_matches(PAGE, &read(&other)),
            "reader showed a different meal"
        );
    }
}

fn files(root: &Path, results: [(Value, String); 2], key: &str) -> Check<()> {
    let [(a, first), (b, second)] = results;
    let md = closed(root, &a)?;
    let html = closed(root, &b)?;
    let artifact = Path::new(".scratch").join("qa").join(key);
    std::fs::create_dir_all(artifact.parent().ok_or("scratch dir")?)
        .map_err(|_| "scratch")?;
    std::fs::create_dir(&artifact).map_err(|_| "artifact directory")?;
    for (name, body) in [
        ("research.txt", &md),
        ("guide.txt", &html),
        ("preview.txt", &second),
    ] {
        std::fs::write(artifact.join(name), body).map_err(|_| "artifact")?;
    }
    let query = md.to_lowercase();
    let mark_ok = first == md
        && [
            "library_search",
            "fts5",
            "create virtual table",
            "match",
            "garden",
        ]
        .iter()
        .all(|s| query.contains(s))
        && !md.contains("盐田")
        && !md.contains("大梅沙");
    let guide_ok = guide_matches(&html, &second);
    println!(
        "live_content {}",
        json!({"markdown":mark_ok,"html":guide_ok,"raw_and_preview":a["assetId"]!=b["assetId"]})
    );
    check(
        mark_ok && guide_ok && a["assetId"] != b["assetId"],
        "review independent artifacts",
    )
}

pub(in super::super) async fn pair() -> Check<()> {
    let window = Window::start("pair", 72).await?;
    let root = window.workspace.clone();
    let initial = window.snapshot()?;
    check(
        initial.tasks.is_empty() && initial.messages.is_empty(),
        "trial already used",
    )?;
    let materials =
        [window.upload(DATA_A).await?, window.upload(DATA_B).await?];
    let keys = std::array::from_fn(|_| uuid::Uuid::now_v7().to_string());
    let mut checks = Checks::default();
    let result = run(&window, &keys, &materials, &mut checks).await;
    if result.is_err() {
        let _ = window
            .wait(410, |s| {
                s.messages
                    .iter()
                    .filter(|m| keys.contains(&m.id))
                    .all(|m| terminal(s, &m.id))
            })
            .await;
    }
    let usage = window.settle(&keys).await;
    drop(window);
    let artifacts = result.and_then(|v| files(&root, v, &keys[0]));
    checks.independent_files = artifacts.is_ok();
    let ok = json!(checks)
        .as_object()
        .is_some_and(|x| x.values().all(|v| *v == true));
    println!(
        "live_scenario {}",
        json!({"scenario":"pair","ok":ok,"checks":checks})
    );
    usage?;
    artifacts?;
    check(ok, "incomplete overlap or delivery")
}
