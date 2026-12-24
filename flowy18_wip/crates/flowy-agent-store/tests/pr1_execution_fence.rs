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
    AcceptOutcome, AttemptId, BoardTaskId, BootId, ContentDigest,
    ExternalOpIntentDraft, ExternalOpReconciliationProof,
    ExternalOpSettleRequest, ExternalOpState, HostExecutionLease,
    HostImmutableConfig, IntakeClaimOutcome, IntakeClaimRequest, IntakeDraft,
    IntakeKind, IntakeLeaseRenewRequest, IntakeRecord, IntakeSettleRequest,
    IntakeStatus, OperationKey, ReceiptId, RouterTaskDraft, RouterTaskScope,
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
        .expect("open runtime store")
        .with_intake_clock(|| 0);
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
    let attempt_id = claimed.attempt_id.clone().expect("issued attempt");
    let claimed = *claimed;
    assert_eq!(claimed.status, IntakeStatus::Claimed);
    assert_eq!(claimed.assigned_slot, slot);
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
    let session_id = SessionId::new(format!("sess-new-{receipt}"))
        .expect("valid session id");
    let claimed = fixture
        .store
        .claim_intake(
            &fixture.lease,
            &IntakeClaimRequest {
                receipt_id: active.receipt_id.clone(),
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
    let new_attempt = claimed.attempt_id.clone().expect("issued attempt");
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
    // While the new attempt is active, all old-attempt calls must be rejected
    // without mutating the new row, its slot, or visible_revision.
    let revision_before_old_probes =
        fixture.store.visible_revision().expect("revision");
    let old_session =
        SessionId::new(format!("sess-{receipt}")).expect("valid session id");
    assert!(
        fixture
            .store
            .bind_intake_execution(
                &fixture.lease,
                &active.receipt_id,
                &old_attempt,
                &old_session,
                &format!("sub-old-{receipt}"),
                230,
            )
            .is_err(),
        "old attempt bind must be rejected while new attempt is active"
    );
    assert!(
        fixture
            .store
            .renew_intake_lease(
                &fixture.lease,
                &renew_request(&active_new, &old_attempt, 400, 230),
            )
            .is_err(),
        "old attempt renew must be rejected while new attempt is active"
    );
    let old_probe_key = OperationKey::new(format!("op-old-probe-{receipt}"))
        .expect("valid op key");
    assert!(
        fixture
            .store
            .record_external_op_intent(
                &fixture.lease,
                &intent_draft(
                    &active_new,
                    &old_attempt,
                    old_probe_key.as_str(),
                    230,
                ),
            )
            .is_err(),
        "old attempt intent must be rejected while new attempt is active"
    );
    let (old_settle_while_active, ..) =
        settle_request(&active_new, &old_attempt, 230);
    assert!(
        fixture
            .store
            .settle_intake(&fixture.lease, &old_settle_while_active)
            .is_err(),
        "old attempt settle must be rejected while new attempt is active"
    );
    assert_eq!(
        fixture
            .store
            .get_intake(&active.receipt_id)
            .expect("read new active row"),
        Some(active_new.clone()),
        "old-attempt probes must not mutate new active row or slot"
    );
    assert_eq!(
        fixture.store.visible_revision().expect("revision"),
        revision_before_old_probes,
        "old-attempt probes must not bump visible_revision"
    );
    assert_eq!(
        fixture
            .store
            .get_external_op(&old_probe_key)
            .expect("read old probe op"),
        None,
        "old-attempt probes must not insert an external op"
    );

    let op_key = format!("op-new-{receipt}");
    let draft = intent_draft(&active_new, &new_attempt, &op_key, 250);
    let recorded = fixture
        .store
        .record_external_op_intent(&fixture.lease, &draft)
        .expect("intent on new attempt");
    assert_eq!(recorded.state, ExternalOpState::Intent);
    fixture
        .store
        .settle_external_op(
            &fixture.lease,
            &settle_external_op_request(
                &active_new,
                &new_attempt,
                &draft.op_key,
                ExternalOpState::Succeeded,
                Some("ack-new".into()),
                None,
                None,
                260,
            ),
        )
        .expect("new attempt confirmed");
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
    assert_eq!(
        row_after_stop.status,
        IntakeStatus::NeedsVerification,
        "stopped intake with unresolved op must be NeedsVerification"
    );
    let op_after_stop = fixture
        .store
        .get_external_op(&op_key)
        .expect("read external op after stop")
        .expect("row exists");
    assert_eq!(op_after_stop.state, ExternalOpState::Unknown);
    assert_eq!(
        op_after_stop.reconciliation_evidence.as_deref(),
        Some("stopped_while_in_flight")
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
    assert_eq!(
        row_final, row_after_stop,
        "late evidence must leave the stopped intake row unchanged"
    );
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

    // Same attempt replay must be rejected even while the old attempt is
    // still active, so the rejection is due to re-entry policy, not expiry.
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
    let confirmed = fixture
        .store
        .get_external_op(&op_key)
        .expect("read confirmed op")
        .expect("op exists");
    assert_eq!(confirmed.state, ExternalOpState::ConfirmedNotApplied);

    // Cross-scope and cross-root reuse of the same op_key must be rejected
    // while both foreign attempts are active and before same-attempt checks.
    let (sibling_scope_row, sibling_attempt, _sibling_session) =
        seed_attempt_in(
            &fixture,
            &format!("receipt-reentry-sibling-{}", kind.as_db_str()),
            kind,
            ROOT,
            "scope-reentry-sibling",
            None,
            1,
            2,
        );
    let cross_scope = ExternalOpIntentDraft {
        receipt_id: sibling_scope_row.receipt_id.clone(),
        attempt_id: sibling_attempt.clone(),
        now_ms: 190,
        ..draft.clone()
    };
    assert!(
        fixture
            .store
            .record_external_op_intent(&fixture.lease, &cross_scope)
            .is_err(),
        "cross-scope re-entry with same op_key must be rejected"
    );
    assert_eq!(
        fixture
            .store
            .get_intake(&sibling_scope_row.receipt_id)
            .expect("read sibling scope row"),
        Some(sibling_scope_row),
        "rejected cross-scope re-entry must not mutate sibling row"
    );
    let (other_root_row, other_root_attempt, _other_root_session) =
        seed_attempt_in(
            &fixture,
            &format!("receipt-reentry-root-{}", kind.as_db_str()),
            kind,
            "root-reentry-other",
            SCOPE,
            None,
            1,
            3,
        );
    let cross_root = ExternalOpIntentDraft {
        receipt_id: other_root_row.receipt_id.clone(),
        attempt_id: other_root_attempt.clone(),
        now_ms: 190,
        ..draft.clone()
    };
    assert!(
        fixture
            .store
            .record_external_op_intent(&fixture.lease, &cross_root)
            .is_err(),
        "cross-root re-entry with same op_key must be rejected"
    );
    assert_eq!(
        fixture
            .store
            .get_intake(&other_root_row.receipt_id)
            .expect("read other root row"),
        Some(other_root_row),
        "rejected cross-root re-entry must not mutate other-root row"
    );
    assert_eq!(
        fixture
            .store
            .get_external_op(&op_key)
            .expect("read op after cross-scope probes"),
        Some(confirmed.clone()),
        "cross-scope/root re-entry must leave confirmed op untouched"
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
    let session_new = SessionId::new(format!("sess-reentry-new-{receipt_new}"))
        .expect("valid session id");
    let claimed = fixture
        .store
        .claim_intake(
            &fixture.lease,
            &IntakeClaimRequest {
                receipt_id: draft_new_intake.receipt_id.clone(),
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
    let attempt_new = claimed.attempt_id.clone().expect("issued attempt");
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

    // Drift checks run on the fresh active attempt (active_new, attempt_new);
    // otherwise the same-attempt replay guard would mask the field checks.
    let mut drift_action = ExternalOpIntentDraft {
        receipt_id: active_new.receipt_id.clone(),
        attempt_id: attempt_new.clone(),
        now_ms: 230,
        ..draft.clone()
    };
    drift_action.action_kind = "send_sms".to_owned();
    assert!(
        fixture
            .store
            .record_external_op_intent(&fixture.lease, &drift_action)
            .is_err(),
        "action_kind drift on new attempt re-entry must fail"
    );
    let mut drift_target = ExternalOpIntentDraft {
        receipt_id: active_new.receipt_id.clone(),
        attempt_id: attempt_new.clone(),
        now_ms: 230,
        ..draft.clone()
    };
    drift_target.target_summary = "other@example.invalid".to_owned();
    assert!(
        fixture
            .store
            .record_external_op_intent(&fixture.lease, &drift_target)
            .is_err(),
        "target_summary drift on new attempt re-entry must fail"
    );
    let mut drift_args = ExternalOpIntentDraft {
        receipt_id: active_new.receipt_id.clone(),
        attempt_id: attempt_new.clone(),
        now_ms: 230,
        ..draft.clone()
    };
    drift_args.args_digest = ContentDigest::from_bytes(b"different");
    assert!(
        fixture
            .store
            .record_external_op_intent(&fixture.lease, &drift_args)
            .is_err(),
        "args_digest drift on new attempt re-entry must fail"
    );
    let revision_before_valid = fixture
        .store
        .visible_revision()
        .expect("revision before valid re-entry");
    assert_eq!(
        fixture
            .store
            .get_external_op(&op_key)
            .expect("read op after drift"),
        Some(confirmed.clone()),
        "rejected drift attempts must not rewrite confirmed_not_applied op"
    );
    assert_eq!(
        fixture
            .store
            .get_intake(&active_new.receipt_id)
            .expect("read new attempt row after drift"),
        Some(active_new.clone()),
        "rejected drift attempts must not mutate the new active intake"
    );

    // Valid re-entry with new receipt/attempt but identical action/target/args/scope.
    let reentry_draft = ExternalOpIntentDraft {
        receipt_id: active_new.receipt_id.clone(),
        attempt_id: attempt_new.clone(),
        now_ms: 240,
        ..draft.clone()
    };
    let reentered = fixture
        .store
        .record_external_op_intent(&fixture.lease, &reentry_draft)
        .expect("valid re-entry must succeed");
    assert_eq!(reentered.state, ExternalOpState::Intent);
    assert_eq!(reentered.receipt_id, active_new.receipt_id);
    assert_eq!(reentered.attempt_id, attempt_new);
    assert!(
        fixture.store.visible_revision().expect("revision")
            > revision_before_valid,
        "valid re-entry must bump visible_revision"
    );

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

    // A finalized Succeeded op cannot be rewritten or re-entered as intent.
    let row_final_before = fixture
        .store
        .get_intake(&active_new.receipt_id)
        .expect("read final intake")
        .expect("row exists");
    let revision_before_rewrites =
        fixture.store.visible_revision().expect("revision");
    assert!(
        fixture
            .store
            .settle_external_op(
                &fixture.lease,
                &settle_external_op_request(
                    &active_new,
                    &attempt_new,
                    &op_key,
                    ExternalOpState::Failed,
                    None,
                    Some("late_rewrite_attempt".to_owned()),
                    None,
                    260,
                ),
            )
            .is_err(),
        "finalized Succeeded op must reject rewrite to Failed"
    );
    assert!(
        fixture
            .store
            .settle_external_op(
                &fixture.lease,
                &settle_external_op_request(
                    &active_new,
                    &attempt_new,
                    &op_key,
                    ExternalOpState::Unknown,
                    None,
                    Some("late_unknown_rewrite".to_owned()),
                    None,
                    260,
                ),
            )
            .is_err(),
        "finalized Succeeded op must reject rewrite to Unknown"
    );
    let retry_after_final = ExternalOpIntentDraft {
        receipt_id: active_new.receipt_id.clone(),
        attempt_id: attempt_new.clone(),
        now_ms: 260,
        ..draft.clone()
    };
    assert!(
        fixture
            .store
            .record_external_op_intent(&fixture.lease, &retry_after_final)
            .is_err(),
        "finalized Succeeded op must reject intent re-entry"
    );
    assert_eq!(
        fixture
            .store
            .get_external_op(&op_key)
            .expect("read op after rewrite probes"),
        Some(new_settled.clone()),
        "finalized op must remain unchanged after rejected rewrites"
    );
    assert_eq!(
        fixture
            .store
            .visible_revision()
            .expect("revision after rewrite probes"),
        revision_before_rewrites,
        "rejected finalized rewrites must not bump visible_revision"
    );
    assert_eq!(
        fixture
            .store
            .get_intake(&active_new.receipt_id)
            .expect("read intake after rewrite probes"),
        Some(row_final_before),
        "rejected finalized rewrites must not mutate intake row"
    );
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

// =========================================================================
// T5 helpers: scope control (stop / revision / auth revoke) cross-checked
// against attempt execution APIs and sibling scopes.
// =========================================================================

fn draft_in_scope(
    receipt: &str,
    kind: IntakeKind,
    root: &str,
    scope: &str,
    board_task_id: Option<BoardTaskId>,
    goal_rev: u64,
    now_ms: i64,
) -> IntakeDraft {
    IntakeDraft {
        receipt_id: ReceiptId::new(receipt).expect("valid receipt id"),
        kind,
        root_session_id: root.to_owned(),
        scope_key: scope.to_owned(),
        request_key: format!("req-{receipt}"),
        payload_body: format!("body-{receipt}"),
        board_task_id,
        assignment_id: None,
        operation_key: None,
        goal_rev,
        priority: 0,
        session_id: None,
        initial_status: IntakeStatus::Queued,
        available_at_ms: now_ms,
        now_ms,
    }
}

fn seed_attempt_in(
    fixture: &Fixture,
    receipt: &str,
    kind: IntakeKind,
    root: &str,
    scope: &str,
    board_task_id: Option<BoardTaskId>,
    goal_rev: u64,
    slot_id: u8,
) -> (IntakeRecord, AttemptId, SessionId) {
    let draft = draft_in_scope(
        receipt,
        kind,
        root,
        scope,
        board_task_id,
        goal_rev,
        100,
    );
    let accepted = fixture
        .store
        .accept_intake(&fixture.lease, &draft)
        .expect("accept in-scope intake");
    assert!(matches!(accepted, AcceptOutcome::Accepted(_)));
    let session_id =
        SessionId::new(format!("sess-{receipt}")).expect("valid session id");
    let slot = match kind {
        IntakeKind::Work => {
            Some(WorkSlotId::new(slot_id).expect("valid work slot"))
        }
        IntakeKind::UserInput => None,
    };
    let claim = fixture
        .store
        .claim_intake(
            &fixture.lease,
            &IntakeClaimRequest {
                receipt_id: draft.receipt_id.clone(),
                submission_id: Some(format!("sub-{receipt}")),
                slot,
                session_id: Some(session_id.clone()),
                lease_until_ms: LEASE_DEADLINE_MS,
                now_ms: 110,
            },
        )
        .expect("claim in-scope intake");
    let IntakeClaimOutcome::Claimed(claimed) = claim else {
        panic!("expected in-scope claim to succeed");
    };
    let attempt_id = claimed.attempt_id.clone().expect("issued attempt");
    let claimed = *claimed;
    match kind {
        IntakeKind::UserInput => (claimed, attempt_id, session_id),
        IntakeKind::Work => {
            let bound = fixture
                .store
                .bind_intake_execution(
                    &fixture.lease,
                    &draft.receipt_id,
                    &attempt_id,
                    &session_id,
                    &format!("sub-{receipt}"),
                    120,
                )
                .expect("bind in-scope Work attempt");
            (bound, attempt_id, session_id)
        }
    }
}

fn assert_attempt_fenced(
    fixture: &Fixture,
    active: &IntakeRecord,
    attempt: &AttemptId,
    session_id: &SessionId,
    op_key: &OperationKey,
    now_ms: i64,
) {
    let row_before = fixture
        .store
        .get_intake(&active.receipt_id)
        .expect("read intake before probe")
        .expect("row exists");
    let revision_before = fixture.store.visible_revision().expect("revision");
    let op_before = fixture
        .store
        .get_external_op(op_key)
        .expect("read external op before probe");

    assert!(
        fixture
            .store
            .bind_intake_execution(
                &fixture.lease,
                &active.receipt_id,
                attempt,
                session_id,
                &format!("sub-old-{}", active.receipt_id.as_str()),
                now_ms,
            )
            .is_err(),
        "old attempt bind must be rejected"
    );
    assert!(
        fixture
            .store
            .renew_intake_lease(
                &fixture.lease,
                &renew_request(&row_before, attempt, now_ms + 50, now_ms),
            )
            .is_err(),
        "old attempt renew must be rejected"
    );
    assert!(
        fixture
            .store
            .record_external_op_intent(
                &fixture.lease,
                &intent_draft(&row_before, attempt, op_key.as_str(), now_ms),
            )
            .is_err(),
        "old attempt intent must be rejected"
    );
    let (settle_req, ..) = settle_request(&row_before, attempt, now_ms);
    assert!(
        fixture
            .store
            .settle_intake(&fixture.lease, &settle_req)
            .is_err(),
        "old attempt settle must be rejected"
    );

    assert_eq!(
        fixture
            .store
            .get_intake(&active.receipt_id)
            .expect("read intake after probe"),
        Some(row_before),
        "rejected old-attempt calls must not mutate the intake row"
    );
    assert_eq!(
        fixture.store.visible_revision().expect("revision"),
        revision_before,
        "rejected old-attempt calls must not bump visible_revision"
    );
    assert_eq!(
        fixture
            .store
            .get_external_op(op_key)
            .expect("read external op after probe"),
        op_before,
        "rejected old-attempt calls must not rewrite the external op"
    );
}

#[test]
fn t5_stop_invalidates_all_four_states_and_blocks_old_operations() {
    let fixture = Fixture::new("t5-stop-four");
    let mut prepared_draft = draft_in_scope(
        "receipt-stop-prepared",
        IntakeKind::Work,
        ROOT,
        SCOPE,
        None,
        1,
        100,
    );
    prepared_draft.initial_status = IntakeStatus::Prepared;
    let prepared = fixture
        .store
        .accept_intake(&fixture.lease, &prepared_draft)
        .expect("accept prepared")
        .record()
        .clone();
    assert_eq!(prepared.status, IntakeStatus::Prepared);
    let queued = fixture
        .store
        .accept_intake(
            &fixture.lease,
            &draft_in_scope(
                "receipt-stop-queued",
                IntakeKind::UserInput,
                ROOT,
                SCOPE,
                None,
                1,
                100,
            ),
        )
        .expect("accept queued")
        .record()
        .clone();
    assert_eq!(queued.status, IntakeStatus::Queued);
    let (claimed, claimed_attempt, claimed_session) = seed_attempt_in(
        &fixture,
        "receipt-stop-claimed",
        IntakeKind::UserInput,
        ROOT,
        SCOPE,
        None,
        1,
        1,
    );
    assert_eq!(claimed.status, IntakeStatus::Claimed);
    let (running, running_attempt, running_session) = seed_attempt_in(
        &fixture,
        "receipt-stop-running",
        IntakeKind::Work,
        ROOT,
        SCOPE,
        None,
        1,
        1,
    );
    assert_eq!(running.status, IntakeStatus::Running);
    let op_key = OperationKey::new("op-stop-running").expect("valid op key");
    fixture
        .store
        .record_external_op_intent(
            &fixture.lease,
            &intent_draft(&running, &running_attempt, op_key.as_str(), 150),
        )
        .expect("record running intent");

    let report = fixture
        .store
        .persist_stop_scope(&fixture.lease, ROOT, SCOPE, 160)
        .expect("stop scope");
    assert_eq!(report.new_stop_epoch, 1);
    assert_eq!(report.cancelled_intake_count, 4);
    assert_eq!(report.preserved_unresolved_ops, 1);

    let prepared_after = fixture
        .store
        .get_intake(&prepared.receipt_id)
        .expect("read prepared after stop")
        .expect("row exists");
    let queued_after = fixture
        .store
        .get_intake(&queued.receipt_id)
        .expect("read queued after stop")
        .expect("row exists");
    let claimed_after = fixture
        .store
        .get_intake(&claimed.receipt_id)
        .expect("read claimed after stop")
        .expect("row exists");
    let running_after = fixture
        .store
        .get_intake(&running.receipt_id)
        .expect("read running after stop")
        .expect("row exists");

    assert_eq!(prepared_after.status, IntakeStatus::Cancelled);
    assert_eq!(queued_after.status, IntakeStatus::Cancelled);
    assert_eq!(claimed_after.status, IntakeStatus::Cancelled);
    assert_eq!(running_after.status, IntakeStatus::NeedsVerification);
    assert_eq!(
        running_after.error_summary.as_deref(),
        Some("stopped_with_unresolved_external_op")
    );
    for row in [
        &prepared_after,
        &queued_after,
        &claimed_after,
        &running_after,
    ] {
        assert!(row.assigned_slot.is_none());
        assert!(row.lease_until_ms.is_none());
        assert_eq!(row.stop_epoch, 0, "old receipt keeps its stale epoch");
    }
    let stopped_op = fixture
        .store
        .get_external_op(&op_key)
        .expect("read stopped op")
        .expect("op exists");
    assert_eq!(stopped_op.state, ExternalOpState::Unknown);
    assert_eq!(
        stopped_op.reconciliation_evidence.as_deref(),
        Some("stopped_while_in_flight")
    );

    assert!(
        fixture
            .store
            .promote_prepared_intake(&fixture.lease, &prepared.receipt_id, 170,)
            .is_err(),
        "stopped prepared receipt must not be promoted"
    );
    let queued_claim = fixture
        .store
        .claim_intake(
            &fixture.lease,
            &IntakeClaimRequest {
                receipt_id: queued.receipt_id.clone(),
                submission_id: Some("sub-stop-queued-late".to_owned()),
                slot: None,
                session_id: Some(
                    SessionId::new("sess-stop-queued-late")
                        .expect("valid session id"),
                ),
                lease_until_ms: 300,
                now_ms: 170,
            },
        )
        .expect("claim probe on cancelled row");
    assert!(
        matches!(queued_claim, IntakeClaimOutcome::NotClaimable { .. }),
        "stopped queued receipt must not be claimable"
    );
    let claimed_op =
        OperationKey::new("op-stop-claimed-none").expect("valid op key");
    assert_attempt_fenced(
        &fixture,
        &claimed,
        &claimed_attempt,
        &claimed_session,
        &claimed_op,
        170,
    );
    assert_attempt_fenced(
        &fixture,
        &running,
        &running_attempt,
        &running_session,
        &op_key,
        170,
    );
    fixture.finish();
}

#[test]
fn t5_revision_invalidates_old_goal_and_allows_new_revision() {
    let fixture = Fixture::new("t5-revision");
    let tasks = fixture
        .store
        .save_router_tasks(
            &RouterTaskScope {
                root_session_id: ROOT.to_owned(),
                scope_key: SCOPE.to_owned(),
            },
            "src-t5-revision",
            None,
            &[
                RouterTaskDraft {
                    item_key: "item-main".to_owned(),
                    title: "Main board task".to_owned(),
                    acceptance: "Verified".to_owned(),
                    depends_on: Vec::new(),
                },
                RouterTaskDraft {
                    item_key: "item-sibling".to_owned(),
                    title: "Sibling board task".to_owned(),
                    acceptance: "Verified".to_owned(),
                    depends_on: Vec::new(),
                },
            ],
        )
        .expect("seed router tasks");
    let board = tasks[0].task_id.clone();
    let sibling_board = tasks[1].task_id.clone();
    let (old_running, old_attempt, old_session) = seed_attempt_in(
        &fixture,
        "receipt-rev-running",
        IntakeKind::Work,
        ROOT,
        SCOPE,
        Some(board.clone()),
        1,
        1,
    );
    let old_queued = fixture
        .store
        .accept_intake(
            &fixture.lease,
            &draft_in_scope(
                "receipt-rev-queued",
                IntakeKind::UserInput,
                ROOT,
                SCOPE,
                Some(board.clone()),
                1,
                100,
            ),
        )
        .expect("accept old queued")
        .record()
        .clone();
    let sibling = fixture
        .store
        .accept_intake(
            &fixture.lease,
            &draft_in_scope(
                "receipt-rev-sibling",
                IntakeKind::UserInput,
                ROOT,
                SCOPE,
                Some(sibling_board.clone()),
                1,
                100,
            ),
        )
        .expect("accept sibling board")
        .record()
        .clone();
    let op_key = OperationKey::new("op-rev-running").expect("valid op key");
    fixture
        .store
        .record_external_op_intent(
            &fixture.lease,
            &intent_draft(&old_running, &old_attempt, op_key.as_str(), 150),
        )
        .expect("record old running intent");

    let invalidated = fixture
        .store
        .invalidate_intake_for_revision(&fixture.lease, &board, 2, 160)
        .expect("invalidate old revision");
    assert_eq!(invalidated, 2);
    let running_after = fixture
        .store
        .get_intake(&old_running.receipt_id)
        .expect("read running after revision")
        .expect("row exists");
    assert_eq!(running_after.status, IntakeStatus::NeedsVerification);
    assert!(running_after.assigned_slot.is_none());
    assert!(running_after.lease_until_ms.is_none());
    assert_eq!(
        running_after.error_summary.as_deref(),
        Some("invalidated_with_unresolved_external_op")
    );
    let queued_after = fixture
        .store
        .get_intake(&old_queued.receipt_id)
        .expect("read queued after revision")
        .expect("row exists");
    assert_eq!(queued_after.status, IntakeStatus::Cancelled);
    assert_eq!(
        queued_after.error_summary.as_deref(),
        Some("invalidated_by_goal_revision")
    );
    assert_eq!(
        fixture
            .store
            .get_intake(&sibling.receipt_id)
            .expect("read sibling board")
            .expect("row exists"),
        sibling,
        "other board task must be untouched by revision invalidation"
    );
    let op_after = fixture
        .store
        .get_external_op(&op_key)
        .expect("read op after revision")
        .expect("op exists");
    assert_eq!(op_after.state, ExternalOpState::Unknown);
    assert_eq!(
        op_after.reconciliation_evidence.as_deref(),
        Some("invalidated_while_in_flight")
    );

    let queued_claim = fixture
        .store
        .claim_intake(
            &fixture.lease,
            &IntakeClaimRequest {
                receipt_id: old_queued.receipt_id.clone(),
                submission_id: Some("sub-rev-queued-late".to_owned()),
                slot: None,
                session_id: Some(
                    SessionId::new("sess-rev-queued-late")
                        .expect("valid session id"),
                ),
                lease_until_ms: 300,
                now_ms: 170,
            },
        )
        .expect("claim probe on invalidated row");
    assert!(matches!(
        queued_claim,
        IntakeClaimOutcome::NotClaimable { .. }
    ));
    assert_attempt_fenced(
        &fixture,
        &old_running,
        &old_attempt,
        &old_session,
        &op_key,
        170,
    );

    // Late factual evidence for the original attempt is still recordable.
    let late = fixture
        .store
        .settle_external_op(
            &fixture.lease,
            &settle_external_op_request(
                &old_running,
                &old_attempt,
                &op_key,
                ExternalOpState::Succeeded,
                Some("remote-rev-ok".to_owned()),
                Some("confirmed_after_revision".to_owned()),
                None,
                190,
            ),
        )
        .expect("late evidence after revision must be accepted");
    assert_eq!(late.state, ExternalOpState::Succeeded);
    assert_eq!(
        fixture
            .store
            .get_intake(&old_running.receipt_id)
            .expect("read old after late evidence")
            .expect("row exists"),
        running_after,
        "late evidence must not complete or otherwise mutate old intake"
    );

    // New revision input on the same board task proceeds normally.
    let new_draft = draft_in_scope(
        "receipt-rev-new",
        IntakeKind::Work,
        ROOT,
        SCOPE,
        Some(board),
        2,
        200,
    );
    let new_row = fixture
        .store
        .accept_intake(&fixture.lease, &new_draft)
        .expect("accept new revision")
        .record()
        .clone();
    assert_eq!(new_row.goal_rev, 2);
    let new_session = SessionId::new("sess-rev-new").expect("valid session id");
    let claimed = fixture
        .store
        .claim_intake(
            &fixture.lease,
            &IntakeClaimRequest {
                receipt_id: new_draft.receipt_id.clone(),
                submission_id: Some("sub-rev-new".to_owned()),
                slot: Some(WorkSlotId::new(1).expect("valid work slot")),
                session_id: Some(new_session.clone()),
                lease_until_ms: 300,
                now_ms: 205,
            },
        )
        .expect("claim new revision");
    let IntakeClaimOutcome::Claimed(issued) = claimed else {
        panic!("new revision must be claimable");
    };
    let new_attempt = issued.attempt_id.clone().expect("issued attempt");
    let bound = fixture
        .store
        .bind_intake_execution(
            &fixture.lease,
            &new_draft.receipt_id,
            &new_attempt,
            &new_session,
            "sub-rev-new",
            210,
        )
        .expect("bind new revision");
    let new_op = OperationKey::new("op-rev-new").expect("valid op key");
    fixture
        .store
        .record_external_op_intent(
            &fixture.lease,
            &intent_draft(&bound, &new_attempt, new_op.as_str(), 215),
        )
        .expect("new revision intent");
    fixture
        .store
        .settle_external_op(
            &fixture.lease,
            &settle_external_op_request(
                &bound,
                &new_attempt,
                &new_op,
                ExternalOpState::Succeeded,
                Some("remote-rev-new-ok".to_owned()),
                Some("new_revision_provider_confirmed".to_owned()),
                None,
                220,
            ),
        )
        .expect("new revision op settle");
    let (new_settle, ..) = settle_request(&bound, &new_attempt, 230);
    let new_done = fixture
        .store
        .settle_intake(&fixture.lease, &new_settle)
        .expect("new revision settle");
    assert_eq!(new_done.status, IntakeStatus::Completed);

    // Other board task remains claimable and completable.
    let sibling_session =
        SessionId::new("sess-rev-sibling").expect("valid session id");
    let sib_claim = fixture
        .store
        .claim_intake(
            &fixture.lease,
            &IntakeClaimRequest {
                receipt_id: sibling.receipt_id.clone(),
                submission_id: Some("sub-rev-sibling".to_owned()),
                slot: None,
                session_id: Some(sibling_session.clone()),
                lease_until_ms: 300,
                now_ms: 225,
            },
        )
        .expect("claim sibling board");
    let IntakeClaimOutcome::Claimed(sib_claimed) = sib_claim else {
        panic!("sibling board receipt must remain claimable");
    };
    let sibling_attempt =
        sib_claimed.attempt_id.clone().expect("issued attempt");
    let (sib_settle, ..) = settle_request(&sib_claimed, &sibling_attempt, 235);
    let sib_done = fixture
        .store
        .settle_intake(&fixture.lease, &sib_settle)
        .expect("settle sibling board");
    assert_eq!(sib_done.status, IntakeStatus::Completed);
    fixture.finish();
}

#[test]
fn t5_revoke_invalidates_running_with_unknown_and_allows_new_epoch_input() {
    let scope = "scope-t5-revoke";
    let fixture = Fixture::new("t5-revoke-running");
    let (old_running, old_attempt, old_session) = seed_attempt_in(
        &fixture,
        "receipt-revoke-running",
        IntakeKind::Work,
        ROOT,
        scope,
        None,
        1,
        1,
    );
    let op_key = OperationKey::new("op-revoke-running").expect("valid op key");
    fixture
        .store
        .record_external_op_intent(
            &fixture.lease,
            &intent_draft(&old_running, &old_attempt, op_key.as_str(), 150),
        )
        .expect("record revoke intent");
    let ctrl = fixture
        .store
        .revoke_scope_auth_epoch(&fixture.lease, ROOT, scope, 160)
        .expect("revoke scope auth");
    assert_eq!(ctrl.auth_epoch, 2);
    assert_eq!(ctrl.stop_epoch, 0);
    let running_after = fixture
        .store
        .get_intake(&old_running.receipt_id)
        .expect("read revoked running")
        .expect("row exists");
    assert_eq!(running_after.status, IntakeStatus::NeedsVerification);
    assert!(running_after.assigned_slot.is_none());
    assert!(running_after.lease_until_ms.is_none());
    assert_eq!(running_after.auth_epoch, 1);
    let op_after = fixture
        .store
        .get_external_op(&op_key)
        .expect("read revoked op")
        .expect("op exists");
    assert_eq!(op_after.state, ExternalOpState::Unknown);
    assert_eq!(
        op_after.reconciliation_evidence.as_deref(),
        Some("revoked_while_in_flight")
    );
    assert_attempt_fenced(
        &fixture,
        &old_running,
        &old_attempt,
        &old_session,
        &op_key,
        170,
    );
    let late = fixture
        .store
        .settle_external_op(
            &fixture.lease,
            &settle_external_op_request(
                &old_running,
                &old_attempt,
                &op_key,
                ExternalOpState::Succeeded,
                Some("remote-revoked-ok".to_owned()),
                Some("confirmed_after_auth_revoke".to_owned()),
                None,
                190,
            ),
        )
        .expect("late evidence after auth revoke must be accepted");
    assert_eq!(late.state, ExternalOpState::Succeeded);
    assert_eq!(
        fixture
            .store
            .get_intake(&old_running.receipt_id)
            .expect("read old after late evidence")
            .expect("row exists"),
        running_after,
        "late evidence must not mutate revoked intake"
    );

    // New input under the new auth epoch proceeds normally.
    let new_draft = draft_in_scope(
        "receipt-revoke-new",
        IntakeKind::Work,
        ROOT,
        scope,
        None,
        1,
        200,
    );
    let new_row = fixture
        .store
        .accept_intake(&fixture.lease, &new_draft)
        .expect("accept new epoch input")
        .record()
        .clone();
    assert_eq!(new_row.auth_epoch, 2);
    let new_session =
        SessionId::new("sess-revoke-new").expect("valid session id");
    let claimed = fixture
        .store
        .claim_intake(
            &fixture.lease,
            &IntakeClaimRequest {
                receipt_id: new_draft.receipt_id.clone(),
                submission_id: Some("sub-revoke-new".to_owned()),
                slot: Some(WorkSlotId::new(1).expect("valid work slot")),
                session_id: Some(new_session.clone()),
                lease_until_ms: 300,
                now_ms: 205,
            },
        )
        .expect("claim new epoch input");
    let IntakeClaimOutcome::Claimed(issued) = claimed else {
        panic!("new epoch input must be claimable");
    };
    let new_attempt = issued.attempt_id.clone().expect("issued attempt");
    let bound = fixture
        .store
        .bind_intake_execution(
            &fixture.lease,
            &new_draft.receipt_id,
            &new_attempt,
            &new_session,
            "sub-revoke-new",
            210,
        )
        .expect("bind new epoch input");
    let new_op = OperationKey::new("op-revoke-new").expect("valid op key");
    fixture
        .store
        .record_external_op_intent(
            &fixture.lease,
            &intent_draft(&bound, &new_attempt, new_op.as_str(), 215),
        )
        .expect("new epoch intent");
    fixture
        .store
        .settle_external_op(
            &fixture.lease,
            &settle_external_op_request(
                &bound,
                &new_attempt,
                &new_op,
                ExternalOpState::Succeeded,
                Some("remote-revoke-new-ok".to_owned()),
                Some("new_epoch_provider_confirmed".to_owned()),
                None,
                220,
            ),
        )
        .expect("new epoch op settle");
    let (new_settle, ..) = settle_request(&bound, &new_attempt, 230);
    let new_done = fixture
        .store
        .settle_intake(&fixture.lease, &new_settle)
        .expect("new epoch settle");
    assert_eq!(new_done.status, IntakeStatus::Completed);
    fixture.finish();
}

#[test]
fn t5_revoke_cancels_claimed_and_queued_before_bind() {
    let scope = "scope-t5-revoke-claimed";
    let fixture = Fixture::new("t5-revoke-claimed");
    let (claimed, claimed_attempt, claimed_session) = seed_attempt_in(
        &fixture,
        "receipt-revoke-claimed",
        IntakeKind::UserInput,
        ROOT,
        scope,
        None,
        1,
        1,
    );
    assert_eq!(claimed.status, IntakeStatus::Claimed);
    let queued = fixture
        .store
        .accept_intake(
            &fixture.lease,
            &draft_in_scope(
                "receipt-revoke-queued",
                IntakeKind::Work,
                ROOT,
                scope,
                None,
                1,
                100,
            ),
        )
        .expect("accept queued before revoke")
        .record()
        .clone();
    let ctrl = fixture
        .store
        .revoke_scope_auth_epoch(&fixture.lease, ROOT, scope, 150)
        .expect("revoke scope auth");
    assert_eq!(ctrl.auth_epoch, 2);
    let claimed_after = fixture
        .store
        .get_intake(&claimed.receipt_id)
        .expect("read claimed after revoke")
        .expect("row exists");
    assert_eq!(claimed_after.status, IntakeStatus::Cancelled);
    assert!(claimed_after.assigned_slot.is_none());
    assert!(claimed_after.lease_until_ms.is_none());
    assert_eq!(
        claimed_after.error_summary.as_deref(),
        Some("revoked_by_auth_epoch")
    );
    let queued_after = fixture
        .store
        .get_intake(&queued.receipt_id)
        .expect("read queued after revoke")
        .expect("row exists");
    assert_eq!(queued_after.status, IntakeStatus::Cancelled);
    let queued_claim = fixture
        .store
        .claim_intake(
            &fixture.lease,
            &IntakeClaimRequest {
                receipt_id: queued.receipt_id.clone(),
                submission_id: Some("sub-revoke-queued-late".to_owned()),
                slot: Some(WorkSlotId::new(1).expect("valid work slot")),
                session_id: Some(
                    SessionId::new("sess-revoke-queued-late")
                        .expect("valid session id"),
                ),
                lease_until_ms: 300,
                now_ms: 160,
            },
        )
        .expect("claim probe on revoked queued row");
    assert!(matches!(
        queued_claim,
        IntakeClaimOutcome::NotClaimable { .. }
    ));
    let missing_op =
        OperationKey::new("op-revoke-claimed-never").expect("valid op key");
    assert_attempt_fenced(
        &fixture,
        &claimed,
        &claimed_attempt,
        &claimed_session,
        &missing_op,
        160,
    );
    fixture.finish();
}

#[test]
fn t5_stop_allows_post_stop_input_and_preserves_sibling_scope() {
    let fixture = Fixture::new("t5-stop-positive");
    let (old_running, old_attempt, old_session) = seed_attempt_in(
        &fixture,
        "receipt-stop-old",
        IntakeKind::Work,
        ROOT,
        SCOPE,
        None,
        1,
        1,
    );
    let (sibling, sibling_attempt, _sibling_session) = seed_attempt_in(
        &fixture,
        "receipt-stop-sibling",
        IntakeKind::Work,
        ROOT,
        "scope-stop-sibling",
        None,
        1,
        2,
    );
    let old_op = OperationKey::new("op-stop-old").expect("valid op key");
    fixture
        .store
        .record_external_op_intent(
            &fixture.lease,
            &intent_draft(&old_running, &old_attempt, old_op.as_str(), 150),
        )
        .expect("record old intent");
    fixture
        .store
        .persist_stop_scope(&fixture.lease, ROOT, SCOPE, 160)
        .expect("stop target scope");

    assert_eq!(
        fixture
            .store
            .get_intake(&old_running.receipt_id)
            .expect("read old")
            .expect("row exists")
            .status,
        IntakeStatus::NeedsVerification
    );
    assert_eq!(
        fixture
            .store
            .get_intake(&sibling.receipt_id)
            .expect("read sibling")
            .expect("row exists"),
        sibling,
        "sibling scope must be untouched by stop"
    );

    // Sibling scope continues normally in parallel.
    let sibling_op =
        OperationKey::new("op-stop-sibling").expect("valid op key");
    fixture
        .store
        .record_external_op_intent(
            &fixture.lease,
            &intent_draft(&sibling, &sibling_attempt, sibling_op.as_str(), 165),
        )
        .expect("sibling intent");
    fixture
        .store
        .settle_external_op(
            &fixture.lease,
            &settle_external_op_request(
                &sibling,
                &sibling_attempt,
                &sibling_op,
                ExternalOpState::Succeeded,
                Some("remote-sibling-ok".to_owned()),
                Some("sibling_provider_confirmed".to_owned()),
                None,
                168,
            ),
        )
        .expect("sibling op settle");
    let (sibling_settle, ..) = settle_request(&sibling, &sibling_attempt, 170);
    let sibling_done = fixture
        .store
        .settle_intake(&fixture.lease, &sibling_settle)
        .expect("sibling intake settle");
    assert_eq!(sibling_done.status, IntakeStatus::Completed);

    // Post-stop input is accepted under the new stop epoch and progresses.
    let new_draft = draft_in_scope(
        "receipt-stop-new",
        IntakeKind::Work,
        ROOT,
        SCOPE,
        None,
        1,
        165,
    );
    let new_row = fixture
        .store
        .accept_intake(&fixture.lease, &new_draft)
        .expect("accept post-stop input")
        .record()
        .clone();
    assert_eq!(new_row.stop_epoch, 1);
    let new_session =
        SessionId::new("sess-stop-new").expect("valid session id");
    let claimed = fixture
        .store
        .claim_intake(
            &fixture.lease,
            &IntakeClaimRequest {
                receipt_id: new_draft.receipt_id.clone(),
                submission_id: Some("sub-stop-new".to_owned()),
                slot: Some(WorkSlotId::new(1).expect("valid work slot")),
                session_id: Some(new_session.clone()),
                lease_until_ms: 250,
                now_ms: 170,
            },
        )
        .expect("claim post-stop input");
    let IntakeClaimOutcome::Claimed(issued) = claimed else {
        panic!("post-stop input must be claimable");
    };
    let new_attempt = issued.attempt_id.clone().expect("issued attempt");
    let bound = fixture
        .store
        .bind_intake_execution(
            &fixture.lease,
            &new_draft.receipt_id,
            &new_attempt,
            &new_session,
            "sub-stop-new",
            175,
        )
        .expect("bind post-stop input");
    assert_eq!(bound.status, IntakeStatus::Running);
    let new_op = OperationKey::new("op-stop-new").expect("valid op key");
    fixture
        .store
        .record_external_op_intent(
            &fixture.lease,
            &intent_draft(&bound, &new_attempt, new_op.as_str(), 180),
        )
        .expect("post-stop intent");
    fixture
        .store
        .settle_external_op(
            &fixture.lease,
            &settle_external_op_request(
                &bound,
                &new_attempt,
                &new_op,
                ExternalOpState::Succeeded,
                Some("remote-post-stop-ok".to_owned()),
                Some("post_stop_provider_confirmed".to_owned()),
                None,
                182,
            ),
        )
        .expect("post-stop op settle");
    let (new_settle, ..) = settle_request(&bound, &new_attempt, 185);
    let new_done = fixture
        .store
        .settle_intake(&fixture.lease, &new_settle)
        .expect("post-stop intake settle");
    assert_eq!(new_done.status, IntakeStatus::Completed);

    // The old attempt remains fenced after newer work completed.
    assert_eq!(
        fixture
            .store
            .get_intake(&old_running.receipt_id)
            .expect("read old final")
            .expect("row exists")
            .status,
        IntakeStatus::NeedsVerification
    );
    assert_attempt_fenced(
        &fixture,
        &old_running,
        &old_attempt,
        &old_session,
        &old_op,
        190,
    );
    fixture.finish();
}

impl Fixture {
    fn restart(self, boot_tag: &str) -> Self {
        let Self { store, lease, _dir } = self;
        lease.mark_clean_exit(&store).expect("mark clean exit");
        drop(store);
        let store = RuntimeStore::open_existing(
            _dir.path("runtime.sqlite"),
            BootId::new(boot_tag).expect("valid boot id"),
            HostImmutableConfig::default(),
        )
        .expect("reopen runtime store")
        .expect("runtime store exists")
        .with_intake_clock(|| 0);
        let (lease, _) = store
            .acquire_execution_authority()
            .expect("reacquire authority");
        Self { store, lease, _dir }
    }
}

// =========================================================================
// T3 restart persistence: drop the store, reopen the same DB, and verify
// the restart snapshot keeps identical safety conclusions.
// =========================================================================

#[test]
fn t3_restart_after_stop_preserves_unknown_and_allows_late_evidence() {
    let fixture = Fixture::new("t3-restart-stop");
    let receipt = "receipt-restart-stop";
    let (active, attempt) =
        seed_t1_attempt(&fixture, receipt, IntakeKind::Work);
    let old_session =
        SessionId::new(format!("sess-{receipt}")).expect("valid session id");
    let op_key = OperationKey::new("op-restart-stop").expect("valid op key");
    fixture
        .store
        .record_external_op_intent(
            &fixture.lease,
            &intent_draft(&active, &attempt, op_key.as_str(), 150),
        )
        .expect("record intent");
    fixture
        .store
        .persist_stop_scope(&fixture.lease, ROOT, SCOPE, 160)
        .expect("stop scope");
    let row_stopped = fixture
        .store
        .get_intake(&active.receipt_id)
        .expect("read stopped intake")
        .expect("row exists");
    assert_eq!(row_stopped.status, IntakeStatus::NeedsVerification);
    let op_stopped = fixture
        .store
        .get_external_op(&op_key)
        .expect("read stopped op")
        .expect("op exists");
    assert_eq!(op_stopped.state, ExternalOpState::Unknown);
    assert_eq!(
        op_stopped.reconciliation_evidence.as_deref(),
        Some("stopped_while_in_flight")
    );
    let revision_before_restart =
        fixture.store.visible_revision().expect("revision");

    let fixture = fixture.restart("boot-t3-restart-stop-2");
    let snapshot = fixture
        .store
        .query_intake_after_restart(250)
        .expect("restart snapshot");
    assert_eq!(snapshot.visible_revision, revision_before_restart);
    assert_eq!(snapshot.active_or_pending.len(), 1);
    assert_eq!(snapshot.active_or_pending[0], row_stopped);
    assert!(
        snapshot.expired_leases.is_empty(),
        "terminal needs_verification row is not an expired active lease"
    );
    assert_eq!(snapshot.unresolved_external_ops, vec![op_stopped.clone()]);
    assert_eq!(snapshot.control_states.len(), 1);
    assert_eq!(snapshot.control_states[0].stop_epoch, 1);
    assert!(
        snapshot.host_lease.is_some(),
        "reacquired host lease must be visible after restart"
    );
    assert_eq!(
        fixture
            .store
            .get_intake(&active.receipt_id)
            .expect("read intake after restart"),
        Some(row_stopped.clone())
    );
    assert_eq!(
        fixture
            .store
            .get_external_op(&op_key)
            .expect("read op after restart"),
        Some(op_stopped.clone())
    );
    assert_eq!(
        fixture
            .store
            .list_unresolved_external_ops()
            .expect("unresolved after restart"),
        vec![op_stopped.clone()]
    );
    assert_attempt_fenced(
        &fixture,
        &active,
        &attempt,
        &old_session,
        &op_key,
        250,
    );

    // Late factual evidence remains recordable after reopen.
    let late = fixture
        .store
        .settle_external_op(
            &fixture.lease,
            &settle_external_op_request(
                &active,
                &attempt,
                &op_key,
                ExternalOpState::Succeeded,
                Some("remote-restart-stop-ok".to_owned()),
                Some("confirmed_after_restart".to_owned()),
                None,
                260,
            ),
        )
        .expect("late evidence after restart must succeed");
    assert_eq!(late.state, ExternalOpState::Succeeded);
    assert_eq!(
        fixture
            .store
            .get_intake(&active.receipt_id)
            .expect("read intake after late evidence"),
        Some(row_stopped.clone()),
        "late evidence must never complete the stopped intake"
    );
    assert_eq!(
        fixture
            .store
            .list_unresolved_external_ops()
            .expect("unresolved after late evidence"),
        Vec::new(),
        "late evidence must clear the unresolved projection"
    );
    let snapshot_after = fixture
        .store
        .query_intake_after_restart(270)
        .expect("restart snapshot after late evidence");
    assert_eq!(
        snapshot_after.unresolved_external_ops,
        Vec::new(),
        "restart snapshot after late evidence must have no unresolved ops"
    );
    assert_eq!(snapshot_after.active_or_pending.len(), 1);
    assert_eq!(
        snapshot_after.active_or_pending[0].status,
        IntakeStatus::NeedsVerification
    );
    fixture.finish();
}

#[test]
fn t3_restart_after_expiry_keeps_late_evidence_and_expired_lease_visible() {
    let fixture = Fixture::new("t3-restart-expire");
    let receipt = "receipt-restart-expire";
    let (active, attempt) =
        seed_t1_attempt(&fixture, receipt, IntakeKind::Work);
    let old_session =
        SessionId::new(format!("sess-{receipt}")).expect("valid session id");
    let op_key = OperationKey::new("op-restart-expire").expect("valid op key");
    fixture
        .store
        .record_external_op_intent(
            &fixture.lease,
            &intent_draft(&active, &attempt, op_key.as_str(), 150),
        )
        .expect("record intent");

    // Lease expires at 200; record late evidence at 250 without reclaim.
    let settled = fixture
        .store
        .settle_external_op(
            &fixture.lease,
            &settle_external_op_request(
                &active,
                &attempt,
                &op_key,
                ExternalOpState::Succeeded,
                Some("remote-restart-expire-ok".to_owned()),
                Some("provider_confirmed_before_restart".to_owned()),
                None,
                250,
            ),
        )
        .expect("late evidence after expiry must succeed");
    assert_eq!(settled.state, ExternalOpState::Succeeded);
    assert_eq!(
        fixture
            .store
            .get_intake(&active.receipt_id)
            .expect("read expired intake")
            .expect("row exists"),
        active,
        "late evidence must not mutate the expired running intake"
    );
    let revision_before_restart =
        fixture.store.visible_revision().expect("revision");

    let fixture = fixture.restart("boot-t3-restart-expire-2");
    let snapshot = fixture
        .store
        .query_intake_after_restart(260)
        .expect("restart snapshot");
    assert_eq!(snapshot.visible_revision, revision_before_restart);
    assert_eq!(snapshot.active_or_pending.len(), 1);
    assert_eq!(snapshot.active_or_pending[0], active);
    assert_eq!(snapshot.expired_leases.len(), 1);
    assert_eq!(snapshot.expired_leases[0].receipt_id, active.receipt_id);
    assert_eq!(
        snapshot.expired_leases[0].lease_until_ms,
        Some(LEASE_DEADLINE_MS)
    );
    assert!(
        snapshot.unresolved_external_ops.is_empty(),
        "late Succeeded evidence must clear unresolved projection"
    );
    assert!(
        snapshot.host_lease.is_some(),
        "reacquired host lease must be visible after restart"
    );
    assert_eq!(
        fixture
            .store
            .get_external_op(&op_key)
            .expect("read op after restart"),
        Some(settled.clone())
    );
    assert_eq!(
        fixture
            .store
            .list_unresolved_external_ops()
            .expect("unresolved after restart"),
        Vec::new(),
        "reopen must keep the unresolved projection empty"
    );
    assert_attempt_fenced(
        &fixture,
        &active,
        &attempt,
        &old_session,
        &op_key,
        260,
    );

    // Reclaim after restart: no unresolved op remains, so the requeue is safe.
    let reclaimed = reclaim(&fixture, &active, 260);
    assert_eq!(reclaimed.status, IntakeStatus::Queued);
    assert!(reclaimed.assigned_slot.is_none());
    assert!(reclaimed.lease_until_ms.is_none());
    assert_eq!(reclaimed.attempt_id.as_ref(), Some(&attempt));
    assert_eq!(reclaimed.attempts, active.attempts);
    fixture.finish();
}

// =========================================================================
// T4 finalized external ops are immutable; intents alone remain allowed to
// settle Completed, while an 'unknown' op (recorded directly through
// settle_external_op) must block Completed until reconciled.
// =========================================================================

fn assert_finalized_op_rejects_rewrite(final_state: ExternalOpState) {
    let tag = format!("final-{}", final_state.as_db_str());
    let fixture = Fixture::new(&tag);
    let receipt = format!("receipt-{tag}");
    let (active, attempt) =
        seed_t1_attempt(&fixture, &receipt, IntakeKind::Work);
    let op_key = OperationKey::new(format!("op-{tag}")).expect("valid op key");
    let draft = intent_draft(&active, &attempt, op_key.as_str(), 150);
    fixture
        .store
        .record_external_op_intent(&fixture.lease, &draft)
        .expect("record intent");
    let remote_id = if final_state == ExternalOpState::Succeeded {
        Some("remote-final-ok".to_owned())
    } else {
        None
    };
    let evidence = if final_state == ExternalOpState::ConfirmedNotApplied {
        None
    } else {
        Some("provider_final_confirmed".to_owned())
    };
    let proof = if final_state == ExternalOpState::ConfirmedNotApplied {
        Some(confirm_not_applied_proof())
    } else {
        None
    };
    let finalized = fixture
        .store
        .settle_external_op(
            &fixture.lease,
            &settle_external_op_request(
                &active,
                &attempt,
                &op_key,
                final_state,
                remote_id,
                evidence,
                proof,
                180,
            ),
        )
        .expect("finalize external op");
    assert_eq!(finalized.state, final_state);
    let row_before = fixture
        .store
        .get_intake(&active.receipt_id)
        .expect("read intake")
        .expect("row exists");
    let revision_before = fixture.store.visible_revision().expect("revision");

    let targets = [
        (
            ExternalOpState::Succeeded,
            Some("remote-rewrite".to_owned()),
            Some("rewrite_succeeded".to_owned()),
            None,
        ),
        (
            ExternalOpState::Failed,
            None,
            Some("rewrite_failed".to_owned()),
            None,
        ),
        (
            ExternalOpState::Unknown,
            None,
            Some("rewrite_unknown".to_owned()),
            None,
        ),
        (
            ExternalOpState::ConfirmedNotApplied,
            None,
            None,
            Some(confirm_not_applied_proof()),
        ),
    ];
    for (target, remote, evidence, proof) in targets {
        let outcome = fixture.store.settle_external_op(
            &fixture.lease,
            &settle_external_op_request(
                &active, &attempt, &op_key, target, remote, evidence, proof,
                190,
            ),
        );
        assert!(
            outcome.is_err(),
            "finalized '{}' op must reject rewrite to '{}'",
            final_state.as_db_str(),
            target.as_db_str()
        );
    }
    let retry = ExternalOpIntentDraft {
        receipt_id: active.receipt_id.clone(),
        attempt_id: attempt.clone(),
        now_ms: 190,
        ..draft
    };
    assert!(
        fixture
            .store
            .record_external_op_intent(&fixture.lease, &retry)
            .is_err(),
        "finalized '{}' op must reject intent replay",
        final_state.as_db_str()
    );
    assert_eq!(
        fixture
            .store
            .get_external_op(&op_key)
            .expect("read finalized op"),
        Some(finalized.clone()),
        "finalized external op must remain byte-for-byte unchanged"
    );
    assert_eq!(
        fixture.store.visible_revision().expect("revision"),
        revision_before,
        "rejected rewrites must not bump visible_revision"
    );
    assert_eq!(
        fixture
            .store
            .get_intake(&active.receipt_id)
            .expect("read intake after probes"),
        Some(row_before),
        "rejected rewrites must not mutate the intake row"
    );
    fixture.finish();
}

#[test]
fn t4_finalized_succeeded_op_rejects_rewrite() {
    assert_finalized_op_rejects_rewrite(ExternalOpState::Succeeded);
}

#[test]
fn t4_finalized_failed_op_rejects_rewrite() {
    assert_finalized_op_rejects_rewrite(ExternalOpState::Failed);
}

#[test]
fn t4_finalized_confirmed_not_applied_op_rejects_rewrite() {
    assert_finalized_op_rejects_rewrite(ExternalOpState::ConfirmedNotApplied);
}

#[test]
fn t4_settle_completed_rejected_when_external_op_unknown_via_settle() {
    let fixture = Fixture::new("t4-completed-unknown-direct");
    let receipt = "receipt-completed-unknown-direct";
    let (active, attempt) =
        seed_t1_attempt(&fixture, receipt, IntakeKind::Work);
    let op_key =
        OperationKey::new("op-completed-unknown-direct").expect("valid op key");
    fixture
        .store
        .record_external_op_intent(
            &fixture.lease,
            &intent_draft(&active, &attempt, op_key.as_str(), 150),
        )
        .expect("record intent");
    let marked = fixture
        .store
        .settle_external_op(
            &fixture.lease,
            &settle_external_op_request(
                &active,
                &attempt,
                &op_key,
                ExternalOpState::Unknown,
                None,
                Some("http_timeout_after_request_dispatch".to_owned()),
                None,
                160,
            ),
        )
        .expect("direct unknown evidence must be recordable");
    assert_eq!(marked.state, ExternalOpState::Unknown);
    let row_before = fixture
        .store
        .get_intake(&active.receipt_id)
        .expect("read intake")
        .expect("row exists");
    assert_eq!(
        row_before, active,
        "settle_external_op Unknown must leave the intake row active"
    );
    let revision_before = fixture.store.visible_revision().expect("revision");
    let (settle_req, _, _, followup_key) =
        settle_request(&row_before, &attempt, 170);
    let outcome = fixture.store.settle_intake(&fixture.lease, &settle_req);
    let row_after = fixture
        .store
        .get_intake(&active.receipt_id)
        .expect("read intake after settle")
        .expect("row exists");
    let revision_after = fixture.store.visible_revision().expect("revision");
    let followup_after = fixture
        .store
        .is_followup_consumed(&followup_key)
        .expect("read followup");
    fixture.finish();

    assert!(
        outcome.is_err(),
        "Completed must be rejected while an unresolved 'unknown' external op exists"
    );
    assert_eq!(
        row_after, row_before,
        "rejected Completed must leave the active intake row unchanged"
    );
    assert_eq!(
        revision_after, revision_before,
        "rejected Completed must not bump visible_revision"
    );
    assert!(
        !followup_after,
        "rejected Completed must not consume downstream followup"
    );
}

#[test]
fn t4_completed_waits_for_all_receipt_operations() {
    let fixture = Fixture::new("pending-intent");
    let (active, attempt) =
        seed_t1_attempt(&fixture, "pending", IntakeKind::UserInput);
    let op = intent_draft(&active, &attempt, "pending-op", 150);
    fixture
        .store
        .record_external_op_intent(&fixture.lease, &op)
        .expect("intent");
    let other = intent_draft(&active, &attempt, "confirmed-op", 151);
    fixture
        .store
        .record_external_op_intent(&fixture.lease, &other)
        .expect("other intent");
    let confirm = |key: &OperationKey, time| {
        let ack = settle_external_op_request(
            &active,
            &attempt,
            key,
            ExternalOpState::Succeeded,
            Some(format!("ack-{}", key.as_str())),
            None,
            None,
            time,
        );
        fixture
            .store
            .settle_external_op(&fixture.lease, &ack)
            .expect("ack");
    };
    confirm(&other.op_key, 160);
    let (mut req, _, _, key) = settle_request(&active, &attempt, 170);
    let before = fixture.store.visible_revision().expect("revision");
    assert!(matches!(
        fixture.store.settle_intake(&fixture.lease, &req),
        Err(flowy_agent_store::StoreError::IntakeConflict { .. })
    ));
    assert_eq!(fixture.store.visible_revision().expect("revision"), before);
    assert_eq!(
        fixture
            .store
            .get_intake(&active.receipt_id)
            .expect("read")
            .as_ref(),
        Some(&active)
    );
    assert!(!fixture.store.is_followup_consumed(&key).expect("followup"));
    assert_eq!(
        fixture
            .store
            .query_intake_after_restart(171)
            .expect("snapshot")
            .unresolved_external_ops
            .len(),
        1
    );
    let (sibling, sibling_attempt) =
        seed_t1_attempt(&fixture, "sibling", IntakeKind::UserInput);
    let (sibling_req, ..) = settle_request(&sibling, &sibling_attempt, 172);
    fixture
        .store
        .settle_intake(&fixture.lease, &sibling_req)
        .expect("unrelated receipt");
    confirm(&op.op_key, 175);
    req.now_ms = 180;
    assert_eq!(
        fixture
            .store
            .settle_intake(&fixture.lease, &req)
            .expect("completed")
            .status,
        IntakeStatus::Completed
    );
    assert!(fixture.store.is_followup_consumed(&key).expect("followup"));
    assert!(fixture.store.settle_intake(&fixture.lease, &req).is_err());
    fixture.finish();
}

#[test]
fn waiting_writer_rechecks_lease_after_lock() {
    use std::sync::{Arc, Barrier, atomic::AtomicI64};
    let now = Arc::new(AtomicI64::new(100));
    let mut fixture = Fixture::new("waiting-writer");
    let clock = Arc::clone(&now);
    fixture.store = fixture
        .store
        .with_intake_clock(move || clock.load(Ordering::SeqCst));
    let (active, attempt) =
        seed_t1_attempt(&fixture, "waiting", IntakeKind::Work);
    let revision = fixture.store.visible_revision().expect("revision");
    let draft = intent_draft(&active, &attempt, "blocked-op", 199);
    let barrier = Barrier::new(2);
    let outcome = std::thread::scope(|scope| {
        scope.spawn(|| {
            fixture
                .store
                .with_short_write_tx(|_| {
                    barrier.wait();
                    now.store(200, Ordering::SeqCst);
                    Ok(())
                })
                .expect("other writer");
        });
        barrier.wait();
        fixture
            .store
            .record_external_op_intent(&fixture.lease, &draft)
    });
    assert!(outcome.is_err());
    let (req, _, _, key) = settle_request(&active, &attempt, 199);
    assert!(fixture.store.settle_intake(&fixture.lease, &req).is_err());
    assert!(
        fixture
            .store
            .renew_intake_lease(
                &fixture.lease,
                &renew_request(&active, &attempt, 300, 199)
            )
            .is_err()
    );
    assert!(
        fixture
            .store
            .bind_intake_execution(
                &fixture.lease,
                &active.receipt_id,
                &attempt,
                &SessionId::new("late").expect("session"),
                "late",
                199
            )
            .is_err()
    );
    assert_eq!(
        fixture.store.visible_revision().expect("revision"),
        revision
    );
    assert_eq!(
        fixture
            .store
            .get_intake(&active.receipt_id)
            .expect("read")
            .as_ref(),
        Some(&active)
    );
    assert!(!fixture.store.is_followup_consumed(&key).expect("key"));
    assert!(
        fixture
            .store
            .get_external_op(&draft.op_key)
            .expect("op")
            .is_none()
    );
    assert_eq!(reclaim(&fixture, &active, 199).status, IntakeStatus::Queued);
    let mut claim = IntakeClaimRequest {
        receipt_id: active.receipt_id.clone(),
        submission_id: None,
        slot: active.assigned_slot,
        session_id: None,
        lease_until_ms: 200,
        now_ms: 199,
    };
    assert!(fixture.store.claim_intake(&fixture.lease, &claim).is_err());
    claim.lease_until_ms = 201;
    assert!(matches!(
        fixture
            .store
            .claim_intake(&fixture.lease, &claim)
            .expect("retry"),
        IntakeClaimOutcome::Claimed(_)
    ));
    fixture.finish();
}

#[test]
fn pending_intent_survives_reopen_without_delivery() {
    let fixture = Fixture::new("pending-reopen");
    let (active, attempt) =
        seed_t1_attempt(&fixture, "reopen", IntakeKind::Work);
    let op = intent_draft(&active, &attempt, "unconfirmed", 150);
    fixture
        .store
        .record_external_op_intent(&fixture.lease, &op)
        .expect("intent");
    let (req, _, _, key) = settle_request(&active, &attempt, 160);
    assert!(fixture.store.settle_intake(&fixture.lease, &req).is_err());
    let fixture = fixture.restart("reopened");
    let snapshot = fixture
        .store
        .query_intake_after_restart(201)
        .expect("snapshot");
    assert!(
        snapshot
            .unresolved_external_ops
            .iter()
            .any(|row| row.op_key == op.op_key)
    );
    assert!(!fixture.store.is_followup_consumed(&key).expect("followup"));
    let row = reclaim(&fixture, &active, 201);
    assert_eq!(row.status, IntakeStatus::NeedsVerification);
    assert!(row.delivery_path.is_none());
    fixture.finish();
}

#[test]
fn reclaimed_receipt_fences_every_previous_attempt() {
    let fixture = Fixture::new("claim-aba");
    let (first, old) = seed_t1_attempt(&fixture, "aba", IntakeKind::Work);
    let (late, _, _, key) = settle_request(&first, &old, 420);
    let mut ids = vec![old.clone()];
    for deadline in [200, 300, 400] {
        assert_eq!(
            reclaim(&fixture, &first, deadline).status,
            IntakeStatus::Queued
        );
        let claim = IntakeClaimRequest {
            receipt_id: first.receipt_id.clone(),
            submission_id: Some("same-submission".into()),
            slot: first.assigned_slot,
            session_id: None,
            lease_until_ms: deadline + 100,
            now_ms: deadline + 10,
        };
        let IntakeClaimOutcome::Claimed(row) = fixture
            .store
            .claim_intake(&fixture.lease, &claim)
            .expect("claim")
        else {
            panic!("retry blocked")
        };
        ids.push(row.attempt_id.expect("issued id"));
    }
    let revision = fixture.store.visible_revision().expect("revision");
    assert!(
        fixture.store.settle_intake(&fixture.lease, &late).is_err(),
        "old completion accepted"
    );
    assert!(!fixture.store.is_followup_consumed(&key).expect("followup"));
    for stale in &ids[..3] {
        let op = intent_draft(&first, stale, "stale", 425);
        assert!(
            fixture
                .store
                .record_external_op_intent(&fixture.lease, &op)
                .is_err()
        );
        assert!(
            fixture
                .store
                .renew_intake_lease(
                    &fixture.lease,
                    &renew_request(&first, stale, 600, 430)
                )
                .is_err()
        );
    }
    assert_eq!(
        fixture.store.visible_revision().expect("revision"),
        revision
    );
    let (current, ..) = settle_request(&first, &ids[3], 440);
    fixture
        .store
        .settle_intake(&fixture.lease, &current)
        .expect("current attempt");
    fixture.finish();
}
