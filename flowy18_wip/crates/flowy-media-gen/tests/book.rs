//! Acceptance cases for the production book. No network.

use flowy_media_gen::{
    AdoptedFrames, AssembleGate, BookFault, ClipDraft, CreateFault,
    DownloadNote, Join, PlanPhase, ProductionBook, ResumeAction, accept_once,
    create_attempt_plan, load_book, notification_text,
    poll_holds_directory_lease, production_log_line, reference_images_allowed,
    save_book, wait_budget_secs,
};

const fn frames(keyframe: bool, previous: bool) -> AdoptedFrames {
    AdoptedFrames {
        sheet: true,
        layout: true,
        previous_out: previous,
        keyframe,
    }
}

fn ready_clip(
    id: &str,
    join: Join,
    keyframe: bool,
    previous: bool,
) -> ClipDraft {
    ClipDraft {
        id: id.to_string(),
        join,
        prompt: format!("{id} 不要生成对白声"),
        video: true,
        frames: frames(keyframe, previous),
        script_blocked: false,
        source_hash: "src-1".to_string(),
    }
}

fn book_with_clip(clip: ClipDraft) -> Result<ProductionBook, BookFault> {
    let mut book = ProductionBook::new();
    book.open_plan("plan-1", "opus-3k7m9q2x", false, 100, 100)?;
    book.add_clip("plan-1", clip)?;
    Ok(book)
}

#[test]
fn a_book_saved_without_generation_loads_as_zero() {
    let path = std::env::temp_dir()
        .join(format!("flowy-book-old-{}-gen.json", std::process::id()));
    let legacy = r#"{
  "schema_version": 1,
  "plans": [],
  "clips": [],
  "tickets": [],
  "tasks": [],
  "assets": [],
  "outbox": [],
  "upload_consented": false,
  "session_online": false
}
"#;
    std::fs::write(&path, legacy).expect("write");
    let loaded = load_book(&path).expect("load");
    assert_eq!(loaded.generation(), 0);
    let _ = std::fs::remove_file(path);
}

#[test]
fn crash_while_submitting_asks_instead_of_resending() {
    let mut book =
        book_with_clip(ready_clip("clp-1", Join::Independent, true, false))
            .expect("book");
    book.preflight("clp-1").expect("preflight");
    book.set_consent(true);
    book.propose("tkt-1", "plan-1", &["clp-1".to_string()], 100)
        .expect("ticket");
    book.submit("tkt-1", 1, true).expect("submit");
    let path = std::env::temp_dir().join("flowy-book-crash.json");
    save_book(&path, &book).expect("save");
    let loaded = load_book(&path).expect("load");
    assert_eq!(loaded.resume("req-clp-1"), ResumeAction::AskUser);
    let status = loaded.status("plan-1").expect("status");
    assert_eq!(status.attention, 1);
    let _ = std::fs::remove_file(path);
}

#[test]
fn running_task_resumes_the_same_gateway_id() {
    let mut book =
        book_with_clip(ready_clip("clp-1", Join::Independent, true, false))
            .expect("book");
    book.preflight("clp-1").expect("preflight");
    book.set_consent(true);
    book.propose("tkt-1", "plan-1", &["clp-1".to_string()], 100)
        .expect("ticket");
    book.submit("tkt-1", 1, true).expect("submit");
    book.mark_gateway("req-clp-1", "gw-9", "running")
        .expect("mark");
    book.reconcile();
    assert_eq!(
        book.resume("req-clp-1"),
        ResumeAction::Continue {
            gateway_task_id: "gw-9".to_string()
        }
    );
}

#[test]
fn a_download_is_stored_once_per_hash() {
    let mut book = ProductionBook::new();
    book.mark_gateway("missing", "gw", "downloading")
        .expect_err("no task");
    assert_eq!(book.note_download("hash-a"), DownloadNote::Stored);
    assert_eq!(book.note_download("hash-a"), DownloadNote::Duplicate);
}

#[test]
fn low_balance_pauses_and_a_top_up_allows_the_plan_again() {
    let mut book = ProductionBook::new();
    book.open_plan("plan-1", "opus-3k7m9q2x", false, 100, 0)
        .expect("plan");
    book.add_clip(
        "plan-1",
        ready_clip("clp-1", Join::Independent, true, false),
    )
    .expect("clip");
    book.preflight("clp-1").expect("preflight");
    assert_eq!(
        book.propose("tkt-1", "plan-1", &["clp-1".to_string()], 100),
        Err(BookFault::Balance)
    );
    assert_eq!(
        book.status("plan-1").expect("status").phase,
        PlanPhase::Paused
    );
    book.restore_balance("plan-1", 100).expect("top up");
    book.set_consent(true);
    book.propose("tkt-1", "plan-1", &["clp-1".to_string()], 100)
        .expect("ticket after top up");
}

#[test]
fn a_prompt_change_kills_the_unconsumed_ticket() {
    let mut book =
        book_with_clip(ready_clip("clp-1", Join::Independent, true, false))
            .expect("book");
    book.preflight("clp-1").expect("preflight");
    book.propose("tkt-1", "plan-1", &["clp-1".to_string()], 100)
        .expect("ticket");
    book.update_clip("clp-1", 1, "改过的提示 不要生成对白声")
        .expect("update");
    book.set_consent(true);
    assert_eq!(book.submit("tkt-1", 1, true), Err(BookFault::Missing));
}

#[test]
fn the_same_wake_is_delivered_once_and_waits_while_offline() {
    let mut book =
        book_with_clip(ready_clip("clp-1", Join::Independent, true, false))
            .expect("book");
    book.enqueue("evt-1", "plan-1", "batch_settled")
        .expect("enqueue");
    book.enqueue("evt-1", "plan-1", "batch_settled")
        .expect("dedupe");
    assert!(book.take_wake(false, false).is_none());
    book.set_session_online(true);
    let first = book.take_wake(false, false).expect("wake");
    assert!(book.take_wake(true, false).is_none());
    let mut seen = Vec::new();
    assert!(accept_once(&mut seen, &first.event_id));
    assert!(!accept_once(&mut seen, &first.event_id));
    book.ack(&first.event_id);
    book.ack(&first.event_id);
    assert!(book.take_wake(false, false).is_none());
}

#[test]
fn a_stale_revision_does_not_overwrite() {
    let mut book =
        book_with_clip(ready_clip("clp-1", Join::Independent, true, false))
            .expect("book");
    book.update_clip("clp-1", 1, "新提示 不要生成对白声")
        .expect("first");
    assert_eq!(
        book.update_clip("clp-1", 1, "更旧的提示"),
        Err(BookFault::Revision)
    );
}

#[test]
fn a_changed_source_blocks_assembly_and_does_not_resubmit() {
    let mut book =
        book_with_clip(ready_clip("clp-1", Join::Independent, true, false))
            .expect("book");
    book.preflight("clp-1").expect("preflight");
    book.set_consent(true);
    book.propose("tkt-1", "plan-1", &["clp-1".to_string()], 100)
        .expect("ticket");
    book.submit("tkt-1", 1, true).expect("submit");
    book.store_generated("clp-1", "hash-a").expect("stored");
    book.adopt("clp-1", true).expect("adopt");
    assert!(book.note_source("clp-1", "src-2").expect("stale"));
    assert_eq!(book.assemble("plan-1"), AssembleGate::Blocked);
    assert_eq!(book.resume("req-clp-1"), ResumeAction::AskUser);
}

#[test]
fn three_failures_and_the_hourly_cap_stop_the_plan() {
    let mut book = ProductionBook::new();
    book.open_plan("plan-1", "opus-3k7m9q2x", true, 100, 100)
        .expect("plan");
    assert!(!book.note_failure("plan-1").expect("one"));
    assert!(!book.note_failure("plan-1").expect("two"));
    assert!(book.note_failure("plan-1").expect("three"));
    for _ in 0..20 {
        book.note_continuation("plan-1").expect("within cap");
    }
    assert_eq!(
        book.note_continuation("plan-1"),
        Err(BookFault::ContinuationLimit)
    );
}

#[test]
fn video_submit_needs_frames_and_auto_still_asks_before_adopt() {
    let mut book =
        book_with_clip(ready_clip("clp-1", Join::Continue, false, false))
            .expect("book");
    assert!(book.preflight("clp-1").is_ok());
    let status = book.status("plan-1").expect("status");
    assert!(status.attention_ids.iter().any(|id| id == "clp-1"));
    let mut book =
        book_with_clip(ready_clip("clp-1", Join::Independent, true, false))
            .expect("book");
    book.preflight("clp-1").expect("preflight");
    book.set_consent(true);
    book.propose("tkt-1", "plan-1", &["clp-1".to_string()], 100)
        .expect("ticket");
    book.submit("tkt-1", 1, true).expect("submit");
    book.store_generated("clp-1", "hash-a").expect("stored");
    assert_eq!(book.adopt("clp-1", false), Err(BookFault::AdoptNeedsUser));
    book.adopt("clp-1", true).expect("user adopt");
    assert_eq!(book.assemble("plan-1"), AssembleGate::Ready);
}

#[test]
fn retryable_upstream_waits_and_a_safety_error_stops() {
    let retryable = create_attempt_plan(&CreateFault::Retryable {
        status: 502,
        body: "gateway unavailable".to_string(),
    });
    assert_eq!(retryable.delays_secs, vec![1, 2, 4]);
    assert!(!retryable.stopped_for_safety);
    let safety = create_attempt_plan(&CreateFault::Safety {
        body: "内容安全".to_string(),
    });
    assert_eq!(safety.delays_secs, Vec::<u64>::new());
    assert!(safety.stopped_for_safety);
}

#[test]
fn status_counts_omit_the_prompt_and_the_log_stays_redacted() {
    let mut book =
        book_with_clip(ready_clip("clp-1", Join::Independent, true, false))
            .expect("book");
    book.preflight("clp-1").expect("preflight");
    let status = book.status("plan-1").expect("status");
    let rendered = serde_json::to_string(&status).expect("json");
    assert!(!rendered.contains("不要生成对白声"));
    assert_eq!(status.ready, 1);
    let line = production_log_line("video", "req-clp-1", "upstream");
    assert!(line.contains("target=flowy.production"));
    assert!(!line.contains("不要生成对白声"));
}

#[test]
fn polling_does_not_hold_the_directory_lease() {
    assert!(!poll_holds_directory_lease());
    assert_eq!(wait_budget_secs(120), 30);
    assert!(!reference_images_allowed(true));
    let notice = notification_text("batch_settled");
    assert!(!notice.contains("不要生成对白声"));
}

#[test]
fn unadopted_assets_past_the_keep_window_are_removed() {
    let mut book = ProductionBook::new();
    book.note_download("keep-me");
    book.note_download("drop-me");
    book.note_download("also-drop");
    assert_eq!(book.collect_unadopted(1), 2);
}

#[test]
fn glance_names_the_plan_and_leaves_the_prompt_out() {
    let book =
        book_with_clip(ready_clip("clp-1", Join::Independent, true, false))
            .expect("book");
    let glance = book.glance("opus-3k7m9q2x").expect("glance");
    assert_eq!(glance.plan_id, "plan-1");
    let json = serde_json::to_string(&glance).expect("json");
    assert!(!json.contains("不要生成对白声"));
    assert!(book.glance("opus-other").is_none());
    assert!(!book.upload_consented());
}

#[test]
fn a_second_active_plan_is_refused_and_consent_blocks_upload() {
    let mut book = ProductionBook::new();
    book.open_plan("plan-1", "opus-3k7m9q2x", false, 100, 100)
        .expect("plan");
    assert_eq!(
        book.open_plan("plan-2", "opus-3k7m9q2x", false, 100, 100),
        Err(BookFault::Occupied)
    );
    book.add_clip(
        "plan-1",
        ready_clip("clp-1", Join::Independent, true, false),
    )
    .expect("clip");
    book.preflight("clp-1").expect("preflight");
    book.propose("tkt-1", "plan-1", &["clp-1".to_string()], 100)
        .expect("ticket");
    assert_eq!(book.submit("tkt-1", 1, true), Err(BookFault::Consent));
}
