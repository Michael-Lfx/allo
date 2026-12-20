use super::file_actions::TRASH;
use super::{PreToolHookSpec, build_pre_tool_hook, mount_tool_providers};
use crate::handle::{
    HostState, RegisteredProvider, approval_gate::ApprovedToolGrant,
};
use flowy_agent_core::{
    CancelToken, PermissionMode, PreToolDecision, SessionOrigin,
    ToolDefinition, ToolExecutionResult, ToolProvider, ToolProviderContext,
    ToolRegistry, ToolRunContext, WorkAccessMode,
};
use serde_json::json;
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};

struct LocalSink(Arc<AtomicUsize>);
impl ToolProvider for LocalSink {
    fn id(&self) -> &'static str {
        "local-test-sink"
    }
    fn register_tools(
        &self,
        _: &ToolProviderContext<'_>,
        registry: &ToolRegistry,
    ) {
        let count = self.0.clone();
        registry.register(Arc::new(
            ToolDefinition::new(
                "test_send",
                "Local counter",
                json!({"type":"object"}),
                move |_, _| {
                    count.fetch_add(1, Ordering::SeqCst);
                    Box::pin(async {
                        ToolExecutionResult::success_value(json!({"ok":true}))
                    })
                },
            )
            .with_tags(["external_send"]),
        ));
    }
}

fn context() -> ToolRunContext {
    ToolRunContext {
        signal: CancelToken::new(),
        agent_id: Some("session".into()),
        project_session_id: None,
        cwd: None,
        todos: None,
        submission_id: None,
        session_origin: SessionOrigin::Project { project_id: None },
        output_root: None,
        artifact_delivery_available: false,
    }
}

#[tokio::test]
async fn tc04_registered_send_and_recycle_require_bound_single_use_permits() {
    let temp = tempfile::tempdir().unwrap();
    let cwd = temp.path().join("project");
    std::fs::create_dir_all(&cwd).unwrap();
    let source = cwd.join("notes.txt");
    std::fs::write(&source, b"original").unwrap();
    let state = Arc::new(HostState::new(temp.path().join("host"), None));
    let count = Arc::new(AtomicUsize::new(0));
    let providers = vec![RegisteredProvider {
        registration_id: 1,
        provider: Arc::new(LocalSink(count.clone())),
        cached_router_hint: None,
    }];
    let registry = ToolRegistry::new();
    let origin = SessionOrigin::Project { project_id: None };
    let mounted = mount_tool_providers(
        &registry,
        &providers,
        &ToolProviderContext {
            session_id: "session",
            cwd: &cwd,
            origin: &origin,
            access_mode: WorkAccessMode::ReadWrite,
            active_skill_ids: &[],
        },
    );
    let hook = build_pre_tool_hook(PreToolHookSpec {
        session_id: "session".into(),
        submission_id: None,
        claim: None,
        expected_task_version: None,
        dependency_context: None,
        staging_output: None,
        cwd: cwd.clone(),
        origin,
        active_skill_ids: vec![],
        state: state.clone(),
        registry: registry.clone(),
        providers,
        mounted_provenance: mounted.provenance,
        process_nonce: "nonce".into(),
        force_reconfirm_tools: std::collections::BTreeSet::new(),
        allowed_write_targets: None,
        has_scoped_target_lock: false,
    });
    let send = json!({"path":"notes.txt","destination":"https://example.invalid/archive"});
    let trash = json!({"path":"notes.txt"});
    assert!(matches!(
        hook("t0", TRASH, &trash),
        PreToolDecision::Ask { .. }
    ));
    assert!(matches!(
        hook("escape", TRASH, &json!({"path":"../other"})),
        PreToolDecision::Deny { .. }
    ));
    state.set_runtime_permission_mode("session", PermissionMode::FullAccess);
    let PreToolDecision::Ask { args_hash, .. } =
        hook("before", "test_send", &send)
    else {
        panic!("undeclared recipient")
    };
    let binding = state
        .approvals
        .take_pending_provider_approval("session", &args_hash)
        .unwrap();
    state.approvals.grant_tool_call(
        "session",
        ApprovedToolGrant::provider("test_send".into(), args_hash, binding),
    );
    assert_eq!(hook("send", "test_send", &send), PreToolDecision::Allow);
    for expected_error in [false, true] {
        assert_eq!(
            registry
                .execute(
                    "send".into(),
                    "test_send".into(),
                    send.clone(),
                    context()
                )
                .await
                .is_error(),
            expected_error
        );
    }
    assert_eq!(count.load(Ordering::SeqCst), 1);
    let audit = std::fs::read_dir(state.root.join("send-audit"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let log = std::fs::read_to_string(audit).unwrap();
    assert!(
        log.contains("completed")
            && !log.contains("example.invalid")
            && !log.contains("notes.txt")
    );
    assert_eq!(hook("stale", TRASH, &trash), PreToolDecision::Allow);
    std::fs::write(&source, b"changed").unwrap();
    assert!(
        registry
            .execute("stale".into(), TRASH.into(), trash.clone(), context())
            .await
            .is_error()
    );
    assert!(flowy_core::fs::exists(&source).unwrap());
    assert_eq!(hook("move", TRASH, &trash), PreToolDecision::Allow);
    let result = registry
        .execute("move".into(), TRASH.into(), trash, context())
        .await;
    let ToolExecutionResult::Success { value, .. } = result else {
        panic!("{result:?}")
    };
    assert!(!flowy_core::fs::exists(&source).unwrap());
    let recovery = cwd.join(value["recovery"].as_str().unwrap());
    std::fs::rename(recovery, &source).unwrap();
    assert_eq!(std::fs::read(source).unwrap(), b"changed");
}
