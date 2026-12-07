//! Per-account atomic disk persistence for Notification Center state.
//!
//! Each signed-in account gets an isolated file under
//! `<data_dir>/notifications/inbox-<account_hash16>.json` with zero PII in the
//! path, full root/parent/target symlink & Windows reparse-point checks
//! (reusing `flowy_agent::is_windows_reparse_point`), fail-closed protection
//! against overwriting transiently unreadable files, and collision-safe
//! quarantine on corrupt JSON.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use super::inbox::{NotificationInbox, NotificationState, SCHEMA_VERSION};

/// Maximum retained notification rows per account.
pub const MAX_NOTIFICATION_ITEMS: usize = 100;

const NOTIFICATIONS_DIR: &str = "notifications";

/// Computes a deterministic, PII-free 16-hex storage key for an account.
///
/// Prefers `user_id` when present; otherwise normalizes `email` (trimmed and
/// lowercased). Falls back to `"local"` for local/unauthenticated testing.
#[must_use]
pub fn account_storage_key(user_id: Option<i64>, email: &str) -> String {
    if let Some(uid) = user_id {
        return fnv1a_hex16(&format!("uid:{uid}"));
    }
    let normalized = email.trim().to_ascii_lowercase();
    if normalized.is_empty() {
        return "local".to_owned();
    }
    fnv1a_hex16(&format!("email:{normalized}"))
}

pub fn fnv1a_hex16(input: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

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
        if self.path_chain_is_unsafe(&path) {
            tracing::warn!(
                target: "flowy.notifications",
                path = %path.display(),
                "refusing symlink or reparse point for notification store"
            );
            return NotificationInbox::from_state(
                Some(account_key.to_owned()),
                fresh_state(now_ms),
                false,
                true,
            );
        }

        match fs::read(&path) {
            Ok(bytes) => {
                match serde_json::from_slice::<NotificationState>(&bytes) {
                    Ok(mut state) if state.version == SCHEMA_VERSION => {
                        let repaired_baseline = if state.baseline_ms == 0 {
                            state.baseline_ms = now_ms;
                            true
                        } else {
                            false
                        };
                        let mut inbox = NotificationInbox::from_state(
                            Some(account_key.to_owned()),
                            state,
                            repaired_baseline,
                            false,
                        );
                        if repaired_baseline {
                            let _ = self.save_if_dirty(&mut inbox);
                        }
                        inbox
                    }
                    Ok(other) => {
                        tracing::warn!(
                            target: "flowy.notifications",
                            version = other.version,
                            path = %path.display(),
                            "unsupported notification store schema version; quarantining"
                        );
                        self.quarantine_corrupt(&path, now_ms);
                        self.init_and_persist(account_key, now_ms)
                    }
                    Err(error) => {
                        tracing::warn!(
                            target: "flowy.notifications",
                            %error,
                            path = %path.display(),
                            "corrupt notification store; quarantining and rebuilding"
                        );
                        self.quarantine_corrupt(&path, now_ms);
                        self.init_and_persist(account_key, now_ms)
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
        if self.path_chain_is_unsafe(&path) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "refusing to write notification store through symlink/reparse point",
            ));
        }
        let bytes = serde_json::to_vec_pretty(inbox.state())
            .map_err(io::Error::other)?;
        crate::disk::commit(&path, &bytes)?;
        inbox.clear_dirty();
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

    fn quarantine_corrupt(&self, path: &Path, now_ms: u64) {
        if self.path_chain_is_unsafe(path) {
            return;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            return;
        };
        let Some(quarantine) = unique_quarantine_path(path, stem, now_ms)
        else {
            return;
        };
        if let Err(error) = fs::rename(path, &quarantine) {
            tracing::warn!(
                target: "flowy.notifications",
                %error,
                from = %path.display(),
                to = %quarantine.display(),
                "could not quarantine corrupt notification store"
            );
        }
    }
}

fn fresh_state(now_ms: u64) -> NotificationState {
    NotificationState {
        version: SCHEMA_VERSION,
        baseline_ms: now_ms,
        ..NotificationState::default()
    }
}

pub fn unique_quarantine_path(
    path: &Path,
    stem: &str,
    now_ms: u64,
) -> Option<PathBuf> {
    for seq in 0_u32..64 {
        let name = if seq == 0 {
            format!("{stem}.corrupt-{now_ms}.json")
        } else {
            format!("{stem}.corrupt-{now_ms}-{seq}.json")
        };
        let candidate = path.with_file_name(name);
        if fs::symlink_metadata(&candidate).is_err() {
            return Some(candidate);
        }
    }
    None
}

pub fn path_is_link_or_reparse(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            meta.file_type().is_symlink()
                || flowy_agent::is_windows_reparse_point(&meta)
        }
        Err(error) => error.kind() != io::ErrorKind::NotFound,
    }
}
