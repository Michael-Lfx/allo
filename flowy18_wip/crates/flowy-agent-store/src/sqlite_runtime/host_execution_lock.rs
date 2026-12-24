//! Single execution-host authority lock (`<db>-exec.lock` + `host_execution_leases`).
//!
//! Strictly decoupled from `<db>-writer.lock` (which guards short `Prepared` CAS
//! writes and boot-time recovery only). Ensures that for any physical data root,
//! at most one execution host across threads, handles, path aliases, or OS
//! processes may admit side effects at a time.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs::{File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use flowy_core::fs;
use flowy_core::persistence::ensure_no_symlink_components;
use rusqlite::{OptionalExtension, Transaction, params};
use serde::{Deserialize, Serialize};

use super::{RuntimeStore, current_epoch_ms};
use crate::ids::{BootId, VolumeFileId};
use crate::local_file_io::{
    create_private_tmp_file, ensure_no_reparse_ancestors, open_regular_reader,
    probe_handle_volume_file_id,
};
use crate::store_error::{StoreError, StoreResult};

/// Lifecycle state persisted in `host_execution_leases`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum HostExecutionState {
    Active,
    CleanExit,
}

impl HostExecutionState {
    pub(super) fn from_db_str(raw: &str) -> StoreResult<Self> {
        match raw {
            "active" => Ok(Self::Active),
            "clean_exit" => Ok(Self::CleanExit),
            other => Err(StoreError::InvalidIdentifier {
                kind: "HostExecutionState",
                reason: format!("unknown host execution state '{other}'"),
            }),
        }
    }
}

/// Persisted singleton row in `host_execution_leases`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostExecutionLeaseRow {
    pub boot_id: BootId,
    pub pid: u32,
    pub state: HostExecutionState,
    pub host_epoch: u64,
    pub started_at_ms: i64,
    pub updated_at_ms: i64,
}

/// Result of binding an acquired [`HostExecutionLease`] into a [`RuntimeStore`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostLeaseBindReport {
    pub boot_id: BootId,
    pub host_epoch: u64,
    pub unclean_prev_host: bool,
    pub previous_holder: Option<HostExecutionLeaseRow>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum ExecutionLockKey {
    File(VolumeFileId),
    InMemory(u64),
}

static ACTIVE_EXECUTION_LEASES: OnceLock<
    Mutex<HashMap<ExecutionLockKey, String>>,
> = OnceLock::new();

fn active_leases() -> &'static Mutex<HashMap<ExecutionLockKey, String>> {
    ACTIVE_EXECUTION_LEASES.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Exclusive execution-host authority lease for one data root / database.
///
/// Releasing the lease via [`Self::mark_clean_exit`] records `clean_exit` in
/// SQLite before unlocking; abrupt drop or OS process kill leaves `active` in
/// SQLite while the OS automatically frees `<db>-exec.lock` so the next host
/// takes over and observes `unclean_prev_host == true`.
pub struct HostExecutionLease {
    key: ExecutionLockKey,
    lock_path: Option<PathBuf>,
    sidecar: Option<File>,
    boot_id: BootId,
    bound_store_instance_id: Option<u64>,
    bound_host_epoch: Option<u64>,
    released: bool,
}

impl std::fmt::Debug for HostExecutionLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HostExecutionLease")
            .field("key", &self.key)
            .field("lock_path", &self.lock_path)
            .field("boot_id", &self.boot_id)
            .field("bound_host_epoch", &self.bound_host_epoch)
            .field("released", &self.released)
            .finish_non_exhaustive()
    }
}

impl Drop for HostExecutionLease {
    fn drop(&mut self) {
        self.release_locks_inner();
    }
}

impl HostExecutionLease {
    /// Acquires exclusive execution authority for `db_path` without eagerly
    /// creating the SQLite database file itself.
    pub fn acquire_for_db(
        db_path: impl AsRef<Path>,
        boot_id: BootId,
    ) -> StoreResult<Self> {
        let lock_path = resolve_exec_lock_path(db_path.as_ref())?;
        let (file, file_id) = open_and_lock_exec_sidecar(&lock_path, &boot_id)?;
        Ok(Self {
            key: ExecutionLockKey::File(file_id),
            lock_path: Some(lock_path),
            sidecar: Some(file),
            boot_id,
            bound_store_instance_id: None,
            bound_host_epoch: None,
            released: false,
        })
    }

    pub(super) fn acquire_in_memory(
        memory_id: u64,
        boot_id: BootId,
    ) -> StoreResult<Self> {
        let key = ExecutionLockKey::InMemory(memory_id);
        let mut table = active_leases()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(holder) = table.get(&key) {
            return Err(StoreError::HostExecutionLockHeld {
                path: format!(":memory:{memory_id}"),
                holder: Some(holder.clone()),
            });
        }
        table.insert(key, boot_id.as_str().to_owned());
        drop(table);
        Ok(Self {
            key,
            lock_path: None,
            sidecar: None,
            boot_id,
            bound_store_instance_id: None,
            bound_host_epoch: None,
            released: false,
        })
    }

    /// Returns the host boot identifier that owns this lease.
    pub const fn boot_id(&self) -> &BootId {
        &self.boot_id
    }

    /// Returns the persisted `host_epoch` once bound to a [`RuntimeStore`].
    pub const fn bound_host_epoch(&self) -> Option<u64> {
        self.bound_host_epoch
    }

    /// Returns `true` while this lease has not been explicitly released.
    pub const fn is_active(&self) -> bool {
        !self.released
    }

    /// Returns the canonical `<db>-exec.lock` path for file-backed leases.
    pub fn lock_path(&self) -> Option<&Path> {
        self.lock_path.as_deref()
    }

    /// Binds this acquired lease into `store`'s `host_execution_leases` table
    /// inside a short `WAL + FULL` transaction, detecting unclean predecessor exit.
    pub fn bind_store(
        &mut self,
        store: &RuntimeStore,
    ) -> StoreResult<HostLeaseBindReport> {
        if self.released {
            return Err(StoreError::ExecutionAuthorityRequired {
                reason: "execution lease has already been released".to_owned(),
            });
        }
        self.verify_matches_store_target(store)?;
        let pid = i64::from(std::process::id());
        let boot_id = self.boot_id.clone();

        let report = store.with_short_write_tx(|tx| {
            let now_ms = current_epoch_ms();
            let previous = query_host_execution_lease_tx(&tx.tx)?;
            let unclean_prev_host = previous.as_ref().is_some_and(|prev| {
                prev.state == HostExecutionState::Active
                    && prev.boot_id != boot_id
            });
            let next_epoch = if let Some(prev) = &previous
                && prev.boot_id == boot_id
                && prev.state == HostExecutionState::Active
                && self.bound_host_epoch == Some(prev.host_epoch)
            {
                prev.host_epoch
            } else {
                previous
                    .as_ref()
                    .map_or(1_u64, |prev| prev.host_epoch.saturating_add(1))
            };
            let epoch_db = i64::try_from(next_epoch).unwrap_or(i64::MAX);
            tx.tx
                .execute(
                    "INSERT INTO host_execution_leases (
                        lease_slot, boot_id, pid, state, host_epoch, started_at_ms, updated_at_ms
                     ) VALUES (1, ?1, ?2, 'active', ?3, ?4, ?4)
                     ON CONFLICT(lease_slot) DO UPDATE SET
                        boot_id = excluded.boot_id,
                        pid = excluded.pid,
                        state = 'active',
                        host_epoch = excluded.host_epoch,
                        started_at_ms = excluded.started_at_ms,
                        updated_at_ms = excluded.updated_at_ms",
                    params![boot_id.as_str(), pid, epoch_db, now_ms],
                )
                .map_err(StoreError::from_sqlite)?;
            Ok(HostLeaseBindReport {
                boot_id: boot_id.clone(),
                host_epoch: next_epoch,
                unclean_prev_host,
                previous_holder: previous,
            })
        })?;

        self.bound_store_instance_id = Some(store.instance_id());
        self.bound_host_epoch = Some(report.host_epoch);
        Ok(report)
    }

    /// Marks the current host lease as `clean_exit` in SQLite and immediately
    /// releases both OS and in-process exclusive locks.
    pub fn mark_clean_exit(mut self, store: &RuntimeStore) -> StoreResult<()> {
        if self.released {
            return Ok(());
        }
        self.verify_matches_store_target(store)?;
        if let Some(host_epoch) = self.bound_host_epoch {
            let boot_id = self.boot_id.as_str().to_owned();
            let epoch_db = i64::try_from(host_epoch).unwrap_or(i64::MAX);
            store.with_short_write_tx(|tx| {
                let now_ms = current_epoch_ms();
                tx.tx
                    .execute(
                        "UPDATE host_execution_leases
                         SET state = 'clean_exit', updated_at_ms = ?1
                         WHERE lease_slot = 1 AND boot_id = ?2 AND host_epoch = ?3",
                        params![now_ms, boot_id, epoch_db],
                    )
                    .map_err(StoreError::from_sqlite)?;
                Ok(())
            })?;
        }
        self.release_locks_inner();
        Ok(())
    }

    pub(super) fn verify_in_tx(
        &self,
        tx: &Transaction<'_>,
        store: &RuntimeStore,
    ) -> StoreResult<()> {
        if self.released {
            return Err(StoreError::ExecutionAuthorityRequired {
                reason: "execution lease has been released".to_owned(),
            });
        }
        if self.bound_store_instance_id != Some(store.instance_id()) {
            return Err(StoreError::ExecutionAuthorityRequired {
                reason: "execution lease is not bound to this runtime store"
                    .to_owned(),
            });
        }
        let expected_epoch = self.bound_host_epoch.ok_or_else(|| {
            StoreError::ExecutionAuthorityRequired {
                reason: "execution lease is not bound to this runtime store"
                    .to_owned(),
            }
        })?;
        let current = query_host_execution_lease_tx(tx)?.ok_or_else(|| {
            StoreError::ExecutionAuthorityRequired {
                reason: "host_execution_leases row missing".to_owned(),
            }
        })?;
        if current.state != HostExecutionState::Active
            || current.boot_id != self.boot_id
            || current.host_epoch != expected_epoch
        {
            return Err(StoreError::ExecutionAuthorityRequired {
                reason: format!(
                    "execution lease superseded (expected {}#{expected_epoch}, active {}#{})",
                    self.boot_id, current.boot_id, current.host_epoch
                ),
            });
        }
        Ok(())
    }

    fn verify_matches_store_target(
        &self,
        store: &RuntimeStore,
    ) -> StoreResult<()> {
        match (self.key, store.db_path(), store.in_memory_id()) {
            (ExecutionLockKey::InMemory(lease_id), None, Some(store_id))
                if lease_id == store_id =>
            {
                Ok(())
            }
            (ExecutionLockKey::File(lease_fid), Some(store_db), None) => {
                let expected_lock = resolve_exec_lock_path(store_db)?;
                let store_fid =
                    crate::local_file_io::probe_regular_file_identity(
                        &expected_lock,
                    )
                    .map_err(|err| {
                        StoreError::from_io_for_path(&expected_lock, err)
                    })?;
                if store_fid == Some(lease_fid) {
                    Ok(())
                } else {
                    Err(StoreError::ExecutionAuthorityRequired {
                        reason: "execution lease belongs to a different database root"
                            .to_owned(),
                    })
                }
            }
            _ => Err(StoreError::ExecutionAuthorityRequired {
                reason: "execution lease does not match target store kind"
                    .to_owned(),
            }),
        }
    }

    fn release_locks_inner(&mut self) {
        if self.released {
            return;
        }
        self.released = true;
        // Release OS lock before removing the in-process entry so no local
        // waiter races ahead of the kernel unlock.
        drop(self.sidecar.take());
        let mut table = active_leases()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if table.get(&self.key).map(String::as_str)
            == Some(self.boot_id.as_str())
        {
            table.remove(&self.key);
        }
    }
}

pub(super) fn query_host_execution_lease_tx(
    conn: &rusqlite::Connection,
) -> StoreResult<Option<HostExecutionLeaseRow>> {
    let raw: Option<(String, i64, String, i64, i64, i64)> = conn
        .query_row(
            "SELECT boot_id, pid, state, host_epoch, started_at_ms, updated_at_ms
             FROM host_execution_leases
             WHERE lease_slot = 1",
            [],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .optional()
        .map_err(StoreError::from_sqlite)?;
    let Some((boot_raw, pid_raw, state_raw, epoch_raw, started, updated)) = raw
    else {
        return Ok(None);
    };
    Ok(Some(HostExecutionLeaseRow {
        boot_id: BootId::new(boot_raw)?,
        pid: u32::try_from(pid_raw).unwrap_or(0),
        state: HostExecutionState::from_db_str(&state_raw)?,
        host_epoch: u64::try_from(epoch_raw).unwrap_or(0),
        started_at_ms: started,
        updated_at_ms: updated,
    }))
}

fn resolve_exec_lock_path(db_path: &Path) -> StoreResult<PathBuf> {
    ensure_no_symlink_components(db_path)
        .map_err(|err| StoreError::from_io_for_path(db_path, err))?;
    ensure_no_reparse_ancestors(db_path)
        .map_err(|err| StoreError::from_io_for_path(db_path, err))?;
    let file_name =
        db_path
            .file_name()
            .ok_or_else(|| StoreError::InvalidIdentifier {
                kind: "DatabasePath",
                reason: "database path must include a file name".to_owned(),
            })?;
    let parent = match db_path.parent() {
        Some(p) if !p.as_os_str().is_empty() => {
            fs::create_dir_all(p)
                .map_err(|err| StoreError::from_io_for_path(p, err))?;
            fs::canonicalize(p)
                .map_err(|err| StoreError::from_io_for_path(p, err))?
        }
        _ => fs::canonicalize(Path::new("."))
            .map_err(|err| StoreError::from_io_for_path(db_path, err))?,
    };
    let mut lock_name = OsString::from(file_name);
    lock_name.push("-exec.lock");
    let lock_path = parent.join(lock_name);
    ensure_no_symlink_components(&lock_path)
        .map_err(|err| StoreError::from_io_for_path(&lock_path, err))?;
    ensure_no_reparse_ancestors(&lock_path)
        .map_err(|err| StoreError::from_io_for_path(&lock_path, err))?;
    Ok(lock_path)
}

fn open_safe_exec_sidecar(lock_path: &Path) -> io::Result<File> {
    ensure_no_symlink_components(lock_path)?;
    ensure_no_reparse_ancestors(lock_path)?;
    match open_regular_reader(lock_path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            match create_private_tmp_file(lock_path) {
                Ok(created) => {
                    drop(created);
                    open_regular_reader(lock_path)
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    open_regular_reader(lock_path)
                }
                Err(e) => Err(e),
            }
        }
        result => result,
    }
}

#[cfg(unix)]
fn exec_sidecar_matches_path(path: &Path, file: &File) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let Ok(cur_meta) = fs::symlink_metadata(path) else {
        return Ok(false);
    };
    if cur_meta.file_type().is_symlink() || !cur_meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "execution lock sidecar became symlink or non-regular file",
        ));
    }
    let locked_meta = file.metadata()?;
    Ok((cur_meta.dev(), cur_meta.ino())
        == (locked_meta.dev(), locked_meta.ino()))
}

fn try_lock_exec_sidecar_once(
    lock_path: &Path,
    boot_id: &BootId,
) -> StoreResult<Option<(File, VolumeFileId)>> {
    let file = open_safe_exec_sidecar(lock_path)
        .map_err(|err| StoreError::from_io_for_path(lock_path, err))?;
    let meta = file
        .metadata()
        .map_err(|err| StoreError::from_io_for_path(lock_path, err))?;
    let file_id = probe_handle_volume_file_id(&file, &meta)
        .map_err(|err| StoreError::from_io_for_path(lock_path, err))?;
    let key = ExecutionLockKey::File(file_id);

    // Step 1: In-process exclusion (covers dual handles and path aliases).
    {
        let mut table = active_leases()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(holder) = table.get(&key) {
            return Err(StoreError::HostExecutionLockHeld {
                path: lock_path.display().to_string(),
                holder: Some(holder.clone()),
            });
        }
        table.insert(key, boot_id.as_str().to_owned());
    }

    // Step 2: Cross-process OS exclusive file lock.
    match file.try_lock() {
        Ok(()) => {
            #[cfg(unix)]
            {
                let matches = exec_sidecar_matches_path(lock_path, &file)
                    .map_err(|err| {
                        remove_active_key(key, boot_id.as_str());
                        StoreError::from_io_for_path(lock_path, err)
                    })?;
                if !matches {
                    drop(file);
                    remove_active_key(key, boot_id.as_str());
                    return Ok(None);
                }
            }
            Ok(Some((file, file_id)))
        }
        Err(TryLockError::WouldBlock) => {
            remove_active_key(key, boot_id.as_str());
            Err(StoreError::HostExecutionLockHeld {
                path: lock_path.display().to_string(),
                holder: None,
            })
        }
        Err(TryLockError::Error(err)) => {
            remove_active_key(key, boot_id.as_str());
            Err(StoreError::from_io_for_path(lock_path, err))
        }
    }
}

fn open_and_lock_exec_sidecar(
    lock_path: &Path,
    boot_id: &BootId,
) -> StoreResult<(File, VolumeFileId)> {
    #[cfg(unix)]
    {
        for _ in 0..4 {
            if let Some(locked) =
                try_lock_exec_sidecar_once(lock_path, boot_id)?
            {
                return Ok(locked);
            }
        }
        Err(StoreError::Io(io::Error::new(
            io::ErrorKind::InvalidInput,
            "execution lock sidecar replaced repeatedly during lock",
        )))
    }
    #[cfg(not(unix))]
    {
        try_lock_exec_sidecar_once(lock_path, boot_id)?.ok_or_else(|| {
            StoreError::Io(io::Error::new(
                io::ErrorKind::InvalidInput,
                "execution lock sidecar could not be locked",
            ))
        })
    }
}

fn remove_active_key(key: ExecutionLockKey, expected_boot_id: &str) {
    let mut table = active_leases()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if table.get(&key).map(String::as_str) == Some(expected_boot_id) {
        table.remove(&key);
    }
}
