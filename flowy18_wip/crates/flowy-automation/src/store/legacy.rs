use super::{Path, StoreError};

pub fn migrate_legacy_store(_automation_dir: &Path) -> Result<bool, StoreError> {
    Ok(false)
}
