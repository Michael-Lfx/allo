//! Per-opus production store.
//!
//! Manuscripts stay in the opus folder. This crate stores the studio
//! projection: episodes, reference images, segments, takes, and media tasks.
//! It does not call the network and it does not draw a window.

mod adopt;
mod draft;
mod error;
mod legacy;
mod stage;
mod store;

pub use adopt::{
    is_placeholder_screenplay, manuscript_is_usable, prose_preview,
};
pub use draft::{
    DraftSegment, MentionSlot, StylePreset, bind_mentions, cue_lines,
    draft_segments, reference_prompt, script_blocks_extract, style_presets,
};
pub use error::StoreError;
pub use legacy::{LegacyImport, import_legacy_json};
pub use stage::{TaskFault, TaskKind, TaskStage};
pub use store::{
    AssetRow, EpisodeRow, ExportRow, FilmRow, ProductionStore, ProjectRow,
    SegmentDraft, SegmentRow, TakeRow, TaskRow, WakeRow, studios_dir,
};
