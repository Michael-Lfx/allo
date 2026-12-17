//! Scoped background-serialized local memory service and `SQLite` store for Flowy 1.8.
//!
//! Exposes only [`MemoryService`], [`ScopedReadOutcome`], and the domain types
//! required by workspace callers. The underlying `MemoryStore`, `SQLite`
//! connection, DDL, query builders, validation helpers, and file-safety open
//! probes remain crate-private.

mod error;
mod open_probe;
mod query;
mod requests;
mod schema;
mod service;
mod store;
mod types;
mod validation;

#[cfg(test)]
mod store_tests;

pub use error::{MemoryError, MemoryResult};
pub use requests::{
    CleanupReport, CleanupState, ConfirmedMemoryRef, CreateItemInput,
    CreateSubjectInput, DialogueCandidateQuery, DialoguePreviewResolution,
    ForgetItemInput, ForgetOutcome, ManageItemQuery, MemoryItemPage,
    PageRequest, PreviewItemStatus, PreviewSelectionRef, ReserveUsageInput,
    ReservedUsageBatch, SetItemStatusInput, SettleUsageInput, UpdateItemInput,
    UpdateSubjectInput,
};
pub use service::{MemoryService, ScopedReadOutcome};
pub use types::{
    DEFAULT_PAGE_LIMIT, DialogueScope, MAX_CONTACT_ORG_CHARS,
    MAX_DIALOGUE_PREVIEW_ITEMS, MAX_ITEM_BODY_CHARS, MAX_ITEM_TITLE_CHARS,
    MAX_PAGE_LIMIT, MAX_SOURCE_EXCERPT_CHARS, MAX_SUBJECT_NAME_CHARS,
    MEMORY_DB_FILENAME, MEMORY_SCHEMA_VERSION, ManageItemDetail, ManageScope,
    MemoryCategory, MemoryHistoryEntry, MemoryItem, MemoryItemSummary,
    MemoryStatus, MemorySubject, MemoryUsageOutcome, MemoryUsageRecord,
    SELF_SUBJECT_ID, SubjectKind,
};
