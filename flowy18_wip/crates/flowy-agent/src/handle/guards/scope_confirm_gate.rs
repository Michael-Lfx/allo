//! Zero-lock target probing, SQLite monotonic-TTL ticket issuance, and
//! pre-approval drift verification for [`PendingCard::ScopeConfirm`].
//!
//! Never holds file or workspace locks across user wait, uses `flowy_core::fs`
//! exclusively (zero raw `std::fs`), rejects symlinks/reparse points fail-closed,
//! and streams SHA-256 digests so large (>128 MiB) irreversible targets never OOM.

use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use flowy_agent_core::{PendingCard, ScopeConfirmTargetRecord};
use flowy_agent_store::{
    ActionReversibility, HostImmutableConfig, StoreError, TaskId, TicketId,
};
use flowy_core::monotonic_clock::SystemMonotonicClock;
use sha2::{Digest, Sha256};

use super::path_guard::confined_to;
use crate::handle::{HostState, now_ms};
use crate::local_path::is_link_or_unsafe_reparse;

const DIGEST_CHUNK_BYTES: usize = 8 * 1024;
const MAX_TASK_ID_LEN: usize = 120;

static NEXT_SCOPE_CARD_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_scope_card_id(now: u64) -> String {
    let seq = NEXT_SCOPE_CARD_SEQ.fetch_add(1, Ordering::Relaxed);
    format!("scope-{now}-{seq}")
}

fn normalize_store_task_id(raw: &str) -> Result<TaskId, String> {
    let cleaned: String = raw
        .trim()
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
                ch
            } else {
                '-'
            }
        })
        .take(MAX_TASK_ID_LEN)
        .collect();
    let candidate = if cleaned.is_empty() {
        "scope-task".to_owned()
    } else {
        cleaned
    };
    TaskId::new(candidate)
        .map_err(|err| format!("SCOPE_CONFIRM_TASK_ID_INVALID: {err}"))
}

fn validate_safe_rel_segments(
    root: &Path,
    rel_path: &str,
) -> Result<(PathBuf, String), String> {
    let trimmed = rel_path.trim();
    if trimmed.is_empty() || !confined_to(root, trimmed) {
        return Err(format!(
            "target path `{rel_path}` is outside workspace or unsafe"
        ));
    }
    if crate::handle::work::reserved_flowy_write_denial(
        root,
        Path::new(trimmed),
    )
    .is_some()
    {
        return Err(format!(
            "target path `{rel_path}` is inside reserved .flowy/ directory"
        ));
    }
    let normalized_slashes = trimmed.replace('\\', "/");
    let mut rel_clean = PathBuf::new();
    let mut parts = Vec::new();
    for component in Path::new(&normalized_slashes).components() {
        match component {
            Component::CurDir => {}
            Component::Normal(seg) => {
                let s = seg
                    .to_str()
                    .ok_or_else(|| "non-UTF-8 path segment".to_owned())?;
                rel_clean.push(seg);
                parts.push(s.to_owned());
            }
            Component::Prefix(_)
            | Component::RootDir
            | Component::ParentDir => {
                return Err(format!(
                    "target path `{rel_path}` must be a clean workspace-relative path"
                ));
            }
        }
    }
    if parts.is_empty() {
        return Err("target path is empty".to_owned());
    }
    let mut cursor = root.to_path_buf();
    for seg in &parts {
        cursor.push(seg);
        match flowy_core::fs::symlink_metadata(&cursor) {
            Ok(meta) => {
                if is_link_or_unsafe_reparse(&cursor, &meta) {
                    return Err(format!(
                        "refusing symlink or reparse point at `{rel_path}`"
                    ));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => break,
            Err(err) => {
                return Err(format!(
                    "could not inspect target metadata for `{rel_path}`: {err}"
                ));
            }
        }
    }
    Ok((root.join(&rel_clean), parts.join("/")))
}

#[cfg(unix)]
const fn unix_nofollow_nonblock_flags() -> i32 {
    #[cfg(target_os = "macos")]
    {
        // macOS Darwin ABI: O_NONBLOCK (0x0004) | O_NOFOLLOW (0x0100)
        0x0004 | 0x0100
    }
    #[cfg(all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "x86")
    ))]
    {
        // Linux x86/x86_64 ABI: O_NONBLOCK (0x0800) | O_NOFOLLOW (0x20000)
        0x0800 | 0x2_0000
    }
    #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
    {
        // Linux aarch64 ABI: O_NONBLOCK (0o4000 = 0x0800) | O_NOFOLLOW (0o100000 = 0x8000)
        0x0800 | 0x8000
    }
    #[cfg(not(any(
        target_os = "macos",
        all(
            target_os = "linux",
            any(
                target_arch = "x86_64",
                target_arch = "x86",
                target_arch = "aarch64"
            )
        )
    )))]
    {
        0
    }
}

fn open_regular_file_nofollow(
    path: &Path,
    lmeta: &std::fs::Metadata,
) -> Result<std::fs::File, String> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true);
    #[cfg(windows)]
    let open_reparse_directly = !super::is_windows_reparse_point(lmeta);
    #[cfg(windows)]
    if open_reparse_directly {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(unix_nofollow_nonblock_flags());
    }
    let file = flowy_core::fs::open_with(path, &opts)
        .map_err(|err| format!("failed to open target for digest: {err}"))?;
    let meta = file
        .metadata()
        .map_err(|err| format!("failed to read open file metadata: {err}"))?;
    if !meta.is_file() || meta.file_type().is_symlink() {
        return Err("target path is not a regular file".to_owned());
    }
    #[cfg(windows)]
    if open_reparse_directly && super::is_windows_reparse_point(&meta) {
        return Err(
            "target path was replaced with a reparse point during open"
                .to_owned(),
        );
    }
    #[cfg(windows)]
    if !open_reparse_directly && is_link_or_unsafe_reparse(path, &meta) {
        return Err(
            "target path was replaced with an unsafe reparse point during open"
                .to_owned(),
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if (lmeta.dev(), lmeta.ino()) != (meta.dev(), meta.ino()) {
            return Err("target path was replaced during open".to_owned());
        }
    }
    Ok(file)
}

fn stream_file_sha256_hex(
    path: &Path,
    lmeta: &std::fs::Metadata,
) -> Result<(u64, String), String> {
    let mut file = open_regular_file_nofollow(path, lmeta)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; DIGEST_CHUNK_BYTES];
    let mut total_bytes: u64 = 0;
    loop {
        let n = file.read(&mut buf).map_err(|err| {
            format!("failed reading target for digest: {err}")
        })?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
        total_bytes = total_bytes.saturating_add(n as u64);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok((total_bytes, hex))
}

/// Probes one workspace-relative target file with **zero locks held**,
/// returning its size and streaming SHA-256 when present or an explicit
/// `exists_on_disk = false` record when creating a new file.
pub(in crate::handle) fn probe_scope_confirm_target(
    root: &Path,
    rel_path: &str,
) -> Result<ScopeConfirmTargetRecord, String> {
    let (abs_path, canonical_rel) = validate_safe_rel_segments(root, rel_path)?;
    match flowy_core::fs::symlink_metadata(&abs_path) {
        Ok(meta) => {
            if is_link_or_unsafe_reparse(&abs_path, &meta) {
                return Err(format!(
                    "refusing symlink or reparse point at `{canonical_rel}`"
                ));
            }
            if !meta.is_file() {
                return Err(format!(
                    "target `{canonical_rel}` exists but is not a regular file"
                ));
            }
            let (byte_size, sha256) = stream_file_sha256_hex(&abs_path, &meta)?;
            Ok(ScopeConfirmTargetRecord {
                relative_path: canonical_rel,
                byte_size: Some(byte_size),
                exists_on_disk: true,
                expected_sha256: Some(sha256),
            })
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            Ok(ScopeConfirmTargetRecord {
                relative_path: canonical_rel,
                byte_size: None,
                exists_on_disk: false,
                expected_sha256: None,
            })
        }
        Err(err) => Err(format!("failed to stat `{canonical_rel}`: {err}")),
    }
}

/// Re-verifies every target captured on a [`PendingCard::ScopeConfirm`] before
/// consuming its approval ticket, rejecting external modification, unexpected
/// creation/deletion, or symlink replacement fail-closed.
pub(in crate::handle) fn verify_scope_confirm_targets_unchanged(
    root: &Path,
    targets: &[ScopeConfirmTargetRecord],
) -> Result<(), String> {
    if targets.is_empty() {
        return Err("scope confirmation card has no targets".to_owned());
    }
    for expected in targets {
        let live = probe_scope_confirm_target(root, &expected.relative_path)?;
        if live.exists_on_disk != expected.exists_on_disk {
            return Err(format!(
                "target `{}` changed existence during approval wait (expected exists={}, observed exists={})",
                expected.relative_path,
                expected.exists_on_disk,
                live.exists_on_disk
            ));
        }
        if expected.exists_on_disk
            && (live.byte_size != expected.byte_size
                || live.expected_sha256 != expected.expected_sha256)
        {
            return Err(format!(
                "target `{}` was modified externally during approval wait",
                expected.relative_path
            ));
        }
    }
    Ok(())
}

/// Parameters for issuing one zero-lock [`PendingCard::ScopeConfirm`] backed by
/// a monotonic-TTL SQLite ticket.
pub(in crate::handle) struct ScopeConfirmIssueInput<'a> {
    pub(in crate::handle) state: &'a HostState,
    pub(in crate::handle) root: &'a Path,
    pub(in crate::handle) task_id: &'a str,
    pub(in crate::handle) tool_name: &'a str,
    pub(in crate::handle) rel_path: &'a str,
    pub(in crate::handle) summary: String,
    pub(in crate::handle) args_hash: String,
    pub(in crate::handle) allowed_write_targets: Vec<String>,
    pub(in crate::handle) force_irreversible: bool,
}

/// Returns the active CAS rollback-reserve threshold from the live runtime
/// store (falling back to [`HostImmutableConfig::default`] when unavailable).
pub(super) fn effective_rollback_reserve_bytes(state: &HostState) -> u64 {
    #[cfg(test)]
    {
        let override_bytes = state
            .rollback_reserve_override_bytes
            .load(Ordering::Acquire);
        if override_bytes > 0 {
            return override_bytes;
        }
    }
    state.work_pool.runtime_store().ok().map_or_else(
        || {
            HostImmutableConfig::default()
                .security()
                .rollback_reserve_bytes()
        },
        |store| store.config().security().rollback_reserve_bytes(),
    )
}

/// Issues a single-use SQLite monotonic-TTL approval ticket and builds a
/// [`PendingCard::ScopeConfirm`] with zero file locks held.
pub(in crate::handle) fn issue_scope_confirm_card(
    input: ScopeConfirmIssueInput<'_>,
) -> Result<PendingCard, String> {
    let target = probe_scope_confirm_target(input.root, input.rel_path)?;
    let store = input
        .state
        .work_pool
        .runtime_store()
        .map_err(|code| format!("runtime store unavailable: {code}"))?;
    let rollback_limit = effective_rollback_reserve_bytes(input.state);
    let reversibility = if input.force_irreversible
        || target.byte_size.is_some_and(|sz| sz > rollback_limit)
    {
        ActionReversibility::IrreversibleLocal
    } else {
        ActionReversibility::ReversibleLocalWrite
    };
    let ticket_id = TicketId::generate();
    let store_task_id = normalize_store_task_id(input.task_id)?;
    let clock = SystemMonotonicClock::new();
    let ttl =
        Duration::from_secs(store.config().security().approval_ttl_secs());
    store
        .with_short_write_tx(|tx| {
            tx.issue_approval_ticket(
                ticket_id.clone(),
                store_task_id.clone(),
                input.tool_name,
                reversibility,
                &clock,
                ttl,
            )?;
            Ok(())
        })
        .map_err(|err| format!("failed to persist approval ticket: {err}"))?;

    let now = now_ms();
    Ok(PendingCard::ScopeConfirm {
        card_id: next_scope_card_id(now),
        created_at_ms: now,
        ticket_id: ticket_id.as_str().to_owned(),
        task_id: store_task_id.as_str().to_owned(),
        tool_name: input.tool_name.to_owned(),
        root_dir: input.root.display().to_string(),
        summary: input.summary,
        reversibility,
        targets: vec![target],
        is_frozen_inventory: true,
        args_hash: input.args_hash,
        allowed_write_targets: input.allowed_write_targets,
    })
}

/// Atomically consumes a monotonic-TTL approval ticket in SQLite, failing
/// closed on expiration, process restart (`BootId` change), or replay.
pub(in crate::handle) fn consume_scope_ticket(
    state: &HostState,
    ticket_id: &str,
) -> Result<(), &'static str> {
    let tid = TicketId::new(ticket_id)
        .map_err(|_| "approval ticket identifier invalid")?;
    let store = state
        .work_pool
        .runtime_store()
        .map_err(|_| "runtime store unavailable")?;
    let clock = SystemMonotonicClock::new();
    match store.consume_approval_ticket(&tid, &clock) {
        Ok(_) => Ok(()),
        Err(StoreError::TicketExpired { .. }) => {
            Err("monotonic approval ticket expired")
        }
        Err(StoreError::TicketInvalidatedByRestart { .. }) => {
            Err("approval ticket invalidated across restart")
        }
        Err(_) => Err("approval ticket already consumed or not found"),
    }
}

/// Best-effort single-use burn on drift or explicit user cancellation so a
/// cancelled/drifted ticket can never be replayed.
pub(in crate::handle) fn burn_scope_ticket(state: &HostState, ticket_id: &str) {
    let _ = consume_scope_ticket(state, ticket_id);
}
