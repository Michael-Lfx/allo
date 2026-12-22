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
        drop(p.host);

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
        let path = AcceptanceQueue::path(&p.dir);
        let mut lines = String::new();
        for line in std::fs::read_to_string(&path).unwrap().lines() {
            let mut entry: serde_json::Value =
                serde_json::from_str(line).unwrap();
            if entry["id"].as_str() == row.receipt_id.as_deref() {
                if entry["event"] == "completed" {
                    break;
                }
                if entry.get("lease_until_ms").is_some() {
                    entry["lease_until_ms"] = 1.into();
                }
            }
            lines.push_str(&entry.to_string());
            lines.push('\n');
        }
        std::fs::write(path, lines).unwrap();
        assert!(row.outcome.is_none());
        db.execute_batch("DROP TRIGGER cut_settlement").unwrap();
        drop(db);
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
