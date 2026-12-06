//! Shared test-only temp-path helpers for `flowy-library`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Returns a collision-free temporary directory path under `std::env::temp_dir()`.
///
/// Any leading `flowy-library-` / `flowy_library_` / `flowy-` / `flowy_` prefix
/// on `tag` is stripped so callers never produce doubled
/// `flowy-library-flowy-library-*` directory names. The directory itself is not
/// created so tests can choose whether to rely on lazy creation or pre-populate
/// fixtures via `create_dir_all`.
pub fn temp_test_path(tag: &str) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    let normalized = tag
        .strip_prefix("flowy-library-")
        .or_else(|| tag.strip_prefix("flowy_library_"))
        .or_else(|| tag.strip_prefix("flowy-"))
        .or_else(|| tag.strip_prefix("flowy_"))
        .unwrap_or(tag);
    std::env::temp_dir().join(format!(
        "flowy-library-{normalized}-{}-{stamp}-{seq}",
        std::process::id(),
    ))
}

#[cfg(test)]
mod tests {
    use super::temp_test_path;

    #[test]
    fn temp_test_path_normalizes_duplicate_prefixes_and_is_unique() {
        let paths = [
            temp_test_path("flowy-library-sample"),
            temp_test_path("flowy_library_sample"),
            temp_test_path("flowy-sample"),
            temp_test_path("flowy_sample"),
            temp_test_path("sample"),
        ];
        for path in &paths {
            let name = path.file_name().and_then(|n| n.to_str()).unwrap();
            assert!(name.starts_with("flowy-library-sample-"), "got {name}");
            assert!(
                !name.starts_with("flowy-library-flowy"),
                "doubled prefix leaked: {name}"
            );
        }
        let unique: std::collections::HashSet<_> = paths.iter().collect();
        assert_eq!(unique.len(), paths.len());
    }
}
