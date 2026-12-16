//! Manuscript editor for one opus file.
//!
//! The layout follows the Reveric chapter editor that is useful here: an
//! outline of scenes or chapters beside the source. Reading shows scene
//! headings, cues, and directives. Editing uses the shared multiline control.
//! `@` completion comes from the character bible. There is no second chat
//! column; conversation stays in the project session.
//!
//! A clean buffer reloads when the file changes. A dirty buffer asks the user
//! to adopt that version or keep theirs. The other version is returned with
//! the save so the host can keep it. This crate does not merge lines.

mod cast;
mod document;
mod view;

pub use cast::speakers_from_folder;
pub use document::{
    DiskNotice, FindHit, ManuscriptBuffer, OutlineEntry, ReadKind, ReadLine,
    SaveRequest, find_all, insert_speaker, matching_speakers, mention_query,
    outline, read_lines, replace_all,
};
pub use view::{EditorMode, ManuscriptEditor, ManuscriptLabels};
