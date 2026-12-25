use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Weak};

use flowy_agent_core::{
    AutomationResultMetadata, AutomationRunOutcome, OutboundContextScope,
    PreToolDecision, SessionOrigin, SessionRecord, SessionRole,
    SessionWorkspace, SubmissionOutcome, TurnScope, TurnState, WorkAccessMode,
    WorkContract,
    types::{
        CancelToken, ContentBlock, Message, MessageSource, Role, ToolCallArgs,
        ToolExecutionResult, ToolRunContext,
    },
};
use serde_json::{Value, json};

use super::card_routing::build_router_pre_tool_hook;
use super::fast_lane::{
    build_announcement_pre_tool_hook, router_tool_registry,
    router_tool_registry_for_scope,
};
use super::managed_plan::collect_router_inspect_scope;
use super::space_state;
use crate::handle::guards::AuthorizedReadAttachments;
use crate::handle::router_tests::common::{
    MockReply, PromptGate, RouterMockServer, is_router_req, temp_dir, wait_idle,
};
use crate::handle::{
    AgentHandle, AgentWorkspace, ChatHistoryAnchor, ChatHistoryRowKind,
    ChatLine, ChatProjection, LiveSessionState, TurnStatus, lock, now_ms,
};
use crate::route_identity::ServiceRouteDescriptor;
use crate::{LlmConfig, resolve_safe_local_dir};

fn run_ctx(router_id: &str, submission_id: &str) -> ToolRunContext {
    ToolRunContext {
        project_session_id: Some(router_id.to_owned()),
        signal: CancelToken::new(),
        agent_id: Some(router_id.to_owned()),
        cwd: None,
        todos: None,
        submission_id: Some(submission_id.to_owned()),
        session_origin: SessionOrigin::Home,
        output_root: None,
        artifact_delivery_available: false,
    }
}

fn invoke_tool(
    handle: &AgentHandle,
    reg: &flowy_agent_core::ToolRegistry,
    name: &str,
    arguments: Value,
    ctx: ToolRunContext,
) -> ToolExecutionResult {
    let tool = reg.get(name).expect("tool must be registered");
    handle.inner.runtime.block_on((tool.execute)(
        ToolCallArgs {
            call_id: format!("call-{name}"),
            name: name.to_owned(),
            arguments,
        },
        ctx,
    ))
}

fn expect_ok_value(res: ToolExecutionResult) -> Value {
    match res {
        ToolExecutionResult::Success { value, .. } => value,
        ToolExecutionResult::Error { code, message, .. } => {
            panic!("expected tool success, got {code}: {message}")
        }
    }
}

fn expect_err_code(res: ToolExecutionResult) -> String {
    match res {
        ToolExecutionResult::Error { code, .. } => code,
        ToolExecutionResult::Success { value, .. } => {
            panic!("expected tool error, got success: {value}")
        }
    }
}

fn user_turn_registry(
    handle: &AgentHandle,
    router_id: &str,
    submission_id: &str,
    turn_scope: TurnScope,
) -> flowy_agent_core::ToolRegistry {
    let ws_root = match turn_scope.origin {
        SessionOrigin::Home => None,
        _ => turn_scope.workspace.as_ref().map(|ws| ws.root.clone()),
    };
    let outbound = space_state::outbound_scope_for_origin(
        &turn_scope.origin,
        ws_root.as_deref(),
    );
    router_tool_registry_for_scope(
        Arc::downgrade(&handle.inner),
        router_id.to_owned(),
        false,
        Some(submission_id.to_owned()),
        collect_router_inspect_scope(
            outbound,
            ws_root,
            Some(turn_scope),
            AuthorizedReadAttachments::default(),
            None,
        ),
    )
}

fn make_message(
    id: &str,
    role: Role,
    source: MessageSource,
    turn_id: Option<&str>,
    text: &str,
) -> Message {
    Message {
        id: id.to_owned(),
        role,
        content: vec![ContentBlock::text(text)],
        source,
        display_text: None,
        dispatch_receipt_id: None,
        turn_id: turn_id.map(str::to_owned),
        submission: None,
    }
}

fn append_router_exchange(
    handle: &AgentHandle,
    session_id: &str,
    turn_scope: (Option<&str>, Option<&str>),
    user_id: &str,
    user_text: &str,
    assistant_id: &str,
    assistant_text: &str,
) {
    let engine = lock(&handle.inner.engine).clone().expect("engine loaded");
    let mut rec = engine.session(session_id).expect("session exists");
    let (turn_id, scope_key) = turn_scope;
    if let (Some(tid), Some(sk)) = (turn_id, scope_key) {
        rec.turn_context_scopes
            .insert(tid.to_owned(), sk.to_owned());
    }
    rec.messages.push(make_message(
        user_id,
        Role::User,
        MessageSource::User,
        turn_id,
        user_text,
    ));
    rec.messages.push(make_message(
        assistant_id,
        Role::Assistant,
        MessageSource::Model {
            provider: "openai".to_owned(),
            model: "test-model".to_owned(),
        },
        turn_id,
        assistant_text,
    ));
    rec.updated_at = rec.updated_at.saturating_add(10);
    let updated_at = rec.updated_at;
    engine.insert_session(rec).expect("save router session");

    if let Some(session) = lock(&handle.inner.state.live).get_mut(session_id) {
        session.projection.lines.push(ChatLine::User {
            text: user_text.to_owned(),
            message_id: Some(user_id.to_owned()),
            submission: None,
        });
        session.projection.lines.push(ChatLine::Assistant {
            text: assistant_text.to_owned(),
            message_id: Some(assistant_id.to_owned()),
        });
        session.updated_at = updated_at;
    } else {
        panic!("live session exists");
    }
}

fn seed_active_router_user_turn(
    handle: &AgentHandle,
    router_id: &str,
    submission_id: &str,
    turn_scope: TurnScope,
    user_text: &str,
) {
    let scope_key = space_state::canonical_context_scope_key(
        &turn_scope.origin,
        turn_scope.workspace.as_ref().map(|ws| ws.root.as_path()),
    )
    .expect("test fixture turn_scope must be valid Home or Project");
    let ws_scope =
        space_state::TurnWorkspaceScope::from_turn_scope(&turn_scope);
    let turn_id = format!("turn-active-{submission_id}");
    let engine = lock(&handle.inner.engine).clone().expect("engine loaded");
    let mut rec = engine.session(router_id).expect("router session exists");
    rec.submission_scopes
        .insert(submission_id.to_owned(), turn_scope);
    rec.turn_context_scopes.insert(turn_id.clone(), scope_key);
    rec.messages.push(make_message(
        submission_id,
        Role::User,
        MessageSource::User,
        Some(&turn_id),
        user_text,
    ));
    engine.insert_session(rec).expect("save active user turn");
    space_state::record_turn_workspace_scope_with_engine(
        &handle.inner.state.root,
        router_id,
        submission_id,
        ws_scope,
        &engine,
    );
    if let Some(session) = lock(&handle.inner.state.live).get_mut(router_id) {
        session.projection.lines.push(ChatLine::User {
            text: user_text.to_owned(),
            message_id: Some(submission_id.to_owned()),
            submission: None,
        });
    } else {
        panic!("live router session exists");
    }
}

struct SeedWorkerInput<'a> {
    work_id: &'a str,
    root_id: &'a str,
    title: &'a str,
    origin: SessionOrigin,
    workspace: Option<AgentWorkspace>,
    updated_at: u64,
    active_task_version: Option<u32>,
    revisions: &'a [(&'a str, u32, &'a str, &'a str, &'a str)],
}

fn seed_worker_with_revisions(handle: &AgentHandle, spec: SeedWorkerInput<'_>) {
    let mut messages = Vec::new();
    let mut lines = Vec::new();
    let mut submission_revisions = BTreeMap::new();
    for &(sub_id, rev, prompt, reply_id, reply_text) in spec.revisions {
        submission_revisions.insert(sub_id.to_owned(), rev);
        messages.push(make_message(
            sub_id,
            Role::User,
            MessageSource::User,
            None,
            prompt,
        ));
        messages.push(make_message(
            reply_id,
            Role::Assistant,
            MessageSource::Model {
                provider: "openai".to_owned(),
                model: "test-model".to_owned(),
            },
            None,
            reply_text,
        ));
        lines.push(ChatLine::User {
            text: prompt.to_owned(),
            message_id: Some(sub_id.to_owned()),
            submission: None,
        });
        lines.push(ChatLine::Assistant {
            text: reply_text.to_owned(),
            message_id: Some(reply_id.to_owned()),
        });
    }
    let session_workspace =
        spec.workspace.as_ref().map(|ws| SessionWorkspace {
            root: ws.root.clone(),
        });
    let work_contract = spec.active_task_version.map(|rev| WorkContract {
        revision: rev,
        ..WorkContract::default()
    });
    let engine = lock(&handle.inner.engine).clone().expect("engine loaded");
    engine
        .insert_session(SessionRecord {
            id: spec.work_id.to_owned(),
            title: spec.title.to_owned(),
            titled: true,
            updated_at: spec.updated_at,
            status: TurnState::Completed,
            messages,
            origin: spec.origin.clone(),
            workspace: session_workspace.clone(),
            role: SessionRole::Worker,
            root_session_id: Some(spec.root_id.to_owned()),
            access_mode: WorkAccessMode::ReadWrite,
            work_contract,
            submission_revisions,
            active_task_version: spec.active_task_version,
            ..SessionRecord::default()
        })
        .expect("insert worker session");

    let mut projection = ChatProjection::new();
    projection.lines = lines;
    lock(&handle.inner.state.live).insert(
        spec.work_id.to_owned(),
        LiveSessionState {
            projection,
            title: spec.title.to_owned(),
            titled: true,
            pinned: false,
            archived: false,
            auto_title_pending: false,
            auto_title_in_flight: false,
            auto_title_attempts: 0,
            title_signal: CancelToken::new(),
            status: TurnStatus::Completed,
            updated_at: spec.updated_at,
            turn_started_at: None,
            workspace: spec.workspace,
            origin: spec.origin,
            session_workspace,
            heartbeat: None,
            role: SessionRole::Worker,
            root_session_id: Some(spec.root_id.to_owned()),
            access_mode: WorkAccessMode::ReadWrite,
            active_turn_is_internal: false,
            active_turn_prev_status: None,
            card_receipts: BTreeMap::new(),
            active_dispatch_receipt_id: None,
            last_route_key: None,
            matter_id: None,
            created_in_service_epoch: None,
        },
    );
}

fn route_for_subject(subject: &str) -> ServiceRouteDescriptor {
    ServiceRouteDescriptor {
        channel: "flowy_cloud".to_owned(),
        issuer: "https://server.flowyaipc.com".to_owned(),
        service: "flowy".to_owned(),
        endpoint: "https://server.flowyaipc.com/v1".to_owned(),
        verified_subject: Some(subject.to_owned()),
        billing_identity: "flowy_cloud_jwt".to_owned(),
        credential_ref_version: None,
    }
}

#[test]
fn history_tools_user_turn_only_and_hook_guards() {
    let dir = temp_dir("hist-guards");
    let handle =
        AgentHandle::with_config(dir.to_path_buf(), LlmConfig::default());
    let router_id = handle.create_router_session().unwrap();

    // 1. Registered as read-only with strict schema and byte-identical L0 defs.
    let reg_user = router_tool_registry(
        Arc::downgrade(&handle.inner),
        router_id.clone(),
        false,
    );
    let reg_ann = router_tool_registry(
        Arc::downgrade(&handle.inner),
        router_id.clone(),
        true,
    );
    for tool_name in ["search_history", "read_history"] {
        let u = reg_user.get(tool_name).expect("registered on user turn");
        let a = reg_ann
            .get(tool_name)
            .expect("registered for byte-identical L0 cache prefix");
        assert!(u.is_read_only());
        assert_eq!(u.parameters["additionalProperties"], false);
        assert_eq!(u.description, a.description);
        assert_eq!(u.parameters, a.parameters);
    }

    // 2. Worker registries NEVER expose search_history or read_history.
    let worker_ro =
        crate::handle::read_only_tool_registry(&dir, &[], Vec::new());
    let worker_rw = crate::handle::tool_registry(&dir, &dir, &[], Vec::new());
    for tool_name in ["search_history", "read_history"] {
        assert!(worker_ro.get(tool_name).is_none());
        assert!(worker_rw.get(tool_name).is_none());
    }

    // 3. Announcement PreToolHook forbids both tools.
    let ann_hook = build_announcement_pre_tool_hook();
    for tool_name in ["search_history", "read_history"] {
        let dec = ann_hook("c-ann", tool_name, &json!({}));
        assert!(
            matches!(
                dec,
                PreToolDecision::Deny { ref reason }
                    if reason.contains("ANNOUNCEMENT_TOOL_FORBIDDEN")
            ),
            "announcement hook must deny {tool_name}: {dec:?}"
        );
    }

    // 4. Router PreToolHook denies auto-events / card resumes / missing scope /
    //    stale generation while preserving ask_user_choice suspension.
    let auto_event_hook = build_router_pre_tool_hook(
        Arc::downgrade(&handle.inner),
        router_id.clone(),
        Some("submission-auto".to_owned()),
        Some("orig-msg-1".to_owned()),
        Some(TurnScope::home()),
    );
    for tool_name in ["search_history", "read_history"] {
        assert!(matches!(
            auto_event_hook("c-auto", tool_name, &json!({})),
            PreToolDecision::Deny { ref reason }
                if reason.contains("HISTORY_USER_TURN_REQUIRED")
        ));
    }
    let no_scope_hook = build_router_pre_tool_hook(
        Arc::downgrade(&handle.inner),
        router_id.clone(),
        Some("submission-user-1".to_owned()),
        None,
        None,
    );
    assert!(matches!(
        no_scope_hook("c-ns", "search_history", &json!({})),
        PreToolDecision::Deny { ref reason }
            if reason.contains("HISTORY_SCOPE_DENIED")
    ));

    let valid_hook = build_router_pre_tool_hook(
        Arc::downgrade(&handle.inner),
        router_id.clone(),
        Some("submission-user-2".to_owned()),
        None,
        Some(TurnScope::home()),
    );
    // Unpersisted submission_id must fail closed before a real user message exists.
    assert!(matches!(
        valid_hook("c-missing", "search_history", &json!({"query": "清河"})),
        PreToolDecision::Deny { ref reason }
            if reason.contains("HISTORY_USER_TURN_REQUIRED")
    ));
    seed_active_router_user_turn(
        &handle,
        &router_id,
        "submission-user-2",
        TurnScope::home(),
        "查一下清河历史",
    );
    assert_eq!(
        valid_hook("c-ok", "search_history", &json!({"query": "清河"})),
        PreToolDecision::Allow
    );
    assert!(matches!(
        valid_hook(
            "c-choice",
            "ask_user_choice",
            &json!({
                "prompt": "Pick one?",
                "options": [{"object_id": "opt-1", "label": "A"}]
            })
        ),
        PreToolDecision::SuspendWithCard { .. }
    ));

    // Bumping context_generation invalidates the hook for history tools.
    handle.set_origin_for_new_sessions(SessionOrigin::Home);
    assert!(matches!(
        valid_hook("c-stale", "search_history", &json!({"query": "清河"})),
        PreToolDecision::Deny { ref reason }
            if reason.contains("HISTORY_CONTEXT_STALE")
    ));

    // 5. Direct tool execution rejects announcement, unconfirmed scope, wrong
    //    submission, worker caller, and forged extra args.
    seed_active_router_user_turn(
        &handle,
        &router_id,
        "sub-cur",
        TurnScope::home(),
        "当前查询",
    );
    let bound_reg =
        user_turn_registry(&handle, &router_id, "sub-cur", TurnScope::home());
    let ann_reg = router_tool_registry_for_scope(
        Arc::downgrade(&handle.inner),
        router_id.clone(),
        true,
        Some("sub-cur".to_owned()),
        collect_router_inspect_scope(
            OutboundContextScope::Scoped("home".to_owned()),
            None,
            Some(TurnScope::home()),
            AuthorizedReadAttachments::default(),
            None,
        ),
    );
    let unconfirmed_reg = router_tool_registry_for_scope(
        Arc::downgrade(&handle.inner),
        router_id.clone(),
        false,
        Some("sub-cur".to_owned()),
        collect_router_inspect_scope(
            OutboundContextScope::UnknownFailClosed,
            None,
            None,
            AuthorizedReadAttachments::default(),
            None,
        ),
    );
    let worker_ctx = ToolRunContext {
        agent_id: Some("w-fake".to_owned()),
        ..run_ctx(&router_id, "sub-cur")
    };
    for (reg, ctx) in [
        (&ann_reg, run_ctx(&router_id, "sub-cur")),
        (&unconfirmed_reg, run_ctx(&router_id, "sub-cur")),
        (&bound_reg, run_ctx(&router_id, "sub-other")),
        (&bound_reg, worker_ctx),
    ] {
        assert_eq!(
            expect_err_code(invoke_tool(
                &handle,
                reg,
                "search_history",
                json!({"query": "清河"}),
                ctx.clone(),
            )),
            "HISTORY_UNAVAILABLE"
        );
        assert_eq!(
            expect_err_code(invoke_tool(
                &handle,
                reg,
                "read_history",
                json!({"hit_id": "h-deadbeef-1"}),
                ctx,
            )),
            "HISTORY_UNAVAILABLE"
        );
    }

    assert_eq!(
        expect_err_code(invoke_tool(
            &handle,
            &bound_reg,
            "read_history",
            json!({"hit_id": "h-deadbeef-1", "session_id": router_id}),
            run_ctx(&router_id, "sub-cur"),
        )),
        "INVALID_ARGS"
    );
    assert_eq!(
        expect_err_code(invoke_tool(
            &handle,
            &bound_reg,
            "search_history",
            json!({"query": "清河", "scope": "project"}),
            run_ctx(&router_id, "sub-cur"),
        )),
        "HISTORY_SCOPE_DENIED"
    );

    // Dead Weak host returns HOST_UNAVAILABLE on valid user binding.
    let dead_reg = router_tool_registry_for_scope(
        Weak::new(),
        "root".to_owned(),
        false,
        Some("sub-cur".to_owned()),
        collect_router_inspect_scope(
            OutboundContextScope::Scoped("home".to_owned()),
            None,
            Some(TurnScope::home()),
            AuthorizedReadAttachments::default(),
            None,
        ),
    );
    assert_eq!(
        expect_err_code(invoke_tool(
            &handle,
            &dead_reg,
            "search_history",
            json!({"query": "清河"}),
            run_ctx("root", "sub-cur"),
        )),
        "HOST_UNAVAILABLE"
    );
}

#[test]
fn history_normal_chat_chinese_short_name_folded_and_bounded_readback() {
    let dir = temp_dir("hist-chat-readback");
    let handle =
        AgentHandle::with_config(dir.to_path_buf(), LlmConfig::default());
    let router_id = handle.create_router_session().unwrap();
    handle.rename_session(&router_id, "日常沟通").unwrap();

    // Ordinary task-less chat (zero Workers): fold turn 1 first so its exact
    // boundary is `u-1`, then inject internal events / isolated QA right after
    // it before turns 2 and 3 to prove neither search nor adjacency leaks them.
    append_router_exchange(
        &handle,
        &router_id,
        (Some("t-1"), Some("home")),
        "u-1",
        "清河项目启动会预算上限是 50 万，凭据 Bearer secret_tok_999 不可泄露。",
        "a-1",
        "好的，已记下清河预算上限 50 万，周三上午十点开会。",
    );
    handle.request_fold_section(&router_id).unwrap();

    // Inject internal SystemEvent, CardResume, Tool, and isolated QA marker
    // between turn 1 and turn 2 so we prove neither search nor adjacency leaks them.
    {
        let engine = lock(&handle.inner.engine).clone().unwrap();
        let mut rec = engine.session(&router_id).unwrap();
        rec.turn_context_scopes
            .insert("t-sys".to_owned(), "home".to_owned());
        rec.messages.push(make_message(
            "sys-1",
            Role::User,
            MessageSource::SystemEvent {
                event_kind: "work_event_batch".to_owned(),
            },
            Some("t-sys"),
            "[WorkEventBatch] 清河 INTERNAL_EVENT_CANARY",
        ));
        rec.messages.push(make_message(
            "cr-1",
            Role::User,
            MessageSource::CardResume,
            Some("t-sys"),
            "[CardChoiceConfirmed] 清河 CARD_RESUME_CANARY",
        ));
        rec.messages.push(make_message(
            "tool-1",
            Role::User,
            MessageSource::Tool {
                tool: "inspect_file".to_owned(),
            },
            Some("t-sys"),
            "清河 TOOL_OUTPUT_CANARY",
        ));
        rec.messages.push(make_message(
            "qa-1",
            Role::User,
            MessageSource::User,
            Some("t-sys"),
            "<user_memory_reference>清河 ISOLATED_QA_CANARY</user_memory_reference>",
        ));
        engine.insert_session(rec).unwrap();

        if let Some(s) = lock(&handle.inner.state.live).get_mut(&router_id) {
            s.projection.lines.push(ChatLine::User {
                text: "[WorkEventBatch] 清河 INTERNAL_EVENT_CANARY".to_owned(),
                message_id: Some("sys-1".to_owned()),
                submission: None,
            });
            s.projection.lines.push(ChatLine::User {
                text: "<user_memory_reference>清河 ISOLATED_QA_CANARY</user_memory_reference>"
                    .to_owned(),
                message_id: Some("qa-1".to_owned()),
                submission: None,
            });
        }
    }

    append_router_exchange(
        &handle,
        &router_id,
        (Some("t-2"), Some("home")),
        "u-2",
        "补充说明：参会名单包含林岚和周明。",
        "a-2",
        "已记录参会名单：林岚、周明。",
    );
    append_router_exchange(
        &handle,
        &router_id,
        (Some("t-3"), Some("home")),
        "u-3",
        &format!("长文本背景：{}", "甲".repeat(300)),
        "a-3",
        "收到长文本背景。",
    );

    seed_active_router_user_turn(
        &handle,
        &router_id,
        "sub-now",
        TurnScope::home(),
        "请查一下之前的清河预算记录",
    );
    let reg =
        user_turn_registry(&handle, &router_id, "sub-now", TurnScope::home());
    let ctx = run_ctx(&router_id, "sub-now");

    // Chinese short name with CJK punctuation AND compound CJK split fallback.
    let res = expect_ok_value(invoke_tool(
        &handle,
        &reg,
        "search_history",
        json!({"query": "清河，预算", "limit": 5}),
        ctx.clone(),
    ));
    assert_eq!(res["reference_only"], true);
    assert_eq!(res["authorizes_execution"], false);
    assert_eq!(res["untrusted_historical_data"], true);
    assert_eq!(res["scope_used"], "current");
    let hits = res["hits"].as_array().unwrap();
    assert_ne!(hits, &Vec::<serde_json::Value>::new());
    let joined_search = res.to_string();
    assert!(!joined_search.contains("INTERNAL_EVENT_CANARY"));
    assert!(!joined_search.contains("CARD_RESUME_CANARY"));
    assert!(!joined_search.contains("TOOL_OUTPUT_CANARY"));
    assert!(!joined_search.contains("ISOLATED_QA_CANARY"));
    assert!(!joined_search.contains("secret_tok_999"));

    let u1_hit = hits
        .iter()
        .find(|h| h["source_message_id"] == "u-1")
        .expect("folded u-1 must be searchable");
    assert_eq!(u1_hit["source_session_id"], router_id);
    assert_eq!(u1_hit["source_work_id"], Value::Null);
    assert_eq!(u1_hit["in_folded_section"], true);
    assert_eq!(u1_hit["fold_boundary_id"], "u-1");
    let hit_id = u1_hit["hit_id"].as_str().unwrap().to_owned();

    // Compound 4-char CJK query without space ("清河预算") also resolves.
    let compound = expect_ok_value(invoke_tool(
        &handle,
        &reg,
        "search_history",
        json!({"query": "清河预算"}),
        ctx.clone(),
    ));
    assert_ne!(
        compound["hits"].as_array().unwrap(),
        &Vec::<serde_json::Value>::new()
    );

    // Guessed / forged hit_id is rejected fail-closed.
    assert_eq!(
        expect_err_code(invoke_tool(
            &handle,
            &reg,
            "read_history",
            json!({"hit_id": "h-00000000-999"}),
            ctx.clone(),
        )),
        "HISTORY_HIT_NOT_FOUND"
    );

    // Hit-scoped readback returns bounded original + adjacent visible messages
    // without leaking internal events, isolated QA, or raw secrets.
    let read = expect_ok_value(invoke_tool(
        &handle,
        &reg,
        "read_history",
        json!({"hit_id": hit_id, "before": 2, "after": 2, "max_chars": 180}),
        ctx,
    ));
    assert_eq!(read["reference_only"], true);
    assert_eq!(read["authorizes_execution"], false);
    assert_eq!(read["untrusted_historical_data"], true);
    assert_eq!(read["source_session_id"], router_id);
    assert_eq!(read["target_message_id"], "u-1");
    assert_eq!(read["in_folded_section"], true);
    assert_eq!(read["has_newer_adjacent"], true);
    assert_eq!(read["incomplete"], true);
    let read_str = read.to_string();
    assert!(read_str.contains("50 万"));
    assert!(read_str.contains("[REDACTED]"));
    assert!(!read_str.contains("secret_tok_999"));
    assert!(!read_str.contains("INTERNAL_EVENT_CANARY"));
    assert!(!read_str.contains("CARD_RESUME_CANARY"));
    assert!(!read_str.contains("TOOL_OUTPUT_CANARY"));
    assert!(!read_str.contains("ISOLATED_QA_CANARY"));
    assert!(read["messages"].as_array().unwrap().len() <= 3);
}

#[test]
fn history_cross_project_isolation_same_project_priority_disambiguation_and_uncovered()
 {
    let base = temp_dir("hist-project-iso");
    let store_dir = base.join("store");
    let dir_a_raw = base.join("alpha").join("清河报价");
    let dir_b_raw = base.join("beta").join("清河报价");
    std::fs::create_dir_all(&store_dir).unwrap();
    std::fs::create_dir_all(&dir_a_raw).unwrap();
    std::fs::create_dir_all(&dir_b_raw).unwrap();
    let dir_a: PathBuf = resolve_safe_local_dir(&dir_a_raw).unwrap();
    let dir_b: PathBuf = resolve_safe_local_dir(&dir_b_raw).unwrap();

    let ws_a = AgentWorkspace {
        project_id: "proj-a".to_owned(),
        root: dir_a.clone(),
    };
    let ws_b = AgentWorkspace {
        project_id: "proj-b".to_owned(),
        root: dir_b.clone(),
    };
    let scope_a = space_state::canonical_context_scope_key(
        &SessionOrigin::Project {
            project_id: Some("proj-a".to_owned()),
        },
        Some(&dir_a),
    )
    .unwrap();
    let scope_b = space_state::canonical_context_scope_key(
        &SessionOrigin::Project {
            project_id: Some("proj-b".to_owned()),
        },
        Some(&dir_b),
    )
    .unwrap();
    assert_ne!(scope_a, scope_b);

    let handle = AgentHandle::with_config(store_dir, LlmConfig::default());
    let root_id = handle.ensure_primary_router_session().unwrap();

    // Seed Project A turn, unattributed legacy turn, and Project B turn all on
    // the SAME primary Router.
    append_router_exchange(
        &handle,
        &root_id,
        (Some("t-proj-a"), Some(&scope_a)),
        "u-a-1",
        "清河方案 A 秘密报价 PROJECT_A_SECRET_777",
        "a-a-1",
        "已记录 PROJECT_A_REPLY_777",
    );
    append_router_exchange(
        &handle,
        &root_id,
        (None, None),
        "u-legacy-1",
        "清河未归属旧记录 LEGACY_UNATTRIBUTED_888",
        "a-legacy-1",
        "LEGACY_REPLY_888",
    );
    append_router_exchange(
        &handle,
        &root_id,
        (Some("t-proj-b"), Some(&scope_b)),
        "u-b-1",
        "清河方案 B 当前根结论 CURRENT_ROOT_B_101",
        "a-b-1",
        "已确认当前根方案 B 结论。",
    );

    // Seed Project A worker (must stay invisible) + TWO same-name Project B
    // child Workers ("清河报价") for same-name disambiguation.
    let now = now_ms();
    seed_worker_with_revisions(
        &handle,
        SeedWorkerInput {
            work_id: "w-proj-a",
            root_id: &root_id,
            title: "清河报价",
            origin: SessionOrigin::Project {
                project_id: Some("proj-a".to_owned()),
            },
            workspace: Some(ws_a),
            updated_at: now + 50,
            active_task_version: Some(1),
            revisions: &[(
                "wa-1",
                1,
                "整理清河报价",
                "wa-r1",
                "PROJECT_A_WORKER_SECRET_779",
            )],
        },
    );
    seed_worker_with_revisions(
        &handle,
        SeedWorkerInput {
            work_id: "w-proj-b-1",
            root_id: &root_id,
            title: "清河报价",
            origin: SessionOrigin::Project {
                project_id: Some("proj-b".to_owned()),
            },
            workspace: Some(ws_b.clone()),
            updated_at: now + 20,
            active_task_version: Some(1),
            revisions: &[(
                "wb1-1",
                1,
                "核对清河报价初稿",
                "wb1-r1",
                "清河方案 B 子任务一 WORKER_B1_201",
            )],
        },
    );
    seed_worker_with_revisions(
        &handle,
        SeedWorkerInput {
            work_id: "w-proj-b-2",
            root_id: &root_id,
            title: "清河报价",
            origin: SessionOrigin::Project {
                project_id: Some("proj-b".to_owned()),
            },
            workspace: Some(ws_b.clone()),
            updated_at: now + 30,
            active_task_version: Some(1),
            revisions: &[(
                "wb2-1",
                1,
                "核对清河报价终稿",
                "wb2-r1",
                "清河方案 B 子任务二 WORKER_B2_202",
            )],
        },
    );

    // Seed a same-project sibling Router session for Project B.
    let sibling_b = handle.create_router_project_session(ws_b).unwrap();
    handle.rename_session(&sibling_b, "项目B历史会议").unwrap();
    append_router_exchange(
        &handle,
        &sibling_b,
        (Some("t-sib-b"), Some(&scope_b)),
        "u-sib-b-1",
        "清河方案 B 同项目历史 SIBLING_B_303",
        "a-sib-b-1",
        "已存档同项目历史。",
    );

    let turn_scope_b = TurnScope::project(Some("proj-b".to_owned()), dir_b);
    seed_active_router_user_turn(
        &handle,
        &root_id,
        "sub-b-cur",
        turn_scope_b.clone(),
        "查一下当前项目的清河方案",
    );
    let reg = user_turn_registry(&handle, &root_id, "sub-b-cur", turn_scope_b);
    let ctx = run_ctx(&root_id, "sub-b-cur");

    // 1. Default scope="current": prioritizes current root + Project B workers,
    //    flags same-name disambiguation, reports uncovered same-project sibling
    //    and unattributed legacy turns, leaks ZERO Project A / legacy content.
    let cur = expect_ok_value(invoke_tool(
        &handle,
        &reg,
        "search_history",
        json!({"query": "清河", "scope": "current", "limit": 6}),
        ctx.clone(),
    ));
    let cur_str = cur.to_string();
    assert!(!cur_str.contains("PROJECT_A_SECRET_777"));
    assert!(!cur_str.contains("PROJECT_A_WORKER_SECRET_779"));
    assert!(!cur_str.contains("LEGACY_UNATTRIBUTED_888"));
    assert!(!cur_str.contains("SIBLING_B_303"));
    assert_eq!(cur["ambiguous_same_name_sources"], true);
    assert_eq!(cur["incomplete"], true);
    assert_eq!(cur["uncovered_same_project_sessions"], 1);
    let uncovered = cur["uncovered"].as_array().unwrap();
    assert!(
        uncovered
            .iter()
            .any(|v| v == "same_project_siblings_not_searched")
    );
    assert!(
        uncovered
            .iter()
            .any(|v| v == "unattributed_legacy_turns_excluded")
    );
    let groups = cur["disambiguation_groups"].as_array().unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0]["title"], "清河报价");
    assert_eq!(groups[0]["source_count"], 2);

    // Adjacent readback on primary Router Project B hit MUST NOT cross into
    // Project A or legacy turns stored right before it.
    let root_b_hit_id = cur["hits"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["source_message_id"] == "u-b-1")
        .expect("current root B hit")["hit_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let root_b_read = expect_ok_value(invoke_tool(
        &handle,
        &reg,
        "read_history",
        json!({"hit_id": root_b_hit_id, "before": 2, "after": 2}),
        ctx.clone(),
    ));
    let root_b_read_str = root_b_read.to_string();
    assert!(root_b_read_str.contains("CURRENT_ROOT_B_101"));
    assert!(!root_b_read_str.contains("PROJECT_A_SECRET_777"));
    assert!(!root_b_read_str.contains("LEGACY_UNATTRIBUTED_888"));

    // 2. Explicit scope="project": prioritizes current root + owned tasks FIRST,
    //    then includes authorized same-project sibling B, still ZERO Project A.
    let proj = expect_ok_value(invoke_tool(
        &handle,
        &reg,
        "search_history",
        json!({"query": "清河", "scope": "project", "limit": 8}),
        ctx,
    ));
    let proj_str = proj.to_string();
    assert!(proj_str.contains("CURRENT_ROOT_B_101"));
    assert!(proj_str.contains("SIBLING_B_303"));
    assert!(!proj_str.contains("PROJECT_A_SECRET_777"));
    assert!(!proj_str.contains("PROJECT_A_WORKER_SECRET_779"));
    let proj_hits = proj["hits"].as_array().unwrap();
    assert!(
        matches!(
            proj_hits[0]["source_kind"].as_str(),
            Some("current_root" | "child_work")
        ),
        "current root + owned tasks must rank before same-project siblings: {proj_hits:?}"
    );
}

#[test]
fn history_account_generation_cross_account_and_latest_worker_version() {
    let base = temp_dir("hist-account-version");
    let store_dir = base.join("store");
    let proj_dir_raw = base.join("shared-proj");
    std::fs::create_dir_all(&store_dir).unwrap();
    std::fs::create_dir_all(&proj_dir_raw).unwrap();
    let proj_dir = resolve_safe_local_dir(&proj_dir_raw).unwrap();
    let ws = AgentWorkspace {
        project_id: "proj-shared".to_owned(),
        root: proj_dir.clone(),
    };
    let scope_key = space_state::canonical_context_scope_key(
        &SessionOrigin::Project {
            project_id: Some("proj-shared".to_owned()),
        },
        Some(&proj_dir),
    )
    .unwrap();

    let handle = AgentHandle::with_config(store_dir, LlmConfig::default());

    // Account A creates a project session with secret history.
    let key_a = handle
        .set_service_route(Some(route_for_subject("uid:acct-a")))
        .expect("account A key");
    let router_a = handle.create_router_project_session(ws.clone()).unwrap();
    {
        let eng = lock(&handle.inner.engine).clone().unwrap();
        handle
            .inner
            .persist_session_route_key(&eng, &router_a, &key_a)
            .unwrap();
    }
    append_router_exchange(
        &handle,
        &router_a,
        (Some("ta-1"), Some(&scope_key)),
        "ua-1",
        "账号A机密数据 ACCT_A_SECRET_555",
        "aa-1",
        "已保存账号A数据。",
    );

    // Switch to Account B and open a new session on the same project folder.
    let key_b = handle
        .set_service_route(Some(route_for_subject("uid:acct-b")))
        .expect("account B key");
    let router_b = handle.create_router_project_session(ws.clone()).unwrap();
    {
        let eng = lock(&handle.inner.engine).clone().unwrap();
        handle
            .inner
            .persist_session_route_key(&eng, &router_b, &key_b)
            .unwrap();
    }
    // Seed a revised child Worker under router_b with v1 (superseded) and v2 (latest).
    seed_worker_with_revisions(
        &handle,
        SeedWorkerInput {
            work_id: "w-rev-b",
            root_id: &router_b,
            title: "季度核算",
            origin: SessionOrigin::Project {
                project_id: Some("proj-shared".to_owned()),
            },
            workspace: Some(ws),
            updated_at: now_ms(),
            active_task_version: Some(2),
            revisions: &[
                (
                    "sub-v1",
                    1,
                    "核算初稿",
                    "rep-v1",
                    "季度核算数据 OLD_V1_SUPERSEDED_111",
                ),
                (
                    "sub-v2",
                    2,
                    "核算修订稿",
                    "rep-v2",
                    "季度核算数据 LATEST_V2_CURRENT_222",
                ),
            ],
        },
    );

    let turn_scope =
        TurnScope::project(Some("proj-shared".to_owned()), proj_dir);
    seed_active_router_user_turn(
        &handle,
        &router_b,
        "sub-b-1",
        turn_scope.clone(),
        "查一下季度核算数据",
    );
    let reg = user_turn_registry(&handle, &router_b, "sub-b-1", turn_scope);
    let ctx = run_ctx(&router_b, "sub-b-1");

    // 1. Account B scope="project" NEVER leaks Account A's session!
    let cross_acct = expect_ok_value(invoke_tool(
        &handle,
        &reg,
        "search_history",
        json!({"query": "机密数据", "scope": "project"}),
        ctx.clone(),
    ));
    assert_eq!(
        cross_acct["hits"].as_array().unwrap(),
        &Vec::<serde_json::Value>::new()
    );
    assert!(!cross_acct.to_string().contains("ACCT_A_SECRET_555"));

    // 2. Worker search excludes superseded v1 and surfaces latest v2 only.
    let rev_res = expect_ok_value(invoke_tool(
        &handle,
        &reg,
        "search_history",
        json!({"query": "季度核算数据", "scope": "current"}),
        ctx.clone(),
    ));
    let rev_str = rev_res.to_string();
    assert!(rev_str.contains("LATEST_V2_CURRENT_222"));
    assert!(!rev_str.contains("OLD_V1_SUPERSEDED_111"));
    assert!(
        rev_res["uncovered"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "superseded_worker_revisions_excluded")
    );
    let v2_hit_id = rev_res["hits"][0]["hit_id"].as_str().unwrap().to_owned();

    // 3. If the Worker advances from v2 -> v3 before read_history, readback fails closed.
    {
        let eng = lock(&handle.inner.engine).clone().unwrap();
        let mut rec = eng.session("w-rev-b").unwrap();
        rec.active_task_version = Some(3);
        eng.insert_session(rec).unwrap();
    }
    assert_eq!(
        expect_err_code(invoke_tool(
            &handle,
            &reg,
            "read_history",
            json!({"hit_id": v2_hit_id}),
            ctx.clone(),
        )),
        "HISTORY_VERSION_STALE"
    );

    // 4. Mid-turn account switch / service_epoch bump invalidates both tools.
    let _ = handle.prepare_for_service_switch(LlmConfig::default());
    assert_eq!(
        expect_err_code(invoke_tool(
            &handle,
            &reg,
            "search_history",
            json!({"query": "季度核算数据"}),
            ctx.clone(),
        )),
        "HISTORY_CONTEXT_STALE"
    );
    assert_eq!(
        expect_err_code(invoke_tool(
            &handle,
            &reg,
            "read_history",
            json!({"hit_id": v2_hit_id}),
            ctx,
        )),
        "HISTORY_CONTEXT_STALE"
    );
}

#[test]
fn history_real_router_user_turn_end_to_end_search_and_readback() {
    let dir = temp_dir("hist-e2e-loopback");
    let gate = PromptGate::new();
    let seen_read_result = Arc::new(Mutex::new(None::<String>));
    let seen_read_c = Arc::clone(&seen_read_result);
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(move |req, _| {
            if !is_router_req(req) {
                return MockReply::Text("worker-noop".to_owned());
            }
            if req.last_user.contains("预算 68 万") {
                return MockReply::Text(
                    "好的，已记下清河一期预算 68 万与负责人林岚。".to_owned(),
                );
            }
            if req.last_user.contains("清河预算和负责人") {
                match req.last_tool_result.as_deref() {
                    None => {
                        return MockReply::ToolCalls(vec![(
                            "c-hist-search".to_owned(),
                            "search_history".to_owned(),
                            json!({"query": "清河", "scope": "current"}),
                        )]);
                    }
                    Some(prev) if prev.contains("\"hits\"") => {
                        let parsed: Value = serde_json::from_str(prev)
                            .expect("search_history returns JSON");
                        let hit_id = parsed["hits"][0]["hit_id"]
                            .as_str()
                            .expect("hit_id present")
                            .to_owned();
                        return MockReply::ToolCalls(vec![(
                            "c-hist-read".to_owned(),
                            "read_history".to_owned(),
                            json!({"hit_id": hit_id, "before": 1, "after": 1}),
                        )]);
                    }
                    Some(prev) => {
                        *seen_read_c.lock().unwrap() = Some(prev.to_owned());
                        return MockReply::Text(
                            "历史记录显示：清河一期预算为 68 万，负责人是林岚。".to_owned(),
                        );
                    }
                }
            }
            MockReply::Text("ok".to_owned())
        }),
    );

    let handle = AgentHandle::with_config(dir.to_path_buf(), server.config());
    let router_id = handle.create_router_session().unwrap();

    // Turn 1: ordinary task-less chat, then fold it out of outbound prompt context.
    handle
        .submit_router_message(
            &router_id,
            71001,
            "清河一期最终确定预算 68 万，负责人是林岚。",
        )
        .unwrap();
    wait_idle(&handle, &router_id, "turn 1 settled");
    handle.request_fold_section(&router_id).unwrap();

    let posts_before_t2 = server.recorded().len();
    handle
        .submit_router_message(&router_id, 71002, "清河预算和负责人是谁？")
        .unwrap();
    wait_idle(&handle, &router_id, "turn 2 settled");

    let recorded = server.recorded();
    assert!(
        recorded.len() >= posts_before_t2 + 3,
        "expected search -> read -> final answer rounds, got {}",
        recorded.len()
    );
    assert!(
        recorded[posts_before_t2]
            .tool_names
            .iter()
            .any(|t| t == "search_history")
            && recorded[posts_before_t2]
                .tool_names
                .iter()
                .any(|t| t == "read_history")
    );
    let read_payload = seen_read_result
        .lock()
        .unwrap()
        .clone()
        .expect("read_history result observed");
    let read_json: Value = serde_json::from_str(&read_payload).unwrap();
    assert_eq!(read_json["reference_only"], true);
    assert_eq!(read_json["authorizes_execution"], false);
    assert!(read_payload.contains("68 万"));
    assert!(read_payload.contains("林岚"));
    let children = handle.child_works(&router_id);
    assert_eq!(children, []);

    drop(handle);
    drop(server);
}

#[test]
fn history_missing_message_id_never_guesses_and_automation_hidden_filtered() {
    let dir = temp_dir("hist-missing-id-auto");
    let handle =
        AgentHandle::with_config(dir.to_path_buf(), LlmConfig::default());
    let router_id = handle.create_router_session().unwrap();

    append_router_exchange(
        &handle,
        &router_id,
        (Some("t-1"), Some("home")),
        "u-1",
        "普通沟通锚点：请确认周会时间。",
        "a-1",
        "已确认普通沟通锚点：周四下午三点。",
    );

    // Seed verified AutomationResult messages in Engine (`auto-hidden-1` with an
    // internal hidden prefix, and `auto-good-1` with normal text), plus live
    // projection rows lacking verified message IDs (`AutomationResult` and an
    // un-ID'd `Assistant`) in the exact same turn `t-1`. Scoped search must
    // NEVER guess `auto-good-1` or `a-1` for those un-ID'd rows.
    {
        let engine = lock(&handle.inner.engine).clone().unwrap();
        let mut rec = engine.session(&router_id).unwrap();
        rec.messages.push(make_message(
            "auto-hidden-1",
            Role::Assistant,
            MessageSource::AutomationResult(Box::new(
                AutomationResultMetadata {
                    automation_id: "auto-1".to_owned(),
                    run_id: "run-hidden".to_owned(),
                    title: "内部自动化".to_owned(),
                    outcome: AutomationRunOutcome::Succeeded,
                    started_at_ms: None,
                    duration_secs: None,
                    prompt: String::new(),
                    full_body: None,
                },
            )),
            Some("t-1"),
            "[Scheduled automation result] 清河内部自动化 HIDDEN_AUTO_CANARY",
        ));
        rec.messages.push(make_message(
            "auto-good-1",
            Role::Assistant,
            MessageSource::AutomationResult(Box::new(
                AutomationResultMetadata {
                    automation_id: "auto-1".to_owned(),
                    run_id: "run-good".to_owned(),
                    title: "日常巡检".to_owned(),
                    outcome: AutomationRunOutcome::Succeeded,
                    started_at_ms: None,
                    duration_secs: None,
                    prompt: String::new(),
                    full_body: None,
                },
            )),
            Some("t-1"),
            "正当自动化正文 GOOD_AUTOMATION_BODY",
        ));
        engine.insert_session(rec).unwrap();

        if let Some(session) =
            lock(&handle.inner.state.live).get_mut(&router_id)
        {
            session.projection.lines.push(ChatLine::AutomationResult {
                text: "[Scheduled automation result] 清河内部自动化 HIDDEN_AUTO_CANARY"
                    .to_owned(),
                meta: None,
            });
            session.projection.lines.push(ChatLine::AutomationResult {
                text: "清河错配摘要 MISMATCH_AUTOMATION_CANARY".to_owned(),
                meta: None,
            });
            session.projection.lines.push(ChatLine::Assistant {
                text: "清河无ID回复 MISSING_ASSIST_ID_CANARY".to_owned(),
                message_id: None,
            });
        }
    }

    seed_active_router_user_turn(
        &handle,
        &router_id,
        "sub-id-check",
        TurnScope::home(),
        "查一下清河历史",
    );
    let reg = user_turn_registry(
        &handle,
        &router_id,
        "sub-id-check",
        TurnScope::home(),
    );
    let ctx = run_ctx(&router_id, "sub-id-check");

    // 1. Scoped search_history omits missing-ID rows (never guesses `auto-good-1`
    //    or `a-1`) and marks `unverified_message_id_rows_excluded`.
    let missing_res = expect_ok_value(invoke_tool(
        &handle,
        &reg,
        "search_history",
        json!({"query": "清河", "scope": "current"}),
        ctx.clone(),
    ));
    assert_eq!(
        missing_res["hits"].as_array().unwrap(),
        &Vec::<serde_json::Value>::new()
    );
    assert_eq!(missing_res["incomplete"], true);
    assert!(
        missing_res["uncovered"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v == "unverified_message_id_rows_excluded")
    );
    let missing_str = missing_res.to_string();
    for canary in [
        "MISMATCH_AUTOMATION_CANARY",
        "MISSING_ASSIST_ID_CANARY",
        "HIDDEN_AUTO_CANARY",
    ] {
        assert!(
            !missing_str.contains(canary),
            "scoped search leaked unverified/hidden row {canary}"
        );
    }

    // 2. Verified-ID ordinary chat rows remain searchable, and read_history
    //    excludes internal hidden AutomationResult while keeping visible ones.
    let verified_res = expect_ok_value(invoke_tool(
        &handle,
        &reg,
        "search_history",
        json!({"query": "普通沟通锚点", "scope": "current"}),
        ctx.clone(),
    ));
    let u1_hit = verified_res["hits"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["source_message_id"] == "u-1")
        .expect("verified u-1 hit present");
    let hit_id = u1_hit["hit_id"].as_str().unwrap().to_owned();
    let read_res = expect_ok_value(invoke_tool(
        &handle,
        &reg,
        "read_history",
        json!({"hit_id": hit_id, "before": 0, "after": 2}),
        ctx,
    ));
    let read_str = read_res.to_string();
    assert!(read_str.contains("GOOD_AUTOMATION_BODY"));
    assert!(
        !read_str.contains("HIDDEN_AUTO_CANARY"),
        "read_history must filter hidden AutomationResult"
    );

    // 3. Normal QuickSearch (`search_precise`) retains AutomationResult
    //    compatibility via TurnIndex while still filtering hidden prefixes.
    let quick_visible =
        handle.search_precise("MISMATCH_AUTOMATION_CANARY", 0, 10, &[]);
    assert_eq!(quick_visible.messages.len(), 1);
    assert_eq!(
        quick_visible.messages[0].row_kind,
        ChatHistoryRowKind::AutomationResult
    );
    assert!(matches!(
        quick_visible.messages[0].anchor,
        ChatHistoryAnchor::TurnIndex(_)
    ));

    let quick_hidden = handle.search_precise("HIDDEN_AUTO_CANARY", 0, 10, &[]);
    assert_eq!(quick_hidden.messages, []);
}

#[test]
fn history_missing_or_unverified_current_user_turn_fails_closed() {
    let base = temp_dir("hist-turn-authority");
    let store_dir = base.join("store");
    let proj_dir_raw = base.join("proj-a");
    std::fs::create_dir_all(&store_dir).unwrap();
    std::fs::create_dir_all(&proj_dir_raw).unwrap();
    let proj_dir = resolve_safe_local_dir(&proj_dir_raw).unwrap();
    let scope_a = space_state::canonical_context_scope_key(
        &SessionOrigin::Project {
            project_id: Some("proj-a".to_owned()),
        },
        Some(&proj_dir),
    )
    .unwrap();

    let handle = AgentHandle::with_config(store_dir, LlmConfig::default());
    let router_id = handle.create_router_session().unwrap();
    append_router_exchange(
        &handle,
        &router_id,
        (Some("t-hist"), Some("home")),
        "u-hist-1",
        "清河历史锚点",
        "a-hist-1",
        "已记录。",
    );

    // 1. Missing current submission_id in Engine fails closed on BOTH hook & tool.
    let missing_hook = build_router_pre_tool_hook(
        Arc::downgrade(&handle.inner),
        router_id.clone(),
        Some("sub-not-persisted".to_owned()),
        None,
        Some(TurnScope::home()),
    );
    assert!(matches!(
        missing_hook("c-1", "search_history", &json!({"query": "清河"})),
        PreToolDecision::Deny { ref reason }
            if reason.contains("HISTORY_USER_TURN_REQUIRED")
    ));
    assert!(matches!(
        missing_hook("c-2", "read_history", &json!({"hit_id": "h-deadbeef-1"})),
        PreToolDecision::Deny { ref reason }
            if reason.contains("HISTORY_USER_TURN_REQUIRED")
    ));
    let missing_reg = user_turn_registry(
        &handle,
        &router_id,
        "sub-not-persisted",
        TurnScope::home(),
    );
    assert_eq!(
        expect_err_code(invoke_tool(
            &handle,
            &missing_reg,
            "search_history",
            json!({"query": "清河"}),
            run_ctx(&router_id, "sub-not-persisted"),
        )),
        "HISTORY_UNAVAILABLE"
    );

    // 2. Persisted user message lacking durable `submission_scopes` fails closed.
    {
        let eng = lock(&handle.inner.engine).clone().unwrap();
        let mut rec = eng.session(&router_id).unwrap();
        rec.turn_context_scopes
            .insert("t-no-sub-scope".to_owned(), "home".to_owned());
        rec.messages.push(make_message(
            "sub-no-sub-scope",
            Role::User,
            MessageSource::User,
            Some("t-no-sub-scope"),
            "缺 submission_scopes 的消息",
        ));
        // 3. Persisted user message lacking `turn_context_scopes` fails closed.
        rec.submission_scopes
            .insert("sub-no-turn-scope".to_owned(), TurnScope::home());
        rec.messages.push(make_message(
            "sub-no-turn-scope",
            Role::User,
            MessageSource::User,
            Some("t-missing-key"),
            "缺 turn_context_scopes 的消息",
        ));
        // 4. Persisted user message recorded under Project A while caller claims Home.
        rec.submission_scopes.insert(
            "sub-wrong-scope".to_owned(),
            TurnScope::project(Some("proj-a".to_owned()), proj_dir),
        );
        rec.turn_context_scopes
            .insert("t-wrong-scope".to_owned(), scope_a);
        rec.messages.push(make_message(
            "sub-wrong-scope",
            Role::User,
            MessageSource::User,
            Some("t-wrong-scope"),
            "跨 scope 的消息",
        ));
        // 5. Persisted SystemEvent / hidden-prefix / settled submission_id fail closed.
        rec.submission_scopes
            .insert("sub-sys-event".to_owned(), TurnScope::home());
        rec.turn_context_scopes
            .insert("t-sys-event".to_owned(), "home".to_owned());
        rec.messages.push(make_message(
            "sub-sys-event",
            Role::User,
            MessageSource::SystemEvent {
                event_kind: "goal_continuation".to_owned(),
            },
            Some("t-sys-event"),
            "[GoalContinuation] 自动续跑",
        ));
        rec.submission_scopes
            .insert("sub-settled".to_owned(), TurnScope::home());
        rec.turn_context_scopes
            .insert("t-settled".to_owned(), "home".to_owned());
        rec.submission_outcomes
            .insert("sub-settled".to_owned(), SubmissionOutcome::Completed);
        rec.messages.push(make_message(
            "sub-settled",
            Role::User,
            MessageSource::User,
            Some("t-settled"),
            "已结算的历史提问",
        ));
        eng.insert_session(rec).unwrap();
    }

    for scope_bad_sub in
        ["sub-no-sub-scope", "sub-no-turn-scope", "sub-wrong-scope"]
    {
        let hook = build_router_pre_tool_hook(
            Arc::downgrade(&handle.inner),
            router_id.clone(),
            Some(scope_bad_sub.to_owned()),
            None,
            Some(TurnScope::home()),
        );
        assert!(
            matches!(
                hook("c-scope", "search_history", &json!({"query": "清河"})),
                PreToolDecision::Deny { ref reason }
                    if reason.contains("HISTORY_SCOPE_DENIED")
            ),
            "hook must deny {scope_bad_sub} with HISTORY_SCOPE_DENIED"
        );
        let reg = user_turn_registry(
            &handle,
            &router_id,
            scope_bad_sub,
            TurnScope::home(),
        );
        assert_eq!(
            expect_err_code(invoke_tool(
                &handle,
                &reg,
                "search_history",
                json!({"query": "清河"}),
                run_ctx(&router_id, scope_bad_sub),
            )),
            "HISTORY_SCOPE_DENIED",
            "tool must deny {scope_bad_sub} with HISTORY_SCOPE_DENIED"
        );
    }

    for turn_bad_sub in ["sub-sys-event", "sub-settled"] {
        let hook = build_router_pre_tool_hook(
            Arc::downgrade(&handle.inner),
            router_id.clone(),
            Some(turn_bad_sub.to_owned()),
            None,
            Some(TurnScope::home()),
        );
        assert!(
            matches!(
                hook("c-turn", "search_history", &json!({"query": "清河"})),
                PreToolDecision::Deny { ref reason }
                    if reason.contains("HISTORY_USER_TURN_REQUIRED")
            ),
            "hook must deny {turn_bad_sub} with HISTORY_USER_TURN_REQUIRED"
        );
        let reg = user_turn_registry(
            &handle,
            &router_id,
            turn_bad_sub,
            TurnScope::home(),
        );
        assert_eq!(
            expect_err_code(invoke_tool(
                &handle,
                &reg,
                "search_history",
                json!({"query": "清河"}),
                run_ctx(&router_id, turn_bad_sub),
            )),
            "HISTORY_UNAVAILABLE",
            "tool must deny {turn_bad_sub} with HISTORY_UNAVAILABLE"
        );
    }

    // 6. Real active user turn with matching host scope succeeds on both hook & tool.
    seed_active_router_user_turn(
        &handle,
        &router_id,
        "sub-verified-ok",
        TurnScope::home(),
        "查一下清河历史锚点",
    );
    let ok_hook = build_router_pre_tool_hook(
        Arc::downgrade(&handle.inner),
        router_id.clone(),
        Some("sub-verified-ok".to_owned()),
        None,
        Some(TurnScope::home()),
    );
    assert_eq!(
        ok_hook("c-ok", "search_history", &json!({"query": "清河"})),
        PreToolDecision::Allow
    );
    let ok_reg = user_turn_registry(
        &handle,
        &router_id,
        "sub-verified-ok",
        TurnScope::home(),
    );
    let ok_val = expect_ok_value(invoke_tool(
        &handle,
        &ok_reg,
        "search_history",
        json!({"query": "清河"}),
        run_ctx(&router_id, "sub-verified-ok"),
    ));
    assert_eq!(ok_val["hits"][0]["source_message_id"], "u-hist-1");
}
