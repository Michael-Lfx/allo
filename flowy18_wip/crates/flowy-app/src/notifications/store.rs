//! Per-account atomic disk persistence for Notification Center state.
//!
//! Each signed-in account gets an isolated file under
//! `<data_dir>/notifications/inbox-<account_hash16>.json` with zero PII in the
//! path, full root/parent/target symlink & Windows reparse-point checks
//! (reusing `flowy_agent::is_windows_reparse_point`), fail-closed protection
//! against overwriting transiently unreadable files, and collision-safe
//! quarantine on corrupt JSON.

use flowy_core::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::inbox::{NotificationInbox, NotificationState, SCHEMA_VERSION};
use crate::disk::{path_is_link_or_reparse, unique_quarantine_path};

/// Maximum retained notification rows per account.
pub const MAX_NOTIFICATION_ITEMS: usize = 100;

const NOTIFICATIONS_DIR: &str = "notifications";

/// Atomic per-account persistence for [`NotificationInbox`].
#[derive(Clone, Debug)]
pub struct NotificationStore {
    root: PathBuf,
}

impl NotificationStore {
    #[must_use]
    pub const fn new(data_root: PathBuf) -> Self {
        Self { root: data_root }
    }

    #[must_use]
    pub fn path_for_account(&self, account_key: &str) -> PathBuf {
        let safe_key: String = account_key
            .chars()
            .filter(|ch| ch.is_ascii_alphanumeric() || *ch == '-' || *ch == '_')
            .take(32)
            .collect();
        let key = if safe_key.is_empty() {
            "local".to_owned()
        } else {
            safe_key
        };
        self.root
            .join(NOTIFICATIONS_DIR)
            .join(format!("inbox-{key}.json"))
    }

    // Lock a stable sibling, never the JSON inode replaced by commit.
    fn writer_lock(&self, path: &Path) -> io::Result<std::fs::File> {
        let lock = path.with_added_extension("lock");
        if self.path_chain_is_unsafe(path) || self.path_chain_is_unsafe(&lock) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        fs::create_dir_all(self.root.join(NOTIFICATIONS_DIR))?;
        let file = fs::open_with(
            &lock,
            std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true),
        )?;
        file.try_lock().map_err(|error| match error {
            std::fs::TryLockError::WouldBlock => {
                io::Error::from(io::ErrorKind::WouldBlock)
            }
            std::fs::TryLockError::Error(error) => error,
        })?;
        Ok(file)
    }

    /// Loads the account's persisted inbox, initializing a fresh watermark on
    /// first run or quarantining corrupt JSON and rebuilding cleanly.
    ///
    /// Fails closed (returns a `persist_blocked` in-memory inbox) when any
    /// component in the path chain is a symlink/reparse point or when reading
    /// fails with a non-`NotFound` IO error so intact data on disk is never
    /// overwritten.
    #[must_use]
    pub fn load_or_init(
        &self,
        account_key: &str,
        now_ms: u64,
    ) -> NotificationInbox {
        let path = self.path_for_account(account_key);
        let lock = self.writer_lock(&path);
        if lock
            .as_ref()
            .is_err_and(|e| e.kind() != io::ErrorKind::WouldBlock)
        {
            tracing::warn!(
                target: "flowy.notifications",
                path = %path.display(),
                "cannot lock notification store safely"
            );
            return NotificationInbox::from_state(
                Some(account_key.to_owned()),
                fresh_state(now_ms),
                false,
                true,
            );
        }

        // A contending writer replaces the file atomically. A read of
        // either complete snapshot is safe, but never repair without a lock.
        if lock.is_err() {
            if let Ok(bytes) = fs::read(&path)
                && let Ok(state) =
                    serde_json::from_slice::<NotificationState>(&bytes)
                && state.version == SCHEMA_VERSION
                && state.min_reader_version <= SCHEMA_VERSION
            {
                return NotificationInbox::from_state(
                    Some(account_key.to_owned()),
                    state,
                    false,
                    false,
                );
            }
            return NotificationInbox::from_state(
                Some(account_key.to_owned()),
                fresh_state(now_ms),
                true,
                false,
            );
        }
        match fs::read(&path) {
            Ok(bytes) => {
                match serde_json::from_slice::<NotificationState>(&bytes) {
                    Ok(mut state)
                        if state.version >= SCHEMA_VERSION
                            && state.min_reader_version <= SCHEMA_VERSION =>
                    {
                        let forward_compat_readonly =
                            state.version > SCHEMA_VERSION;
                        let repaired_baseline = !forward_compat_readonly
                            && if state.baseline_ms == 0 {
                                state.baseline_ms = now_ms;
                                true
                            } else {
                                false
                            };
                        if forward_compat_readonly {
                            tracing::warn!(
                                target: "flowy.notifications",
                                version = state.version,
                                min_reader_version = state.min_reader_version,
                                path = %path.display(),
                                "loaded newer notification store schema in read-only compatibility mode"
                            );
                        }
                        let mut inbox = NotificationInbox::from_state(
                            Some(account_key.to_owned()),
                            state,
                            repaired_baseline,
                            forward_compat_readonly,
                        );
                        if repaired_baseline
                            && let Ok(bytes) =
                                serde_json::to_vec_pretty(inbox.state())
                            && crate::disk::commit(&path, &bytes).is_ok()
                        {
                            inbox.clear_dirty();
                        }
                        inbox
                    }
                    Ok(other) if other.min_reader_version > SCHEMA_VERSION => {
                        tracing::warn!(
                            target: "flowy.notifications",
                            version = other.version,
                            min_reader_version = other.min_reader_version,
                            path = %path.display(),
                            "notification store requires newer app version; failing closed in memory"
                        );
                        NotificationInbox::from_state(
                            Some(account_key.to_owned()),
                            fresh_state(now_ms),
                            false,
                            true,
                        )
                    }
                    Ok(other) => {
                        tracing::warn!(
                            target: "flowy.notifications",
                            version = other.version,
                            min_reader_version = other.min_reader_version,
                            path = %path.display(),
                            "unsupported notification store schema version; quarantining"
                        );
                        self.quarantine_and_rebuild(account_key, &path, now_ms)
                    }
                    Err(error) => {
                        tracing::warn!(
                            target: "flowy.notifications",
                            %error,
                            path = %path.display(),
                            "corrupt notification store; quarantining and rebuilding"
                        );
                        self.quarantine_and_rebuild(account_key, &path, now_ms)
                    }
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                self.init_and_persist(account_key, now_ms)
            }
            Err(error) => {
                tracing::warn!(
                    target: "flowy.notifications",
                    %error,
                    path = %path.display(),
                    "could not read notification store; failing closed in memory"
                );
                NotificationInbox::from_state(
                    Some(account_key.to_owned()),
                    fresh_state(now_ms),
                    false,
                    true,
                )
            }
        }
    }

    /// Saves `inbox` atomically when it has pending modifications.
    pub fn save_if_dirty(
        &self,
        inbox: &mut NotificationInbox,
    ) -> io::Result<()> {
        if !inbox.is_dirty() {
            return Ok(());
        }
        if inbox.is_persist_blocked() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "notification store is read-only after unsafe or unreadable load",
            ));
        }
        let Some(account_key) = inbox.account_key().map(ToOwned::to_owned)
        else {
            inbox.clear_dirty();
            return Ok(());
        };
        let path = self.path_for_account(&account_key);
        let _lock = self.writer_lock(&path)?;
        let saved = match fs::read(&path) {
            Ok(bytes) => {
                let disk: NotificationState =
                    serde_json::from_slice(&bytes).map_err(io::Error::other)?;
                if disk.version != SCHEMA_VERSION
                    || disk.min_reader_version > SCHEMA_VERSION
                {
                    return Err(io::ErrorKind::InvalidData.into());
                }
                inbox.merge_for_save(disk)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                NotificationInbox::from_state(
                    Some(account_key),
                    inbox.state().clone(),
                    false,
                    false,
                )
            }
            Err(error) => return Err(error),
        };
        let bytes = serde_json::to_vec_pretty(saved.state())
            .map_err(io::Error::other)?;
        crate::disk::commit(&path, &bytes)?;
        inbox.accept_saved(saved);
        Ok(())
    }

    fn init_and_persist(
        &self,
        account_key: &str,
        now_ms: u64,
    ) -> NotificationInbox {
        let state = fresh_state(now_ms);
        let path = self.path_for_account(account_key);
        if !self.path_chain_is_unsafe(&path)
            && let Ok(bytes) = serde_json::to_vec_pretty(&state)
            && let Err(error) = crate::disk::commit(&path, &bytes)
        {
            tracing::warn!(
                target: "flowy.notifications",
                %error,
                path = %path.display(),
                "could not persist initial notification watermark"
            );
        }
        NotificationInbox::from_state(
            Some(account_key.to_owned()),
            state,
            false,
            false,
        )
    }

    fn path_chain_is_unsafe(&self, path: &Path) -> bool {
        path_is_link_or_reparse(&self.root)
            || path.parent().is_some_and(path_is_link_or_reparse)
            || path_is_link_or_reparse(path)
    }

    fn quarantine_and_rebuild(
        &self,
        account_key: &str,
        path: &Path,
        now_ms: u64,
    ) -> NotificationInbox {
        if self.quarantine_corrupt(path, now_ms) {
            self.init_and_persist(account_key, now_ms)
        } else {
            NotificationInbox::from_state(
                Some(account_key.to_owned()),
                fresh_state(now_ms),
                false,
                true,
            )
        }
    }

    fn quarantine_corrupt(&self, path: &Path, now_ms: u64) -> bool {
        if self.path_chain_is_unsafe(path) {
            return false;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            return false;
        };
        let Some(quarantine) = unique_quarantine_path(path, stem, now_ms)
        else {
            return false;
        };
        match fs::rename(path, &quarantine) {
            Ok(()) => true,
            Err(error) => {
                tracing::warn!(
                    target: "flowy.notifications",
                    %error,
                    from = %path.display(),
                    to = %quarantine.display(),
                    "could not quarantine corrupt notification store"
                );
                false
            }
        }
    }
}

fn fresh_state(now_ms: u64) -> NotificationState {
    NotificationState {
        version: SCHEMA_VERSION,
        min_reader_version: SCHEMA_VERSION,
        baseline_ms: now_ms,
        ..NotificationState::default()
    }
}
