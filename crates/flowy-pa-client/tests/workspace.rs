#[path = "../src/fixture.rs"]
mod fixture;

use flowy_pa_harness::Harness;
use serde_json::json;

#[tokio::test]
async fn persisted_message_time_is_not_a_client_clock() {
    let root = tempfile::tempdir().unwrap();
    let (model, stream) = fixture::sample();
    let harness =
        Harness::open(root.path(), "local-workspace", model, stream).unwrap();
    let id = "00000000-0000-7000-8000-000000000001";
    harness.submit_once(id, "受控公开时间").unwrap();
    let message = &json!(harness.snapshot().unwrap())["messages"][0];
    assert_eq!(message["id"], id);
    println!(
        "time_facts={}",
        json!({"created_at": message["created_at"],"origin":message["origin"]})
    );
    let at = message["created_at"]
        .as_str()
        .expect("missing persisted timestamp");
    assert!(at.contains('T') && !at.starts_with("1970-"));
    assert_eq!(message["origin"], "user");
}

#[tokio::test]
async fn cold_reads_confirm_original_intent_and_file_without_starting_work() {
    use flowy_pa_harness::{Input, InputError, InputKind};
    let root = tempfile::tempdir().unwrap();
    let (model, stream) = fixture::sample();
    let owner = "local-workspace";
    let h = Harness::open(root.path(), owner, model, stream).unwrap();
    let key = uuid::Uuid::now_v7().to_string();
    let input = Input {
        input_id: key.clone(),
        task_id: None,
        kind: InputKind::Message,
        expected_revision: None,
        text: "SQLite".to_string(),
        upload_ids: vec![],
        wait_id: None,
    };
    h.input_submit(input.clone()).unwrap();
    let asset =
        tokio::time::timeout(std::time::Duration::from_secs(15), async {
            loop {
                let view = h.snapshot().unwrap();
                if let Some(a) = view.messages.iter().find(|m| {
                    m.reply_to.as_ref() == Some(&key) && !m.assets.is_empty()
                }) {
                    break a.assets[0].id.clone();
                }
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
    let active = h.snapshot().unwrap();
    for m in &active.messages {
        let ts = m.created_at.as_deref().expect("timestamp persisted");
        assert!(
            time::OffsetDateTime::parse(
                ts,
                &time::format_description::well_known::Rfc3339
            )
            .is_ok()
        );
    }
    assert!(
        active
            .messages
            .iter()
            .any(|m| m.origin == "main" && m.reply_to.as_ref() == Some(&key))
    );
    assert!(
        active
            .messages
            .iter()
            .any(|m| m.origin == "report" && !m.assets.is_empty())
    );
    let expected = h.read_document(&key, &asset).unwrap();
    let receipt = h.input_get(&key).unwrap();
    assert!(
        Harness::read_closed_document(root.path(), owner, &key, &asset)
            .is_err()
    );
    drop(h);
    let view = tokio::time::timeout(std::time::Duration::from_secs(3), async {
        loop {
            if let Ok(v) = Harness::read_snapshot(root.path(), owner) {
                break v;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    for previous in &active.messages {
        let original =
            view.messages.iter().find(|m| m.id == previous.id).unwrap();
        assert_eq!(original.created_at, previous.created_at);
        assert_eq!(original.origin, previous.origin);
    }
    assert_eq!(view.input_get(&key).unwrap(), receipt);
    assert_eq!(view.replay(&input).unwrap(), Some(receipt));
    let changed = Input {
        task_id: Some("changed-target".to_owned()),
        expected_revision: Some("99".to_owned()),
        ..input
    };
    assert_eq!(view.replay(&changed), Err(InputError::Conflict));
    let unknown = uuid::Uuid::now_v7().to_string();
    assert_eq!(view.input_get(&unknown).unwrap().intake, "unknown");
    assert_eq!(
        Harness::read_closed_document(root.path(), owner, &key, &asset)
            .unwrap(),
        expected
    );
    assert!(
        Harness::read_closed_document(root.path(), owner, &unknown, &asset)
            .is_err()
    );
    assert_eq!(
        json!(view),
        json!(Harness::read_snapshot(root.path(), owner).unwrap())
    );
}
