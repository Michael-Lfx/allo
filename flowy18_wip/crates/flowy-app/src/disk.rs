use flowy_core::fs;
use std::io;
use std::path::{Path, PathBuf};

pub fn commit(path: &Path, bytes: &[u8]) -> io::Result<()> {
    flowy_core::persistence::atomic_write(path, bytes)
}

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

#[must_use]
pub fn fnv1a_hex16(input: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in input.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Picks a collision-free sibling path for quarantining a corrupt JSON store.
#[must_use]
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

/// Returns `true` if `path` is a symlink/Windows reparse point or cannot be
/// inspected (fail-closed on non-`NotFound` metadata errors).
#[must_use]
pub fn path_is_link_or_reparse(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            meta.file_type().is_symlink()
                || flowy_agent::is_windows_reparse_point(&meta)
        }
        Err(error) => error.kind() != io::ErrorKind::NotFound,
    }
}

#[cfg(test)]
mod tests {
    use super::commit;
    use std::fs;

    #[test]
    fn commit_replaces_an_existing_file() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        let dir = std::env::temp_dir().join(format!("flowy-disk-{nanos}"));
        let _ = fs::remove_dir_all(&dir);
        let path = dir.join("state.json");
        commit(&path, b"{\"first\":1}").unwrap();
        commit(&path, b"{\"second\":2}").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"{\"second\":2}");
        let _ = fs::remove_dir_all(dir);
    }
}
