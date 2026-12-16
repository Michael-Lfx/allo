//! Zero-UI, zero-HTTP, zero-LLM persistence contracts and `SQLite` WAL runtime for Flowy 1.8.

pub mod capability;
mod cas_blob_io;
mod cas_legacy_reconcile;
pub mod cas_store;
pub mod ids;
mod local_file_io;
pub mod memory;
mod prepared_recovery;
pub mod rollback_executor;
mod rollback_quarantine;
pub mod schema;
pub mod session_jsonl;
pub mod sqlite_runtime;
pub mod store_error;
pub mod verdict;

pub use capability::{
    ActionReversibility, BudgetPolicyTable, DEFAULT_APPROVAL_TTL_SECS,
    DEFAULT_MAX_QUEUED_WORK, DEFAULT_ROLLBACK_RESERVE_BYTES,
    HostImmutableConfig, ManagedPlanWrite, ScopedBusinessWrite,
    SecurityPolicyTable, VerificationPolicyTable,
};
pub use cas_blob_io::{
    dedupe_existing_safe_cas_roots, find_innermost_safe_cas_dir,
    probe_existing_safe_cas_dir, probe_existing_safe_workspace_cas_dir,
    same_physical_dir,
};
pub use cas_store::{
    CasGcReport, CasObjectRecord, CasObjectRootRecord, CasStore,
    LegacyCasAttributionReport, QuotaSnapshot,
};
pub use ids::{
    BootId, ContentDigest, MAX_WAL_ENTRIES_PER_TASK, MAX_WORK_SLOTS, RunId,
    SessionId, TaskId, TaskScopeId, TicketId, VolumeFileId, WalSeq, WorkSlotId,
};
pub use local_file_io::{
    lexical_path_is_under_root, normalize_lexical_abs_path,
    probe_regular_file_identity, wal_paths_match,
};
pub use memory::{
    CleanupReport, CleanupState, CreateItemInput, CreateSubjectInput,
    DialogueCandidateQuery, DialoguePreviewResolution, DialogueScope,
    ForgetItemInput, ForgetOutcome, MEMORY_DB_FILENAME, MEMORY_SCHEMA_VERSION,
    ManageItemQuery, ManageScope, MemoryCategory, MemoryError,
    MemoryHistoryEntry, MemoryItem, MemoryItemPage, MemoryItemSummary,
    MemoryPragmas, MemoryResult, MemoryStatus, MemoryStore, MemorySubject,
    PageRequest, PreviewItemStatus, PreviewSelectionRef, SELF_SUBJECT_ID,
    SetItemStatusInput, SubjectKind, UpdateItemInput, UpdateSubjectInput,
};
pub use prepared_recovery::PreparedRecoveryReport;
pub use rollback_executor::{
    PreparedMutationGuard, PreservedConflictCopy, RollbackError,
    RollbackExecutor, RollbackPlanRecord, RollbackPlanState, RollbackReport,
    RollbackResumeReport, RollbackStepOutcome,
};
pub use schema::{
    CURRENT_SCHEMA_VERSION, DEFAULT_TOTAL_QUOTA_BYTES,
    INITIAL_MIN_READER_VERSION, READER_SCHEMA_VERSION, SchemaMetadata,
};
pub use session_jsonl::{JsonlRecoveryReport, SessionJsonlLog};
pub use sqlite_runtime::{
    ApprovalConsumeOutcome, ApprovalTicketRecord, ApprovalTicketStatus,
    CheckpointReport, DEFAULT_WAL_CHECKPOINT_THRESHOLD_FRAMES,
    MutationWalEntry, QuotaReservationKind, RuntimePragmas, RuntimeStore,
    SQLITE_BUSY_TIMEOUT_MS, ShortWriteTx, TaskResourceKind, TaskScopeRecord,
    WalIntentState, WorkQueueItem, WorkQueueStatus, WriterExclusiveGuard,
    WriterSharedGuard,
};
pub use store_error::{StoreError, StoreResult};
pub use verdict::{
    CheckOutcome, NamedCheckOutcome, ReportStaleReason, VerifyReportRecord,
};
