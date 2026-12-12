//! Positive and hostile tests for WAL-bound report persistence, 1-byte stale
//! invalidation, `.flowy/reports/<task_id>/` slots, and host-only `done` gating.

use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use flowy_agent_store::{
    BootId, CheckOutcome, ContentDigest, HostImmutableConfig, MutationWalEntry,
    NamedCheckOutcome, ReportStaleReason, RunId, RuntimeStore, TaskId,
    VerifyReportRecord, WalIntentState, WalSeq,
};

use super::{
    BlockReason, BoundDeliveryGateVerdict, BoundReportBinding,
    DELIVERY_REPORT_STALE, DeliveryStore, EXEMPT_NO_VERIFIER_V0,
    HostDoneGateRequest, HostDoneVerdict,
};
use crate::verify::four_state_engine::EXEMPT_NO_BUSINESS_MUTATIONS;
use crate::verify::report_binding::{
    FreshnessVerdict, PersistedBoundReport, ReportBindingError,
    bind_and_persist_report, compute_host_verified_digest,
    reserved_report_slot_path, verify_report_freshness,
};

fn scratch_dir(tag: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let root = std::env::temp_dir().join(format!(
        "flowy-w1c-delivery-{tag}-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).expect("create scratch dir");
    root
}

fn minimal_valid_xlsx_bytes() -> Vec<u8> {
    let mut cursor = std::io::Cursor::new(Vec::new());
    {
        let mut zip = zip::ZipWriter::new(&mut cursor);
        let options = zip::write::SimpleFileOptions::default();
        for (name, body) in [
            (
                "xl/workbook.xml",
                r#"<workbook><sheets><sheet name="Sheet1" sheetId="1"/></sheets></workbook>"#,
            ),
            (
                "xl/worksheets/sheet1.xml",
                r#"<worksheet><sheetData><row r="1"><c r="A1" t="inlineStr"><is><t>Item</t></is></c><c r="B1" t="inlineStr"><is><t>Total</t></is></c></row><row r="2"><c r="A2" t="inlineStr"><is><t>Row1</t></is></c><c r="B2"><v>100</v></c></row></sheetData></worksheet>"#,
            ),
        ] {
            zip.start_file(name, options).expect("start zip entry");
            zip.write_all(body.as_bytes()).expect("write zip entry");
        }
        zip.finish().expect("finish zip");
    }
    cursor.into_inner()
}

fn open_test_runtime_store(root: &std::path::Path) -> RuntimeStore {
    RuntimeStore::open(
        root.join("runtime.sqlite3"),
        BootId::new("boot-w1c").expect("boot id"),
        HostImmutableConfig::default(),
    )
    .expect("open runtime store")
}

#[test]
fn one_byte_artifact_mutation_invalidates_report_and_blocks_delivery_and_done_gate()
 {
    let root = scratch_dir("one-byte-stale");
    let runtime_store = open_test_runtime_store(&root);
    let delivery_store = DeliveryStore::new(root.join("delivery"));
    let artifact = root.join("budget.xlsx");
    let initial_bytes = minimal_valid_xlsx_bytes();
    std::fs::write(&artifact, &initial_bytes).expect("write xlsx");

    let task_id = TaskId::new("task-budget").expect("task id");
    let run_id = RunId::new("run-budget-1").expect("run id");
    let initial_digest = ContentDigest::from_bytes(&initial_bytes);

    runtime_store
        .with_short_write_tx(|tx| {
            tx.append_mutation_wal(&MutationWalEntry {
                task_id: task_id.clone(),
                wal_seq: WalSeq::new(1),
                target_path: artifact.display().to_string(),
                before_sha256: None,
                after_sha256: Some(initial_digest),
                intent_state: WalIntentState::Committed,
                volume_file_id: None,
                recorded_at_ms: 100,
            })
        })
        .expect("append committed WAL");

    // Persist legacy report too so both `DeliveryStore::check` and bound gate are verified.
    delivery_store
        .record_report(&artifact, Vec::new(), 100)
        .expect("record legacy report");

    let (persisted, slot_path) = delivery_store
        .verify_and_bind_xlsx_report(
            &runtime_store,
            &root,
            &artifact,
            BoundReportBinding {
                run_id: run_id.clone(),
                task_id,
                wal_seq: WalSeq::new(1),
                now_ms: 101,
            },
        )
        .expect("bind and persist report");
    assert!(persisted.is_fully_passed());
    assert!(
        slot_path.starts_with(
            root.join(".flowy").join("reports").join("task-budget")
        )
    );
    let envelope: PersistedBoundReport = serde_json::from_slice(
        &std::fs::read(&slot_path).expect("read persisted slot"),
    )
    .expect("parse envelope");
    assert_eq!(envelope.report.artifact_sha256, initial_digest);
    assert!(envelope.report.stale_reason.is_none());

    // Fresh state passes both bound check and host-only done gate.
    assert!(matches!(
        delivery_store
            .check_bound_report(&runtime_store, Some(&root), &run_id, &artifact)
            .expect("check fresh"),
        BoundDeliveryGateVerdict::Clear { .. }
    ));
    let done_fresh = delivery_store
        .evaluate_host_done_gate(
            &runtime_store,
            HostDoneGateRequest {
                report_root: Some(&root),
                run_id: Some(&run_id),
                mutated_files: std::slice::from_ref(&artifact),
                managed_plan_root: None,
                artifact: Some(&artifact),
                now_ms: 102,
            },
        )
        .expect("evaluate done fresh");
    assert!(done_fresh.is_done());

    // Flip ONE SINGLE BYTE in the delivered artifact!
    let mut tampered = initial_bytes;
    let last_idx = tampered.len() - 1;
    tampered[last_idx] ^= 0x01;
    std::fs::write(&artifact, &tampered).expect("write 1-byte tampered file");
    let tampered_digest = ContentDigest::from_bytes(&tampered);
    assert_ne!(tampered_digest, initial_digest);

    // 1. Legacy `DeliveryStore::check` blocks with HashMismatch.
    assert_eq!(
        delivery_store.check(&artifact).expect("legacy check"),
        Some(BlockReason::HashMismatch)
    );

    // 2. Direct `verify_report_freshness` returns Stale and persists stale_reason.
    let freshness = verify_report_freshness(
        &runtime_store,
        Some(&root),
        &run_id,
        &artifact,
    )
    .expect("re-verify freshness");
    assert!(matches!(
        freshness,
        FreshnessVerdict::Stale {
            reason: ReportStaleReason::ArtifactModifiedAfterVerify {
                expected,
                observed,
            },
            ..
        } if expected == initial_digest && observed == tampered_digest
    ));

    // Confirm durable invalidation inside RuntimeStore AND `.flowy/reports/` JSON slot.
    let reloaded_db = runtime_store
        .get_verify_report(&run_id)
        .expect("reload db")
        .expect("report exists");
    assert!(reloaded_db.is_stale());
    let reloaded_slot: PersistedBoundReport = serde_json::from_slice(
        &std::fs::read(&slot_path).expect("read updated slot"),
    )
    .expect("parse updated slot");
    assert!(reloaded_slot.report.is_stale());

    // 3. `deliver_bound_with` blocks with Stale, NEVER calls sender, and writes audit log.
    let send_calls = Arc::new(AtomicUsize::new(0));
    let send_counter = Arc::clone(&send_calls);
    let (bound_verdict, payload) = delivery_store
        .deliver_bound_with(
            &runtime_store,
            Some(&root),
            &run_id,
            &artifact,
            200,
            move |_bytes| {
                send_counter.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
        )
        .expect("deliver_bound_with stale");
    assert!(matches!(
        bound_verdict,
        BoundDeliveryGateVerdict::Stale { .. }
    ));
    assert!(payload.is_none());
    assert_eq!(send_calls.load(Ordering::SeqCst), 0);

    // 4. Host-only `done` gate blocks stale report.
    let done_stale = delivery_store
        .evaluate_host_done_gate(
            &runtime_store,
            HostDoneGateRequest {
                report_root: Some(&root),
                run_id: Some(&run_id),
                mutated_files: std::slice::from_ref(&artifact),
                managed_plan_root: None,
                artifact: Some(&artifact),
                now_ms: 201,
            },
        )
        .expect("done gate stale");
    assert!(!done_stale.is_done());
    assert!(matches!(done_stale, HostDoneVerdict::BlockedStale { .. }));

    let events = std::fs::read_to_string(delivery_store.events_path())
        .expect("read events");
    assert!(events.contains(DELIVERY_REPORT_STALE));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn report_binding_enforces_wal_digest_match_subsequent_wal_stale_and_safe_slot_paths()
 {
    let root = scratch_dir("wal-binding");
    let runtime_store = open_test_runtime_store(&root);
    let artifact = root.join("deck.pptx");
    std::fs::write(&artifact, b"PK\x03\x04v1").expect("write v1");
    let digest_v1 = ContentDigest::from_bytes(b"PK\x03\x04v1");
    let task_id = TaskId::new("task-wal-bind").expect("task");
    let run_id = RunId::new("run-wal-1").expect("run");

    let base_report = VerifyReportRecord {
        run_id: run_id.clone(),
        task_id: task_id.clone(),
        artifact_sha256: digest_v1,
        wal_seq: WalSeq::new(1),
        outcomes: vec![NamedCheckOutcome {
            check_name: "ooxml_zip".to_owned(),
            outcome: CheckOutcome::Pass,
        }],
        stale_reason: None,
    };

    // No WAL entry yet -> fail closed.
    let no_wal = bind_and_persist_report(
        &runtime_store,
        &root,
        &artifact,
        &base_report,
        10,
    )
    .expect_err("missing WAL must fail");
    assert!(matches!(
        no_wal,
        ReportBindingError::NoCommittedWalEntry { .. }
    ));

    // Append WAL with WRONG after_sha256 -> fail closed.
    let wrong_digest = ContentDigest::from_bytes(b"different-bytes");
    runtime_store
        .with_short_write_tx(|tx| {
            tx.append_mutation_wal(&MutationWalEntry {
                task_id: task_id.clone(),
                wal_seq: WalSeq::new(1),
                target_path: artifact.display().to_string(),
                before_sha256: None,
                after_sha256: Some(wrong_digest),
                intent_state: WalIntentState::Committed,
                volume_file_id: None,
                recorded_at_ms: 11,
            })
        })
        .expect("append wal 1");
    let mismatch = bind_and_persist_report(
        &runtime_store,
        &root,
        &artifact,
        &base_report,
        12,
    )
    .expect_err("WAL digest mismatch must fail");
    assert!(matches!(
        mismatch,
        ReportBindingError::WalDigestMismatch { .. }
    ));

    // Append WAL seq 2 matching exact live bytes -> bind succeeds.
    runtime_store
        .with_short_write_tx(|tx| {
            tx.append_mutation_wal(&MutationWalEntry {
                task_id: task_id.clone(),
                wal_seq: WalSeq::new(2),
                target_path: artifact.display().to_string(),
                before_sha256: Some(wrong_digest),
                after_sha256: Some(digest_v1),
                intent_state: WalIntentState::Committed,
                volume_file_id: None,
                recorded_at_ms: 13,
            })
        })
        .expect("append wal 2");
    let valid_report = VerifyReportRecord {
        wal_seq: WalSeq::new(2),
        ..base_report
    };
    let (saved, _) = bind_and_persist_report(
        &runtime_store,
        &root,
        &artifact,
        &valid_report,
        14,
    )
    .expect("matching WAL binds cleanly");
    assert!(saved.is_fully_passed());

    // Subsequent WAL write (seq 3) automatically invalidates earlier report.
    runtime_store
        .with_short_write_tx(|tx| {
            tx.append_mutation_wal(&MutationWalEntry {
                task_id: task_id.clone(),
                wal_seq: WalSeq::new(3),
                target_path: artifact.display().to_string(),
                before_sha256: Some(digest_v1),
                after_sha256: Some(digest_v1),
                intent_state: WalIntentState::Committed,
                volume_file_id: None,
                recorded_at_ms: 15,
            })
        })
        .expect("append wal 3");
    let after_wal = verify_report_freshness(
        &runtime_store,
        Some(&root),
        &run_id,
        &artifact,
    )
    .expect("verify after wal 3");
    assert!(matches!(
        after_wal,
        FreshnessVerdict::Stale {
            reason: ReportStaleReason::SubsequentWalWrite { .. },
            ..
        }
    ));

    // Path traversal, drive-relative Windows paths, trailing dots, and
    // forbidden filename chars inside task_id/run_id fail closed.
    assert!(TaskId::new("task ").is_err());
    for bad_raw in [
        "../escape",
        "C:escaped",
        "D:pwned",
        "task.",
        "a<b",
        "a|b",
        "a?b",
        "a*b",
        "a\"b",
    ] {
        let bad_task = TaskId::new(bad_raw).expect("string id");
        assert!(
            matches!(
                reserved_report_slot_path(&root, &bad_task, &run_id),
                Err(ReportBindingError::UnsafePath { .. })
            ),
            "expected UnsafePath for task_id '{bad_raw}'"
        );
        let bad_run = RunId::new(bad_raw).expect("string id");
        assert!(
            matches!(
                reserved_report_slot_path(&root, &task_id, &bad_run),
                Err(ReportBindingError::UnsafePath { .. })
            ),
            "expected UnsafePath for run_id '{bad_raw}'"
        );
    }

    // Confirm `.flowy/reports/` mirror was synced when already stale via WAL.
    let mirror_slot =
        reserved_report_slot_path(&root, &task_id, &run_id).expect("slot path");
    let mirrored: PersistedBoundReport = serde_json::from_slice(
        &std::fs::read(&mirror_slot).expect("read synced mirror"),
    )
    .expect("parse synced mirror");
    assert!(mirrored.report.is_stale());

    // WAL target_path mismatch fails closed even when digest and wal_seq match.
    let other_artifact = root.join("other-deck.pptx");
    std::fs::write(&other_artifact, b"PK\x03\x04v1").expect("write other");
    let other_report = VerifyReportRecord {
        run_id: RunId::new("run-wal-mismatch-path").expect("run id"),
        task_id,
        artifact_sha256: digest_v1,
        wal_seq: WalSeq::new(3),
        outcomes: vec![NamedCheckOutcome {
            check_name: "ooxml_zip".to_owned(),
            outcome: CheckOutcome::Pass,
        }],
        stale_reason: None,
    };
    let path_mismatch = bind_and_persist_report(
        &runtime_store,
        &root,
        &other_artifact,
        &other_report,
        16,
    )
    .expect_err("WAL target_path mismatch must fail");
    assert!(matches!(
        path_mismatch,
        ReportBindingError::WalTargetPathMismatch { .. }
    ));

    // Symlink target fails closed when computing host-verified digest.
    let link = root.join("symlink-deck.pptx");
    #[cfg(unix)]
    let link_res = std::os::unix::fs::symlink(&artifact, &link);
    #[cfg(windows)]
    let link_res = std::os::windows::fs::symlink_file(&artifact, &link);
    if link_res.is_ok() {
        assert!(compute_host_verified_digest(&link).is_err());
    }

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn host_done_gate_honors_exemptions_and_blocks_unverified_business_mutations() {
    let root = scratch_dir("done-gate");
    let runtime_store = open_test_runtime_store(&root);
    let delivery_store = DeliveryStore::new(root.join("delivery"));
    let plan_root = root.join(".flowy").join("plans");
    std::fs::create_dir_all(&plan_root).expect("create plan dir");
    let plan_file = plan_root.join("plan.md");
    std::fs::write(&plan_file, "plan").expect("write plan");

    // 1. Empty mutated_files -> DoneExempt.
    let empty_done = delivery_store
        .evaluate_host_done_gate(
            &runtime_store,
            HostDoneGateRequest {
                report_root: Some(&root),
                run_id: None,
                mutated_files: &[],
                managed_plan_root: Some(&plan_root),
                artifact: None,
                now_ms: 10,
            },
        )
        .expect("empty done");
    assert_eq!(
        empty_done,
        HostDoneVerdict::DoneExempt {
            reason: EXEMPT_NO_BUSINESS_MUTATIONS,
        }
    );
    assert!(empty_done.is_done());

    // 2. Managed-plan-only write -> DoneExempt.
    let plan_done = delivery_store
        .evaluate_host_done_gate(
            &runtime_store,
            HostDoneGateRequest {
                report_root: Some(&root),
                run_id: None,
                mutated_files: std::slice::from_ref(&plan_file),
                managed_plan_root: Some(&plan_root),
                artifact: Some(&plan_file),
                now_ms: 11,
            },
        )
        .expect("plan done");
    assert!(plan_done.is_done());

    // 3. V0 exempt `.csv` without report passes with explicit EXEMPT_NO_VERIFIER_V0 audit.
    let csv = root.join("export.csv");
    std::fs::write(&csv, "a,b\n1,2\n").expect("write csv");
    let missing_run = RunId::new("run-missing").expect("run id");
    let csv_done = delivery_store
        .evaluate_host_done_gate(
            &runtime_store,
            HostDoneGateRequest {
                report_root: Some(&root),
                run_id: Some(&missing_run),
                mutated_files: std::slice::from_ref(&csv),
                managed_plan_root: Some(&plan_root),
                artifact: Some(&csv),
                now_ms: 12,
            },
        )
        .expect("csv done");
    assert_eq!(
        csv_done,
        HostDoneVerdict::DoneExempt {
            reason: EXEMPT_NO_VERIFIER_V0,
        }
    );
    assert!(csv_done.is_done());

    // 4. Business `.pptx` without report is hard-blocked (self-report never passes!).
    let pptx = root.join("unverified.pptx");
    std::fs::write(&pptx, b"PK\x03\x04unverified").expect("write pptx");
    let blocked = delivery_store
        .evaluate_host_done_gate(
            &runtime_store,
            HostDoneGateRequest {
                report_root: Some(&root),
                run_id: Some(&missing_run),
                mutated_files: std::slice::from_ref(&pptx),
                managed_plan_root: Some(&plan_root),
                artifact: Some(&pptx),
                now_ms: 13,
            },
        )
        .expect("pptx blocked");
    assert!(!blocked.is_done());
    assert_eq!(
        blocked,
        HostDoneVerdict::Blocked {
            reason: BlockReason::MissingReport,
            report: None,
        }
    );

    let events = std::fs::read_to_string(delivery_store.events_path())
        .expect("read events");
    assert!(events.contains(EXEMPT_NO_VERIFIER_V0));
    assert!(events.contains("DELIVERY_NOT_VERIFIED"));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn host_done_gate_blocks_multi_file_exemption_and_mismatched_artifact_spoofing()
{
    let root = scratch_dir("done-gate-multifile");
    let runtime_store = open_test_runtime_store(&root);
    let delivery_store = DeliveryStore::new(root.join("delivery"));

    let xlsx_a = root.join("budget.xlsx");
    let xlsx_b = root.join("second.xlsx");
    let csv = root.join("export.csv");
    let other_csv = root.join("unrelated.csv");
    let valid_bytes = minimal_valid_xlsx_bytes();
    std::fs::write(&xlsx_a, &valid_bytes).expect("write budget.xlsx");
    std::fs::write(&xlsx_b, &valid_bytes).expect("write second.xlsx");
    std::fs::write(&csv, "a,b\n1,2\n").expect("write csv");
    std::fs::write(&other_csv, "x,y\n3,4\n").expect("write other csv");

    let task_id = TaskId::new("task-multi").expect("task");
    let run_id = RunId::new("run-multi-1").expect("run");
    let digest = ContentDigest::from_bytes(&valid_bytes);
    runtime_store
        .with_short_write_tx(|tx| {
            tx.append_mutation_wal(&MutationWalEntry {
                task_id: task_id.clone(),
                wal_seq: WalSeq::new(1),
                target_path: xlsx_a.display().to_string(),
                before_sha256: None,
                after_sha256: Some(digest),
                intent_state: WalIntentState::Committed,
                volume_file_id: None,
                recorded_at_ms: 100,
            })
        })
        .expect("append wal");
    let (bound, _) = delivery_store
        .verify_and_bind_xlsx_report(
            &runtime_store,
            &root,
            &xlsx_a,
            BoundReportBinding {
                run_id: run_id.clone(),
                task_id,
                wal_seq: WalSeq::new(1),
                now_ms: 101,
            },
        )
        .expect("verify xlsx_a");
    assert!(bound.is_fully_passed());

    // Hostile 1: mutated [budget.xlsx, export.csv], caller supplies artifact = export.csv
    // MUST NEVER return DoneExempt!
    let missing_run = RunId::new("run-missing-multi").expect("run");
    let bypass_attempt = delivery_store
        .evaluate_host_done_gate(
            &runtime_store,
            HostDoneGateRequest {
                report_root: Some(&root),
                run_id: Some(&missing_run),
                mutated_files: &[xlsx_a.clone(), csv.clone()],
                managed_plan_root: None,
                artifact: Some(&csv),
                now_ms: 110,
            },
        )
        .expect("evaluate bypass attempt");
    assert_eq!(
        bypass_attempt,
        HostDoneVerdict::Blocked {
            reason: BlockReason::MissingReport,
            report: None,
        }
    );

    // Hostile 2: mutated [budget.xlsx, second.xlsx], only budget.xlsx is verified -> Blocked!
    let partial_verify = delivery_store
        .evaluate_host_done_gate(
            &runtime_store,
            HostDoneGateRequest {
                report_root: Some(&root),
                run_id: Some(&run_id),
                mutated_files: &[xlsx_a.clone(), xlsx_b.clone()],
                managed_plan_root: None,
                artifact: Some(&xlsx_a),
                now_ms: 111,
            },
        )
        .expect("evaluate partial verify");
    assert_eq!(
        partial_verify,
        HostDoneVerdict::Blocked {
            reason: BlockReason::MissingReport,
            report: None,
        }
    );

    // Hostile 3: mutated [second.xlsx], caller passes unrelated verified budget.xlsx -> Blocked!
    let spoofed_artifact = delivery_store
        .evaluate_host_done_gate(
            &runtime_store,
            HostDoneGateRequest {
                report_root: Some(&root),
                run_id: Some(&run_id),
                mutated_files: std::slice::from_ref(&xlsx_b),
                managed_plan_root: None,
                artifact: Some(&xlsx_a),
                now_ms: 112,
            },
        )
        .expect("evaluate spoofed artifact");
    assert_eq!(
        spoofed_artifact,
        HostDoneVerdict::Blocked {
            reason: BlockReason::MissingReport,
            report: None,
        }
    );

    // Hostile 4: mutated [export.csv], caller names unrelated other.csv -> Blocked!
    let mismatched_exempt = delivery_store
        .evaluate_host_done_gate(
            &runtime_store,
            HostDoneGateRequest {
                report_root: Some(&root),
                run_id: Some(&missing_run),
                mutated_files: std::slice::from_ref(&csv),
                managed_plan_root: None,
                artifact: Some(&other_csv),
                now_ms: 113,
            },
        )
        .expect("evaluate mismatched exempt");
    assert_eq!(
        mismatched_exempt,
        HostDoneVerdict::Blocked {
            reason: BlockReason::MissingReport,
            report: None,
        }
    );

    // Positive: mutated [budget.xlsx, export.csv] with verified budget.xlsx covers
    // the sole non-exempt business file -> DoneVerified.
    let valid_mixed = delivery_store
        .evaluate_host_done_gate(
            &runtime_store,
            HostDoneGateRequest {
                report_root: Some(&root),
                run_id: Some(&run_id),
                mutated_files: &[xlsx_a, csv],
                managed_plan_root: None,
                artifact: Some(&root.join("budget.xlsx")),
                now_ms: 114,
            },
        )
        .expect("evaluate valid mixed");
    assert!(matches!(valid_mixed, HostDoneVerdict::DoneVerified { .. }));

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn verify_report_freshness_keeps_deck_fresh_after_sibling_write_and_invalidates_on_deck_edit()
 {
    let root = scratch_dir("per-path-freshness");
    let runtime_store = open_test_runtime_store(&root);
    let deck = root.join("demo_pitch.pptx");
    let summary = root.join("summary.md");
    std::fs::write(&deck, b"PK\x03\x04deck-v1").expect("write deck");
    let deck_digest = ContentDigest::from_bytes(b"PK\x03\x04deck-v1");
    let task_id = TaskId::new("task-sibling-fresh").expect("task");
    let run_id = RunId::new("run-deck-sibling-1").expect("run");

    runtime_store
        .with_short_write_tx(|tx| {
            tx.append_mutation_wal(&MutationWalEntry {
                task_id: task_id.clone(),
                wal_seq: WalSeq::new(1),
                target_path: deck.display().to_string(),
                before_sha256: None,
                after_sha256: Some(deck_digest),
                intent_state: WalIntentState::Committed,
                volume_file_id: None,
                recorded_at_ms: 100,
            })
        })
        .expect("append deck wal 1");

    let (persisted, _) =
        crate::verify::report_binding::persist_live_verify_report(
            &runtime_store,
            &root,
            &deck,
            &run_id,
            &task_id,
            vec![NamedCheckOutcome {
                check_name: "ooxml_zip".to_owned(),
                outcome: CheckOutcome::Pass,
            }],
            101,
        )
        .expect("persist deck verify report");
    assert!(persisted.is_fully_passed());

    // Sibling file write at WAL seq 2 must NOT invalidate demo_pitch.pptx!
    std::fs::write(&summary, b"# Summary\n").expect("write summary");
    runtime_store
        .with_short_write_tx(|tx| {
            tx.append_mutation_wal(&MutationWalEntry {
                task_id: task_id.clone(),
                wal_seq: WalSeq::new(2),
                target_path: summary.display().to_string(),
                before_sha256: None,
                after_sha256: Some(ContentDigest::from_bytes(b"# Summary\n")),
                intent_state: WalIntentState::Committed,
                volume_file_id: None,
                recorded_at_ms: 102,
            })
        })
        .expect("append sibling summary wal 2");

    let after_sibling =
        verify_report_freshness(&runtime_store, Some(&root), &run_id, &deck)
            .expect("verify deck after sibling write");
    assert!(
        matches!(after_sibling, FreshnessVerdict::FreshPassed(_)),
        "writing unrelated summary.md must keep demo_pitch.pptx FreshPassed, got {after_sibling:?}"
    );

    // Mutating demo_pitch.pptx itself (WAL seq 3) MUST mark it Stale immediately!
    let deck_v2 = b"PK\x03\x04deck-v2";
    std::fs::write(&deck, deck_v2).expect("overwrite deck");
    runtime_store
        .with_short_write_tx(|tx| {
            tx.append_mutation_wal(&MutationWalEntry {
                task_id,
                wal_seq: WalSeq::new(3),
                target_path: deck.display().to_string(),
                before_sha256: Some(deck_digest),
                after_sha256: Some(ContentDigest::from_bytes(deck_v2)),
                intent_state: WalIntentState::Committed,
                volume_file_id: None,
                recorded_at_ms: 103,
            })
        })
        .expect("append deck wal 3");

    let after_self_edit =
        verify_report_freshness(&runtime_store, Some(&root), &run_id, &deck)
            .expect("verify deck after self edit");
    assert!(
        matches!(after_self_edit, FreshnessVerdict::Stale { .. }),
        "mutating demo_pitch.pptx itself must mark report Stale, got {after_self_edit:?}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn persist_live_verify_report_non_wal_binds_zero_seq_and_tracks_self_edits() {
    let root = scratch_dir("non-wal-live-verify");
    let runtime_store = open_test_runtime_store(&root);
    let summary = root.join("summary.md");
    let report_xlsx = root.join("report.xlsx");
    std::fs::write(&summary, b"# Summary v1\n").expect("write summary");
    std::fs::write(&report_xlsx, minimal_valid_xlsx_bytes())
        .expect("write report.xlsx");
    let task_id = TaskId::new("task-non-wal-live").expect("task");
    let run_id = RunId::new("run-non-wal-live-1").expect("run");

    // 1. Write unrelated `summary.md` at WAL seq 1.
    runtime_store
        .with_short_write_tx(|tx| {
            tx.append_mutation_wal(&MutationWalEntry {
                task_id: task_id.clone(),
                wal_seq: WalSeq::new(1),
                target_path: summary.display().to_string(),
                before_sha256: None,
                after_sha256: Some(ContentDigest::from_bytes(
                    b"# Summary v1\n",
                )),
                intent_state: WalIntentState::Committed,
                volume_file_id: None,
                recorded_at_ms: 100,
            })
        })
        .expect("append summary seq 1");

    // 2. Verify non-WAL `report.xlsx` -> must bind to WalSeq::ZERO (NOT seq 1!) and stay Fresh.
    let (persisted, _) =
        crate::verify::report_binding::persist_live_verify_report(
            &runtime_store,
            &root,
            &report_xlsx,
            &run_id,
            &task_id,
            vec![NamedCheckOutcome {
                check_name: "ooxml_zip".to_owned(),
                outcome: CheckOutcome::Pass,
            }],
            101,
        )
        .expect("persist non-WAL report.xlsx");
    assert_eq!(
        persisted.wal_seq,
        WalSeq::ZERO,
        "non-WAL artifact must bind to WalSeq::ZERO, never another file's wal_seq"
    );
    assert!(persisted.is_fully_passed());

    // 3. Write `summary.md` again at seq 2 -> `report.xlsx` stays FreshPassed!
    std::fs::write(&summary, b"# Summary v2\n").expect("write summary v2");
    runtime_store
        .with_short_write_tx(|tx| {
            tx.append_mutation_wal(&MutationWalEntry {
                task_id: task_id.clone(),
                wal_seq: WalSeq::new(2),
                target_path: summary.display().to_string(),
                before_sha256: Some(ContentDigest::from_bytes(
                    b"# Summary v1\n",
                )),
                after_sha256: Some(ContentDigest::from_bytes(
                    b"# Summary v2\n",
                )),
                intent_state: WalIntentState::Committed,
                volume_file_id: None,
                recorded_at_ms: 102,
            })
        })
        .expect("append summary seq 2");
    let after_sibling = verify_report_freshness(
        &runtime_store,
        Some(&root),
        &run_id,
        &report_xlsx,
    )
    .expect("freshness after 2nd summary write");
    assert!(
        matches!(after_sibling, FreshnessVerdict::FreshPassed(_)),
        "second sibling summary.md write must keep non-WAL report.xlsx FreshPassed: {after_sibling:?}"
    );

    // 4. Write `report.xlsx` itself at seq 3 -> immediately Stale!
    let updated_xlsx = b"PK\x03\x04mutated-xlsx";
    std::fs::write(&report_xlsx, updated_xlsx).expect("mutate report.xlsx");
    runtime_store
        .with_short_write_tx(|tx| {
            tx.append_mutation_wal(&MutationWalEntry {
                task_id,
                wal_seq: WalSeq::new(3),
                target_path: report_xlsx.display().to_string(),
                before_sha256: Some(persisted.artifact_sha256),
                after_sha256: Some(ContentDigest::from_bytes(updated_xlsx)),
                intent_state: WalIntentState::Committed,
                volume_file_id: None,
                recorded_at_ms: 103,
            })
        })
        .expect("append report.xlsx seq 3");
    let after_self = verify_report_freshness(
        &runtime_store,
        Some(&root),
        &run_id,
        &report_xlsx,
    )
    .expect("freshness after self edit");
    assert!(
        matches!(after_self, FreshnessVerdict::Stale { .. }),
        "writing report.xlsx itself must flip non-WAL report Stale: {after_self:?}"
    );

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn post_rollback_live_verify_stays_fresh_while_pre_rollback_report_becomes_stale()
 {
    let raw_root = scratch_dir("post-rollback-live-verify");
    let root = crate::local_path::strip_verbatim_prefix(
        &std::fs::canonicalize(&raw_root).unwrap_or(raw_root),
    );
    let runtime_store = Arc::new(open_test_runtime_store(&root));
    let cas = flowy_agent_store::CasStore::for_workspace(
        &root,
        Arc::clone(&runtime_store),
    )
    .expect("open cas");
    let exec = flowy_agent_store::RollbackExecutor::new(cas);

    // Direction A + B: write `f1` (v0 -> v1, seq=1), verify (`run_before`),
    // roll back seq=1 -> `run_before` MUST become Stale, AND a new
    // `persist_live_verify_report` (`run_after`) MUST persist and evaluate Fresh.
    let task_id = TaskId::new("task-post-rb-live").expect("task id");
    let f1 = root.join("deck.pptx");
    std::fs::write(&f1, b"PK\x03\x04deck-v0").expect("seed f1 v0");

    let prep1 = exec
        .record_prepared_mutation(&task_id, &f1, None)
        .expect("prepare seq 1");
    assert_eq!(prep1.wal_seq, WalSeq::new(1));
    std::fs::write(&f1, b"PK\x03\x04deck-v1").expect("write f1 v1");
    exec.commit_mutation(
        &task_id,
        prep1.wal_seq,
        ContentDigest::from_bytes(b"PK\x03\x04deck-v1"),
    )
    .expect("commit seq 1");

    let run_before = RunId::new("run-before-rb").expect("run before");
    let (persisted_before, _) =
        crate::verify::report_binding::persist_live_verify_report(
            &runtime_store,
            &root,
            &f1,
            &run_before,
            &task_id,
            vec![NamedCheckOutcome {
                check_name: "ooxml_zip".to_owned(),
                outcome: CheckOutcome::Pass,
            }],
            100,
        )
        .expect("persist pre-rollback report");
    assert_eq!(persisted_before.wal_seq, WalSeq::new(1));
    assert!(persisted_before.is_fully_passed());

    // Even when a rolled-back write had identical before/after bytes, the old
    // report bound to seq=1 MUST still become Stale on rollback.
    let task_noop = TaskId::new("task-post-rb-noop").expect("task noop");
    let f_noop = root.join("noop.pptx");
    std::fs::write(&f_noop, b"PK\x03\x04same").expect("seed noop");
    let prep_noop = exec
        .record_prepared_mutation(&task_noop, &f_noop, None)
        .expect("prepare noop");
    exec.commit_mutation(
        &task_noop,
        prep_noop.wal_seq,
        ContentDigest::from_bytes(b"PK\x03\x04same"),
    )
    .expect("commit noop");
    let run_noop = RunId::new("run-noop-before-rb").expect("run noop");
    let (persisted_noop, _) =
        crate::verify::report_binding::persist_live_verify_report(
            &runtime_store,
            &root,
            &f_noop,
            &run_noop,
            &task_noop,
            vec![NamedCheckOutcome {
                check_name: "ooxml_zip".to_owned(),
                outcome: CheckOutcome::Pass,
            }],
            105,
        )
        .expect("persist noop report");
    assert_eq!(persisted_noop.wal_seq, WalSeq::new(1));
    let plan_noop = exec
        .plan_rollback(&task_noop, WalSeq::ZERO)
        .expect("plan noop rb");
    exec.execute_plan(&plan_noop.plan_id).expect("exec noop rb");
    let noop_verdict = verify_report_freshness(
        &runtime_store,
        Some(&root),
        &run_noop,
        &f_noop,
    )
    .expect("freshness for rolled-back noop report");
    assert!(
        matches!(
            noop_verdict,
            FreshnessVerdict::Stale {
                reason: ReportStaleReason::ArtifactModifiedAfterVerify { .. },
                ..
            }
        ),
        "rolled-back bound WAL seq must still stale prior report even with identical bytes: {noop_verdict:?}"
    );

    // Roll back `task_id` seq 1 (`f1` returns to v0, seq 1 becomes RolledBack).
    let plan = exec
        .plan_rollback(&task_id, WalSeq::ZERO)
        .expect("plan rollback");
    exec.execute_plan(&plan.plan_id).expect("execute rollback");
    assert_eq!(
        std::fs::read(&f1).expect("read restored f1"),
        b"PK\x03\x04deck-v0"
    );

    // Direction A: old report bound to seq=1 MUST become Stale.
    let old_verdict =
        verify_report_freshness(&runtime_store, Some(&root), &run_before, &f1)
            .expect("freshness for pre-rollback report");
    assert!(
        matches!(
            old_verdict,
            FreshnessVerdict::Stale {
                reason: ReportStaleReason::ArtifactModifiedAfterVerify { .. },
                ..
            }
        ),
        "pre-rollback report bound to rolled-back seq 1 must be Stale: {old_verdict:?}"
    );

    // Direction B: new report persisted AFTER rollback binds wal_seq=0 and stays Fresh.
    let run_after = RunId::new("run-after-rb").expect("run after");
    let (persisted_after, _) =
        crate::verify::report_binding::persist_live_verify_report(
            &runtime_store,
            &root,
            &f1,
            &run_after,
            &task_id,
            vec![NamedCheckOutcome {
                check_name: "ooxml_zip".to_owned(),
                outcome: CheckOutcome::Pass,
            }],
            200,
        )
        .expect("persist post-rollback live report");
    assert_eq!(persisted_after.wal_seq, WalSeq::ZERO);
    assert!(
        persisted_after.stale_reason.is_none()
            && persisted_after.is_fully_passed(),
        "post-rollback live verify report must persist Fresh: {persisted_after:?}"
    );

    let after_verdict =
        verify_report_freshness(&runtime_store, Some(&root), &run_after, &f1)
            .expect("freshness for post-rollback report");
    assert!(
        matches!(after_verdict, FreshnessVerdict::FreshPassed(_)),
        "post-rollback live verify report must evaluate FreshPassed: {after_verdict:?}"
    );

    // Subsequent real WAL write at seq=2 MUST still invalidate `run_after`.
    let prep2 = exec
        .record_prepared_mutation(&task_id, &f1, None)
        .expect("prepare seq 2");
    assert_eq!(prep2.wal_seq, WalSeq::new(2));
    std::fs::write(&f1, b"PK\x03\x04deck-v2").expect("write f1 v2");
    exec.commit_mutation(
        &task_id,
        prep2.wal_seq,
        ContentDigest::from_bytes(b"PK\x03\x04deck-v2"),
    )
    .expect("commit seq 2");
    let post_new_write =
        verify_report_freshness(&runtime_store, Some(&root), &run_after, &f1)
            .expect("freshness after subsequent write");
    assert!(
        matches!(post_new_write, FreshnessVerdict::Stale { .. }),
        "subsequent WAL write after post-rollback verify must still stale report: {post_new_write:?}"
    );

    drop(exec);
    drop(runtime_store);
    let _ = std::fs::remove_dir_all(&root);
}
