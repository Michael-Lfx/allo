use std::collections::HashMap;

use chrono::TimeZone;
use flowy_agent::{
    AcceptedMessage, AgentHandle, ChatLine, ReceiptState, RequiredDeliverable,
    SessionSummary, SubmissionOutcome, TurnStatus, VerificationIssue,
    WorkAccessMode, WorkStatus,
};

use super::activity::{classify_persona_role, project_agent_live_activity};
use super::analytics::accumulate_kpi;
use super::branches::{infer_skill_label, project_session_branches};
use super::calendar::DAY_MS;
use super::snapshot::{finalize_session_group, fold_group_updated_at};
use super::*;

#[test]
fn projection_classifies_failed_verification_as_blocker_with_report_id() {
    let summary = SessionSummary {
        id: "s1".into(),
        title: "Q3 Report".into(),
        updated_at: 42,
        project_id: None,
        workspace_root: None,
        pinned: false,
        archived: false,
        permission_mode: flowy_agent::PermissionMode::Auto,
        effective_permission_mode: flowy_agent::PermissionMode::Auto,
    };
    let lines = vec![
        ChatLine::Verification {
            report_id: "rep-001".into(),
            artifact_path: r"\\?\D:\Work\Q3.xlsx".into(),
            artifact_hash: "8f41c9e2aabbccdd".into(),
            ok: false,
            issues: vec![VerificationIssue {
                code: "FORMULA_ERR".into(),
                field: "Sheet1!B4".into(),
            }],
            semantic_hint: None,
            override_used: false,
            provenance_warnings: Vec::new(),
            source_session_id: None,
        },
        ChatLine::Verification {
            report_id: "rep-002".into(),
            artifact_path: r"D:\Work\Deck.pptx".into(),
            artifact_hash: "3c92a01b99887766".into(),
            ok: true,
            issues: vec![],
            semantic_hint: None,
            override_used: false,
            provenance_warnings: Vec::new(),
            source_session_id: None,
        },
    ];
    let contract = WorkContractProgress {
        work_id: "sub-01".into(),
        contract_revision: Some(1),
        required_labels: vec!["Q3.xlsx".into(), "Deck.pptx".into()],
        delivered_count: 1,
        missing_items: vec!["Q3.xlsx".into()],
        outcome: Some(SubmissionOutcome::Partial {
            missing: vec!["Q3.xlsx".into()],
        }),
    };
    let branches = project_session_branches(
        &summary,
        &lines,
        false,
        false,
        None,
        &[],
        &std::collections::BTreeSet::new(),
        Some(contract.clone()),
        &|k| k.to_owned(),
        |_| None,
    );
    assert_eq!(branches.len(), 2);
    assert!(branches.iter().any(|b| matches!(
        &b.phase,
        BranchPhase::NeedsApproval { report_id, issues, .. }
            if report_id == "rep-001" && issues.len() == 1
    )));
    assert!(branches.iter().any(|b| matches!(
        &b.phase,
        BranchPhase::Delivered { override_used: false, hash_short, .. }
            if hash_short == "3c92a01b"
    )));
    let blocker = branches
        .iter()
        .find(|b| matches!(b.phase, BranchPhase::NeedsApproval { .. }))
        .unwrap();
    assert!(!blocker.detail.contains(r"\\?\"));
    assert_eq!(blocker.work_progress, Some(contract));
}

#[test]
fn work_contract_progress_projects_partial_missing_and_dead_receipts_as_blockers()
 {
    let status = WorkStatus {
        work_id: "rcpt-42".into(),
        session_id: Some("s1".into()),
        submission_id: Some("sub-42".into()),
        contract_revision: Some(2),
        receipt_state: Some(ReceiptState::Dead),
        outcome: Some(SubmissionOutcome::Partial {
            missing: vec!["summary.docx".into()],
        }),
        required_items: vec![
            RequiredDeliverable {
                filename: Some("deck.pptx".into()),
                extension: "pptx".into(),
            },
            RequiredDeliverable {
                filename: Some("summary.docx".into()),
                extension: "docx".into(),
            },
        ],
        delivered_artifact_ids: vec!["art-1".into()],
        missing_items: vec!["summary.docx".into()],
    };
    let progress = WorkContractProgress::from_status(&status)
        .expect("non-empty contract produces progress");
    assert_eq!(progress.delivered_count, 1);
    assert_eq!(progress.required_labels, vec!["deck.pptx", "summary.docx"]);
    assert_eq!(progress.missing_items, vec!["summary.docx"]);

    let dead_phase = BranchPhase::Queued {
        receipt_id: "rcpt-42".into(),
        state: ReceiptState::Dead,
    };
    assert!(dead_phase.is_blocker());
    assert!(!dead_phase.is_running());

    let retrying_phase = BranchPhase::Queued {
        receipt_id: "rcpt-43".into(),
        state: ReceiptState::Retrying,
    };
    assert!(!retrying_phase.is_blocker());
    assert!(retrying_phase.is_running());
    assert!(BranchPhase::DeliveryFailed.is_blocker());
}

fn temp_board_root(tag: &str) -> std::path::PathBuf {
    let root = crate::test_support::temp_test_path(&format!("board-{tag}"));
    std::fs::create_dir_all(&root).unwrap();
    root
}

#[test]
fn idle_qa_session_keeps_kpi_donut_counts_consistent() {
    let summary = SessionSummary {
        id: "qa-1".into(),
        title: "Pure Q&A".into(),
        updated_at: 100,
        project_id: None,
        workspace_root: None,
        pinned: false,
        archived: false,
        permission_mode: flowy_agent::PermissionMode::Auto,
        effective_permission_mode: flowy_agent::PermissionMode::Auto,
    };
    let lines = vec![
        ChatLine::User {
            text: "What is 1 + 1?".into(),
            message_id: None,
            submission: None,
        },
        ChatLine::Assistant {
            text: "2".into(),
            message_id: None,
        },
    ];
    let branches = project_session_branches(
        &summary,
        &lines,
        false,
        false,
        None,
        &[],
        &std::collections::BTreeSet::new(),
        None,
        &|k| k.to_owned(),
        |_| None,
    );
    assert_eq!(branches.len(), 1);
    assert_eq!(branches[0].phase, BranchPhase::Idle);

    let mut kpi = BoardKpiSummary {
        total_sessions: 1,
        ..BoardKpiSummary::default()
    };
    for branch in &branches {
        accumulate_kpi(&mut kpi, branch);
    }
    assert_eq!(kpi.total_branches, 0);
    assert_eq!(
        kpi.total_branches,
        kpi.approval_count + kpi.running_count + kpi.delivered_count
    );
}

#[test]
fn orphan_receipt_for_deleted_session_surfaces_in_unassigned_group() {
    let root = temp_board_root("orphan-receipt");
    let queue = flowy_agent::AcceptanceQueue::new(root.clone());
    let orphan = queue
        .accept(Some("deleted-session-404"), "orphan task", 10)
        .unwrap();
    let unowned = queue.accept(None, "unassigned task", 20).unwrap();
    let handle = AgentHandle::with_config(
        root.clone(),
        flowy_agent::LlmConfig::default(),
    );
    let visible = vec![
        (orphan, ReceiptState::Queued),
        (unowned, ReceiptState::Dead),
    ];
    let snap = handle.build_board_snapshot(
        &visible,
        "Default space",
        "Background tasks",
        1,
        &|k| k.to_owned(),
    );
    let group = snap
        .sessions
        .iter()
        .find(|g| g.session_id == UNASSIGNED_QUEUE_SESSION_ID)
        .expect("orphan and unowned receipts surface in unassigned group");
    assert_eq!(group.title, "Background tasks");
    assert_eq!(group.workspace_display, "Default space");
    assert_eq!(group.branches.len(), 2);
    assert_eq!(group.total_branch_count, 2);
    assert_eq!(snap.kpi.total_branches, 2);
    assert_eq!(snap.kpi.running_count, 1);
    assert_eq!(snap.kpi.approval_count, 1);
    assert_eq!(
        snap.kpi.total_branches,
        snap.kpi.approval_count
            + snap.kpi.running_count
            + snap.kpi.delivered_count
    );
    drop(handle);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn kpi_counts_all_branches_and_retains_more_than_six_formal_deliverables() {
    let summary = SessionSummary {
        id: "many-1".into(),
        title: "Bulk Deliverables".into(),
        updated_at: 200,
        project_id: None,
        workspace_root: None,
        pinned: false,
        archived: false,
        permission_mode: flowy_agent::PermissionMode::Auto,
        effective_permission_mode: flowy_agent::PermissionMode::Auto,
    };
    let mut lines = Vec::new();
    for i in 0..8 {
        lines.push(ChatLine::FileChange {
            path: format!(r"D:\Work\report_{i}.docx"),
            change: flowy_agent::FileChangeKind::Add,
            added: 10,
            removed: 0,
            binary: false,
        });
    }
    lines.push(ChatLine::Verification {
        report_id: "rep-blocker".into(),
        artifact_path: r"D:\Work\summary.xlsx".into(),
        artifact_hash: "1122334455667788".into(),
        ok: false,
        issues: vec![VerificationIssue {
            code: "ERR".into(),
            field: "A1".into(),
        }],
        semantic_hint: None,
        override_used: false,
        provenance_warnings: Vec::new(),
        source_session_id: None,
    });
    let all_branches = project_session_branches(
        &summary,
        &lines,
        false,
        false,
        None,
        &[],
        &std::collections::BTreeSet::new(),
        None,
        &|k| k.to_owned(),
        |_| None,
    );
    let group = finalize_session_group(
        &summary,
        &lines,
        all_branches,
        &[],
        Vec::new(),
        false,
        None,
        None,
        "Default",
    );

    assert_eq!(group.group_kpi.total_branches, 9);
    assert_eq!(group.group_kpi.delivered_count, 8);
    assert_eq!(group.group_kpi.formal_deliverable_count, 8);
    assert_eq!(group.group_kpi.approval_count, 1);
    assert_eq!(group.group_kpi.doc_count, 8);
    assert_eq!(group.branches.len(), 9);
    assert_eq!(group.total_branch_count, 9);
    assert_eq!(group.total_file_count, 9);
    assert!(matches!(
        group.branches[0].phase,
        BranchPhase::NeedsApproval { .. }
    ));
}

#[test]
fn work_contract_progress_ignores_empty_completed_qa_outcome() {
    let status = WorkStatus {
        work_id: "qa-empty".into(),
        session_id: Some("s-qa".into()),
        submission_id: Some("sub-qa".into()),
        contract_revision: None,
        receipt_state: Some(ReceiptState::Completed),
        outcome: Some(SubmissionOutcome::Completed),
        required_items: Vec::new(),
        delivered_artifact_ids: Vec::new(),
        missing_items: Vec::new(),
    };
    assert!(
        WorkContractProgress::from_status(&status).is_none(),
        "pure Q&A with 0 required/delivered items must not render a 0/0 contract badge"
    );
}

#[test]
fn board_projection_redacts_secrets_in_receipt_and_qa_previews() {
    let summary = SessionSummary {
        id: "s-sec".into(),
        title: "check api_key=sk-secret-do-not-leak".into(),
        updated_at: 42,
        project_id: None,
        workspace_root: None,
        pinned: false,
        archived: false,
        permission_mode: flowy_agent::PermissionMode::Auto,
        effective_permission_mode: flowy_agent::PermissionMode::Auto,
    };
    let lines = vec![ChatLine::User {
        text: "Bearer tok_1234567890abcdef".into(),
        message_id: None,
        submission: None,
    }];
    let branches = project_session_branches(
        &summary,
        &lines,
        false,
        false,
        None,
        &[],
        &std::collections::BTreeSet::new(),
        None,
        &|k| k.to_owned(),
        |_| None,
    );
    assert!(!branches[0].deliverable_name.contains("sk-secret"));
    assert!(!branches[0].detail.contains("tok_1234567890abcdef"));

    // Running tool call target & DeliveryFailed projection.
    let running_lines = vec![ChatLine::ToolCall {
        call_id: "t1".into(),
        name: "shell".into(),
        target: "API_KEY=sk-live-secret-999999 curl https://user:pass@host"
            .into(),
        running: true,
    }];
    let en_localize = |k: &str| match k {
        "chat.status_running" => "Running".into(),
        "chat.thinking" => "Thinking".into(),
        other => other.to_owned(),
    };
    let running_branches = project_session_branches(
        &summary,
        &running_lines,
        true,
        true,
        Some(&flowy_agent::BranchHeartbeat {
            last_completed: Some("read config".into()),
            last_completed_at_ms: Some(123),
            current_action: "running shell".into(),
            next_check_hint: None,
            awaiting_evidence: false,
        }),
        &[],
        &std::collections::BTreeSet::new(),
        None,
        &en_localize,
        |_| None,
    );
    assert!(
        running_branches
            .iter()
            .any(|b| matches!(b.phase, BranchPhase::DeliveryFailed))
    );
    let live = running_branches
        .iter()
        .find(|b| matches!(b.phase, BranchPhase::Running { .. }))
        .expect("live branch");
    assert!(live.detail.contains("read config · running shell"));
    assert!(!live.detail.contains("sk-live-secret-999999"));
    assert!(!live.detail.contains("user:pass"));

    let zh_localize = |k: &str| match k {
        "chat.status_running" => "运行中".into(),
        "chat.thinking" => "思考中".into(),
        other => other.to_owned(),
    };
    let zh_branches = project_session_branches(
        &summary,
        &running_lines,
        true,
        false,
        Some(&flowy_agent::BranchHeartbeat {
            last_completed: Some("read config".into()),
            last_completed_at_ms: Some(123),
            current_action: "evaluating tool evidence".into(),
            next_check_hint: Some("raw hint".into()),
            awaiting_evidence: false,
        }),
        &[],
        &std::collections::BTreeSet::new(),
        None,
        &zh_localize,
        |_| None,
    );
    let zh_live = zh_branches
        .iter()
        .find(|b| matches!(b.phase, BranchPhase::Running { .. }))
        .expect("zh live branch");
    assert_eq!(zh_live.detail, "read config · 运行中");
    assert!(!zh_live.detail.contains("evaluating tool evidence"));

    let thinking_branches = project_session_branches(
        &summary,
        &[],
        true,
        false,
        Some(&flowy_agent::BranchHeartbeat {
            last_completed: None,
            last_completed_at_ms: None,
            current_action: "thinking".into(),
            next_check_hint: None,
            awaiting_evidence: false,
        }),
        &[],
        &std::collections::BTreeSet::new(),
        None,
        &zh_localize,
        |_| None,
    );
    let thinking_live = thinking_branches
        .iter()
        .find(|b| matches!(b.phase, BranchPhase::Running { .. }))
        .expect("thinking live branch");
    assert_eq!(thinking_live.detail, "思考中");
}

#[test]
fn normalize_epoch_ms_and_daily_7d_handle_ms_seconds_and_archived_exclusion() {
    let now_ms = 1_760_000_000_000_u64;
    // Legacy Unix seconds are upgraded to ms; ms timestamps stay unchanged.
    assert_eq!(normalize_epoch_ms(1_760_000_000), 1_760_000_000_000);
    assert_eq!(normalize_epoch_ms(now_ms), now_ms);
    assert_eq!(normalize_epoch_ms(0), 0);

    assert!(!is_older_than_7d_in_tz(now_ms - DAY_MS, now_ms, 0));
    assert!(is_older_than_7d_in_tz(now_ms - 8 * DAY_MS, now_ms, 0));
    assert!(!is_older_than_7d_in_tz(0, now_ms, 0));

    let make_group =
        |id: &str, updated_at: u64, active: bool, archived: bool| {
            SessionBoardGroup {
                session_id: id.into(),
                title: id.into(),
                workspace_name: None,
                workspace_display: String::new(),
                updated_at,
                pinned: false,
                archived,
                preview: None,
                assistant_summary: None,
                branches: Vec::new(),
                workspace_changes: Vec::new(),
                child_workers: Vec::new(),
                total_branch_count: 0,
                total_file_count: 0,
                session_contract: None,
                has_blocker: false,
                has_delivered: false,
                is_running: active,
                is_active: active,
                group_kpi: BoardKpiSummary::default(),
                ..SessionBoardGroup::default()
            }
        };
    let g_today = make_group("today", now_ms - 60_000, true, false);
    let g_legacy_2d =
        make_group("two-days", (now_ms - 2 * DAY_MS) / 1_000, false, false);
    let g_old = make_group("old", now_ms - 9 * DAY_MS, false, false);
    let g_archived = make_group("arch", now_ms - 10_000, false, true);
    let refs = vec![&g_today, &g_legacy_2d, &g_old, &g_archived];

    let kpi = BoardKpiSummary::from_groups(&refs);
    assert_eq!(kpi.total_sessions, 3);
    assert_eq!(kpi.active_sessions, 1);
    assert_eq!(kpi.archived_sessions, 1);

    let buckets = compute_daily_7d_in_tz(&refs, now_ms, 0);
    assert_eq!(buckets.len(), 7);
    assert_eq!(buckets[6].day_offset, 0);
    assert_eq!(buckets[6].active_or_blocked, 1);
    assert_eq!(buckets[6].completed_or_delivered, 0);
    assert_eq!(buckets[4].day_offset, 2);
    assert_eq!(buckets[4].completed_or_delivered, 1);
    let total: usize = buckets.iter().map(DailyActivityBucket::total).sum();
    assert_eq!(
        total, 2,
        "older-than-7d and archived sessions stay out of 7d chart"
    );
}

#[test]
fn duplicate_basenames_disambiguate_and_classify_code_web_deliverables() {
    let summary = SessionSummary {
        id: "web-1".into(),
        title: "Portfolio Site".into(),
        updated_at: 1_760_000_000_000,
        project_id: None,
        workspace_root: None,
        pinned: false,
        archived: false,
        permission_mode: flowy_agent::PermissionMode::Auto,
        effective_permission_mode: flowy_agent::PermissionMode::Auto,
    };
    let lines = vec![
        ChatLine::FileChange {
            path: r"D:\Site\src\styles\tokens.css".into(),
            change: flowy_agent::FileChangeKind::Add,
            added: 40,
            removed: 0,
            binary: false,
        },
        ChatLine::FileChange {
            path: r"D:\Site\dist\tokens.css".into(),
            change: flowy_agent::FileChangeKind::Add,
            added: 40,
            removed: 0,
            binary: false,
        },
        // Monorepo same-parent paths & cross-drive files must both be
        // preserved and disambiguated without dropping real deliverables.
        ChatLine::FileChange {
            path: r"D:\Backup\dist\tokens.css".into(),
            change: flowy_agent::FileChangeKind::Add,
            added: 40,
            removed: 0,
            binary: false,
        },
        ChatLine::FileChange {
            path: r"C:\index.html".into(),
            change: flowy_agent::FileChangeKind::Add,
            added: 20,
            removed: 0,
            binary: false,
        },
        ChatLine::FileChange {
            path: r"D:\index.html".into(),
            change: flowy_agent::FileChangeKind::Add,
            added: 20,
            removed: 0,
            binary: false,
        },
    ];
    let contract = WorkContractProgress {
        work_id: "web-contract".into(),
        contract_revision: Some(1),
        required_labels: vec!["tokens.css".into(), "index.html".into()],
        delivered_count: 2,
        missing_items: Vec::new(),
        outcome: Some(SubmissionOutcome::Completed),
    };
    let branches = project_session_branches(
        &summary,
        &lines,
        false,
        false,
        None,
        &[],
        &std::collections::BTreeSet::new(),
        Some(contract),
        &|k| k.to_owned(),
        |_| None,
    );
    let names: Vec<&str> = branches
        .iter()
        .map(|b| b.deliverable_name.as_str())
        .collect();
    assert_eq!(
        branches.len(),
        5,
        "no distinct deliverable may be dropped: {names:?}"
    );
    assert!(names.contains(&"styles/tokens.css"), "{names:?}");
    assert!(names.contains(&"Site/dist/tokens.css"), "{names:?}");
    assert!(names.contains(&"Backup/dist/tokens.css"), "{names:?}");
    assert!(names.contains(&"C:/index.html"), "{names:?}");
    assert!(names.contains(&"D:/index.html"), "{names:?}");
    assert!(
        branches
            .iter()
            .all(|b| b.format == DeliverableFormat::CodeWeb
                && !b.is_workspace_change)
    );

    let mut kpi = BoardKpiSummary::default();
    for b in &branches {
        accumulate_kpi(&mut kpi, b);
    }
    assert_eq!(kpi.code_count, 5);
    assert_eq!(kpi.formal_deliverable_count, 5);
    assert_eq!(kpi.workspace_change_count, 0);
    assert_eq!(kpi.other_count, 0);

    // Without a contract, unverified CodeWeb changes still disambiguate
    // cleanly but bucket as workspace changes.
    let uncontracted = project_session_branches(
        &summary,
        &lines,
        false,
        false,
        None,
        &[],
        &std::collections::BTreeSet::new(),
        None,
        &|k| k.to_owned(),
        |_| None,
    );
    assert!(uncontracted.iter().all(|b| b.is_workspace_change));
    let mut wc_kpi = BoardKpiSummary::default();
    for b in &uncontracted {
        accumulate_kpi(&mut wc_kpi, b);
    }
    assert_eq!(wc_kpi.workspace_change_count, 5);
    assert_eq!(wc_kpi.code_count, 0);
    assert_eq!(wc_kpi.formal_deliverable_count, 0);
}

#[test]
fn local_calendar_7d_buckets_respect_tz_midnight_and_match_day_filter() {
    // UTC+8 = +28800s.
    // now = 2026-11-26 01:00:00 +08:00 (2026-11-25 17:00:00Z).
    let tz = 8 * 3600;
    let utc_ms = |y: i32, m: u32, d: u32, h: u32, min: u32| -> u64 {
        let dt = chrono::FixedOffset::east_opt(tz)
            .unwrap()
            .with_ymd_and_hms(y, m, d, h, min, 0)
            .single()
            .unwrap();
        u64::try_from(dt.timestamp_millis()).unwrap()
    };
    let now_ms = utc_ms(2026, 11, 26, 1, 0);
    let make_group =
        |id: &str, updated_at: u64, active: bool| SessionBoardGroup {
            session_id: id.into(),
            title: id.into(),
            workspace_name: None,
            workspace_display: String::new(),
            updated_at,
            pinned: false,
            archived: false,
            preview: None,
            assistant_summary: None,
            branches: Vec::new(),
            workspace_changes: Vec::new(),
            child_workers: Vec::new(),
            total_branch_count: 0,
            total_file_count: 0,
            session_contract: None,
            has_blocker: false,
            has_delivered: false,
            is_running: active,
            is_active: active,
            group_kpi: BoardKpiSummary::default(),
            ..SessionBoardGroup::default()
        };

    // 23:30 yesterday vs 00:30 today (1h apart) MUST land in distinct local days.
    let g_yesterday = make_group("yest", utc_ms(2026, 11, 25, 23, 30), false);
    let g_today = make_group("today", utc_ms(2026, 11, 26, 0, 30), true);
    // Minor future clock skew clamps to Today so chart and list never disagree.
    let g_skew = make_group("skew", utc_ms(2026, 11, 26, 3, 0), false);
    // Exactly 6 local days ago (11/20) stays in 7d window; 7 days ago (11/19) folds out.
    let g_day6 = make_group("day6", utc_ms(2026, 11, 20, 9, 0), false);
    let g_day7 = make_group("day7", utc_ms(2026, 11, 19, 23, 59), false);

    let refs = vec![&g_yesterday, &g_today, &g_skew, &g_day6, &g_day7];
    let buckets = compute_daily_7d_in_tz(&refs, now_ms, tz);
    assert_eq!(buckets.len(), 7);
    assert_eq!(buckets[6].date_key, (2026, 11, 26));
    assert_eq!((buckets[6].month, buckets[6].day), (11, 26));
    assert_eq!(buckets[6].active_or_blocked, 1);
    assert_eq!(buckets[6].completed_or_delivered, 1);

    assert_eq!(buckets[5].date_key, (2026, 11, 25));
    assert_eq!(buckets[5].completed_or_delivered, 1);

    assert_eq!(buckets[0].date_key, (2026, 11, 20));
    assert_eq!(buckets[0].completed_or_delivered, 1);

    // Invariant: for every bucket, matches_day_filter count == bucket.total().
    for bucket in &buckets {
        let matched = refs
            .iter()
            .filter(|g| {
                matches_day_filter(g.updated_at, now_ms, tz, bucket.date_key)
            })
            .count();
        assert_eq!(
            matched,
            bucket.total(),
            "day {:?} filter count must equal chart bucket count",
            bucket.date_key
        );
    }

    assert!(!is_older_than_7d_in_tz(g_day6.updated_at, now_ms, tz));
    assert!(is_older_than_7d_in_tz(g_day7.updated_at, now_ms, tz));
    assert!(!is_older_than_7d_in_tz(g_skew.updated_at, now_ms, tz));

    // Cross-year boundary: 2026-01-02 looks back cleanly into 2025-12-27.
    let jan2_ms = utc_ms(2026, 1, 2, 10, 0);
    let dec27 = make_group("dec27", utc_ms(2025, 12, 27, 15, 0), false);
    let year_buckets = compute_daily_7d_in_tz(&[&dec27], jan2_ms, tz);
    assert_eq!(year_buckets[0].date_key, (2025, 12, 27));
    assert_eq!(year_buckets[0].completed_or_delivered, 1);
}

#[test]
fn pr2b_board_folds_router_child_works_and_strict_receipts_without_unassigned_leak()
 {
    let parent = SessionSummary {
        id: "r-parent".into(),
        title: "Qinghe Router".into(),
        updated_at: 1_760_000_000_000,
        project_id: None,
        workspace_root: None,
        pinned: false,
        archived: false,
        permission_mode: flowy_agent::PermissionMode::Auto,
        effective_permission_mode: flowy_agent::PermissionMode::Auto,
    };
    let w1_id = "w-delivered-1".to_owned();
    let w2_id = "w-pending-2".to_owned();

    let child_works = vec![
        flowy_agent::ChildWorkSummary {
            work_id: w1_id.clone(),
            root_session_id: parent.id.clone(),
            title: "Build slides".into(),
            state: flowy_agent::ChildWorkState::Delivered,
            access_mode: flowy_agent::WorkAccessMode::ReadWrite,
            origin: flowy_agent::SessionOrigin::Home,
            workspace_root: None,
            turn_status: TurnStatus::Completed,
            updated_at: 1_760_000_001_000,
            contract_revision: Some(1),
            delivered_artifact_ids: vec!["art-1".into()],
            verified_passed: false,
            missing_items: Vec::new(),
            objects: Vec::new(),
            last_stop_handoff: None,
            heartbeat: None,
            pending_cards: Vec::new(),
        },
        flowy_agent::ChildWorkSummary {
            work_id: w2_id.clone(),
            root_session_id: parent.id.clone(),
            title: "Update quote".into(),
            state: flowy_agent::ChildWorkState::AwaitingApproval,
            access_mode: flowy_agent::WorkAccessMode::ReadWrite,
            origin: flowy_agent::SessionOrigin::Home,
            workspace_root: None,
            turn_status: TurnStatus::WaitingForUser,
            updated_at: 1_760_000_002_000,
            contract_revision: Some(1),
            delivered_artifact_ids: Vec::new(),
            verified_passed: false,
            missing_items: Vec::new(),
            objects: Vec::new(),
            last_stop_handoff: None,
            heartbeat: None,
            pending_cards: vec![flowy_agent::PendingCard::ToolApproval {
                card_id: "card-w2".into(),
                tool_name: "powershell".into(),
                command_preview: "Remove-Item ./tmp".into(),
                args_hash: "deadbeef".into(),
                risk_reason: "deletes files".into(),
                target_summary: "workspace".into(),
                created_at_ms: 1_760_000_002_000,
            }],
        },
    ];

    // Child W1 delivered a verified pptx; child W2 has a queued strict receipt + approval card.
    let mut child_lines: HashMap<&str, Vec<ChatLine>> = HashMap::new();
    child_lines.insert(
        w1_id.as_str(),
        vec![ChatLine::Verification {
            report_id: "rep-w1".into(),
            artifact_path: r"D:\Work\Qinghe.pptx".into(),
            artifact_hash: "aabbccdd11223344".into(),
            ok: true,
            issues: Vec::new(),
            semantic_hint: None,
            override_used: false,
            provenance_warnings: Vec::new(),
            source_session_id: Some(w1_id.clone()),
        }],
    );
    child_lines.insert(w2_id.as_str(), Vec::new());

    let root = temp_board_root("pr2b-router-fold");
    let queue = flowy_agent::AcceptanceQueue::new(root.clone());
    let w2_strict_receipt = queue
        .accept_strict(
            &w2_id,
            "worker 2 strict work",
            Some("req-w2"),
            1_760_000_002_000,
        )
        .unwrap();
    let legacy_unassigned_receipt = queue
        .accept(None, "legacy unassigned task", 1_760_000_003_000)
        .unwrap();

    let mut receipts_by_session: HashMap<
        Option<String>,
        Vec<(AcceptedMessage, ReceiptState)>,
    > = HashMap::new();
    receipts_by_session.insert(
        Some(w2_id.clone()),
        vec![(w2_strict_receipt, ReceiptState::Queued)],
    );
    receipts_by_session.insert(
        None,
        vec![(legacy_unassigned_receipt, ReceiptState::Queued)],
    );

    let (child_branches, _) = crate::router_projection::project_router_children(
        &parent,
        &child_works,
        &std::collections::BTreeSet::new(),
        &|k| k.to_owned(),
        |wid| child_lines.get(wid).cloned().unwrap_or_default(),
        |wid| {
            receipts_by_session
                .remove(&Some(wid.to_owned()))
                .unwrap_or_default()
        },
        |_| None,
    );
    let _ = std::fs::remove_dir_all(&root);

    // Child W2's strict receipt was drained into parent Router and never left in unassigned!
    assert!(
        !receipts_by_session.contains_key(&Some(w2_id.clone())),
        "child strict_target receipt must be consumed by parent Router group"
    );
    assert_eq!(
        receipts_by_session.get(&None).map(Vec::len),
        Some(1),
        "truly unassigned legacy receipt must remain in unassigned bucket"
    );

    // Verify folded branches carry W1's delivered PPTX, W2's queued receipt,
    // W2's approval blocker, and preserve each child's `owner_session_id`.
    assert!(child_branches.iter().any(|b| {
        b.id.starts_with(&format!("work:{w1_id}:"))
            && b.owner_session_id.as_deref() == Some(w1_id.as_str())
            && matches!(b.phase, BranchPhase::Delivered { .. })
            && b.format == DeliverableFormat::Slides
    }));
    assert!(child_branches.iter().any(|b| {
        b.id.starts_with(&format!("work:{w2_id}:"))
            && b.owner_session_id.as_deref() == Some(w2_id.as_str())
            && matches!(b.phase, BranchPhase::Queued { .. })
    }));
    assert!(child_branches.iter().any(|b| {
        b.id == format!("work:{w2_id}:approval")
            && b.owner_session_id.as_deref() == Some(w2_id.as_str())
            && matches!(b.phase, BranchPhase::NeedsApproval { .. })
    }));

    // KPI counts each folded branch strictly once.
    let mut kpi = BoardKpiSummary::default();
    for b in &child_branches {
        accumulate_kpi(&mut kpi, b);
    }
    assert_eq!(kpi.delivered_count, 1);
    assert_eq!(kpi.slides_count, 1);
    assert_eq!(kpi.running_count, 1);
    assert_eq!(kpi.approval_count, 1);
    assert_eq!(kpi.total_branches, 3);

    // PR #497 coupling: an 8-day-old Router whose child Worker updated today
    // must land inside the 7-day local calendar window ("today" bucket),
    // never folded behind "older than 7 days".
    let tz = 8 * 3600;
    let now_ms = 1_760_000_000_000_u64;
    let old_parent_ms = now_ms - 8 * DAY_MS;
    let mut today_child = child_works[0].clone();
    today_child.updated_at = now_ms - 60_000;
    let folded_ts = fold_group_updated_at(old_parent_ms, &[today_child]);
    assert_eq!(folded_ts, now_ms - 60_000);
    assert!(!is_older_than_7d_in_tz(folded_ts, now_ms, tz));
    assert!(is_older_than_7d_in_tz(old_parent_ms, now_ms, tz));
    let group = SessionBoardGroup {
        session_id: parent.id,
        title: parent.title,
        workspace_name: None,
        workspace_display: String::new(),
        updated_at: folded_ts,
        pinned: false,
        archived: false,
        preview: None,
        assistant_summary: None,
        branches: child_branches,
        workspace_changes: Vec::new(),
        child_workers: Vec::new(),
        total_branch_count: 3,
        total_file_count: 1,
        session_contract: None,
        has_blocker: true,
        has_delivered: true,
        is_running: true,
        is_active: true,
        group_kpi: kpi,
        ..SessionBoardGroup::default()
    };
    let buckets = compute_daily_7d_in_tz(&[&group], now_ms, tz);
    let today = buckets.last().unwrap();
    assert_eq!(today.active_or_blocked, 1);
    assert!(matches_day_filter(folded_ts, now_ms, tz, today.date_key));
    assert!(!matches_day_filter(
        old_parent_ms,
        now_ms,
        tz,
        today.date_key
    ));
}

#[test]
fn deliverable_format_splits_pdf_and_markdown_from_doc() {
    assert_eq!(
        DeliverableFormat::from_path(r"D:\Docs\notes_q4.md"),
        DeliverableFormat::Markdown
    );
    assert_eq!(DeliverableFormat::Markdown.tag(), "MD");
    assert_eq!(
        DeliverableFormat::from_path("/tmp/readme.markdown"),
        DeliverableFormat::Markdown
    );
    assert_eq!(
        DeliverableFormat::from_path("/tmp/log.txt"),
        DeliverableFormat::Markdown
    );

    assert_eq!(
        DeliverableFormat::from_path(r"D:\Docs\brief.pdf"),
        DeliverableFormat::Pdf
    );
    assert_eq!(DeliverableFormat::Pdf.tag(), "PDF");

    assert_eq!(
        DeliverableFormat::from_path(r"D:\Docs\report.docx"),
        DeliverableFormat::Doc
    );
    assert_eq!(DeliverableFormat::Doc.tag(), "DOCX");

    assert_eq!(
        infer_skill_label(DeliverableFormat::Pdf, None),
        SkillLabel::Key("deliverables.kind_document")
    );
    assert_eq!(
        infer_skill_label(DeliverableFormat::Markdown, None),
        SkillLabel::Key("deliverables.kind_document")
    );
}

#[test]
fn busy_turn_with_running_receipt_emits_only_one_running_branch_and_absorbs_contract()
 {
    let root = temp_board_root("p04-running-dedup");
    let queue = flowy_agent::AcceptanceQueue::new(root.clone());
    let running_receipt = queue
        .accept(Some("s-busy"), "generate quarterly sheet", 100)
        .unwrap();
    let queued_receipt = queue
        .accept(Some("s-busy"), "follow-up check", 200)
        .unwrap();
    let dead_receipt =
        queue.accept(Some("s-busy"), "stale failure", 300).unwrap();

    let summary = SessionSummary {
        id: "s-busy".into(),
        title: "Busy Task".into(),
        updated_at: 400,
        project_id: None,
        workspace_root: None,
        pinned: false,
        archived: false,
        permission_mode: flowy_agent::PermissionMode::Auto,
        effective_permission_mode: flowy_agent::PermissionMode::Auto,
    };
    let running_status = WorkStatus {
        work_id: running_receipt.id.clone(),
        session_id: Some("s-busy".into()),
        submission_id: Some("sub-running".into()),
        contract_revision: Some(1),
        receipt_state: Some(ReceiptState::Running),
        outcome: None,
        required_items: vec![RequiredDeliverable {
            filename: Some("sales_q4.xlsx".into()),
            extension: "xlsx".into(),
        }],
        delivered_artifact_ids: Vec::new(),
        missing_items: vec!["sales_q4.xlsx".into()],
    };

    let branches = project_session_branches(
        &summary,
        &[],
        true,
        false,
        None,
        &[
            (running_receipt.clone(), ReceiptState::Running),
            (queued_receipt.clone(), ReceiptState::Queued),
            (dead_receipt.clone(), ReceiptState::Dead),
        ],
        &std::collections::BTreeSet::new(),
        None,
        &|k| k.to_owned(),
        |wid| (wid == running_receipt.id).then(|| running_status.clone()),
    );
    let _ = std::fs::remove_dir_all(&root);

    let live_running: Vec<&WorkBranchSummary> = branches
        .iter()
        .filter(|b| {
            matches!(b.phase, BranchPhase::Running { .. })
                || matches!(
                    b.phase,
                    BranchPhase::Queued {
                        state: ReceiptState::Running,
                        ..
                    }
                )
        })
        .collect();
    assert_eq!(
        live_running.len(),
        1,
        "busy turn + ReceiptState::Running receipt must emit ONLY 1 running branch"
    );
    assert_eq!(live_running[0].id, "s-busy-live");
    assert_eq!(
        live_running[0]
            .work_progress
            .as_ref()
            .map(|wp| wp.work_id.as_str()),
        Some(running_receipt.id.as_str()),
        "live branch must absorb work_progress from the Running receipt"
    );

    assert!(branches.iter().any(|b| matches!(
        &b.phase,
        BranchPhase::Queued { receipt_id, state: ReceiptState::Queued }
            if receipt_id == &queued_receipt.id
    )));
    assert!(branches.iter().any(|b| matches!(
        &b.phase,
        BranchPhase::Queued { receipt_id, state: ReceiptState::Dead }
            if receipt_id == &dead_receipt.id
    )));
}

#[test]
fn heuristic_separates_workspace_changes_from_formal_deliverables_and_preserves_over_six()
 {
    let summary = SessionSummary {
        id: "s-split".into(),
        title: "Q4 Financials".into(),
        updated_at: 1_760_000_000_000,
        project_id: None,
        workspace_root: None,
        pinned: false,
        archived: false,
        permission_mode: flowy_agent::PermissionMode::Auto,
        effective_permission_mode: flowy_agent::PermissionMode::Auto,
    };
    let mut lines = vec![
        ChatLine::FileChange {
            path: r"D:\Work\_build_xlsx.py".into(),
            change: flowy_agent::FileChangeKind::Add,
            added: 80,
            removed: 0,
            binary: false,
        },
        ChatLine::FileChanges {
            files: vec![
                flowy_agent::FileEntry {
                    path: r"D:\Work\sales_q4.xlsx".into(),
                    change: flowy_agent::FileChangeKind::Add,
                    added: 1,
                    removed: 0,
                    binary: true,
                },
                flowy_agent::FileEntry {
                    path: r"D:\Work\notes_q4.md".into(),
                    change: flowy_agent::FileChangeKind::Add,
                    added: 20,
                    removed: 0,
                    binary: false,
                },
                flowy_agent::FileEntry {
                    path: r"D:\Work\brief_q4.pdf".into(),
                    change: flowy_agent::FileChangeKind::Add,
                    added: 1,
                    removed: 0,
                    binary: true,
                },
                flowy_agent::FileEntry {
                    path: r"D:\Work\dashboard.html".into(),
                    change: flowy_agent::FileChangeKind::Add,
                    added: 50,
                    removed: 0,
                    binary: false,
                },
            ],
        },
    ];
    // Add 4 more formal markdown notes so total formal deliverables > 6.
    for i in 0..4 {
        lines.push(ChatLine::FileChange {
            path: format!(r"D:\Work\appendix_{i}.md"),
            change: flowy_agent::FileChangeKind::Add,
            added: 5,
            removed: 0,
            binary: false,
        });
    }
    // Explicitly verified script stays formal even though it's CodeWeb.
    lines.push(ChatLine::Verification {
        report_id: "rep-py".into(),
        artifact_path: r"D:\Work\verified_chart.py".into(),
        artifact_hash: "deadbeef12345678".into(),
        ok: true,
        issues: Vec::new(),
        semantic_hint: None,
        override_used: false,
        provenance_warnings: Vec::new(),
        source_session_id: None,
    });

    let contract = WorkContractProgress {
        work_id: "sub-q4".into(),
        contract_revision: Some(1),
        required_labels: vec!["sales_q4.xlsx".into(), "DASHBOARD.HTML".into()],
        delivered_count: 2,
        missing_items: Vec::new(),
        outcome: Some(SubmissionOutcome::Completed),
    };

    let all_branches = project_session_branches(
        &summary,
        &lines,
        false,
        false,
        None,
        &[],
        &std::collections::BTreeSet::new(),
        Some(contract.clone()),
        &|k| k.to_owned(),
        |_| None,
    );
    let group = finalize_session_group(
        &summary,
        &lines,
        all_branches,
        &[],
        Vec::new(),
        false,
        Some(contract),
        None,
        "Default",
    );

    // `_build_xlsx.py` (unverified, uncontracted CodeWeb) goes to workspace_changes.
    assert_eq!(group.workspace_changes.len(), 1);
    assert_eq!(
        group.workspace_changes[0].deliverable_name,
        "_build_xlsx.py"
    );
    assert!(group.workspace_changes[0].is_workspace_change);

    // All 9 formal deliverables (`sales_q4.xlsx`, 5 `.md`, `brief_q4.pdf`,
    // contracted `dashboard.html`, verified `verified_chart.py`) remain
    // in `group.branches` without capping at 6.
    assert_eq!(group.branches.len(), 9);
    assert_eq!(group.total_branch_count, 9);
    assert!(
        group
            .branches
            .iter()
            .any(|b| b.deliverable_name == "sales_q4.xlsx")
    );
    assert!(
        group
            .branches
            .iter()
            .any(|b| b.deliverable_name == "notes_q4.md")
    );
    assert!(
        group
            .branches
            .iter()
            .any(|b| b.deliverable_name == "dashboard.html")
    );
    assert!(
        group
            .branches
            .iter()
            .any(|b| b.deliverable_name == "verified_chart.py")
    );
    assert_eq!(group.group_kpi.sheet_count, 1);
    assert_eq!(group.group_kpi.pdf_count, 1);
    assert_eq!(group.group_kpi.markdown_count, 5);
    assert_eq!(group.group_kpi.code_count, 2);
    assert_eq!(group.group_kpi.formal_deliverable_count, 9);
    assert_eq!(group.group_kpi.workspace_change_count, 1);
    assert_eq!(group.group_kpi.delivered_count, 9);

    // A session with ONLY workspace changes falls back to Idle in `branches`
    // so Flowchart Modal stays openable without reporting false delivery.
    let scratch_only_lines = vec![ChatLine::FileChange {
        path: r"D:\Work\_build_xlsx.py".into(),
        change: flowy_agent::FileChangeKind::Add,
        added: 20,
        removed: 0,
        binary: false,
    }];
    let scratch_branches = project_session_branches(
        &summary,
        &scratch_only_lines,
        false,
        false,
        None,
        &[],
        &std::collections::BTreeSet::new(),
        None,
        &|k| k.to_owned(),
        |_| None,
    );
    let scratch_group = finalize_session_group(
        &summary,
        &scratch_only_lines,
        scratch_branches,
        &[],
        Vec::new(),
        false,
        None,
        None,
        "Default",
    );
    assert_eq!(scratch_group.workspace_changes.len(), 1);
    assert_eq!(scratch_group.branches.len(), 1);
    assert_eq!(scratch_group.branches[0].phase, BranchPhase::Idle);
    assert!(!scratch_group.has_delivered);
    assert!(!scratch_group.is_delivered_settled());
    assert_eq!(scratch_group.total_file_count, 0);
    assert_eq!(scratch_group.group_kpi.workspace_change_count, 1);
    assert_eq!(scratch_group.group_kpi.formal_deliverable_count, 0);
}

#[test]
fn is_delivered_settled_and_has_formal_format_enforce_state_invariants() {
    let formal_pdf = WorkBranchSummary {
        id: "b-pdf".into(),
        owner_session_id: None,
        skill_label: SkillLabel::Key("deliverables.kind_document"),
        phase: BranchPhase::Delivered {
            override_used: false,
            hash_short: "abcd1234".into(),
            provenance_warnings: Vec::new(),
        },
        deliverable_name: "brief.pdf".into(),
        deliverable_path: Some(r"D:\Docs\brief.pdf".into()),
        format: DeliverableFormat::Pdf,
        is_workspace_change: false,
        progress_pct: 100.0,
        detail: String::new(),
        work_progress: None,
    };
    let scratch_py = WorkBranchSummary {
        id: "b-py".into(),
        owner_session_id: None,
        skill_label: SkillLabel::Key("deliverables.kind_code"),
        phase: BranchPhase::Delivered {
            override_used: false,
            hash_short: String::new(),
            provenance_warnings: Vec::new(),
        },
        deliverable_name: "_helper.py".into(),
        deliverable_path: Some(r"D:\Docs\_helper.py".into()),
        format: DeliverableFormat::CodeWeb,
        is_workspace_change: true,
        progress_pct: 100.0,
        detail: String::new(),
        work_progress: None,
    };
    let mut group = SessionBoardGroup {
        session_id: "s-settled".into(),
        title: "Brief".into(),
        workspace_name: None,
        workspace_display: String::new(),
        updated_at: 1_760_000_000_000,
        pinned: false,
        archived: false,
        preview: None,
        assistant_summary: None,
        branches: vec![formal_pdf],
        workspace_changes: vec![scratch_py],
        child_workers: Vec::new(),
        total_branch_count: 1,
        total_file_count: 1,
        session_contract: None,
        has_blocker: false,
        has_delivered: true,
        is_running: false,
        is_active: false,
        group_kpi: BoardKpiSummary::default(),
        ..SessionBoardGroup::default()
    };

    assert!(group.is_delivered_settled());
    assert!(group.has_formal_format(DeliverableFormat::Pdf));
    assert!(!group.has_formal_format(DeliverableFormat::CodeWeb));

    group.has_blocker = true;
    assert!(!group.is_delivered_settled());

    group.has_blocker = false;
    group.is_running = true;
    assert!(!group.is_delivered_settled());

    group.is_running = false;
    group.archived = true;
    assert!(!group.is_delivered_settled());
}

#[test]
fn router_group_populates_child_workers_assistant_summary_and_session_kpis() {
    let now_ms = 1_760_000_000_000_u64;
    let tz = 8 * 3600;
    let parent = SessionSummary {
        id: "r-main".into(),
        title: "Q4 Dispatch".into(),
        updated_at: now_ms - 10_000,
        project_id: None,
        workspace_root: None,
        pinned: false,
        archived: false,
        permission_mode: flowy_agent::PermissionMode::Auto,
        effective_permission_mode: flowy_agent::PermissionMode::Auto,
    };
    let long_secret_reply = format!(
        "**Summary** api_key=sk-secret-do-not-leak {}",
        "a".repeat(520)
    );
    let parent_lines = vec![
        ChatLine::User {
            text: "Prepare Q4 pack".into(),
            message_id: None,
            submission: None,
        },
        ChatLine::Assistant {
            text: "old reply".into(),
            message_id: None,
        },
        ChatLine::Assistant {
            text: long_secret_reply,
            message_id: None,
        },
    ];

    let w1_id = "w-slides".to_owned();
    let w2_id = "w-approval".to_owned();
    let child_works = vec![
        flowy_agent::ChildWorkSummary {
            work_id: w1_id.clone(),
            root_session_id: parent.id.clone(),
            title: "Slides Worker".into(),
            state: flowy_agent::ChildWorkState::Delivered,
            access_mode: flowy_agent::WorkAccessMode::ReadWrite,
            origin: flowy_agent::SessionOrigin::Home,
            workspace_root: None,
            turn_status: TurnStatus::Completed,
            updated_at: now_ms - 5_000,
            contract_revision: Some(1),
            delivered_artifact_ids: vec!["art-1".into()],
            verified_passed: false,
            missing_items: Vec::new(),
            objects: Vec::new(),
            last_stop_handoff: None,
            heartbeat: None,
            pending_cards: Vec::new(),
        },
        flowy_agent::ChildWorkSummary {
            work_id: w2_id.clone(),
            root_session_id: parent.id.clone(),
            title: "Audit Worker".into(),
            state: flowy_agent::ChildWorkState::AwaitingApproval,
            access_mode: flowy_agent::WorkAccessMode::ReadWrite,
            origin: flowy_agent::SessionOrigin::Home,
            workspace_root: None,
            turn_status: TurnStatus::WaitingForUser,
            updated_at: now_ms - 2_000,
            contract_revision: Some(1),
            delivered_artifact_ids: Vec::new(),
            verified_passed: false,
            missing_items: Vec::new(),
            objects: Vec::new(),
            last_stop_handoff: None,
            heartbeat: None,
            pending_cards: vec![flowy_agent::PendingCard::ToolApproval {
                card_id: "card-w2".into(),
                tool_name: "shell".into(),
                command_preview: "rm -rf tmp".into(),
                args_hash: "deadbeef".into(),
                risk_reason: "deletes temporary build directory".into(),
                target_summary: "workspace".into(),
                created_at_ms: now_ms - 2_000,
            }],
        },
    ];

    let mut child_lines: HashMap<&str, Vec<ChatLine>> = HashMap::new();
    child_lines.insert(
        w1_id.as_str(),
        vec![
            ChatLine::Verification {
                report_id: "rep-w1".into(),
                artifact_path: r"D:\Work\Q4.pptx".into(),
                artifact_hash: "aabbccdd11223344".into(),
                ok: true,
                issues: Vec::new(),
                semantic_hint: None,
                override_used: false,
                provenance_warnings: Vec::new(),
                source_session_id: Some(w1_id.clone()),
            },
            ChatLine::FileChange {
                path: r"D:\Work\_scratch.py".into(),
                change: flowy_agent::FileChangeKind::Add,
                added: 12,
                removed: 0,
                binary: false,
            },
        ],
    );
    child_lines.insert(w2_id.as_str(), Vec::new());

    let (child_branches, child_workers) =
        crate::router_projection::project_router_children(
            &parent,
            &child_works,
            &std::collections::BTreeSet::new(),
            &|k| k.to_owned(),
            |wid| child_lines.get(wid).cloned().unwrap_or_default(),
            |_| Vec::new(),
            |_| None,
        );

    let router_group = finalize_session_group(
        &parent,
        &parent_lines,
        child_branches,
        &child_works,
        child_workers,
        false,
        None,
        None,
        "Default",
    );

    let summary = router_group
        .assistant_summary
        .as_deref()
        .expect("assistant summary present");
    assert!(summary.starts_with("Summary api_key="));
    assert!(!summary.contains("sk-secret-do-not-leak"));
    assert!(summary.chars().count() <= 480);

    assert_eq!(router_group.child_workers.len(), 2);
    assert_eq!(router_group.child_workers[0].session_id, w1_id);
    assert_eq!(router_group.child_workers[0].title, "Slides Worker");
    assert!(!router_group.child_workers[0].is_running);
    assert!(!router_group.child_workers[0].has_blocker);
    assert_eq!(router_group.child_workers[0].deliverable_count, 1);
    assert_eq!(
        router_group.child_workers[0].status_hint,
        "verify.card.passed"
    );

    // File verification cannot cover a separate data gap reported by this Worker.
    let mut with_gap = child_works[0].clone();
    with_gap.delivered_artifact_ids.push("art-2".into());
    with_gap.missing_items.push("区域汇总".into());
    let (_, projected) = crate::router_projection::project_router_children(
        &parent,
        &[with_gap],
        &std::collections::BTreeSet::new(),
        &|k| k.to_owned(),
        |wid| child_lines.get(wid).cloned().unwrap_or_default(),
        |_| Vec::new(),
        |_| None,
    );
    assert_eq!(projected[0].state, flowy_agent::ChildWorkState::Delivered);
    assert_eq!(projected[0].deliverable_count, 2);
    assert_eq!(projected[0].status_hint, "区域汇总");

    assert_eq!(router_group.child_workers[1].session_id, w2_id);
    assert_eq!(router_group.child_workers[1].title, "Audit Worker");
    assert!(!router_group.child_workers[1].is_running);
    assert!(router_group.child_workers[1].has_blocker);
    assert_eq!(router_group.child_workers[1].deliverable_count, 0);
    assert!(
        router_group.child_workers[1]
            .status_hint
            .contains("deletes temporary build directory")
    );

    assert_eq!(router_group.workspace_changes.len(), 1);
    assert_eq!(
        router_group.workspace_changes[0].deliverable_name,
        "_scratch.py"
    );
    assert!(router_group.has_formal_format(DeliverableFormat::Slides));

    // Add one settled delivered group today to verify session-level KPI counts.
    let settled_summary = SessionSummary {
        id: "s-done".into(),
        title: "Done Today".into(),
        updated_at: now_ms - 30_000,
        project_id: None,
        workspace_root: None,
        pinned: false,
        archived: false,
        permission_mode: flowy_agent::PermissionMode::Auto,
        effective_permission_mode: flowy_agent::PermissionMode::Auto,
    };
    let settled_lines = vec![ChatLine::FileChange {
        path: r"D:\Work\memo.md".into(),
        change: flowy_agent::FileChangeKind::Add,
        added: 5,
        removed: 0,
        binary: false,
    }];
    let settled_branches = project_session_branches(
        &settled_summary,
        &settled_lines,
        false,
        false,
        None,
        &[],
        &std::collections::BTreeSet::new(),
        None,
        &|k| k.to_owned(),
        |_| None,
    );
    let settled_group = finalize_session_group(
        &settled_summary,
        &settled_lines,
        settled_branches,
        &[],
        Vec::new(),
        false,
        None,
        None,
        "Default",
    );
    let kpi = BoardKpiSummary::from_groups_in_tz(
        &[&router_group, &settled_group],
        now_ms,
        tz,
    );
    assert_eq!(kpi.total_sessions, 2);
    assert_eq!(kpi.blocker_sessions, 1);
    assert_eq!(kpi.running_sessions, 0);
    assert_eq!(kpi.delivered_sessions, 1);
    assert_eq!(kpi.today_completed_sessions, 1);
    assert_eq!(kpi.slides_count, 1);
    assert_eq!(kpi.markdown_count, 1);
    assert_eq!(kpi.formal_deliverable_count, 2);
    assert_eq!(kpi.workspace_change_count, 1);
}

#[test]
fn classify_persona_role_matches_compound_roles_before_engineer() {
    assert_eq!(
        classify_persona_role("QA 测试工程师", WorkAccessMode::ReadWrite),
        AgentPersonaRole::Qa
    );
    assert_eq!(
        classify_persona_role("安全审计工程师", WorkAccessMode::ReadOnly),
        AgentPersonaRole::Security
    );
    assert_eq!(
        classify_persona_role("数据分析工程师", WorkAccessMode::ReadWrite),
        AgentPersonaRole::Data
    );
    assert_eq!(
        classify_persona_role("竞品情报调研", WorkAccessMode::ReadOnly),
        AgentPersonaRole::Researcher
    );
    assert_eq!(
        classify_persona_role("Build slides deck", WorkAccessMode::ReadWrite),
        AgentPersonaRole::Designer
    );
    assert_eq!(
        classify_persona_role("Write API docs", WorkAccessMode::ReadWrite),
        AgentPersonaRole::Docs
    );
    assert_eq!(
        classify_persona_role("Docker CI deploy", WorkAccessMode::ReadWrite),
        AgentPersonaRole::Operator
    );
    assert_eq!(
        classify_persona_role("Build backend API", WorkAccessMode::ReadWrite),
        AgentPersonaRole::Engineer
    );
    assert_eq!(
        classify_persona_role("只读查看项目结构", WorkAccessMode::ReadOnly),
        AgentPersonaRole::Researcher
    );
    assert_eq!(
        classify_persona_role("常规事项处理", WorkAccessMode::ReadWrite),
        AgentPersonaRole::Helper
    );
}

#[test]
fn project_agent_live_activity_tracks_thinking_tools_stages_and_provenance() {
    let thinking_lines = vec![
        ChatLine::User {
            text: "Summarize revenue".into(),
            message_id: None,
            submission: None,
        },
        ChatLine::Reasoning {
            text: "Line one\nChecking Q3 figures sk-live-secret-999999".into(),
            duration_secs: 6,
            live: true,
        },
    ];
    let thinking = project_agent_live_activity(
        AgentPersonaRole::Lead,
        &thinking_lines,
        true,
        false,
        false,
        None,
        &[],
    );
    assert_eq!(thinking.role, AgentPersonaRole::Lead);
    assert_eq!(
        thinking.action,
        AgentActionKind::Thinking { duration_secs: 6 }
    );
    assert!(thinking.stages.received && thinking.stages.thought);
    assert!(!thinking.stages.has_verify_stage);
    assert!(!thinking.stages.delivered);
    let excerpt = thinking.live_excerpt.as_deref().unwrap_or("");
    assert!(excerpt.contains("Checking Q3 figures"));
    assert!(!excerpt.contains("sk-live-secret-999999"));
    assert!(!excerpt.contains('\n'));

    let tool_lines = vec![
        ChatLine::User {
            text: "Search competitors".into(),
            message_id: None,
            submission: None,
        },
        ChatLine::ToolCall {
            name: "web_search".into(),
            target: "Flowy desktop benchmarks".into(),
            call_id: "c1".into(),
            running: true,
        },
    ];
    let acting = project_agent_live_activity(
        AgentPersonaRole::Researcher,
        &tool_lines,
        true,
        false,
        false,
        None,
        &[],
    );
    assert_eq!(
        acting.action,
        AgentActionKind::ActingTool(ToolActivityGroup::WebSearch)
    );
    assert_eq!(acting.tool_call_count, 1);
    assert!(acting.stages.acted);
    assert_eq!(
        acting.live_excerpt.as_deref(),
        Some("Flowy desktop benchmarks")
    );

    let direct_qa = project_agent_live_activity(
        AgentPersonaRole::Lead,
        &[
            ChatLine::User {
                text: "Hi".into(),
                message_id: None,
                submission: None,
            },
            ChatLine::Assistant {
                text: "Hello there!".into(),
                message_id: None,
            },
        ],
        false,
        false,
        false,
        None,
        &[],
    );
    assert_eq!(direct_qa.action, AgentActionKind::Completed);
    assert!(!direct_qa.stages.has_verify_stage);
    assert!(direct_qa.stages.delivered);

    let provenance_branches = vec![WorkBranchSummary {
        id: "b-prov".into(),
        owner_session_id: Some("w-data".into()),
        skill_label: SkillLabel::Key("board.skill_work"),
        phase: BranchPhase::Delivered {
            override_used: false,
            hash_short: "abcdef12".into(),
            provenance_warnings: vec![
                "Source file changed after generation".into(),
                "Row count drift detected".into(),
            ],
        },
        deliverable_name: "q3.xlsx".into(),
        deliverable_path: Some("D:/Work/q3.xlsx".into()),
        format: DeliverableFormat::Sheet,
        is_workspace_change: false,
        progress_pct: 100.0,
        detail: "D:/Work/q3.xlsx".into(),
        work_progress: None,
    }];
    let prov = project_agent_live_activity(
        AgentPersonaRole::Data,
        &[],
        false,
        false,
        false,
        None,
        &provenance_branches,
    );
    assert_eq!(prov.provenance_warning_count, 2);
    assert!(prov.stages.has_verify_stage);
    assert!(prov.stages.verified_warn);
    assert!(!prov.stages.verified_ok);
}

#[test]
fn completed_turn_never_leaks_reasoning_into_live_excerpt() {
    let reasoning_only_lines = vec![
        ChatLine::User {
            text: "Dispatch background audit".into(),
            message_id: None,
            submission: None,
        },
        ChatLine::Reasoning {
            text: "Per discipline: after dispatching background work, stop."
                .into(),
            duration_secs: 4,
            live: false,
        },
        ChatLine::ToolCall {
            name: "dispatch_work".into(),
            target: "internal-worker-id".into(),
            call_id: "c-bg-1".into(),
            running: false,
        },
    ];
    let done_no_reply = project_agent_live_activity(
        AgentPersonaRole::Lead,
        &reasoning_only_lines,
        false,
        false,
        false,
        None,
        &[],
    );
    assert!(
        done_no_reply.live_excerpt.is_none(),
        "completed turn without assistant text must not leak reasoning or raw tool target"
    );

    let with_assistant_lines = vec![
        ChatLine::User {
            text: "Summarize status".into(),
            message_id: None,
            submission: None,
        },
        ChatLine::Reasoning {
            text: "Keep concise, no files created.".into(),
            duration_secs: 2,
            live: true,
        },
        ChatLine::Assistant {
            text: "  Final summary ready.\nAll checks passed.".into(),
            message_id: None,
        },
    ];
    let done_with_reply = project_agent_live_activity(
        AgentPersonaRole::Engineer,
        &with_assistant_lines,
        false,
        false,
        false,
        None,
        &[],
    );
    assert_eq!(
        done_with_reply.live_excerpt.as_deref(),
        Some("All checks passed.")
    );
}

#[test]
fn batched_board_snapshot_and_single_session_group_match_on_multi_session_router_fixture()
 {
    let root = temp_board_root("batched-router-parity");
    let sessions_dir = root.join("sessions");
    std::fs::create_dir_all(&sessions_dir).expect("create sessions dir");

    let approval_card = flowy_agent::PendingCard::ToolApproval {
        card_id: "card-w1".into(),
        tool_name: "shell".into(),
        command_preview: "rm -rf tmp".into(),
        args_hash: "hash-w1".into(),
        risk_reason: "needs approval".into(),
        target_summary: "cleanup tmp".into(),
        created_at_ms: 1_765_000_000_550,
    };

    std::fs::write(
        sessions_dir.join("history.json"),
        serde_json::json!({
            "version": 1,
            "active": "router-1",
            "sessions": [
                {
                    "id": "router-1",
                    "title": "Q4 Budget Router",
                    "titled": true,
                    "pinned": true,
                    "role": "router",
                    "updated_at": 1_765_000_000_500_u64,
                    "status": { "kind": "idle" },
                    "origin": { "kind": "home" },
                    "messages": [],
                    "telemetry": [
                        {
                            "kind": "llm_call",
                            "status": "ok",
                            "turn_index": 0,
                            "model_id": "deepseek-v4",
                            "input_tokens": 18500,
                            "output_tokens": 420,
                            "cache_read_tokens": 6000
                        }
                    ]
                },
                {
                    "id": "worker-1",
                    "title": "Audit Spreadsheet",
                    "titled": true,
                    "role": "worker",
                    "root_session_id": "router-1",
                    "access_mode": "read_only",
                    "updated_at": 1_765_000_000_600_u64,
                    "status": { "kind": "waiting_for_user" },
                    "origin": { "kind": "home" },
                    "messages": [],
                    "pending_cards": [approval_card],
                    "telemetry": [
                        {
                            "kind": "llm_call",
                            "status": "ok",
                            "turn_index": 0,
                            "model_id": "deepseek-v4",
                            "input_tokens": 7200,
                            "output_tokens": 180
                        }
                    ]
                },
                {
                    "id": "std-2",
                    "title": "Quick Note",
                    "titled": true,
                    "role": "standard",
                    "updated_at": 1_765_000_000_400_u64,
                    "status": { "kind": "completed" },
                    "origin": { "kind": "home" },
                    "messages": []
                }
            ]
        })
        .to_string(),
    )
    .expect("write history.json");

    let handle = AgentHandle::with_config(
        root.clone(),
        flowy_agent::LlmConfig::default(),
    );
    let snap = handle.build_board_snapshot(
        &[],
        "Default space",
        "Background tasks",
        7,
        &|k| k.to_owned(),
    );
    assert_eq!(snap.sessions.len(), 2);
    let router_group = &snap.sessions[0];
    assert_eq!(router_group.session_id, "router-1");
    assert!(router_group.pinned);
    assert!(router_group.has_blocker);
    assert_eq!(router_group.child_workers.len(), 1);
    assert_eq!(router_group.child_workers[0].session_id, "worker-1");
    assert!(router_group.child_workers[0].has_blocker);
    assert_eq!(
        router_group
            .router_context_stats
            .latest_reported_context
            .map(|u| u.total_input_tokens),
        Some(18_500)
    );
    assert_eq!(
        router_group.child_workers[0]
            .context_stats
            .latest_reported_context
            .map(|u| u.total_input_tokens),
        Some(7_200)
    );
    assert!(snap.session_attentions.contains_key("router-1"));

    let single = handle
        .build_session_board_group("router-1", &[], "Default space", &|k| {
            k.to_owned()
        })
        .expect("single-session group projected");
    assert_eq!(single.session_id, router_group.session_id);
    assert_eq!(single.title, router_group.title);
    assert_eq!(single.pinned, router_group.pinned);
    assert_eq!(single.has_blocker, router_group.has_blocker);
    assert_eq!(single.branches, router_group.branches);
    assert_eq!(single.child_workers, router_group.child_workers);
    assert_eq!(
        single.router_context_stats,
        router_group.router_context_stats
    );

    assert!(
        handle
            .build_session_board_group(
                "nonexistent-session",
                &[],
                "Default space",
                &|k| k.to_owned(),
            )
            .is_none()
    );

    drop(handle);
    let _ = std::fs::remove_dir_all(root);
}

struct BenchRootGuard(std::path::PathBuf);

impl Drop for BenchRootGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn format_board_bench_stats(label: &str, samples: &mut [std::time::Duration]) {
    samples.sort_unstable();
    let percentile = |percent: usize| {
        let index = (samples.len() * percent).div_ceil(100) - 1;
        samples[index].as_secs_f64() * 1000.0
    };
    println!(
        "{label}: n={} p50={:.3}ms p95={:.3}ms max={:.3}ms",
        samples.len(),
        percentile(50),
        percentile(95),
        samples.last().expect("nonempty samples").as_secs_f64() * 1000.0,
    );
}

fn write_board_bench_fixture(
    root: &std::path::Path,
    scale: usize,
) -> (String, usize, usize, usize, usize) {
    let sessions_dir = root.join("sessions");
    std::fs::create_dir_all(&sessions_dir).expect("create sessions dir");

    let worker_count = scale / 5;
    let root_count = scale - worker_count;
    let router_count = (worker_count / 2).max(1);
    let now_ms = super::now_epoch_ms();

    let mut history_sessions = Vec::with_capacity(scale);
    let mut index_sessions = Vec::with_capacity(scale);
    let router_ids: Vec<String> = (0..router_count)
        .map(|idx| format!("board-router-{idx:03}"))
        .collect();
    let mut archived_roots = 0_usize;

    let build_lines = |session_id: &str, idx: usize| {
        let mut lines = Vec::with_capacity(25);
        for step in 0..6_usize {
            let file_name = format!("report-{idx:03}-part-{step}.xlsx");
            lines.push(serde_json::json!({
                "kind": "user",
                "text": format!("Prepare deliverable {file_name} for {session_id}"),
                "message_id": format!("u-{session_id}-{step}")
            }));
            lines.push(serde_json::json!({
                "kind": "tool_call",
                "name": if step.is_multiple_of(2) { "read_file" } else { "write_file" },
                "target": format!("outputs/{file_name}"),
                "call_id": format!("c-{session_id}-{step}"),
                "running": false
            }));
            lines.push(serde_json::json!({
                "kind": "tool_result",
                "text": format!("processed 120 rows for {file_name} with zero formula errors"),
                "is_error": false
            }));
            lines.push(serde_json::json!({
                "kind": "assistant",
                "text": format!("Completed section {step} of {file_name} and validated figures."),
                "message_id": format!("a-{session_id}-{step}")
            }));
        }
        lines.push(serde_json::json!({
            "kind": "verification",
            "report_id": format!("rep-{session_id}"),
            "artifact_path": format!("outputs/final-{idx:03}.xlsx"),
            "artifact_hash": format!("{idx:016x}aabbccdd"),
            "ok": !idx.is_multiple_of(7),
            "issues": if idx.is_multiple_of(7) {
                serde_json::json!([{ "code": "FORMULA_ERR", "field": "Sheet1!B4" }])
            } else {
                serde_json::json!([])
            }
        }));
        lines
    };

    let build_messages = |session_id: &str| {
        serde_json::json!([
            {
                "id": format!("msg-{session_id}-u0"),
                "role": "user",
                "content": [{ "type": "text", "text": format!("Prepare deliverables for {session_id}") }],
                "source": { "kind": "user" },
                "turn_id": format!("turn-{session_id}-0")
            },
            {
                "id": format!("msg-{session_id}-a0"),
                "role": "assistant",
                "content": [{ "type": "text", "text": format!("Completed analysis and verification for {session_id}.") }],
                "source": { "kind": "model", "provider": "openai", "model": "deepseek-v4" }
            }
        ])
    };

    for idx in 0..scale {
        let is_worker = idx >= root_count;
        let is_router = idx < router_count;
        let worker_idx = idx.saturating_sub(root_count);
        let id = if is_router {
            router_ids[idx].clone()
        } else if is_worker {
            format!("board-worker-{worker_idx:03}")
        } else {
            format!("board-direct-{idx:03}")
        };
        let archived = (idx + 1).is_multiple_of(5);
        if !is_worker && archived {
            archived_roots += 1;
        }
        let pinned = idx == 0;
        let role = if is_worker {
            "worker"
        } else if is_router {
            "router"
        } else {
            "standard"
        };
        let parent_id = is_worker
            .then(|| router_ids[worker_idx % router_ids.len()].as_str());
        let access_mode = if is_worker && worker_idx.is_multiple_of(2) {
            "read_only"
        } else {
            "read_write"
        };
        let updated_at = if is_worker {
            now_ms.saturating_sub(((worker_idx % 5) as u64) * 1_800_000)
        } else {
            now_ms.saturating_sub(((idx % 10) as u64) * 3_600_000)
        };
        let title = if is_worker {
            format!("Worker Audit Branch #{worker_idx:03}")
        } else if is_router {
            format!("Quarterly Board Router #{idx:03}")
        } else {
            format!("Direct Deliverable Session #{idx:03}")
        };
        let (input_tokens, output_tokens, cache_read_tokens) = if is_worker {
            (8_200 + (worker_idx as u64) * 90, 260_u64, 3_100_u64)
        } else {
            (16_000 + (idx as u64) * 120, 420_u64, 7_500_u64)
        };

        history_sessions.push(serde_json::json!({
            "id": id,
            "title": title,
            "titled": true,
            "pinned": pinned,
            "archived": archived,
            "role": role,
            "root_session_id": parent_id,
            "access_mode": access_mode,
            "updated_at": updated_at,
            "status": { "kind": "completed" },
            "origin": { "kind": "home" },
            "messages": build_messages(&id),
            "telemetry": [{
                "kind": "llm_call",
                "status": "ok",
                "turn_index": 0,
                "model_id": "deepseek-v4",
                "input_tokens": input_tokens,
                "output_tokens": output_tokens,
                "cache_read_tokens": cache_read_tokens
            }]
        }));
        index_sessions.push(serde_json::json!({
            "id": id,
            "title": title,
            "titled": true,
            "pinned": pinned,
            "archived": archived,
            "role": role,
            "root_session_id": parent_id,
            "access_mode": access_mode,
            "updated_at": updated_at,
            "status": { "kind": "completed" },
            "origin": { "kind": "home" },
            "lines": build_lines(&id, idx)
        }));
    }

    let sample_root_id = router_ids[0].clone();
    let expected_router_workers = (0..worker_count)
        .filter(|worker_idx| {
            router_ids[*worker_idx % router_ids.len()] == sample_root_id
        })
        .count();

    for (name, sessions) in [
        ("history.json", history_sessions),
        ("index.json", index_sessions),
    ] {
        std::fs::write(
            sessions_dir.join(name),
            serde_json::json!({
                "schema_version": 1,
                "min_reader_version": 1,
                "active": sample_root_id,
                "sessions": sessions
            })
            .to_string(),
        )
        .unwrap_or_else(|err| panic!("write {name}: {err}"));
    }

    (
        sample_root_id,
        root_count,
        worker_count,
        expected_router_workers,
        archived_roots,
    )
}

#[test]
#[ignore = "manual offline 100-session board projection baseline"]
fn bench_100_session_board_and_single_session_projection() {
    const SAMPLES: usize = 20;

    let profile = if cfg!(debug_assertions) {
        "debug"
    } else {
        "release"
    };
    println!(
        "offline 100-session board projection baseline; profile={profile}, OS={}, arch={}, samples={SAMPLES}",
        std::env::consts::OS,
        std::env::consts::ARCH,
    );

    for scale in [10_usize, 50, 100] {
        let root = BenchRootGuard(temp_board_root(&format!("bench-{scale}")));
        let (
            sample_root_id,
            root_count,
            worker_count,
            expected_router_workers,
            archived_roots,
        ) = write_board_bench_fixture(&root.0, scale);

        let handle = AgentHandle::with_config(
            root.0.clone(),
            flowy_agent::LlmConfig::default(),
        );
        let localize = |key: &str| key.to_owned();

        // Warm-up calls before timed iterations, with non-vacuous KPI checks.
        let warmup_snap = handle.build_board_snapshot(
            &[],
            "Default space",
            "Background tasks",
            1,
            &localize,
        );
        assert_eq!(warmup_snap.sessions.len(), root_count);
        assert_eq!(warmup_snap.kpi.total_sessions, root_count - archived_roots);
        assert_eq!(warmup_snap.kpi.archived_sessions, archived_roots);
        assert!(warmup_snap.kpi.total_branches >= root_count);
        assert!(warmup_snap.kpi.approval_count > 0);
        assert!(warmup_snap.kpi.delivered_count > 0);
        assert_eq!(
            warmup_snap.kpi.total_branches,
            warmup_snap.kpi.approval_count
                + warmup_snap.kpi.running_count
                + warmup_snap.kpi.delivered_count
        );
        let warmup_single = handle
            .build_session_board_group(
                &sample_root_id,
                &[],
                "Default space",
                &localize,
            )
            .expect("router group present");
        let full_router = warmup_snap
            .sessions
            .iter()
            .find(|group| group.session_id == sample_root_id)
            .expect("router group in full snapshot");
        assert_eq!(warmup_single.branches, full_router.branches);
        assert_eq!(warmup_single.child_workers, full_router.child_workers);

        let mut full_times = Vec::with_capacity(SAMPLES);
        for iter in 0..SAMPLES {
            let start = std::time::Instant::now();
            let snap = handle.build_board_snapshot(
                &[],
                "Default space",
                "Background tasks",
                (iter + 2) as u64,
                &localize,
            );
            full_times.push(start.elapsed());
            assert_eq!(snap.sessions.len(), root_count);
            let total_workers: usize = snap
                .sessions
                .iter()
                .map(|group| group.child_workers.len())
                .sum();
            assert_eq!(total_workers, worker_count);
            let actual_archived =
                snap.sessions.iter().filter(|group| group.archived).count();
            assert_eq!(actual_archived, archived_roots);
            std::hint::black_box(snap);
        }

        let mut single_times = Vec::with_capacity(SAMPLES);
        for _ in 0..SAMPLES {
            let start = std::time::Instant::now();
            let group = handle
                .build_session_board_group(
                    &sample_root_id,
                    &[],
                    "Default space",
                    &localize,
                )
                .expect("router group projected");
            single_times.push(start.elapsed());
            assert_eq!(group.session_id, sample_root_id);
            assert_eq!(group.child_workers.len(), expected_router_workers);
            std::hint::black_box(group);
        }

        drop(handle);

        println!(
            "\n=== board scale={scale} (roots={root_count}, workers={worker_count}, archived_roots={archived_roots}) profile={profile} ==="
        );
        format_board_bench_stats(
            &format!("scale={scale} build_board_snapshot (all)"),
            &mut full_times,
        );
        format_board_bench_stats(
            &format!("scale={scale} build_session_board_group (1 router)"),
            &mut single_times,
        );
    }
}

#[test]
fn pure_project_board_snapshot_orders_pinned_blockers_running_and_unassigned_without_agent_handle()
 {
    let make_session = |id: &str,
                        title: &str,
                        pinned: bool,
                        updated_at: u64,
                        status: TurnStatus| {
        flowy_agent::BoardSessionInput {
            summary: SessionSummary {
                id: id.to_owned(),
                title: title.to_owned(),
                updated_at,
                project_id: None,
                workspace_root: None,
                pinned,
                archived: false,
                permission_mode: flowy_agent::PermissionMode::Auto,
                effective_permission_mode: flowy_agent::PermissionMode::Auto,
            },
            role: flowy_agent::SessionRole::Standard,
            lines: vec![ChatLine::User {
                text: format!("Prompt for {id}"),
                message_id: None,
                submission: None,
            }],
            status,
            heartbeat: None,
            preview: Some(format!("Preview {id}")),
            latest_reported_context: None,
            turn_usage_index: SessionTurnUsageIndex::default(),
            child_works: Vec::new(),
            own_pending_cards: Vec::new(),
        }
    };

    let mut inputs = flowy_agent::BoardSnapshotInputs {
        active_session_id: Some("s-running".to_owned()),
        sessions: vec![
            make_session("s-idle", "Idle", false, 3_000, TurnStatus::Idle),
            make_session(
                "s-running",
                "Running",
                false,
                1_000,
                TurnStatus::Running,
            ),
            make_session(
                "s-blocker",
                "Blocker",
                false,
                2_000,
                TurnStatus::WaitingForUser,
            ),
            make_session("s-pinned", "Pinned", true, 500, TurnStatus::Idle),
        ],
        ..flowy_agent::BoardSnapshotInputs::default()
    };
    inputs.busy_session_ids.insert("s-running".to_owned());
    inputs.session_attentions.insert(
        "s-blocker".to_owned(),
        vec![flowy_agent::AttentionItem {
            event_key: "evt-1".to_owned(),
            kind: flowy_agent::AttentionKind::PendingCard,
            severity: flowy_agent::AttentionSeverity::Warning,
            root_session_id: "s-blocker".to_owned(),
            owner_session_id: "s-blocker".to_owned(),
            owner_role: flowy_agent::SessionRole::Standard,
            title: "Need approval".to_owned(),
            card_id: Some("card-1".to_owned()),
            receipt_id: None,
            report_id: None,
            origin_message_id: None,
            submission_id: None,
            task_version: 1,
            reason: "Waiting for user".to_owned(),
            known_results: Vec::new(),
            missing_items: Vec::new(),
            capabilities: flowy_agent::AttentionCapabilities {
                can_resolve_card: true,
                can_inspect_reason: true,
                can_dismiss: false,
                can_retry_delivery: false,
                can_retry_receipt: false,
                can_revise: false,
                can_stop: false,
                retry_blocked_reason: None,
            },
            updated_at: 2_000,
        }],
    );

    let orphan: AcceptedMessage = serde_json::from_value(serde_json::json!({
        "id": "rcpt-orphan",
        "text": "Queued without session",
        "created_at_ms": 4_000
    }))
    .expect("deserialize test receipt");
    let visible_receipts = vec![(orphan, ReceiptState::Queued)];
    let localize = |key: &str| key.to_owned();

    // Both the free pure function and `BoardDataSource for BoardSnapshotInputs`
    // produce identical snapshots with zero AgentHandle / runtime / disk.
    let snap_via_trait = inputs.build_board_snapshot(
        &visible_receipts,
        "Default",
        "Queue",
        7,
        &localize,
    );
    let snap_via_fn = project_board_snapshot(
        inputs.clone(),
        &visible_receipts,
        "Default",
        "Queue",
        7,
        &localize,
    );

    let ids: Vec<&str> = snap_via_fn
        .sessions
        .iter()
        .map(|g| g.session_id.as_str())
        .collect();
    assert_eq!(
        ids,
        vec![
            "s-pinned",
            "s-blocker",
            UNASSIGNED_QUEUE_SESSION_ID,
            "s-running",
            "s-idle",
        ]
    );
    assert_eq!(snap_via_fn.generation, 7);
    assert_eq!(snap_via_fn.sessions, snap_via_trait.sessions);

    // Single-session pure projection matches the full snapshot row.
    let single = project_session_board_group_from_inputs(
        inputs,
        "s-running",
        &visible_receipts,
        "Default",
        &localize,
    )
    .expect("s-running projected");
    let full_running = snap_via_fn
        .sessions
        .iter()
        .find(|g| g.session_id == "s-running")
        .expect("s-running in full snapshot");
    assert_eq!(single, *full_running);
}
