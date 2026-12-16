//! The creation desk writes the book without a model or a gateway.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use flowy_media_gen::{
    AdoptedFrames, ClipDraft, ClipState, DeskAction, Join, PlanPhase,
    ProductionBook, SILENT_FILM_MARK, check_assemble, confirm_adopt,
    confirm_submit, draft_folder, ensure_plan, film_board, prepare_shots,
    quote_ready, save_book, withdraw_quote, write_clip,
};

static SCRATCH: AtomicU64 = AtomicU64::new(0);

fn scratch() -> std::io::Result<PathBuf> {
    let n = SCRATCH.fetch_add(1, Ordering::Relaxed);
    let path = std::env::temp_dir()
        .join(format!("flowy-desk-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&path);
    flowy_core::fs::create_dir_all(&path)?;
    Ok(path)
}

fn book_path(dir: &std::path::Path) -> PathBuf {
    dir.join("production.json")
}

#[test]
fn a_plan_stays_on_its_work_and_a_second_work_is_refused() {
    let dir = scratch().expect("scratch");
    let path = book_path(&dir);
    let opened = ensure_plan(&path, "opus-a").expect("open");
    assert!(matches!(opened, DeskAction::Plan { already: false, .. }));
    let again = ensure_plan(&path, "opus-a").expect("again");
    assert!(matches!(
        again,
        DeskAction::Plan {
            already: true,
            ref plan_id
        } if plan_id == "plan-opus-a"
    ));
    let blocked = ensure_plan(&path, "opus-b").expect_err("occupied");
    assert_eq!(blocked.code, "occupied");
    assert_eq!(blocked.detail, "plan-opus-a");
    let board = film_board(&path, "opus-b").expect("board");
    assert!(board.glance.is_none());
    assert_eq!(board.other_active.as_deref(), Some("plan-opus-a"));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn drafting_a_manuscript_makes_ready_silent_shots() {
    let dir = scratch().expect("scratch");
    let path = book_path(&dir);
    let folder = dir.join("work");
    std::fs::create_dir_all(folder.join("小说")).expect("novel dir");
    std::fs::create_dir_all(folder.join("剧本")).expect("script dir");
    std::fs::write(
        folder.join("小说/第一章.md"),
        "---\ntitle: 雨夜\nsummary: 车站\n---\n\n一个人站在雨里。\n",
    )
    .expect("chapter");
    std::fs::write(
        folder.join("剧本/第一集.md"),
        "## 清晨\n\n梗概: 空街\n\n街道空着。\n",
    )
    .expect("scene");
    let DeskAction::Plan { plan_id, .. } =
        ensure_plan(&path, "opus-film").expect("plan")
    else {
        panic!("plan");
    };
    let drafted = draft_folder(&path, &plan_id, &folder).expect("draft");
    assert!(matches!(drafted, DeskAction::Drafted { written: 2, .. }));
    let board = film_board(&path, "opus-film").expect("board");
    assert_eq!(board.clips.len(), 2);
    assert!(
        board
            .clips
            .iter()
            .all(|clip| clip.prompt.contains(SILENT_FILM_MARK))
    );
    assert!(
        board
            .clips
            .iter()
            .all(|clip| clip.state == ClipState::Ready)
    );
    assert!(board.clips.iter().all(|clip| clip.frames.keyframe));
    let quote = quote_ready(&path, &plan_id, 1_000).expect("quote");
    assert!(matches!(quote, DeskAction::Quote { estimate: 20, .. }));
    let DeskAction::Quote { ticket_id, .. } = quote else {
        panic!("quote");
    };
    withdraw_quote(&path, &ticket_id).expect("withdraw");
    let after = film_board(&path, "opus-film").expect("after");
    assert!(after.ticket.is_none());
    assert!(
        after
            .clips
            .iter()
            .all(|clip| clip.state == ClipState::Ready)
    );
    let DeskAction::Quote { ticket_id, .. } =
        quote_ready(&path, &plan_id, 2_000).expect("requote")
    else {
        panic!("requote");
    };
    confirm_submit(&path, &ticket_id, 2_001).expect("submit");
    let submitted = film_board(&path, "opus-film").expect("submitted");
    assert!(submitted.consented);
    assert!(
        submitted
            .clips
            .iter()
            .all(|clip| clip.state == ClipState::Submitting)
    );
    assert!(matches!(
        check_assemble(&path, &plan_id).expect("assemble"),
        DeskAction::AssembleWaiting
    ));
    let refused = confirm_adopt(&path, "s01").expect_err("adopt");
    assert_eq!(refused.code, "preflight");
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn a_blocked_shot_is_repaired_by_writing_it_again() {
    let dir = scratch().expect("scratch");
    let path = book_path(&dir);
    let DeskAction::Plan { plan_id, .. } =
        ensure_plan(&path, "opus-repair").expect("plan")
    else {
        panic!("plan");
    };
    let blocked = write_clip(
        &path,
        &plan_id,
        ClipDraft {
            id: "s01".to_string(),
            join: Join::Independent,
            prompt: "静音拍摄".to_string(),
            video: true,
            frames: AdoptedFrames {
                sheet: false,
                layout: false,
                previous_out: false,
                keyframe: false,
            },
            script_blocked: false,
            source_hash: "src".to_string(),
        },
    )
    .expect("blocked");
    assert!(matches!(
        blocked,
        DeskAction::Clip {
            state: ClipState::Blocked,
            ..
        }
    ));
    let ready = write_clip(
        &path,
        &plan_id,
        ClipDraft {
            id: "s01".to_string(),
            join: Join::Independent,
            prompt: format!("雨夜\n{SILENT_FILM_MARK}"),
            video: true,
            frames: AdoptedFrames {
                sheet: true,
                layout: true,
                previous_out: false,
                keyframe: true,
            },
            script_blocked: false,
            source_hash: "src".to_string(),
        },
    )
    .expect("ready");
    assert!(matches!(
        ready,
        DeskAction::Clip {
            state: ClipState::Ready,
            ..
        }
    ));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn prepare_repairs_a_blocked_shot_and_a_paused_plan_can_be_quoted() {
    let dir = scratch().expect("scratch");
    let path = book_path(&dir);
    let mut book = ProductionBook::new();
    book.open_plan("plan-opus-old", "opus-old", false, 0, 0)
        .expect("plan");
    book.add_clip(
        "plan-opus-old",
        ClipDraft {
            id: "S01".to_string(),
            join: Join::Independent,
            prompt: "静音拍摄".to_string(),
            video: true,
            frames: AdoptedFrames {
                sheet: false,
                layout: false,
                previous_out: false,
                keyframe: false,
            },
            script_blocked: false,
            source_hash: "src".to_string(),
        },
    )
    .expect("clip");
    book.preflight("S01").expect("preflight");
    assert!(
        book.propose("q-old", "plan-opus-old", &["S01".to_string()], 9_000)
            .is_err()
    );
    save_book(&path, &book).expect("save");
    let prepared = prepare_shots(&path, "plan-opus-old").expect("prepare");
    assert!(matches!(prepared, DeskAction::Prepared { ready: 1, .. }));
    let board = film_board(&path, "opus-old").expect("board");
    assert_eq!(board.glance.expect("glance").phase, PlanPhase::Storyboard);
    let clip = board.clips.first().expect("shot");
    assert!(clip.prompt.contains(SILENT_FILM_MARK));
    assert!(clip.frames.keyframe);
    assert_eq!(clip.state, ClipState::Ready);
    let quote = quote_ready(&path, "plan-opus-old", 1_000).expect("quote");
    assert!(matches!(quote, DeskAction::Quote { estimate: 10, .. }));
    let after = film_board(&path, "opus-old").expect("after");
    assert_ne!(after.glance.expect("glance").phase, PlanPhase::Paused);
    let _ = std::fs::remove_dir_all(dir);
}
