use flowy_core::fs;
use std::io;
use std::path::PathBuf;

use super::{
    AcceptanceQueue, AcceptedMessage, DispatchOrigin, PromptSubmission,
    ReceiptChange, WorkDependencySpec,
};

struct Database(PathBuf);

impl Database {
    fn new() -> Self {
        Self(
            std::env::temp_dir()
                .join(format!("flowy-assignment-{}", uuid::Uuid::now_v7())),
        )
    }

    fn reopen(&self) -> AcceptanceQueue {
        AcceptanceQueue::new(self.0.clone())
    }
}

impl Drop for Database {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).expect("cleanup");
    }
}

fn origin() -> DispatchOrigin {
    DispatchOrigin {
        router_session_id: Some("router-a".to_owned()),
        origin_message_id: Some("question-1".to_owned()),
        dispatch_identity: Some("req:price-check".to_owned()),
        dispatch_fingerprint: Some("quote-v1".to_owned()),
        expected_task_version: Some(1),
        ..DispatchOrigin::default()
    }
}

fn prompt() -> PromptSubmission {
    PromptSubmission {
        text: "check the quote".to_owned(),
        ..PromptSubmission::default()
    }
}

fn accept(queue: &AcceptanceQueue, at: u64) -> AcceptedMessage {
    queue
        .accept_assignment("price-check", "worker-1", prompt(), origin(), at)
        .expect("accept assignment")
}

#[test]
fn assignment_completion_survives_eviction_until_host_acknowledges() {
    let root = Database::new();
    let queue = root.reopen();
    let r = accept(&queue, 100);
    assert!(!queue.acknowledge_assignment(&r).unwrap());
    queue
        .take_assignment("price-check", &r.id, "a1", 101, 40)
        .unwrap()
        .unwrap();
    assert!(queue.bind(&r.id, "a1", "worker-1", "s1", 102).unwrap());
    assert!(queue.complete(&r.id, "a1", 103).unwrap());
    let completed = queue.find_assignment("price-check").unwrap().unwrap();
    let mut stale = completed.clone();
    stale.last_attempt_id = Some("other".into());
    assert!(!queue.acknowledge_assignment(&stale).unwrap());

    // Crash before the host transaction commits, then unrelated traffic.
    let connection = queue.store(true).unwrap().unwrap();
    for at in 200..401 {
        let ordinary = queue.accept(None, "background", at).unwrap();
        assert!(queue.cancel(&ordinary.id, at).unwrap());
    }

    drop(connection);
    let reopened = root.reopen();
    assert_eq!(reopened.all().unwrap().len(), 202);
    assert_eq!(
        reopened.find_assignment("price-check").unwrap().as_ref(),
        Some(&completed)
    );
    assert!(reopened.acknowledge_assignment(&completed).unwrap());
    assert!(
        root.reopen()
            .find_assignment("price-check")
            .unwrap()
            .unwrap()
            .assignment_acknowledged
    );
    assert_eq!(root.reopen().all().unwrap().len(), 202);
}

#[test]
fn assignment_cancellation_acknowledgement_is_durable_and_idempotent() {
    let root = Database::new();
    let queue = root.reopen();
    let r = accept(&queue, 100);
    queue
        .take_assignment("price-check", &r.id, "a1", 101, 40)
        .unwrap()
        .unwrap();
    assert!(queue.renew_lease(&r.id, "a1", 102, 100).unwrap());
    assert!(queue.cancel(&r.id, 103).unwrap());
    let cancelled = queue.find_assignment("price-check").unwrap().unwrap();
    assert!(!cancelled.assignment_acknowledged);
    assert!(queue.acknowledge_assignment(&cancelled).unwrap());

    let reopened = root.reopen();
    let replayed = reopened.find_assignment("price-check").unwrap().unwrap();
    assert!(replayed.assignment_acknowledged && replayed.cancelled);
    let before = root.reopen().all().unwrap();
    assert!(reopened.acknowledge_assignment(&cancelled).unwrap());
    assert_eq!(root.reopen().all().unwrap(), before);
}

#[test]
fn repeated_assignment_acceptance_has_one_durable_receipt() {
    let root = Database::new();
    let first = accept(&root.reopen(), 100);
    let replayed = accept(&root.reopen(), 101);
    let receipts = root.reopen().all().expect("reopen");

    assert_eq!(receipts.len(), 1, "duplicate acceptance in the database");
    assert_eq!(replayed.id, first.id);
    assert_eq!(replayed.dispatch_request_id.as_deref(), Some("price-check"));
    assert_eq!(receipts, vec![first]);
}

#[test]
fn concurrent_assignment_reservations_share_one_snapshot() {
    let root = Database::new();
    let queue = root.reopen();
    let barrier = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        let submit = || {
            barrier.wait();
            accept(&queue, 100)
        };
        let other = scope.spawn(submit);
        assert_eq!(submit(), other.join().expect("accepting thread"));
    });
    assert_eq!(root.reopen().all().unwrap().len(), 1);
}

#[test]
fn changed_assignment_never_reuses_or_adds_a_receipt() {
    let root = Database::new();
    let queue = root.reopen();
    let first = accept(&queue, 100);
    let before = root.reopen().all().unwrap();
    for changed in [
        DispatchOrigin {
            router_session_id: Some("router-b".into()),
            ..origin()
        },
        DispatchOrigin {
            origin_message_id: Some("question-2".into()),
            ..origin()
        },
        DispatchOrigin {
            dispatch_fingerprint: Some("quote-v2".into()),
            ..origin()
        },
        DispatchOrigin {
            expected_task_version: Some(2),
            ..origin()
        },
        DispatchOrigin {
            expected_write_paths: vec!["new.csv".into()],
            ..origin()
        },
        DispatchOrigin {
            dependency: Some(WorkDependencySpec {
                depends_on_work_id: "w2".into(),
                ..WorkDependencySpec::default()
            }),
            ..origin()
        },
    ] {
        let error = queue
            .accept_assignment(
                "price-check",
                "worker-1",
                prompt(),
                changed,
                101,
            )
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
    }
    let changed = PromptSubmission {
        text: "start delivery".to_owned(),
        ..prompt()
    };
    let attachment = PromptSubmission {
        attachments: vec![crate::AttachmentReference {
            path: PathBuf::from("other.csv"),
            mime: "text/csv".into(),
            display_name: "other.csv".into(),
            byte_len: 100,
            staged: false,
        }],
        ..prompt()
    };
    for (worker, submission) in [
        ("worker-2", prompt()),
        ("worker-1", changed),
        ("worker-1", attachment),
    ] {
        assert!(
            queue
                .accept_assignment(
                    "price-check",
                    worker,
                    submission,
                    origin(),
                    101
                )
                .is_err()
        );
    }
    assert!(
        queue
            .accept_assignment("other", "worker-1", prompt(), origin(), 101)
            .is_err()
    );
    assert!(
        queue
            .accept_assignment("", "worker-1", prompt(), origin(), 101)
            .is_err()
    );
    assert!(
        queue
            .accept_assignment(
                "other",
                "worker-1",
                prompt(),
                DispatchOrigin::default(),
                101
            )
            .is_err()
    );
    assert_eq!(root.reopen().all().unwrap(), before);
    assert_eq!(
        root.reopen().find_assignment("price-check").unwrap(),
        Some(first)
    );
}

#[test]
fn assignment_discriminant_and_receipt_survive_reopen_without_legacy_claim() {
    // The old internally tagged enum accepts unknown payload fields, so an
    // extra field on 'accepted' alone would still pass this reader.
    #[derive(serde::Deserialize)]
    #[serde(tag = "event", rename_all = "snake_case")]
    enum LegacyAcceptance {
        Accepted,
    }
    let root = Database::new();
    let queue = root.reopen();
    let r = accept(&queue, 100);
    for at in 101..103 {
        let ordinary = queue
            .accept_strict_with_origin(
                "worker-1",
                "check the quote",
                None,
                origin(),
                at,
            )
            .unwrap();
        assert!(!ordinary.is_assignment());
        assert!(
            queue
                .take(&ordinary.id, "plain", 104, 40)
                .unwrap()
                .is_some()
        );
        assert!(queue.give_up(&ordinary.id, "plain", 105).unwrap());
        assert!(queue.retry_dead(&ordinary.id, 106).unwrap().is_some());
    }
    assert!(queue.take(&r.id, "ordinary", 101, 40).unwrap().is_none());
    assert!(
        queue
            .take_assignment("other", &r.id, "x", 101, 40)
            .unwrap()
            .is_none()
    );
    assert!(
        queue
            .take_assignment("price-check", "other", "x", 101, 40)
            .unwrap()
            .is_none()
    );
    let take = queue
        .take_assignment("price-check", &r.id, "a1", 101, 40)
        .unwrap()
        .unwrap();
    assert_eq!(take.assignment_id.as_deref(), Some("price-check"));
    assert!(!queue.bind(&r.id, "a1", "worker-2", "s1", 102).unwrap());
    assert!(queue.bind(&r.id, "a1", "worker-1", "s1", 102).unwrap());
    assert!(!queue.bind(&r.id, "a1", "worker-1", "s2", 103).unwrap());
    assert!(queue.renew_lease(&r.id, "a1", 104, 100).unwrap());
    let current = queue.find_assignment("price-check").unwrap().unwrap();

    assert_eq!(
        root.reopen().find_assignment("price-check").unwrap(),
        Some(current)
    );
    let text = queue.get(&r.id).unwrap().unwrap().body().unwrap();
    assert!(serde_json::from_str::<LegacyAcceptance>(&text).is_err());
    let stored: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(stored["receipt"]["assignment_id"], "price-check");
    assert_eq!(
        queue
            .all()
            .unwrap()
            .iter()
            .filter(|r| !r.is_assignment())
            .count(),
        4
    );

    assert!(queue.give_up(&r.id, "a1", 105).unwrap());
    assert!(queue.retry_dead(&r.id, 106).unwrap().is_none());
    assert!(accept(&root.reopen(), 107).dead);
}

#[test]
fn assignment_preflight_release_does_not_exhaust_attempts_or_reuse_submission()
{
    let root = Database::new();
    let queue = root.reopen();
    let r = accept(&queue, 100);
    let take = |attempt: &str, at| {
        queue
            .take_assignment("price-check", &r.id, attempt, at, 40)
            .unwrap()
            .unwrap()
    };
    for at in 101..106 {
        let id = format!("passive-{at}");
        assert_eq!(take(&id, at).attempts, 1);
        if at % 2 == 0 {
            assert!(queue.bind(&r.id, &id, "worker-1", "unused", at).unwrap());
        }
        assert!(queue.release_unstarted_assignment(&r.id, &id, at).unwrap());
    }
    assert_eq!(
        root.reopen()
            .find_assignment("price-check")
            .unwrap()
            .unwrap(),
        r
    );
    assert_eq!(take("a1", 110).attempts, 1);
    assert!(queue.bind(&r.id, "a1", "worker-1", "s1", 111).unwrap());
    assert!(queue.release(&r.id, "a1", 112, 1).unwrap());
    let next = take("a2", 114);
    assert_eq!(next.attempts, 2);
    assert!(next.submission_id.is_none());
    assert!(!queue.complete(&r.id, "a1", 115).unwrap());
    assert!(
        !queue
            .release_unstarted_assignment(&r.id, "a1", 115)
            .unwrap()
    );
    assert_eq!(
        queue
            .release_uncommitted_leases_except(
                116,
                &std::collections::BTreeSet::new()
            )
            .unwrap(),
        Vec::<String>::new()
    );

    assert_eq!(
        root.reopen().find_assignment("price-check").unwrap(),
        Some(next)
    );
    assert!(queue.bind(&r.id, "a2", "worker-1", "s2", 117).unwrap());
    assert!(queue.complete(&r.id, "a2", 118).unwrap());
    let final_receipt = accept(&root.reopen(), 119);
    assert_eq!(final_receipt.submission_id.as_deref(), Some("s2"));
    assert_eq!(final_receipt.completed_at_ms, Some(118));
}

#[test]
fn assignment_read_errors_duplicates_and_identity_loss_never_authorize_append()
{
    let root = Database::new();
    let queue = root.reopen();
    assert!(queue.find_assignment("price-check").is_err());
    let receipt = accept(&queue, 100);
    assert!(queue.find_assignment("unknown").unwrap().is_none());
    let mut other = receipt.clone();
    other.id = "assignment-accepted-duplicate".into();
    assert!(queue.save(None, &other).is_err());
    assert!(queue.save(None, &receipt).is_err());
    assert_eq!(queue.all().unwrap(), vec![receipt.clone()]);
    let mut damaged = receipt.snapshot().unwrap();
    let mut value: serde_json::Value =
        serde_json::from_str(&damaged.body).unwrap();
    value["receipt"]["assignment_id"] = serde_json::Value::Null;
    let before = damaged.body.clone();
    damaged.body = value.to_string();
    queue
        .commit(&[ReceiptChange {
            before: Some(before),
            after: damaged,
        }])
        .unwrap();
    assert!(queue.find_assignment("price-check").is_err());
    assert!(
        queue
            .take_assignment("price-check", &receipt.id, "a", 101, 50)
            .is_err()
    );
    assert!(
        queue
            .accept_assignment(
                "price-check",
                "worker-1",
                prompt(),
                origin(),
                101
            )
            .is_err()
    );
    assert!(queue.take(&receipt.id, "ordinary", 101, 40).is_err());
    assert!(queue.pending_at(101).is_err());
}

#[test]
fn assignment_cannot_resume_while_the_last_write_is_unknown() {
    use crate::retry_policy::{EffectOutcome, PendingExternalEffect};

    let root = Database::new();
    let queue = root.reopen();
    let r = accept(&queue, 100);
    let claim = |attempt: &str, at| {
        queue
            .take_assignment("price-check", &r.id, attempt, at, 50)
            .unwrap()
    };
    assert!(claim("a1", 101).is_some());
    assert!(queue.bind(&r.id, "a1", "worker-1", "s1", 102).unwrap());
    let effect = PendingExternalEffect {
        attempt_id: "a1".into(),
        call_id: "edit".into(),
        tool_name: "edit_file".into(),
        target_summary: String::new(),
        args_hash: String::new(),
        isolated_staging: false,
        outcome: EffectOutcome::Unknown,
    };
    assert!(
        queue
            .record_effect_dispatched(&r.id, "a1", effect, 103)
            .unwrap()
    );
    assert!(
        !queue
            .release_unstarted_assignment(&r.id, "a1", 104)
            .unwrap()
    );
    assert!(claim("a2", 160).is_none());
    assert!(
        queue
            .record_effect_settled(
                &r.id,
                "a1",
                "edit",
                "edit_file",
                EffectOutcome::ConfirmedNotApplied,
                161
            )
            .unwrap()
    );
    let retried = claim("a2", 162).unwrap();
    assert_eq!(
        retried.pending_effects,
        Vec::<crate::retry_policy::PendingExternalEffect>::new()
    );
    assert!(retried.submission_id.is_none());
}

fn verification_survives_reopen(released: bool) {
    let root = Database::new();
    let queue = root.reopen();
    let first = accept(&queue, 100);
    if released {
        assert!(
            queue
                .take_assignment("price-check", &first.id, "a1", 101, 40)
                .unwrap()
                .is_some()
        );
        assert!(queue.bind(&first.id, "a1", "worker-1", "s1", 102).unwrap());
        assert!(queue.release(&first.id, "a1", 103, 0).unwrap());
    }
    assert!(
        queue
            .bury_needs_verification(&first.id, "unverified action", 104)
            .unwrap()
    );
    let before = queue.find_assignment("price-check").unwrap().unwrap();
    assert!(before.needs_verification);
    assert!(
        queue
            .take_assignment("price-check", &first.id, "a2", 150, 40)
            .unwrap()
            .is_none()
    );

    let reopened = root.reopen();
    let after = reopened.find_assignment("price-check").unwrap().unwrap();
    let retried = reopened
        .take_assignment("price-check", &first.id, "a2", 151, 40)
        .unwrap();
    assert_eq!((after.needs_verification, retried.is_none()), (true, true));
    assert_eq!(after, before);
}

#[test]
fn assignment_reopen_preserves_verification_after_release() {
    verification_survives_reopen(true);
}

#[test]
fn assignment_reopen_preserves_verification_before_first_take() {
    verification_survives_reopen(false);
}

#[test]
fn assignment_reopen_never_repairs_invalid_utf8_into_claimable_work() {
    let root = Database::new();
    let queue = root.reopen();
    let first = accept(&queue, 100);
    assert!(
        queue
            .take_assignment("price-check", &first.id, "a1", 101, 40)
            .unwrap()
            .is_some()
    );
    assert!(queue.renew_lease(&first.id, "a1", 102, 60).unwrap());
    let mut bytes = queue
        .get(&first.id)
        .unwrap()
        .unwrap()
        .body()
        .unwrap()
        .into_bytes();
    let offset = bytes
        .windows(15)
        .position(|w| w == b"check the quote")
        .unwrap();
    bytes[offset] = 0xff;
    assert!(serde_json::from_slice::<super::StoredReceipt>(&bytes).is_err());
    assert!(
        queue
            .take_assignment("price-check", &first.id, "a2", 103, 40)
            .unwrap()
            .is_none()
    );
}

fn unknown_write(
    attempt_id: &str,
) -> crate::retry_policy::PendingExternalEffect {
    crate::retry_policy::PendingExternalEffect {
        attempt_id: attempt_id.to_owned(),
        call_id: "edit".into(),
        tool_name: "edit_file".into(),
        target_summary: String::new(),
        args_hash: String::new(),
        isolated_staging: false,
        outcome: crate::retry_policy::EffectOutcome::Unknown,
    }
}

#[test]
fn assignment_rejects_mismatched_effect_attempt_at_append() {
    let root = Database::new();
    let queue = root.reopen();
    let first = accept(&queue, 100);
    assert!(
        queue
            .take_assignment("price-check", &first.id, "a1", 101, 40)
            .unwrap()
            .is_some()
    );
    assert!(queue.bind(&first.id, "a1", "worker-1", "s1", 102).unwrap());
    let before = root.reopen().all().unwrap();
    assert!(
        !queue
            .record_effect_dispatched(&first.id, "a1", unknown_write("a0"), 103)
            .unwrap()
    );
    assert_eq!(root.reopen().all().unwrap(), before);
}

#[test]
fn assignment_reopen_refuses_conflicting_persisted_effect_attempt() {
    let root = Database::new();
    let queue = root.reopen();
    let first = accept(&queue, 100);
    assert!(
        queue
            .take_assignment("price-check", &first.id, "a1", 101, 40)
            .unwrap()
            .is_some()
    );
    assert!(queue.bind(&first.id, "a1", "worker-1", "s1", 102).unwrap());
    assert!(queue.renew_lease(&first.id, "a1", 103, 60).unwrap());
    assert!(
        queue
            .record_effect_dispatched(&first.id, "a1", unknown_write("a1"), 104)
            .unwrap()
    );
    let mut receipt = queue.get(&first.id).unwrap().unwrap();
    let before = receipt.body().unwrap();
    receipt.pending_effects[0].attempt_id = "a0".into();
    queue.save(Some(before), &receipt).unwrap();
    let reopened = root.reopen();
    assert!(reopened.find_assignment("price-check").is_err());
    assert!(
        reopened
            .take_assignment("price-check", &first.id, "a2", 170, 40)
            .is_err()
    );
    assert_eq!(
        reopened
            .store(false)
            .unwrap()
            .unwrap()
            .receipt_snapshot(&first.id)
            .unwrap()
            .unwrap()
            .body,
        receipt.body().unwrap()
    );
}
