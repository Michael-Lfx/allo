//! Changed files are hints for the existing verifier, never delivery receipts.
use flowy_agent_core::ToolExecutionResult;
use flowy_core::fs;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::SystemTime,
};
type Files = BTreeMap<PathBuf, (u64, SystemTime)>;
pub(super) struct Snapshot {
    roots: Vec<PathBuf>,
    before: Files,
}
fn scan(roots: &[PathBuf]) -> Files {
    let mut files = Files::new();
    let mut remaining = 2048usize;
    let mut queue = roots.to_vec();
    while let Some(dir) = queue.pop() {
        if flowy_core::persistence::ensure_no_symlink_components(&dir).is_err()
        {
            continue;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            if remaining == 0 {
                return files;
            }
            remaining -= 1;
            let path = entry.path();
            let Ok(meta) = fs::symlink_metadata(&path) else {
                continue;
            };
            if fs::is_unsafe_link_metadata(&path, &meta) {
                continue;
            }
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with(['.', '~']) {
                continue;
            }
            if meta.is_dir() {
                if !matches!(
                    name.as_ref(),
                    "node_modules"
                        | "__pycache__"
                        | "target"
                        | "scripts"
                        | "temp"
                        | "venv"
                ) {
                    queue.push(path);
                }
            } else if meta.is_file()
                && meta.len() != 0
                && let Ok(time) = meta.modified()
                && let Some(ext) = path.extension()
                && !matches!(
                    ext.to_string_lossy().to_ascii_lowercase().as_str(),
                    "py" | "ps1"
                        | "js"
                        | "mjs"
                        | "cjs"
                        | "pyc"
                        | "tmp"
                        | "exe"
                        | "dll"
                        | "log"
                )
            {
                files.insert(path, (meta.len(), time));
            }
        }
    }
    files
}
impl Snapshot {
    pub(super) fn new(
        cwd: &Path,
        output: Option<&Path>,
        enabled: bool,
    ) -> Self {
        let mut roots = Vec::new();
        if enabled {
            roots.push(cwd.to_owned());
            if let Some(out) = output
                && out != cwd
            {
                roots.push(out.to_owned());
            }
        }
        Self {
            before: scan(&roots),
            roots,
        }
    }
    pub(super) fn annotate(&self, result: &mut ToolExecutionResult) {
        let changed: Vec<_> = scan(&self.roots)
            .into_iter()
            .filter(|(path, stamp)| {
                self.before.get(path) != Some(stamp)
                    && fs::open_regular_reader(path).is_ok()
            })
            .take(32)
            .map(|(path, _)| path)
            .collect();
        if let ToolExecutionResult::Success { value, .. } = result {
            value["changed_files"] = serde_json::json!(changed);
            *result = ToolExecutionResult::success_value(value.take());
        }
    }
}
