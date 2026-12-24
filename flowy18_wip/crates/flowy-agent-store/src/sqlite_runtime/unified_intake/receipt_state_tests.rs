use std::path::PathBuf;

use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};

use super::{ReceiptChange, ReceiptSnapshot, RuntimeStore};
use crate::sqlite_runtime::{
    AssignmentDraft, AssignmentPhase, IntakeDraft, IntakeKind, IntakeStatus,
    RouterTaskDraft, RouterTaskScope, WorkQueueItem, WorkQueueStatus,
};
use crate::{
    BootId, ContentDigest, HostImmutableConfig, ReceiptId, SessionId,
    StoreError, TaskId,
};

struct TempStoreDir(PathBuf);

impl TempStoreDir {
    fn new(tag: &str) -> Self {
        Self(std::env::temp_dir().join(format!(
            "flowy-receipt-relocate-{tag}-{}",
            uuid::Uuid::now_v7().simple()
        )))
    }

    fn open(&self) -> RuntimeStore {
        RuntimeStore::open(
            self.0.join("runtime.sqlite"),
            BootId::generate(),
            HostImmutableConfig::default(),
        )
        .expect("open real sqlite runtime store")
    }
}

impl Drop for TempStoreDir {
    fn drop(&mut self) {
        let _ = flowy_core::fs::remove_dir_all(&self.0);
    }
}

fn read_intake_storage(
    store: &RuntimeStore,
    receipt_id: &str,
) -> Option<(String, String, i64)> {
    let conn = store.lock_conn().expect("lock sqlite connection");
    let row = conn
        .query_row(
            "SELECT u.payload_digest, p.body, p.payload_bytes
             FROM unified_intake u
             JOIN intake_payloads p ON p.receipt_id = u.receipt_id
             WHERE u.receipt_id = ?1",
            [receipt_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .expect("query intake storage");
    drop(conn);
    row
}

fn user_input_receipt_value(
    id: &str,
    workspace_root: &str,
    staged_root: &str,
) -> Value {
    json!({
        "id": id,
        "session_hint": "router-1",
        "text": "review report",
        "created_at_ms": 100,
        "taken_at_ms": null,
        "lease": null,
        "completed_at_ms": null,
        "available_at_ms": null,
        "attempts": 0,
        "dead": false,
        "cancelled": false,
        "draft_target": {
            "origin": { "kind": "project", "project_id": "proj-1" },
            "workspace": { "root": workspace_root },
            "role": "router"
        },
        "submission": {
            "text": "review report",
            "references": [
                {
                    "kind": "workspace_file",
                    "path": format!("{workspace_root}/report.md"),
                    "display_label": "report.md"
                }
            ],
            "attachments": [
                {
                    "path": format!("{staged_root}/shot.png"),
                    "mime": "image/png",
                    "display_name": "shot.png",
                    "byte_len": 4096,
                    "staged": true
                }
            ]
        }
    })
}

fn work_receipt_value(
    id: &str,
    assignment_id: Option<&str>,
    workspace_root: &str,
) -> Value {
    let mut receipt = json!({
        "id": id,
        "session_hint": "worker-1",
        "text": "run worker task",
        "created_at_ms": 100,
        "taken_at_ms": null,
        "lease": null,
        "completed_at_ms": null,
        "available_at_ms": null,
        "attempts": 0,
        "dead": false,
        "cancelled": false,
        "target_session_id": "worker-1",
        "strict_target": true,
        "router_session_id": "router-1",
        "expected_write_paths": [format!("{workspace_root}/out.xlsx")],
        "submission": {
            "text": "run worker task",
            "attachments": [
                {
                    "path": format!("{workspace_root}/input.csv"),
                    "mime": "text/csv",
                    "display_name": "input.csv",
                    "byte_len": 512,
                    "staged": false
                }
            ]
        }
    });
    if let Some(aid) = assignment_id {
        let obj = receipt.as_object_mut().expect("receipt object");
        obj.insert("assignment_id".to_owned(), json!(aid));
        obj.insert("dispatch_request_id".to_owned(), json!(aid));
        obj.insert("dispatch_identity".to_owned(), json!(format!("req:{aid}")));
    }
    receipt
}

fn wrap_stored_receipt(receipt: &Value, acknowledged: bool) -> String {
    json!({
        "receipt": receipt,
        "acknowledged": acknowledged
    })
    .to_string()
}

fn user_input_snapshot(
    id: &str,
    status: &str,
    attempt_id: Option<&str>,
    lease_until_ms: Option<i64>,
    body: String,
) -> ReceiptSnapshot {
    ReceiptSnapshot {
        id: id.to_owned(),
        assignment_id: None,
        root_session_id: Some("router-1".to_owned()),
        dispatch_identity: None,
        dispatch_request_id: None,
        work: false,
        status: status.to_owned(),
        attempt_id: attempt_id.map(str::to_owned),
        lease_until_ms,
        available_at_ms: 100,
        created_at_ms: 100,
        body,
    }
}

fn work_snapshot(
    id: &str,
    assignment_id: Option<&str>,
    status: &str,
    attempt_id: Option<&str>,
    lease_until_ms: Option<i64>,
    body: String,
) -> ReceiptSnapshot {
    ReceiptSnapshot {
        id: id.to_owned(),
        assignment_id: assignment_id.map(str::to_owned),
        root_session_id: Some("router-1".to_owned()),
        dispatch_identity: assignment_id.map(|aid| format!("req:{aid}")),
        dispatch_request_id: assignment_id.map(str::to_owned),
        work: true,
        status: status.to_owned(),
        attempt_id: attempt_id.map(str::to_owned),
        lease_until_ms,
        available_at_ms: 100,
        created_at_ms: 100,
        body,
    }
}

#[test]
fn relocate_receipt_bodies_updates_user_input_payload_preserving_original_state_and_digest_bytes()
 {
    let dir = TempStoreDir::new("user-input-diverged-state");
    let store = dir.open();
    let rid = "accepted-user-1";

    let initial_receipt =
        user_input_receipt_value(rid, "/old/ws", "/old/data/staged");
    let initial_body = wrap_stored_receipt(&initial_receipt, false);
    store
        .apply_receipt_changes(&[ReceiptChange {
            before: None,
            after: user_input_snapshot(
                rid,
                "queued",
                None,
                None,
                initial_body.clone(),
            ),
        }])
        .expect("insert initial user_input receipt");

    let mut claimed_receipt = initial_receipt;
    claimed_receipt["taken_at_ms"] = json!(150);
    claimed_receipt["attempts"] = json!(1);
    claimed_receipt["last_attempt_id"] = json!("att-1");
    claimed_receipt["target_session_id"] = json!("router-1");
    claimed_receipt["submission_id"] = json!("sub-1");
    claimed_receipt["lease"] =
        json!({ "attempt_id": "att-1", "expires_at_ms": 5000 });
    let claimed_body = wrap_stored_receipt(&claimed_receipt, false);
    store
        .apply_receipt_changes(&[ReceiptChange {
            before: Some(initial_body),
            after: user_input_snapshot(
                rid,
                "claimed",
                Some("att-1"),
                Some(5000),
                claimed_body.clone(),
            ),
        }])
        .expect("claim user_input receipt");

    let mut completed_receipt = claimed_receipt;
    completed_receipt["lease"] = Value::Null;
    completed_receipt["completed_at_ms"] = json!(250);
    let latest_before = wrap_stored_receipt(&completed_receipt, false);
    store
        .apply_receipt_changes(&[ReceiptChange {
            before: Some(claimed_body),
            after: user_input_snapshot(
                rid,
                "completed",
                Some("att-1"),
                None,
                latest_before.clone(),
            ),
        }])
        .expect("complete user_input receipt");

    let (digest_before, payload_before, bytes_before) =
        read_intake_storage(&store, rid).expect("intake row exists");
    let payload_before_json: Value =
        serde_json::from_str(&payload_before).expect("valid payload json");
    assert_eq!(payload_before_json["receipt"]["attempts"], 0);
    assert!(payload_before_json["receipt"]["completed_at_ms"].is_null());

    let new_ws = "/new/relocated/workspace-迁移目录";
    let new_staged = "/new/relocated/data/staged-目录";
    let mut relocated_latest =
        user_input_receipt_value(rid, new_ws, new_staged);
    relocated_latest["taken_at_ms"] = json!(150);
    relocated_latest["attempts"] = json!(1);
    relocated_latest["last_attempt_id"] = json!("att-1");
    relocated_latest["target_session_id"] = json!("router-1");
    relocated_latest["submission_id"] = json!("sub-1");
    relocated_latest["completed_at_ms"] = json!(250);
    let latest_after = wrap_stored_receipt(&relocated_latest, false);

    store
        .relocate_receipt_bodies(&[(
            rid.to_owned(),
            latest_before,
            latest_after.clone(),
        )])
        .expect("relocate user_input receipt and intake payload");

    let snapshot_after = store
        .receipt_snapshot(rid)
        .expect("read snapshot")
        .expect("snapshot exists");
    assert_eq!(snapshot_after.body, latest_after);

    let (digest_after, payload_after, bytes_after) =
        read_intake_storage(&store, rid).expect("intake row after relocate");
    let expected_digest =
        ContentDigest::from_bytes(payload_after.as_bytes()).to_hex();
    let expected_bytes =
        i64::try_from(payload_after.len()).expect("payload bytes fit i64");
    assert_eq!(digest_after, expected_digest);
    assert_eq!(bytes_after, expected_bytes);
    assert_ne!(digest_after, digest_before);
    assert_ne!(bytes_after, bytes_before);

    let intake_row = store
        .get_intake(&ReceiptId::new(rid).expect("receipt id"))
        .expect("get intake")
        .expect("intake record");
    assert_eq!(intake_row.payload_digest.to_hex(), expected_digest);
    assert_eq!(intake_row.status, IntakeStatus::Completed);

    let payload_after_json: Value =
        serde_json::from_str(&payload_after).expect("parse relocated payload");
    assert_eq!(payload_after_json["acknowledged"], json!(false));
    assert_eq!(payload_after_json["receipt"]["attempts"], 0);
    assert!(payload_after_json["receipt"]["taken_at_ms"].is_null());
    assert!(payload_after_json["receipt"]["lease"].is_null());
    assert!(payload_after_json["receipt"]["completed_at_ms"].is_null());
    assert!(
        payload_after_json["receipt"]
            .get("last_attempt_id")
            .is_none()
    );
    assert_eq!(
        payload_after_json["receipt"]["draft_target"]["workspace"]["root"],
        new_ws
    );
    assert_eq!(
        payload_after_json["receipt"]["submission"]["references"][0]["path"],
        format!("{new_ws}/report.md")
    );
    assert_eq!(
        payload_after_json["receipt"]["submission"]["attachments"][0]["path"],
        format!("{new_staged}/shot.png")
    );
}

#[test]
fn relocate_receipt_bodies_preserves_pathless_work_payload_and_syncs_receipt_work_payload()
 {
    let dir = TempStoreDir::new("work-payloads");
    let store = dir.open();
    let (lease, _) = store
        .acquire_execution_authority()
        .expect("acquire host execution authority");

    let pathless_id = "accepted-work-pathless";
    let pathless_before_receipt =
        work_receipt_value(pathless_id, None, "/old/work-a");
    let pathless_before_body =
        wrap_stored_receipt(&pathless_before_receipt, false);
    store
        .apply_receipt_changes(&[ReceiptChange {
            before: None,
            after: work_snapshot(
                pathless_id,
                None,
                "queued",
                None,
                None,
                pathless_before_body.clone(),
            ),
        }])
        .expect("insert pathless work snapshot");
    let pathless_payload = json!({
        "kind": "dispatch_work",
        "router_id": "router-1",
        "worker_id": "worker-1",
        "access_mode": "read_write"
    })
    .to_string();
    store
        .accept_intake(
            &lease,
            &IntakeDraft {
                receipt_id: ReceiptId::new(pathless_id).expect("receipt id"),
                kind: IntakeKind::Work,
                root_session_id: "router-1".to_owned(),
                scope_key: "scope-work".to_owned(),
                request_key: pathless_id.to_owned(),
                payload_body: pathless_payload.clone(),
                board_task_id: None,
                assignment_id: None,
                operation_key: None,
                goal_rev: 1,
                priority: 0,
                session_id: Some(SessionId::new("worker-1").expect("worker")),
                initial_status: IntakeStatus::Queued,
                available_at_ms: 100,
                now_ms: 100,
            },
        )
        .expect("accept pathless work intake");

    let receipt_work_id = "accepted-work-receipt";
    let work_initial_receipt =
        work_receipt_value(receipt_work_id, None, "/old/work-b");
    let work_initial_body = wrap_stored_receipt(&work_initial_receipt, false);
    store
        .apply_receipt_changes(&[ReceiptChange {
            before: None,
            after: work_snapshot(
                receipt_work_id,
                None,
                "queued",
                None,
                None,
                work_initial_body.clone(),
            ),
        }])
        .expect("insert receipt work snapshot");
    store
        .accept_intake(
            &lease,
            &IntakeDraft {
                receipt_id: ReceiptId::new(receipt_work_id)
                    .expect("receipt id"),
                kind: IntakeKind::Work,
                root_session_id: "router-1".to_owned(),
                scope_key: "scope-work".to_owned(),
                request_key: receipt_work_id.to_owned(),
                payload_body: work_initial_receipt.to_string(),
                board_task_id: None,
                assignment_id: None,
                operation_key: None,
                goal_rev: 1,
                priority: 0,
                session_id: Some(SessionId::new("worker-1").expect("worker")),
                initial_status: IntakeStatus::Queued,
                available_at_ms: 100,
                now_ms: 100,
            },
        )
        .expect("accept unwrapped AcceptedMessage work intake");

    let mut work_claimed_receipt = work_initial_receipt;
    work_claimed_receipt["attempts"] = json!(1);
    work_claimed_receipt["last_attempt_id"] = json!("att-work-1");
    work_claimed_receipt["lease"] =
        json!({ "attempt_id": "att-work-1", "expires_at_ms": 9000 });
    let work_before_body = wrap_stored_receipt(&work_claimed_receipt, false);
    store
        .apply_receipt_changes(&[ReceiptChange {
            before: Some(work_initial_body),
            after: work_snapshot(
                receipt_work_id,
                None,
                "claimed",
                Some("att-work-1"),
                Some(9000),
                work_before_body.clone(),
            ),
        }])
        .expect("advance work snapshot to claimed");

    let pathless_storage_before =
        read_intake_storage(&store, pathless_id).expect("pathless storage");
    let pathless_after_body = wrap_stored_receipt(
        &work_receipt_value(pathless_id, None, "/new/work-a"),
        false,
    );
    let mut work_after_receipt =
        work_receipt_value(receipt_work_id, None, "/new/relocated/work-b");
    work_after_receipt["attempts"] = json!(1);
    work_after_receipt["last_attempt_id"] = json!("att-work-1");
    work_after_receipt["lease"] =
        json!({ "attempt_id": "att-work-1", "expires_at_ms": 9000 });
    let work_after_body = wrap_stored_receipt(&work_after_receipt, false);

    store
        .relocate_receipt_bodies(&[
            (
                pathless_id.to_owned(),
                pathless_before_body,
                pathless_after_body.clone(),
            ),
            (
                receipt_work_id.to_owned(),
                work_before_body,
                work_after_body.clone(),
            ),
        ])
        .expect("relocate both work receipts");

    assert_eq!(
        store
            .receipt_snapshot(pathless_id)
            .expect("read pathless snapshot")
            .expect("pathless snapshot")
            .body,
        pathless_after_body
    );
    let pathless_storage_after = read_intake_storage(&store, pathless_id)
        .expect("pathless storage after");
    assert_eq!(pathless_storage_after, pathless_storage_before);
    assert_eq!(pathless_storage_after.1, pathless_payload);

    assert_eq!(
        store
            .receipt_snapshot(receipt_work_id)
            .expect("read work snapshot")
            .expect("work snapshot")
            .body,
        work_after_body
    );
    let (work_digest, work_payload, work_bytes) =
        read_intake_storage(&store, receipt_work_id).expect("work storage");
    assert_eq!(
        work_digest,
        ContentDigest::from_bytes(work_payload.as_bytes()).to_hex()
    );
    assert_eq!(
        work_bytes,
        i64::try_from(work_payload.len()).expect("work bytes fit i64")
    );
    let work_payload_json: Value =
        serde_json::from_str(&work_payload).expect("parse work payload");
    assert_eq!(work_payload_json["attempts"], 0);
    assert!(work_payload_json["lease"].is_null());
    assert_eq!(
        work_payload_json["expected_write_paths"],
        json!(["/new/relocated/work-b/out.xlsx"])
    );
    assert_eq!(
        work_payload_json["submission"]["attachments"][0]["path"],
        "/new/relocated/work-b/input.csv"
    );

    lease.mark_clean_exit(&store).expect("clean exit");
}

#[test]
fn relocate_receipt_bodies_rolls_back_entire_batch_on_digest_or_payload_conflict()
 {
    let dir = TempStoreDir::new("batch-rollback-conflict");
    let store = dir.open();

    let first_id = "accepted-batch-1";
    let second_id = "accepted-batch-2";
    let first_before = wrap_stored_receipt(
        &user_input_receipt_value(first_id, "/old/one", "/old/staged-1"),
        false,
    );
    let second_before = wrap_stored_receipt(
        &user_input_receipt_value(second_id, "/old/two", "/old/staged-2"),
        false,
    );
    store
        .apply_receipt_changes(&[
            ReceiptChange {
                before: None,
                after: user_input_snapshot(
                    first_id,
                    "queued",
                    None,
                    None,
                    first_before.clone(),
                ),
            },
            ReceiptChange {
                before: None,
                after: user_input_snapshot(
                    second_id,
                    "queued",
                    None,
                    None,
                    second_before.clone(),
                ),
            },
        ])
        .expect("seed batch receipts");

    let first_after = wrap_stored_receipt(
        &user_input_receipt_value(first_id, "/new/one", "/new/staged-1"),
        false,
    );
    let second_after = wrap_stored_receipt(
        &user_input_receipt_value(second_id, "/new/two", "/new/staged-2"),
        false,
    );
    let first_storage_before =
        read_intake_storage(&store, first_id).expect("first storage");

    // 1) Digest mismatch on the second item must roll back the first item too.
    let stale_digest = ContentDigest::from_bytes(b"corrupt-digest").to_hex();
    {
        let conn = store.lock_conn().expect("lock conn");
        conn.execute(
            "UPDATE unified_intake SET payload_digest = ?2 WHERE receipt_id = ?1",
            params![second_id, stale_digest],
        )
        .expect("corrupt second digest");
        drop(conn);
    }

    let digest_err = store
        .relocate_receipt_bodies(&[
            (
                first_id.to_owned(),
                first_before.clone(),
                first_after.clone(),
            ),
            (
                second_id.to_owned(),
                second_before.clone(),
                second_after.clone(),
            ),
        ])
        .expect_err("digest conflict must fail closed");
    assert!(matches!(digest_err, StoreError::RouterTaskConflict));
    assert_eq!(
        store
            .receipt_snapshot(first_id)
            .expect("read first snapshot")
            .expect("first snapshot")
            .body,
        first_before
    );
    assert_eq!(
        store
            .receipt_snapshot(second_id)
            .expect("read second snapshot")
            .expect("second snapshot")
            .body,
        second_before
    );
    assert_eq!(
        read_intake_storage(&store, first_id).expect("first storage intact"),
        first_storage_before
    );

    // 2) Valid digest with diverged/stripped relocatable field must also conflict
    //    and roll back the whole batch (never silently drop the conflict).
    let mut diverged_receipt =
        user_input_receipt_value(second_id, "/old/two", "/old/staged-2");
    diverged_receipt
        .as_object_mut()
        .expect("receipt object")
        .remove("submission");
    let diverged_payload = wrap_stored_receipt(&diverged_receipt, false);
    let diverged_digest =
        ContentDigest::from_bytes(diverged_payload.as_bytes()).to_hex();
    let diverged_bytes =
        i64::try_from(diverged_payload.len()).expect("bytes fit i64");
    {
        let conn = store.lock_conn().expect("lock conn");
        conn.execute(
            "UPDATE intake_payloads SET body = ?2, payload_bytes = ?3 WHERE receipt_id = ?1",
            params![second_id, diverged_payload, diverged_bytes],
        )
        .expect("update diverged payload");
        conn.execute(
            "UPDATE unified_intake SET payload_digest = ?2 WHERE receipt_id = ?1",
            params![second_id, diverged_digest],
        )
        .expect("align diverged digest");
        drop(conn);
    }

    let field_err = store
        .relocate_receipt_bodies(&[
            (first_id.to_owned(), first_before.clone(), first_after),
            (second_id.to_owned(), second_before.clone(), second_after),
        ])
        .expect_err("diverged relocatable field must fail closed");
    assert!(matches!(field_err, StoreError::RouterTaskConflict));
    assert_eq!(
        store
            .receipt_snapshot(first_id)
            .expect("read first snapshot after field conflict")
            .expect("first snapshot")
            .body,
        first_before
    );
    assert_eq!(
        store
            .receipt_snapshot(second_id)
            .expect("read second snapshot after field conflict")
            .expect("second snapshot")
            .body,
        second_before
    );
    assert_eq!(
        read_intake_storage(&store, first_id)
            .expect("first storage rolled back"),
        first_storage_before
    );
}

#[test]
fn relocate_receipt_bodies_allows_unbound_assignment_window_and_rejects_bound_missing_intake()
 {
    let dir = TempStoreDir::new("assignment-boundary");
    let store = dir.open();
    let scope = RouterTaskScope {
        root_session_id: "router-1".to_owned(),
        scope_key: "scope-assign".to_owned(),
    };
    let tasks = store
        .save_router_tasks(
            &scope,
            "sub-origin-1",
            None,
            &[
                RouterTaskDraft {
                    item_key: "step-reserved".to_owned(),
                    title: "Reserved task".to_owned(),
                    acceptance: "produce output".to_owned(),
                    depends_on: Vec::new(),
                },
                RouterTaskDraft {
                    item_key: "step-prepared".to_owned(),
                    title: "Prepared task".to_owned(),
                    acceptance: "never reserved".to_owned(),
                    depends_on: Vec::new(),
                },
            ],
        )
        .expect("save router tasks");

    let reserved_prepared = store
        .prepare_assignments(
            &scope,
            &tasks[0].task_id,
            tasks[0].goal_rev,
            &[AssignmentDraft {
                slot_key: "slot-1".to_owned(),
                required: true,
                operation_key: "op-reserved-1".to_owned(),
                grant_id: "sub-origin-1".to_owned(),
                origin_id: "sub-origin-1".to_owned(),
                fingerprint: ContentDigest::from_bytes(b"fp-reserved-1"),
            }],
        )
        .expect("prepare reserved assignment")
        .pop()
        .expect("assignment row");
    let reserved = store
        .reserve_assignment(&scope, &reserved_prepared, "worker-1", 1)
        .expect("reserve assignment");
    assert_eq!(reserved.phase, AssignmentPhase::Reserved);
    assert!(reserved.receipt_id.is_none());

    // Snapshot written before bind_assignment: no unified_intake row exists yet.
    let aid = reserved.assignment_id.as_str();
    let rid = "assignment-accepted-100";
    let before_receipt = work_receipt_value(rid, Some(aid), "/old/assign");
    let before_body = wrap_stored_receipt(&before_receipt, false);
    store
        .apply_receipt_changes(&[ReceiptChange {
            before: None,
            after: work_snapshot(
                rid,
                Some(aid),
                "queued",
                None,
                None,
                before_body.clone(),
            ),
        }])
        .expect("write unbound assignment snapshot");
    assert!(read_intake_storage(&store, rid).is_none());

    let relocated_receipt =
        work_receipt_value(rid, Some(aid), "/new/assign-unbound");
    let relocated_body = wrap_stored_receipt(&relocated_receipt, false);
    store
        .relocate_receipt_bodies(&[(
            rid.to_owned(),
            before_body,
            relocated_body.clone(),
        )])
        .expect(
            "unbound reserved assignment snapshot may relocate without intake",
        );
    assert_eq!(
        store
            .receipt_snapshot(rid)
            .expect("read unbound snapshot")
            .expect("snapshot exists")
            .body,
        relocated_body
    );
    assert!(read_intake_storage(&store, rid).is_none());

    // Binding after offline relocation succeeds and syncs intake on later moves.
    let bound = store
        .bind_assignment(
            &scope,
            &reserved,
            &WorkQueueItem {
                task_id: TaskId::new(rid).expect("task id"),
                session_id: SessionId::new("worker-1").expect("worker id"),
                task_scope_id: None,
                status: WorkQueueStatus::Queued,
                priority: 0,
                assigned_slot: None,
                payload_json: relocated_receipt.to_string(),
                created_at_ms: 100,
                updated_at_ms: 100,
            },
            None,
            "[]",
        )
        .expect("bind assignment after unbound relocation");
    assert_eq!(bound.phase, AssignmentPhase::Bound);
    assert_eq!(bound.receipt_id.as_deref(), Some(rid));

    let post_bind_receipt =
        work_receipt_value(rid, Some(aid), "/new/assign-bound-moved");
    let post_bind_body = wrap_stored_receipt(&post_bind_receipt, false);
    store
        .relocate_receipt_bodies(&[(
            rid.to_owned(),
            relocated_body,
            post_bind_body.clone(),
        )])
        .expect("relocate bound assignment with intake");
    let (bound_digest, bound_payload, bound_bytes) =
        read_intake_storage(&store, rid).expect("bound intake exists");
    assert_eq!(
        bound_digest,
        ContentDigest::from_bytes(bound_payload.as_bytes()).to_hex()
    );
    assert_eq!(
        bound_bytes,
        i64::try_from(bound_payload.len()).expect("bytes fit i64")
    );
    let bound_payload_json: Value =
        serde_json::from_str(&bound_payload).expect("parse bound payload");
    assert_eq!(
        bound_payload_json["expected_write_paths"],
        json!(["/new/assign-bound-moved/out.xlsx"])
    );

    // Once bound, missing intake is corruption and MUST fail closed.
    {
        let conn = store.lock_conn().expect("lock conn");
        conn.execute("DELETE FROM unified_intake WHERE receipt_id = ?1", [rid])
            .expect("remove bound intake row");
        drop(conn);
    }
    let after_corrupt_body = wrap_stored_receipt(
        &work_receipt_value(rid, Some(aid), "/new/assign-should-fail"),
        false,
    );
    let bound_missing_err = store
        .relocate_receipt_bodies(&[(
            rid.to_owned(),
            post_bind_body.clone(),
            after_corrupt_body,
        )])
        .expect_err("bound assignment missing intake must fail closed");
    assert!(matches!(bound_missing_err, StoreError::RouterTaskConflict));
    assert_eq!(
        store
            .receipt_snapshot(rid)
            .expect("read bound snapshot after error")
            .expect("snapshot")
            .body,
        post_bind_body
    );

    // A prepared (never-reserved) assignment lacking intake must also fail closed.
    let unreserved = store
        .prepare_assignments(
            &scope,
            &tasks[1].task_id,
            tasks[1].goal_rev,
            &[AssignmentDraft {
                slot_key: "slot-2".to_owned(),
                required: true,
                operation_key: "op-prepared-2".to_owned(),
                grant_id: "sub-origin-1".to_owned(),
                origin_id: "sub-origin-1".to_owned(),
                fingerprint: ContentDigest::from_bytes(b"fp-prepared-2"),
            }],
        )
        .expect("prepare unreserved assignment")
        .pop()
        .expect("prepared row");
    assert_eq!(unreserved.phase, AssignmentPhase::Prepared);
    let unreserved_rid = "assignment-accepted-200";
    let unreserved_aid = unreserved.assignment_id.as_str();
    let unreserved_before = wrap_stored_receipt(
        &work_receipt_value(
            unreserved_rid,
            Some(unreserved_aid),
            "/old/unreserved",
        ),
        false,
    );
    store
        .apply_receipt_changes(&[ReceiptChange {
            before: None,
            after: work_snapshot(
                unreserved_rid,
                Some(unreserved_aid),
                "queued",
                None,
                None,
                unreserved_before.clone(),
            ),
        }])
        .expect("insert snapshot for prepared assignment");
    let unreserved_after = wrap_stored_receipt(
        &work_receipt_value(
            unreserved_rid,
            Some(unreserved_aid),
            "/new/unreserved",
        ),
        false,
    );
    let prepared_err = store
        .relocate_receipt_bodies(&[(
            unreserved_rid.to_owned(),
            unreserved_before.clone(),
            unreserved_after,
        )])
        .expect_err("prepared assignment missing intake must fail closed");
    assert!(matches!(prepared_err, StoreError::RouterTaskConflict));
    assert_eq!(
        store
            .receipt_snapshot(unreserved_rid)
            .expect("read prepared snapshot after error")
            .expect("snapshot")
            .body,
        unreserved_before
    );
}

#[test]
fn prefiltered_receipt_snapshot_queries_match_full_scan_and_isolate_roots() {
    let dir = TempStoreDir::new("prefiltered-queries");
    let store = dir.open();
    let (lease, _) = store
        .acquire_execution_authority()
        .expect("acquire host execution authority");

    let mut changes = Vec::new();
    for i in 0..50 {
        let id = format!("noise-{i}");
        let body = wrap_stored_receipt(
            &json!({
                "id": id,
                "created_at_ms": 1,
                "text": "cancelled history noise",
                "cancelled": true
            }),
            false,
        );
        changes.push(ReceiptChange {
            before: None,
            after: ReceiptSnapshot {
                id,
                assignment_id: None,
                root_session_id: None,
                dispatch_identity: None,
                dispatch_request_id: None,
                work: false,
                status: "cancelled".to_owned(),
                attempt_id: None,
                lease_until_ms: None,
                available_at_ms: 1,
                created_at_ms: 1,
                body,
            },
        });
    }

    let r1_queued_body = wrap_stored_receipt(
        &work_receipt_value("r1-queued-work", None, "/ws"),
        false,
    );
    let mut r1_completed_val =
        work_receipt_value("r1-completed-work", None, "/ws");
    r1_completed_val["completed_at_ms"] = json!(200);
    let r1_completed_body = wrap_stored_receipt(&r1_completed_val, false);

    let mut r1_cancelled_val =
        work_receipt_value("r1-cancelled-work", None, "/ws");
    r1_cancelled_val["cancelled"] = json!(true);
    let r1_cancelled_body = wrap_stored_receipt(&r1_cancelled_val, false);

    let mut r1_retry_dead_val =
        work_receipt_value("r1-retry-dead", None, "/ws");
    r1_retry_dead_val["dead"] = json!(true);
    r1_retry_dead_val["cancelled"] = json!(true);
    let r1_retry_dead_body = wrap_stored_receipt(&r1_retry_dead_val, false);

    let r1_user_body = wrap_stored_receipt(
        &user_input_receipt_value("r1-user-queued", "/ws", "/staged"),
        false,
    );

    let mut r1_asgn_unack_val =
        work_receipt_value("r1-asgn-unack", Some("asgn-unack"), "/ws");
    r1_asgn_unack_val["completed_at_ms"] = json!(210);
    let r1_asgn_unack_body = wrap_stored_receipt(&r1_asgn_unack_val, false);

    let mut r1_asgn_ack_val =
        work_receipt_value("r1-asgn-ack", Some("asgn-ack"), "/ws");
    r1_asgn_ack_val["completed_at_ms"] = json!(220);
    let r1_asgn_ack_body = wrap_stored_receipt(&r1_asgn_ack_val, true);

    let mut r1_active_intake_val =
        work_receipt_value("r1-completed-active-intake", None, "/ws");
    r1_active_intake_val["completed_at_ms"] = json!(230);
    let r1_active_intake_body =
        wrap_stored_receipt(&r1_active_intake_val, false);

    let mut r2_completed_val =
        work_receipt_value("r2-completed-work", None, "/ws");
    r2_completed_val["router_session_id"] = json!("router-2");
    r2_completed_val["completed_at_ms"] = json!(240);
    let r2_completed_body = wrap_stored_receipt(&r2_completed_val, false);

    let mut r2_retry_dead_val =
        work_receipt_value("r2-retry-dead", None, "/ws");
    r2_retry_dead_val["router_session_id"] = json!("router-2");
    r2_retry_dead_val["dead"] = json!(true);
    r2_retry_dead_val["cancelled"] = json!(true);
    let r2_retry_dead_body = wrap_stored_receipt(&r2_retry_dead_val, false);

    let legacy_retry_dead_body = wrap_stored_receipt(
        &json!({
            "id": "legacy-retry-dead",
            "session_hint": "worker-legacy",
            "text": "legacy dead",
            "created_at_ms": 100,
            "strict_target": true,
            "dead": true,
            "cancelled": true
        }),
        false,
    );

    changes.extend([
        ReceiptChange {
            before: None,
            after: work_snapshot(
                "r1-queued-work",
                None,
                "queued",
                None,
                None,
                r1_queued_body,
            ),
        },
        ReceiptChange {
            before: None,
            after: work_snapshot(
                "r1-completed-work",
                None,
                "completed",
                None,
                None,
                r1_completed_body,
            ),
        },
        ReceiptChange {
            before: None,
            after: work_snapshot(
                "r1-cancelled-work",
                None,
                "cancelled",
                None,
                None,
                r1_cancelled_body,
            ),
        },
        ReceiptChange {
            before: None,
            after: work_snapshot(
                "r1-retry-dead",
                None,
                "cancelled",
                None,
                None,
                r1_retry_dead_body,
            ),
        },
        ReceiptChange {
            before: None,
            after: user_input_snapshot(
                "r1-user-queued",
                "queued",
                None,
                None,
                r1_user_body,
            ),
        },
        ReceiptChange {
            before: None,
            after: work_snapshot(
                "r1-asgn-unack",
                Some("asgn-unack"),
                "completed",
                None,
                None,
                r1_asgn_unack_body,
            ),
        },
        ReceiptChange {
            before: None,
            after: work_snapshot(
                "r1-asgn-ack",
                Some("asgn-ack"),
                "completed",
                None,
                None,
                r1_asgn_ack_body,
            ),
        },
        ReceiptChange {
            before: None,
            after: work_snapshot(
                "r1-completed-active-intake",
                None,
                "completed",
                None,
                None,
                r1_active_intake_body,
            ),
        },
        ReceiptChange {
            before: None,
            after: ReceiptSnapshot {
                id: "r2-completed-work".to_owned(),
                assignment_id: None,
                root_session_id: Some("router-2".to_owned()),
                dispatch_identity: None,
                dispatch_request_id: None,
                work: true,
                status: "completed".to_owned(),
                attempt_id: None,
                lease_until_ms: None,
                available_at_ms: 100,
                created_at_ms: 100,
                body: r2_completed_body,
            },
        },
        ReceiptChange {
            before: None,
            after: ReceiptSnapshot {
                id: "r2-retry-dead".to_owned(),
                assignment_id: None,
                root_session_id: Some("router-2".to_owned()),
                dispatch_identity: None,
                dispatch_request_id: None,
                work: true,
                status: "cancelled".to_owned(),
                attempt_id: None,
                lease_until_ms: None,
                available_at_ms: 100,
                created_at_ms: 100,
                body: r2_retry_dead_body,
            },
        },
        ReceiptChange {
            before: None,
            after: ReceiptSnapshot {
                id: "legacy-retry-dead".to_owned(),
                assignment_id: None,
                root_session_id: Some("worker-legacy".to_owned()),
                dispatch_identity: None,
                dispatch_request_id: None,
                work: false,
                status: "cancelled".to_owned(),
                attempt_id: None,
                lease_until_ms: None,
                available_at_ms: 100,
                created_at_ms: 100,
                body: legacy_retry_dead_body,
            },
        },
    ]);
    store
        .apply_receipt_changes(&changes)
        .expect("seed receipt snapshots");
    store
        .accept_intake(
            &lease,
            &IntakeDraft {
                receipt_id: ReceiptId::new("r1-completed-active-intake")
                    .expect("receipt id"),
                kind: IntakeKind::Work,
                root_session_id: "router-1".to_owned(),
                scope_key: "scope-work".to_owned(),
                request_key: "r1-completed-active-intake".to_owned(),
                payload_body: "{}".to_owned(),
                board_task_id: None,
                assignment_id: None,
                operation_key: None,
                goal_rev: 1,
                priority: 0,
                session_id: Some(SessionId::new("worker-1").expect("worker")),
                initial_status: IntakeStatus::Queued,
                available_at_ms: 100,
                now_ms: 100,
            },
        )
        .expect("accept non-terminal work intake");

    let ids = |rows: Vec<ReceiptSnapshot>| -> Vec<String> {
        rows.into_iter().map(|row| row.id).collect()
    };

    assert_eq!(
        ids(store
            .reconciliation_receipt_snapshots()
            .expect("reconciliation")),
        [
            "r1-queued-work",
            "r1-user-queued",
            "r1-asgn-unack",
            "r1-completed-active-intake",
        ]
    );
    assert_eq!(
        ids(store
            .non_cancelled_work_receipt_snapshots(Some("router-1"))
            .expect("router-1 non-cancelled work")),
        [
            "r1-queued-work",
            "r1-completed-work",
            "r1-asgn-unack",
            "r1-asgn-ack",
            "r1-completed-active-intake",
        ]
    );
    assert_eq!(
        ids(store
            .non_cancelled_work_receipt_snapshots(None)
            .expect("all non-cancelled work")),
        [
            "r1-queued-work",
            "r1-completed-work",
            "r1-asgn-unack",
            "r1-asgn-ack",
            "r1-completed-active-intake",
            "r2-completed-work",
        ]
    );
    assert_eq!(
        ids(store
            .receipt_snapshots_for_roots(
                &["router-1", "worker-legacy", "router-1"],
                &["r2-completed-work", "r1-completed-work"],
            )
            .expect("roots + explicit ids")),
        [
            "r1-queued-work",
            "r1-completed-work",
            "r1-cancelled-work",
            "r1-retry-dead",
            "r1-user-queued",
            "r1-asgn-unack",
            "r1-asgn-ack",
            "r1-completed-active-intake",
            "r2-completed-work",
            "legacy-retry-dead",
        ]
    );
    assert!(
        store
            .receipt_snapshots_for_roots(&[], &[])
            .expect("empty roots")
            .is_empty()
    );
    assert_eq!(
        ids(store
            .child_work_receipt_snapshots(
                &["router-1", "worker-legacy", "router-1"],
                &["r1-completed-work", "r1-queued-work"],
            )
            .expect("child work snapshots")),
        [
            "r1-queued-work",
            "r1-completed-work",
            "r1-retry-dead",
            "r1-user-queued",
            "legacy-retry-dead",
        ]
    );

    lease.mark_clean_exit(&store).expect("clean exit");
}

#[test]
fn shared_receipt_store_serializes_concurrent_open_and_last_handle_close() {
    let dir = TempStoreDir::new("shared-close-race");
    let rid = "accepted-shared-close-race-1";
    let seed_body = wrap_stored_receipt(
        &user_input_receipt_value(rid, "/ws/race", "/staged/race"),
        false,
    );
    {
        let store = RuntimeStore::shared_receipt_store(&dir.0, true)
            .expect("seed shared receipt store")
            .expect("store created");
        store
            .apply_receipt_changes(&[ReceiptChange {
                before: None,
                after: user_input_snapshot(
                    rid,
                    "queued",
                    None,
                    None,
                    seed_body.clone(),
                ),
            }])
            .expect("seed receipt snapshot");
    }

    let barrier = std::sync::Barrier::new(4);
    let root = &dir.0;
    let body = &seed_body;
    std::thread::scope(|scope| {
        scope.spawn(|| {
            for round in 0..40_i64 {
                barrier.wait();
                let store = RuntimeStore::shared_receipt_store(root, true)
                    .expect("writer open shared receipt store")
                    .expect("store available");
                let cur = store
                    .receipt_snapshot(rid)
                    .expect("writer read snapshot")
                    .expect("snapshot exists");
                let mut next = user_input_snapshot(
                    rid,
                    "queued",
                    None,
                    None,
                    body.clone(),
                );
                next.available_at_ms = 100 + round;
                store
                    .apply_receipt_changes(&[ReceiptChange {
                        before: Some(cur.body),
                        after: next,
                    }])
                    .expect("writer update snapshot");
                drop(store);
            }
        });
        for _ in 0..3 {
            scope.spawn(|| {
                for _ in 0..40 {
                    barrier.wait();
                    let store = RuntimeStore::shared_receipt_store(root, false)
                        .expect("reader open shared receipt store")
                        .expect("existing store available");
                    let snap = store
                        .receipt_snapshot(rid)
                        .expect("reader query snapshot")
                        .expect("snapshot exists");
                    assert_eq!(snap.id, rid);
                    drop(store);
                }
            });
        }
    });
}
