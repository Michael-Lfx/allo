use std::path::PathBuf;

use flowy_agent_core::{
    CancelToken, PreToolDecision, SessionOrigin, ToolCallArgs,
    ToolExecutionResult, ToolPolicyContext, ToolProvider, ToolRegistry,
    ToolRunContext, WorkAccessMode,
};
use flowy_creation_tools::CreationToolProvider;
use serde_json::json;

fn temp_dir(name: &str) -> std::io::Result<PathBuf> {
    let path = std::env::temp_dir().join(format!(
        "flowy-production-tools-{}-{name}",
        std::process::id()
    ));
    if flowy_core::fs::exists(&path).unwrap_or(false) {
        std::fs::remove_dir_all(&path)?;
    }
    std::fs::create_dir_all(&path)?;
    Ok(path)
}

fn project() -> SessionOrigin {
    SessionOrigin::Project {
        project_id: Some("opus-3k7m9q2x".to_string()),
    }
}

fn run(
    root: &std::path::Path,
    name: &str,
    arguments: serde_json::Value,
) -> std::io::Result<ToolExecutionResult> {
    let provider = CreationToolProvider::new(root.join("catalog.json"));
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
    let tool = registry.get(name).ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::NotFound, name.to_string())
    })?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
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
    Ok(runtime.block_on(async { (tool.execute)(args, ctx).await }))
}

#[test]
fn submit_and_adopt_wait_for_the_user_and_status_hides_the_prompt() {
    let root = temp_dir("book").unwrap();
    let origin = project();
    let provider = CreationToolProvider::new(root.join("catalog.json"));
    let decision = provider.evaluate_pre_tool(
        "batch_submit",
        &json!({ "ticket_id": "tkt-1" }),
        &ToolPolicyContext {
            session_id: "sess-1",
            cwd: &root,
            origin: &origin,
            active_skill_ids: &[],
        },
    );
    assert!(matches!(
        decision,
        Some(PreToolDecision::Ask { args_hash, .. }) if args_hash.is_empty()
    ));
    let opened = run(
        &root,
        "plan_open",
        json!({ "plan_id": "plan-1", "opus_id": "opus-3k7m9q2x", "cap": 100, "balance": 100 }),
    )
    .unwrap();
    assert!(!opened.is_error());
    let added = run(
        &root,
        "clip_add",
        json!({
            "plan_id": "plan-1",
            "clip_id": "clp-1",
            "prompt": "秘密提示 不要生成对白声",
            "join": "c",
            "sheet": true,
            "layout": true,
            "keyframe": true
        }),
    )
    .unwrap();
    assert!(!added.is_error());
    match &added {
        ToolExecutionResult::Success {
            content, delivery, ..
        } => {
            assert!(delivery.is_none());
            let text = content
                .iter()
                .filter_map(flowy_agent_core::ContentBlock::as_text)
                .collect::<String>();
            assert!(!text.contains("秘密提示"));
        }
        ToolExecutionResult::Error { code, message, .. } => {
            panic!("{code} {message}");
        }
    }
    let proposed = run(
        &root,
        "batch_propose",
        json!({ "ticket_id": "tkt-1", "plan_id": "plan-1", "clip_ids": ["clp-1"], "expires_at": 100 }),
    )
    .unwrap();
    assert!(!proposed.is_error());
    let refused = run(
        &root,
        "batch_submit",
        json!({ "ticket_id": "tkt-1", "now": 1, "user_confirmed": true, "upload_consented": false }),
    )
    .unwrap();
    match refused {
        ToolExecutionResult::Error { code, .. } => assert_eq!(code, "consent"),
        ToolExecutionResult::Success { .. } => panic!("submit without consent"),
    }
    let waiting =
        run(&root, "media_run_wait", json!({ "seconds": 120 })).unwrap();
    match waiting {
        ToolExecutionResult::Success {
            content, delivery, ..
        } => {
            assert!(delivery.is_none());
            let text = content
                .iter()
                .filter_map(flowy_agent_core::ContentBlock::as_text)
                .collect::<String>();
            assert!(text.contains("wait_secs=30"));
            assert!(text.contains("lease=false"));
        }
        ToolExecutionResult::Error { code, message, .. } => {
            panic!("{code} {message}")
        }
    }
    let book =
        flowy_media_gen::load_book(&root.join("production.json")).unwrap();
    assert_eq!(book.generation(), 3);
    let status =
        run(&root, "plan_status", json!({ "plan_id": "plan-1" })).unwrap();
    assert!(!status.is_error());
    let book =
        flowy_media_gen::load_book(&root.join("production.json")).unwrap();
    assert_eq!(book.generation(), 3);
    let _ = std::fs::remove_dir_all(root);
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
fn an_open_plan_is_named_and_a_blocked_clip_can_be_repaired() {
    let root = temp_dir("named-plan").unwrap();
    let opened = run(
        &root,
        "plan_open",
        json!({ "plan_id": "plan-1", "opus_id": "opus-3k7m9q2x", "cap": 100, "balance": 100 }),
    )
    .unwrap();
    assert!(!opened.is_error());
    let again = run(
        &root,
        "plan_open",
        json!({ "plan_id": "plan-2", "opus_id": "opus-3k7m9q2x", "cap": 100, "balance": 100 }),
    )
    .unwrap();
    let again_text = text_of(&again);
    assert!(again_text.contains("plan-1"));
    assert!(again_text.contains("already active"));
    assert!(!again_text.contains("plan-2"));
    let listed = run(&root, "plan_status", json!({})).unwrap();
    let listed_text = text_of(&listed);
    assert!(listed_text.contains("plan-1"));
    assert!(!listed_text.contains("plan-2"));
    let by_opus =
        run(&root, "plan_status", json!({ "plan_id": "opus-3k7m9q2x" }))
            .unwrap();
    assert!(text_of(&by_opus).contains("plan-1"));
    let missing =
        run(&root, "plan_status", json!({ "plan_id": "plan-nope" })).unwrap();
    match missing {
        ToolExecutionResult::Error { code, message, .. } => {
            assert_eq!(code, "missing");
            assert!(message.contains("plan-nope"));
            assert!(message.contains("plan-1"));
        }
        ToolExecutionResult::Success { .. } => panic!("unknown plan id"),
    }
    let blocked = run(
        &root,
        "clip_add",
        json!({
            "plan_id": "plan-1",
            "clip_id": "clp-1",
            "prompt": "静音拍摄",
            "join": "c"
        }),
    )
    .unwrap();
    assert!(text_of(&blocked).contains("blocked"));
    let refused = run(
        &root,
        "batch_propose",
        json!({ "ticket_id": "tkt-1", "plan_id": "plan-1", "clip_ids": ["clp-1"], "expires_at": 100 }),
    )
    .unwrap();
    match refused {
        ToolExecutionResult::Error { code, message, .. } => {
            assert_eq!(code, "preflight");
            assert!(message.contains("不要生成对白声"));
            assert!(message.contains("keyframe"));
        }
        ToolExecutionResult::Success { .. } => {
            panic!("blocked clip was proposed")
        }
    }
    let repaired = run(
        &root,
        "clip_add",
        json!({
            "plan_id": "plan-1",
            "clip_id": "clp-1",
            "prompt": "不要生成对白声",
            "join": "c",
            "sheet": true,
            "layout": true,
            "keyframe": true
        }),
    )
    .unwrap();
    assert!(text_of(&repaired).contains("ready"));
    let proposed = run(
        &root,
        "batch_propose",
        json!({ "ticket_id": "tkt-1", "plan_id": "plan-1", "clip_ids": ["clp-1"], "expires_at": 100 }),
    )
    .unwrap();
    assert!(!proposed.is_error());
    let _ = std::fs::remove_dir_all(root);
}
