//! Standalone 3-table local `memory.sqlite` store (zero GPUI, zero HTTP, zero LLM).

mod error;
mod open_probe;
mod query;
mod requests;
mod schema;
mod store;
mod types;
mod validation;

pub use error::{MemoryError, MemoryResult};
pub use requests::{
    CleanupReport, CleanupState, CreateItemInput, CreateSubjectInput,
    DialogueCandidateQuery, DialoguePreviewResolution, ForgetItemInput,
    ForgetOutcome, ManageItemQuery, MemoryItemPage, PageRequest,
    PreviewItemStatus, PreviewSelectionRef, SetItemStatusInput,
    UpdateItemInput, UpdateSubjectInput,
};
pub use store::MemoryStore;
pub use types::{
    DEFAULT_PAGE_LIMIT, DialogueScope, MAX_CONTACT_ORG_CHARS,
    MAX_DIALOGUE_PREVIEW_ITEMS, MAX_ITEM_BODY_CHARS, MAX_ITEM_TITLE_CHARS,
    MAX_PAGE_LIMIT, MAX_SUBJECT_NAME_CHARS, MEMORY_BUSY_TIMEOUT_MS,
    MEMORY_DB_FILENAME, MEMORY_SCHEMA_VERSION, ManageScope, MemoryCategory,
    MemoryHistoryEntry, MemoryItem, MemoryItemSummary, MemoryPragmas,
    MemoryStatus, MemorySubject, SELF_SUBJECT_ID, SUMMARY_BODY_PREVIEW_CHARS,
    SubjectKind,
};
