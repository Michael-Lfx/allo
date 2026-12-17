//! Core domain models, scope enums, and schema constants for local memory storage.

use std::fmt;

use serde::{Deserialize, Serialize};

/// Default filename for the standalone local memory database under the desktop data root.
pub const MEMORY_DB_FILENAME: &str = "memory.sqlite";

/// Current `PRAGMA user_version` for the 5-table local memory database.
pub const MEMORY_SCHEMA_VERSION: u32 = 3;

/// Built-in immutable subject ID for self-scoped global memories.
pub const SELF_SUBJECT_ID: &str = "sub-self";

/// Required `SQLite` busy timeout in milliseconds.
pub const MEMORY_BUSY_TIMEOUT_MS: u32 = 5_000;

/// Maximum Unicode scalar length for `memory_subject.name`.
pub const MAX_SUBJECT_NAME_CHARS: usize = 120;

/// Maximum Unicode scalar length for `memory_subject.contact_org`.
pub const MAX_CONTACT_ORG_CHARS: usize = 120;

/// Maximum Unicode scalar length for `memory_item.title`.
pub const MAX_ITEM_TITLE_CHARS: usize = 160;

/// Maximum Unicode scalar length for `memory_item.body`.
pub const MAX_ITEM_BODY_CHARS: usize = 4_000;

/// Maximum Unicode scalar length for `memory_source_excerpt.excerpt`.
pub const MAX_SOURCE_EXCERPT_CHARS: usize = MAX_ITEM_BODY_CHARS;

/// Character budget for `body_preview` returned on paginated summary rows.
pub const SUMMARY_BODY_PREVIEW_CHARS: usize = 200;

/// Default page size for paginated memory queries.
pub const DEFAULT_PAGE_LIMIT: usize = 50;

/// Maximum allowed page size for paginated memory queries.
pub const MAX_PAGE_LIMIT: usize = 200;

/// Maximum number of local preview items allowed simultaneously in dialogue view.
pub const MAX_DIALOGUE_PREVIEW_ITEMS: usize = 5;

/// Fixed subject kinds stored in `memory_subject.kind`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubjectKind {
    #[serde(rename = "self")]
    SelfSubject,
    Matter,
    Contact,
}

impl SubjectKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SelfSubject => "self",
            Self::Matter => "matter",
            Self::Contact => "contact",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "self" => Some(Self::SelfSubject),
            "matter" => Some(Self::Matter),
            "contact" => Some(Self::Contact),
            _ => None,
        }
    }
}

/// Content categories stored in `memory_item.category` and `memory_history.prev_category`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryCategory {
    Redline,
    Preference,
    Fact,
    Note,
}

impl MemoryCategory {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Redline => "redline",
            Self::Preference => "preference",
            Self::Fact => "fact",
            Self::Note => "note",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "redline" => Some(Self::Redline),
            "preference" => Some(Self::Preference),
            "fact" => Some(Self::Fact),
            "note" => Some(Self::Note),
            _ => None,
        }
    }
}

/// Active/muted visibility status stored in `memory_item.status`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryStatus {
    Active,
    Muted,
}

impl MemoryStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Muted => "muted",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "active" => Some(Self::Active),
            "muted" => Some(Self::Muted),
            _ => None,
        }
    }
}

/// Explicit management-plane scope. Never offers an unscoped `All`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ManageScope {
    SelfGlobal,
    Matter {
        matter_id: String,
    },
    ContactGlobal {
        contact_id: String,
    },
    ContactInMatter {
        contact_id: String,
        matter_id: String,
    },
}

/// Explicit dialogue-plane scope. Never offers an `All` scope or muted/archived reads.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DialogueScope {
    /// Global active items (`sub-self` and global `contact` items).
    Global,
    /// Active items bound strictly to one verified active matter.
    Matter { matter_id: String },
    /// Active items bound to one verified active matter plus global active items.
    MatterAndGlobal { matter_id: String },
}

/// Live `SQLite` connection PRAGMAs verified on every opened `MemoryStore`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemoryPragmas {
    pub journal_mode: String,
    pub foreign_keys: bool,
    pub secure_delete: bool,
    pub busy_timeout_ms: i64,
    pub synchronous: i64,
}

/// Row projection from `memory_subject`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemorySubject {
    pub id: String,
    pub kind: SubjectKind,
    pub name: String,
    pub contact_org: Option<String>,
    pub archived: bool,
    pub row_rev: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// Paginated list summary for a verified `memory_item` row (full body loaded via detail).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryItemSummary {
    pub id: String,
    pub subject_id: String,
    pub subject_kind: SubjectKind,
    pub subject_name: String,
    pub matter_id: Option<String>,
    pub category: MemoryCategory,
    pub title: String,
    pub body_preview: String,
    pub body_truncated: bool,
    pub status: MemoryStatus,
    pub row_rev: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// Complete detail record for a verified `memory_item` row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryItem {
    pub id: String,
    pub subject_id: String,
    pub subject_kind: SubjectKind,
    pub subject_name: String,
    pub matter_id: Option<String>,
    pub category: MemoryCategory,
    pub title: String,
    pub body: String,
    pub status: MemoryStatus,
    pub row_rev: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// Scoped management detail record bundling [`MemoryItem`] with its optional
/// read-only saved source excerpt (never exposed on list, preview, or outbound DTOs).
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManageItemDetail {
    pub item: MemoryItem,
    pub source_excerpt: Option<String>,
}

impl fmt::Debug for ManageItemDetail {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ManageItemDetail")
            .field("item", &self.item)
            .field(
                "source_excerpt_len",
                &self.source_excerpt.as_ref().map(String::len),
            )
            .finish_non_exhaustive()
    }
}

/// Recorded outcome for one item inside an isolated one-shot memory Q&A attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryUsageOutcome {
    Unknown,
    NotSent,
    Rejected,
    Answered,
}

impl MemoryUsageOutcome {
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::NotSent => "not_sent",
            Self::Rejected => "rejected",
            Self::Answered => "answered",
        }
    }

    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "unknown" => Some(Self::Unknown),
            "not_sent" => Some(Self::NotSent),
            "rejected" => Some(Self::Rejected),
            "answered" => Some(Self::Answered),
            _ => None,
        }
    }
}

/// Minimal local audit record from `memory_usage` (never stores body, question, or destination).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryUsageRecord {
    pub item_id: String,
    pub turn_id: String,
    pub session_id: String,
    pub created_at_ms: i64,
    pub outcome: MemoryUsageOutcome,
}
/// Read-only revision snapshot from `memory_history` ordered newest-first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryHistoryEntry {
    pub item_id: String,
    pub row_rev: i64,
    pub prev_title: String,
    pub prev_body: String,
    pub prev_category: MemoryCategory,
    pub changed_at_ms: i64,
}
