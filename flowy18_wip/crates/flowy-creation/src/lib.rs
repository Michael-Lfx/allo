//! Opus text kernel for the creation module.
//!
//! Responsibility: stable ids, the screenplay / novel / bible format, validation,
//! dialogue timing, save normalization, the work brief, and the app-data catalog
//! that binds a session to an opus folder.
//!
//! Non-responsibility: GPUI, HTTP, media generation, session JSONL, conversation
//! artifacts, and tool registration. The text files in the opus folder stay the
//! source of truth. This crate never writes a `.flowy` database into that folder.

mod bible;
mod brief;
mod cards;
mod catalog;
mod content_hash;
mod draft;
mod duration;
mod front_matter;
mod id;
mod import;
mod issue;
mod library;
mod normalize;
mod novel;
mod opus_delete;
mod opus_path;
mod pages;
mod reorder;
mod screenplay;
mod text_save;
mod text_shape;
mod validate;

pub use bible::{
    CharacterSetting, NamedSetting, StyleSetting, parse_character,
    parse_named_setting, parse_style,
};
pub use brief::{
    BRIEF_CHAR_BUDGET, BRIEF_TRUNCATION_MARK, BriefSources, limit_brief,
    load_brief_sources, render_brief,
};
pub use cards::{SettingCard, SettingKind, setting_cards};
pub use catalog::{
    AdoptResult, BindFault, CatalogFault, CatalogGuard, FolderState,
    OpusCatalog, OpusKind, OpusWork, list_opus_in_creation, load_catalog,
    unlist_opus_from_creation, unlist_opus_from_library,
};
pub use content_hash::content_hash;
pub use draft::{Draft, clear_draft, load_draft, write_draft};
pub use duration::{
    DEFAULT_FAST_CHARS_PER_SEC, DEFAULT_SLOW_CHARS_PER_SEC, DurationEstimate,
    SpeechRate, estimate_episode, speakable_units, speech_rate_from_front,
};
pub use front_matter::{FrontMatter, FrontValue};
pub use id::{IdFault, IdPrefix, is_scene_id, is_stable_id, new_id};
pub use import::{
    ImportFault, ImportedChapter, WrittenNovel, split_manuscript,
    write_imported_novel,
};
pub use issue::{FormatIssue, IssueCode, IssueLevel};
pub use library::{
    OpusAvailability, OpusLibraryEntry, project_opus_library, shelf_window,
};
pub use normalize::{
    IssuedId, IssuedRole, NormalizeFault, NormalizeOutcome,
    normalization_observation, normalize_file, normalize_on_save,
};
pub use novel::{ChapterDoc, OpusCard, parse_chapter, parse_opus};
pub use opus_delete::{RemovalMode, remove_opus};
pub use opus_path::is_forbidden_opus_sidecar;
pub use pages::{ManuscriptPage, manuscript_pages};
pub use reorder::{ChapterMove, reorder_chapters, resume_reorder};
pub use screenplay::{
    Block, BlockLine, ClipFreshness, Cue, Directive, Episode, EpisodeDoc,
    FILE_SOFT_LIMIT_BYTES, Scene, SourceRange, clip_freshness, parse_episode,
    present_names,
};
pub use text_save::{SaveMode, TextSave, commit_text, save_text};
pub use validate::{
    PlaceCard, SpeakerCard, blocks_planning, reference_issues, validate_episode,
};
