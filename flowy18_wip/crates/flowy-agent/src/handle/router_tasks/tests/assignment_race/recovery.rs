use super::*;
use flowy_agent_core::{SessionIndex, SubmissionOutcome};
use flowy_agent_store::AssignmentOutcome;

#[test]
fn expired_assignment_reconciles_exact_disk_result_without_another_execution() {
    for (terminal, expected) in [
        (SubmissionOutcome::Completed, AssignmentOutcome::Verified),
        (SubmissionOutcome::Aborted, AssignmentOutcome::Cancelled),
        (
            SubmissionOutcome::Failed {
                message: "interrupted".into(),
            },
            AssignmentOutcome::Failed,
        ),
    ] {
        let mut p = Plan::new();
        p.dispatch().unwrap();
        let db = interrupt_settlement(&p);
        p.host.set_autonomous_drain(true);
        wait_until(
            TIMEOUT,
            || {
                p.receipt().completed_at_ms.is_some()
                    && !p.host.has_active_claim()
            },
            "fixture committed",
        );
        let row = p.read();
        let old_store = Arc::downgrade(&p.store());
        p.host.prepare_shutdown();
        drop(p.host);
        wait_until(
            Duration::from_secs(5),
            || old_store.upgrade().is_none(),
            "original runtime store closed",
        );

        // Reconstruct the crash boundary after Worker persistence but before
        // the Router answer, journal completion and SQL settlement.
        let mut index = SessionIndex::load(&p.dir).unwrap();
        for session in &mut index.sessions {
            if session.id == p.root {
                session.question_results.clear();
            } else if Some(&session.id) == row.work_id.as_ref() {
                session.submission_outcomes.insert(
                    row.submission_id.clone().unwrap(),
                    terminal.clone(),
                );
            }
        }
        index.save(&p.dir).unwrap();
        assert!(row.outcome.is_none());
        db.execute_batch("DROP TRIGGER cut_settlement").unwrap();
        drop(db);
        {
            let store = RuntimeStore::open_existing(
                p.dir.join("runtime.sqlite"),
                flowy_agent_store::BootId::generate(),
                flowy_agent_store::HostImmutableConfig::default(),
            )
            .unwrap()
            .unwrap();
            let rid = row.receipt_id.as_deref().unwrap();
            let before = store.receipt_snapshot(rid).unwrap().unwrap();
            let mut body: serde_json::Value =
                serde_json::from_str(&before.body).unwrap();
            body["receipt"]["completed_at_ms"] = serde_json::Value::Null;
            body["receipt"]["lease"] = serde_json::json!({
                "attempt_id": before.attempt_id.as_deref().unwrap(),
                "expires_at_ms": 1,
            });
            let mut after = before.clone();
            after.status = "claimed".into();
            after.lease_until_ms = Some(1);
            after.body = serde_json::to_string(&body).unwrap();
            store
                .apply_receipt_changes(&[
                    flowy_agent_store::sqlite_runtime::ReceiptChange {
                        before: Some(before.body),
                        after,
                    },
                ])
                .unwrap();
            drop(store);
            let conn = crate::handle::open_existing_test_runtime_db(&p.dir);
            conn.create_scalar_function(
                "flowy_store_writer_version",
                0,
                rusqlite::functions::FunctionFlags::SQLITE_UTF8
                    | rusqlite::functions::FunctionFlags::SQLITE_INNOCUOUS,
                |_| Ok(i64::from(flowy_agent_store::CURRENT_SCHEMA_VERSION)),
            )
            .unwrap();
            assert_eq!(
                conn.execute(
                    "UPDATE unified_intake
                     SET status='running', assigned_slot=0, lease_until_ms=1
                     WHERE receipt_id=?1 AND attempt_id=?2",
                    rusqlite::params![rid, row.attempt_id.as_deref().unwrap()],
                )
                .unwrap(),
                1
            );
        }
        let receipt = AcceptanceQueue::new(p.dir.to_path_buf())
            .get(row.receipt_id.as_ref().unwrap())
            .unwrap()
            .unwrap();
        assert_eq!(receipt.lease.unwrap().expires_at_ms, 1);
        p.host =
            AgentHandle::with_config(p.dir.to_path_buf(), p.server.config());
        wait_until(TIMEOUT, || p.read().outcome.is_some(), "recovered outcome");
        assert_eq!(p.read().outcome, Some(expected));
        assert_eq!(p.read().attempt_id, row.attempt_id);
        if expected == AssignmentOutcome::Verified {
            let engine = lock(&p.host.inner.engine).clone().unwrap();
            let router = engine.session(&p.root).unwrap();
            assert_eq!(
                router
                    .question_results
                    .iter()
                    .filter(|r| r.receipt_id == row.receipt_id)
                    .count(),
                1
            );
        }
        assert_eq!(posts(&p.server), 1);
    }
}
