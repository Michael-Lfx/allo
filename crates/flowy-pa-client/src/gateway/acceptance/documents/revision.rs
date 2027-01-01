//! Re-open both editions of an actual document. Only test data crosses the picker.
use super::*;
use serde::Serialize;

const BRIEF: &str = "请把随附行程整理成一个深圳三日游静态 HTML 文件，每天标出地点、午餐、晚餐和交通，沿用资料里的原词。";
const NOTE: &str = "第一天：莲花山公园，午餐虾饺，晚餐椰子鸡，地铁三号线。\n第二天：大芬油画村，午餐肠粉，晚餐牛肉火锅，地铁五号线。\n第三天：大梅沙，午餐蒸米粉，晚餐窑鸡，地铁八号线。\n按日用三行表格，每天一个单元格写晚餐名。不要扩展，也不要重复餐名。";
const CHANGE: &str = "只改深圳攻略，第三天改吃盐田海鲜粥，其余安排不变。";
const BEFORE: &str = "窑鸡";
const AFTER: &str = "盐田海鲜粥";

#[derive(Default, Serialize)]
struct Proof {
    latest_parents: bool,
    original_intact: bool,
    historical_bytes: bool,
    unchanged_fields: bool,
    no_new_requests: bool,
}

fn only_dinner(first: &str, last: &str) -> bool {
    first.matches(BEFORE).count() == 1
        && !first.contains(AFTER)
        && first.replacen(BEFORE, AFTER, 1) == last
        && third_day_dinner(first, BEFORE)
        && third_day_dinner(last, AFTER)
        && first.to_lowercase().contains("<html")
        && !first.to_lowercase().contains("<script")
        && [
            "第一天",
            "第二天",
            "第三天",
            "莲花山公园",
            "大芬油画村",
            "大梅沙",
            "虾饺",
            "椰子鸡",
            "肠粉",
            "牛肉火锅",
            "蒸米粉",
            "三号线",
            "五号线",
            "八号线",
        ]
        .iter()
        .all(|text| first.contains(text))
}

#[test]
fn third_day_dinner_requires_the_actual_dinner_cell_in_both_versions() {
    let table = "<html><body><table><tr><th>行程</th><th>地点</th><th>午餐</th><th>晚餐</th><th>交通</th></tr><tr><td>第一天</td><td>莲花山公园</td><td>虾饺</td><td>椰子鸡</td><td>三号线</td></tr><tr><td>第二天</td><td>大芬油画村</td><td>肠粉</td><td>牛肉火锅</td><td>五号线</td></tr><tr><td>第三天</td><td>大梅沙</td><td>蒸米粉</td><td>窑鸡</td><td>八号线</td></tr></table></body></html>";
    assert!(only_dinner(table, &table.replace(BEFORE, AFTER)));
    let alternative = table
        .replace("午餐", "午饭")
        .replace("交通</th>", "备选</th><th>交通</th>")
        .replace(
            "蒸米粉</td><td>窑鸡",
            "午饭：蒸米粉</td><td>炒饭</td><td>晚餐：窑鸡",
        );
    assert!(!only_dinner(
        &alternative,
        &alternative.replace(BEFORE, AFTER)
    ));
    for wrong in [
        table.replace("蒸米粉</td><td>窑鸡", "窑鸡</td><td>蒸米粉"),
        table.replace("午餐</th><th>晚餐", "晚餐</th><th>午餐"),
        table
            .replace("第三天", "day-2")
            .replace("第二天", "第三天")
            .replace("day-2", "第二天"),
    ] {
        assert!(!only_dinner(&wrong, &wrong.replace(BEFORE, AFTER)));
    }
}

#[test]
fn meal_labels_in_separate_cells_are_local_to_the_dish() {
    let matches =
        |row: &str| third_day_dinner(&format!("<table>{row}</table>"), "米糕");
    let row = "<tr><th>第三天</th><td>午餐：豆花</td><td>晚餐：米糕</td></tr>";
    assert!(matches(row));
    let daily = "<tr><th>第一天</th><td>午餐：甲</td><td>晚餐：乙</td></tr><tr><th>第二天</th><td>午餐：丙</td><td>晚餐：丁</td></tr>";
    assert!(matches(&format!("{daily}{row}")));
    assert!(matches(&format!(
        "<tr><td>无关</td></tr></table><table>{daily}{row}"
    )));
    assert!(matches(&row.replace("晚餐：", "晚饭: ")));
    let backup = "<tr><th>第三天</th><td>午饭：豆花</td><td>炒饭</td><td>晚餐：米糕</td></tr>";
    for bad in [
        format!(
            "<tr><th>天</th><th>午饭</th><th>晚餐</th><th>备选</th></tr>{backup}"
        ),
        format!(
            "<tr><td>天</td><td>午饭</td><td>晚餐</td><td>备选</td></tr>{backup}"
        ),
        format!(
            "<tr><th>天</th><th>中午</th><th>晚上</th><th>备选</th></tr>{backup}"
        ),
        format!(
            "<tr><td>天</td><td>中午</td><td>晚上</td><td>备选</td></tr>{backup}"
        ),
        row.replace("午餐：豆花", "含午餐"),
        row.replace("午餐：豆花", "午餐："),
        row.replace("豆花</td>", "豆花</td><td>午餐：豆花</td>"),
        row.replace("第三天", "第三天附注"),
        row.replace("第三天", "第二天"),
        row.replace("晚餐", "午餐"),
        row.replace("晚餐", "晚餐预算"),
        row.replace("晚餐：", "备选晚餐："),
        row.replace("米糕", "米糕（备选）"),
        row.replace("豆花", "米糕"),
        row.replace("豆花</td><td>", "豆花，"),
        row.replace("</tr>", "<td>晚餐：面</td></tr>"),
        format!("<tr><th>天</th><th>晚餐</th><th>午餐</th></tr>{row}"),
        format!(
            "<tr><th>第三天</th></tr>{}",
            row.replace("第三天", "第四天")
        ),
        format!(
            "<tr><th>天</th><th>午餐</th><th>晚餐</th></tr>{}",
            row.replace("晚餐", "午餐")
        ),
    ] {
        assert!(!matches(&bad), "{bad}");
    }
}

async fn read_current(
    window: &Window,
    key: &str,
    edit: &str,
    first: &Value,
    last: &Value,
) -> Check<()> {
    for (input, version) in [(key, "1"), (edit, "2")] {
        let r = data(
            window
                .ipc
                .pa_input_get(req(&window.epoch, json!({"inputId":input})))
                .await,
        )?;
        let link = &r["links"][0];
        check(
            r["messageId"] == input
                && r["links"].as_array().is_some_and(|a| a.len() == 1)
                && link["revision"] == version
                && link["received"] == "2"
                && link["taskId"] == last["taskId"],
            "receipt mapping",
        )?;
    }
    let list = data(
        window
            .ipc
            .pa_library_get(req(
                &window.epoch,
                json!({"cursor":null,"query":null}),
            ))
            .await,
    )?;
    let messages = data(
        window
            .ipc
            .pa_messages_get(req(
                &window.epoch,
                json!({"taskId":null,"cursor":null}),
            ))
            .await,
    )?;
    for (asset, wrong) in [(first, edit), (last, key)] {
        let mut matching = list["items"]
            .as_array()
            .ok_or("missing library")?
            .iter()
            .filter(|row| row["kind"] == "output" && row["ref"] == *asset);
        let report =
            &matching.next().ok_or("missing library row")?["messageId"];
        check(
            matching.next().is_none()
                && messages["items"]
                    .as_array()
                    .ok_or("missing messages")?
                    .iter()
                    .any(|m| {
                        &m["messageId"] == report
                            && m["origin"] == "report"
                            && m["replyTo"] == asset["parentId"]
                            && m["assets"][0] == *asset
                    }),
            "historical message link",
        )?;
        let cross = window
            .ipc
            .pa_asset_open(req(
                &window.epoch,
                json!({"parentId":wrong,"assetId":asset["assetId"]}),
            ))
            .await
            .map_err(|_| "cross read unconfirmed")?;
        check(
            cross["ok"] == false && cross["data"].is_null(),
            "wrong parent allowed",
        )?;
    }
    Ok(())
}
async fn revise(
    brief: &str,
    change: &str,
    window: &Window,
    keys: &[String; 2],
    checks: &mut Proof,
) -> Check<[Value; 2]> {
    let [key, edit] = keys;
    let doc = window.upload(NOTE).await?;
    let at = Instant::now();
    window
        .submit(key, brief, std::slice::from_ref(&doc.id))
        .await?;
    let before = window.wait(345, |s| terminal(s, key)).await?;
    let task1 = task(&before, key)?;
    let (first, first_text) = window.latest(task1, key, "text/html").await?;
    check(
        task1.revision == 1
            && first_text.contains(BEFORE)
            && !first_text.contains(AFTER),
        "missing comparable first draft",
    )?;
    println!(
        "live_previous {}",
        json!({"initial_ms":at.elapsed().as_millis(),"revision":task1.revision,"meal_in_v1":true})
    );
    window.submit(edit, change, &[]).await?;
    let after = window
        .wait(345, |s| terminal(s, edit) && terminal(s, key))
        .await?;
    let task2 = task(&after, key)?;
    let (last, last_text) = window.latest(task2, edit, "text/html").await?;
    check(
        last_text.contains(AFTER) && !last_text.contains(BEFORE),
        "replacement missing or original dinner still present",
    )?;
    let calls = window.gateway.requests();
    check(
        after.tasks.len() == 1
            && task2.id == task1.id
            && task2.revision == 2
            && task2.received == 2
            && task2.requests.len() == 2
            && task2.requests[1].parent == *edit
            && last["assetId"] != first["assetId"],
        "revision not linked",
    )?;
    read_current(window, key, edit, &first, &last).await?;
    checks.latest_parents = true;
    window.original(key, &doc).await?;
    checks.original_intact = true;
    check(
        window.preview(&first).await? == first_text
            && window.preview(&last).await? == last_text,
        "history changed",
    )?;
    checks.no_new_requests = window.gateway.requests() == calls;
    println!(
        "live_diff {}",
        json!({"elapsed_ms":at.elapsed().as_millis(),"v1_reopened":true,"v2_reopened":true,"read_only":checks.no_new_requests})
    );
    Ok([first, last])
}

fn read_back(
    root: &Path,
    keys: &[String; 2],
    assets: [Value; 2],
    checks: &mut Proof,
) -> Check<()> {
    let [first, last] = assets;
    let view = Harness::read_snapshot(root, "local-workspace")
        .map_err(|_| "reopen history")?;
    let t = task(&view, &keys[0])?;
    check(
        t.revision == 2
            && t.received == 2
            && t.status == "done"
            && t.requests.last().is_some_and(|r| r.parent == keys[1]),
        "closed task",
    )?;
    let old = closed(root, &first)?;
    let new = closed(root, &last)?;
    checks.historical_bytes = true;
    checks.unchanged_fields = only_dinner(&old, &new);
    let target = Path::new(".scratch").join("qa").join(&keys[0]);
    std::fs::create_dir_all(target.parent().ok_or("scratch")?)
        .map_err(|_| "scratch")?;
    std::fs::create_dir(&target).map_err(|_| "artifact directory")?;
    std::fs::write(target.join("before.txt"), old).map_err(|_| "old")?;
    std::fs::write(target.join("after.txt"), new).map_err(|_| "new")?;
    check(checks.unchanged_fields, "review byte diff")
}
pub(in super::super) async fn revision() -> Check<()> {
    run("revision", BRIEF, CHANGE).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "Manual approved account and a paid inference window required"]
async fn live_independent_revision() -> Check<()> {
    run(
        "independent_revision",
        &format!("请创建一个独立任务。{BRIEF}"),
        CHANGE,
    )
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "Manual approved account and a paid inference window required"]
async fn live_explicit_revision() -> Check<()> {
    run(
        "explicit_revision",
        &format!("请创建一个独立任务。{BRIEF}"),
        "只改深圳攻略，第三天晚餐改吃盐田海鲜粥，其余安排不变。",
    )
    .await
}

async fn run(scenario: &str, brief: &str, change: &str) -> Check<()> {
    let window = Window::start(scenario, 42).await?;
    let root = window.workspace.clone();
    let keys = std::array::from_fn(|_| uuid::Uuid::now_v7().to_string());
    let mut checks = Proof::default();
    let result = revise(brief, change, &window, &keys, &mut checks).await;
    if result.is_err() {
        let _ = window
            .wait(400, |s| {
                s.messages
                    .iter()
                    .filter(|m| keys.contains(&m.id))
                    .all(|m| terminal(s, &m.id))
            })
            .await;
    }
    let usage = window.settle(&keys).await;
    drop(window);
    let result =
        result.and_then(|assets| read_back(&root, &keys, assets, &mut checks));
    let ok = result.is_ok() && checks.no_new_requests;
    println!(
        "live_scenario {}",
        json!({"scenario":scenario,"ok":ok,"checks":checks})
    );
    usage?;
    result?;
    check(ok, "incomplete comparison")
}
