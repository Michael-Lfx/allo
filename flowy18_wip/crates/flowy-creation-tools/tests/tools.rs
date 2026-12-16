use std::path::{Path, PathBuf};

use flowy_agent_core::{
    CancelToken, SessionOrigin, ToolCallArgs, ToolDefinition,
    ToolExecutionResult, ToolPolicyContext, ToolProvider, ToolProviderContext,
    ToolRegistry, ToolRunContext, WorkAccessMode,
};
use flowy_creation::load_catalog;
use flowy_creation_tools::{
    CreationToolProvider, bind_session, bound_session_brief, catalog_path,
    unbind_deleted_session,
};
use serde_json::{Value, json};

fn temp_dir(name: &str) -> std::io::Result<PathBuf> {
    let path = std::env::temp_dir().join(format!(
        "flowy-creation-tools-{}-{name}",
        std::process::id()
    ));
    if flowy_core::fs::exists(&path).unwrap_or(false) {
        std::fs::remove_dir_all(&path)?;
    }
    std::fs::create_dir_all(&path)?;
    Ok(path)
}

const fn provider_context<'a>(
    cwd: &'a Path,
    origin: &'a SessionOrigin,
) -> ToolProviderContext<'a> {
    ToolProviderContext {
        session_id: "sess-1",
        cwd,
        origin,
        access_mode: WorkAccessMode::ReadWrite,
        active_skill_ids: &[],
    }
}

fn run_tool(
    tool: &ToolDefinition,
    arguments: Value,
    origin: SessionOrigin,
    cwd: &Path,
    session_id: &str,
) -> std::io::Result<ToolExecutionResult> {
    run_bound(tool, arguments, origin, cwd, session_id, None)
}

fn run_bound(
    tool: &ToolDefinition,
    arguments: Value,
    origin: SessionOrigin,
    cwd: &Path,
    session_id: &str,
    project_session_id: Option<&str>,
) -> std::io::Result<ToolExecutionResult> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    let ctx = ToolRunContext {
        signal: CancelToken::new(),
        agent_id: Some(session_id.to_string()),
        project_session_id: project_session_id.map(str::to_owned),
        cwd: Some(cwd.display().to_string()),
        todos: None,
        submission_id: None,
        session_origin: origin,
        output_root: None,
        artifact_delivery_available: false,
    };
    let args = ToolCallArgs {
        call_id: "call-1".to_string(),
        name: tool.name.clone(),
        arguments,
    };
    Ok(runtime.block_on(async { (tool.execute)(args, ctx).await }))
}

fn sandbox(root: &Path) -> PathBuf {
    root.join("sandbox")
}

fn success_text(result: &ToolExecutionResult) -> Result<String, String> {
    match result {
        ToolExecutionResult::Success {
            content,
            delivery: None,
            ..
        } => Ok(content
            .iter()
            .filter_map(flowy_agent_core::ContentBlock::as_text)
            .collect()),
        ToolExecutionResult::Success { .. } => {
            Err("creation tools must not publish".to_string())
        }
        ToolExecutionResult::Error { code, message, .. } => {
            Err(format!("{code}: {message}"))
        }
    }
}

#[test]
fn registration_does_not_touch_the_catalog() {
    let root = temp_dir("register").unwrap();
    let catalog = root.join("catalog.json");
    let provider = CreationToolProvider::new(catalog.clone());
    let origin = SessionOrigin::Home;
    let registry = ToolRegistry::new();
    provider.register_tools(&provider_context(&root, &origin), &registry);
    assert!(!flowy_core::fs::exists(&catalog).unwrap_or(true));
    assert_eq!(registry.list().len(), 14);
}

#[test]
fn a_repeated_name_is_rejected_as_a_duplicate() {
    let root = temp_dir("duplicate").unwrap();
    let provider = CreationToolProvider::new(root.join("catalog.json"));
    let origin = SessionOrigin::Project {
        project_id: Some("opus-1".to_string()),
    };
    let registry = ToolRegistry::new_rejecting_duplicates();
    let ctx = provider_context(&root, &origin);
    provider.register_tools(&ctx, &registry);
    provider.register_tools(&ctx, &registry);
    let duplicates = registry.duplicate_tool_names();
    assert_eq!(duplicates.len(), 14);
    assert_eq!(registry.definitions().len(), 14);
}

#[test]
fn home_session_cannot_write_the_bible() {
    let root = temp_dir("home-write").unwrap();
    let provider = CreationToolProvider::new(root.join("catalog.json"));
    let origin = SessionOrigin::Home;
    let decision = provider.evaluate_pre_tool(
        "bible_upsert",
        &json!({"kind": "character", "name": "林远", "body": "正文"}),
        &ToolPolicyContext {
            session_id: "home-1",
            cwd: &root,
            origin: &origin,
            active_skill_ids: &[],
        },
    );
    assert!(matches!(
        decision,
        Some(flowy_agent_core::PreToolDecision::Deny { .. })
    ));
    let registry = ToolRegistry::new();
    provider.register_tools(&provider_context(&root, &origin), &registry);
    let tool = registry.get("bible_upsert").unwrap();
    let result = run_tool(
        &tool,
        json!({"kind": "character", "name": "林远", "body": "正文"}),
        origin,
        &root,
        "home-1",
    )
    .unwrap();
    match result {
        ToolExecutionResult::Error { code, .. } => {
            assert_eq!(code, "home_session");
        }
        ToolExecutionResult::Success { .. } => {
            assert!(result.is_error());
        }
    }
    assert!(!flowy_core::fs::exists(root.join("设定集")).unwrap_or(true));
}

#[test]
fn opus_create_indexes_a_folder_without_binding_or_publishing() {
    let root = temp_dir("create").unwrap();
    let parent = root.join("library");
    std::fs::create_dir_all(&parent).unwrap();
    let catalog = catalog_path(&root);
    let provider = CreationToolProvider::new(catalog.clone());
    let origin = SessionOrigin::Home;
    let registry = ToolRegistry::new();
    provider.register_tools(&provider_context(&root, &origin), &registry);
    let tool = registry.get("opus_create").unwrap();
    let result = run_tool(
        &tool,
        json!({
            "title": "雨夜",
            "parent": parent.display().to_string(),
            "logline": "书店还开着。"
        }),
        origin,
        &sandbox(&root),
        "home-1",
    )
    .unwrap();
    let text = success_text(&result).unwrap();
    assert!(text.contains("补发 opus-"));
    let loaded = load_catalog(&catalog).unwrap();
    assert_eq!(loaded.works().len(), 1);
    assert_eq!(loaded.works()[0].session_id(), None);
    assert!(loaded.works()[0].folder().contains("雨夜"));
    let opus = std::fs::read_to_string(
        Path::new(loaded.works()[0].folder()).join("opus.md"),
    )
    .unwrap();
    assert!(opus.contains("schema_version: 1"));
    assert!(!flowy_core::fs::exists(root.join(".flowy")).unwrap_or(true));
}

#[test]
fn a_bound_session_refuses_a_second_opus() {
    let root = temp_dir("second").unwrap();
    let parent = root.join("library");
    std::fs::create_dir_all(&parent).unwrap();
    let catalog = catalog_path(&root);
    let provider = CreationToolProvider::new(catalog.clone());
    let origin = SessionOrigin::Home;
    let registry = ToolRegistry::new();
    provider.register_tools(&provider_context(&root, &origin), &registry);
    let tool = registry.get("opus_create").unwrap();
    let args = json!({
        "title": "第一部",
        "parent": parent.display().to_string()
    });
    let created = run_tool(
        &tool,
        args.clone(),
        origin.clone(),
        &sandbox(&root),
        "home-1",
    )
    .unwrap();
    success_text(&created).unwrap();
    let opus_id = load_catalog(&catalog).unwrap().works()[0]
        .opus_id()
        .to_string();
    bind_session(&catalog, &opus_id, "home-1").unwrap();
    let again =
        run_tool(&tool, args, origin, &sandbox(&root), "home-1").unwrap();
    match again {
        ToolExecutionResult::Error { code, message, .. } => {
            assert_eq!(code, "session_occupied");
            assert!(message.contains("new session"));
        }
        ToolExecutionResult::Success { .. } => {
            assert!(again.is_error());
        }
    }
}

#[test]
fn deleting_a_session_clears_only_the_binding() {
    let root = temp_dir("unbind").unwrap();
    let parent = root.join("library");
    std::fs::create_dir_all(&parent).unwrap();
    let catalog = catalog_path(&root);
    let provider = CreationToolProvider::new(catalog.clone());
    let origin = SessionOrigin::Home;
    let registry = ToolRegistry::new();
    provider.register_tools(&provider_context(&root, &origin), &registry);
    let tool = registry.get("opus_create").unwrap();
    success_text(
        &run_tool(
            &tool,
            json!({"title": "留下", "parent": parent.display().to_string()}),
            origin,
            &sandbox(&root),
            "sess-9",
        )
        .unwrap(),
    )
    .unwrap();
    let loaded = load_catalog(&catalog).unwrap();
    let work = &loaded.works()[0];
    let folder = work.folder().to_string();
    bind_session(&catalog, work.opus_id(), "sess-9").unwrap();
    assert!(unbind_deleted_session(&catalog, "sess-9").unwrap());
    let loaded = load_catalog(&catalog).unwrap();
    assert_eq!(loaded.works()[0].session_id(), None);
    assert!(flowy_core::fs::is_file(Path::new(&folder).join("opus.md")));
}

#[test]
fn an_unbound_session_stops_carrying_the_brief() {
    let root = temp_dir("brief").unwrap();
    let parent = root.join("library");
    std::fs::create_dir_all(&parent).unwrap();
    let catalog = catalog_path(&root);
    let provider = CreationToolProvider::new(catalog.clone());
    let origin = SessionOrigin::Project {
        project_id: Some("opus".into()),
    };
    let registry = ToolRegistry::new();
    provider.register_tools(&provider_context(&parent, &origin), &registry);
    let tool = registry.get("opus_create").unwrap();
    success_text(
        &run_tool(
            &tool,
            json!({"title": "摘要", "parent": parent.display().to_string()}),
            SessionOrigin::Home,
            &sandbox(&root),
            "sess-brief",
        )
        .unwrap(),
    )
    .unwrap();
    let loaded = load_catalog(&catalog).unwrap();
    let folder = PathBuf::from(loaded.works()[0].folder());
    std::fs::write(folder.join("笔记").join("连续性.md"), "续".repeat(4000))
        .unwrap();
    bind_session(&catalog, loaded.works()[0].opus_id(), "sess-brief").unwrap();
    let brief = bound_session_brief(&catalog, "sess-brief").unwrap();
    assert!(brief.starts_with("[OpusBrief]\n"));
    assert!(brief.contains("…（已截断）"));
    assert!(brief.chars().count() <= 2000 + "[OpusBrief]\n".chars().count());
    unbind_deleted_session(&catalog, "sess-brief").unwrap();
    assert_eq!(bound_session_brief(&catalog, "sess-brief"), None);
}

#[test]
fn script_validate_output_is_stable() {
    let root = temp_dir("validate").unwrap();
    let parent = root.join("library");
    std::fs::create_dir_all(&parent).unwrap();
    let catalog = catalog_path(&root);
    let provider = CreationToolProvider::new(catalog.clone());
    let origin = SessionOrigin::Project {
        project_id: Some("opus".into()),
    };
    let registry = ToolRegistry::new();
    provider.register_tools(&provider_context(&parent, &origin), &registry);
    let created = registry.get("opus_create").unwrap();
    success_text(
        &run_tool(
            &created,
            json!({"title": "剧本", "parent": parent.display().to_string()}),
            SessionOrigin::Home,
            &sandbox(&root),
            "sess-script",
        )
        .unwrap(),
    )
    .unwrap();
    let loaded = load_catalog(&catalog).unwrap();
    bind_session(&catalog, loaded.works()[0].opus_id(), "sess-script").unwrap();
    let folder = PathBuf::from(loaded.works()[0].folder());
    std::fs::create_dir_all(folder.join("剧本")).unwrap();
    std::fs::write(
        folder.join("剧本").join("第一集.md"),
        "---\nschema_version: 1\nid: ep-3k7m9q2x\n---\n\n## 雨夜重逢 {#sc-ab12cd34}\n\n地点: 旧书店\n\n@苏晚：你还开着。\n",
    )
    .unwrap();
    let tool = registry.get("script_validate").unwrap();
    let args = json!({"path": "剧本/第一集.md"});
    let first = success_text(
        &run_tool(&tool, args.clone(), origin.clone(), &folder, "sess-script")
            .unwrap(),
    )
    .unwrap();
    let second = success_text(
        &run_tool(&tool, args, origin, &folder, "sess-script").unwrap(),
    )
    .unwrap();
    assert_eq!(first, second);
    assert!(first.contains("unknown_speaker"));
    assert!(first.contains("planning\t"));
}

#[test]
fn a_worker_reads_the_project_opus() {
    let root = temp_dir("worker-opus").unwrap();
    let parent = root.join("library");
    std::fs::create_dir_all(&parent).unwrap();
    let catalog = catalog_path(&root);
    let provider = CreationToolProvider::new(catalog.clone());
    let origin = SessionOrigin::Project {
        project_id: Some("opus".into()),
    };
    let registry = ToolRegistry::new();
    provider.register_tools(&provider_context(&parent, &origin), &registry);
    let created = registry.get("opus_create").unwrap();
    success_text(
        &run_tool(
            &created,
            json!({"title": "项目作品", "parent": parent.display().to_string()}),
            SessionOrigin::Home,
            &sandbox(&root),
            "router-1",
        )
        .unwrap(),
    )
    .unwrap();
    let loaded = load_catalog(&catalog).unwrap();
    bind_session(&catalog, loaded.works()[0].opus_id(), "router-1").unwrap();
    let overview = registry.get("opus_overview").unwrap();
    let seen = success_text(
        &run_bound(
            &overview,
            json!({}),
            origin.clone(),
            &parent,
            "worker-1",
            Some("router-1"),
        )
        .unwrap(),
    )
    .unwrap();
    assert!(seen.contains("项目作品"));
    let stranger =
        run_bound(&overview, json!({}), origin, &parent, "worker-1", None)
            .unwrap();
    match stranger {
        ToolExecutionResult::Error { code, message, .. } => {
            assert_eq!(code, "unbound");
            assert!(message.contains("this session has no opus"));
        }
        ToolExecutionResult::Success { .. } => {
            panic!("an unbound worker must not see the opus");
        }
    }
}
