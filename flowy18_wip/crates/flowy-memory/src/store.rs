//! Single-connection local 3-table `memory.sqlite` store with short sync transactions.

use std::collections::HashSet;
use std::fmt;
use std::path::{Path, PathBuf};

use flowy_core::current_epoch_ms;
use rusqlite::{Connection, TransactionBehavior, params};
use uuid::Uuid;

use super::error::{MemoryError, MemoryResult};
#[cfg(test)]
use super::open_probe::query_pragmas;
use super::open_probe::{open_and_initialize, run_wal_truncate_cleanup};
use super::query;
use super::requests::{
    CleanupReport, CreateItemInput, CreateSubjectInput, DialogueCandidateQuery,
    DialoguePreviewResolution, ForgetItemInput, ForgetOutcome, ManageItemQuery,
    MemoryItemPage, PreviewSelectionRef, ReserveUsageInput, SetItemStatusInput,
    SettleUsageInput, UpdateItemInput, UpdateSubjectInput,
};
#[cfg(test)]
use super::types::MemoryPragmas;
use super::types::{
    DialogueScope, MAX_DIALOGUE_PREVIEW_ITEMS, ManageItemDetail, ManageScope,
    MemoryHistoryEntry, MemoryItem, MemoryStatus, MemorySubject,
    MemoryUsageOutcome, MemoryUsageRecord, SELF_SUBJECT_ID, SubjectKind,
};
use super::validation::{
    SubjectRef, validate_contact_org, validate_expected_rev, validate_id,
    validate_item_binding, validate_item_body, validate_item_title,
    validate_source_excerpt, validate_subject_name,
};

/// Single-connection local 3-table `memory.sqlite` store.
pub struct MemoryStore {
    conn: Connection,
    db_path: PathBuf,
    last_cleanup: CleanupReport,
}

impl fmt::Debug for MemoryStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemoryStore")
            .field("db_path", &self.db_path)
            .field("last_cleanup", &self.last_cleanup)
            .finish_non_exhaustive()
    }
}

impl MemoryStore {
    /// Opens or initializes a standalone 3-table `memory.sqlite` database.
    ///
    /// Probes existing files read-only BEFORE switching journal mode or mutating any byte,
    /// rejecting foreign, unknown-version, or schema-mismatched files with zero side effects.
    pub fn open(path: impl AsRef<Path>) -> MemoryResult<Self> {
        let (conn, db_path, last_cleanup) = open_and_initialize(path.as_ref())?;
        Ok(Self {
            conn,
            db_path,
            last_cleanup,
        })
    }

    /// Returns the canonical path of the opened database file.
    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    /// Queries the live `SQLite` PRAGMAs currently active on this connection.
    #[cfg(test)]
    pub fn verify_pragmas(&self) -> MemoryResult<MemoryPragmas> {
        query_pragmas(&self.conn)
    }

    /// Returns the latest observed post-forget / post-open WAL cleanup state.
    #[expect(
        clippy::unnecessary_wraps,
        reason = "matches MemoryResult signature passed to MemoryService::dispatch"
    )]
    pub fn cleanup_status(&self) -> MemoryResult<CleanupReport> {
        Ok(self.last_cleanup.clone())
    }

    /// Retries `PRAGMA wal_checkpoint(TRUNCATE)` without replaying any committed delete.
    #[expect(
        clippy::unnecessary_wraps,
        reason = "matches MemoryResult signature passed to MemoryService::dispatch"
    )]
    pub fn retry_cleanup(&mut self) -> MemoryResult<CleanupReport> {
        let report = run_wal_truncate_cleanup(&self.conn, &self.db_path);
        self.last_cleanup = report.clone();
        Ok(report)
    }

    pub fn list_subjects(
        &self,
        kind: SubjectKind,
        include_archived: bool,
    ) -> MemoryResult<Vec<MemorySubject>> {
        query::list_subjects(&self.conn, kind, include_archived)
    }

    pub fn get_subject(
        &self,
        subject_id: &str,
        include_archived: bool,
    ) -> MemoryResult<Option<MemorySubject>> {
        query::get_subject(&self.conn, subject_id, include_archived)
    }

    /// Creates a new `matter` or `contact` subject (`self` is seeded and immutable).
    pub fn create_subject(
        &mut self,
        input: CreateSubjectInput,
    ) -> MemoryResult<MemorySubject> {
        if input.kind == SubjectKind::SelfSubject {
            return Err(MemoryError::Validation {
                reason:
                    "built-in 'self' subject cannot be created or duplicated"
                        .to_owned(),
            });
        }
        validate_subject_name(&input.name)?;
        let contact_org = validate_contact_org(input.kind, input.contact_org)?;
        let id = format!("sub-{}", Uuid::now_v7());
        let now_ms = current_epoch_ms();

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(MemoryError::from_sqlite)?;
        tx.execute(
            "INSERT INTO memory_subject(id, kind, name, contact_org, archived, row_rev, created_at_ms, updated_at_ms)
             VALUES(?1, ?2, ?3, ?4, 0, 1, ?5, ?5)",
            params![id, input.kind.as_str(), input.name, contact_org, now_ms],
        )
        .map_err(MemoryError::from_sqlite)?;
        tx.commit().map_err(MemoryError::from_sqlite)?;

        Ok(MemorySubject {
            id,
            kind: input.kind,
            name: input.name,
            contact_org,
            archived: false,
            row_rev: 1,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        })
    }

    /// Updates name/org of a non-archived `matter` or `contact` subject with optimistic locking.
    pub fn update_subject(
        &mut self,
        input: UpdateSubjectInput,
    ) -> MemoryResult<MemorySubject> {
        validate_id("subject_id", &input.subject_id)?;
        validate_expected_rev(input.expected_rev)?;
        if input.subject_id == SELF_SUBJECT_ID {
            return Err(MemoryError::Validation {
                reason: "built-in 'sub-self' subject cannot be modified"
                    .to_owned(),
            });
        }
        validate_subject_name(&input.name)?;

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(MemoryError::from_sqlite)?;
        let current = query::get_subject(&tx, &input.subject_id, true)?
            .ok_or(MemoryError::NotFound)?;
        if current.kind == SubjectKind::SelfSubject {
            return Err(MemoryError::Validation {
                reason: "built-in 'sub-self' subject cannot be modified"
                    .to_owned(),
            });
        }
        if current.archived {
            return Err(MemoryError::InvalidScope {
                reason: "archived subject must be restored before editing"
                    .to_owned(),
            });
        }
        let contact_org =
            validate_contact_org(current.kind, input.contact_org)?;
        if current.row_rev != input.expected_rev {
            return Err(MemoryError::Conflict {
                expected_rev: input.expected_rev,
                current_rev: current.row_rev,
            });
        }

        let now_ms = current_epoch_ms().max(current.updated_at_ms);
        let updated = tx
            .execute(
                "UPDATE memory_subject
                 SET name = ?1, contact_org = ?2, row_rev = row_rev + 1, updated_at_ms = ?3
                 WHERE id = ?4 AND row_rev = ?5",
                params![
                    input.name,
                    contact_org,
                    now_ms,
                    input.subject_id,
                    input.expected_rev
                ],
            )
            .map_err(MemoryError::from_sqlite)?;
        if updated != 1 {
            return Err(MemoryError::Conflict {
                expected_rev: input.expected_rev,
                current_rev: current.row_rev,
            });
        }
        tx.commit().map_err(MemoryError::from_sqlite)?;

        Ok(MemorySubject {
            name: input.name,
            contact_org,
            row_rev: current.row_rev + 1,
            updated_at_ms: now_ms,
            ..current
        })
    }

    /// Archives a `matter` or `contact` subject (`sub-self` cannot be archived).
    pub fn archive_subject(
        &mut self,
        subject_id: &str,
        expected_rev: i64,
    ) -> MemoryResult<MemorySubject> {
        self.set_subject_archived(subject_id, expected_rev, true)
    }

    /// Restores a previously archived `matter` or `contact` subject.
    pub fn restore_subject(
        &mut self,
        subject_id: &str,
        expected_rev: i64,
    ) -> MemoryResult<MemorySubject> {
        self.set_subject_archived(subject_id, expected_rev, false)
    }

    fn set_subject_archived(
        &mut self,
        subject_id: &str,
        expected_rev: i64,
        target_archived: bool,
    ) -> MemoryResult<MemorySubject> {
        validate_id("subject_id", subject_id)?;
        validate_expected_rev(expected_rev)?;
        if subject_id == SELF_SUBJECT_ID {
            return Err(MemoryError::Validation {
                reason: "built-in 'sub-self' subject cannot be archived"
                    .to_owned(),
            });
        }

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(MemoryError::from_sqlite)?;
        let current = query::get_subject(&tx, subject_id, true)?
            .ok_or(MemoryError::NotFound)?;
        if current.kind == SubjectKind::SelfSubject {
            return Err(MemoryError::Validation {
                reason: "built-in 'sub-self' subject cannot be archived"
                    .to_owned(),
            });
        }
        if current.row_rev != expected_rev {
            return Err(MemoryError::Conflict {
                expected_rev,
                current_rev: current.row_rev,
            });
        }
        if current.archived == target_archived {
            tx.commit().map_err(MemoryError::from_sqlite)?;
            return Ok(current);
        }

        let now_ms = current_epoch_ms().max(current.updated_at_ms);
        let updated = tx
            .execute(
                "UPDATE memory_subject
                 SET archived = ?1, row_rev = row_rev + 1, updated_at_ms = ?2
                 WHERE id = ?3 AND row_rev = ?4",
                params![
                    i64::from(target_archived),
                    now_ms,
                    subject_id,
                    expected_rev
                ],
            )
            .map_err(MemoryError::from_sqlite)?;
        if updated != 1 {
            return Err(MemoryError::Conflict {
                expected_rev,
                current_rev: current.row_rev,
            });
        }
        tx.commit().map_err(MemoryError::from_sqlite)?;

        Ok(MemorySubject {
            archived: target_archived,
            row_rev: current.row_rev + 1,
            updated_at_ms: now_ms,
            ..current
        })
    }

    /// Creates a new memory item after verifying subject, scope, archive status, and text limits.
    pub fn create_item(
        &mut self,
        input: CreateItemInput,
    ) -> MemoryResult<MemoryItem> {
        self.create_item_with_excerpt(input, None)
    }

    /// Creates a new memory item and optional read-only source excerpt in one atomic transaction.
    pub fn create_item_with_excerpt(
        &mut self,
        input: CreateItemInput,
        source_excerpt: Option<String>,
    ) -> MemoryResult<MemoryItem> {
        self.create_item_with_excerpt_inner(input, source_excerpt, None)
    }

    #[cfg(test)]
    pub fn create_item_with_excerpt_fault(
        &mut self,
        input: CreateItemInput,
        source_excerpt: Option<String>,
        fault_after_item_insert: fn(&Connection) -> MemoryResult<()>,
    ) -> MemoryResult<MemoryItem> {
        self.create_item_with_excerpt_inner(
            input,
            source_excerpt,
            Some(fault_after_item_insert),
        )
    }

    fn create_item_with_excerpt_inner(
        &mut self,
        input: CreateItemInput,
        source_excerpt: Option<String>,
        fault_after_item_insert: Option<fn(&Connection) -> MemoryResult<()>>,
    ) -> MemoryResult<MemoryItem> {
        validate_id("subject_id", &input.subject_id)?;
        if let Some(mid) = input.matter_id.as_deref() {
            validate_id("matter_id", mid)?;
        }
        validate_item_title(&input.title)?;
        validate_item_body(&input.body)?;
        if let Some(excerpt) = source_excerpt.as_deref() {
            validate_source_excerpt(excerpt)?;
        }

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(MemoryError::from_sqlite)?;

        let subject = query::get_subject(&tx, &input.subject_id, true)?
            .ok_or_else(|| MemoryError::InvalidScope {
                reason: "subject_id does not exist".to_owned(),
            })?;
        let matter = match input.matter_id.as_deref() {
            None => None,
            Some(mid) => {
                Some(query::get_subject(&tx, mid, true)?.ok_or_else(|| {
                    MemoryError::InvalidScope {
                        reason: "matter_id does not exist".to_owned(),
                    }
                })?)
            }
        };

        validate_item_binding(
            subject_as_ref(&subject),
            matter.as_ref().map(subject_as_ref),
            false,
        )
        .map_err(|reason| MemoryError::InvalidScope {
            reason: reason.to_owned(),
        })?;

        let id = format!("mem-{}", Uuid::now_v7());
        let now_ms = current_epoch_ms();
        tx.execute(
            "INSERT INTO memory_item(
                 id, subject_id, matter_id, category, title, body, status, row_rev, created_at_ms, updated_at_ms
             ) VALUES(?1, ?2, ?3, ?4, ?5, ?6, 'active', 1, ?7, ?7)",
            params![
                id,
                subject.id,
                input.matter_id,
                input.category.as_str(),
                input.title,
                input.body,
                now_ms
            ],
        )
        .map_err(MemoryError::from_sqlite)?;
        if let Some(fault) = fault_after_item_insert {
            fault(&tx)?;
        }
        if let Some(excerpt) = source_excerpt.as_deref() {
            tx.execute(
                "INSERT INTO memory_source_excerpt(item_id, excerpt) VALUES(?1, ?2)",
                params![id, excerpt],
            )
            .map_err(MemoryError::from_sqlite)?;
        }
        tx.commit().map_err(MemoryError::from_sqlite)?;

        Ok(MemoryItem {
            id,
            subject_id: subject.id,
            subject_kind: subject.kind,
            subject_name: subject.name,
            matter_id: input.matter_id,
            category: input.category,
            title: input.title,
            body: input.body,
            status: MemoryStatus::Active,
            row_rev: 1,
            created_at_ms: now_ms,
            updated_at_ms: now_ms,
        })
    }

    /// Edits an item's title/body/category inside its immutable scope, saving the prior content to `memory_history`.
    pub fn update_item(
        &mut self,
        input: UpdateItemInput,
    ) -> MemoryResult<MemoryItem> {
        validate_id("item_id", &input.item_id)?;
        validate_expected_rev(input.expected_rev)?;
        validate_item_title(&input.title)?;
        validate_item_body(&input.body)?;

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(MemoryError::from_sqlite)?;
        let current =
            query::get_item(&tx, &input.scope, &input.item_id, false)?
                .ok_or(MemoryError::NotFound)?;

        if current.row_rev != input.expected_rev {
            return Err(MemoryError::Conflict {
                expected_rev: input.expected_rev,
                current_rev: current.row_rev,
            });
        }

        let now_ms = current_epoch_ms().max(current.updated_at_ms);
        tx.execute(
            "INSERT INTO memory_history(item_id, row_rev, prev_title, prev_body, prev_category, changed_at_ms)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                current.id,
                current.row_rev,
                current.title,
                current.body,
                current.category.as_str(),
                now_ms
            ],
        )
        .map_err(MemoryError::from_sqlite)?;

        let updated = tx
            .execute(
                "UPDATE memory_item
                 SET category = ?1, title = ?2, body = ?3, row_rev = row_rev + 1, updated_at_ms = ?4
                 WHERE id = ?5 AND row_rev = ?6",
                params![
                    input.category.as_str(),
                    input.title,
                    input.body,
                    now_ms,
                    current.id,
                    input.expected_rev
                ],
            )
            .map_err(MemoryError::from_sqlite)?;
        if updated != 1 {
            return Err(MemoryError::Conflict {
                expected_rev: input.expected_rev,
                current_rev: current.row_rev,
            });
        }
        tx.commit().map_err(MemoryError::from_sqlite)?;

        Ok(MemoryItem {
            category: input.category,
            title: input.title,
            body: input.body,
            row_rev: current.row_rev + 1,
            updated_at_ms: now_ms,
            ..current
        })
    }

    /// Toggles an item between `active` and `muted`, bumping `row_rev` without duplicating body into `memory_history`.
    pub fn set_item_status(
        &mut self,
        input: SetItemStatusInput,
    ) -> MemoryResult<MemoryItem> {
        validate_id("item_id", &input.item_id)?;
        validate_expected_rev(input.expected_rev)?;

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(MemoryError::from_sqlite)?;
        let current =
            query::get_item(&tx, &input.scope, &input.item_id, false)?
                .ok_or(MemoryError::NotFound)?;

        if current.row_rev != input.expected_rev {
            return Err(MemoryError::Conflict {
                expected_rev: input.expected_rev,
                current_rev: current.row_rev,
            });
        }
        if current.status == input.status {
            tx.commit().map_err(MemoryError::from_sqlite)?;
            return Ok(current);
        }

        let now_ms = current_epoch_ms().max(current.updated_at_ms);
        let updated = tx
            .execute(
                "UPDATE memory_item
                 SET status = ?1, row_rev = row_rev + 1, updated_at_ms = ?2
                 WHERE id = ?3 AND row_rev = ?4",
                params![
                    input.status.as_str(),
                    now_ms,
                    current.id,
                    input.expected_rev
                ],
            )
            .map_err(MemoryError::from_sqlite)?;
        if updated != 1 {
            return Err(MemoryError::Conflict {
                expected_rev: input.expected_rev,
                current_rev: current.row_rev,
            });
        }
        tx.commit().map_err(MemoryError::from_sqlite)?;

        Ok(MemoryItem {
            status: input.status,
            row_rev: current.row_rev + 1,
            updated_at_ms: now_ms,
            ..current
        })
    }

    /// Deletes one item (and cascades its `memory_history`) after verifying scope and `expected_rev`,
    /// then runs `PRAGMA wal_checkpoint(TRUNCATE)` and honestly reports `Completed` or `Pending`.
    pub fn forget_item(
        &mut self,
        input: ForgetItemInput,
    ) -> MemoryResult<ForgetOutcome> {
        validate_id("item_id", &input.item_id)?;
        validate_expected_rev(input.expected_rev)?;

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(MemoryError::from_sqlite)?;
        let current = query::get_item(
            &tx,
            &input.scope,
            &input.item_id,
            input.include_archived,
        )?
        .ok_or(MemoryError::NotFound)?;

        if current.row_rev != input.expected_rev {
            return Err(MemoryError::Conflict {
                expected_rev: input.expected_rev,
                current_rev: current.row_rev,
            });
        }

        let deleted = tx
            .execute(
                "DELETE FROM memory_item WHERE id = ?1 AND row_rev = ?2",
                params![current.id, input.expected_rev],
            )
            .map_err(MemoryError::from_sqlite)?;
        if deleted != 1 {
            return Err(MemoryError::Conflict {
                expected_rev: input.expected_rev,
                current_rev: current.row_rev,
            });
        }
        tx.commit().map_err(MemoryError::from_sqlite)?;

        // Commit succeeded; never replay delete. Verify physical WAL truncation honestly.
        let cleanup = run_wal_truncate_cleanup(&self.conn, &self.db_path);
        self.last_cleanup = cleanup.clone();

        Ok(ForgetOutcome {
            item_id: current.id,
            cleanup,
        })
    }

    pub fn list_items(
        &self,
        query_req: &ManageItemQuery,
    ) -> MemoryResult<MemoryItemPage> {
        query::list_items(&self.conn, query_req)
    }

    pub fn get_item(
        &self,
        scope: &ManageScope,
        item_id: &str,
        include_archived: bool,
    ) -> MemoryResult<Option<MemoryItem>> {
        query::get_item(&self.conn, scope, item_id, include_archived)
    }

    pub fn get_item_detail(
        &self,
        scope: &ManageScope,
        item_id: &str,
        include_archived: bool,
    ) -> MemoryResult<Option<ManageItemDetail>> {
        query::get_item_detail(&self.conn, scope, item_id, include_archived)
    }

    pub fn list_item_history(
        &self,
        scope: &ManageScope,
        item_id: &str,
        include_archived: bool,
    ) -> MemoryResult<Vec<MemoryHistoryEntry>> {
        query::list_item_history(&self.conn, scope, item_id, include_archived)
    }

    pub fn list_dialogue_candidates(
        &self,
        query_req: &DialogueCandidateQuery,
    ) -> MemoryResult<MemoryItemPage> {
        query::list_dialogue_candidates(&self.conn, query_req)
    }

    #[cfg(test)]
    pub fn get_dialogue_item(
        &self,
        scope: &DialogueScope,
        item_id: &str,
    ) -> MemoryResult<Option<MemoryItem>> {
        query::get_dialogue_item(&self.conn, scope, item_id)
    }

    pub fn resolve_dialogue_preview(
        &self,
        scope: &DialogueScope,
        selections: &[PreviewSelectionRef],
    ) -> MemoryResult<DialoguePreviewResolution> {
        query::resolve_dialogue_preview(&self.conn, scope, selections)
    }

    pub fn list_item_usage(
        &self,
        scope: &ManageScope,
        item_id: &str,
        include_archived: bool,
    ) -> MemoryResult<Vec<MemoryUsageRecord>> {
        query::list_item_usage(&self.conn, scope, item_id, include_archived)
    }

    /// Atomically verifies every confirmed `(item_id, expected_rev, title, body)`
    /// inside `scope` and inserts `unknown` usage rows for a unique `turn_id`.
    /// Rejects empty, >5, duplicate, stale, muted, archived, cross-scope, or reused-turn batches.
    pub fn reserve_memory_usage(
        &mut self,
        input: ReserveUsageInput,
    ) -> MemoryResult<Vec<MemoryItem>> {
        validate_id("turn_id", &input.turn_id)?;
        validate_id("session_id", &input.session_id)?;
        if input.turn_id.trim() != input.turn_id
            || input.session_id.trim() != input.session_id
        {
            return Err(MemoryError::Validation {
                reason: "turn_id and session_id must not have surrounding whitespace"
                    .to_owned(),
            });
        }
        if input.items.is_empty()
            || input.items.len() > MAX_DIALOGUE_PREVIEW_ITEMS
        {
            return Err(MemoryError::Validation {
                reason: format!(
                    "isolated Q&A requires 1..={MAX_DIALOGUE_PREVIEW_ITEMS} items, got {}",
                    input.items.len()
                ),
            });
        }
        let mut seen = HashSet::with_capacity(input.items.len());
        for entry in &input.items {
            validate_id("item_id", &entry.item_id)?;
            validate_expected_rev(entry.expected_rev)?;
            if !seen.insert(entry.item_id.as_str()) {
                return Err(MemoryError::Validation {
                    reason: format!(
                        "duplicate item_id '{}' in confirmed batch",
                        entry.item_id
                    ),
                });
            }
        }

        let now_ms = current_epoch_ms();
        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(MemoryError::from_sqlite)?;
        let existing_turn: i64 = tx
            .query_row(
                "SELECT COUNT(*) FROM memory_usage WHERE turn_id = ?1",
                params![&input.turn_id],
                |row| row.get(0),
            )
            .map_err(MemoryError::from_sqlite)?;
        if existing_turn != 0 {
            return Err(MemoryError::Validation {
                reason: "turn_id has already been reserved".to_owned(),
            });
        }

        if let DialogueScope::MatterAndGlobal { ref matter_id } = input.scope {
            let matter =
                query::get_subject(&tx, matter_id, true)?.ok_or_else(|| {
                    MemoryError::InvalidScope {
                        reason: "matter_id does not exist".to_owned(),
                    }
                })?;
            if matter.kind != SubjectKind::Matter || matter.archived {
                return Err(MemoryError::InvalidScope {
                    reason: "matter_id is not an active matter".to_owned(),
                });
            }
        }

        let mut verified = Vec::with_capacity(input.items.len());
        for entry in &input.items {
            let item =
                query::get_dialogue_item(&tx, &input.scope, &entry.item_id)?
                    .ok_or(MemoryError::NotFound)?;
            if item.row_rev != entry.expected_rev
                || item.title != entry.expected_title
                || item.body != entry.expected_body
            {
                return Err(MemoryError::Conflict {
                    expected_rev: entry.expected_rev,
                    current_rev: item.row_rev,
                });
            }
            tx.execute(
                "INSERT INTO memory_usage(item_id, turn_id, session_id, created_at_ms, outcome)
                 VALUES(?1, ?2, ?3, ?4, 'unknown')",
                params![&item.id, &input.turn_id, &input.session_id, now_ms],
            )
            .map_err(MemoryError::from_sqlite)?;
            verified.push(item);
        }
        tx.commit().map_err(MemoryError::from_sqlite)?;
        Ok(verified)
    }

    /// Conditionally updates previously reserved `unknown` usage rows matching
    /// `(item_id, turn_id, session_id)`. Never inserts or UPSERTs (0 rows = forgotten/settled).
    pub fn settle_memory_usage(
        &mut self,
        input: SettleUsageInput,
    ) -> MemoryResult<usize> {
        if input.outcome == MemoryUsageOutcome::Unknown {
            return Err(MemoryError::Validation {
                reason: "cannot settle memory usage back to 'unknown'"
                    .to_owned(),
            });
        }
        validate_id("turn_id", &input.turn_id)?;
        validate_id("session_id", &input.session_id)?;

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(MemoryError::from_sqlite)?;
        let mut updated_total = 0_usize;
        for item_id in &input.item_ids {
            validate_id("item_id", item_id)?;
            let updated = tx
                .execute(
                    "UPDATE memory_usage
                     SET outcome = ?1
                     WHERE item_id = ?2 AND turn_id = ?3 AND session_id = ?4 AND outcome = 'unknown'",
                    params![
                        input.outcome.as_str(),
                        item_id,
                        &input.turn_id,
                        &input.session_id
                    ],
                )
                .map_err(MemoryError::from_sqlite)?;
            updated_total = updated_total.saturating_add(updated);
        }
        tx.commit().map_err(MemoryError::from_sqlite)?;
        Ok(updated_total)
    }
}

fn subject_as_ref(subject: &MemorySubject) -> SubjectRef<'_> {
    SubjectRef {
        id: &subject.id,
        kind: subject.kind,
        archived: subject.archived,
    }
}
