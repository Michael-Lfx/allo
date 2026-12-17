//! Query, mutation, cleanup, and dialogue preview request/response contracts.

use std::fmt;

use serde::{Deserialize, Serialize};

use super::types::{
    DEFAULT_PAGE_LIMIT, DialogueScope, ManageScope, MemoryCategory, MemoryItem,
    MemoryItemSummary, MemoryStatus, MemoryUsageOutcome, SubjectKind,
};

/// Bounded offset pagination request.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageRequest {
    pub limit: usize,
    pub offset: usize,
}

impl Default for PageRequest {
    fn default() -> Self {
        Self {
            limit: DEFAULT_PAGE_LIMIT,
            offset: 0,
        }
    }
}

/// Paginated result page ordered stably by `updated_at_ms DESC, id ASC`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryItemPage {
    pub items: Vec<MemoryItemSummary>,
    pub limit: usize,
    pub offset: usize,
    pub has_more: bool,
}

/// Scoped management query parameters.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManageItemQuery {
    pub scope: ManageScope,
    pub search_query: String,
    pub include_muted: bool,
    pub include_archived: bool,
    pub page: PageRequest,
}

/// Scoped dialogue candidate query parameters (always active, never archived).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DialogueCandidateQuery {
    pub scope: DialogueScope,
    pub search_query: String,
    pub page: PageRequest,
}

/// Input for creating a `matter` or `contact` subject (`self` is immutable/seeded).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreateSubjectInput {
    pub kind: SubjectKind,
    pub name: String,
    pub contact_org: Option<String>,
}

/// Input for updating a non-archived `matter` or `contact` subject with optimistic locking.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateSubjectInput {
    pub subject_id: String,
    pub expected_rev: i64,
    pub name: String,
    pub contact_org: Option<String>,
}

/// Input for creating a new memory item with strict subject/matter scope validation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreateItemInput {
    pub subject_id: String,
    pub matter_id: Option<String>,
    pub category: MemoryCategory,
    pub title: String,
    pub body: String,
}

/// Input for editing an existing memory item within its immutable scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UpdateItemInput {
    pub scope: ManageScope,
    pub item_id: String,
    pub expected_rev: i64,
    pub category: MemoryCategory,
    pub title: String,
    pub body: String,
}

/// Input for toggling an item between `active` and `muted` without duplicating history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SetItemStatusInput {
    pub scope: ManageScope,
    pub item_id: String,
    pub expected_rev: i64,
    pub status: MemoryStatus,
}

/// Input for forgetting one memory item (and cascading its history) within scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForgetItemInput {
    pub scope: ManageScope,
    pub item_id: String,
    pub expected_rev: i64,
    pub include_archived: bool,
}

/// Honest WAL physical cleanup state after a committed forget or open/retry check.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CleanupState {
    Completed,
    Pending,
}

/// Detailed checkpoint and managed WAL verification outcome.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CleanupReport {
    pub state: CleanupState,
    pub busy: i64,
    pub log_frames: i64,
    pub checkpointed_frames: i64,
    pub wal_bytes: u64,
    pub detail: Option<String>,
}

/// Result returned after a forget transaction commits and post-commit WAL cleanup runs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForgetOutcome {
    pub item_id: String,
    pub cleanup: CleanupReport,
}

/// Reference to a selected dialogue preview item pinned by `(item_id, expected_rev)`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviewSelectionRef {
    pub item_id: String,
    pub expected_rev: i64,
}

/// Per-item resolution status when refreshing local dialogue preview items.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PreviewItemStatus {
    Valid(MemoryItem),
    Updated { item_id: String, current_rev: i64 },
    Unavailable { item_id: String },
}

/// Scoped local preview resolution result (max 5 deduplicated items).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DialoguePreviewResolution {
    pub items: Vec<PreviewItemStatus>,
    pub truncated_over_limit: bool,
}

/// One user-confirmed memory item pinned by ID, revision, and exact displayed title/body.
#[derive(Clone, PartialEq, Eq)]
pub struct ConfirmedMemoryRef {
    pub item_id: String,
    pub expected_rev: i64,
    pub expected_title: String,
    pub expected_body: String,
}

impl fmt::Debug for ConfirmedMemoryRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConfirmedMemoryRef")
            .field("item_id", &self.item_id)
            .field("expected_rev", &self.expected_rev)
            .field("title_len", &self.expected_title.len())
            .field("body_len", &self.expected_body.len())
            .finish()
    }
}

/// Input for atomically verifying a confirmed 1..=5 batch and reserving `unknown` usage rows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReserveUsageInput {
    pub scope: DialogueScope,
    pub turn_id: String,
    pub session_id: String,
    pub items: Vec<ConfirmedMemoryRef>,
}

/// Verified items returned alongside the `mutation_epoch` that must still match at delivery.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReservedUsageBatch {
    pub turn_id: String,
    pub session_id: String,
    pub mutation_epoch: u64,
    pub items: Vec<MemoryItem>,
}

/// Conditional settlement of previously reserved `unknown` rows (never inserts or UPSERTs).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SettleUsageInput {
    pub item_ids: Vec<String>,
    pub turn_id: String,
    pub session_id: String,
    pub outcome: MemoryUsageOutcome,
}
