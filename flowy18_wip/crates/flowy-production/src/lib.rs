//! Per-opus production store.
//!
//! Manuscripts stay in the opus folder. This crate stores the studio
//! projection: episodes, reference images, segments, takes, and media tasks.
//! It does not call the network and it does not draw a window.

mod adopt;
mod draft;
mod error;
mod legacy;
mod semantic;
mod stage;
mod store;

pub use adopt::{
    is_placeholder_screenplay, manuscript_is_usable, prose_preview,
};
pub use draft::{
    DraftSegment, MentionSlot, StylePreset, bind_mentions, character_names,
    cue_lines, draft_segments, reference_prompt, script_blocks_extract,
    style_presets,
};
pub use error::StoreError;
pub use legacy::{LegacyImport, import_legacy_json};
pub use semantic::{
    BoardShot, CastSheet, LookVariant, PersonCard, PlaceCard, PropCard,
    apply_video_prompts, bible_field, bible_rel, image_prompt, json_object,
    name_list, parse_board, parse_cast, place_label, save_board, save_cast,
    save_cast_kind, screen_rel, screenplay_text, stored_picture, visual_notes,
    write_picture,
};
pub use stage::{TaskFault, TaskKind, TaskStage};
pub use store::{
    AssetRow, BindRow, EpisodeRow, ExportRow, FilmRow, ProductionStore,
    ProjectRow, SegmentDraft, SegmentRow, SnapshotRow, StylingRow, TakeRow,
    TaskRow, VoiceRow, WakeRow, studios_dir,
};
