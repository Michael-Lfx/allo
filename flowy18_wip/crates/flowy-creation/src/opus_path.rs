//! Path rules for an opus folder.
//!
//! Machine state stays in the app-data catalog. A `.flowy` directory inside
//! the user's opus folder is rejected so cloud-synced project trees do not
//! pick up a database.

use std::path::Path;

#[must_use]
pub fn is_forbidden_opus_sidecar(path: &Path) -> bool {
    path.components()
        .any(|component| component.as_os_str() == ".flowy")
}
