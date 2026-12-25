//! `SQLite` WAL runtime, synchronous short-write transactions, and passive checkpointing.

mod assignments;
pub use assignments::{
    AssignmentAttempt, AssignmentDraft, AssignmentOutcome, AssignmentPhase,
    AssignmentProgress, RouterAssignment,
};
mod host_execution_lock;
mod open_probe;
mod persistence_records;
mod read_queries;
mod router_tasks;
mod short_write_tx;
mod unified_intake;
mod wal_verify_tx;
mod writer_lock;

use std::fmt;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use flowy_core::fs;
use flowy_core::monotonic_clock::MonotonicClock;
use flowy_core::persistence::{
    ensure_no_symlink_components, windows_extended_path,
};
use rusqlite::{Connection, OpenFlags, TransactionBehavior};
use tracing::warn;

use crate::capability::HostImmutableConfig;
use crate::ids::{BootId, TicketId};
use crate::local_file_io::{
    create_private_tmp_file, ensure_no_reparse_ancestors, open_regular_reader,
};
use crate::schema::{SchemaMetadata, apply_migrations};
use crate::store_error::{StoreError, StoreResult};

pub use host_execution_lock::{
    HostExecutionLease, HostExecutionLeaseRow, HostExecutionState,
    HostLeaseBindReport,
};
pub use open_probe::{StoreOpenMode, StorePathProbe, probe_store_path};
pub use persistence_records::{
    ApprovalConsumeOutcome, ApprovalTicketRecord, ApprovalTicketStatus,
    MutationWalEntry, QuotaReservationKind, TaskResourceKind, TaskScopeRecord,
    WalIntentState, WorkQueueItem, WorkQueueStatus,
};
pub(crate) use read_queries::PreparedPinCandidate;
pub use router_tasks::{
    RouterTask, RouterTaskChange, RouterTaskCursor, RouterTaskDraft,
    RouterTaskPage, RouterTaskScope,
};
pub use short_write_tx::ShortWriteTx;
pub use unified_intake::{
    AcceptOutcome, ExternalOpIntentDraft, ExternalOpReconciliationProof,
    ExternalOpRecord, ExternalOpSettleRequest, ExternalOpState,
    IntakeClaimOutcome, IntakeClaimRequest, IntakeDraft, IntakeKind,
    IntakeLeaseRenewRequest, IntakeRecord, IntakeSettleRequest, IntakeStatus,
    ReceiptChange, ReceiptSnapshot, RestartIntakeSnapshot,
    SessionControlRecord, StopScopeReport,
};
use writer_lock::WriterLockGate;
pub use writer_lock::{WriterExclusiveGuard, WriterSharedGuard};

/// Hard `SQLite` busy timeout in milliseconds.
pub const SQLITE_BUSY_TIMEOUT_MS: u32 = 5_000;

/// Default WAL frame threshold for triggering a passive background checkpoint.
pub const DEFAULT_WAL_CHECKPOINT_THRESHOLD_FRAMES: u32 = 1_000;

/// Observed `SQLite` runtime PRAGMAs verified after opening [`RuntimeStore`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuntimePragmas {
    pub journal_mode: String,
    pub mmap_size: i64,
    pub busy_timeout_ms: i64,
    pub foreign_keys: bool,
    pub synchronous: i64,
}

/// Result returned by [`RuntimeStore::checkpoint_passive_if_needed`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CheckpointReport {
    pub executed: bool,
    pub busy: bool,
    pub log_frames: u32,
    pub checkpointed_frames: u32,
}

/// Keep the sidecar in place across unlocks so all waiters lock the same file.
/// Closing this independent file handle releases its OS lock, even on a crash.
pub(crate) struct CasIoGuard<'a> {
    _sidecar: Option<File>,
    _local: MutexGuard<'a, ()>,
}

fn open_and_lock_cas_sidecar(path: &Path) -> io::Result<File> {
    ensure_no_symlink_components(path)?;
    ensure_no_reparse_ancestors(path)?;
    let file = match open_regular_reader(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            match create_private_tmp_file(path) {
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    open_regular_reader(path)?
                }
                result => result?,
            }
        }
        result => result?,
    };
    file.lock()?;
    Ok(file)
}

fn lock_cas_sidecar(db_path: &Path) -> io::Result<File> {
    let mut name = db_path.as_os_str().to_owned();
    name.push("-cas.lock");
    let path = PathBuf::from(name);
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        for _ in 0..4 {
            let file = open_and_lock_cas_sidecar(&path)?;
            let Ok(cur_meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if cur_meta.file_type().is_symlink() || !cur_meta.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "CAS lock sidecar became symlink or non-regular file",
                ));
            }
            let locked_meta = file.metadata()?;
            if (cur_meta.dev(), cur_meta.ino())
                == (locked_meta.dev(), locked_meta.ino())
            {
                return Ok(file);
            }
        }
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "CAS lock sidecar replaced repeatedly during lock",
        ))
    }
    #[cfg(not(unix))]
    {
        open_and_lock_cas_sidecar(&path)
    }
}

/// Serializes `RuntimeStore::shared_receipt_store` opens against the last
/// `Arc<RuntimeStore>` drop (`sqlite3_close` WAL/SHM teardown) on the same path.
#[derive(Default)]
struct SharedCloseGate {
    busy: Mutex<bool>,
    cv: Condvar,
}

struct SharedCloseGuard {
    gate: Arc<SharedCloseGate>,
}

impl Drop for SharedCloseGuard {
    fn drop(&mut self) {
        let mut busy = self
            .gate
            .busy
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *busy = false;
        drop(busy);
        self.gate.cv.notify_all();
    }
}

impl SharedCloseGate {
    fn lock_owned(self: &Arc<Self>) -> SharedCloseGuard {
        let mut busy = self
            .busy
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while *busy {
            busy = self
                .cv
                .wait(busy)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        *busy = true;
        drop(busy);
        SharedCloseGuard {
            gate: Arc::clone(self),
        }
    }
}

/// Thread-safe handle to Flowy 1.8's `SQLite` WAL persistence runtime.
pub struct RuntimeStore {
    instance_id: u64,
    in_memory_id: Option<u64>,
    conn: Mutex<Connection>,
    cas_io_lock: Mutex<()>,
    writer_lock: Arc<WriterLockGate>,
    db_path: Option<PathBuf>,
    boot_id: BootId,
    config: HostImmutableConfig,
    schema: SchemaMetadata,
    intake_clock: Box<dyn Fn() -> i64 + Send + Sync>,
    tx_since_checkpoint: AtomicU32,
    last_checkpointed_wal_bytes: AtomicU64,
    checkpoint_in_flight: AtomicBool,
    // Declared after `conn` so `Drop::drop` acquires `shared_close_guard`
    // before `conn` (`sqlite3_close`) runs and releases it only afterward.
    shared_close_slot: Option<Arc<SharedCloseGate>>,
    shared_close_guard: Option<SharedCloseGuard>,
}

impl Drop for RuntimeStore {
    fn drop(&mut self) {
        if let Some(slot) = self.shared_close_slot.take() {
            self.shared_close_guard = Some(slot.lock_owned());
        }
    }
}

static NEXT_STORE_INSTANCE_ID: AtomicU64 = AtomicU64::new(1);

impl fmt::Debug for RuntimeStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RuntimeStore")
            .field("db_path", &self.db_path)
            .field("boot_id", &self.boot_id)
            .field("schema", &self.schema)
            .finish_non_exhaustive()
    }
}

impl RuntimeStore {
    /// Opens or creates a file-backed `SQLite` WAL store with locked `WAL + FULL` pragmas and schema v8.
    ///
    /// Probes the target path without side effects first so corrupt files,
    /// permission-denied paths, symlinks, and orphan sidecars fail closed
    /// without mutating or silently recreating the database.
    pub fn open(
        path: impl AsRef<Path>,
        boot_id: BootId,
        config: HostImmutableConfig,
    ) -> StoreResult<Self> {
        let path = path.as_ref().to_path_buf();
        let probe =
            open_probe::probe_store_path(&path, StoreOpenMode::OpenOrCreate)?;
        if probe == StorePathProbe::FirstInit
            && let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent)
                .map_err(|err| StoreError::from_io_for_path(parent, err))?;
        }

        let flags = if probe == StorePathProbe::FirstInit {
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX
        } else {
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX
        };
        let open_path = windows_extended_path(&path);
        #[expect(
            clippy::disallowed_methods,
            reason = "RuntimeStore::open normalizes path via flowy_core::persistence::windows_extended_path"
        )]
        let conn = Connection::open_with_flags(open_path, flags)
            .map_err(|err| map_sqlite_open_error(&path, err, true))?;
        let canonical = fs::canonicalize(&path)
            .map_err(|err| StoreError::from_io_for_path(&path, err))?;
        Self::finish_init(
            conn,
            Some(canonical),
            probe == StorePathProbe::ExistingHealthy,
            boot_id,
            config,
        )
    }

    /// Opens an existing healthy file-backed `SQLite` WAL store without creating
    /// any files or directories when absent (`Ok(None)` strictly on clean first-init).
    ///
    /// Surfaces corrupt files, orphan sidecars, permission denial, schema mismatch,
    /// and indeterminate existence as `Err(...)` instead of returning `None`.
    pub fn open_existing(
        path: impl AsRef<Path>,
        boot_id: BootId,
        config: HostImmutableConfig,
    ) -> StoreResult<Option<Self>> {
        let path = path.as_ref();
        let probe = open_probe::probe_store_path(
            path,
            StoreOpenMode::OpenExistingOnly,
        )?;
        if probe == StorePathProbe::FirstInit {
            return Ok(None);
        }
        Self::open_verified_existing_file(path, boot_id, config).map(Some)
    }

    /// Opens a database that was already initialized earlier, failing closed with
    /// [`StoreError::UnexpectedMissingDatabase`] if the file vanished.
    pub fn open_existing_after_init(
        path: impl AsRef<Path>,
        boot_id: BootId,
        config: HostImmutableConfig,
    ) -> StoreResult<Self> {
        let path = path.as_ref();
        let _ = open_probe::probe_store_path(
            path,
            StoreOpenMode::OpenExistingAfterInit,
        )?;
        Self::open_verified_existing_file(path, boot_id, config)
    }

    fn open_verified_existing_file(
        path: &Path,
        boot_id: BootId,
        config: HostImmutableConfig,
    ) -> StoreResult<Self> {
        let flags =
            OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
        let open_path = windows_extended_path(path);
        #[expect(
            clippy::disallowed_methods,
            reason = "RuntimeStore::open_existing normalizes path via flowy_core::persistence::windows_extended_path"
        )]
        let conn = Connection::open_with_flags(open_path, flags)
            .map_err(|err| map_sqlite_open_error(path, err, false))?;
        let canonical = fs::canonicalize(path)
            .map_err(|err| StoreError::from_io_for_path(path, err))?;
        Self::finish_init(conn, Some(canonical), true, boot_id, config)
    }

    /// Opens an in-memory `SQLite` store for deterministic unit tests.
    pub fn open_in_memory(
        boot_id: BootId,
        config: HostImmutableConfig,
    ) -> StoreResult<Self> {
        let conn =
            Connection::open_in_memory().map_err(StoreError::from_sqlite)?;
        Self::finish_init(conn, None, false, boot_id, config)
    }

    fn finish_init(
        mut conn: Connection,
        db_path: Option<PathBuf>,
        verify_integrity: bool,
        boot_id: BootId,
        config: HostImmutableConfig,
    ) -> StoreResult<Self> {
        configure_and_verify_pragmas(&conn, db_path.as_deref())?;
        if verify_integrity && let Some(path) = db_path.as_deref() {
            open_probe::verify_existing_database_integrity(&conn, path)?;
        }
        let now_ms = current_epoch_ms();
        let schema = apply_migrations(
            &mut conn,
            config.security().rollback_reserve_bytes(),
            now_ms,
        )?;

        let instance_id =
            NEXT_STORE_INSTANCE_ID.fetch_add(1, Ordering::Relaxed);
        let in_memory_id = db_path.is_none().then_some(instance_id);
        let store = Self {
            instance_id,
            in_memory_id,
            conn: Mutex::new(conn),
            cas_io_lock: Mutex::new(()),
            writer_lock: Arc::new(WriterLockGate::default()),
            db_path,
            boot_id,
            config,
            schema,
            intake_clock: Box::new(current_epoch_ms),
            tx_since_checkpoint: AtomicU32::new(0),
            last_checkpointed_wal_bytes: AtomicU64::new(0),
            checkpoint_in_flight: AtomicBool::new(false),
            shared_close_slot: None,
            shared_close_guard: None,
        };

        #[expect(
            clippy::redundant_closure_for_method_calls,
            reason = "closure required for HRTB lifetime generalization over ShortWriteTx<'_>"
        )]
        let invalidated = store
            .with_short_write_tx(|tx| tx.invalidate_pre_restart_tickets())?;
        if invalidated > 0 {
            warn!(
                invalidated,
                boot_id = %store.boot_id,
                "invalidated pending approval tickets from previous boot epoch"
            );
        }
        Ok(store)
    }

    /// Returns the host boot identifier attached to this runtime instance.
    pub const fn boot_id(&self) -> &BootId {
        &self.boot_id
    }

    /// Returns the immutable host policy configuration attached to this store.
    pub const fn config(&self) -> &HostImmutableConfig {
        &self.config
    }

    /// Returns the schema version metadata verified during open.
    pub const fn schema_metadata(&self) -> SchemaMetadata {
        self.schema
    }

    pub(crate) const fn instance_id(&self) -> u64 {
        self.instance_id
    }

    pub(crate) const fn in_memory_id(&self) -> Option<u64> {
        self.in_memory_id
    }

    pub(crate) fn db_path(&self) -> Option<&Path> {
        self.db_path.as_deref()
    }

    /// Acquires exclusive execution host authority for this store's data root
    /// and binds the lease row in `host_execution_leases`.
    pub fn acquire_execution_authority(
        &self,
    ) -> StoreResult<(HostExecutionLease, HostLeaseBindReport)> {
        let mut lease = match (&self.db_path, self.in_memory_id) {
            (Some(db_path), None) => HostExecutionLease::acquire_for_db(
                db_path,
                self.boot_id.clone(),
            )?,
            (None, Some(mem_id)) => HostExecutionLease::acquire_in_memory(
                mem_id,
                self.boot_id.clone(),
            )?,
            _ => {
                return Err(StoreError::ExecutionAuthorityRequired {
                    reason: "invalid store identity".to_owned(),
                });
            }
        };
        if self.lock_conn()?.query_row(
            "SELECT EXISTS(SELECT 1 FROM work_queue WHERE status IN ('queued','running'))",[],|r|r.get::<_,bool>(0))? {
            return Err(StoreError::ExecutionAuthorityRequired{reason:"legacy work_queue contains active work; reconcile before execution".to_owned()});
        }
        let report = lease.bind_store(self)?;
        Ok((lease, report))
    }

    /// Reads the persisted `host_execution_leases` row if present.
    pub fn host_execution_lease(
        &self,
    ) -> StoreResult<Option<HostExecutionLeaseRow>> {
        let conn = self.lock_conn()?;
        host_execution_lock::query_host_execution_lease_tx(&conn)
    }

    /// Acquires the Level-1 per-database shared writer lock (`<db>-writer.lock`).
    ///
    /// Compliant v5 writers and explicit user rollbacks hold this guard across
    /// `Prepared -> disk write -> commit/abort` (or rollback execution) so
    /// boot-time auto-recovery can never mistake a live writer for a crash.
    pub fn lock_writer_shared(&self) -> StoreResult<WriterSharedGuard> {
        self.writer_lock.acquire_shared(self.db_path.as_deref())
    }

    /// Attempts a strictly non-blocking Level-1 exclusive lock on
    /// `<db>-writer.lock` for boot-time crash recovery. Returns `Ok(None)`
    /// immediately if any live writer, explicit undo, or peer recoverer holds
    /// the lock (in-process or in another OS process).
    pub fn try_lock_writer_exclusive(
        &self,
    ) -> StoreResult<Option<WriterExclusiveGuard>> {
        self.writer_lock
            .try_acquire_exclusive(self.db_path.as_deref())
    }

    pub(crate) fn writer_exclusive_belongs(
        &self,
        guard: &WriterExclusiveGuard,
    ) -> bool {
        guard.belongs_to(&self.writer_lock)
    }

    /// Acquire before any CAS write transaction and hold through disk cleanup.
    /// Independent connections share the database sidecar, never a lock on the
    /// `SQLite` file itself. In-memory stores only need the local mutex.
    pub(crate) fn lock_cas_io(&self) -> StoreResult<CasIoGuard<'_>> {
        let local = self
            .cas_io_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let sidecar =
            self.db_path.as_deref().map(lock_cas_sidecar).transpose()?;
        Ok(CasIoGuard {
            _sidecar: sidecar,
            _local: local,
        })
    }

    /// Queries and returns the live `SQLite` PRAGMA settings on this connection.
    pub fn verify_runtime_pragmas(&self) -> StoreResult<RuntimePragmas> {
        let conn = self.lock_conn()?;
        let pragmas = query_connection_pragmas(&conn, self.db_path.as_deref())?;
        drop(conn);
        Ok(pragmas)
    }

    /// Runs a pure synchronous short write transaction (`BEGIN IMMEDIATE`).
    ///
    /// Accepting a synchronous closure (`FnOnce`) inside a crate that forbids `tokio`
    /// prevents holding `SQLite` write locks across `.await` network or tool calls.
    pub fn with_short_write_tx<F, T>(&self, f: F) -> StoreResult<T>
    where
        F: FnOnce(&mut ShortWriteTx<'_>) -> StoreResult<T>,
    {
        let mut conn = self.lock_conn()?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(StoreError::from_sqlite)?;
        let mut short_tx = ShortWriteTx::new(tx, &self.boot_id, &self.config);
        let value = f(&mut short_tx)?;
        short_tx.commit()?;
        drop(conn);
        let prev = self.tx_since_checkpoint.try_update(
            Ordering::Relaxed,
            Ordering::Relaxed,
            |count| Some(count.saturating_add(1)),
        );
        let next_count = prev.map_or(0, |count| count.saturating_add(1));
        if self.db_path.is_some()
            && next_count > 0
            && next_count % DEFAULT_WAL_CHECKPOINT_THRESHOLD_FRAMES == 0
        {
            self.try_auto_checkpoint_passive();
        }
        Ok(value)
    }

    fn try_auto_checkpoint_passive(&self) {
        if self
            .checkpoint_in_flight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }
        struct ResetFlag<'a>(&'a AtomicBool);
        impl Drop for ResetFlag<'_> {
            fn drop(&mut self) {
                self.0.store(false, Ordering::Release);
            }
        }
        let _guard = ResetFlag(&self.checkpoint_in_flight);
        if let Err(err) = self.checkpoint_passive_if_needed(
            DEFAULT_WAL_CHECKPOINT_THRESHOLD_FRAMES,
        ) {
            warn!(
                error = %err,
                "post-commit passive SQLite WAL checkpoint skipped"
            );
        }
    }

    /// Atomically consumes a pending approval ticket and commits terminal states
    /// (`expired` / `invalidated_restart`) even when returning a denial error.
    pub fn consume_approval_ticket(
        &self,
        ticket_id: &TicketId,
        clock: &dyn MonotonicClock,
    ) -> StoreResult<ApprovalTicketRecord> {
        let outcome = self.with_short_write_tx(|tx| {
            tx.try_consume_approval_ticket(ticket_id, clock)
        })?;
        match outcome {
            ApprovalConsumeOutcome::Consumed(record) => Ok(record),
            ApprovalConsumeOutcome::Expired => Err(StoreError::TicketExpired {
                ticket_id: ticket_id.as_str().to_owned(),
            }),
            ApprovalConsumeOutcome::InvalidatedByRestart => {
                Err(StoreError::TicketInvalidatedByRestart {
                    ticket_id: ticket_id.as_str().to_owned(),
                })
            }
            ApprovalConsumeOutcome::AlreadyConsumed => {
                Err(StoreError::TicketConsumed {
                    ticket_id: ticket_id.as_str().to_owned(),
                })
            }
            ApprovalConsumeOutcome::NotFound => {
                Err(StoreError::TicketNotFound {
                    ticket_id: ticket_id.as_str().to_owned(),
                })
            }
        }
    }

    /// Runs `PRAGMA wal_checkpoint(PASSIVE)` when a file-backed WAL has reached `threshold_frames`.
    pub fn checkpoint_passive_if_needed(
        &self,
        threshold_frames: u32,
    ) -> StoreResult<CheckpointReport> {
        let Some(db_path) = &self.db_path else {
            return Ok(CheckpointReport {
                executed: false,
                busy: false,
                log_frames: 0,
                checkpointed_frames: 0,
            });
        };

        let wal_path = wal_sidecar_path(db_path);
        let wal_bytes = match fs::symlink_metadata(&wal_path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(StoreError::Io(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "refusing to checkpoint symlink WAL '{}'",
                        wal_path.display()
                    ),
                )));
            }
            Ok(meta) => meta.len(),
            Err(err) if err.kind() == io::ErrorKind::NotFound => 0,
            Err(err) => return Err(StoreError::Io(err)),
        };

        let conn = self.lock_conn()?;
        if threshold_frames > 0 {
            let page_size: i64 = conn
                .query_row("PRAGMA page_size;", [], |row| row.get(0))
                .map_err(StoreError::from_sqlite)?;
            let frame_bytes = (page_size.max(512) as u64).saturating_add(24);
            let estimated_frames = wal_bytes.saturating_sub(32) / frame_bytes;
            let pending_tx = self.tx_since_checkpoint.load(Ordering::Relaxed);
            let prev_wal_bytes =
                self.last_checkpointed_wal_bytes.load(Ordering::Relaxed);
            let wal_grew = wal_bytes > prev_wal_bytes;
            let below_threshold = pending_tx < threshold_frames
                && (estimated_frames < u64::from(threshold_frames)
                    || (pending_tx == 0 && !wal_grew));
            if below_threshold {
                return Ok(CheckpointReport {
                    executed: false,
                    busy: false,
                    log_frames: u32::try_from(estimated_frames)
                        .unwrap_or(u32::MAX),
                    checkpointed_frames: 0,
                });
            }
        }

        let (busy, log_frames, checkpointed_frames): (i64, i64, i64) = conn
            .query_row("PRAGMA wal_checkpoint(PASSIVE);", [], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .map_err(StoreError::from_sqlite)?;
        drop(conn);

        if busy == 0 {
            self.tx_since_checkpoint.store(0, Ordering::Relaxed);
            self.last_checkpointed_wal_bytes
                .store(wal_bytes, Ordering::Relaxed);
        }

        Ok(CheckpointReport {
            executed: true,
            busy: busy != 0,
            log_frames: log_frames.max(0) as u32,
            checkpointed_frames: checkpointed_frames.max(0) as u32,
        })
    }

    pub(crate) fn lock_conn(&self) -> StoreResult<MutexGuard<'_, Connection>> {
        self.conn.lock().map_err(|_| {
            StoreError::Io(io::Error::other(
                "sqlite connection mutex poisoned by earlier panic",
            ))
        })
    }
}

fn query_connection_pragmas(
    conn: &Connection,
    db_path: Option<&Path>,
) -> StoreResult<RuntimePragmas> {
    use rusqlite::OptionalExtension;

    let journal_mode: String = conn
        .query_row("PRAGMA journal_mode;", [], |row| row.get(0))
        .map_err(|err| map_conn_sqlite_error(db_path, err))?;
    // SQLite returns 0 rows for `PRAGMA mmap_size;` on `:memory:` connections.
    let mmap_size: i64 = match conn
        .query_row("PRAGMA mmap_size;", [], |row| row.get(0))
        .optional()
        .map_err(|err| map_conn_sqlite_error(db_path, err))?
    {
        Some(value) => value,
        None if db_path.is_none() => 0,
        None => {
            return Err(StoreError::CorruptDatabase {
                path: db_path.map_or_else(
                    || ":memory:".to_owned(),
                    |p| p.display().to_string(),
                ),
                reason:
                    "PRAGMA mmap_size returned no rows on file-backed database"
                        .to_owned(),
            });
        }
    };
    let busy_timeout_ms: i64 = conn
        .query_row("PRAGMA busy_timeout;", [], |row| row.get(0))
        .map_err(|err| map_conn_sqlite_error(db_path, err))?;
    let foreign_keys_raw: i64 = conn
        .query_row("PRAGMA foreign_keys;", [], |row| row.get(0))
        .map_err(|err| map_conn_sqlite_error(db_path, err))?;
    let synchronous: i64 = conn
        .query_row("PRAGMA synchronous;", [], |row| row.get(0))
        .map_err(|err| map_conn_sqlite_error(db_path, err))?;

    Ok(RuntimePragmas {
        journal_mode: journal_mode.to_ascii_lowercase(),
        mmap_size,
        busy_timeout_ms,
        foreign_keys: foreign_keys_raw != 0,
        synchronous,
    })
}

fn configure_and_verify_pragmas(
    conn: &Connection,
    db_path: Option<&Path>,
) -> StoreResult<RuntimePragmas> {
    conn.busy_timeout(Duration::from_millis(u64::from(SQLITE_BUSY_TIMEOUT_MS)))
        .map_err(|err| map_conn_sqlite_error(db_path, err))?;
    conn.execute_batch(
        "PRAGMA journal_mode = WAL;
         PRAGMA mmap_size = 0;
         PRAGMA busy_timeout = 5000;
         PRAGMA foreign_keys = ON;
         PRAGMA synchronous = FULL;",
    )
    .map_err(|err| map_conn_sqlite_error(db_path, err))?;

    let pragmas = query_connection_pragmas(conn, db_path)?;

    let expected_journal = if db_path.is_some() { "wal" } else { "memory" };
    if pragmas.journal_mode != expected_journal
        || pragmas.mmap_size != 0
        || pragmas.busy_timeout_ms != i64::from(SQLITE_BUSY_TIMEOUT_MS)
        || !pragmas.foreign_keys
        || pragmas.synchronous != 2
    {
        return Err(StoreError::CorruptDatabase {
            path: db_path.map_or_else(
                || ":memory:".to_owned(),
                |p| p.display().to_string(),
            ),
            reason: format!(
                "required SQLite PRAGMAs failed verification: {pragmas:?}"
            ),
        });
    }
    Ok(pragmas)
}

fn map_conn_sqlite_error(
    db_path: Option<&Path>,
    err: rusqlite::Error,
) -> StoreError {
    match db_path {
        Some(path) => StoreError::from_sqlite_for_path(path, err),
        None => StoreError::from_sqlite(err),
    }
}

fn map_sqlite_open_error(
    path: &Path,
    err: rusqlite::Error,
    allow_write_probe: bool,
) -> StoreError {
    if matches!(
        err,
        rusqlite::Error::SqliteFailure(ffi, _)
            if ffi.code == rusqlite::ErrorCode::CannotOpen
    ) {
        // Distinguish permission-denied parent directory or file from generic open error.
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
            && let Err(io_err) = fs::read_dir(parent)
            && io_err.kind() == io::ErrorKind::PermissionDenied
        {
            return StoreError::from_io_for_path(parent, io_err);
        }
        if let Err(io_err) = open_regular_reader(path)
            && io_err.kind() == io::ErrorKind::PermissionDenied
        {
            return StoreError::from_io_for_path(path, io_err);
        }
        // Only probe parent writeability on OpenOrCreate paths; read/open_existing paths stay strictly zero-side-effect.
        if allow_write_probe
            && let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
            && fs::symlink_metadata(parent).is_ok_and(|m| m.is_dir())
        {
            let probe = parent.join(format!(
                ".flowy-perm-probe-{}",
                uuid::Uuid::now_v7().simple()
            ));
            match create_private_tmp_file(&probe) {
                Ok(f) => {
                    drop(f);
                    let _ = fs::remove_file(&probe);
                }
                Err(io_err)
                    if io_err.kind() == io::ErrorKind::PermissionDenied =>
                {
                    return StoreError::from_io_for_path(parent, io_err);
                }
                Err(_) => {}
            }
        }
    }
    StoreError::from_sqlite_for_path(path, err)
}

fn wal_sidecar_path(db_path: &Path) -> PathBuf {
    open_probe::wal_sidecar_path(db_path)
}

fn current_epoch_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_millis() as i64)
}
