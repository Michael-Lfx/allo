//! Shared test-only temporary-path helpers for `flowy-studio-ports`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Returns a collision-free temporary directory path under `std::env::temp_dir()`.
///
/// Any leading `flowy-studio-ports-` / `flowy_studio_ports_` / `flowy-studio-`
/// / `flowy_studio_` / `flowy-` / `flowy_` prefix on `tag` is stripped so
/// callers never produce doubled prefix directory names. The directory itself
/// is not created so tests can choose whether to rely on lazy creation or
/// pre-populate fixtures via `create_dir_all`.
pub fn temp_test_path(tag: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    let normalized = tag
        .strip_prefix("flowy-studio-ports-")
        .or_else(|| tag.strip_prefix("flowy_studio_ports_"))
        .or_else(|| tag.strip_prefix("flowy-studio-"))
        .or_else(|| tag.strip_prefix("flowy_studio_"))
        .or_else(|| tag.strip_prefix("flowy-"))
        .or_else(|| tag.strip_prefix("flowy_"))
        .unwrap_or(tag);
    std::env::temp_dir().join(format!(
        "flowy-studio-ports-{normalized}-{}-{stamp}-{seq}",
        std::process::id(),
    ))
}

#[cfg(test)]
mod tests {
    use super::temp_test_path;

    #[test]
    fn temp_test_path_normalizes_duplicate_prefixes_and_is_unique() {
        let paths = [
            temp_test_path("flowy-studio-ports-sample"),
            temp_test_path("flowy_studio_ports_sample"),
            temp_test_path("flowy-studio-sample"),
            temp_test_path("flowy_studio_sample"),
            temp_test_path("flowy-sample"),
            temp_test_path("flowy_sample"),
            temp_test_path("sample"),
        ];
        for path in &paths {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap();
            assert!(
                name.starts_with("flowy-studio-ports-sample-"),
                "got {name}"
            );
            assert!(
                !name.starts_with("flowy-studio-ports-flowy"),
                "doubled prefix leaked: {name}"
            );
        }
        let unique: std::collections::HashSet<_> = paths.iter().collect();
        assert_eq!(unique.len(), paths.len());
    }
}
