//! Cross-process atomic OS toast deduplication ledger, automation toast
//! classification policy, account-scoped tag encoding, and lock-screen-safe
//! payload copy.
//!
//! Guarantees:
//! - Per-account isolation under `<data_root>/notifications/toast-dedup-<acct>.json`
//!   (16-hex hash, zero PII in filenames or tags).
//! - Cross-process mutual exclusion via an OS file lock on a stable sibling
//!   `.lock` file combined with `flowy_core::persistence::atomic_write_durable`.
//! - Fail-closed behavior on symlinks/Windows reparse points, unreadable files,
//!   or failed durable commits (never spams duplicate toasts).

use std::collections::HashSet;
use std::io;
use std::path::{Path, PathBuf};

use flowy_automation::{Action, Run, RunId, RunStatus};
use flowy_core::fs;
use flowy_core::persistence::atomic_write_durable;
use serde::{Deserialize, Serialize};

use crate::disk::{path_is_link_or_reparse, unique_quarantine_path};
use crate::i18n::I18n;

const SCHEMA_VERSION: u32 = 1;
const MAX_CLAIMED_TOASTS: usize = 1024;
const NOTIFICATIONS_DIR: &str = "notifications";

/// Account-scoped, PII-free tag prefix for scheduled automation OS toasts.
///
/// Wire format: `auto-run:<account_hex16>:<run_uuid>`
pub(in crate::app) const AUTO_RUN_TAG_PREFIX: &str = "auto-run:";

/// Category of an automation run eligible for an OS desktop toast.
///
/// Ordinary agent completions (`Action::AgentTask` + `RunStatus::Succeeded`)
/// and ordinary overlaps (`RunStatus::Skipped`) intentionally map to `None`
/// and remain in the in-app Notification Center only.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(in crate::app) enum AutomationToastKind {
    ReminderDue,
    RunFailed,
    RunInterrupted,
    RunMissed,
}

/// One automation run queued for OS toast deduplication and dispatch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct AutomationToastCandidate {
    pub(in crate::app) account_key: String,
    pub(in crate::app) run_id: RunId,
    pub(in crate::app) event_key: String,
    pub(in crate::app) kind: AutomationToastKind,
    pub(in crate::app) created_at_ms: u64,
}

/// Validates that `account_key` is a 16-char ASCII hex hash (from
/// `verified_account_key`) with zero path separators or PII.
#[must_use]
pub(in crate::app) fn is_valid_account_key(account_key: &str) -> bool {
    account_key.len() == 16
        && account_key.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Classifies whether an automation run should emit an OS desktop toast.
///
/// Policy (Issue #864 P0-06b / T7c):
/// - Fixed reminders due (`Action::Reminder` + `RunStatus::Succeeded`) -> Toast
/// - Actionable exceptions (`Failed` incl. `partial`, `Interrupted`, `Missed`) -> Toast
/// - Ordinary agent completion (`Action::AgentTask` + `RunStatus::Succeeded`) -> In-app only
/// - Ordinary overlap (`RunStatus::Skipped`), `Cancelled`, `Running` -> In-app only / None
#[must_use]
pub(in crate::app) const fn classify_automation_toast(
    action: &Action,
    run: &Run,
) -> Option<AutomationToastKind> {
    match run.status {
        RunStatus::Succeeded => match action {
            Action::Reminder { .. } => Some(AutomationToastKind::ReminderDue),
            Action::AgentTask { .. } => None,
        },
        RunStatus::Failed => Some(AutomationToastKind::RunFailed),
        RunStatus::Interrupted => Some(AutomationToastKind::RunInterrupted),
        RunStatus::Missed => Some(AutomationToastKind::RunMissed),
        RunStatus::Running | RunStatus::Cancelled | RunStatus::Skipped => None,
    }
}

/// Builds a PII-free, account-scoped toast tag (`auto-run:<acct16>:<run_id>`).
#[must_use]
pub(in crate::app) fn format_automation_run_tag(
    account_key: &str,
    run_id: RunId,
) -> Option<String> {
    if !is_valid_account_key(account_key) {
        return None;
    }
    Some(format!("{AUTO_RUN_TAG_PREFIX}{account_key}:{run_id}"))
}

/// Parses and strictly validates an automation OS toast tag.
#[must_use]
pub(in crate::app) fn parse_automation_run_tag(
    tag: &str,
) -> Option<(String, RunId)> {
    let rest = tag.strip_prefix(AUTO_RUN_TAG_PREFIX)?;
    let (account_key, raw_run_id) = rest.split_once(':')?;
    if !is_valid_account_key(account_key) || raw_run_id.contains(':') {
        return None;
    }
    let run_id = RunId::parse(raw_run_id).ok()?;
    if run_id.to_string() != raw_run_id {
        return None;
    }
    Some((account_key.to_owned(), run_id))
}

/// Produces strictly lock-screen-safe, localized `(title, body)` copy.
///
/// Never includes task titles, reminder text, prompts, run outputs, error
/// details, file paths, or account identifiers so nothing private can leak
/// onto the Windows lock screen or Action Center.
#[must_use]
pub(in crate::app) fn automation_toast_copy(
    i18n: &I18n,
    kind: AutomationToastKind,
) -> (String, String) {
    let (title_key, body_key) = match kind {
        AutomationToastKind::ReminderDue => (
            "shell.notify_automation_reminder_title",
            "shell.notify_automation_reminder_body",
        ),
        AutomationToastKind::RunFailed => (
            "shell.notify_automation_failed_title",
            "shell.notify_automation_failed_body",
        ),
        AutomationToastKind::RunInterrupted => (
            "shell.notify_automation_interrupted_title",
            "shell.notify_automation_interrupted_body",
        ),
        AutomationToastKind::RunMissed => (
            "shell.notify_automation_missed_title",
            "shell.notify_automation_missed_body",
        ),
    };
    (i18n.t(title_key), i18n.t(body_key))
}

const fn default_schema_version() -> u32 {
    SCHEMA_VERSION
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
struct ToastLedgerFile {
    #[serde(default = "default_schema_version")]
    version: u32,
    #[serde(default = "default_schema_version")]
    min_reader_version: u32,
    claimed_keys: Vec<String>,
}

/// Cross-process atomic deduplication ledger for OS desktop toasts.
#[derive(Clone, Debug)]
pub(in crate::app) struct ToastLedger {
    root: PathBuf,
}

impl ToastLedger {
    #[must_use]
    pub(in crate::app) const fn new(data_root: PathBuf) -> Self {
        Self { root: data_root }
    }

    #[must_use]
    pub(in crate::app) fn path_for_account(
        &self,
        account_key: &str,
    ) -> Option<PathBuf> {
        if !is_valid_account_key(account_key) {
            return None;
        }
        Some(
            self.root
                .join(NOTIFICATIONS_DIR)
                .join(format!("toast-dedup-{account_key}.json")),
        )
    }

    /// Atomically claims unclaimed `event_keys` for `account_key` across all
    /// processes sharing `data_root`.
    ///
    /// Returns only the keys newly claimed by THIS call, preserving input order
    /// and removing duplicates. Fails closed (returns empty `Vec`) on unsafe
    /// paths, lock/IO failures, or incompatible newer schemas so duplicate
    /// toasts are never spammed.
    #[must_use]
    pub(in crate::app) fn claim_batch(
        &self,
        account_key: &str,
        event_keys: &[String],
        now_ms: u64,
    ) -> Vec<String> {
        if event_keys.is_empty() {
            return Vec::new();
        }
        let Some(path) = self.path_for_account(account_key) else {
            return Vec::new();
        };
        let mut unique_request = Vec::with_capacity(event_keys.len());
        let mut seen_request = HashSet::with_capacity(event_keys.len());
        for key in event_keys {
            let trimmed = key.trim();
            if !trimmed.is_empty() && seen_request.insert(trimmed.to_owned()) {
                unique_request.push(trimmed.to_owned());
            }
        }
        if unique_request.is_empty() {
            return Vec::new();
        }
        let lock_file = match self.acquire_exclusive_lock(&path) {
            Ok(file) => file,
            Err(error) => {
                tracing::warn!(
                    target: "flowy.notifications",
                    %error,
                    path = %path.display(),
                    "could not acquire cross-process toast dedup lock; failing closed"
                );
                return Vec::new();
            }
        };
        let result = self.claim_locked(&path, &unique_request, now_ms);
        drop(lock_file);
        result
    }

    fn acquire_exclusive_lock(&self, path: &Path) -> io::Result<std::fs::File> {
        let lock_path = path.with_added_extension("lock");
        if self.path_chain_is_unsafe(path)
            || self.path_chain_is_unsafe(&lock_path)
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "refusing to use symlink or reparse point for toast dedup ledger",
            ));
        }
        fs::create_dir_all(self.root.join(NOTIFICATIONS_DIR))?;
        let file = fs::open_with(
            &lock_path,
            std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true),
        )?;
        file.lock()?;
        Ok(file)
    }

    fn claim_locked(
        &self,
        path: &Path,
        unique_request: &[String],
        now_ms: u64,
    ) -> Vec<String> {
        let Some(mut ledger) = self.load_or_init_locked(path, now_ms) else {
            return Vec::new();
        };
        let existing: HashSet<&str> =
            ledger.claimed_keys.iter().map(String::as_str).collect();
        let winners: Vec<String> = unique_request
            .iter()
            .filter(|key| !existing.contains(key.as_str()))
            .cloned()
            .collect();
        if winners.is_empty() {
            return Vec::new();
        }
        ledger.claimed_keys.extend(winners.iter().cloned());
        if ledger.claimed_keys.len() > MAX_CLAIMED_TOASTS {
            let excess = ledger.claimed_keys.len() - MAX_CLAIMED_TOASTS;
            ledger.claimed_keys.drain(..excess);
        }
        let Ok(bytes) = serde_json::to_vec_pretty(&ledger) else {
            return Vec::new();
        };
        if let Err(error) = atomic_write_durable(path, &bytes) {
            tracing::warn!(
                target: "flowy.notifications",
                %error,
                path = %path.display(),
                "could not commit cross-process toast dedup ledger; failing closed"
            );
            return Vec::new();
        }
        winners
    }

    fn load_or_init_locked(
        &self,
        path: &Path,
        now_ms: u64,
    ) -> Option<ToastLedgerFile> {
        match fs::read(path) {
            Ok(bytes) => {
                match serde_json::from_slice::<ToastLedgerFile>(&bytes) {
                    Ok(mut file)
                        if file.version == SCHEMA_VERSION
                            && file.min_reader_version <= SCHEMA_VERSION =>
                    {
                        dedup_preserve_order(&mut file.claimed_keys);
                        Some(file)
                    }
                    Ok(other) if other.min_reader_version > SCHEMA_VERSION => {
                        tracing::warn!(
                            target: "flowy.notifications",
                            version = other.version,
                            min_reader_version = other.min_reader_version,
                            path = %path.display(),
                            "toast dedup ledger requires newer schema; failing closed"
                        );
                        None
                    }
                    Ok(_) | Err(_) => {
                        if self.quarantine_corrupt(path, now_ms) {
                            Some(fresh_ledger())
                        } else {
                            None
                        }
                    }
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                Some(fresh_ledger())
            }
            Err(error) => {
                tracing::warn!(
                    target: "flowy.notifications",
                    %error,
                    path = %path.display(),
                    "could not read toast dedup ledger; failing closed"
                );
                None
            }
        }
    }

    fn path_chain_is_unsafe(&self, path: &Path) -> bool {
        path_is_link_or_reparse(&self.root)
            || path.parent().is_some_and(path_is_link_or_reparse)
            || path_is_link_or_reparse(path)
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
                    "could not quarantine corrupt toast dedup ledger"
                );
                false
            }
        }
    }
}

const fn fresh_ledger() -> ToastLedgerFile {
    ToastLedgerFile {
        version: SCHEMA_VERSION,
        min_reader_version: SCHEMA_VERSION,
        claimed_keys: Vec::new(),
    }
}

fn dedup_preserve_order(keys: &mut Vec<String>) {
    let mut seen = HashSet::with_capacity(keys.len());
    keys.retain(|key| !key.trim().is_empty() && seen.insert(key.clone()));
}

#[cfg(test)]
mod tests {
    use super::*;
    use flowy_automation::AutomationId;

    const ACCT_A: &str = "0123456789abcdef";
    const ACCT_B: &str = "fedcba9876543210";

    fn sample_run(status: RunStatus, error: Option<&str>) -> Run {
        let mut run = Run::started(AutomationId::generate(), 1_000);
        run.status = status;
        run.finished_at_ms = status.is_final().then_some(1_500);
        run.error = error.map(ToOwned::to_owned);
        run
    }

    #[test]
    fn classify_automation_toast_enforces_exact_p0_06b_policy() {
        let reminder = Action::Reminder {
            text: "Take medicine (PRIVATE-REMINDER-01)".into(),
        };
        let agent = Action::AgentTask {
            prompt: "Inspect A/测试记录.md".into(),
        };

        assert_eq!(
            classify_automation_toast(
                &reminder,
                &sample_run(RunStatus::Succeeded, None)
            ),
            Some(AutomationToastKind::ReminderDue)
        );
        assert_eq!(
            classify_automation_toast(
                &agent,
                &sample_run(RunStatus::Succeeded, None)
            ),
            None,
            "ordinary agent completion must stay in-app only"
        );
        assert_eq!(
            classify_automation_toast(
                &agent,
                &sample_run(RunStatus::Failed, Some("boom"))
            ),
            Some(AutomationToastKind::RunFailed)
        );
        assert_eq!(
            classify_automation_toast(
                &agent,
                &sample_run(RunStatus::Failed, Some("partial"))
            ),
            Some(AutomationToastKind::RunFailed)
        );
        assert_eq!(
            classify_automation_toast(
                &agent,
                &sample_run(RunStatus::Interrupted, None)
            ),
            Some(AutomationToastKind::RunInterrupted)
        );
        assert_eq!(
            classify_automation_toast(
                &agent,
                &sample_run(RunStatus::Missed, None)
            ),
            Some(AutomationToastKind::RunMissed)
        );
        assert_eq!(
            classify_automation_toast(
                &reminder,
                &sample_run(RunStatus::Skipped, None)
            ),
            None,
            "ordinary skipped overlap must stay in-app only"
        );
        assert_eq!(
            classify_automation_toast(
                &agent,
                &sample_run(RunStatus::Skipped, None)
            ),
            None
        );
        assert_eq!(
            classify_automation_toast(
                &agent,
                &sample_run(RunStatus::Cancelled, None)
            ),
            None
        );
        assert_eq!(
            classify_automation_toast(
                &agent,
                &sample_run(RunStatus::Running, None)
            ),
            None
        );
    }

    #[test]
    fn automation_run_tag_roundtrips_and_rejects_malformed_inputs() {
        let run_id = RunId::generate();
        let tag = format_automation_run_tag(ACCT_A, run_id).unwrap();
        assert_eq!(
            parse_automation_run_tag(&tag),
            Some((ACCT_A.to_owned(), run_id))
        );
        assert!(format_automation_run_tag("not-hex!", run_id).is_none());
        assert!(format_automation_run_tag("../escape", run_id).is_none());
        assert!(parse_automation_run_tag("task-done").is_none());
        assert!(
            parse_automation_run_tag(&format!("auto-run:{ACCT_A}:bad-uuid"))
                .is_none()
        );
        assert!(
            parse_automation_run_tag(&format!("{tag}:extra-segment")).is_none()
        );
        assert!(
            parse_automation_run_tag(&format!(
                "auto-run:{ACCT_A}:{}",
                run_id.to_string().to_uppercase()
            ))
            .is_none()
        );
    }

    #[test]
    fn concurrent_threads_claim_overlapping_batches_exactly_once_per_account() {
        let root = crate::app::test_support::test_root("toast-ledger-race");
        let ledger = ToastLedger::new(root.clone());
        let keys_forward: Vec<String> =
            (0..16).map(|idx| format!("auto:run-{idx:02}")).collect();
        let mut keys_reverse = keys_forward.clone();
        keys_reverse.reverse();

        let barrier = std::sync::Barrier::new(4);
        let claimed_a = std::thread::scope(|scope| {
            let handles =
                [&keys_forward, &keys_reverse, &keys_forward, &keys_reverse]
                    .map(|batch| {
                        let ledger = ledger.clone();
                        let barrier = &barrier;
                        scope.spawn(move || {
                            barrier.wait();
                            ledger.claim_batch(ACCT_A, batch, 10_000)
                        })
                    });
            let mut all = Vec::new();
            for handle in handles {
                all.extend(handle.join().unwrap());
            }
            all
        });

        let unique_a: HashSet<&String> = claimed_a.iter().collect();
        assert_eq!(
            claimed_a.len(),
            16,
            "every distinct key must be claimed once total across all contenders"
        );
        assert_eq!(unique_a.len(), 16);

        // Account B has a completely isolated ledger and claims all 16 cleanly.
        let claimed_b = ledger.claim_batch(ACCT_B, &keys_forward, 10_001);
        assert_eq!(claimed_b, keys_forward);

        // Re-claiming for either account returns empty.
        assert_eq!(
            ledger.claim_batch(ACCT_A, &keys_forward, 10_002),
            Vec::<String>::new()
        );
        assert_eq!(
            ledger.claim_batch(ACCT_B, &keys_reverse, 10_003),
            Vec::<String>::new()
        );

        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn corrupt_ledger_is_quarantined_and_future_schema_fails_closed() {
        let root = crate::app::test_support::test_root("toast-ledger-corrupt");
        let ledger = ToastLedger::new(root.clone());
        let path = ledger.path_for_account(ACCT_A).unwrap();
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"{not valid json").unwrap();

        let claimed =
            ledger.claim_batch(ACCT_A, &[String::from("auto:r1")], 20_000);
        assert_eq!(claimed, vec![String::from("auto:r1")]);
        assert!(
            std::fs::read_dir(path.parent().unwrap())
                .unwrap()
                .filter_map(Result::ok)
                .any(|entry| {
                    entry.file_name().to_string_lossy().contains(".corrupt-")
                }),
            "corrupt ledger must be quarantined before rebuild"
        );

        // Future incompatible min_reader_version must fail closed.
        std::fs::write(
            &path,
            br#"{"version":99,"min_reader_version":99,"claimed_keys":["auto:r1"]}"#,
        )
        .unwrap();
        assert!(
            ledger
                .claim_batch(ACCT_A, &[String::from("auto:r2")], 20_001)
                .is_empty(),
            "newer min_reader_version must fail closed"
        );

        let _ = std::fs::remove_dir_all(root);
    }
}
