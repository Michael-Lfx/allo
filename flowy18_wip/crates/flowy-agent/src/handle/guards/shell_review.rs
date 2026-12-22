//! Summarize only complete, fixed-form listings of user-named directories.
//! Never forward shell source, arbitrary literals or the working directory.
use std::path::Path;

pub(in crate::handle) fn inspection(
    tool: &str,
    command: &str,
    cwd: &Path,
    user: &str,
) -> Option<String> {
    if command.len() > 8192 {
        return None;
    }
    let (paths, separator) = match tool {
        "powershell" => (
            command
                .strip_prefix("foreach ($p in @('")?
                .strip_suffix("')) { Get-ChildItem -LiteralPath $p }")?,
            "','",
        ),
        "bash" => (
            command
                .strip_prefix("for p in ")?
                .strip_suffix(r#"; do ls -- "$p"; done"#)?,
            " ",
        ),
        _ => return None,
    };
    let mut positions = Vec::new();
    for path in paths.split(separator) {
        if positions.len() >= 32
            || !path
                .chars()
                .all(|c| c.is_alphanumeric() || "/\\:._-".contains(c))
            || (tool == "bash" && path.contains(['\\', ':']))
            || !Path::new(path).is_absolute()
            || path.starts_with("//")
            || path.starts_with(r"\\")
            || path
                .split(['/', '\\'])
                .any(|part| matches!(part, "." | ".."))
            || path.get(2..).is_some_and(|tail| tail.contains(':'))
        {
            return None;
        }
        let position = user.split_whitespace().position(|word| word == path)?;
        crate::local_path::resolve_safe_local_dir(Path::new(path))?;
        positions.push(position);
    }
    let binding = serde_json::json!([tool, command, cwd.to_str()?]);
    Some(serde_json::json!({
        "shell": tool,
        "directory_word_indices": positions,
        "request_id": crate::delivery::hash_bytes(binding.to_string().as_bytes()),
    }).to_string())
}

#[cfg(test)]
pub(in crate::handle) fn listing_test_dir() -> std::path::PathBuf {
    // The positive case needs a real directory that is a single shell word.
    // Windows TEMP may contain an 8.3 alias (RUNNER~1) or whitespace.
    #[cfg(windows)]
    let dir = std::path::PathBuf::from(std::env::var_os("SystemRoot").unwrap());
    #[cfg(not(windows))]
    let dir = std::path::PathBuf::from("/usr");
    assert!(dir.is_absolute() && flowy_core::fs::is_dir(&dir));
    dir
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsupported_directory_names_are_rejected() {
        let parent = tempfile::tempdir().unwrap();
        for name in ["RUNNER~1", "runner name"] {
            let dir = parent.path().join(name);
            std::fs::create_dir(&dir).unwrap();
            let path = crate::local_path::strip_verbatim_prefix(&dir);
            let path = path.to_str().unwrap();
            let cmd = format!(
                "foreach ($p in @('{path}')) {{ Get-ChildItem -LiteralPath $p }}"
            );
            assert!(
                inspection(
                    "powershell",
                    &cmd,
                    parent.path(),
                    &format!("List {path}")
                )
                .is_none()
            );
        }
    }

    #[test]
    fn only_bound_directory_listings_get_a_redacted_summary() {
        let path = listing_test_dir();
        let path = path.to_str().unwrap();
        let user = format!("List {path}");
        let cmd = format!(
            "foreach ($p in @('{path}')) {{ Get-ChildItem -LiteralPath $p }}"
        );
        let inspect = |command: &str, user: &str| {
            inspection("powershell", command, Path::new("private_cwd"), user)
        };
        let summary = inspect(&cmd, &user).unwrap();
        assert!(!summary.contains("private_cwd"));
        assert!(!summary.contains("Get-ChildItem"));
        assert!(!summary.contains(path.rsplit(['/', '\\']).next().unwrap()));
        let value: serde_json::Value = serde_json::from_str(&summary).unwrap();
        assert_eq!(value["directory_word_indices"], serde_json::json!([1]));
        assert_ne!(
            Some(summary),
            inspection("powershell", &cmd, Path::new("other"), &user)
        );
        assert!(inspect(&cmd, "List files").is_none());
        assert!(
            inspect(&format!("{cmd}; Write-Output 'private'"), &user).is_none()
        );
        assert!(
            inspect(&cmd.replace("$p }", "$p -Recurse }"), &user).is_none()
        );
        assert!(
            inspection(
                "bash",
                "for f in *.csv; do wc -l $f; done",
                Path::new(path),
                &user
            )
            .is_none()
        );
    }
}
