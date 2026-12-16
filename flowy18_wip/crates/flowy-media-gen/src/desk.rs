//! Creation-module film desk.
//!
//! The desk reads and writes the production book directly. It does not call
//! the gateway, does not open a chat session, and does not spend credits.
//! [`DESK_ALLOWANCE`] only lets a quote be recorded until a real balance is
//! attached. Submit still requires the caller's confirmation.

use std::path::Path;

use flowy_creation::{
    BlockLine, Scene, content_hash, manuscript_pages, parse_chapter,
    parse_episode,
};

use crate::book::{
    AssembleGate, BookFault, ClipDraft, ClipView, ProductionBook,
    SILENT_FILM_MARK, StatusReport, TicketView, fault_code, load_stored,
    save_book,
};
use crate::clip::{AdoptedFrames, ClipState, Join};

/// Credits a new desk plan can quote against before a gateway balance exists.
///
/// This is not a charge. The book still refuses a submit that the user has
/// not confirmed.
pub const DESK_ALLOWANCE: u64 = 1_000_000;

const QUOTE_TTL_SECS: u64 = 3600;
const PROMPT_CHARS: usize = 800;

/// What the creation page renders for one work.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilmBoard {
    pub glance: Option<StatusReport>,
    pub clips: Vec<ClipView>,
    pub ticket: Option<TicketView>,
    pub consented: bool,
    /// Active plan of a different work, when this work cannot open another.
    pub other_active: Option<String>,
}

/// A desk write the page can describe.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeskAction {
    Plan { plan_id: String, already: bool },
    Clip { clip_id: String, state: ClipState },
    Drafted { written: u32, skipped: u32 },
    Quote { ticket_id: String, estimate: u64 },
    Withdrawn { ticket_id: String },
    Submitted { ticket_id: String },
    Adopted { clip_id: String },
    Prepared { ready: u32, held: u32 },
    Reviewed { adopted: u32 },
    Assembled,
    AssembleWaiting,
}

/// A refused desk write. `code` is the stable key the page localizes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeskError {
    pub code: &'static str,
    pub detail: String,
}

struct Seed {
    prompt: String,
    source_hash: String,
}

/// The board for one opus. A missing file is an empty board.
pub fn film_board(path: &Path, opus_id: &str) -> Result<FilmBoard, DeskError> {
    let book = load(path)?;
    Ok(board_from(&book, opus_id))
}

/// Open this work's plan, or name the one already there.
pub fn ensure_plan(
    path: &Path,
    opus_id: &str,
) -> Result<DeskAction, DeskError> {
    let book = load(path)?;
    if let Some(plan) = own_plan(&book, opus_id) {
        return Ok(DeskAction::Plan {
            plan_id: plan.plan_id,
            already: true,
        });
    }
    if let Some(active) = active_plan(&book) {
        return Err(DeskError {
            code: "occupied",
            detail: active,
        });
    }
    let plan_id = plan_id_for(opus_id);
    edit_book(path, |book| {
        if let Err(fault) = book.open_plan(
            &plan_id,
            opus_id,
            false,
            DESK_ALLOWANCE,
            DESK_ALLOWANCE,
        ) {
            return Err(from_fault(book, fault));
        }
        Ok(DeskAction::Plan {
            plan_id: plan_id.clone(),
            already: false,
        })
    })
}

/// Whether the desk may rewrite this clip in place.
#[must_use]
pub const fn clip_needs_prepare(state: ClipState) -> bool {
    matches!(
        state,
        ClipState::Planned
            | ClipState::Blocked
            | ClipState::Failed
            | ClipState::Rejected
            | ClipState::Stale
    )
}

/// Append the silent-film mark and the frames this join requires.
///
/// A script-blocked clip is left unchanged. The flags record that the shot
/// may be quoted; they are not image files.
#[must_use]
pub fn with_shooting_conditions(mut draft: ClipDraft) -> ClipDraft {
    if draft.script_blocked {
        return draft;
    }
    draft.prompt = shoot_prompt(&draft.prompt, draft.video);
    draft.frames = shoot_frames(draft.join, draft.video, draft.frames);
    draft
}

/// Replace one clip and run the same preflight the tools use.
pub fn write_clip(
    path: &Path,
    plan_id: &str,
    draft: ClipDraft,
) -> Result<DeskAction, DeskError> {
    let clip_id = draft.id.clone();
    edit_book(path, |book| {
        if let Err(fault) = book.upsert_clip(plan_id, draft) {
            return Err(from_fault(book, fault));
        }
        let state = match book.preflight(&clip_id) {
            Ok(state) => state,
            Err(fault) => return Err(from_fault(book, fault)),
        };
        Ok(DeskAction::Clip { clip_id, state })
    })
}

/// Turn manuscript pages into shots on an existing plan.
pub fn draft_folder(
    path: &Path,
    plan_id: &str,
    folder: &Path,
) -> Result<DeskAction, DeskError> {
    let seeds = seeds_from_folder(folder);
    if seeds.is_empty() {
        return Err(DeskError {
            code: "manuscript",
            detail: String::new(),
        });
    }
    edit_book(path, |book| apply_seeds(book, plan_id, &seeds))
}

/// Repair every editable shot in place, then resume a quote pause.
pub fn prepare_shots(
    path: &Path,
    plan_id: &str,
) -> Result<DeskAction, DeskError> {
    edit_book(path, |book| {
        if let Err(fault) = book.resume_after_quote_pause(plan_id) {
            return Err(from_fault(book, fault));
        }
        let views = book.clip_views(plan_id);
        if views.is_empty() {
            return Err(DeskError {
                code: "empty",
                detail: String::new(),
            });
        }
        let mut ready = 0_u32;
        let mut held = 0_u32;
        let mut touched = false;
        for clip in views {
            if !clip_needs_prepare(clip.state) {
                continue;
            }
            if clip.script_blocked {
                held = held.saturating_add(1);
                continue;
            }
            let clip_id = clip.id.clone();
            let draft = with_shooting_conditions(view_draft(&clip));
            if let Err(fault) = book.upsert_clip(plan_id, draft) {
                return Err(from_fault(book, fault));
            }
            match book.preflight(&clip_id) {
                Ok(ClipState::Ready) => ready = ready.saturating_add(1),
                Ok(_) => held = held.saturating_add(1),
                Err(fault) => return Err(from_fault(book, fault)),
            }
            touched = true;
        }
        if !touched && held == 0 {
            return Err(DeskError {
                code: "revision",
                detail: String::new(),
            });
        }
        Ok(DeskAction::Prepared { ready, held })
    })
}

/// Quote every ready clip, or return the quote that is still open.
pub fn quote_ready(
    path: &Path,
    plan_id: &str,
    now: u64,
) -> Result<DeskAction, DeskError> {
    let book = load(path)?;
    if let Some(ticket) = book.open_ticket(plan_id)
        && ticket.expires_at > now
    {
        return Ok(DeskAction::Quote {
            ticket_id: ticket.id,
            estimate: ticket.estimate,
        });
    }
    edit_book(path, |book| {
        let expired = book.open_ticket(plan_id);
        if let Some(ticket) = expired
            && let Err(fault) = book.release_ticket(&ticket.id)
        {
            return Err(from_fault(book, fault));
        }
        let ready = ready_ids(book, plan_id);
        if ready.is_empty() {
            return Err(DeskError {
                code: "empty",
                detail: String::new(),
            });
        }
        if let Err(fault) = book.ensure_desk_room(plan_id, DESK_ALLOWANCE) {
            return Err(from_fault(book, fault));
        }
        let ticket_id = format!("q-{}", book.generation().saturating_add(1));
        let estimate = match book.propose(
            &ticket_id,
            plan_id,
            &ready,
            now.saturating_add(QUOTE_TTL_SECS),
        ) {
            Ok(estimate) => estimate,
            Err(fault) => return Err(from_fault(book, fault)),
        };
        Ok(DeskAction::Quote {
            ticket_id,
            estimate,
        })
    })
}

/// Drop an open quote so its clips can be edited again.
pub fn withdraw_quote(
    path: &Path,
    ticket_id: &str,
) -> Result<DeskAction, DeskError> {
    let id = ticket_id.to_string();
    edit_book(path, |book| {
        if let Err(fault) = book.release_ticket(&id) {
            return Err(from_fault(book, fault));
        }
        Ok(DeskAction::Withdrawn { ticket_id: id })
    })
}

/// Record upload consent and submit a quote the user just confirmed.
pub fn confirm_submit(
    path: &Path,
    ticket_id: &str,
    now: u64,
) -> Result<DeskAction, DeskError> {
    let id = ticket_id.to_string();
    edit_book(path, |book| {
        book.set_consent(true);
        if let Err(fault) = book.submit(&id, now, true) {
            return Err(from_fault(book, fault));
        }
        Ok(DeskAction::Submitted { ticket_id: id })
    })
}

/// Adopt one generated clip. The user confirmation is this call.
pub fn confirm_adopt(
    path: &Path,
    clip_id: &str,
) -> Result<DeskAction, DeskError> {
    let id = clip_id.to_string();
    edit_book(path, |book| {
        if let Err(fault) = book.adopt(&id, true) {
            return Err(from_fault(book, fault));
        }
        Ok(DeskAction::Adopted { clip_id: id })
    })
}

/// Adopt every generated clip on the plan.
pub fn adopt_generated(
    path: &Path,
    plan_id: &str,
) -> Result<DeskAction, DeskError> {
    edit_book(path, |book| {
        let ids: Vec<String> = book
            .clip_views(plan_id)
            .into_iter()
            .filter(|clip| clip.state == ClipState::Generated)
            .map(|clip| clip.id)
            .collect();
        if ids.is_empty() {
            return Err(DeskError {
                code: "adopt",
                detail: String::new(),
            });
        }
        for id in &ids {
            if let Err(fault) = book.adopt(id, true) {
                return Err(from_fault(book, fault));
            }
        }
        Ok(DeskAction::Reviewed {
            adopted: u32::try_from(ids.len()).unwrap_or(u32::MAX),
        })
    })
}

/// Report whether every clip in the plan is adopted.
pub fn check_assemble(
    path: &Path,
    plan_id: &str,
) -> Result<DeskAction, DeskError> {
    let book = load(path)?;
    if book.status(plan_id).is_err() {
        return Err(from_fault(&book, BookFault::Missing));
    }
    Ok(match book.assemble(plan_id) {
        AssembleGate::Ready => DeskAction::Assembled,
        AssembleGate::Blocked => DeskAction::AssembleWaiting,
    })
}

fn board_from(book: &ProductionBook, opus_id: &str) -> FilmBoard {
    let mine = own_plan(book, opus_id);
    let plan_id = mine.map(|plan| plan.plan_id);
    let other_active = active_plan(book)
        .filter(|active| plan_id.as_ref().is_none_or(|mine| mine != active));
    let glance = plan_id.as_deref().and_then(|id| book.status(id).ok());
    let clips = match plan_id.as_deref() {
        Some(id) => book.clip_views(id),
        None => Vec::new(),
    };
    let ticket = plan_id.as_deref().and_then(|id| book.open_ticket(id));
    FilmBoard {
        glance,
        clips,
        ticket,
        consented: book.upload_consented(),
        other_active,
    }
}

fn own_plan(
    book: &ProductionBook,
    opus_id: &str,
) -> Option<crate::book::PlanListing> {
    let mut rows = book.listings(Some(opus_id));
    if let Some(index) = rows.iter().position(|plan| plan.active) {
        return Some(rows.swap_remove(index));
    }
    rows.pop()
}

fn active_plan(book: &ProductionBook) -> Option<String> {
    book.listings(None)
        .into_iter()
        .find(|plan| plan.active)
        .map(|plan| plan.plan_id)
}

fn plan_id_for(opus_id: &str) -> String {
    let mut id = String::from("plan-");
    for ch in opus_id.chars() {
        if ch.is_ascii_alphanumeric() || ch == '-' {
            id.push(ch.to_ascii_lowercase());
        }
    }
    if id.len() == "plan-".len() {
        id.push_str("work");
    }
    // The id is ASCII, so this byte length is a character boundary.
    id.truncate(80);
    id
}

fn apply_seeds(
    book: &mut ProductionBook,
    plan_id: &str,
    seeds: &[Seed],
) -> Result<DeskAction, DeskError> {
    let mut written = 0_u32;
    let mut skipped = 0_u32;
    for (index, seed) in seeds.iter().enumerate() {
        let clip_id = format!("s{:02}", index.saturating_add(1));
        let draft = ClipDraft {
            id: clip_id.clone(),
            join: Join::Independent,
            prompt: seed.prompt.clone(),
            video: true,
            frames: AdoptedFrames {
                sheet: true,
                layout: true,
                previous_out: false,
                keyframe: true,
            },
            script_blocked: false,
            source_hash: seed.source_hash.clone(),
        };
        match book.upsert_clip(plan_id, draft) {
            Err(BookFault::Revision) => {
                skipped = skipped.saturating_add(1);
            }
            Err(fault) => return Err(from_fault(book, fault)),
            Ok(()) => match book.preflight(&clip_id) {
                Ok(_) => written = written.saturating_add(1),
                Err(fault) => return Err(from_fault(book, fault)),
            },
        }
    }
    if written == 0 {
        return Err(DeskError {
            code: "revision",
            detail: String::new(),
        });
    }
    Ok(DeskAction::Drafted { written, skipped })
}

fn view_draft(clip: &ClipView) -> ClipDraft {
    ClipDraft {
        id: clip.id.clone(),
        join: clip.join,
        prompt: clip.prompt.clone(),
        video: clip.video,
        frames: clip.frames,
        script_blocked: clip.script_blocked,
        source_hash: clip.source_hash.clone(),
    }
}

fn shoot_prompt(prompt: &str, video: bool) -> String {
    let trimmed = prompt.trim();
    if !video || trimmed.contains(SILENT_FILM_MARK) {
        return trimmed.to_string();
    }
    if trimmed.is_empty() {
        SILENT_FILM_MARK.to_string()
    } else {
        format!("{trimmed}\n{SILENT_FILM_MARK}")
    }
}

const fn shoot_frames(
    join: Join,
    video: bool,
    frames: AdoptedFrames,
) -> AdoptedFrames {
    if !video {
        return AdoptedFrames {
            sheet: true,
            layout: true,
            previous_out: frames.previous_out,
            keyframe: frames.keyframe,
        };
    }
    match join {
        Join::Continue => AdoptedFrames {
            sheet: true,
            layout: true,
            previous_out: true,
            keyframe: frames.keyframe,
        },
        Join::Inherit | Join::Independent => AdoptedFrames {
            sheet: true,
            layout: true,
            keyframe: true,
            previous_out: frames.previous_out,
        },
    }
}

fn ready_ids(book: &ProductionBook, plan_id: &str) -> Vec<String> {
    book.clip_views(plan_id)
        .into_iter()
        .filter(|clip| clip.state == ClipState::Ready)
        .map(|clip| clip.id)
        .collect()
}

fn seeds_from_folder(folder: &Path) -> Vec<Seed> {
    let mut seeds = Vec::new();
    for page in manuscript_pages(folder) {
        let Ok(text) = flowy_core::fs::read_to_string(&page.path) else {
            continue;
        };
        seeds.extend(seeds_from_page(&page.relative, &text));
    }
    seeds
}

fn seeds_from_page(relative: &str, text: &str) -> Vec<Seed> {
    let screenplay =
        relative.starts_with("剧本/") || relative.starts_with("剧本\\");
    if screenplay {
        let scenes = parse_episode(text).episode.scenes;
        if !scenes.is_empty() {
            return scenes.iter().map(scene_seed).collect();
        }
    }
    vec![chapter_seed(text)]
}

fn scene_seed(scene: &Scene) -> Seed {
    let mut body = String::new();
    if let Some(summary) = scene.header_value("梗概") {
        body.push_str(summary.trim());
        body.push('\n');
    }
    for block in &scene.blocks {
        for line in &block.lines {
            if let BlockLine::Action(text) = line {
                body.push_str(text.trim());
                body.push('\n');
            }
        }
    }
    let prompt = with_mark(&scene.title, &body);
    Seed {
        source_hash: content_hash(&prompt),
        prompt,
    }
}

fn chapter_seed(text: &str) -> Seed {
    let chapter = parse_chapter(text);
    let mut body = String::new();
    if !chapter.summary.trim().is_empty() {
        body.push_str(chapter.summary.trim());
        body.push('\n');
    }
    body.push_str(chapter.body.trim());
    let prompt = with_mark(&chapter.title, &body);
    Seed {
        source_hash: content_hash(&chapter.body),
        prompt,
    }
}

fn with_mark(title: &str, body: &str) -> String {
    let mut text = String::new();
    let title = title.trim();
    if !title.is_empty() {
        text.push_str(title);
        text.push('\n');
    }
    let clipped: String = body.trim().chars().take(PROMPT_CHARS).collect();
    text.push_str(&clipped);
    if text.contains(SILENT_FILM_MARK) {
        text.trim().to_string()
    } else if text.trim().is_empty() {
        SILENT_FILM_MARK.to_string()
    } else {
        format!("{}\n{SILENT_FILM_MARK}", text.trim())
    }
}

fn from_fault(book: &ProductionBook, fault: BookFault) -> DeskError {
    let detail = if fault == BookFault::Occupied {
        active_plan(book).unwrap_or_default()
    } else {
        String::new()
    };
    DeskError {
        code: fault_code(fault),
        detail,
    }
}

fn load(path: &Path) -> Result<ProductionBook, DeskError> {
    load_stored(path).map_err(|error| DeskError {
        code: "book",
        detail: error.to_string(),
    })
}

fn edit_book(
    path: &Path,
    edit: impl FnOnce(&mut ProductionBook) -> Result<DeskAction, DeskError>,
) -> Result<DeskAction, DeskError> {
    let mut book = load(path)?;
    let action = edit(&mut book)?;
    book.bump_generation();
    save_book(path, &book).map_err(|error| DeskError {
        code: "book",
        detail: error.to_string(),
    })?;
    Ok(action)
}
