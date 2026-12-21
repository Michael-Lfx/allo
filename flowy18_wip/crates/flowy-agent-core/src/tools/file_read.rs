//! Built-in `read_file` tool with byte/line caps, byte-stable truncation, and
//! sensitive credential path blocking.

use std::path::Path;
use std::sync::Arc;

use flowy_core::persistence::ensure_no_symlink_components;
use serde::Deserialize;
use serde_json::json;
use tokio::io::{AsyncBufReadExt, BufReader};

use crate::tools::builtin::{
    has_reserved_device_component, is_windows_reparse_point, resolve_tool_path,
};
use crate::tools::registry::ToolDefinition;
use crate::types::{ToolCallArgs, ToolExecutionResult, ToolRunContext};

/// Maximum file bytes returned by `read_file` or scanned by `grep`.
pub(super) const MAX_READ_FILE_BYTES: u64 = 2 * 1024 * 1024;
/// Maximum lines returned by a single `read_file` call.
pub(super) const MAX_READ_FILE_LINES: usize = 2_000;

const READ_TRUNCATION_SUFFIX: &str =
    "\n...[truncated: file exceeds 2 MiB host read limit]";
const READ_LINE_TRUNCATION_SUFFIX: &str =
    "\n...[truncated: file exceeds 2000 line host read limit]";

const SENSITIVE_CREDENTIAL_MARKERS: &[(&str, &str)] = &[
    ("/.ssh", "SSH key store"),
    ("/.aws", "AWS credential store"),
    ("/.gnupg", "GPG keyring"),
    ("/.kube/config", "Kubernetes kubeconfig"),
    ("/.docker/config.json", "Docker credentials config"),
    ("/.npmrc", "npm auth config"),
    ("/.pypirc", "PyPI credentials config"),
    ("/.git-credentials", "Git credentials store"),
    ("/.config/gh", "GitHub CLI auth store"),
    ("/.cargo/credentials", "Cargo registry credentials"),
    ("/.cargo/credentials.toml", "Cargo registry credentials"),
    ("/.gitconfig", "Git user config"),
    ("/.netrc", "netrc credentials file"),
    ("/.pgpass", "PostgreSQL password file"),
    ("/.my.cnf", "MySQL client config"),
    ("/flowy/flowy/data/auth", "Flowy account auth store"),
    ("/flowystudio/data/auth", "Flowy account auth store"),
    (
        "/flowystudio.1.8.preview/data/auth",
        "Flowy account auth store",
    ),
    (
        "/library/application support/com.flowy.flowy/auth",
        "macOS Flowy account auth store",
    ),
    (
        "/library/application support/flowy/auth",
        "macOS Flowy account auth store",
    ),
    (
        "/library/application support/flowy/data/auth",
        "macOS Flowy account auth store",
    ),
    ("/.local/share/flowy/auth", "Linux Flowy account auth store"),
    ("/.config/flowy/auth", "Linux Flowy config/auth store"),
    ("/etc/shadow", "Unix shadow password file"),
    ("/etc/sudoers", "Unix sudoers policy"),
    (
        "/windows/system32/config",
        "Windows SAM/SYSTEM registry hive",
    ),
];

/// Returns a descriptive reason if `raw_or_path` targets a host credential store.
#[must_use]
pub fn sensitive_credential_path_reason(
    raw: &str,
    resolved: &Path,
) -> Option<&'static str> {
    let mut candidates =
        vec![raw.to_owned(), resolved.to_string_lossy().into_owned()];
    if let Ok(canon) = flowy_core::fs::canonicalize(resolved) {
        candidates.push(canon.to_string_lossy().into_owned());
    } else if let (Some(parent), Some(name)) =
        (resolved.parent(), resolved.file_name())
        && let Ok(canon_parent) = flowy_core::fs::canonicalize(parent)
    {
        candidates.push(canon_parent.join(name).to_string_lossy().into_owned());
    }
    for candidate in &candidates {
        let normalized = lexical_clean_slash_path(candidate);
        for &(marker, reason) in SENSITIVE_CREDENTIAL_MARKERS {
            let mut offset = 0_usize;
            while let Some(pos) = normalized[offset..].find(marker) {
                let end = offset + pos + marker.len();
                if end == normalized.len() || normalized.as_bytes()[end] == b'/'
                {
                    return Some(reason);
                }
                offset += pos + 1;
            }
        }
    }
    None
}

fn lexical_clean_slash_path(raw: &str) -> String {
    let slash = raw.replace('\\', "/");
    let trimmed = slash.strip_prefix("~/").unwrap_or(&slash);
    let mut stack: Vec<String> = Vec::new();
    for seg in trimmed.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                let keep_drive = stack.len() == 1
                    && stack[0].len() == 2
                    && stack[0].ends_with(':');
                if !keep_drive {
                    let _ = stack.pop();
                }
            }
            other => {
                let cleaned = other
                    .to_ascii_lowercase()
                    .trim_end_matches(['.', ' '])
                    .to_owned();
                if !cleaned.is_empty() {
                    stack.push(cleaned);
                }
            }
        }
    }
    format!("/{}", stack.join("/"))
}

#[derive(Deserialize)]
struct ReadArgs {
    path: String,
    #[serde(default)]
    offset_line: Option<usize>,
    #[serde(default)]
    max_lines: Option<usize>,
}

struct SlicedRead {
    content: String,
    returned_lines: usize,
    has_more: bool,
    byte_capped: bool,
    line_capped: bool,
}

async fn read_file_slice(
    file: tokio::fs::File,
    start_line: usize,
    max_lines: usize,
    max_bytes: usize,
    append_line_cap_notice: bool,
) -> Result<SlicedRead, String> {
    let mut reader = BufReader::with_capacity(64 * 1024, file);
    let mut skip_remaining = start_line.saturating_sub(1);
    while skip_remaining > 0 {
        let chunk = reader.fill_buf().await.map_err(|err| err.to_string())?;
        if chunk.is_empty() {
            return Ok(SlicedRead {
                content: String::new(),
                returned_lines: 0,
                has_more: false,
                byte_capped: false,
                line_capped: false,
            });
        }
        let mut consumed = chunk.len();
        for (idx, &byte) in chunk.iter().enumerate() {
            if byte == b'\n' {
                skip_remaining -= 1;
                if skip_remaining == 0 {
                    consumed = idx + 1;
                    break;
                }
            }
        }
        reader.consume(consumed);
    }

    let cap = max_bytes.saturating_add(1);
    let mut buf = Vec::new();
    let mut completed_lines = 0_usize;
    let mut byte_capped = false;
    let mut hit_line_limit = false;

    loop {
        if completed_lines >= max_lines {
            hit_line_limit = true;
            break;
        }
        if buf.len() >= cap {
            byte_capped = true;
            break;
        }
        let chunk = reader.fill_buf().await.map_err(|err| err.to_string())?;
        if chunk.is_empty() {
            break;
        }
        let take_limit = chunk.len().min(cap - buf.len());
        let mut consumed = take_limit;
        for (idx, &byte) in chunk[..take_limit].iter().enumerate() {
            if byte == b'\n' {
                completed_lines += 1;
                if completed_lines >= max_lines {
                    consumed = idx + 1;
                    hit_line_limit = true;
                    break;
                }
            }
        }
        buf.extend_from_slice(&chunk[..consumed]);
        reader.consume(consumed);
        if buf.len() >= cap {
            byte_capped = true;
            break;
        }
        if hit_line_limit {
            break;
        }
    }

    let has_more = if byte_capped {
        true
    } else if hit_line_limit {
        !reader
            .fill_buf()
            .await
            .map_err(|err| err.to_string())?
            .is_empty()
    } else {
        false
    };

    if byte_capped {
        buf.truncate(max_bytes);
    }
    if let Err(err) = std::str::from_utf8(&buf) {
        if byte_capped && err.error_len().is_none() {
            buf.truncate(err.valid_up_to());
        } else {
            return Err(err.to_string());
        }
    }

    let mut content = String::from_utf8(buf).map_err(|err| err.to_string())?;
    let returned_lines = content.lines().count();
    let line_capped = !byte_capped && hit_line_limit && has_more;
    if byte_capped {
        content.push_str(READ_TRUNCATION_SUFFIX);
    } else if line_capped && append_line_cap_notice {
        content.push_str(READ_LINE_TRUNCATION_SUFFIX);
    }

    Ok(SlicedRead {
        content,
        returned_lines,
        has_more,
        byte_capped,
        line_capped,
    })
}

pub(super) fn read_file_tool() -> Arc<ToolDefinition> {
    let parameters = json!({
        "type": "object",
        "properties": {
            "path": { "type": "string", "description": "Path to a regular file. Use glob for directory listings." },
            "offset_line": {
                "type": "integer",
                "minimum": 1,
                "description": "Optional 1-based line number to start reading from."
            },
            "max_lines": {
                "type": "integer",
                "minimum": 1,
                "description": "Optional maximum number of lines to return from offset_line (capped at 2000)."
            }
        },
        "required": ["path"]
    });
    Arc::new(
        ToolDefinition::new(
            "read_file",
            "Read a text file (up to 2000 lines / 2 MiB) or a 1-based line slice via offset_line and max_lines. To list a directory, use glob with the directory as path and '*' as pattern.",
            parameters,
            |args: ToolCallArgs, run_ctx: ToolRunContext| {
                Box::pin(async move { execute_read_file(args, run_ctx).await })
            },
        )
        .with_read_only(true),
    )
}

async fn execute_read_file(
    args: ToolCallArgs,
    run_ctx: ToolRunContext,
) -> ToolExecutionResult {
    let parsed: ReadArgs = match serde_json::from_value(args.arguments) {
        Ok(parsed) => parsed,
        Err(err) => {
            return ToolExecutionResult::error("INVALID_ARGS", err.to_string());
        }
    };
    if parsed.offset_line == Some(0) || parsed.max_lines == Some(0) {
        return ToolExecutionResult::error(
            "INVALID_ARGS",
            "offset_line and max_lines must be >= 1",
        );
    }
    let path = resolve_tool_path(&run_ctx, &parsed.path);
    if has_reserved_device_component(&path) {
        return ToolExecutionResult::error(
            "INVALID_PATH",
            format!("reserved device path refused: {}", path.display()),
        );
    }
    if let Some(reason) = sensitive_credential_path_reason(&parsed.path, &path)
    {
        return ToolExecutionResult::error(
            "SENSITIVE_PATH_BLOCKED",
            format!(
                "refusing to read sensitive credential path ({reason}): {}",
                path.display()
            ),
        );
    }
    if let Err(err) = ensure_no_symlink_components(&path) {
        return ToolExecutionResult::error(
            "READ_FAILED",
            format!("refusing symlink component for {}: {err}", path.display()),
        );
    }
    let open_path = path.clone();
    let std_file = match tokio::task::spawn_blocking(move || {
        match flowy_core::fs::symlink_metadata(&open_path) {
            Ok(meta) if meta.is_dir() && !is_windows_reparse_point(&meta) => {
                Err(format!(
                    "path is a directory: {}. Use glob with this path and pattern '*' to list its contents.",
                    open_path.display()
                ))
            }
            Ok(meta)
                if !meta.is_file()
                    || meta.file_type().is_symlink()
                    || is_windows_reparse_point(&meta) =>
            {
                Err(format!("not a regular file: {}", open_path.display()))
            }
            Err(err) => {
                Err(format!("cannot read {}: {err}", open_path.display()))
            }
            Ok(_) => flowy_core::fs::open(&open_path).map_err(|err| {
                format!("cannot read {}: {err}", open_path.display())
            }),
        }
    })
    .await
    {
        Ok(Ok(file)) => file,
        Ok(Err(message)) => {
            return ToolExecutionResult::error("READ_FAILED", message);
        }
        Err(err) => {
            return ToolExecutionResult::error(
                "READ_FAILED",
                format!("cannot read {}: {err}", path.display()),
            );
        }
    };
    let file = tokio::fs::File::from_std(std_file);

    let max_bytes = usize::try_from(MAX_READ_FILE_BYTES).unwrap_or(usize::MAX);
    let sliced_mode =
        parsed.offset_line.is_some() || parsed.max_lines.is_some();
    let start_line = parsed.offset_line.unwrap_or(1);
    let effective_lines = parsed
        .max_lines
        .map_or(MAX_READ_FILE_LINES, |n| n.min(MAX_READ_FILE_LINES));
    let append_line_notice = !sliced_mode
        || parsed.max_lines.is_none_or(|n| n > MAX_READ_FILE_LINES);

    let sliced = match read_file_slice(
        file,
        start_line,
        effective_lines,
        max_bytes,
        append_line_notice,
    )
    .await
    {
        Ok(sliced) => sliced,
        Err(err) => {
            return ToolExecutionResult::error(
                "READ_FAILED",
                format!("cannot read {}: {err}", path.display()),
            );
        }
    };

    if sliced_mode {
        let next_offset_line = sliced
            .has_more
            .then(|| start_line.saturating_add(sliced.returned_lines));
        let mut value = json!({
            "path": path.display().to_string(),
            "content": &sliced.content,
            "offset_line": start_line,
            "returned_lines": sliced.returned_lines,
            "has_more": sliced.has_more,
            "next_offset_line": next_offset_line,
            "truncated": sliced.has_more || sliced.byte_capped,
        });
        if let Some(obj) = value.as_object_mut() {
            if sliced.byte_capped {
                obj.insert("max_bytes".to_owned(), json!(MAX_READ_FILE_BYTES));
            } else if sliced.line_capped && append_line_notice {
                obj.insert("max_lines".to_owned(), json!(MAX_READ_FILE_LINES));
            }
        }
        return ToolExecutionResult::success_text(sliced.content, value);
    }

    let truncated = sliced.byte_capped || sliced.line_capped;
    let mut value = json!({
        "path": path.display().to_string(),
        "content": &sliced.content,
        "truncated": truncated,
    });
    if let Some(obj) = value.as_object_mut() {
        if sliced.byte_capped {
            obj.insert("max_bytes".to_owned(), json!(MAX_READ_FILE_BYTES));
        } else if sliced.line_capped {
            obj.insert("max_lines".to_owned(), json!(MAX_READ_FILE_LINES));
        }
    }
    ToolExecutionResult::success_text(sliced.content, value)
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use serde_json::json;

    use crate::tools::{ToolRegistry, register_builtin_tools};
    use crate::types::{CancelToken, ToolExecutionResult, ToolRunContext};

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let p = std::env::temp_dir()
                .join(format!("flowy-read-{tag}-{}-{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&p);
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
        async fn read(&self, args: serde_json::Value) -> ToolExecutionResult {
            let reg = ToolRegistry::new();
            register_builtin_tools(&reg);
            let ctx = ToolRunContext {
                project_session_id: None,
                signal: CancelToken::new(),
                agent_id: Some("agent-1".into()),
                cwd: Some(self.0.display().to_string()),
                todos: None,
                submission_id: None,
                session_origin: crate::session::SessionOrigin::Unknown,
                output_root: None,
                artifact_delivery_available: false,
            };
            reg.execute("c".into(), "read_file".into(), args, ctx).await
        }
        async fn ok(&self, args: serde_json::Value) -> serde_json::Value {
            match self.read(args).await {
                ToolExecutionResult::Success { value, .. } => value,
                ToolExecutionResult::Error { code, message, .. } => {
                    panic!("{code}: {message}")
                }
            }
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test]
    async fn read_file_truncates_files_above_two_mib_cap() {
        let dir = TempDir::new("cap-2mib");
        let big = dir.0.join("huge.log");
        let payload = "a".repeat((super::MAX_READ_FILE_BYTES as usize) + 4096);
        std::fs::write(&big, &payload).unwrap();

        let v = dir.ok(json!({ "path": big.display().to_string() })).await;
        let text = v["content"].as_str().unwrap();
        assert!(text.ends_with(super::READ_TRUNCATION_SUFFIX));
        assert!(text.len() < payload.len());
        assert_eq!(v["truncated"], true);
        assert_eq!(v["max_bytes"], super::MAX_READ_FILE_BYTES);
        let banned = [
            "offset_line",
            "returned_lines",
            "has_more",
            "next_offset_line",
        ];
        assert!(banned.iter().all(|f| v.get(*f).is_none()));
    }

    #[tokio::test]
    async fn read_file_enforces_2000_line_cap_and_blocks_sensitive_paths() {
        let dir = TempDir::new("cap-lines");
        let long = dir.0.join("many.txt");
        use std::fmt::Write as _;
        let mut body = String::new();
        for i in 1..=2_250 {
            let _ = writeln!(body, "row-{i}");
        }
        std::fs::write(&long, &body).unwrap();

        let v = dir.ok(json!({ "path": long.display().to_string() })).await;
        assert_eq!(v["truncated"], true);
        assert_eq!(v["max_lines"], super::MAX_READ_FILE_LINES);
        let text = v["content"].as_str().unwrap();
        assert!(text.ends_with(super::READ_LINE_TRUNCATION_SUFFIX));
        assert!(text.contains("row-2000\n") && !text.contains("row-2001\n"));

        let key = dir.0.join(".ssh").join("id_rsa");
        std::fs::create_dir_all(key.parent().unwrap()).unwrap();
        std::fs::write(&key, "PRIVATE KEY").unwrap();
        let blocked =
            dir.read(json!({ "path": key.display().to_string() })).await;
        assert!(
            matches!(blocked, ToolExecutionResult::Error { ref code, .. } if code == "SENSITIVE_PATH_BLOCKED")
        );

        for bypass in [
            "/roaming/FlowyStudio/data/auth/session.json",
            "/local/FlowyStudio.1.8.Preview/data/auth/session.json",
            "/.kube/./config",
            "/etc//shadow",
            "/etc/ssl/../shadow",
            r"C:\Users\alice\.ssh.\id_rsa",
            r"C:\Users\alice\.aws /credentials",
        ] {
            assert!(
                super::sensitive_credential_path_reason(
                    bypass,
                    std::path::Path::new(bypass)
                )
                .is_some(),
                "expected sensitive path block for {bypass}"
            );
        }
    }

    #[tokio::test]
    async fn read_file_slice_caps_giant_single_line_without_oom() {
        let dir = TempDir::new("giant-line");
        let file = dir.0.join("giant.txt");
        let payload = format!("x{}", "🚀".repeat(524_295));
        assert!(payload.len() > super::MAX_READ_FILE_BYTES as usize);
        std::fs::write(&file, &payload).unwrap();

        let v = dir.ok(json!({ "path": file.display().to_string(), "offset_line": 1, "max_lines": 10 })).await;
        assert_eq!(v["offset_line"], 1);
        assert_eq!(v["returned_lines"], 1);
        assert_eq!(v["has_more"], true);
        assert_eq!(v["truncated"], true);
        assert_eq!(v["next_offset_line"], 2);
        assert_eq!(v["max_bytes"], super::MAX_READ_FILE_BYTES);
        let cap = super::MAX_READ_FILE_BYTES as usize;
        let pfx = v["content"]
            .as_str()
            .unwrap()
            .strip_suffix(super::READ_TRUNCATION_SUFFIX)
            .unwrap();
        assert!(
            pfx.len() <= cap && pfx.len() >= cap - 3 && pfx.starts_with("x🚀")
        );

        let two = dir.0.join("two-lines-giant.txt");
        let mut f = std::fs::File::create(&two).unwrap();
        for _ in 0..48 {
            f.write_all(&vec![b'a'; 64 * 1024]).unwrap();
        }
        f.write_all(b"\nline-after-giant\n").unwrap();
        drop(f);
        let l2 = dir.ok(json!({ "path": two.display().to_string(), "offset_line": 2, "max_lines": 1 })).await;
        assert_eq!(l2["content"], "line-after-giant\n");
        assert_eq!(l2["offset_line"], 2);
        assert_eq!(l2["returned_lines"], 1);
        assert_eq!(l2["has_more"], false);
        assert_eq!(l2["truncated"], false);
        assert!(l2["next_offset_line"].is_null());
    }

    #[tokio::test]
    async fn read_file_slice_rejects_invalid_utf8_binary() {
        let dir = TempDir::new("invalid-utf8");
        let big = (super::MAX_READ_FILE_BYTES as usize) + 64;
        for (name, extra) in [("small.bin", 0_usize), ("large.bin", big)] {
            let mut bytes = vec![0xff_u8, 0xfe, 0x00, 0x01];
            if extra > 0 {
                bytes.resize(extra, b'a');
            }
            let p = dir.0.join(name);
            std::fs::write(&p, &bytes).unwrap();
            let res = dir.read(json!({ "path": p.display().to_string(), "offset_line": 1, "max_lines": 1 })).await;
            assert!(
                matches!(res, ToolExecutionResult::Error { ref code, .. } if code == "READ_FAILED")
            );
        }
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn read_file_rejects_windows_ancestor_ntfs_junction() {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;

        let dir = TempDir::new("ntfs-junc");
        let outside = TempDir::new("ntfs-junc-outside");
        let target_sub = outside.0.join("sub");
        std::fs::create_dir_all(&target_sub).unwrap();
        std::fs::write(target_sub.join("secret.txt"), "top-secret").unwrap();

        let real_sub = dir.0.join("real").join("sub");
        std::fs::create_dir_all(&real_sub).unwrap();
        std::fs::write(real_sub.join("ok.txt"), "safe-content").unwrap();

        let junc = dir.0.join("junc");
        let status = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&junc)
            .arg(&outside.0)
            .creation_flags(CREATE_NO_WINDOW)
            .status()
            .expect("invoke mklink /J");
        assert!(status.success(), "mklink /J must succeed");

        // Positive: normal relative path succeeds.
        let ok = dir.ok(json!({ "path": "real/sub/ok.txt" })).await;
        assert_eq!(ok["content"], "safe-content");

        // Hostile: reading through an ancestor NTFS junction fails closed.
        let blocked = dir.read(json!({ "path": "junc/sub/secret.txt" })).await;
        assert!(
            matches!(blocked, ToolExecutionResult::Error { ref code, .. } if code == "READ_FAILED"),
            "expected READ_FAILED through ancestor junction, got {blocked:?}"
        );

        let _ = std::fs::remove_dir(&junc);
    }

    #[tokio::test]
    async fn read_file_supports_windows_extended_deep_paths_and_blocks_sensitive_paths()
     {
        use flowy_core::persistence::{
            atomic_write_durable, windows_extended_path,
        };

        let dir = TempDir::new("deep-read");
        let mut deep_dir = dir.0.clone();
        for i in 0..8 {
            deep_dir.push(format!("seg_{i}_123456789012345678901234567890"));
        }
        let deep_file = deep_dir.join("story.txt");
        assert!(
            deep_file.to_string_lossy().len() > 265,
            "test path must exceed 265 chars: {}",
            deep_file.display()
        );
        atomic_write_durable(&deep_file, b"line-1\nline-2\nline-3\n").unwrap();

        // Positive: full read and line-sliced read succeed past 265 chars.
        let full = dir
            .ok(json!({ "path": deep_file.display().to_string() }))
            .await;
        assert_eq!(full["content"], "line-1\nline-2\nline-3\n");

        let slice = dir
            .ok(json!({
                "path": deep_file.display().to_string(),
                "offset_line": 2,
                "max_lines": 1
            }))
            .await;
        assert_eq!(slice["content"], "line-2\n");
        assert_eq!(slice["has_more"], true);

        // Hostile: deep sensitive credential path & deep directory fail closed.
        let deep_secret = deep_dir.join(".ssh").join("id_rsa");
        atomic_write_durable(&deep_secret, b"PRIVATE").unwrap();
        let blocked = dir
            .read(json!({ "path": deep_secret.display().to_string() }))
            .await;
        assert!(
            matches!(blocked, ToolExecutionResult::Error { ref code, .. } if code == "SENSITIVE_PATH_BLOCKED"),
            "deep sensitive file must be blocked: {blocked:?}"
        );

        let dir_err = dir
            .read(json!({ "path": deep_dir.display().to_string() }))
            .await;
        assert!(
            matches!(dir_err, ToolExecutionResult::Error { ref code, .. } if code == "READ_FAILED"),
            "deep directory read must fail closed: {dir_err:?}"
        );

        let _ = std::fs::remove_file(windows_extended_path(&deep_secret));
        let _ = std::fs::remove_dir(windows_extended_path(
            deep_secret.parent().unwrap(),
        ));
        let _ = std::fs::remove_file(windows_extended_path(&deep_file));
        let mut cur = deep_dir.as_path();
        while cur != dir.0.as_path() {
            let _ = std::fs::remove_dir(windows_extended_path(cur));
            let Some(parent) = cur.parent() else { break };
            cur = parent;
        }
    }
}
