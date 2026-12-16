//! Production state for image and video generation.
//!
//! The gateway client stays in `flowy-media-gateway`. This crate owns the local
//! phases, the clip transitions, and the durable wake outbox. It does not call
//! the network and it does not draw cards.

mod book;
mod clip;
mod desk;
mod phase;
mod quirks;
mod store;
mod wake;

pub use book::{
    AssembleGate, AttemptPlan, BookFault, ClipDraft, ClipView, CreateFault,
    DownloadNote, PlanListing, PlanPhase, ProductionBook, ResumeAction,
    SILENT_FILM_MARK, StatusReport, TicketView, accept_once,
    create_attempt_plan, fault_code, load_book, notification_text,
    poll_holds_directory_lease, production_log_line, reference_images_allowed,
    save_book, wait_budget_secs,
};
pub use clip::{
    AdoptedFrames, ClipState, ClipStep, Join, advance, video_may_submit,
};
pub use desk::{
    DESK_ALLOWANCE, DeskAction, DeskError, FilmBoard, adopt_generated,
    check_assemble, clip_needs_prepare, confirm_adopt, confirm_submit,
    draft_folder, ensure_plan, film_board, prepare_shots, quote_ready,
    with_shooting_conditions, withdraw_quote, write_clip,
};
pub use phase::{
    ImagePhase, VideoPhase, from_gateway, reconcile_image, reconcile_video,
};
pub use quirks::{NormalizedVideo, normalize_video};
pub use store::{
    ProductionFile, StoredImage, StoredVideo, load_production, save_production,
};
pub use wake::{INBOX_LIMIT, ProductionWake, next_wake, trim_inbox};
