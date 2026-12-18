//! Black-box integration tests for `flowy_agent_core::tools` built-in tools.

#![expect(
    clippy::unwrap_used,
    reason = "integration test helpers outside #[test]"
)]

use flowy_agent_core::tools::{ToolRegistry, register_builtin_tools};
use flowy_agent_core::types::{
    CancelToken, TodoItem, TodoSink, TodoStatus, ToolExecutionResult,
    ToolRunContext,
};
use serde_json::json;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

struct RecordingTodos(Mutex<Vec<(Option<String>, Vec<TodoItem>)>>);

impl TodoSink for RecordingTodos {
    fn replace_todos(&self, agent_id: Option<&str>, todos: Vec<TodoItem>) {
        self.0
            .lock()
            .unwrap()
            .push((agent_id.map(str::to_owned), todos));
    }
}

fn ctx(cwd: PathBuf) -> ToolRunContext {
    ToolRunContext {
        project_session_id: None,
        signal: CancelToken::new(),
        agent_id: Some("agent-1".into()),
        cwd: Some(cwd.display().to_string()),
        todos: None,
        submission_id: None,
        session_origin: flowy_agent_core::session::SessionOrigin::Unknown,
        output_root: None,
        artifact_delivery_available: false,
    }
}

fn manifest() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn registry() -> ToolRegistry {
    let registry = ToolRegistry::new();
    register_builtin_tools(&registry);
    registry
}

#[tokio::test]
async fn read_file_returns_file_content() {
    let result = registry()
        .execute(
            "c1".into(),
            "read_file".into(),
            json!({"path": manifest().join("Cargo.toml").display().to_string()}),
            ctx(manifest()),
        )
        .await;
    assert!(!result.is_error(), "read_file failed: {result:?}");
    let text = result
        .content()
        .iter()
        .filter_map(|b| b.as_text())
        .collect::<String>();
    assert!(text.contains("flowy-agent-core"));
}

#[tokio::test]
async fn read_file_suggests_glob_for_directory() {
    let registry = registry();
    let tool = registry.get("read_file").expect("read_file");
    assert!(tool.description.contains("To list a directory, use glob"));

    let result = registry
        .execute(
            "c-dir".into(),
            "read_file".into(),
            json!({"path": "src"}),
            ctx(manifest()),
        )
        .await;
    let ToolExecutionResult::Error { code, message, .. } = result else {
        panic!("expected directory error, got {result:?}");
    };
    assert_eq!(code, "READ_FAILED");
    assert!(message.contains("path is a directory:"), "{message}");
    assert!(message.contains("Use glob with this path"), "{message}");
}

#[tokio::test]
async fn malformed_arguments_are_rejected_before_touching_the_filesystem() {
    let result = registry()
        .execute("c2".into(), "read_file".into(), json!({}), ctx(manifest()))
        .await;
    match result {
        ToolExecutionResult::Error { code, .. } => {
            assert_eq!(code, "INVALID_ARGS");
        }
        ToolExecutionResult::Success { .. } => {
            panic!("missing path must not succeed")
        }
    }
}

#[tokio::test]
async fn glob_returns_relative_matches_under_cwd() {
    let result = registry()
        .execute(
            "c3".into(),
            "glob".into(),
            json!({"pattern": "src/*.rs"}),
            ctx(manifest()),
        )
        .await;
    assert!(!result.is_error(), "glob failed: {result:?}");
    let text = result
        .content()
        .iter()
        .filter_map(|b| b.as_text())
        .collect::<String>();
    assert!(text.contains("src/lib.rs"), "unexpected matches: {text}");
}

#[tokio::test]
async fn todo_write_reports_to_the_host_sink() {
    let sink = Arc::new(RecordingTodos(Mutex::new(Vec::new())));
    let mut run_ctx = ctx(manifest());
    run_ctx.todos = Some(sink.clone());
    let result = registry()
        .execute(
            "c4".into(),
            "todo_write".into(),
            json!({"todos":[{"content":"ship core","status":"in_progress"}]}),
            run_ctx,
        )
        .await;
    assert!(!result.is_error(), "todo_write failed: {result:?}");
    let recorded = sink.0.lock().unwrap();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].0.as_deref(), Some("agent-1"));
    assert_eq!(recorded[0].1[0].status, TodoStatus::InProgress);
    assert_eq!(recorded[0].1[0].content, "ship core");
}

#[tokio::test]
async fn todo_write_without_host_sink_fails_explicitly() {
    let result = registry()
        .execute(
            "c5".into(),
            "todo_write".into(),
            json!({"todos":[]}),
            ctx(manifest()),
        )
        .await;
    match result {
        ToolExecutionResult::Error { code, .. } => {
            assert_eq!(code, "NO_TODOS");
        }
        ToolExecutionResult::Success { .. } => {
            panic!("missing todo sink must not succeed")
        }
    }
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> Self {
        static SEQ: std::sync::atomic::AtomicU64 =
            std::sync::atomic::AtomicU64::new(0);
        let id = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir()
            .join(format!("flowy-builtin-{tag}-{}-{id}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[expect(clippy::panic, reason = "integration test assertion helper")]
fn unwrap_success_value(result: ToolExecutionResult) -> serde_json::Value {
    match result {
        ToolExecutionResult::Success { value, .. } => value,
        ToolExecutionResult::Error { code, message, .. } => {
            panic!("expected success, got error {code}: {message}")
        }
    }
}

#[tokio::test]
async fn read_file_legacy_full_read_json_shape_unchanged() {
    let dir = TempDir::new("legacy-shape");
    let file = dir.0.join("plain.txt");
    std::fs::write(&file, "hello\nworld\n").unwrap();

    let value = unwrap_success_value(
        registry()
            .execute(
                "c-legacy".into(),
                "read_file".into(),
                json!({ "path": file.display().to_string() }),
                ctx(dir.0.clone()),
            )
            .await,
    );
    assert_eq!(value["content"], "hello\nworld\n");
    assert_eq!(value["truncated"], false);
    assert!(value.get("max_bytes").is_none());
    assert!(value.get("offset_line").is_none());
    assert!(value.get("returned_lines").is_none());
    assert!(value.get("has_more").is_none());
    assert!(value.get("next_offset_line").is_none());
}

#[tokio::test]
async fn read_file_rejects_zero_offset_or_max_lines() {
    let dir = TempDir::new("zero-args");
    for args in [
        json!({ "path": "missing.txt", "offset_line": 0 }),
        json!({ "path": "missing.txt", "max_lines": 0 }),
        json!({ "path": "missing.txt", "offset_line": 0, "max_lines": 2 }),
    ] {
        let result = registry()
            .execute(
                "c-zero".into(),
                "read_file".into(),
                args,
                ctx(dir.0.clone()),
            )
            .await;
        match result {
            ToolExecutionResult::Error { code, .. } => {
                assert_eq!(code, "INVALID_ARGS");
            }
            ToolExecutionResult::Success { .. } => {
                panic!("zero offset_line or max_lines must fail")
            }
        }
    }
}

#[tokio::test]
async fn read_file_slice_paginates_multiline_file() {
    let dir = TempDir::new("paginate");
    let file = dir.0.join("lines.txt");
    std::fs::write(&file, "line-1\nline-2\nline-3\nline-4\nline-5").unwrap();

    let p1 = unwrap_success_value(
        registry()
            .execute(
                "p1".into(),
                "read_file".into(),
                json!({
                    "path": file.display().to_string(),
                    "offset_line": 1,
                    "max_lines": 2
                }),
                ctx(dir.0.clone()),
            )
            .await,
    );
    assert_eq!(p1["content"], "line-1\nline-2\n");
    assert_eq!(p1["offset_line"], 1);
    assert_eq!(p1["returned_lines"], 2);
    assert_eq!(p1["has_more"], true);
    assert_eq!(p1["next_offset_line"], 3);
    assert_eq!(p1["truncated"], true);
    assert!(p1.get("max_bytes").is_none());

    let p2 = unwrap_success_value(
        registry()
            .execute(
                "p2".into(),
                "read_file".into(),
                json!({
                    "path": file.display().to_string(),
                    "offset_line": 3,
                    "max_lines": 2
                }),
                ctx(dir.0.clone()),
            )
            .await,
    );
    assert_eq!(p2["content"], "line-3\nline-4\n");
    assert_eq!(p2["offset_line"], 3);
    assert_eq!(p2["returned_lines"], 2);
    assert_eq!(p2["has_more"], true);
    assert_eq!(p2["next_offset_line"], 5);
    assert_eq!(p2["truncated"], true);

    let p3 = unwrap_success_value(
        registry()
            .execute(
                "p3".into(),
                "read_file".into(),
                json!({
                    "path": file.display().to_string(),
                    "offset_line": 5,
                    "max_lines": 2
                }),
                ctx(dir.0.clone()),
            )
            .await,
    );
    assert_eq!(p3["content"], "line-5");
    assert_eq!(p3["offset_line"], 5);
    assert_eq!(p3["returned_lines"], 1);
    assert_eq!(p3["has_more"], false);
    assert!(p3["next_offset_line"].is_null());
    assert_eq!(p3["truncated"], false);

    // Trailing newline at EOF with exact max_lines has no remaining bytes.
    let trailing = dir.0.join("trailing.txt");
    std::fs::write(&trailing, "a\nb\n").unwrap();
    let exact = unwrap_success_value(
        registry()
            .execute(
                "p-exact".into(),
                "read_file".into(),
                json!({
                    "path": trailing.display().to_string(),
                    "max_lines": 2
                }),
                ctx(dir.0.clone()),
            )
            .await,
    );
    assert_eq!(exact["content"], "a\nb\n");
    assert_eq!(exact["offset_line"], 1);
    assert_eq!(exact["returned_lines"], 2);
    assert_eq!(exact["has_more"], false);
    assert!(exact["next_offset_line"].is_null());
    assert_eq!(exact["truncated"], false);

    // offset_line only (without max_lines) returns tail from start_line.
    let tail = unwrap_success_value(
        registry()
            .execute(
                "p-tail".into(),
                "read_file".into(),
                json!({
                    "path": file.display().to_string(),
                    "offset_line": 4
                }),
                ctx(dir.0.clone()),
            )
            .await,
    );
    assert_eq!(tail["content"], "line-4\nline-5");
    assert_eq!(tail["offset_line"], 4);
    assert_eq!(tail["returned_lines"], 2);
    assert_eq!(tail["has_more"], false);
    assert!(tail["next_offset_line"].is_null());
}

#[tokio::test]
async fn read_file_slice_offset_beyond_eof_returns_empty() {
    let dir = TempDir::new("beyond-eof");
    let file = dir.0.join("short.txt");
    std::fs::write(&file, "alpha\nbeta\n").unwrap();

    for offset in [3_usize, 10_usize] {
        let value = unwrap_success_value(
            registry()
                .execute(
                    "eof".into(),
                    "read_file".into(),
                    json!({
                        "path": file.display().to_string(),
                        "offset_line": offset,
                        "max_lines": 5
                    }),
                    ctx(dir.0.clone()),
                )
                .await,
        );
        assert_eq!(value["content"], "");
        assert_eq!(value["offset_line"], offset);
        assert_eq!(value["returned_lines"], 0);
        assert_eq!(value["has_more"], false);
        assert!(value["next_offset_line"].is_null());
        assert_eq!(value["truncated"], false);
    }
}

#[tokio::test]
async fn read_file_slice_handles_cjk_utf8_and_crlf() {
    let dir = TempDir::new("cjk-utf8");
    let file = dir.0.join("cjk.txt");
    std::fs::write(&file, "第一行\r\n第二行 🚀\n第三行中文\n").unwrap();

    let value = unwrap_success_value(
        registry()
            .execute(
                "cjk".into(),
                "read_file".into(),
                json!({
                    "path": file.display().to_string(),
                    "offset_line": 2,
                    "max_lines": 1
                }),
                ctx(dir.0.clone()),
            )
            .await,
    );
    assert_eq!(value["content"], "第二行 🚀\n");
    assert_eq!(value["offset_line"], 2);
    assert_eq!(value["returned_lines"], 1);
    assert_eq!(value["has_more"], true);
    assert_eq!(value["next_offset_line"], 3);
    assert_eq!(value["truncated"], true);

    let first = unwrap_success_value(
        registry()
            .execute(
                "crlf".into(),
                "read_file".into(),
                json!({
                    "path": file.display().to_string(),
                    "offset_line": 1,
                    "max_lines": 1
                }),
                ctx(dir.0.clone()),
            )
            .await,
    );
    assert_eq!(first["content"], "第一行\r\n");
    assert_eq!(first["returned_lines"], 1);
    assert_eq!(first["has_more"], true);
}
