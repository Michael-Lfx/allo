#![cfg(test)]
use flowy_pa_harness::Harness;
use rpi_agent::stream_fn;
use rpi_ai::{Api, Model};
use std::path::Path;
use tokio::runtime::Builder;

fn open(root: &Path) -> Harness {
    let model =
        Model::new("local", "Local", Api::Other("local".into()), "local", "");
    Harness::open(
        root,
        "local-workspace",
        model,
        stream_fn(|_, _, _| panic!("no inference while reconciling")),
    )
    .unwrap()
}

#[test]
fn closed_inbox_cannot_negate_committed_intake() {
    let directory = tempfile::tempdir().unwrap();
    let key = uuid::Uuid::now_v7().to_string();
    let runtime = Builder::new_current_thread().build().unwrap();
    let first = runtime.block_on(async { open(directory.path()) });
    drop(runtime);
    let ack = first.submit_once(&key, "核对会议时间");
    assert_eq!(first.snapshot().unwrap().messages[0].status, "interrupted");
    drop(first);
    let runtime = Builder::new_current_thread().build().unwrap();
    let reopened = runtime.block_on(async { open(directory.path()) });
    let saved = reopened.snapshot().unwrap();
    assert_eq!(saved.messages.len(), 1);
    assert_eq!(saved.messages[0].id, key);
    assert_eq!(saved.messages[0].status, "interrupted");
    assert!(saved.tasks.is_empty());
    assert_eq!(ack, Ok(key));
}

#[tokio::test]
async fn history_read_does_not_run_recovery() {
    let dir = tempfile::tempdir().unwrap();
    let first = open(dir.path());
    let id = first.submit("先记录，未开始").unwrap();
    drop(first);
    let snapshot =
        Harness::read_snapshot(dir.path(), "local-workspace").unwrap();
    assert_eq!(snapshot.messages[0].id, id);
    assert_eq!(snapshot.messages[0].status, "queued");
    let owner = open(dir.path());
    assert_eq!(owner.snapshot().unwrap().messages[0].status, "interrupted");
    assert!(Harness::read_snapshot(dir.path(), "local-workspace").is_err());
}

#[test]
fn reading_a_new_workspace_does_not_create_it() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("empty");
    let snapshot = Harness::read_snapshot(&root, "local-workspace").unwrap();
    assert!(snapshot.tasks.is_empty() && snapshot.messages.is_empty());
    assert!(!flowy_platform::fs::exists(&root).unwrap());
}

#[tokio::test]
async fn complete_original_text_is_part_of_the_intent() {
    let dir = tempfile::tempdir().unwrap();
    let h = open(dir.path());
    let key = uuid::Uuid::now_v7().to_string();
    let original = "整理记录\0附上日期";
    h.submit_once(&key, original).unwrap();
    assert!(h.submit_once(&key, "整理记录").is_err());
    assert_eq!(h.submit_once(&key, original), Ok(key));
    let saved = h.snapshot().unwrap();
    assert_eq!(saved.messages.len(), 1);
    assert_eq!(saved.messages[0].text, original);
}

#[tokio::test]
async fn original_intent_wins_before_revalidating_new_target() {
    use flowy_pa_harness::{Input, InputError};
    use serde_json::json;
    let root = tempfile::tempdir().unwrap();
    let key = uuid::Uuid::now_v7().to_string();
    let body = json!({"inputId":key, "taskId":null, "expectedRevision":null,
        "kind":"message","text":"请查记录","uploadIds":[],"waitId":null});
    let input: Input = serde_json::from_value(body.clone()).unwrap();
    let h = open(root.path());
    assert_eq!(h.input_get(&key).unwrap().intake, "unknown");
    let ack = h.input_submit(input.clone()).unwrap();
    assert_eq!(ack.intake, "accepted");
    assert_eq!(ack.disposition, Some("queued"));
    drop(h);
    let h = open(root.path());
    let receipt = h.input_get(&key).unwrap();
    let saved = h.snapshot().unwrap();
    let originals = saved
        .messages
        .iter()
        .filter(|m| m.id == key && m.reply_to.is_none())
        .count();
    println!(
        "intake-observed {}",
        json!({"reopened":receipt.intake, "originals":originals})
    );
    assert_eq!(receipt.intake, "accepted");
    assert_eq!(receipt.disposition, None);
    assert_eq!(receipt.message_id.as_ref(), Some(&key));
    assert_eq!(originals, 1);
    assert_eq!(h.input_submit(input).unwrap(), receipt);
    for (field, change) in [
        ("text", json!("不同要求")),
        ("taskId", json!("another-task")),
        ("expectedRevision", json!("2")),
        ("kind", json!("stop")),
        ("uploadIds", json!([uuid::Uuid::now_v7().to_string()])),
        ("waitId", json!("question")),
    ] {
        let mut changed = body.clone();
        changed[field] = change;
        assert_eq!(
            h.input_submit(serde_json::from_value(changed).unwrap()),
            Err(InputError::Conflict),
            "{field}"
        );
    }
    assert_eq!(h.snapshot().unwrap().messages.len(), 1);
    let next = h.submit("请查记录").unwrap();
    assert_ne!(next, key);
    assert_eq!(h.snapshot().unwrap().messages.len(), 2);
}

#[tokio::test]
async fn adding_an_attachment_cannot_reuse_a_plain_commission() {
    use flowy_pa_harness::{Input, InputError};
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let h = open(dir.path());
    let key = h.submit("请整理材料").unwrap();
    let changed: Input = serde_json::from_value(json!({
        "inputId":key, "taskId":null, "expectedRevision":null,
        "kind":"message", "text":"请整理材料",
        "uploadIds":[uuid::Uuid::now_v7().to_string()], "waitId":null
    }))
    .unwrap();
    assert_eq!(h.input_submit(changed), Err(InputError::Conflict));
    assert_eq!(h.snapshot().unwrap().messages.len(), 1);
}

#[test]
fn submitting_requires_explicit_nullable_fields_and_known_controls() {
    use flowy_pa_harness::Input;
    use serde_json::json;
    let body = json!({"inputId":uuid::Uuid::now_v7().to_string(),
        "taskId":null,"expectedRevision":null, "kind":"message",
        "text":"请整理材料","uploadIds":[],"waitId":null});
    assert!(serde_json::from_value::<Input>(body.clone()).is_ok());
    for field in ["taskId", "expectedRevision", "waitId"] {
        let mut partial = body.clone();
        partial.as_object_mut().unwrap().remove(field);
        assert!(serde_json::from_value::<Input>(partial).is_err());
    }
    for (field, value) in [
        ("kind", json!("unknown")),
        ("force", json!(true)),
        ("expectedRevision", json!(2)),
    ] {
        let mut other = body.clone();
        other[field] = value;
        assert!(serde_json::from_value::<Input>(other).is_err());
    }
}

#[tokio::test]
async fn accepted_materials_preserve_order_and_digest_across_reopen() {
    use flowy_pa_harness::{Input, InputError, UploadBinding};
    use serde_json::json;
    use sha2::{Digest, Sha256};
    let root = tempfile::tempdir().unwrap();
    let key = uuid::Uuid::now_v7().to_string();
    let mut bindings = ["星岚读书会", "青禾研讨会"].map(|text| UploadBinding {
        upload_id: uuid::Uuid::now_v7().to_string(),
        name: "通知.md".into(),
        text: text.into(),
        sha256: format!("{:x}", Sha256::digest(text)),
    });
    let input: Input = serde_json::from_value(json!({
        "inputId":key, "taskId":null, "expectedRevision":null, "kind":"message",
        "text":"", "uploadIds":[bindings[0].upload_id,bindings[1].upload_id], "waitId":null
    })).unwrap();
    let h = open(root.path());
    assert!(h.input_submit(input.clone()).is_err());
    assert_eq!(h.input_get(&key).unwrap().intake, "unknown");
    assert_eq!(
        h.input_submit_with_uploads(input.clone(), &bindings)
            .unwrap()
            .intake,
        "accepted"
    );
    drop(h);
    let h = open(root.path());
    let saved = h.snapshot().unwrap();
    assert_eq!(saved.messages[0].upload_ids, input.upload_ids);
    assert_eq!(saved.messages[0].upload_sha256[0], bindings[0].sha256);
    assert!(!json!(&saved).to_string().contains(&bindings[0].text));
    let original = h.input_get(&key).unwrap();
    assert_eq!(h.input_submit(input.clone()).unwrap(), original);
    let mut other = input.clone();
    other.upload_ids.reverse();
    assert_eq!(h.input_submit(other), Err(InputError::Conflict));
    let mut rebound = input.clone();
    rebound.input_id = uuid::Uuid::now_v7().to_string();
    assert_eq!(
        h.input_submit_with_uploads(rebound, &bindings),
        Err(InputError::InvalidInput)
    );
    bindings[0].sha256 = bindings[1].sha256.clone();
    assert_eq!(
        h.input_submit_with_uploads(input, &bindings),
        Err(InputError::Conflict)
    );
    assert_eq!(h.snapshot().unwrap().messages.len(), 1);
}
