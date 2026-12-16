//! Black-box public-API integration tests extracted from `src/acceptance_tests.rs`.

use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
use std::path::PathBuf;

use flowy_agent_core::acceptance::{
    AcceptanceQueue, DraftTarget, ReceiptState,
};
use flowy_agent_core::{
    EffectOutcome, PendingExternalEffect, SessionOrigin, SessionRole,
    SessionWorkspace,
};

#[expect(clippy::expect_used, reason = "integration test helper")]
fn temp_root(tag: &str) -> PathBuf {
    let root = std::env::temp_dir().join(format!(
        "flowy-acceptance-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    fs::create_dir_all(&root).expect("temp root");
    root
}

#[test]
fn accept_survives_a_fresh_queue_handle() {
    let root = temp_root("durable");
    let queue = AcceptanceQueue::new(&root);
    let accepted = queue
        .accept(Some("home"), "second prompt", 1_000)
        .expect("accept");

    // A new handle sees the same receipt: this is the "restart and still
    // find it" contract, exercised without the UI.
    let reopened = AcceptanceQueue::new(&root);
    let pending = reopened.pending().expect("pending");
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, accepted.id);
    assert_eq!(pending[0].text, "second prompt");
    assert_eq!(pending[0].session_hint.as_deref(), Some("home"));
    assert!(pending[0].taken_at_ms.is_none());

    fs::remove_dir_all(&root).expect("cleanup");
}

#[test]
fn taking_once_removes_it_from_pending_but_keeps_the_record() {
    let root = temp_root("take");
    let queue = AcceptanceQueue::new(&root);
    let accepted = queue.accept(None, "only once", 1_000).expect("accept");

    let first = queue
        .take(&accepted.id, "attempt-1", 2_000, 30_000)
        .expect("take");
    assert!(first.is_some());
    let claimed = first.expect("claimed");
    assert_eq!(claimed.taken_at_ms, Some(2_000));
    assert_eq!(claimed.attempts, 1);
    assert!(claimed.available_at_ms.is_none());
    assert_eq!(
        claimed
            .lease
            .as_ref()
            .map(|lease| lease.attempt_id.as_str()),
        Some("attempt-1")
    );

    let second = queue
        .take(&accepted.id, "attempt-2", 3_000, 30_000)
        .expect("take twice");
    assert!(second.is_none(), "a receipt must not be run twice");

    assert_eq!(
        queue.pending_at(3_000).expect("pending").len(),
        0,
        "an unexpired lease keeps the receipt out of pending"
    );
    assert_eq!(queue.all().expect("all").len(), 1);

    fs::remove_dir_all(&root).expect("cleanup");
}

#[test]
fn empty_queue_reads_as_empty_not_missing() {
    let root = temp_root("empty");
    let queue = AcceptanceQueue::new(&root);
    assert_eq!(queue.pending().expect("pending"), Vec::new());
    assert!(
        !flowy_core::fs::exists(AcceptanceQueue::path(&root)).unwrap_or(false)
    );
    fs::remove_dir_all(&root).expect("cleanup");
}

#[test]
fn receipts_are_unique_across_accepts_in_the_same_millisecond() {
    let root = temp_root("unique");
    let queue = AcceptanceQueue::new(&root);
    let a = queue.accept(None, "a", 1_000).expect("a");
    let b = queue.accept(None, "b", 1_000).expect("b");
    assert_ne!(a.id, b.id);
    assert_eq!(queue.pending().expect("pending").len(), 2);
    fs::remove_dir_all(&root).expect("cleanup");
}

#[test]
fn the_journal_only_ever_grows_and_keeps_earlier_lines() {
    let root = temp_root("append");
    let queue = AcceptanceQueue::new(&root);
    queue.accept(Some("home"), "first", 1_000).expect("first");
    let after_first =
        fs::read_to_string(AcceptanceQueue::path(&root)).expect("read");

    queue.accept(Some("home"), "second", 2_000).expect("second");
    let after_second =
        fs::read_to_string(AcceptanceQueue::path(&root)).expect("read");

    // The earlier bytes are still there, unchanged, as a prefix. A snapshot
    // file could not make this promise.
    assert!(
        after_second.starts_with(&after_first),
        "appending must not rewrite history"
    );
    assert_eq!(after_second.lines().count(), 2);
    assert_eq!(queue.all().expect("all").len(), 2);

    fs::remove_dir_all(&root).expect("cleanup");
}

#[test]
fn a_truncated_final_line_is_tolerated() {
    let root = temp_root("truncated");
    let queue = AcceptanceQueue::new(&root);
    queue.accept(None, "complete", 1_000).expect("accept");
    let path = AcceptanceQueue::path(&root);
    let mut handle = fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .expect("open");
    handle
        .write_all(br#"{"event":"accepted","id":"acc"#)
        .expect("partial write");
    drop(handle);

    // The torn tail is dropped; the complete record survives.
    let pending = queue.pending().expect("pending");
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].text, "complete");

    fs::remove_dir_all(&root).expect("cleanup");
}

#[test]
fn a_torn_line_does_not_hide_receipts_appended_after_it() {
    let root = temp_root("torn-middle");
    let queue = AcceptanceQueue::new(&root);
    queue.accept(None, "first", 1_000).expect("first");
    let path = AcceptanceQueue::path(&root);
    // Simulate a crash in the middle of an append: a partial record with no
    // terminating newline.
    let mut handle = fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .expect("open");
    handle
        .write_all(br#"{"event":"accepted","id":"torn"#)
        .expect("partial write");
    drop(handle);

    // The next accept must start on its own line; the torn line is skipped
    // instead of hiding everything after it.
    let second = queue.accept(None, "second", 2_000).expect("second");
    let pending = queue.pending().expect("pending");
    assert_eq!(pending.len(), 2);
    assert_eq!(pending[1].id, second.id);
    assert_eq!(pending[1].text, "second");

    fs::remove_dir_all(&root).expect("cleanup");
}

#[test]
fn an_expired_lease_can_be_claimed_again() {
    let root = temp_root("lease-expiry");
    let queue = AcceptanceQueue::new(&root);
    let accepted = queue.accept(None, "retry me", 1_000).expect("accept");
    assert!(
        queue
            .take(&accepted.id, "attempt-1", 1_000, 100)
            .expect("first")
            .is_some()
    );
    assert_eq!(
        queue.pending_at(1_050).expect("pending").len(),
        0,
        "the live lease must keep the receipt out of pending"
    );
    let second = queue
        .take(&accepted.id, "attempt-2", 1_101, 100)
        .expect("second");
    let second = second.expect("an expired lease is claimable");
    assert_eq!(
        second.lease.as_ref().map(|lease| lease.attempt_id.as_str()),
        Some("attempt-2")
    );
    assert_eq!(queue.pending_at(1_101).expect("pending").len(), 0);

    fs::remove_dir_all(&root).expect("cleanup");
}

#[test]
fn a_completed_receipt_never_returns_to_pending() {
    let root = temp_root("lease-complete");
    let queue = AcceptanceQueue::new(&root);
    let accepted = queue.accept(None, "done", 1_000).expect("accept");
    assert!(
        queue
            .take(&accepted.id, "attempt-1", 1_000, 30_000)
            .expect("take")
            .is_some()
    );
    assert!(
        queue
            .complete(&accepted.id, "attempt-1", 1_200)
            .expect("complete")
    );

    assert_eq!(queue.pending_at(1_000_000).expect("pending").len(), 0);
    assert!(
        queue
            .take(&accepted.id, "attempt-3", 1_000_000, 100)
            .expect("take")
            .is_none()
    );
    let all = queue.all().expect("all");
    assert_eq!(all[0].completed_at_ms, Some(1_200));

    fs::remove_dir_all(&root).expect("cleanup");
}

#[test]
fn a_released_receipt_is_claimable_again() {
    let root = temp_root("lease-release");
    let queue = AcceptanceQueue::new(&root);
    let accepted = queue.accept(None, "retry later", 1_000).expect("accept");
    assert!(
        queue
            .take(&accepted.id, "attempt-1", 1_000, 30_000)
            .expect("take")
            .is_some()
    );
    assert!(
        queue
            .release(&accepted.id, "attempt-1", 1_200, 0)
            .expect("release")
    );
    assert_eq!(queue.pending_at(1_200).expect("pending").len(), 1);
    assert!(
        queue
            .take(&accepted.id, "attempt-2", 1_200, 100)
            .expect("take again")
            .is_some()
    );

    fs::remove_dir_all(&root).expect("cleanup");
}

#[test]
fn a_released_receipt_waits_for_its_backoff() {
    let root = temp_root("lease-backoff");
    let queue = AcceptanceQueue::new(&root);
    let accepted = queue.accept(None, "slow retry", 1_000).expect("accept");
    assert!(
        queue
            .take(&accepted.id, "attempt-1", 1_000, 30_000)
            .expect("take")
            .is_some()
    );
    assert!(
        queue
            .release(&accepted.id, "attempt-1", 1_100, 4_000)
            .expect("release")
    );

    assert_eq!(queue.pending_at(1_100).expect("pending").len(), 0);
    assert_eq!(queue.pending_at(5_099).expect("pending").len(), 0);
    assert_eq!(queue.pending_at(5_100).expect("pending").len(), 1);
    assert!(
        queue
            .take(&accepted.id, "attempt-2", 5_100, 100)
            .expect("take")
            .is_some()
    );

    fs::remove_dir_all(&root).expect("cleanup");
}

#[test]
fn a_given_up_receipt_is_never_claimable_again() {
    let root = temp_root("dead");
    let queue = AcceptanceQueue::new(&root);
    let accepted = queue.accept(None, "poison", 1_000).expect("accept");
    queue
        .take(&accepted.id, "attempt-1", 1_000, 30_000)
        .expect("take")
        .expect("claimed");
    assert!(
        queue
            .give_up(&accepted.id, "attempt-1", 2_000)
            .expect("give up")
    );

    assert_eq!(queue.pending_at(10_000_000).expect("pending"), Vec::new());
    assert!(queue.all().expect("all")[0].dead);
    assert!(
        queue
            .take(&accepted.id, "attempt-2", 10_000_000, 30_000)
            .expect("take")
            .is_none()
    );

    fs::remove_dir_all(&root).expect("cleanup");
}

#[test]
fn a_stale_attempt_cannot_bury_a_live_retry() {
    let root = temp_root("dead-stale");
    let queue = AcceptanceQueue::new(&root);
    let accepted = queue.accept(None, "retry me", 1_000).expect("accept");
    queue
        .take(&accepted.id, "attempt-1", 1_000, 30_000)
        .expect("take")
        .expect("claimed");
    queue
        .release(&accepted.id, "attempt-1", 1_100, 0)
        .expect("release");
    queue
        .take(&accepted.id, "attempt-2", 1_100, 30_000)
        .expect("take")
        .expect("claimed");

    assert!(
        !queue
            .give_up(&accepted.id, "attempt-1", 1_200)
            .expect("give up")
    );
    let receipt = &queue.all().expect("all")[0];
    assert!(!receipt.dead);
    assert!(receipt.lease.is_some(), "the live attempt keeps its lease");

    fs::remove_dir_all(&root).expect("cleanup");
}

#[test]
fn only_the_lease_owner_can_complete_or_release() {
    let root = temp_root("lease-owner");
    let queue = AcceptanceQueue::new(&root);
    let accepted = queue.accept(None, "owned", 1_000).expect("accept");
    assert!(
        queue
            .take(&accepted.id, "attempt-1", 1_000, 30_000)
            .expect("take")
            .is_some()
    );
    assert!(
        !queue
            .complete(&accepted.id, "attempt-2", 1_200)
            .expect("wrong owner")
    );
    assert!(
        !queue
            .release(&accepted.id, "attempt-2", 1_200, 0)
            .expect("wrong owner")
    );
    assert!(
        queue
            .complete(&accepted.id, "attempt-1", 1_200)
            .expect("owner")
    );

    fs::remove_dir_all(&root).expect("cleanup");
}

#[test]
fn two_threads_cannot_claim_the_same_receipt() {
    let root = temp_root("lease-race");
    let queue = AcceptanceQueue::new(&root);
    let accepted = queue.accept(None, "one winner", 1_000).expect("accept");
    let first_queue = queue.clone();
    let first_id = accepted.id.clone();
    let first = std::thread::spawn(move || {
        first_queue.take(&first_id, "attempt-a", 1_000, 30_000)
    });
    let second_queue = queue;
    let second_id = accepted.id;
    let second = std::thread::spawn(move || {
        second_queue.take(&second_id, "attempt-b", 1_000, 30_000)
    });
    let first = first.join().expect("thread").expect("io");
    let second = second.join().expect("thread").expect("io");
    assert_ne!(first.is_some(), second.is_some());

    fs::remove_dir_all(&root).expect("cleanup");
}

#[test]
fn an_old_taken_line_is_read_as_an_expired_lease() {
    let root = temp_root("lease-old-line");
    let queue = AcceptanceQueue::new(&root);
    let accepted = queue.accept(None, "old line", 1_000).expect("accept");
    let path = AcceptanceQueue::path(&root);
    let mut handle = fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .expect("open");
    let old = serde_json::json!({
        "event": "taken",
        "id": &accepted.id,
        "at_ms": 2_000
    });
    writeln!(handle, "{old}").expect("old line");
    drop(handle);

    assert_eq!(queue.pending_at(3_000).expect("pending").len(), 1);
    let claimed = queue
        .take(&accepted.id, "attempt-new", 3_000, 100)
        .expect("take");
    let claimed = claimed.expect("old taken line is retryable");
    assert_eq!(
        claimed
            .lease
            .as_ref()
            .map(|lease| lease.attempt_id.as_str()),
        Some("attempt-new")
    );

    fs::remove_dir_all(&root).expect("cleanup");
}

#[test]
fn binding_persists_session_and_submission_and_reconciles_after_lease_expiry() {
    let root = temp_root("bind-reconcile");
    let queue = AcceptanceQueue::new(&root);
    let accepted = queue.accept(None, "ship deck", 1_000).expect("accept");
    assert_eq!(accepted.state_at(1_000), ReceiptState::Queued);

    let claimed = queue
        .take(&accepted.id, "attempt-1", 1_100, 500)
        .expect("take")
        .expect("claimed");
    assert_eq!(claimed.state_at(1_200), ReceiptState::Running);
    assert!(
        queue
            .bind(&accepted.id, "attempt-1", "s-99", "submission-abc", 1_150)
            .expect("bind")
    );

    let after_expiry = queue.get(&accepted.id).expect("get").expect("found");
    assert_eq!(after_expiry.target_session_id.as_deref(), Some("s-99"));
    assert_eq!(
        after_expiry.submission_id.as_deref(),
        Some("submission-abc")
    );
    assert_eq!(after_expiry.state_at(5_000), ReceiptState::Retrying);

    assert!(
        queue
            .complete_reconciled(&accepted.id, "attempt-1", 5_100)
            .expect("reconcile")
    );
    let settled = queue.get(&accepted.id).expect("get").expect("found");
    assert_eq!(settled.state_at(5_200), ReceiptState::Completed);
    assert_eq!(queue.pending_at(5_200).expect("pending").len(), 0);

    fs::remove_dir_all(&root).expect("cleanup");
}

#[test]
fn renew_lease_extends_active_claim_and_rejects_stale_owner() {
    let root = temp_root("renew-lease");
    let queue = AcceptanceQueue::new(&root);
    let accepted = queue.accept(None, "long work", 1_000).expect("accept");
    let claimed = queue
        .take(&accepted.id, "attempt-1", 1_000, 300)
        .expect("take")
        .expect("claimed");
    assert_eq!(claimed.state_at(1_200), ReceiptState::Running);

    assert!(
        !queue
            .renew_lease(&accepted.id, "wrong-attempt", 1_200, 300)
            .expect("wrong owner")
    );
    assert!(
        queue
            .renew_lease(&accepted.id, "attempt-1", 1_200, 500)
            .expect("renew")
    );
    // Past the original 1_300 expiry, the renewed 1_700 lease keeps it Running.
    let renewed = queue.get(&accepted.id).expect("get").expect("found");
    assert_eq!(renewed.state_at(1_500), ReceiptState::Running);
    assert_eq!(queue.pending_at(1_500).expect("pending").len(), 0);
    assert_eq!(renewed.state_at(1_700), ReceiptState::Retrying);

    fs::remove_dir_all(&root).expect("cleanup");
}

#[test]
fn cancel_prevents_future_claims_and_never_overrides_completed() {
    let root = temp_root("cancel");
    let queue = AcceptanceQueue::new(&root);
    let queued = queue.accept(None, "drop me", 1_000).expect("accept");
    assert!(queue.cancel(&queued.id, 1_050).expect("cancel"));
    assert!(!queue.cancel(&queued.id, 1_060).expect("idempotent cancel"));
    assert_eq!(
        queue
            .get(&queued.id)
            .expect("get")
            .expect("found")
            .state_at(1_100),
        ReceiptState::Cancelled
    );
    assert_eq!(queue.pending_at(1_100).expect("pending"), Vec::new());
    assert!(
        queue
            .take(&queued.id, "attempt-1", 1_100, 500)
            .expect("take")
            .is_none()
    );

    let done = queue.accept(None, "already done", 2_000).expect("accept");
    queue
        .take(&done.id, "attempt-1", 2_010, 500)
        .expect("take")
        .expect("claimed");
    assert!(queue.complete(&done.id, "attempt-1", 2_020).expect("done"));
    assert!(!queue.cancel(&done.id, 2_030).expect("cannot cancel done"));
    assert_eq!(
        queue
            .get(&done.id)
            .expect("get")
            .expect("found")
            .state_at(2_030),
        ReceiptState::Completed
    );

    fs::remove_dir_all(&root).expect("cleanup");
}

#[test]
fn kernel_review_corrupt_middle_terminal_event_never_reclaims_completed_receipt()
 {
    let root = temp_root("corrupt-middle-terminal");
    let queue = AcceptanceQueue::new(&root);
    let first = queue.accept(None, "first work", 1_000).expect("accept a");
    assert!(
        queue
            .take(&first.id, "attempt-1", 1_010, 100)
            .expect("take a")
            .is_some()
    );
    assert!(
        queue
            .complete(&first.id, "attempt-1", 1_020)
            .expect("complete a")
    );
    let second = queue.accept(None, "second work", 2_000).expect("accept b");

    // Corrupt the interior `completed` line for `first` while keeping the
    // subsequent valid `accepted` line for `second`.
    let path = AcceptanceQueue::path(&root);
    let raw = fs::read_to_string(&path).expect("read journal");
    let mut mutated: Vec<String> = raw.lines().map(str::to_owned).collect();
    let completed_idx = mutated
        .iter()
        .position(|line| line.contains("\"completed\""))
        .expect("completed line");
    mutated[completed_idx] = r#"{"event":"completed","corrupt"#.to_owned();
    fs::write(&path, format!("{}\n", mutated.join("\n")))
        .expect("rewrite journal");

    assert!(
        queue.has_interior_corruption().expect("corruption flag"),
        "interior corrupt line must be flagged"
    );
    let first_after = queue.get(&first.id).expect("get a").expect("found");
    assert!(first_after.quarantined);
    assert_eq!(first_after.state_at(9_999), ReceiptState::Quarantined);
    assert!(
        queue
            .take(&first.id, "attempt-2", 9_999, 1_000)
            .expect("take a after corruption")
            .is_none(),
        "corrupted terminal line must never allow silent re-claim"
    );
    // Subsequent valid receipts remain claimable and completable.
    let pending = queue.pending_at(9_999).expect("pending");
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, second.id);
    assert!(
        queue
            .take(&second.id, "attempt-b", 9_999, 1_000)
            .expect("take b")
            .is_some()
    );

    fs::remove_dir_all(&root).expect("cleanup");
}

#[test]
fn visible_at_includes_backoff_running_dead_and_quarantined_in_order() {
    let root = temp_root("visible-states");
    let queue = AcceptanceQueue::new(&root);

    let r_done = queue.accept(None, "done", 1_000).expect("done");
    queue
        .take(&r_done.id, "a-done", 1_010, 500)
        .expect("take done")
        .expect("claimed");
    assert!(queue.complete(&r_done.id, "a-done", 1_020).expect("done"));

    let r_cancel = queue.accept(None, "cancel", 1_100).expect("cancel");
    assert!(queue.cancel(&r_cancel.id, 1_110).expect("cancel"));

    let r_backoff = queue.accept(None, "backoff", 1_200).expect("backoff");
    queue
        .take(&r_backoff.id, "a-back", 1_210, 500)
        .expect("take back")
        .expect("claimed");
    assert!(
        queue
            .release(&r_backoff.id, "a-back", 1_220, 60_000)
            .expect("release")
    );

    let r_dead = queue.accept(None, "dead", 1_300).expect("dead");
    queue
        .take(&r_dead.id, "a-dead", 1_310, 500)
        .expect("take dead")
        .expect("claimed");
    assert!(queue.give_up(&r_dead.id, "a-dead", 1_320).expect("dead"));

    let r_running = queue.accept(None, "running", 1_400).expect("running");
    queue
        .take(&r_running.id, "a-run", 1_410, 10_000)
        .expect("take run")
        .expect("claimed");

    let r_queued = queue.accept(None, "queued", 1_500).expect("queued");

    // During backoff (`now = 2_000`), `pending_at` hides backoff/dead/running,
    // while `visible_at` keeps every non-Completed, non-Cancelled item in
    // ascending `created_at_ms` order.
    let pending = queue.pending_at(2_000).expect("pending");
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, r_queued.id);

    let visible = queue.visible_at(2_000).expect("visible");
    let summary: Vec<(String, ReceiptState)> =
        visible.into_iter().map(|(m, s)| (m.id, s)).collect();
    assert_eq!(
        summary,
        vec![
            (r_backoff.id, ReceiptState::Retrying),
            (r_dead.id, ReceiptState::Dead),
            (r_running.id, ReceiptState::Running),
            (r_queued.id, ReceiptState::Queued),
        ]
    );

    fs::remove_dir_all(&root).expect("cleanup");
}

#[test]
fn retry_dead_supersedes_original_and_is_idempotent_across_reopen() {
    let root = temp_root("retry-dead-supersede");
    let queue = AcceptanceQueue::new(&root);

    let dead = queue
        .accept(Some("sess-1"), "deliver deck", 1_000)
        .expect("accept");
    queue
        .take(&dead.id, "a1", 1_010, 500)
        .expect("take")
        .expect("claimed");
    assert!(queue.give_up(&dead.id, "a1", 1_020).expect("give_up"));

    let requeued = queue
        .retry_dead(&dead.id, 2_000)
        .expect("retry_dead")
        .expect("requeued");
    assert_ne!(requeued.id, dead.id);
    assert_eq!(requeued.session_hint.as_deref(), Some("sess-1"));
    assert_eq!(requeued.text, "deliver deck");

    // Second retry on the already-superseded dead id must be rejected.
    assert!(
        queue
            .retry_dead(&dead.id, 2_010)
            .expect("second retry")
            .is_none()
    );

    // Fresh handle after simulated restart only sees the new queued receipt.
    let reopened = AcceptanceQueue::new(&root);
    let old = reopened.get(&dead.id).expect("get old").expect("present");
    assert!(old.dead);
    assert!(old.cancelled);
    assert_eq!(old.state_at(2_050), ReceiptState::Cancelled);

    let visible = reopened.visible_at(2_050).expect("visible");
    assert_eq!(visible.len(), 1);
    assert_eq!(visible[0].0.id, requeued.id);
    assert_eq!(visible[0].1, ReceiptState::Queued);

    fs::remove_dir_all(&root).expect("cleanup");
}

#[test]
fn torn_tail_repaired_in_place_never_quarantines_earlier_taken_receipt() {
    let root = temp_root("torn-tail-repair");
    let queue = AcceptanceQueue::new(&root);
    let first = queue.accept(None, "first", 1_000).expect("accept first");
    queue
        .take(&first.id, "att-1", 1_010, 5_000)
        .expect("take")
        .expect("claimed");
    // Append an incomplete non-newline crash tail.
    let path = AcceptanceQueue::path(&root);
    let mut handle = fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .expect("open");
    handle
        .write_all(br#"{"event":"renewed","id":"torn"#)
        .expect("torn write");
    drop(handle);

    // Next append must truncate the torn tail instead of promoting it into
    // an interior corrupt line that permanently quarantines `first`.
    let second = queue.accept(None, "second", 2_000).expect("accept second");
    assert!(!queue.has_interior_corruption().expect("corrupt flag"));
    let first_after = queue.get(&first.id).expect("get").expect("present");
    assert!(
        !first_after.quarantined,
        "repaired torn tail must not quarantine healthy taken receipt"
    );
    assert_eq!(first_after.state_at(2_000), ReceiptState::Running);
    assert_eq!(
        queue
            .get(&second.id)
            .expect("get second")
            .expect("present")
            .state_at(2_000),
        ReceiptState::Queued
    );
    fs::remove_dir_all(&root).expect("cleanup");
}

#[test]
fn release_uncommitted_leases_moves_dead_predecessor_running_to_retrying() {
    let root = temp_root("release-stale-leases");
    let queue = AcceptanceQueue::new(&root);
    let r = queue
        .accept(None, "crashed mid-turn", 1_000)
        .expect("accept");
    queue
        .take(&r.id, "att-dead-proc", 1_010, 30_000)
        .expect("take")
        .expect("claimed");
    assert_eq!(
        queue.get(&r.id).unwrap().unwrap().state_at(2_000),
        ReceiptState::Running
    );

    let released = queue
        .release_uncommitted_leases_except(2_000, &BTreeSet::new())
        .expect("release stale leases");
    assert_eq!(released, vec![r.id.clone()]);
    assert_eq!(
        queue.get(&r.id).unwrap().unwrap().state_at(2_000),
        ReceiptState::Retrying
    );
    assert_eq!(queue.pending_at(2_000).unwrap().len(), 1);

    // A receipt bound to session B whose stale session_hint points to
    // protected session A must still be released on cold boot.
    let r2 = queue
        .accept(Some("session-a"), "rebound to b", 2_100)
        .expect("accept r2");
    queue
        .take(&r2.id, "att-r2", 2_110, 30_000)
        .expect("take r2")
        .expect("claimed r2");
    queue
        .bind(&r2.id, "att-r2", "session-b", "sub-r2", 2_120)
        .expect("bind r2");
    let protected = BTreeSet::from(["session-a".to_owned()]);
    let released_r2 = queue
        .release_uncommitted_leases_except(2_200, &protected)
        .expect("release rebound r2");
    assert_eq!(released_r2, vec![r2.id]);
    fs::remove_dir_all(&root).expect("cleanup");
}

#[test]
fn draft_target_survives_journal_replay_and_retry_dead_across_reopen() {
    let root = temp_root("draft-target");
    let queue = AcceptanceQueue::new(&root);
    let target = DraftTarget {
        origin: SessionOrigin::Project {
            project_id: Some("proj-alpha".into()),
        },
        workspace: Some(SessionWorkspace {
            root: PathBuf::from(r"C:\work\proj-alpha"),
        }),
        role: SessionRole::Router,
    };
    let accepted = queue
        .accept_with_target(
            None,
            "cold start draft prompt",
            false,
            Some(target.clone()),
            None,
            1_000,
        )
        .expect("accept draft");
    assert_eq!(accepted.draft_target.as_deref(), Some(&target));

    let reopened = AcceptanceQueue::new(&root);
    let replayed = reopened.get(&accepted.id).unwrap().unwrap();
    assert_eq!(replayed.draft_target.as_deref(), Some(&target));

    reopened
        .take(&accepted.id, "att-1", 1_100, 30_000)
        .unwrap()
        .unwrap();
    assert!(reopened.give_up(&accepted.id, "att-1", 1_200).unwrap());
    let retried = reopened
        .retry_dead(&accepted.id, 1_300)
        .unwrap()
        .expect("retry_dead preserves draft target");
    assert_eq!(retried.draft_target.as_deref(), Some(&target));

    let reopened_again = AcceptanceQueue::new(&root);
    let retried_replayed = reopened_again.get(&retried.id).unwrap().unwrap();
    assert_eq!(retried_replayed.draft_target.as_deref(), Some(&target));

    fs::remove_dir_all(&root).expect("cleanup");
}

#[test]
fn compaction_skips_corrupt_journals_preserving_quarantine_flag() {
    let root = temp_root("compact-corrupt-skip");
    let queue = AcceptanceQueue::new(&root);
    let first = queue.accept(None, "in-flight", 1_000).expect("first");
    queue
        .take(&first.id, "att-1", 1_010, 5_000)
        .expect("take")
        .expect("claimed");
    let path = AcceptanceQueue::path(&root);
    {
        let mut f = fs::OpenOptions::new().append(true).open(&path).unwrap();
        writeln!(f, r#"{{"event":"broken""#).unwrap();
    }
    for i in 0..10_u64 {
        let r = queue.accept(None, &format!("ok-{i}"), 2_000 + i).unwrap();
        queue.take(&r.id, "a", 2_010 + i, 5_000).unwrap().unwrap();
        queue.complete(&r.id, "a", 2_020 + i).unwrap();
    }
    assert!(queue.has_interior_corruption().unwrap());
    assert!(
        !queue
            .compact_with_thresholds(1, 1)
            .expect("must skip corrupt journal")
    );
    assert!(queue.has_interior_corruption().unwrap());
    assert!(queue.get(&first.id).unwrap().unwrap().quarantined);
    fs::remove_dir_all(&root).expect("cleanup");
}

#[test]
fn stage3_multi_action_replay_evidence_survives_compaction() {
    use flowy_agent_core::{RetrySafetyDecision, evaluate_retry_safety};

    let root = temp_root("multi-effect");
    let queue = AcceptanceQueue::new(&root);
    let receipt = queue
        .accept(Some("home"), "write two files", 1_000)
        .unwrap();
    queue
        .take(&receipt.id, "attempt", 1_001, 30_000)
        .unwrap()
        .unwrap();
    for (call_id, target) in [("first", "a.txt"), ("second", "b.txt")] {
        assert!(
            queue
                .record_effect_dispatched(
                    &receipt.id,
                    "attempt",
                    PendingExternalEffect {
                        attempt_id: "attempt".into(),
                        call_id: call_id.into(),
                        tool_name: "write_file".into(),
                        target_summary: target.into(),
                        args_hash: target.into(),
                        isolated_staging: false,
                        outcome: EffectOutcome::Unknown,
                    },
                    1_002,
                )
                .unwrap()
        );
    }
    for (call_id, outcome) in [
        ("second", EffectOutcome::ConfirmedNotApplied),
        ("first", EffectOutcome::Applied),
    ] {
        assert!(
            queue
                .record_effect_settled(
                    &receipt.id,
                    "attempt",
                    call_id,
                    "write_file",
                    outcome,
                    1_003,
                )
                .unwrap()
        );
    }
    assert!(
        !queue
            .record_effect_settled(
                &receipt.id,
                "attempt",
                "first",
                "write_file",
                EffectOutcome::Unknown,
                1_004,
            )
            .unwrap(),
        "a late error cannot erase an observed successful action"
    );
    queue.compact_with_thresholds(1, 0).unwrap();
    let reopened = AcceptanceQueue::new(&root)
        .get(&receipt.id)
        .unwrap()
        .unwrap();
    assert_eq!(reopened.pending_effects.len(), 2);
    assert_eq!(reopened.pending_effects[0].outcome, EffectOutcome::Applied);
    assert_eq!(
        reopened.pending_effects[1].outcome,
        EffectOutcome::ConfirmedNotApplied
    );
    assert!(
        matches!(
            evaluate_retry_safety(
                Some("HTTP 503"),
                None,
                &reopened.pending_effects,
                None
            ),
            RetrySafetyDecision::DeterministicBlocked { .. }
        ),
        "an observed write is a known result, not a missing item to verify"
    );
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn prompt_quote_serde_uses_snake_case_role_and_legacy_json_defaults_to_none() {
    use flowy_agent_core::session::PendingCard;
    use flowy_agent_core::types::{
        Message, PromptQuote, PromptQuoteRole, PromptSubmission,
    };
    use std::path::PathBuf;

    assert_eq!(
        serde_json::to_string(&PromptQuoteRole::User).unwrap(),
        r#""user""#
    );
    assert_eq!(
        serde_json::to_string(&PromptQuoteRole::Assistant).unwrap(),
        r#""assistant""#
    );

    let minimal_quote = PromptQuote {
        role: PromptQuoteRole::User,
        excerpt: "minimal excerpt".into(),
        source_message_id: None,
        attachment_summary: None,
        preview_image: None,
    };
    let minimal_json = serde_json::to_string(&minimal_quote).unwrap();
    assert!(!minimal_json.contains("source_message_id"));
    assert!(!minimal_json.contains("attachment_summary"));
    assert!(!minimal_json.contains("preview_image"));

    let quote_only = PromptSubmission {
        text: String::new(),
        display_text: None,
        skills: Vec::new(),
        references: Vec::new(),
        attachments: Vec::new(),
        quote: Some(PromptQuote {
            role: PromptQuoteRole::Assistant,
            excerpt: "quoted summary".into(),
            source_message_id: Some("a-prev".into()),
            attachment_summary: Some("1 attachment".into()),
            preview_image: Some(PathBuf::from("clip.png")),
        }),
    };
    assert!(!quote_only.is_empty());

    let no_quote = PromptSubmission {
        quote: None,
        ..PromptSubmission::default()
    };
    assert!(!serde_json::to_string(&no_quote).unwrap().contains("quote"));

    let root = std::env::temp_dir()
        .join(format!("flowy-quote-receipt-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    fs::create_dir_all(&root).unwrap();
    let queue = AcceptanceQueue::new(root.clone());
    let receipt = queue
        .accept_with_submission(None, quote_only.clone(), false, None, 100)
        .expect("accept quote-only submission");
    assert_eq!(receipt.text, "> quoted summary");
    assert_eq!(receipt.submission, Some(quote_only));

    let legacy_sub: PromptSubmission = serde_json::from_str(
        r#"{"text":"legacy","skills":[],"references":[],"attachments":[]}"#,
    )
    .unwrap();
    assert_eq!(legacy_sub.quote, None);

    let legacy_msg: Message = serde_json::from_str(
        r#"{"id":"u1","role":"user","content":[{"type":"text","text":"hi"}],"source":{"kind":"user"}}"#,
    )
    .unwrap();
    assert_eq!(legacy_msg.submission, None);

    let legacy_card: PendingCard = serde_json::from_str(
        r#"{"kind":"disambiguation","card_id":"c1","prompt":"pick","impact_boundary":"scope","options":[],"created_at_ms":1}"#,
    )
    .unwrap();
    assert!(matches!(
        legacy_card,
        PendingCard::Disambiguation {
            submission: None,
            ..
        }
    ));

    let _ = fs::remove_dir_all(root);
}
