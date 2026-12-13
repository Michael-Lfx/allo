//! Per-database Level-1 cross-process and in-process writer-exclusion locks.
//!
//! Coordinates compliant `Prepared` writers / explicit user rollbacks (shared)
//! against boot-time crash recovery (strictly non-blocking exclusive) via a
//! stable `<db>-writer.lock` OS sidecar file and an owned `'static + Send + Sync`
//! in-process gate. Never deletes the sidecar file on unlock so all waiters
//! contend on the same inode, and releases OS locks automatically on crash.

use std::fs::{File, TryLockError};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};

use flowy_core::persistence::ensure_no_symlink_components;

use crate::local_file_io::{
    create_private_tmp_file, ensure_no_reparse_ancestors, open_regular_reader,
};
use crate::store_error::{StoreError, StoreResult};

#[derive(Default)]
struct WriterGateState {
    active_shared: usize,
    exclusive_held: bool,
}

/// Owned in-process synchronization gate paired with OS `<db>-writer.lock`.
#[derive(Default)]
pub struct WriterLockGate {
    state: Mutex<WriterGateState>,
    changed: Condvar,
}

/// Owned `'static + Send + Sync` shared writer lock held across
/// `record_prepared_mutation -> disk write -> commit/abort` or explicit undo.
pub struct WriterSharedGuard {
    gate: Arc<WriterLockGate>,
    sidecar: Option<File>,
}

impl std::fmt::Debug for WriterSharedGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WriterSharedGuard")
            .field("has_sidecar", &self.sidecar.is_some())
            .finish_non_exhaustive()
    }
}

impl Drop for WriterSharedGuard {
    fn drop(&mut self) {
        // Release OS shared lock BEFORE waking in-process exclusive waiters.
        drop(self.sidecar.take());
        let mut st = self
            .gate
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        st.active_shared = st.active_shared.saturating_sub(1);
        drop(st);
        self.gate.changed.notify_all();
    }
}

/// Owned `'static + Send + Sync` exclusive boot-recovery lock.
///
/// Proves no compliant v5 writer, explicit undo, or peer boot recoverer is
/// active on the same database (in-process or across OS processes).
pub struct WriterExclusiveGuard {
    gate: Arc<WriterLockGate>,
    sidecar: Option<File>,
}

impl std::fmt::Debug for WriterExclusiveGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WriterExclusiveGuard")
            .field("has_sidecar", &self.sidecar.is_some())
            .finish_non_exhaustive()
    }
}

impl WriterExclusiveGuard {
    pub(crate) fn belongs_to(&self, gate: &Arc<WriterLockGate>) -> bool {
        Arc::ptr_eq(&self.gate, gate)
    }
}

impl Drop for WriterExclusiveGuard {
    fn drop(&mut self) {
        // Release OS exclusive lock BEFORE waking in-process shared writers.
        drop(self.sidecar.take());
        let mut st = self
            .gate
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        st.exclusive_held = false;
        drop(st);
        self.gate.changed.notify_all();
    }
}

impl WriterLockGate {
    pub(crate) fn acquire_shared(
        self: &Arc<Self>,
        db_path: Option<&Path>,
    ) -> StoreResult<WriterSharedGuard> {
        let mut st = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        while st.exclusive_held {
            st = self
                .changed
                .wait(st)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        st.active_shared = st.active_shared.saturating_add(1);
        drop(st);

        let sidecar = match db_path.map(lock_writer_sidecar_shared).transpose()
        {
            Ok(file) => file,
            Err(err) => {
                let mut rollback = self
                    .state
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                rollback.active_shared =
                    rollback.active_shared.saturating_sub(1);
                drop(rollback);
                self.changed.notify_all();
                return Err(StoreError::Io(err));
            }
        };

        Ok(WriterSharedGuard {
            gate: Arc::clone(self),
            sidecar,
        })
    }

    pub(crate) fn try_acquire_exclusive(
        self: &Arc<Self>,
        db_path: Option<&Path>,
    ) -> StoreResult<Option<WriterExclusiveGuard>> {
        let mut st = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if st.exclusive_held || st.active_shared > 0 {
            return Ok(None);
        }
        st.exclusive_held = true;
        drop(st);

        let sidecar = match db_path {
            Some(path) => match try_lock_writer_sidecar_exclusive(path) {
                Ok(Some(file)) => Some(file),
                Ok(None) => {
                    self.release_exclusive_flag();
                    return Ok(None);
                }
                Err(err) => {
                    self.release_exclusive_flag();
                    return Err(StoreError::Io(err));
                }
            },
            None => None,
        };

        Ok(Some(WriterExclusiveGuard {
            gate: Arc::clone(self),
            sidecar,
        }))
    }

    fn release_exclusive_flag(&self) {
        let mut st = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        st.exclusive_held = false;
        drop(st);
        self.changed.notify_all();
    }
}

fn writer_sidecar_path(db_path: &Path) -> PathBuf {
    let mut name = db_path.as_os_str().to_owned();
    name.push("-writer.lock");
    PathBuf::from(name)
}

fn open_safe_writer_sidecar(db_path: &Path) -> io::Result<File> {
    let path = writer_sidecar_path(db_path);
    ensure_no_symlink_components(&path)?;
    ensure_no_reparse_ancestors(&path)?;
    match open_regular_reader(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            match create_private_tmp_file(&path) {
                Ok(created) => {
                    drop(created);
                    open_regular_reader(&path)
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    open_regular_reader(&path)
                }
                Err(e) => Err(e),
            }
        }
        result => result,
    }
}

#[cfg(unix)]
fn locked_sidecar_matches_path(path: &Path, file: &File) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let Ok(cur_meta) = flowy_core::fs::symlink_metadata(path) else {
        return Ok(false);
    };
    if cur_meta.file_type().is_symlink() || !cur_meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "writer sidecar became symlink or non-regular file",
        ));
    }
    let locked_meta = file.metadata()?;
    Ok((cur_meta.dev(), cur_meta.ino())
        == (locked_meta.dev(), locked_meta.ino()))
}

fn lock_writer_sidecar_shared(db_path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    {
        let path = writer_sidecar_path(db_path);
        for _ in 0..4 {
            let file = open_safe_writer_sidecar(db_path)?;
            file.lock_shared()?;
            if locked_sidecar_matches_path(&path, &file)? {
                return Ok(file);
            }
        }
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "writer lock sidecar replaced repeatedly during shared lock",
        ))
    }
    #[cfg(not(unix))]
    {
        let file = open_safe_writer_sidecar(db_path)?;
        file.lock_shared()?;
        Ok(file)
    }
}

fn try_lock_writer_sidecar_exclusive(
    db_path: &Path,
) -> io::Result<Option<File>> {
    #[cfg(unix)]
    {
        let path = writer_sidecar_path(db_path);
        for _ in 0..4 {
            let file = open_safe_writer_sidecar(db_path)?;
            match file.try_lock() {
                Ok(()) => {
                    if locked_sidecar_matches_path(&path, &file)? {
                        return Ok(Some(file));
                    }
                }
                Err(TryLockError::WouldBlock) => return Ok(None),
                Err(TryLockError::Error(err)) => return Err(err),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "writer lock sidecar replaced repeatedly during exclusive lock",
        ))
    }
    #[cfg(not(unix))]
    {
        let file = open_safe_writer_sidecar(db_path)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(file)),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(err)) => Err(err),
        }
    }
}
