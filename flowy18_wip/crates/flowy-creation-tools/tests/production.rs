use std::path::{Path, PathBuf};

use flowy_agent_core::{
    CancelToken, PreToolDecision, SessionOrigin, ToolCallArgs,
    ToolExecutionResult, ToolPolicyContext, ToolProvider, ToolRegistry,
    ToolRunContext, WorkAccessMode,
};
use flowy_creation_tools::{CreationToolProvider, bind_session, catalog_path};
use serde_json::json;

#[expect(
    clippy::unwrap_used,
    reason = "test helper prepares a temporary catalog root"
)]
fn temp_dir(name: &str) -> PathBuf {
    let path = std::env::temp_dir()
        .join(format!("flowy-studio-tools-{}-{name}", std::process::id()));
    if flowy_core::fs::exists(&path).unwrap_or(false) {
        let _ = std::fs::remove_dir_all(&path);
    }
    std::fs::create_dir_all(&path).unwrap();
    path
}

fn project() -> SessionOrigin {
    SessionOrigin::Project {
        project_id: Some("opus-project".to_string()),
    }
}

#[expect(
    clippy::unwrap_used,
    reason = "test helper runs one registered creation tool"
)]
fn run(
    root: &Path,
    name: &str,
    arguments: serde_json::Value,
) -> ToolExecutionResult {
    let provider = CreationToolProvider::new(catalog_path(root));
    let registry = ToolRegistry::new();
    let origin = project();
    provider.register_tools(
        &flowy_agent_core::ToolProviderContext {
            session_id: "sess-1",
            cwd: root,
            origin: &origin,
            access_mode: WorkAccessMode::ReadWrite,
            active_skill_ids: &[],
        },
        &registry,
    );
    let tool = registry.get(name).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let args = ToolCallArgs {
        call_id: "call-1".to_string(),
        name: name.to_string(),
        arguments,
    };
    let ctx = ToolRunContext {
        project_session_id: None,
        signal: CancelToken::new(),
        agent_id: Some("sess-1".to_string()),
        cwd: Some(root.display().to_string()),
        todos: None,
        submission_id: None,
        session_origin: origin,
        output_root: None,
        artifact_delivery_available: false,
    };
    runtime.block_on(async { (tool.execute)(args, ctx).await })
}

fn text_of(result: &ToolExecutionResult) -> String {
    match result {
        ToolExecutionResult::Success { content, .. }
        | ToolExecutionResult::Error { content, .. } => content
            .iter()
            .filter_map(flowy_agent_core::ContentBlock::as_text)
            .collect(),
    }
}

#[test]
fn spending_tools_ask_and_status_hides_the_prompt() {
    let root = temp_dir("studio");
    let parent = root
        .parent()
        .unwrap()
        .join(format!("flowy-studio-parent-{}", std::process::id()));
    std::fs::create_dir_all(&parent).unwrap();
    let provider = CreationToolProvider::new(catalog_path(&root));
    let origin = project();
    let decision = provider.evaluate_pre_tool(
        "video_submit",
        &json!({}),
        &ToolPolicyContext {
            session_id: "sess-1",
            cwd: &root,
            origin: &origin,
            active_skill_ids: &[],
        },
    );
    assert!(matches!(decision, Some(PreToolDecision::Ask { .. })));
    let home = provider.evaluate_pre_tool(
        "episode_upsert",
        &json!({}),
        &ToolPolicyContext {
            session_id: "home-1",
            cwd: &root,
            origin: &SessionOrigin::Home,
            active_skill_ids: &[],
        },
    );
    assert!(matches!(home, Some(PreToolDecision::Deny { .. })));

    let registry = ToolRegistry::new();
    provider.register_tools(
        &flowy_agent_core::ToolProviderContext {
            session_id: "sess-1",
            cwd: &root,
            origin: &SessionOrigin::Home,
            access_mode: WorkAccessMode::ReadWrite,
            active_skill_ids: &[],
        },
        &registry,
    );
    let create = registry.get("opus_create").unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let created = runtime.block_on(async {
        (create.execute)(
            ToolCallArgs {
                call_id: "create".into(),
                name: "opus_create".into(),
                arguments: json!({
                    "title": "雨夜",
                    "parent": parent.display().to_string()
                }),
            },
            ToolRunContext {
                project_session_id: None,
                signal: CancelToken::new(),
                agent_id: Some("home-1".into()),
                cwd: Some(root.display().to_string()),
                todos: None,
                submission_id: None,
                session_origin: SessionOrigin::Home,
                output_root: None,
                artifact_delivery_available: false,
            },
        )
        .await
    });
    assert!(!created.is_error(), "{}", text_of(&created));
    let loaded = flowy_creation::load_catalog(&catalog_path(&root)).unwrap();
    let opus_id = loaded.works()[0].opus_id().to_string();
    let folder = PathBuf::from(loaded.works()[0].folder());
    bind_session(&catalog_path(&root), &opus_id, "sess-1").unwrap();
    let script = folder.join("剧本").join("ep01-rain.md");
    std::fs::create_dir_all(script.parent().unwrap()).unwrap();
    std::fs::write(
        &script,
        "## 雨夜 {#sc-01234567}\n\n地点：雨巷\n\n林晚走进巷子。\n@林晚：谁在那里？\n",
    )
    .unwrap();
    let episode = run(
        &root,
        "episode_upsert",
        json!({
            "number": 1,
            "title": "第一集",
            "script_rel": "剧本/ep01-rain.md"
        }),
    );
    assert!(!episode.is_error(), "{}", text_of(&episode));
    let saved = run(
        &root,
        "segment_save",
        json!({
            "episode_number": 1,
            "number": 1,
            "title": "雨巷",
            "description": "林晚走进巷子。",
            "prompt": "秘密提示",
            "duration": 8
        }),
    );
    assert!(!saved.is_error(), "{}", text_of(&saved));
    let status = run(&root, "studio_status", json!({}));
    let status_text = text_of(&status);
    assert!(status_text.contains("episodes=1"), "{status_text}");
    assert!(!status_text.contains("秘密提示"));
    let _ = std::fs::remove_dir_all(root);
    let _ = std::fs::remove_dir_all(parent);
}
