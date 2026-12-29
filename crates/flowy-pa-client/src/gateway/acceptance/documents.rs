//! Exercise the same commands as the desktop, replacing only the file picker.
use super::*;
use flowy_pa_harness::Task;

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

fn terminal(view: &Snapshot, source: &str) -> bool {
    view.messages.iter().any(|m| {
        m.id == source && matches!(m.status.as_str(), "done" | "interrupted")
    }) && view.tasks.iter().filter(|t| t.source == source).all(|t| {
        !matches!(t.status.as_str(), "running" | "queued" | "pending_report")
    })
}

struct Material {
    id: String,
    note: &'static str,
    path: tempfile::TempPath,
}

impl Window {
    async fn upload(&self, note: &'static str) -> Check<Material> {
        let file = tempfile::Builder::new()
            .prefix("flowy-")
            .suffix(".txt")
            .tempfile()
            .map_err(|_| "fixture")?
            .into_temp_path();
        std::fs::write(&file, note).map_err(|_| "fixture")?;
        let path = file.to_path_buf();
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

pub(super) async fn attachment() -> Check<()> {
    let window = Window::start("attachment", 24).await?;
    let root = window.ipc.gate.store.root().to_path_buf();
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
