//! Where an opus tool is allowed to read or write.

use std::path::{Component, Path, PathBuf};

use flowy_agent_core::SessionOrigin;
use flowy_creation::is_forbidden_opus_sidecar;

pub const fn is_project(origin: &SessionOrigin) -> bool {
    matches!(origin, SessionOrigin::Project { .. })
}

pub fn lands_in_sandbox(cwd: Option<&Path>, parent: &Path) -> bool {
    cwd.is_some_and(|cwd| is_inside(cwd, parent))
}

pub fn relative_inside(root: &Path, relative: &str) -> Option<PathBuf> {
    if relative.is_empty() || Path::new(relative).is_absolute() {
        return None;
    }
    let unsafe_part = relative.split(['/', '\\']).any(|part| {
        part.is_empty() || part == "." || part == ".." || part == ".flowy"
    });
    if unsafe_part {
        return None;
    }
    let joined = root.join(relative);
    if is_forbidden_opus_sidecar(&joined) || !is_inside(root, &joined) {
        None
    } else {
        Some(joined)
    }
}

pub fn is_inside(root: &Path, child: &Path) -> bool {
    let root = components(root);
    let child = components(child);
    child.starts_with(&root)
}

fn components(path: &Path) -> Vec<String> {
    let mut parts = Vec::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop();
            }
            Component::Normal(part) => parts.push(fold(part.to_string_lossy())),
            Component::Prefix(prefix) => {
                parts.push(fold(prefix.as_os_str().to_string_lossy()));
            }
            Component::RootDir => parts.push(String::from("/")),
        }
    }
    parts
}

fn fold(part: std::borrow::Cow<'_, str>) -> String {
    if cfg!(windows) {
        part.to_lowercase()
    } else {
        part.into_owned()
    }
}
