//! Session vs film artifact roots. 1.7.7 stores cameo/references at the
//! session root and plan/render files under `{session}/{workflow}/`.

use std::path::{Path, PathBuf};

use crate::domain::WorkflowKind;

const ARTIFACT_ROOTS: &[&str] = &["idea2video", "script2video", "novel2video"];

/// Session root that owns `references/` (parent of the workflow folder).
#[must_use]
pub fn session_root(working: &Path) -> PathBuf {
    if is_artifact_root(working) {
        working
            .parent()
            .map_or_else(|| working.to_path_buf(), Path::to_path_buf)
    } else {
        working.to_path_buf()
    }
}

/// Film artifact root. New sessions already point `working_dir` here.
#[must_use]
pub fn film_root(working: &Path, workflow: WorkflowKind) -> PathBuf {
    if is_artifact_root(working) {
        return working.to_path_buf();
    }
    let nested = working.join(workflow.as_str());
    if flowy_core::fs::is_dir(&nested) {
        nested
    } else {
        working.to_path_buf()
    }
}

#[must_use]
pub fn is_artifact_root(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| ARTIFACT_ROOTS.contains(&name))
}
