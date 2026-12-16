//! Opus tools for a full-permission Worker.
//!
//! Registration does not touch the disk. The tools write the opus folder
//! directly and never call `publish_file`. A Home session may create a folder
//! outside its sandbox; manuscript writes wait until the host has opened the
//! project session. The work brief is appended by the host at the end of the
//! dynamic context, not in the static system prompt.

mod bible_write;
mod import_opus;
mod opus_create;
mod policy;
mod production;
mod provider;
mod script_read;
mod session;

pub use flowy_creation::ImportFault;
pub use import_opus::{IndexFault, IndexedNovel, index_imported_novel};
pub use production::production_generation;
pub use provider::CreationToolProvider;
pub use session::{
    MentionSwitch, OpusBinding, bind_session, bound_session_brief,
    catalog_path, lookup_opus, mention_switch, session_opus,
    unbind_deleted_session,
};
