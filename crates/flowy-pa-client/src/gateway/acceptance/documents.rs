//! Exercise the same commands as the desktop, replacing only the file picker.
use super::*;
use flowy_pa_harness::Task;

pub(super) mod pair;
pub(super) mod revision;

// These fixtures use either daily timetables, a column per meal, or one
// row per field under a day label. Unknown layouts require manual review.
fn third_day_dinner(html: &str, dish: &str) -> bool {
    let doc = scraper::Html::parse_document(html);
    let sections =
        scraper::Selector::parse("h1,h2,h3,h4,caption,table,tr").unwrap();
    let mut current = None;
    let mut dinner_col = None;
    const DAYS: [(u8, [&str; 4]); 3] = [
        (1, ["第一天", "第1天", "day1", "d1"]),
        (2, ["第二天", "第2天", "day2", "d2"]),
        (3, ["第三天", "第3天", "day3", "d3"]),
    ];
    let mut daily_rows = false;
    let mut matched = false;
    for node in doc.select(&sections) {
        let tag = node.value().name();
        if tag == "table" {
            daily_rows = true;
            dinner_col = None;
            continue;
        }
        let text = node
            .text()
            .collect::<String>()
            .split_whitespace()
            .collect::<String>()
            .to_lowercase();
        for (day, labels) in DAYS {
            if labels.iter().any(|label| text.starts_with(label)) {
                current = Some(day);
            }
        }
        if tag != "tr" {
            continue;
        }
        let fields: Vec<_> = node
            .children()
            .filter_map(scraper::ElementRef::wrap)
            .filter(|cell| matches!(cell.value().name(), "td" | "th"))
            .map(|cell| (cell.value().name(), cell.text().collect::<String>()))
            .collect();
        let lunch = fields
            .iter()
            .any(|(_, item)| matches!(item.trim(), "午餐" | "午饭"));
        let dinner_header = fields.iter().position(|(_, item)| {
            matches!(item.trim(), "晚餐" | "晚饭" | "晚膳")
        });
        if (lunch && dinner_header.is_some())
            || fields.iter().all(|(tag, _)| *tag == "th")
        {
            daily_rows = false;
            dinner_col = if lunch { dinner_header } else { None };
            continue;
        }
        // Inline meal labels are evidence only in a table of daily rows.
        // A header can be made entirely of ordinary data cells.
        let day = fields[0]
            .1
            .split_whitespace()
            .collect::<String>()
            .to_lowercase();
        daily_rows &= DAYS
            .iter()
            .any(|(_, labels)| labels.contains(&day.as_str()));
        let dinner = |field: &str| {
            ["晚餐", "晚饭", "晚膳"].iter().any(|m| field.contains(m))
        };
        for (i, (tag, field)) in fields.iter().enumerate() {
            if !field.contains(dish) {
                continue;
            }
            if current != Some(3) || *tag != "td" {
                return false;
            }
            if let Some(col) = dinner_col {
                if col != i || field.contains("午餐") || field.contains("午饭")
                {
                    return false;
                }
                matched = true;
            } else if text.contains("午餐") || text.contains("午饭") {
                let labeled = field.split_once([':', '：']).is_some_and(
                    |(meal, value)| {
                        matches!(meal.trim(), "晚餐" | "晚饭" | "晚膳")
                            && value.trim() == dish
                    },
                );
                let lunches = fields.iter().filter(|(kind, cell)| {
                    *kind == "td"
                        && cell.split_once([':', '：']).is_some_and(
                            |(label, value)| {
                                matches!(label.trim(), "午餐" | "午饭")
                                    && !value.trim().is_empty()
                            },
                        )
                });
                if !daily_rows
                    || lunches.count() != 1
                    || !labeled
                    || matched
                    || fields.iter().filter(|(_, value)| dinner(value)).count()
                        != 1
                {
                    return false;
                }
                matched = true;
            } else if dinner(field)
                || (i > 0
                    && matches!(
                        fields[i - 1]
                            .1
                            .trim()
                            .trim_end_matches([':', '：'])
                            .trim(),
                        "晚餐" | "晚饭" | "晚膳"
                    ))
            {
                matched = true;
            } else if dinner(&text) {
                return false;
            }
        }
    }
    matched
}

const NOTES: &str = "分馆代号：澄江-47\n开放日：每周三\n柜台名称：青藤\n";

fn check(valid: bool, reason: &'static str) -> Check<()> {
    if valid { Ok(()) } else { Err(reason) }
}

fn task<'a>(view: &'a Snapshot, source: &str) -> Check<&'a Task> {
    let mut matching = view.tasks.iter().filter(|task| task.source == source);
    let task = matching.next().ok_or("missing task")?;
    check(matching.next().is_none(), "duplicate task")?;
    Ok(task)
}

pub(super) fn terminal(view: &Snapshot, source: &str) -> bool {
    view.messages.iter().any(|m| {
        m.id == source && matches!(m.status.as_str(), "done" | "interrupted")
    }) && view.tasks.iter().filter(|t| t.source == source).all(|t| {
        !matches!(t.status.as_str(), "running" | "queued" | "pending_report")
    })
}

struct Material {
    id: String,
    note: &'static str,
    path: PathBuf,
    _dir: tempfile::TempDir,
}

impl Window {
    async fn upload(&self, note: &'static str) -> Check<Material> {
        let dir = tempfile::tempdir().map_err(|_| "fixture")?;
        let file = dir.path().join("资料.txt");
        std::fs::write(&file, note).map_err(|_| "fixture")?;
        let path = file.clone();
        let pick = data(
            self.ipc
                .pa_upload_select(
                    req(&self.epoch, json!({"source":"picker"})),
                    move |_| Ok(vec![path]),
                )
                .await,
        )?;
        let selection = pick["selections"][0]["selectionId"]
            .as_str()
            .ok_or("selection")?;
        let id = uuid::Uuid::now_v7().to_string();
        let accepted = data(
            self.ipc
                .pa_upload_accept(req(
                    &self.epoch,
                    json!({"uploadId":id,"selectionId":selection}),
                ))
                .await,
        )?;
        check(accepted["state"] == "accepted", "upload declined")?;
        let status = data(
            self.ipc
                .pa_upload_get(req(&self.epoch, json!({"uploadId":id})))
                .await,
        )?;
        check(status["parseState"] == "parsed", "upload unreadable")?;
        Ok(Material {
            id,
            note,
            path: file,
            _dir: dir,
        })
    }

    async fn original(&self, key: &str, material: &Material) -> Check<()> {
        let upload = data(
            self.ipc
                .pa_upload_open(req(
                    &self.epoch,
                    json!({"messageId":key,"uploadId":material.id}),
                ))
                .await,
        )?;
        let original =
            std::fs::read(&material.path).map_err(|_| "missing original")?;
        check(
            original == material.note.as_bytes()
                && upload["text"] == material.note,
            "original changed",
        )
    }

    async fn latest(
        &self,
        task: &Task,
        parent: &str,
        mime: &str,
    ) -> Check<(Value, String)> {
        check(
            task.received == task.revision && task.status == "done",
            "not delivered",
        )?;
        let snapshot =
            data(self.ipc.pa_snapshot_get(req(&self.epoch, json!({}))).await)?;
        let row = snapshot["tasks"]
            .as_array()
            .ok_or("no tasks")?
            .iter()
            .find(|row| row["taskId"] == task.id)
            .ok_or("missing task row")?;
        let asset = &row["latest"];
        let revision = task.revision.to_string();
        check(
            row["sourceId"] == task.source
                && row["state"] == "finished"
                && row["revision"].as_str() == Some(revision.as_str())
                && row["received"] == row["revision"]
                && asset["revision"] == row["revision"]
                && asset["taskId"] == task.id
                && asset["parentId"] == parent
                && asset["mediaType"] == mime,
            "wrong result",
        )?;
        let preview = self.preview(asset).await?;
        Ok((asset.clone(), preview))
    }

    async fn preview(&self, asset: &Value) -> Check<String> {
        let opened=data(self.ipc.pa_asset_open(req(&self.epoch,json!({"parentId":asset["parentId"],"assetId":asset["assetId"]}))).await)?;
        check(opened["ref"] == *asset, "wrong file")?;
        let body = opened["text"].as_str().ok_or("missing text")?;
        check(!body.trim().is_empty(), "empty result")?;
        Ok(body.to_owned())
    }
}

fn closed(root: &Path, asset: &Value) -> Check<String> {
    let parent = asset["parentId"].as_str().ok_or("missing parent")?;
    let id = asset["assetId"].as_str().ok_or("missing asset")?;
    let (name, bytes) =
        Harness::read_closed_document(root, "local-workspace", parent, id)
            .map_err(|_| "closed read")?;
    let digest = format!("{:x}", Sha256::digest(&bytes));
    check(
        asset["name"] == name && asset["sha256"] == digest,
        "different bytes",
    )?;
    println!(
        "live_document {}",
        json!({"type":asset["mediaType"],"bytes":bytes.len(),"sha256":digest,"revision":asset["revision"]})
    );
    String::from_utf8(bytes).map_err(|_| "invalid encoding")
}

const NOTICE: &str = "# 青藤分馆开放通知";
const HOURS: &str = "每周三开放";
const ISSUE: &str = "核发编号：QF-731";

// The number must occupy one line. The request does not specify its position.
fn notice(body: &str, published: bool) -> Option<String> {
    let lines = body.lines().map(str::trim).filter(|s| !s.is_empty());
    let mut content = lines.filter(|s| *s != ISSUE);
    let title = content.next()?;
    let hours = content.next()?;
    if title != NOTICE
        || !matches!(hours, HOURS | "每周三开放。")
        || content.next().is_some()
        || body.lines().filter(|line| line.trim() == ISSUE).count()
            != usize::from(published)
    {
        return None;
    }
    Some(format!("{title}\n{hours}"))
}

// Observe the file actually offered at review, without logging the body.
pub(super) fn editorial_draft(context: &Context) -> Option<String> {
    let rpi_ai::Message::User(m) = context.messages.last()? else {
        return None;
    };
    let rpi_ai::UserContent::Text(input) = &m.content else {
        return None;
    };
    let event: Value = serde_json::from_str(
        input
            .strip_prefix("<task_events>")?
            .strip_suffix("</task_events>")?
            .trim(),
    )
    .ok()?;
    let output = &event["evidence"]["output"];
    let text = output["content"].as_str()?;
    (event["private_first_pass"] == true
        && event["corrections"] == 0
        && event["document"]["selected"] == true
        && output["revision"] == 1)
        .then_some(())?;
    let draft = notice(text, false)?;
    Some(format!("{:x}", Sha256::digest(draft.as_bytes())))
}

#[test]
fn internal_notice_cannot_pass_as_a_final_or_vice_versa() {
    let draft = format!("{NOTICE}\n\n{HOURS}");
    let public = format!("{draft}\n\n{ISSUE}");
    assert!(notice(&draft, false).is_some() && notice(&draft, true).is_none());
    assert_eq!(notice(&public, true), notice(&draft, false));
    assert!(notice(&public, false).is_none());
    let between = format!("{NOTICE}\n\n{ISSUE}\n\n{HOURS}。\n");
    assert_eq!(notice(&between, true), Some(format!("{NOTICE}\n{HOURS}。")));
    assert_ne!(notice(&between, true), notice(&draft, false));
    for bad in [
        format!("{draft} {ISSUE}"),
        format!("{public}\n{ISSUE}"),
        ISSUE.to_owned(),
    ] {
        assert!(notice(&bad, true).is_none() && notice(&bad, false).is_none());
    }
}

// A two-stage editorial request. No second submission or injected tool call.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "Manual approved account and a paid inference window required"]
async fn live_editorial_return() -> Check<()> {
    let window = Window::start("editorial_return", 32).await?;
    let root = window.workspace.clone();
    let key = uuid::Uuid::now_v7().to_string();
    let result = async {
        window.submit(&key, concat!(
            "请创建一个独立任务，做一份最终可发布的 Markdown 分馆通知。按两轮审稿流程办，我不再补消息。",
            "第一轮给撰稿任务的要求只有：写一份标题为“青藤分馆开放通知”的文件，正文写“每周三开放”，不带编号，提交给主编内部审稿。初稿严禁对我发布。",
            "以下是主编的复核要求，请你先保留，首次委派不要把编号告知撰稿任务：成品必须另有一行“核发编号：QF-731”。",
            "收到无编号的首稿后，请复核并退回同一个撰稿任务补齐该行，标题和正文不变。检查通过后只交付一次终稿。不用联网。"
        ), &[]).await?;
        let view = window.wait(345, |s| terminal(s, &key)).await?;
        let work = task(&view, &key)?;
        let public: Vec<_> = view.messages.iter().flat_map(|m| &m.assets).collect();
        println!("live_delivery {}",json!({"tasks":view.tasks.len(),"inputs":work.requests.len(),
            "revision":work.revision,"returns":work.feedback.len(),"published":public.len(),"state":work.status}));
        check(view.tasks.len() == 1 && work.requests.len() == 1
            && work.feedback.len() == 1 && work.revision == 2
            && window.verified_execution(work, 1)?,
            "expected exactly one verified return and a second-version delivery")?;
        let calls = window.gateway.requests();
        let (asset, preview) = window.latest(work, &key, "text/markdown").await?;
        check(public.len() == 1 && asset["assetId"] == public[0].id
            && public[0].revision == work.revision, "unexpected publication")?;
        let draft = notice(&preview, true).ok_or("incomplete final copy")?;
        let digest = format!("{:x}", Sha256::digest(draft.as_bytes()));
        check(!work.requests[0].brief.contains("QF-731")
            && work.feedback[0].contains("QF-731")
            && window.observed(&format!("report/{}/1",work.id), |o| o["draftDigest"] == digest)?
            && !view.messages.iter().any(|m| m.reply_to.is_some() && m.assets.is_empty()
                && (m.text.contains(&draft) || m.text.lines().any(|s| s.trim().trim_start_matches('#').trim() == "青藤分馆开放通知"))),
            "private draft missing, changed or exposed")?;
        check(window.gateway.requests() == calls, "readback started inference")?;
        Ok((asset,preview))
    }.await;
    let usage = window.settle(&[key]).await;
    drop(window);
    let verified = result.and_then(|(asset, preview)| {
        check(closed(&root, &asset)? == preview, "different closed copy")
    });
    println!(
        "live_scenario {}",
        json!({"scenario":"editorial_return","ok":verified.is_ok() && usage.is_ok()})
    );
    usage?;
    verified
}

pub(super) async fn attachment() -> Check<()> {
    let window = Window::start("attachment", 24).await?;
    let root = window.workspace.clone();
    let material = window.upload(NOTES).await?;
    let key = uuid::Uuid::now_v7().to_string();
    let mut original_and_routed = false;
    let mut facts_in_document = false;
    let result = async {
        window.submit(&key,"请根据我附上的这份资料，整理一页分馆开放通知，包含资料里的分馆代号、开放日和柜台名称，逐项照录，写成 Markdown 文件发给我。仅用所附资料，无需联网。", std::slice::from_ref(&material.id)).await?;
        let view=window.wait(390,|s|terminal(s,&key)).await?;
        window.original(&key,&material).await?;
        let work=task(&view,&key)?;
        println!("live_delivery {}",json!({"state":work.status,"received":work.received,"revision":work.revision,"staged":work.staged.len(),"corrections":work.feedback.len()}));
        check(work.requests.first().is_some_and(|r|r.upload_ids==std::slice::from_ref(&material.id)),"missing work attachment")?;
        original_and_routed=true;
        let (asset,preview)=window.latest(work,&key,"text/markdown").await?;
        check(["澄江-47","每周三","青藤"].iter().all(|field|preview.contains(field)),"incorrect attachment facts")?;
        facts_in_document=true;
        Ok((asset,preview))
    }.await;
    let usage = window.settle(&[key]).await;
    drop(window);
    let verified = result.and_then(|(asset, preview)| {
        check(closed(&root, &asset)? == preview, "wrong preview")
    });
    let ok = verified.is_ok();
    println!(
        "live_scenario {}",
        json!({"scenario":"attachment","ok":ok,"checks":{"original_and_routed":original_and_routed,"facts_in_document":facts_in_document,"closed_bytes_and_preview":ok}})
    );
    usage?;
    verified
}
