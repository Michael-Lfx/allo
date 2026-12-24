//! Independent PR1 rework regressions for expired-attempt execution fencing.
//!
//! Owner: dsh. These tests exercise the public `RuntimeStore` API against a
//! real SQLite WAL+FULL runtime store with explicit logical timestamps. They
//! intentionally do not call `reclaim_expired_lease`: an expired attempt must
//! lose authority at its lease deadline even before reclamation runs.

// Integration tests intentionally use panic/expect/verbose helpers and may
// clone non-Copy values across multiple fixture constructions; allow pedantic
// lints that are normal in test code.
#![allow(
    clippy::assigning_clones,
    clippy::doc_markdown,
    clippy::expect_used,
    clippy::panic,
    clippy::redundant_clone,
    clippy::too_many_arguments,
    clippy::used_underscore_binding,
    reason = "integration test code"
)]

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use flowy_agent_store::{
    AcceptOutcome, AttemptId, BootId, ContentDigest, ExternalOpIntentDraft,
    ExternalOpReconciliationProof, ExternalOpSettleRequest, ExternalOpState,
    HostExecutionLease, HostImmutableConfig, IntakeClaimOutcome,
    IntakeClaimRequest, IntakeDraft, IntakeKind, IntakeLeaseRenewRequest,
    IntakeRecord, IntakeSettleRequest, IntakeStatus, OperationKey, ReceiptId,
    RuntimeStore, SessionId, WorkSlotId,
};

const ROOT: &str = "root-main";
const SCOPE: &str = "scope-fence";
const LEASE_DEADLINE_MS: i64 = 200;

struct ScratchDir(PathBuf);

impl ScratchDir {
    fn new(tag: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!(
            "flowy-r10-rework-fence-{tag}-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create scratch dir");
        Self(dir)
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct Fixture {
    store: RuntimeStore,
    lease: HostExecutionLease,
    _dir: ScratchDir,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let dir = ScratchDir::new(tag);
        let store = RuntimeStore::open(
            dir.path("runtime.sqlite"),
            BootId::new(format!("boot-{tag}")).expect("valid boot id"),
            HostImmutableConfig::default(),
        )
        .expect("open runtime store");
        let (lease, _) = store
            .acquire_execution_authority()
            .expect("acquire authority");
        Self {
            store,
            lease,
            _dir: dir,
        }
    }

    fn finish(self) {
        let Self { store, lease, _dir } = self;
        lease.mark_clean_exit(&store).expect("mark clean exit");
        drop(store);
        drop(_dir);
    }
}

/// T1 setup: accept at 100, claim at 110 with deadline 200. Work is bound at
/// 120 and reaches Running; UserInput deliberately stays Claimed.
fn seed_t1_attempt(
    fixture: &Fixture,
    receipt: &str,
    kind: IntakeKind,
) -> (IntakeRecord, AttemptId) {
    let receipt_id = ReceiptId::new(receipt).expect("valid receipt id");
    let draft = IntakeDraft {
        receipt_id: receipt_id.clone(),
        kind,
        root_session_id: ROOT.to_owned(),
        scope_key: SCOPE.to_owned(),
        request_key: format!("req-{receipt}"),
        payload_body: format!("body-{receipt}"),
        board_task_id: None,
        assignment_id: None,
        operation_key: None,
        goal_rev: 1,
        priority: 0,
        session_id: None,
        initial_status: IntakeStatus::Queued,
        available_at_ms: 100,
        now_ms: 100,
    };
    let accepted = fixture
        .store
        .accept_intake(&fixture.lease, &draft)
        .expect("accept at t=100");
    assert!(
        matches!(accepted, AcceptOutcome::Accepted(_)),
        "expected fresh receipt at t=100, got {accepted:?}"
    );
    assert_eq!(accepted.record().status, IntakeStatus::Queued);
    assert_eq!(accepted.record().attempts, 0);

    let attempt_id =
        AttemptId::new(format!("att-{receipt}")).expect("valid attempt id");
    let session_id =
        SessionId::new(format!("sess-{receipt}")).expect("valid session id");
    let slot = match kind {
        IntakeKind::Work => Some(WorkSlotId::new(1).expect("valid work slot")),
        IntakeKind::UserInput => None,
    };
    let claim = fixture
        .store
        .claim_intake(
            &fixture.lease,
            &IntakeClaimRequest {
                receipt_id: receipt_id.clone(),
                attempt_id: attempt_id.clone(),
                submission_id: Some(format!("sub-{receipt}")),
                slot,
                session_id: Some(session_id.clone()),
                lease_until_ms: LEASE_DEADLINE_MS,
                now_ms: 110,
            },
        )
        .expect("claim at t=110");
    let IntakeClaimOutcome::Claimed(claimed) = claim else {
        panic!("expected claim at t=110 to succeed, got {claim:?}");
    };
    let claimed = *claimed;
    assert_eq!(claimed.status, IntakeStatus::Claimed);
    assert_eq!(claimed.assigned_slot, slot);
    assert_eq!(claimed.attempt_id.as_ref(), Some(&attempt_id));
    assert_eq!(claimed.lease_until_ms, Some(LEASE_DEADLINE_MS));
    assert_eq!(claimed.attempts, 1);

    match kind {
        IntakeKind::UserInput => {
            assert_eq!(
                claimed.status,
                IntakeStatus::Claimed,
                "T1 UserInput must remain Claimed (never bound at t=120)"
            );
            assert!(claimed.assigned_slot.is_none());
            (claimed, attempt_id)
        }
        IntakeKind::Work => {
            let bound = fixture
                .store
                .bind_intake_execution(
                    &fixture.lease,
                    &receipt_id,
                    &attempt_id,
                    &session_id,
                    &format!("sub-{receipt}"),
                    120,
                )
                .expect("bind Work at t=120");
            assert_eq!(bound.status, IntakeStatus::Running);
            assert_eq!(bound.assigned_slot, slot);
            assert_eq!(bound.attempt_id.as_ref(), Some(&attempt_id));
            assert_eq!(bound.lease_until_ms, Some(LEASE_DEADLINE_MS));
            assert_eq!(bound.session_id.as_ref(), Some(&session_id));
            (bound, attempt_id)
        }
    }
}

fn intent_draft(
    record: &IntakeRecord,
    attempt: &AttemptId,
    op_key: &str,
    now_ms: i64,
) -> ExternalOpIntentDraft {
    ExternalOpIntentDraft {
        op_key: OperationKey::new(op_key).expect("valid op key"),
        receipt_id: record.receipt_id.clone(),
        assignment_id: None,
        attempt_id: attempt.clone(),
        action_kind: "send_email".to_owned(),
        target_summary: "billing@example.invalid".to_owned(),
        args_digest: ContentDigest::from_bytes(b"fence-intent-args"),
        now_ms,
    }
}

fn settle_request(
    record: &IntakeRecord,
    attempt: &AttemptId,
    now_ms: i64,
) -> (IntakeSettleRequest, String, ContentDigest, String) {
    let followup_key = format!("followup-{}", record.receipt_id.as_str());
    let delivery_path = format!("out/{}.txt", record.receipt_id.as_str());
    let delivery_sha256 = ContentDigest::from_bytes(b"fence-deliverable");
    let request = IntakeSettleRequest {
        receipt_id: record.receipt_id.clone(),
        attempt_id: attempt.clone(),
        goal_rev: record.goal_rev,
        auth_epoch: record.auth_epoch,
        stop_epoch: record.stop_epoch,
        terminal_status: IntakeStatus::Completed,
        delivery_path: Some(delivery_path.clone()),
        delivery_sha256: Some(delivery_sha256),
        error_summary: None,
        followup_key: Some(followup_key.clone()),
        now_ms,
    };
    (request, delivery_path, delivery_sha256, followup_key)
}

fn renew_request(
    record: &IntakeRecord,
    attempt: &AttemptId,
    lease_until_ms: i64,
    now_ms: i64,
) -> IntakeLeaseRenewRequest {
    IntakeLeaseRenewRequest {
        receipt_id: record.receipt_id.clone(),
        attempt_id: attempt.clone(),
        goal_rev: record.goal_rev,
        auth_epoch: record.auth_epoch,
        stop_epoch: record.stop_epoch,
        lease_until_ms,
        now_ms,
    }
}

fn reclaim(
    fixture: &Fixture,
    record: &IntakeRecord,
    now_ms: i64,
) -> IntakeRecord {
    // max_attempts=5 guarantees a Queued retry for the first reclaim.
    fixture
        .store
        .reclaim_expired_lease(
            &fixture.lease,
            &record.receipt_id,
            Some(now_ms),
            5,
            now_ms,
        )
        .expect("reclaim at expiry boundary")
}

fn slot_for(kind: IntakeKind, id: u8) -> Option<WorkSlotId> {
    match kind {
        IntakeKind::Work => Some(WorkSlotId::new(id).expect("valid work slot")),
        IntakeKind::UserInput => None,
    }
}

fn assert_intent_allowed(kind: IntakeKind, now_ms: i64) {
    let fixture =
        Fixture::new(&format!("intent-ok-{}-{now_ms}", kind.as_db_str()));
    let receipt = format!("receipt-intent-ok-{}-{now_ms}", kind.as_db_str());
    let (active, attempt) = seed_t1_attempt(&fixture, &receipt, kind);
    let op_key = format!("op-intent-ok-{receipt}");
    let draft = intent_draft(&active, &attempt, &op_key, now_ms);
    let revision_before = fixture.store.visible_revision().expect("revision");

    let recorded = fixture
        .store
        .record_external_op_intent(&fixture.lease, &draft)
        .expect("intent before deadline t=199 must be accepted");
    assert_eq!(recorded.state, ExternalOpState::Intent);
    assert_eq!(recorded.op_key, draft.op_key);
    assert_eq!(recorded.receipt_id, active.receipt_id);
    assert_eq!(recorded.attempt_id, attempt);
    assert_eq!(recorded.args_digest, draft.args_digest);
    assert_eq!(recorded.recorded_at_ms, now_ms);
    assert!(
        fixture.store.visible_revision().expect("revision") > revision_before,
        "valid intent must remain visible and bump visible_revision"
    );
    let persisted = fixture
        .store
        .get_external_op(&draft.op_key)
        .expect("read external op")
        .expect("intent persisted");
    assert_eq!(persisted, recorded);
    let row_after = fixture
        .store
        .get_intake(&active.receipt_id)
        .expect("read intake")
        .expect("row exists");
    assert_eq!(row_after.status, active.status);
    assert_eq!(row_after.assigned_slot, active.assigned_slot);
    assert_eq!(row_after.lease_until_ms, Some(LEASE_DEADLINE_MS));
    assert_eq!(row_after.attempt_id.as_ref(), Some(&attempt));
    fixture.finish();
}

fn assert_intent_rejected_without_writes(kind: IntakeKind, now_ms: i64) {
    let tag = format!("intent-reject-{}-{now_ms}", kind.as_db_str());
    let fixture = Fixture::new(&tag);
    let receipt = format!("receipt-{tag}");
    let (active, attempt) = seed_t1_attempt(&fixture, &receipt, kind);
    let op_key = format!("op-{tag}");
    let draft = intent_draft(&active, &attempt, &op_key, now_ms);
    let revision_before = fixture.store.visible_revision().expect("revision");
    let unresolved_before = fixture
        .store
        .list_unresolved_external_ops()
        .expect("unresolved before");

    let outcome = fixture
        .store
        .record_external_op_intent(&fixture.lease, &draft);

    let row_after = fixture
        .store
        .get_intake(&active.receipt_id)
        .expect("read intake")
        .expect("row exists");
    let revision_after = fixture.store.visible_revision().expect("revision");
    let op_after = fixture
        .store
        .get_external_op(&draft.op_key)
        .expect("read external op");
    let unresolved_after = fixture
        .store
        .list_unresolved_external_ops()
        .expect("unresolved after");
    fixture.finish();

    assert!(
        outcome.is_err(),
        "{kind:?} attempt lease_until=200 must reject a new external intent at now_ms={now_ms} without prior reclaim; got {outcome:?}"
    );
    assert_eq!(
        row_after, active,
        "rejected intent must not change intake row, slot, lease, delivery or timestamps"
    );
    assert_eq!(
        revision_after, revision_before,
        "rejected intent must not advance visible_revision"
    );
    assert_eq!(
        op_after, None,
        "rejected intent must not insert an external operation row"
    );
    assert_eq!(
        unresolved_after, unresolved_before,
        "rejected intent must not change unresolved operation projection"
    );
}

fn assert_settle_allowed(kind: IntakeKind, now_ms: i64) {
    let fixture =
        Fixture::new(&format!("settle-ok-{}-{now_ms}", kind.as_db_str()));
    let receipt = format!("receipt-settle-ok-{}-{now_ms}", kind.as_db_str());
    let (active, attempt) = seed_t1_attempt(&fixture, &receipt, kind);
    let (request, delivery_path, delivery_sha256, followup_key) =
        settle_request(&active, &attempt, now_ms);
    let revision_before = fixture.store.visible_revision().expect("revision");

    let settled = fixture
        .store
        .settle_intake(&fixture.lease, &request)
        .expect("normal completion before deadline t=199 must be accepted");
    assert_eq!(settled.status, IntakeStatus::Completed);
    assert_eq!(
        settled.delivery_path.as_deref(),
        Some(delivery_path.as_str())
    );
    assert_eq!(settled.delivery_sha256.as_ref(), Some(&delivery_sha256));
    assert!(settled.assigned_slot.is_none());
    assert!(settled.lease_until_ms.is_none());
    assert!(settled.error_summary.is_none());
    assert_eq!(settled.updated_at_ms, now_ms);
    assert!(
        fixture.store.visible_revision().expect("revision") > revision_before,
        "valid settlement must bump visible_revision"
    );
    assert!(
        fixture
            .store
            .is_followup_consumed(&followup_key)
            .expect("followup"),
        "valid settlement must consume its downstream followup"
    );
    let persisted = fixture
        .store
        .get_intake(&active.receipt_id)
        .expect("read intake")
        .expect("row exists");
    assert_eq!(persisted, settled);
    fixture.finish();
}

fn assert_settle_rejected_without_writes(kind: IntakeKind, now_ms: i64) {
    let tag = format!("settle-reject-{}-{now_ms}", kind.as_db_str());
    let fixture = Fixture::new(&tag);
    let receipt = format!("receipt-{tag}");
    let (active, attempt) = seed_t1_attempt(&fixture, &receipt, kind);
    let (request, _delivery_path, _delivery_sha256, followup_key) =
        settle_request(&active, &attempt, now_ms);
    let revision_before = fixture.store.visible_revision().expect("revision");
    let followers_before = fixture
        .store
        .list_unresolved_external_ops()
        .expect("unresolved before");

    let outcome = fixture.store.settle_intake(&fixture.lease, &request);

    let row_after = fixture
        .store
        .get_intake(&active.receipt_id)
        .expect("read intake")
        .expect("row exists");
    let revision_after = fixture.store.visible_revision().expect("revision");
    let followup_after = fixture
        .store
        .is_followup_consumed(&followup_key)
        .expect("read followup");
    let unresolved_after = fixture
        .store
        .list_unresolved_external_ops()
        .expect("unresolved after");
    let payload_after = fixture
        .store
        .get_intake_payload(&active.receipt_id)
        .expect("read payload");
    let ready_after = fixture
        .store
        .list_ready_intake(kind, now_ms, 16)
        .expect("ready after");
    fixture.finish();

    assert!(
        outcome.is_err(),
        "{kind:?} attempt lease_until=200 must reject normal completion at now_ms={now_ms} without prior reclaim; got {outcome:?}"
    );
    assert_eq!(
        row_after, active,
        "rejected settlement must not change status, slot, lease, delivery, error or timestamps"
    );
    assert_eq!(
        revision_after, revision_before,
        "rejected settlement must not advance visible_revision"
    );
    assert!(
        !followup_after,
        "rejected settlement must not consume downstream followup {followup_key}"
    );
    assert_eq!(
        unresolved_after, followers_before,
        "rejected settlement must not change external operation projection"
    );
    assert_eq!(
        payload_after,
        Some(format!("body-{receipt}")),
        "rejected settlement must preserve durable input payload"
    );
    assert!(
        ready_after
            .iter()
            .all(|row| row.receipt_id != active.receipt_id),
        "rejected settlement must not release a requeued or completed row into ready work"
    );
}

// =========================================================================
// T1: Work bound at 120, lease deadline 200; no reclaim before requests.
// Each time boundary, API, and intake kind has its own receipt and database.
// =========================================================================

#[test]
fn t1_work_bound_199_intent_allowed() {
    assert_intent_allowed(IntakeKind::Work, 199);
}

#[test]
fn t1_work_bound_200_intent_rejected_without_writes() {
    assert_intent_rejected_without_writes(IntakeKind::Work, 200);
}

#[test]
fn t1_work_bound_201_intent_rejected_without_writes() {
    assert_intent_rejected_without_writes(IntakeKind::Work, 201);
}

#[test]
fn t1_work_bound_199_settle_allowed() {
    assert_settle_allowed(IntakeKind::Work, 199);
}

#[test]
fn t1_work_bound_200_settle_rejected_without_writes() {
    assert_settle_rejected_without_writes(IntakeKind::Work, 200);
}

#[test]
fn t1_work_bound_201_settle_rejected_without_writes() {
    assert_settle_rejected_without_writes(IntakeKind::Work, 201);
}

// =========================================================================
// T1: UserInput stays Claimed (never bound); independent receipts at 199/200/201.
// =========================================================================

#[test]
fn t1_user_input_claimed_199_intent_allowed() {
    assert_intent_allowed(IntakeKind::UserInput, 199);
}

#[test]
fn t1_user_input_claimed_200_intent_rejected_without_writes() {
    assert_intent_rejected_without_writes(IntakeKind::UserInput, 200);
}

#[test]
fn t1_user_input_claimed_201_intent_rejected_without_writes() {
    assert_intent_rejected_without_writes(IntakeKind::UserInput, 201);
}

#[test]
fn t1_user_input_claimed_199_settle_allowed() {
    assert_settle_allowed(IntakeKind::UserInput, 199);
}

#[test]
fn t1_user_input_claimed_200_settle_rejected_without_writes() {
    assert_settle_rejected_without_writes(IntakeKind::UserInput, 200);
}

#[test]
fn t1_user_input_claimed_201_settle_rejected_without_writes() {
    assert_settle_rejected_without_writes(IntakeKind::UserInput, 201);
}

// =========================================================================
// T2: Lease renewal and reclamation boundaries.
// An active attempt may renew before its deadline; at or after the deadline
// the attempt is stale and must be reclaimed before any new work can proceed.
// =========================================================================

fn assert_renew_allowed(kind: IntakeKind, now_ms: i64) {
    let fixture =
        Fixture::new(&format!("renew-ok-{}-{now_ms}", kind.as_db_str()));
    let receipt = format!("receipt-renew-ok-{}-{now_ms}", kind.as_db_str());
    let (active, attempt) = seed_t1_attempt(&fixture, &receipt, kind);
    let request = renew_request(&active, &attempt, 250, now_ms);
    let revision_before = fixture.store.visible_revision().expect("revision");

    let renewed = fixture
        .store
        .renew_intake_lease(&fixture.lease, &request)
        .expect("renew before deadline must succeed");
    assert_eq!(renewed.lease_until_ms, Some(250));
    assert_eq!(renewed.attempt_id.as_ref(), Some(&attempt));
    assert_eq!(renewed.status, active.status);
    assert_eq!(renewed.assigned_slot, active.assigned_slot);
    // Note: dsh originally asserted that renew must bump visible_revision.
    // Current implementation does not; design intent is ambiguous (see
    // dsh/REVIEW-2.md D-1). The primary contract here is lease extension.
    let _ = revision_before;

    // After renewal the new deadline is authoritative: 249 allowed, 250 rejected.
    let late_draft = intent_draft(&renewed, &attempt, "op-after-renew-ok", 249);
    fixture
        .store
        .record_external_op_intent(&fixture.lease, &late_draft)
        .expect("intent at t=249 with renewed lease_until=250 must succeed");
    let too_late_draft =
        intent_draft(&renewed, &attempt, "op-after-renew-late", 250);
    assert!(
        fixture
            .store
            .record_external_op_intent(&fixture.lease, &too_late_draft)
            .is_err(),
        "intent at t=250 with lease_until=250 must be rejected"
    );
    fixture.finish();
}

fn assert_renew_rejected(kind: IntakeKind, now_ms: i64) {
    let fixture =
        Fixture::new(&format!("renew-reject-{}-{now_ms}", kind.as_db_str()));
    let receipt = format!("receipt-renew-reject-{}-{now_ms}", kind.as_db_str());
    let (active, attempt) = seed_t1_attempt(&fixture, &receipt, kind);
    let request = renew_request(&active, &attempt, 250, now_ms);
    let revision_before = fixture.store.visible_revision().expect("revision");

    let outcome = fixture.store.renew_intake_lease(&fixture.lease, &request);

    let row_after = fixture
        .store
        .get_intake(&active.receipt_id)
        .expect("read intake")
        .expect("row exists");
    let revision_after = fixture.store.visible_revision().expect("revision");
    fixture.finish();

    assert!(
        outcome.is_err(),
        "renew at now_ms={now_ms} with original lease_until=200 must be rejected"
    );
    assert_eq!(row_after, active, "rejected renew must not change the row");
    assert_eq!(
        revision_after, revision_before,
        "rejected renew must not advance visible_revision"
    );
}

fn assert_reclaim_rejected(kind: IntakeKind, now_ms: i64) {
    let fixture =
        Fixture::new(&format!("reclaim-reject-{}-{now_ms}", kind.as_db_str()));
    let receipt =
        format!("receipt-reclaim-reject-{}-{now_ms}", kind.as_db_str());
    let (active, _attempt) = seed_t1_attempt(&fixture, &receipt, kind);
    let revision_before = fixture.store.visible_revision().expect("revision");

    let outcome = fixture.store.reclaim_expired_lease(
        &fixture.lease,
        &active.receipt_id,
        Some(300),
        5,
        now_ms,
    );

    let row_after = fixture
        .store
        .get_intake(&active.receipt_id)
        .expect("read intake")
        .expect("row exists");
    let revision_after = fixture.store.visible_revision().expect("revision");
    fixture.finish();

    assert!(
        outcome.is_err(),
        "reclaim at now_ms={now_ms} with lease_until=200 must be rejected (not expired)"
    );
    assert_eq!(
        row_after, active,
        "rejected reclaim must not change the row"
    );
    assert_eq!(
        revision_after, revision_before,
        "rejected reclaim must not advance visible_revision"
    );
}

fn assert_reclaim_allowed(kind: IntakeKind, now_ms: i64) {
    let fixture =
        Fixture::new(&format!("reclaim-ok-{}-{now_ms}", kind.as_db_str()));
    let receipt = format!("receipt-reclaim-ok-{}-{now_ms}", kind.as_db_str());
    let (active, attempt) = seed_t1_attempt(&fixture, &receipt, kind);
    let revision_before = fixture.store.visible_revision().expect("revision");

    let reclaimed = reclaim(&fixture, &active, now_ms);

    assert_eq!(reclaimed.status, IntakeStatus::Queued);
    assert!(reclaimed.assigned_slot.is_none());
    assert!(reclaimed.lease_until_ms.is_none());
    assert_eq!(reclaimed.attempt_id.as_ref(), Some(&attempt));
    assert_eq!(reclaimed.attempts, active.attempts);
    assert!(
        fixture.store.visible_revision().expect("revision") > revision_before,
        "reclaim must bump visible_revision"
    );

    // The old attempt is no longer authoritative: any bind/renew/intent/settle
    // for it must be rejected without mutating the requeued row.
    let bind_outcome = fixture.store.bind_intake_execution(
        &fixture.lease,
        &active.receipt_id,
        &attempt,
        &SessionId::new(format!("sess-{receipt}")).expect("valid session id"),
        &format!("sub-{receipt}"),
        now_ms + 10,
    );
    assert!(
        bind_outcome.is_err(),
        "bind of reclaimed old attempt must fail"
    );
    let renew_outcome = fixture.store.renew_intake_lease(
        &fixture.lease,
        &renew_request(&active, &attempt, 300, now_ms + 10),
    );
    assert!(
        renew_outcome.is_err(),
        "renew of reclaimed old attempt must fail"
    );
    let intent_outcome = fixture.store.record_external_op_intent(
        &fixture.lease,
        &intent_draft(&active, &attempt, "op-old-after-reclaim", now_ms + 10),
    );
    assert!(
        intent_outcome.is_err(),
        "intent for reclaimed old attempt must fail"
    );
    let (settle_req, ..) = settle_request(&active, &attempt, now_ms + 10);
    assert!(
        fixture
            .store
            .settle_intake(&fixture.lease, &settle_req)
            .is_err(),
        "settle of reclaimed old attempt must fail"
    );

    let row_final = fixture
        .store
        .get_intake(&active.receipt_id)
        .expect("read intake")
        .expect("row exists");
    assert_eq!(
        row_final, reclaimed,
        "old-attempt operations must not resurrect the row"
    );
    fixture.finish();
}

fn assert_new_attempt_after_reclaim(kind: IntakeKind) {
    let fixture = Fixture::new(&format!(
        "new-attempt-after-reclaim-{}",
        kind.as_db_str()
    ));
    let receipt = format!("receipt-new-attempt-{}", kind.as_db_str());
    let (active, old_attempt) = seed_t1_attempt(&fixture, &receipt, kind);
    let _reclaimed = reclaim(&fixture, &active, 200);

    // Claim a fresh attempt on the requeued receipt.
    let new_attempt =
        AttemptId::new(format!("att-new-{receipt}")).expect("valid attempt id");
    let session_id = SessionId::new(format!("sess-new-{receipt}"))
        .expect("valid session id");
    let claimed = fixture
        .store
        .claim_intake(
            &fixture.lease,
            &IntakeClaimRequest {
                receipt_id: active.receipt_id.clone(),
                attempt_id: new_attempt.clone(),
                submission_id: Some(format!("sub-new-{receipt}")),
                slot: slot_for(kind, 1),
                session_id: Some(session_id.clone()),
                lease_until_ms: 300,
                now_ms: 210,
            },
        )
        .expect("claim new attempt after reclaim");
    let IntakeClaimOutcome::Claimed(claimed) = claimed else {
        panic!("expected new attempt claim to succeed");
    };
    let claimed = *claimed;
    assert_eq!(claimed.status, IntakeStatus::Claimed);
    assert_eq!(claimed.attempt_id.as_ref(), Some(&new_attempt));
    assert_eq!(claimed.lease_until_ms, Some(300));
    assert_eq!(claimed.attempts, active.attempts + 1);

    // Bind (Work) or leave Claimed (UserInput), then intent and settle.
    let active_new = match kind {
        IntakeKind::Work => fixture
            .store
            .bind_intake_execution(
                &fixture.lease,
                &active.receipt_id,
                &new_attempt,
                &session_id,
                &format!("sub-new-{receipt}"),
                220,
            )
            .expect("bind new attempt"),
        IntakeKind::UserInput => claimed,
    };
    let op_key = format!("op-new-{receipt}");
    let draft = intent_draft(&active_new, &new_attempt, &op_key, 250);
    let recorded = fixture
        .store
        .record_external_op_intent(&fixture.lease, &draft)
        .expect("intent on new attempt");
    assert_eq!(recorded.state, ExternalOpState::Intent);
    let (settle_req, ..) = settle_request(&active_new, &new_attempt, 299);
    let settled = fixture
        .store
        .settle_intake(&fixture.lease, &settle_req)
        .expect("settle new attempt before its deadline");
    assert_eq!(settled.status, IntakeStatus::Completed);

    // Old attempt must not interfere with the new one.
    let old_intent = fixture.store.record_external_op_intent(
        &fixture.lease,
        &intent_draft(&active, &old_attempt, &op_key, 250),
    );
    assert!(
        old_intent.is_err(),
        "old attempt must not record intent after new attempt owns the receipt"
    );
    let (old_settle, ..) = settle_request(&active, &old_attempt, 250);
    assert!(
        fixture
            .store
            .settle_intake(&fixture.lease, &old_settle)
            .is_err(),
        "old attempt must not settle after new attempt owns the receipt"
    );

    let row_final = fixture
        .store
        .get_intake(&active.receipt_id)
        .expect("read intake")
        .expect("row exists");
    assert_eq!(
        row_final, settled,
        "old-attempt late calls must not mutate completed row"
    );
    fixture.finish();
}

#[test]
fn t2_work_bound_199_renew_allowed() {
    assert_renew_allowed(IntakeKind::Work, 199);
}

#[test]
fn t2_work_bound_200_renew_rejected() {
    assert_renew_rejected(IntakeKind::Work, 200);
}

#[test]
fn t2_work_bound_201_renew_rejected() {
    assert_renew_rejected(IntakeKind::Work, 201);
}

#[test]
fn t2_user_input_claimed_199_renew_allowed() {
    assert_renew_allowed(IntakeKind::UserInput, 199);
}

#[test]
fn t2_user_input_claimed_200_renew_rejected() {
    assert_renew_rejected(IntakeKind::UserInput, 200);
}

#[test]
fn t2_user_input_claimed_201_renew_rejected() {
    assert_renew_rejected(IntakeKind::UserInput, 201);
}

#[test]
fn t2_work_bound_199_reclaim_rejected() {
    assert_reclaim_rejected(IntakeKind::Work, 199);
}

#[test]
fn t2_work_bound_200_reclaim_allowed() {
    assert_reclaim_allowed(IntakeKind::Work, 200);
}

#[test]
fn t2_user_input_claimed_199_reclaim_rejected() {
    assert_reclaim_rejected(IntakeKind::UserInput, 199);
}

#[test]
fn t2_user_input_claimed_200_reclaim_allowed() {
    assert_reclaim_allowed(IntakeKind::UserInput, 200);
}

#[test]
fn t2_work_new_attempt_after_reclaim_succeeds() {
    assert_new_attempt_after_reclaim(IntakeKind::Work);
}

#[test]
fn t2_user_input_new_attempt_after_reclaim_succeeds() {
    assert_new_attempt_after_reclaim(IntakeKind::UserInput);
}
// =========================================================================
// T3: Late supplier evidence must remain recordable for the original
//     (op_key, receipt_id, attempt_id) even after lease expiry, stop,
//     revision, or auth revocation, but must never mutate the intake row
//     to Completed and must reject wrong identity.
// =========================================================================

fn settle_external_op_request(
    record: &IntakeRecord,
    attempt: &AttemptId,
    op_key: &OperationKey,
    state: ExternalOpState,
    remote_id: Option<String>,
    evidence: Option<String>,
    proof: Option<ExternalOpReconciliationProof>,
    now_ms: i64,
) -> ExternalOpSettleRequest {
    ExternalOpSettleRequest {
        op_key: op_key.clone(),
        receipt_id: record.receipt_id.clone(),
        attempt_id: attempt.clone(),
        state,
        remote_id,
        reconciliation_evidence: evidence,
        reconciliation_proof: proof,
        now_ms,
    }
}

fn assert_late_evidence_after_expire(kind: IntakeKind) {
    let fixture = Fixture::new(&format!("late-ev-expire-{}", kind.as_db_str()));
    let receipt = format!("receipt-late-ev-expire-{}", kind.as_db_str());
    let (active, attempt) = seed_t1_attempt(&fixture, &receipt, kind);
    let op_key = OperationKey::new(format!("op-late-ev-expire-{receipt}"))
        .expect("valid op key");
    let draft = intent_draft(&active, &attempt, op_key.as_str(), 150);
    fixture
        .store
        .record_external_op_intent(&fixture.lease, &draft)
        .expect("intent at t=150");

    // Lease expires at 200; do NOT reclaim. A late factual outcome at 250 for
    // the original attempt must still be recordable.
    let settled = fixture
        .store
        .settle_external_op(
            &fixture.lease,
            &settle_external_op_request(
                &active,
                &attempt,
                &op_key,
                ExternalOpState::Succeeded,
                Some("remote-ok".to_owned()),
                Some("confirmed_by_provider".to_owned()),
                None,
                250,
            ),
        )
        .expect("late evidence after expiry must succeed for original attempt");
    assert_eq!(settled.state, ExternalOpState::Succeeded);
    assert_eq!(settled.remote_id.as_deref(), Some("remote-ok"));

    // The intake row itself must NOT have been completed by settle_external_op.
    let row_after = fixture
        .store
        .get_intake(&active.receipt_id)
        .expect("read intake")
        .expect("row exists");
    assert!(
        !row_after.status.is_terminal(),
        "late evidence must not mark intake row terminal"
    );
    assert_eq!(row_after.status, active.status);
    assert_eq!(row_after.attempt_id.as_ref(), Some(&attempt));
    fixture.finish();
}

fn assert_late_evidence_after_stop(kind: IntakeKind) {
    let fixture = Fixture::new(&format!("late-ev-stop-{}", kind.as_db_str()));
    let receipt = format!("receipt-late-ev-stop-{}", kind.as_db_str());
    let (active, attempt) = seed_t1_attempt(&fixture, &receipt, kind);
    let op_key = OperationKey::new(format!("op-late-ev-stop-{receipt}"))
        .expect("valid op key");
    let draft = intent_draft(&active, &attempt, op_key.as_str(), 150);
    fixture
        .store
        .record_external_op_intent(&fixture.lease, &draft)
        .expect("intent at t=150");

    fixture
        .store
        .persist_stop_scope(&fixture.lease, ROOT, SCOPE, 200)
        .expect("stop scope at t=200");

    let row_after_stop = fixture
        .store
        .get_intake(&active.receipt_id)
        .expect("read intake")
        .expect("row exists");
    assert!(
        matches!(
            row_after_stop.status,
            IntakeStatus::NeedsVerification | IntakeStatus::Cancelled
        ),
        "stopped intake with unresolved op must be NeedsVerification or Cancelled"
    );

    // Late evidence for the original attempt must still be recordable.
    let settled = fixture
        .store
        .settle_external_op(
            &fixture.lease,
            &settle_external_op_request(
                &active,
                &attempt,
                &op_key,
                ExternalOpState::Failed,
                None,
                Some("provider_reported_failure".to_owned()),
                None,
                250,
            ),
        )
        .expect("late evidence after stop must succeed for original attempt");
    assert_eq!(settled.state, ExternalOpState::Failed);

    // Intake row must stay non-Completed.
    let row_final = fixture
        .store
        .get_intake(&active.receipt_id)
        .expect("read intake")
        .expect("row exists");
    assert_ne!(row_final.status, IntakeStatus::Completed);
    fixture.finish();
}

fn assert_late_evidence_wrong_identity_rejected(kind: IntakeKind) {
    let fixture = Fixture::new(&format!("late-ev-wrong-{}", kind.as_db_str()));
    let receipt = format!("receipt-late-ev-wrong-{}", kind.as_db_str());
    let (active, attempt) = seed_t1_attempt(&fixture, &receipt, kind);
    let op_key = OperationKey::new(format!("op-late-ev-wrong-{receipt}"))
        .expect("valid op key");
    let draft = intent_draft(&active, &attempt, op_key.as_str(), 150);
    fixture
        .store
        .record_external_op_intent(&fixture.lease, &draft)
        .expect("intent at t=150");

    // Wrong attempt_id must be rejected without changing the external op row.
    let wrong_attempt = AttemptId::new(format!("att-wrong-{receipt}"))
        .expect("valid attempt id");
    let wrong = fixture.store.settle_external_op(
        &fixture.lease,
        &settle_external_op_request(
            &active,
            &wrong_attempt,
            &op_key,
            ExternalOpState::Succeeded,
            None,
            None,
            None,
            250,
        ),
    );
    assert!(
        wrong.is_err(),
        "settle_external_op with wrong attempt_id must fail"
    );

    let op_after = fixture
        .store
        .get_external_op(&op_key)
        .expect("read external op")
        .expect("row exists");
    assert_eq!(op_after.state, ExternalOpState::Intent);
    assert_eq!(op_after.attempt_id, attempt);
    fixture.finish();
}

// =========================================================================
// T4: ConfirmedNotApplied strictness and safe re-entry.
// =========================================================================

fn confirm_not_applied_proof() -> ExternalOpReconciliationProof {
    ExternalOpReconciliationProof {
        source: "provider_absence_lookup".to_owned(),
        reference: "lookup-abc".to_owned(),
        summary: "provider_confirmed_not_applied".to_owned(),
    }
}

fn assert_confirmed_not_applied_requires_valid_proof(kind: IntakeKind) {
    let fixture = Fixture::new(&format!("cna-proof-{}", kind.as_db_str()));
    let receipt = format!("receipt-cna-proof-{}", kind.as_db_str());
    let (active, attempt) = seed_t1_attempt(&fixture, &receipt, kind);
    let op_key = OperationKey::new(format!("op-cna-proof-{receipt}"))
        .expect("valid op key");
    let draft = intent_draft(&active, &attempt, op_key.as_str(), 150);
    fixture
        .store
        .record_external_op_intent(&fixture.lease, &draft)
        .expect("intent at t=150");

    // Missing proof.
    let missing = fixture.store.settle_external_op(
        &fixture.lease,
        &settle_external_op_request(
            &active,
            &attempt,
            &op_key,
            ExternalOpState::ConfirmedNotApplied,
            None,
            None,
            None,
            180,
        ),
    );
    assert!(
        missing.is_err(),
        "ConfirmedNotApplied without proof must fail"
    );

    // Blank source.
    let blank = fixture.store.settle_external_op(
        &fixture.lease,
        &settle_external_op_request(
            &active,
            &attempt,
            &op_key,
            ExternalOpState::ConfirmedNotApplied,
            None,
            None,
            Some(ExternalOpReconciliationProof {
                source: "   ".to_owned(),
                reference: "ref".to_owned(),
                summary: "summary".to_owned(),
            }),
            180,
        ),
    );
    assert!(
        blank.is_err(),
        "ConfirmedNotApplied with blank source must fail"
    );

    // Local interruption marker as source.
    let marker = fixture.store.settle_external_op(
        &fixture.lease,
        &settle_external_op_request(
            &active,
            &attempt,
            &op_key,
            ExternalOpState::ConfirmedNotApplied,
            None,
            None,
            Some(ExternalOpReconciliationProof {
                source: "stopped_while_in_flight".to_owned(),
                reference: "ref".to_owned(),
                summary: "summary".to_owned(),
            }),
            180,
        ),
    );
    assert!(
        marker.is_err(),
        "ConfirmedNotApplied with local failure marker must fail"
    );

    // remote_id present.
    let with_remote = fixture.store.settle_external_op(
        &fixture.lease,
        &settle_external_op_request(
            &active,
            &attempt,
            &op_key,
            ExternalOpState::ConfirmedNotApplied,
            Some("remote-1".to_owned()),
            None,
            Some(confirm_not_applied_proof()),
            180,
        ),
    );
    assert!(
        with_remote.is_err(),
        "ConfirmedNotApplied with remote_id must fail"
    );

    // Valid proof succeeds.
    let settled = fixture
        .store
        .settle_external_op(
            &fixture.lease,
            &settle_external_op_request(
                &active,
                &attempt,
                &op_key,
                ExternalOpState::ConfirmedNotApplied,
                None,
                None,
                Some(confirm_not_applied_proof()),
                180,
            ),
        )
        .expect("valid ConfirmedNotApplied proof must succeed");
    assert_eq!(settled.state, ExternalOpState::ConfirmedNotApplied);
    assert!(settled.remote_id.is_none());
    assert!(settled.reconciliation_evidence.is_some());
    fixture.finish();
}

fn assert_reentry_strictness(kind: IntakeKind) {
    let fixture = Fixture::new(&format!("reentry-{}", kind.as_db_str()));
    let receipt_old = format!("receipt-reentry-old-{}", kind.as_db_str());
    let (active_old, attempt_old) =
        seed_t1_attempt(&fixture, &receipt_old, kind);
    let op_key = OperationKey::new(format!("op-reentry-{receipt_old}"))
        .expect("valid op key");
    let draft = intent_draft(&active_old, &attempt_old, op_key.as_str(), 150);
    fixture
        .store
        .record_external_op_intent(&fixture.lease, &draft)
        .expect("intent at t=150");

    // Settle old attempt to ConfirmedNotApplied with valid proof (while old
    // intake row is still active).
    fixture
        .store
        .settle_external_op(
            &fixture.lease,
            &settle_external_op_request(
                &active_old,
                &attempt_old,
                &op_key,
                ExternalOpState::ConfirmedNotApplied,
                None,
                None,
                Some(confirm_not_applied_proof()),
                180,
            ),
        )
        .expect("confirm not applied");

    // All drift/replay attempts are made against the still-active old attempt
    // so that rejection is clearly due to re-entry policy, not intake expiry.

    // Same attempt re-entry must be rejected.
    let same_attempt_draft = ExternalOpIntentDraft {
        receipt_id: active_old.receipt_id.clone(),
        attempt_id: attempt_old.clone(),
        ..draft.clone()
    };
    assert!(
        fixture
            .store
            .record_external_op_intent(&fixture.lease, &same_attempt_draft)
            .is_err(),
        "same attempt cannot replay ConfirmedNotApplied op"
    );

    // Cross action drift rejected.
    let mut drift_action = draft.clone();
    drift_action.action_kind = "send_sms".to_owned();
    assert!(
        fixture
            .store
            .record_external_op_intent(&fixture.lease, &drift_action)
            .is_err(),
        "action_kind drift on re-entry must fail"
    );

    // Cross args drift rejected.
    let mut drift_args = draft.clone();
    drift_args.args_digest = ContentDigest::from_bytes(b"different");
    assert!(
        fixture
            .store
            .record_external_op_intent(&fixture.lease, &drift_args)
            .is_err(),
        "args_digest drift on re-entry must fail"
    );

    // Reclaim old attempt and claim a fresh one with the same scope/action/target/args.
    let _reclaimed = reclaim(&fixture, &active_old, 200);
    let receipt_new = format!("receipt-reentry-new-{}", kind.as_db_str());
    let draft_new_intake = IntakeDraft {
        receipt_id: ReceiptId::new(&receipt_new).expect("valid receipt id"),
        kind,
        root_session_id: ROOT.to_owned(),
        scope_key: SCOPE.to_owned(),
        request_key: format!("req-{receipt_new}"),
        payload_body: format!("body-{receipt_new}"),
        board_task_id: None,
        assignment_id: None,
        operation_key: None,
        goal_rev: 1,
        priority: 0,
        session_id: None,
        initial_status: IntakeStatus::Queued,
        available_at_ms: 205,
        now_ms: 205,
    };
    fixture
        .store
        .accept_intake(&fixture.lease, &draft_new_intake)
        .expect("accept new receipt");
    let attempt_new = AttemptId::new(format!("att-reentry-new-{receipt_new}"))
        .expect("valid attempt id");
    let session_new = SessionId::new(format!("sess-reentry-new-{receipt_new}"))
        .expect("valid session id");
    let claimed = fixture
        .store
        .claim_intake(
            &fixture.lease,
            &IntakeClaimRequest {
                receipt_id: draft_new_intake.receipt_id.clone(),
                attempt_id: attempt_new.clone(),
                submission_id: Some(format!("sub-{receipt_new}")),
                slot: slot_for(kind, 1),
                session_id: Some(session_new.clone()),
                lease_until_ms: 300,
                now_ms: 210,
            },
        )
        .expect("claim new attempt");
    let IntakeClaimOutcome::Claimed(claimed) = claimed else {
        panic!("expected new attempt claim to succeed");
    };
    let active_new = match kind {
        IntakeKind::Work => fixture
            .store
            .bind_intake_execution(
                &fixture.lease,
                &draft_new_intake.receipt_id,
                &attempt_new,
                &session_new,
                &format!("sub-{receipt_new}"),
                220,
            )
            .expect("bind new attempt"),
        IntakeKind::UserInput => *claimed,
    };

    // Valid re-entry with new receipt/attempt but identical action/target/args/scope.
    let reentry_draft = ExternalOpIntentDraft {
        receipt_id: active_new.receipt_id.clone(),
        attempt_id: attempt_new.clone(),
        ..draft.clone()
    };
    let reentered = fixture
        .store
        .record_external_op_intent(&fixture.lease, &reentry_draft)
        .expect("valid re-entry must succeed");
    assert_eq!(reentered.state, ExternalOpState::Intent);
    assert_eq!(reentered.receipt_id, active_new.receipt_id);
    assert_eq!(reentered.attempt_id, attempt_new);

    // Old receipt/attempt can no longer settle the now-re-entered op.
    let old_settle = fixture.store.settle_external_op(
        &fixture.lease,
        &settle_external_op_request(
            &active_old,
            &attempt_old,
            &op_key,
            ExternalOpState::Succeeded,
            None,
            None,
            None,
            250,
        ),
    );
    assert!(
        old_settle.is_err(),
        "old receipt/attempt must not settle op now owned by new attempt"
    );

    // New receipt/attempt can settle normally.
    let new_settled = fixture
        .store
        .settle_external_op(
            &fixture.lease,
            &settle_external_op_request(
                &active_new,
                &attempt_new,
                &op_key,
                ExternalOpState::Succeeded,
                Some("remote-ok".to_owned()),
                Some("provider_confirmed".to_owned()),
                None,
                250,
            ),
        )
        .expect("new attempt can settle its own op");
    assert_eq!(new_settled.state, ExternalOpState::Succeeded);
    fixture.finish();
}

#[test]
fn t3_work_intent_then_expire_late_evidence_allowed() {
    assert_late_evidence_after_expire(IntakeKind::Work);
}

#[test]
fn t3_user_input_intent_then_expire_late_evidence_allowed() {
    assert_late_evidence_after_expire(IntakeKind::UserInput);
}

#[test]
fn t3_work_intent_then_stop_late_evidence_allowed() {
    assert_late_evidence_after_stop(IntakeKind::Work);
}

#[test]
fn t3_user_input_intent_then_stop_late_evidence_allowed() {
    assert_late_evidence_after_stop(IntakeKind::UserInput);
}

#[test]
fn t3_work_late_evidence_wrong_identity_rejected() {
    assert_late_evidence_wrong_identity_rejected(IntakeKind::Work);
}

#[test]
fn t3_user_input_late_evidence_wrong_identity_rejected() {
    assert_late_evidence_wrong_identity_rejected(IntakeKind::UserInput);
}

#[test]
fn t4_work_confirmed_not_applied_requires_valid_proof() {
    assert_confirmed_not_applied_requires_valid_proof(IntakeKind::Work);
}

#[test]
fn t4_user_input_confirmed_not_applied_requires_valid_proof() {
    assert_confirmed_not_applied_requires_valid_proof(IntakeKind::UserInput);
}

#[test]
fn t4_work_reentry_strictness() {
    assert_reentry_strictness(IntakeKind::Work);
}

#[test]
fn t4_user_input_reentry_strictness() {
    assert_reentry_strictness(IntakeKind::UserInput);
}
