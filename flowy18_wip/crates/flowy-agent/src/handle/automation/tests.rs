use std::path::PathBuf;

use flowy_automation::schedule::TriggerSpec;
use flowy_automation::{
    AutomationId, AutomationStore, Worker, WorkerConfig, now_ms,
};

use super::*;
use crate::LlmConfig;

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "flowy-automation-exec-{tag}-{}",
            AutomationId::generate()
        ));
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// No API key: turns run through the local echo stream.
fn echo_handle(root: &std::path::Path) -> AgentHandle {
    let handle = AgentHandle::with_config(
        root.to_path_buf(),
        LlmConfig {
            api_key: None,
            base_url: String::new(),
            model: String::new(),
            provider: String::new(),
            ..LlmConfig::default()
        },
    );
    handle.set_automation_account(Some("test-a".into()));
    handle
}

/// Installs a service whose worker never ticks, so only the host is tested.
fn install_service(handle: &AgentHandle) -> Arc<AutomationStore> {
    handle.set_automation_account(Some("test-a".into()));
    let store = Arc::new(AutomationStore::open_in_memory().unwrap());
    let worker = Worker::start(
        Arc::clone(&store),
        handle.automation_executor(),
        WorkerConfig {
            tick: Duration::from_secs(3600),
            run_timeout: Duration::from_secs(60),
        },
        handle.runtime_handle(),
    );
    handle.set_automation_service(Some(Arc::new(AutomationService::new(
        Arc::clone(&store),
        worker,
    ))));
    store
}

fn automation(conversation: &str, access: Access) -> Automation {
    let now = now_ms();
    Automation {
        owner_key: Some("test-a".into()),
        id: AutomationId::generate(),
        conversation_id: conversation.to_owned(),
        title: "Morning summary".to_owned(),
        action: Action::AgentTask {
            prompt: "summarise the notes".to_owned(),
        },
        trigger: TriggerSpec::Once {
            scheduled_at_ms: now + 86_400_000,
        },
        access,
        enabled: true,
        paused_reason: None,
        grant: None,
        next_run_at_ms: None,
        created_at_ms: now,
        updated_at_ms: now,
        context_scope_json: Some(
            serde_json::to_string(&flowy_agent_core::TurnScope::home())
                .unwrap(),
        ),
    }
}

fn dispatch_user_work(
    handle: &AgentHandle,
    router_id: &str,
    mode: WorkAccessMode,
) -> String {
    handle
        .inner
        .dispatch_work_from_router(
            router_id,
            DispatchWorkRequest {
                brief: "set up a daily summary".to_owned(),
                requested_mode: Some(mode),
                target_work_id: None,
                target_object_ids: Vec::new(),
                expected_files: Vec::new(),
                request_id: None,
                call_id: None,
                caller_submission_id: None,
                dependency: None,
                completes_request: true,
                ..DispatchWorkRequest::default()
            },
        )
        .unwrap()
        .work_id
}

fn record(handle: &AgentHandle, id: &str) -> SessionRecord {
    lock(&handle.inner.engine)
        .clone()
        .unwrap()
        .session(id)
        .unwrap()
}

#[test]
fn only_user_dispatched_read_write_workers_get_the_tools() {
    let root = Scratch::new("tools");
    let handle = echo_handle(&root.0);
    install_service(&handle);
    let router_id = handle.create_router_session().unwrap();
    let writer =
        dispatch_user_work(&handle, &router_id, WorkAccessMode::ReadWrite);
    let reader =
        dispatch_user_work(&handle, &router_id, WorkAccessMode::ReadOnly);

    let tools = handle.inner.automation_tools_for(&record(&handle, &writer));
    assert_eq!(
        tools.map(|(_, conversation, _)| conversation),
        Some(router_id.clone())
    );
    assert!(
        handle
            .inner
            .automation_tools_for(&record(&handle, &reader))
            .is_none()
    );
    assert!(
        handle
            .inner
            .automation_tools_for(&record(&handle, &router_id))
            .is_none()
    );

    handle.set_automation_service(None);
    assert!(
        handle
            .inner
            .automation_tools_for(&record(&handle, &writer))
            .is_none()
    );
}

#[test]
fn a_run_dispatches_a_worker_in_its_conversation_without_the_tools() {
    let root = Scratch::new("dispatch");
    let handle = echo_handle(&root.0);
    install_service(&handle);
    let router_id = handle.create_router_session().unwrap();
    let automation = automation(&router_id, Access::Write);
    let run_id = RunId::generate();

    let work_id = handle
        .inner
        .dispatch_run(&automation, run_id, "summarise the notes")
        .unwrap();
    let worker = record(&handle, &work_id);
    assert_eq!(worker.role, SessionRole::Worker);
    assert_eq!(worker.root_session_id.as_deref(), Some(router_id.as_str()));
    assert_eq!(worker.access_mode, WorkAccessMode::ReadWrite);
    let sidebar_sessions = handle.list_sessions();
    assert_eq!(sidebar_sessions.len(), 1);
    assert_eq!(sidebar_sessions[0].id, router_id);
    assert!(
        handle
            .inner
            .child_works(&router_id)
            .iter()
            .any(|work| work.work_id == work_id)
    );
    // A run's Worker must not create automations of its own.
    assert!(handle.inner.automation_tools_for(&worker).is_none());
    // The same run never dispatches twice.
    assert_eq!(
        handle
            .inner
            .dispatch_run(&automation, run_id, "summarise the notes")
            .unwrap(),
        work_id
    );
}

#[test]
fn a_run_does_not_inherit_the_conversation_history() {
    let root = Scratch::new("no-history");
    let handle = echo_handle(&root.0);
    let router_id = handle.create_router_session().unwrap();
    let engine = lock(&handle.inner.engine).clone().unwrap();
    engine
        .append_message(
            &router_id,
            Message {
                id: "earlier-1".to_owned(),
                role: Role::User,
                content: vec![ContentBlock::text("SECRET-EARLIER-CHAT")],
                source: MessageSource::User,
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
        )
        .unwrap();

    let work_id = handle
        .inner
        .dispatch_run(
            &automation(&router_id, Access::Read),
            RunId::generate(),
            "summarise the notes",
        )
        .unwrap();
    let worker = record(&handle, &work_id);
    assert!(
        worker
            .messages
            .iter()
            .all(|message| !message.text().contains("SECRET-EARLIER-CHAT"))
    );
    assert_eq!(worker.messages.len(), 0);
}

#[test]
fn t3c_foreign_account_blocks_agent_and_reminder_even_with_an_allowed_session()
{
    let root = Scratch::new("account");
    let handle = echo_handle(&root.0);
    let router = handle.create_router_session().unwrap();
    let executor = handle.automation_executor();
    let reminder = Automation {
        action: Action::Reminder {
            text: "Private".into(),
        },
        ..automation(&router, Access::Read)
    };
    assert!(executor.is_ready(&reminder));
    for account in [Some("test-b".to_owned()), None] {
        handle.set_automation_account(account);
        for task in [
            &reminder,
            &automation(&router, Access::Read),
            &automation(&router, Access::Write),
        ] {
            assert!(!executor.is_ready(task));
            let report = handle.runtime_handle().block_on(executor.run(
                task,
                RunId::generate(),
                RunCancel::default(),
            ));
            assert!(matches!(report.outcome, RunOutcome::Failed(_)));
        }
    }
    assert_eq!(handle.child_works(&router).len(), 0);
    assert_eq!(handle.session_lines(&router).len(), 0);
}

#[test]
fn an_archived_conversation_is_never_ready_to_run() {
    let root = Scratch::new("archived-ready");
    let handle = echo_handle(&root.0);
    let router_id = handle.create_router_session().unwrap();
    let executor = handle.automation_executor();
    let reminder = Automation {
        action: Action::Reminder {
            text: "stand-up".to_owned(),
        },
        ..automation(&router_id, Access::Read)
    };

    assert!(executor.is_ready(&reminder));
    handle.set_session_archived(&router_id, true).unwrap();
    assert!(!executor.is_ready(&reminder));
    handle.set_session_archived(&router_id, false).unwrap();
    assert!(executor.is_ready(&reminder));
}

#[test]
fn only_a_runs_worker_is_marked_as_a_run_worker() {
    let root = Scratch::new("run-worker");
    let handle = echo_handle(&root.0);
    let router_id = handle.create_router_session().unwrap();
    let run_work = handle
        .inner
        .dispatch_run(
            &automation(&router_id, Access::Write),
            RunId::generate(),
            "summarise the notes",
        )
        .unwrap();
    let user_work =
        dispatch_user_work(&handle, &router_id, WorkAccessMode::ReadWrite);
    let engine = lock(&handle.inner.engine).clone().unwrap();

    assert!(AgentRuntime::is_run_worker(&engine, &router_id, &run_work));
    assert!(!AgentRuntime::is_run_worker(
        &engine, &router_id, &user_work
    ));
}

#[test]
fn a_finished_run_is_written_back_once_into_history_and_the_chat() {
    let root = Scratch::new("deliver");
    let handle = echo_handle(&root.0);
    let router_id = handle.create_router_session().unwrap();
    let task = automation(&router_id, Access::Read);
    let run = Run {
        status: RunStatus::Succeeded,
        output: Some("nightly report body".to_owned()),
        finished_at_ms: Some(now_ms()),
        ..Run::started(task.id, now_ms())
    };
    let result_messages = |handle: &AgentHandle| {
        record(handle, &router_id)
            .messages
            .into_iter()
            .filter(|message| {
                matches!(&message.source, MessageSource::AutomationResult(..))
            })
            .collect::<Vec<_>>()
    };
    let visible_rows = |handle: &AgentHandle| {
        handle
            .session_lines(&router_id)
            .iter()
            .filter(|line| {
                matches!(line, ChatLine::AutomationResult { text, meta }
                    if text.contains("nightly report body") && meta.is_some())
            })
            .count()
    };

    assert!(handle.inner.deliver_run(&task, &run).unwrap());
    let first = result_messages(&handle);
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].role, Role::User);
    assert!(first[0].text().contains("nightly report body"));
    assert_eq!(visible_rows(&handle), 1);

    // Writing the same run again adds nothing, in either place.
    assert!(handle.inner.deliver_run(&task, &run).unwrap());
    assert_eq!(result_messages(&handle).len(), 1);
    assert_eq!(visible_rows(&handle), 1);
}

#[test]
fn read_access_dispatches_a_read_only_worker() {
    let root = Scratch::new("read");
    let handle = echo_handle(&root.0);
    let router_id = handle.create_router_session().unwrap();
    let work_id = handle
        .inner
        .dispatch_run(
            &automation(&router_id, Access::Read),
            RunId::generate(),
            "x",
        )
        .unwrap();
    assert_eq!(
        record(&handle, &work_id).access_mode,
        WorkAccessMode::ReadOnly
    );
}

#[test]
fn a_run_without_its_conversation_fails() {
    let root = Scratch::new("missing");
    let handle = echo_handle(&root.0);
    let standard = handle.create_session().unwrap();
    let missing = automation("r-missing", Access::Read);
    assert_eq!(
        handle.inner.dispatch_run(&missing, RunId::generate(), "x"),
        Err("ROUTER_NOT_FOUND")
    );
    let reminder = Automation {
        action: Action::Reminder {
            text: "stand-up".to_owned(),
        },
        ..automation(&standard, Access::Read)
    };
    assert_eq!(
        handle
            .inner
            .post_reminder(&reminder, RunId::generate(), "stand-up")
            .unwrap_err()
            .to_string(),
        "ROUTER_NOT_FOUND"
    );
}

#[test]
fn work_states_map_to_run_outcomes() {
    assert_eq!(settled(ChildWorkState::Queued), None);
    assert_eq!(settled(ChildWorkState::Running), None);
    assert_eq!(
        settled(ChildWorkState::Completed),
        Some(RunOutcome::Succeeded)
    );
    assert_eq!(
        settled(ChildWorkState::Delivered),
        Some(RunOutcome::Succeeded)
    );
    assert_eq!(
        settled(ChildWorkState::Stopped),
        Some(RunOutcome::Cancelled)
    );
    assert!(matches!(
        settled(ChildWorkState::Failed),
        Some(RunOutcome::Failed(_))
    ));
    assert_eq!(settled(ChildWorkState::AwaitingApproval), None);
}

#[test]
fn a_reminder_is_visible_and_survives_reopening_without_a_model_turn() {
    let root = Scratch::new("reminder");
    let handle = echo_handle(&root.0);
    let router = handle.create_router_session().unwrap();
    let task = automation(&router, Access::Read);

    handle
        .inner
        .post_reminder(&task, RunId::generate(), "stand-up")
        .unwrap();
    let has_reminder = |handle: &AgentHandle| {
        handle.session_lines(&router).iter().any(|line| {
            matches!(line, ChatLine::Reminder { text, .. } if text.contains("stand-up"))
        })
    };
    assert!(has_reminder(&handle));
    assert_eq!(handle.child_works(&router), Vec::new());

    drop(handle);
    assert!(has_reminder(&echo_handle(&root.0)));
}

#[test]
fn conversation_automations_report_host_state_for_the_router() {
    let scratch = Scratch::new("status");
    let handle = echo_handle(&scratch.0);
    let store = Arc::new(AutomationStore::open_in_memory().unwrap());
    let worker = Worker::start(
        Arc::clone(&store),
        handle.automation_executor(),
        WorkerConfig {
            tick: Duration::from_secs(3600),
            run_timeout: Duration::from_secs(60),
        },
        handle.runtime_handle(),
    );
    let service = Arc::new(AutomationService::new(store, worker));
    handle.set_automation_service(Some(Arc::clone(&service)));
    let router_id = handle.create_router_session().unwrap();

    let input = |title: &str| flowy_automation::AutomationInput {
        title: title.to_owned(),
        action: Action::Reminder {
            text: "hi".to_owned(),
        },
        trigger: TriggerSpec::Once {
            scheduled_at_ms: now_ms() + 3_600_000,
        },
        access: Access::Read,
    };
    let home_scope =
        serde_json::to_string(&flowy_agent_core::TurnScope::home()).unwrap();
    let mine = service
        .create_in_scope(&router_id, input("Daily digest"), &home_scope)
        .unwrap();
    service
        .create("other-conversation", input("Not mine"))
        .unwrap();
    service
        .create(&router_id, input("Legacy unscoped"))
        .unwrap();

    let home_outbound =
        flowy_agent_core::OutboundContextScope::Scoped("home".to_owned());
    let listed = handle
        .inner
        .conversation_automations(&router_id, &home_outbound);
    assert_eq!(listed.len(), 1, "{listed:?}");
    assert_eq!(listed[0]["id"], mine.id.to_string());
    assert_eq!(listed[0]["title"], "Daily digest");
    assert_eq!(listed[0]["enabled"], true);
    assert!(
        listed[0]["next_run_local"]
            .as_str()
            .is_some_and(|label| label.ends_with("(UTC)")),
        "{listed:?}"
    );
    assert!(listed[0]["last_run"].is_null(), "{listed:?}");

    let project_a = TurnScope::project(Some("alpha".into()), scratch.0.clone());
    let project_b = TurnScope::project(Some("beta".into()), scratch.0.clone());
    for (scope, title) in [(&project_a, "A only"), (&project_b, "B only")] {
        service
            .create_in_scope(
                &router_id,
                input(title),
                &serde_json::to_string(scope).unwrap(),
            )
            .unwrap();
    }
    for (scope, title) in [
        (project_a, Some("A only")),
        (project_b, Some("B only")),
        (TurnScope::home(), Some("Daily digest")),
        (
            TurnScope {
                origin: SessionOrigin::Unknown,
                workspace: None,
            },
            None,
        ),
    ] {
        let ws = scope.workspace.as_ref().map(|w| w.root.clone());
        let key = crate::handle::router::space_state::outbound_scope_for_origin(
            &scope.origin,
            ws.as_deref(),
        );
        let inspect = crate::handle::router::collect_router_inspect_scope(
            key,
            ws,
            Some(scope.clone()),
            crate::handle::guards::AuthorizedReadAttachments::default(),
            None,
        );
        let registry = crate::handle::router::router_tool_registry_for_scope(
            Arc::downgrade(&handle.inner),
            router_id.clone(),
            false,
            None,
            inspect,
        );
        let tool = registry.get("query_work_status").unwrap();
        let result = handle.runtime_handle().block_on((tool.execute)(
            flowy_agent_core::ToolCallArgs {
                call_id: "status".into(),
                name: "query_work_status".into(),
                arguments: serde_json::json!({}),
            },
            flowy_agent_core::ToolRunContext {
                project_session_id: None,
                signal: flowy_agent_core::types::CancelToken::new(),
                agent_id: Some(router_id.clone()),
                cwd: None,
                todos: None,
                submission_id: None,
                session_origin: scope.origin,
                output_root: None,
                artifact_delivery_available: false,
            },
        ));
        let flowy_agent_core::ToolExecutionResult::Success { value, .. } =
            result
        else {
            panic!("status query failed: {result:?}");
        };
        let titles = value["automations"]
            .as_array()
            .unwrap()
            .iter()
            .map(|item| item["title"].as_str().unwrap())
            .collect::<Vec<_>>();
        assert_eq!(titles, title.into_iter().collect::<Vec<_>>());
    }

    handle.set_automation_account(Some("test-b".into()));
    assert_eq!(
        handle
            .inner
            .conversation_automations(&router_id, &home_outbound)
            .len(),
        0
    );
    handle.set_automation_account(Some("test-a".into()));
    handle.set_automation_service(None);
    assert_eq!(
        handle
            .inner
            .conversation_automations(&router_id, &home_outbound),
        Vec::<serde_json::Value>::new()
    );
}

#[test]
fn cold_index_rebuild_reconstructs_automation_results_reminders_and_file_changes()
 {
    let root = Scratch::new("cold-rebuild-lossless");
    let handle = echo_handle(&root.0);
    let router_id = handle.create_router_session().unwrap();
    let engine = lock(&handle.inner.engine).clone().unwrap();

    // 1. Persist a turn with successful write_file + edit_file (same file folded),
    //    a second successful write_file, and one FAILED edit_file that must NEVER
    //    produce a FileChanges entry.
    for msg in [
        Message {
            id: "u-turn-1".into(),
            role: Role::User,
            content: vec![ContentBlock::text("update workspace notes")],
            source: MessageSource::User,
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
        Message {
            id: "a-turn-1".into(),
            role: Role::Assistant,
            content: vec![
                ContentBlock::ToolCall {
                    id: "call-w1".into(),
                    name: "write_file".into(),
                    arguments: serde_json::json!({
                        "path": "notes/summary.md",
                        "content": "line 1\nline 2\nline 3"
                    })
                    .to_string(),
                },
                ContentBlock::ToolCall {
                    id: "call-e1".into(),
                    name: "edit_file".into(),
                    arguments: serde_json::json!({
                        "path": "notes/summary.md",
                        "old_string": "line 2",
                        "new_string": "line 2a\nline 2b"
                    })
                    .to_string(),
                },
                ContentBlock::ToolCall {
                    id: "call-w2".into(),
                    name: "write_file".into(),
                    arguments: serde_json::json!({
                        "path": "notes/second.txt",
                        "content": "hello world"
                    })
                    .to_string(),
                },
                ContentBlock::ToolCall {
                    id: "call-fail".into(),
                    name: "edit_file".into(),
                    arguments: serde_json::json!({
                        "path": "notes/failed.txt",
                        "old_string": "missing",
                        "new_string": "replacement"
                    })
                    .to_string(),
                },
            ],
            source: MessageSource::Model {
                provider: "test".into(),
                model: "m".into(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
        Message {
            id: "tr-w1".into(),
            role: Role::User,
            content: vec![ContentBlock::ToolResult {
                tool_call_id: "call-w1".into(),
                content: vec![ContentBlock::text("wrote notes/summary.md")],
                is_error: Some(false),
                artifact: None,
            }],
            source: MessageSource::Tool {
                tool: "write_file".into(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
        Message {
            id: "tr-e1".into(),
            role: Role::User,
            content: vec![ContentBlock::ToolResult {
                tool_call_id: "call-e1".into(),
                content: vec![ContentBlock::text("edited notes/summary.md")],
                is_error: Some(false),
                artifact: None,
            }],
            source: MessageSource::Tool {
                tool: "edit_file".into(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
        Message {
            id: "tr-w2".into(),
            role: Role::User,
            content: vec![ContentBlock::ToolResult {
                tool_call_id: "call-w2".into(),
                content: vec![ContentBlock::text("wrote notes/second.txt")],
                is_error: Some(false),
                artifact: None,
            }],
            source: MessageSource::Tool {
                tool: "write_file".into(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
        Message {
            id: "tr-fail".into(),
            role: Role::User,
            content: vec![ContentBlock::ToolResult {
                tool_call_id: "call-fail".into(),
                content: vec![ContentBlock::text("old_string not found")],
                is_error: Some(true),
                artifact: None,
            }],
            source: MessageSource::Tool {
                tool: "edit_file".into(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        },
    ] {
        engine.append_message(&router_id, msg).unwrap();
    }

    // 2. Deliver one normal and one >8,000-char AutomationResult, one legacy
    //    SystemEvent automation_result, and one Reminder.
    let task = automation(&router_id, Access::Read);
    let normal_run = Run {
        status: RunStatus::Succeeded,
        output: Some("normal digest body".to_owned()),
        started_at_ms: Some(1_760_000_000_000),
        finished_at_ms: Some(1_760_000_042_000),
        ..Run::started(task.id, 1_760_000_000_000)
    };
    assert!(handle.inner.deliver_run(&task, &normal_run).unwrap());

    let huge_body = format!("{}TAIL-UNCLIPPED-END", "X".repeat(8_200));
    let huge_run = Run {
        status: RunStatus::Failed,
        output: None,
        error: Some(huge_body.clone()),
        started_at_ms: Some(1_760_000_100_000),
        finished_at_ms: Some(1_760_000_105_000),
        ..Run::started(task.id, 1_760_000_100_000)
    };
    assert!(handle.inner.deliver_run(&task, &huge_run).unwrap());
    let live_huge_has_no_dup = handle.session_lines(&router_id).into_iter().any(|l| {
        matches!(
            l,
            ChatLine::AutomationResult { text, meta }
                if text.contains("TAIL-UNCLIPPED-END")
                    && meta.as_deref().is_some_and(|m| m.full_body.is_none())
        )
    });
    assert!(
        live_huge_has_no_dup,
        "live AutomationResult line must keep unclipped text while stripping duplicate meta.full_body"
    );

    engine
        .append_message(
            &router_id,
            Message {
                id: "legacy-auto-1".into(),
                role: Role::User,
                content: vec![ContentBlock::text(
                    "[Scheduled automation result]\nLegacy header\n\nlegacy body text",
                )],
                source: MessageSource::SystemEvent {
                    event_kind: "automation_result".into(),
                },
                display_text: None,
                dispatch_receipt_id: None,
                turn_id: None,
                submission: None,
            },
        )
        .unwrap();

    let rem_task = Automation {
        title: "Morning Standup".to_owned(),
        action: Action::Reminder {
            text: "Standup in 5 minutes".to_owned(),
        },
        ..automation(&router_id, Access::Read)
    };
    assert!(
        handle
            .inner
            .post_reminder(&rem_task, RunId::generate(), "Standup in 5 minutes")
            .unwrap()
    );

    drop(handle);

    // 3. Physically delete sessions/index.json to force cold rebuild from history.json.
    let index_path = crate::index::SessionIndex::path(&root.0);
    assert!(flowy_core::fs::exists(&index_path).unwrap_or(false));
    std::fs::remove_file(&index_path).unwrap();
    assert!(!flowy_core::fs::exists(&index_path).unwrap_or(false));

    let reopened = echo_handle(&root.0);
    let lines = reopened.session_lines(&router_id);

    // Verify ONLY the single real user prompt produced ChatLine::User (not
    // AutomationResult or Reminder).
    let user_lines: Vec<&str> = lines
        .iter()
        .filter_map(|l| match l {
            ChatLine::User { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(user_lines, vec!["update workspace notes"]);

    // Verify AutomationResults: normal (meta.is_some, full_body None),
    // oversized (meta.is_some, full_body Some & unclipped text), and legacy (meta None).
    let auto_lines: Vec<(&str, Option<&AutomationResultMetadata>)> = lines
        .iter()
        .filter_map(|l| match l {
            ChatLine::AutomationResult { text, meta } => {
                Some((text.as_str(), meta.as_deref()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(auto_lines.len(), 3, "lines={lines:?}");

    let (normal_text, normal_meta) = auto_lines[0];
    let normal_meta = normal_meta.expect("typed normal AutomationResult meta");
    assert_eq!(normal_meta.automation_id, task.id.to_string());
    assert_eq!(normal_meta.run_id, normal_run.id.to_string());
    assert_eq!(normal_meta.title, task.title);
    assert_eq!(normal_meta.outcome, AutomationRunOutcome::Succeeded);
    assert_eq!(normal_meta.started_at_ms, Some(1_760_000_000_000));
    assert_eq!(normal_meta.duration_secs, Some(42));
    assert_eq!(normal_meta.prompt, "summarise the notes");
    assert!(normal_meta.full_body.is_none());
    assert!(normal_text.contains("normal digest body"));

    let (huge_text, huge_meta) = auto_lines[1];
    let huge_meta = huge_meta.expect("typed oversized AutomationResult meta");
    assert_eq!(huge_meta.outcome, AutomationRunOutcome::Failed);
    assert_eq!(huge_meta.duration_secs, Some(5));
    assert!(
        huge_meta.full_body.is_none(),
        "index.json cache line must not duplicate >8k full_body alongside text"
    );
    assert!(
        huge_text.contains("TAIL-UNCLIPPED-END"),
        "cold rebuild must restore unclipped full_body"
    );
    let persisted_huge_meta = record(&reopened, &router_id)
        .messages
        .into_iter()
        .find_map(|msg| match msg.source {
            MessageSource::AutomationResult(meta)
                if meta.run_id == huge_run.id.to_string() =>
            {
                Some(meta)
            }
            _ => None,
        })
        .expect("oversized AutomationResult persisted in history.json");
    assert_eq!(
        persisted_huge_meta.full_body.as_deref(),
        Some(huge_body.as_str()),
        "history.json must retain full_body as single source of truth"
    );

    let (legacy_text, legacy_meta) = auto_lines[2];
    assert!(legacy_meta.is_none());
    assert!(legacy_text.contains("**Legacy header**"));
    assert!(legacy_text.contains("legacy body text"));

    // Verify Reminder survived index.json deletion intact.
    let reminders: Vec<(&str, &str)> = lines
        .iter()
        .filter_map(|l| match l {
            ChatLine::Reminder { title, text } => {
                Some((title.as_str(), text.as_str()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(reminders, vec![("Morning Standup", "Standup in 5 minutes")]);

    // Verify FileChanges reconstructed ONLY the 2 succeeded paths, folded
    // summary.md across write_file + edit_file, and excluded failed.txt.
    let file_changes: Vec<&crate::FileEntry> = lines
        .iter()
        .filter_map(|l| match l {
            ChatLine::FileChanges { files } => Some(files.iter()),
            _ => None,
        })
        .flatten()
        .collect();
    assert_eq!(file_changes.len(), 2, "file_changes={file_changes:?}");
    let summary = file_changes
        .iter()
        .find(|f| f.path.ends_with("summary.md"))
        .expect("summary.md present");
    assert_eq!(summary.change, crate::FileChangeKind::Add);
    assert_eq!(summary.added, 5); // 3 lines written + 2 inserted
    assert_eq!(summary.removed, 1); // 1 deleted by edit_file
    assert!(
        file_changes.iter().any(|f| f.path.ends_with("second.txt")),
        "second.txt present"
    );
    assert!(
        !file_changes.iter().any(|f| f.path.ends_with("failed.txt")),
        "failed edit_file must NEVER produce FileChanges"
    );
}

#[test]
fn mid_turn_reminder_appears_immediately_and_backfills_history_without_duplication()
 {
    let root = Scratch::new("mid-turn-reminder");
    let handle = echo_handle(&root.0);
    let router_id = handle.create_router_session().unwrap();
    let engine = lock(&handle.inner.engine).clone().unwrap();

    // Put the Router session into `TurnState::Running` so `append_message` returns `WouldBlock`.
    let mut running = engine.session(&router_id).unwrap();
    running.status = flowy_agent_core::TurnState::Running;
    engine.insert_session(running).unwrap();

    let rem_task = Automation {
        title: "Standup".to_owned(),
        action: Action::Reminder {
            text: "Standup in 5 minutes".to_owned(),
        },
        ..automation(&router_id, Access::Read)
    };
    let run_id = RunId::generate();
    let executor = handle.automation_executor();
    let report = handle.runtime_handle().block_on(executor.run(
        &rem_task,
        run_id,
        RunCancel::default(),
    ));
    assert_eq!(
        report.outcome,
        RunOutcome::Succeeded,
        "mid-turn reminder must settle immediately once delivered live"
    );

    // (a) Reminder is visible IMMEDIATELY while the Router turn is still Running.
    let reminder_rows = |h: &AgentHandle| {
        h.session_lines(&router_id)
            .into_iter()
            .filter(|line| {
                matches!(
                    line,
                    ChatLine::Reminder { title, text }
                        if title == "Standup" && text == "Standup in 5 minutes"
                )
            })
            .count()
    };
    assert_eq!(
        reminder_rows(&handle),
        1,
        "ChatLine::Reminder must be visible immediately during Running turn"
    );
    assert!(
        !record(&handle, &router_id)
            .messages
            .iter()
            .any(|msg| matches!(msg.source, MessageSource::Reminder { .. })),
        "history.json append is deferred while turn is Running"
    );

    // (b) Settle the Router turn and wait for deferred history backfill (with 0 duplicate live rows).
    let mut settled = engine.session(&router_id).unwrap();
    settled.status = flowy_agent_core::TurnState::Completed;
    engine.insert_session(settled).unwrap();

    let deadline = std::time::Instant::now()
        + crate::handle::router_tests::common::effective_wait_timeout(
            Duration::from_secs(3),
        );
    while std::time::Instant::now() < deadline {
        if record(&handle, &router_id).messages.iter().any(|msg| {
            matches!(
                &msg.source,
                MessageSource::Reminder {
                    run_id: saved_run,
                    title,
                    ..
                } if *saved_run == run_id.to_string() && title == "Standup"
            )
        }) {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert_eq!(
        record(&handle, &router_id)
            .messages
            .iter()
            .filter(|msg| matches!(msg.source, MessageSource::Reminder { .. }))
            .count(),
        1,
        "deferred reminder must persist once to history.json after turn settles"
    );
    assert_eq!(
        reminder_rows(&handle),
        1,
        "deferred history backfill must NOT duplicate live ChatLine::Reminder"
    );

    // (c) Delete sessions/index.json and reopen: cold rebuild reconstructs that exact single reminder.
    drop(handle);
    let index_path = crate::index::SessionIndex::path(&root.0);
    std::fs::remove_file(&index_path).unwrap();
    let reopened = echo_handle(&root.0);
    assert_eq!(
        reminder_rows(&reopened),
        1,
        "cold rebuild after deleting index.json must restore the exact single reminder"
    );
}

#[test]
fn trial_outcomes_do_not_leak_machine_errors_to_card_body() {
    let root = Scratch::new("trial-outcomes");
    let handle = echo_handle(&root.0);
    let router = handle.create_router_session().unwrap();
    let task = automation(&router, Access::Write);
    for (status, code, outcome) in [
        (RunStatus::Failed, "partial", AutomationRunOutcome::Partial),
        (
            RunStatus::Succeeded,
            "schedule_expired",
            AutomationRunOutcome::ScheduleExpired,
        ),
    ] {
        let run = Run {
            status,
            error: Some(code.into()),
            ..Run::started(task.id, now_ms())
        };
        assert!(handle.inner.deliver_run(&task, &run).unwrap());
        assert!(handle.session_lines(&router).iter().any(|line| matches!(line,
            ChatLine::AutomationResult {text, meta: Some(meta)} if text.is_empty() && meta.outcome == outcome
        )));
    }
}

#[test]
fn deliver_run_maps_interrupted_with_fallback_body_no_middle_dots_and_waits_for_init()
 {
    let root = Scratch::new("deliver-interrupted");
    let handle = echo_handle(&root.0);
    let router_id = handle.create_router_session().unwrap();
    let task = automation(&router_id, Access::Read);
    let interrupted = Run {
        status: RunStatus::Interrupted,
        output: None,
        error: None,
        started_at_ms: Some(1_760_000_000_000),
        finished_at_ms: Some(1_760_000_012_000),
        ..Run::started(task.id, 1_760_000_000_000)
    };

    // Hostile cold-start path: while AgentHandle is still initializing in the
    // background, `deliver_run` must return `WouldBlock` so `deliver()` retries
    // instead of dropping the interrupted result.
    *lock(&handle.inner.state.initializing) = true;
    let blocked = handle.inner.deliver_run(&task, &interrupted);
    assert_eq!(
        blocked.unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock,
        "deliver_run must yield WouldBlock during background initialization"
    );
    *lock(&handle.inner.state.initializing) = false;

    assert!(handle.inner.deliver_run(&task, &interrupted).unwrap());

    let persisted = record(&handle, &router_id)
        .messages
        .into_iter()
        .find(|msg| matches!(msg.source, MessageSource::AutomationResult(_)))
        .expect("interrupted run persisted to history.json");
    assert!(
        !persisted.text().contains('\u{00b7}'),
        "persisted header must not contain U+00B7 middle dots: {}",
        persisted.text()
    );
    assert!(
        persisted.text().contains("interrupted"),
        "persisted text should record interrupted status: {}",
        persisted.text()
    );
    assert!(
        !persisted
            .text()
            .contains("Run was interrupted before completion."),
        "persisted text must not inject cross-crate English fallback copy: {}",
        persisted.text()
    );

    let line = handle
        .session_lines(&router_id)
        .into_iter()
        .find_map(|line| match line {
            ChatLine::AutomationResult { text, meta } => Some((text, meta)),
            _ => None,
        })
        .expect("interrupted AutomationResult row pushed to live chat");
    let (text, meta) = line;
    let meta = meta.expect("structured meta present");
    assert_eq!(meta.outcome, AutomationRunOutcome::Interrupted);
    assert_eq!(meta.duration_secs, Some(12));
    assert!(
        text.is_empty(),
        "empty interrupted run must leave raw body empty for typed UI localization: {text}"
    );
}

#[test]
fn persisted_project_scope_executes_in_a_after_window_switches_to_b() {
    use flowy_agent_core::{SessionOrigin, TurnScope};

    let scratch = Scratch::new("persisted-project-scope");
    let project_a = scratch.0.join("project-a");
    let project_b = scratch.0.join("project-b");
    std::fs::create_dir_all(&project_a).unwrap();
    std::fs::create_dir_all(&project_b).unwrap();
    let handle = echo_handle(&scratch.0);
    install_service(&handle);
    lock(&handle.inner.state.automation)
        .clone()
        .unwrap()
        .set_signed_in(true);
    let router_id = handle.ensure_primary_router_session().unwrap();
    let scope_a = TurnScope::project(Some("alpha".into()), project_a);
    let scope_json = serde_json::to_string(&scope_a).unwrap();
    let task = {
        let service = lock(&handle.inner.state.automation).clone().unwrap();
        service
            .create_in_scope(
                &router_id,
                flowy_automation::AutomationInput {
                    title: "Alpha scheduled task".into(),
                    action: Action::AgentTask {
                        prompt: "inspect alpha only".into(),
                    },
                    trigger: TriggerSpec::Once {
                        scheduled_at_ms: now_ms() + 3_600_000,
                    },
                    access: Access::Read,
                },
                &scope_json,
            )
            .unwrap()
    };
    let expected_key = stored_context_scope_key(&task).unwrap();

    // The UI window's active draft workspace now points at project B; the
    // Router's current origin/workspace is no longer evidence of the task's
    // owner. Only the automation's persisted creation scope may decide.
    handle.set_workspace_for_new_sessions(Some(
        crate::AgentWorkspace::for_root(project_b),
    ));
    let work_id = handle
        .inner
        .dispatch_run(&task, RunId::generate(), "scheduled alpha run")
        .expect("persisted project scope remains dispatchable");
    let worker = record(&handle, &work_id);
    assert_eq!(
        worker.origin,
        SessionOrigin::Project {
            project_id: Some("alpha".into())
        }
    );
    let worker_scope =
        super::super::router::space_state::canonical_context_scope_key(
            &worker.origin,
            worker.workspace.as_ref().map(|ws| ws.root.as_path()),
        )
        .unwrap();
    assert_eq!(worker_scope, expected_key);
    assert_eq!(worker.root_session_id.as_deref(), Some(router_id.as_str()));

    // Host global management actions call the same service; they must keep
    // operating on the persisted task rather than the active window context.
    let global_owner = lock(&handle.inner.state.automation).clone().unwrap();
    let global_run = global_owner.run_now(task.id).expect("global run_now");
    assert_eq!(global_run.automation_id, task.id);
    let persisted = global_owner.get(task.id).unwrap();
    assert_eq!(stored_context_scope_key(&persisted), Some(expected_key));
}

fn evict_dispatch_index(
    handle: &AgentHandle,
    router_id: &str,
    workers: &[&str],
) {
    let engine = lock(&handle.inner.engine).clone().unwrap();
    let base = u64::try_from(now_ms())
        .unwrap_or(0)
        .saturating_add(10_000_000);
    for index in 0..128_u64 {
        engine
            .record_dispatch_request(
                router_id,
                flowy_agent_core::DispatchRecord {
                    request_id: format!("eviction-{index}"),
                    fingerprint: format!("fp-{index}"),
                    worker_id: format!("synthetic-{index}"),
                    receipt_id: String::new(),
                    origin_message_id: None,
                    dispatch_identity: None,
                    created_at_ms: base + index,
                },
            )
            .unwrap();
    }
    let router = engine.session(router_id).unwrap();
    assert!(router.dispatch_requests.len() <= 128);
    for worker in workers {
        assert!(
            !router
                .dispatch_requests
                .values()
                .any(|record| record.worker_id == *worker),
            "worker {worker} must have been genuinely evicted"
        );
    }
}

#[test]
fn b2_128_evicted_automation_worker_keeps_identity_and_no_tools_while_normal_worker_keeps_tools()
 {
    use flowy_agent_core::WorkerProvenance;
    let root = Scratch::new("eviction-tools");
    let handle = echo_handle(&root.0);
    install_service(&handle);
    let router_id = handle.ensure_primary_router_session().unwrap();
    let normal =
        dispatch_user_work(&handle, &router_id, WorkAccessMode::ReadWrite);
    let task = automation(&router_id, Access::Write);
    let automated = handle
        .inner
        .dispatch_run(&task, RunId::generate(), "scheduled run")
        .unwrap();
    evict_dispatch_index(&handle, &router_id, &[&normal, &automated]);
    let normal_record = record(&handle, &normal);
    let auto_record = record(&handle, &automated);
    assert_eq!(
        normal_record.worker_provenance,
        WorkerProvenance::Interactive
    );
    assert_eq!(auto_record.worker_provenance, WorkerProvenance::Automation);
    assert!(handle.inner.automation_tools_for(&normal_record).is_some());
    assert!(handle.inner.automation_tools_for(&auto_record).is_none());
    let engine = lock(&handle.inner.engine).clone().unwrap();
    assert!(!AgentRuntime::is_run_worker(&engine, &router_id, &normal));
    assert!(AgentRuntime::is_run_worker(&engine, &router_id, &automated));
    let mut legacy = normal_record;
    legacy.id = "w-legacy-unknown".into();
    legacy.worker_provenance = WorkerProvenance::Unknown;
    assert!(
        handle.inner.automation_tools_for(&legacy).is_none(),
        "unknown provenance must not receive automation tools"
    );
    engine.insert_session(legacy).unwrap();
    assert!(AgentRuntime::is_run_worker(
        &engine,
        &router_id,
        "w-legacy-unknown"
    ));
    let reopened = serde_json::to_value(auto_record).unwrap();
    assert!(reopened.get("worker_provenance").is_some());
}

#[test]
fn r1_automation_ignores_stale_parent_project_but_rejects_its_own_revoked_directory()
 {
    use flowy_agent_core::{SessionOrigin, SessionWorkspace, TurnScope};
    let root = Scratch::new("automation-parent-stale");
    let project_a = root.0.join("project-a");
    let project_b = root.0.join("project-b");
    std::fs::create_dir_all(&project_a).unwrap();
    std::fs::create_dir_all(&project_b).unwrap();
    let handle = echo_handle(&root.0);
    install_service(&handle);
    let router_id = handle.ensure_primary_router_session().unwrap();
    let engine = lock(&handle.inner.engine).clone().unwrap();
    engine
        .set_session_origin_workspace(
            &router_id,
            SessionOrigin::Project {
                project_id: Some("beta".into()),
            },
            Some(SessionWorkspace {
                root: project_b.clone(),
            }),
        )
        .unwrap();
    std::fs::remove_dir_all(&project_b).unwrap();
    let scope_a = serde_json::to_string(&TurnScope::project(
        Some("alpha".into()),
        project_a.clone(),
    ))
    .unwrap();
    let project_task = Automation {
        access: Access::Read,
        context_scope_json: Some(scope_a),
        ..automation(&router_id, Access::Read)
    };
    let work_id = handle
        .inner
        .dispatch_run(&project_task, RunId::generate(), "healthy alpha run")
        .expect("stale parent project B must not block healthy automation A");
    let worker = record(&handle, &work_id);
    assert!(matches!(
        worker.origin,
        SessionOrigin::Project { ref project_id } if project_id.as_deref() == Some("alpha")
    ));
    let home_work = handle
        .inner
        .dispatch_run(
            &automation(&router_id, Access::Read),
            RunId::generate(),
            "healthy home run",
        )
        .expect("stale parent project B must not block Home automation");
    assert_eq!(record(&handle, &home_work).origin, SessionOrigin::Home);
    std::fs::remove_dir_all(&project_a).unwrap();
    let denied = handle
        .inner
        .dispatch_run(&project_task, RunId::generate(), "revoked alpha")
        .expect_err("invalid own scope must fail closed");
    assert_eq!(denied, "WORK_SCOPE_DENIED");
    let executor = handle.automation_executor();
    assert!(!executor.is_ready(&project_task));
}

#[test]
fn r2_automation_ignores_parent_active_reply_and_parent_target_workspace() {
    use flowy_agent_core::{SessionOrigin, SessionWorkspace, TurnScope};
    let root = Scratch::new("automation-parent-r2");
    let project_a = root.0.join("project-a");
    let project_b = root.0.join("project-b");
    for dir in [
        project_a.join("only"),
        project_b.join("dir1"),
        project_b.join("dir2"),
    ] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::write(project_a.join("report.md"), "alpha").unwrap();
    std::fs::write(project_b.join("dir1").join("report.md"), "b1").unwrap();
    std::fs::write(project_b.join("dir2").join("report.md"), "b2").unwrap();
    let handle = echo_handle(&root.0);
    install_service(&handle);
    let router_id = handle.ensure_primary_router_session().unwrap();
    let engine = lock(&handle.inner.engine).clone().unwrap();
    engine
        .set_session_origin_workspace(
            &router_id,
            SessionOrigin::Project {
                project_id: Some("beta".into()),
            },
            Some(SessionWorkspace { root: project_b }),
        )
        .unwrap();
    lock(&handle.inner.state.live)
        .get_mut(&router_id)
        .unwrap()
        .projection
        .lines
        .push(ChatLine::Assistant {
            text: "正在生成 secret_b_q4.xlsx".into(),
            message_id: None,
        });
    let scope_a = serde_json::to_string(&TurnScope::project(
        Some("alpha".into()),
        project_a,
    ))
    .unwrap();
    let read_task = Automation {
        access: Access::Read,
        context_scope_json: Some(scope_a.clone()),
        ..automation(&router_id, Access::Read)
    };
    let read_worker = handle
        .inner
        .dispatch_run(&read_task, RunId::generate(), "summarise alpha notes")
        .expect("B reply promise must not make A read automation fail");
    assert_eq!(
        record(&handle, &read_worker).access_mode,
        WorkAccessMode::ReadOnly
    );
    let write_task = Automation {
        access: Access::Write,
        context_scope_json: Some(scope_a),
        ..automation(&router_id, Access::Write)
    };
    let write_worker = handle
        .inner
        .dispatch_run(&write_task, RunId::generate(), "summarise alpha notes")
        .expect("B reply promise must not contaminate A write contract");
    let serialized =
        serde_json::to_string(&record(&handle, &write_worker)).unwrap();
    assert!(!serialized.contains("secret_b_q4.xlsx"));
    let ambiguous_worker = handle
        .inner
        .dispatch_run(&write_task, RunId::generate(), "update report.md")
        .expect(
            "A has one report.md; B's duplicate names must not block or leak",
        );
    assert!(record(&handle, &ambiguous_worker).workspace.is_some());
    let router_after = engine.session(&router_id).unwrap();
    assert!(
        router_after
            .target_candidates
            .values()
            .all(|candidate| !candidate.rel_path.contains("report.md")),
        "automation scan must not write B candidates back to Router"
    );
}

#[test]
fn r5_invalid_scope_never_confirms_or_enables_unconfirmed_automation() {
    use flowy_agent_core::TurnScope;
    let root = Scratch::new("r5-no-confirm");
    let project_a = root.0.join("project-a");
    std::fs::create_dir_all(&project_a).unwrap();
    let handle = echo_handle(&root.0);
    install_service(&handle);
    let service = lock(&handle.inner.state.automation).clone().unwrap();
    service.set_signed_in(true);
    let router_id = handle.ensure_primary_router_session().unwrap();
    let scope_json = serde_json::to_string(&TurnScope::project(
        Some("alpha".into()),
        project_a.clone(),
    ))
    .unwrap();
    let task = service
        .create_pending_in_scope(
            &router_id,
            flowy_automation::AutomationInput {
                title: "Unconfirmed".into(),
                action: Action::AgentTask {
                    prompt: "check".into(),
                },
                trigger: TriggerSpec::Once {
                    scheduled_at_ms: now_ms() + 3_600_000,
                },
                access: Access::Read,
            },
            &scope_json,
        )
        .unwrap();
    let run = Run {
        status: RunStatus::Succeeded,
        output: Some("verified".into()),
        finished_at_ms: Some(now_ms()),
        ..Run::started(task.id, now_ms())
    };
    std::fs::remove_dir_all(&project_a).unwrap();
    let delivered = handle
        .runtime_handle()
        .block_on(handle.automation_executor().deliver(&task, &run));
    assert!(!delivered);
    let after = service.get(task.id).unwrap();
    assert!(!after.enabled);
    assert!(after.grant.is_none());
    assert_eq!(
        after.paused_reason,
        Some(flowy_automation::PausedReason::Unconfirmed)
    );
}

#[test]
fn worker_authority_precedes_dispatch_index_and_ignores_request_prefix() {
    use flowy_agent_core::WorkerProvenance;
    let root = Scratch::new("pre-ledger");
    let handle = echo_handle(&root.0);
    install_service(&handle);
    let router = handle.ensure_primary_router_session().unwrap();
    let engine = lock(&handle.inner.engine).clone().unwrap();
    let weak = Arc::downgrade(&handle.inner);
    let captured = Arc::new(std::sync::Mutex::new(Vec::new()));
    let observed = Arc::clone(&captured);
    handle.set_after_worker_strict_enqueue_before_ledger_hook(Some(Arc::new(
        move |rid, wid| {
            let runtime = weak.upgrade().unwrap();
            let rec = engine.session(wid).unwrap();
            assert!(
                !engine
                    .session(rid)
                    .unwrap()
                    .dispatch_requests
                    .values()
                    .any(|row| row.worker_id == wid)
            );
            lock(&observed).push((
                rec.worker_provenance,
                runtime.automation_tools_for(&rec).is_some(),
            ));
            Ok(())
        },
    )));
    handle
        .inner
        .dispatch_work_from_router(
            &router,
            DispatchWorkRequest {
                brief: "ordinary interactive request".into(),
                requested_mode: Some(WorkAccessMode::ReadWrite),
                request_id: Some(format!(
                    "{RUN_REQUEST_PREFIX}{}",
                    RunId::generate()
                )),
                completes_request: true,
                ..DispatchWorkRequest::default()
            },
        )
        .unwrap();
    dispatch_user_work(&handle, &router, WorkAccessMode::ReadOnly);
    handle
        .inner
        .dispatch_run(
            &automation(&router, Access::Write),
            RunId::generate(),
            "scheduled request",
        )
        .unwrap();
    handle.set_after_worker_strict_enqueue_before_ledger_hook(None);
    assert_eq!(
        *lock(&captured),
        [
            (WorkerProvenance::Interactive, true),
            (WorkerProvenance::Interactive, false),
            (WorkerProvenance::Automation, false),
        ]
    );
}
#[test]
fn automation_completes_once_after_ledger_eviction_and_reopen() {
    use crate::handle::router_tests::common::{
        MockReply, PromptGate, RouterMockServer, is_router_req,
    };
    let root = Scratch::new("run-evicted");
    let gate = PromptGate::new();
    let server = RouterMockServer::start(
        Arc::clone(&gate),
        Arc::new(|req, gate| {
            if is_router_req(req) {
                return MockReply::Text("unexpected router turn".into());
            }
            gate.enter_and_wait("evict");
            MockReply::Text("eviction-report-128".into())
        }),
    );
    let handle = AgentHandle::with_config(root.0.clone(), server.config());
    handle.set_automation_account(Some("test-a".into()));
    handle.set_autonomous_drain(true);
    let router = handle.ensure_primary_router_session().unwrap();
    handle.rename_session(&router, "Automation test").unwrap();
    let task = automation(&router, Access::Read);
    let mut run = Run::started(task.id, now_ms());
    let executor = handle.automation_executor();
    let (runner, owned, id) = (Arc::clone(&executor), task.clone(), run.id);
    let job = handle.runtime_handle().spawn(async move {
        runner.run(&owned, id, RunCancel::default()).await
    });
    gate.wait_for_key("evict", Duration::from_secs(10));
    let workers = handle.child_works(&router);
    assert_eq!(workers.len(), 1);
    let worker = &workers[0].work_id;
    assert!(
        record(&handle, &router)
            .dispatch_requests
            .values()
            .any(|d| d.worker_id == *worker)
    );
    evict_dispatch_index(&handle, &router, &[worker]);
    gate.release_all();
    let report = handle.runtime_handle().block_on(async {
        tokio::time::timeout(Duration::from_secs(15), job)
            .await
            .unwrap()
            .unwrap()
    });
    assert_eq!(report.outcome, RunOutcome::Succeeded);
    assert_eq!(report.work_id.as_ref(), Some(worker));
    run.work_id = report.work_id;
    run.output = report.output;
    run.status = RunStatus::Succeeded;
    run.finished_at_ms = Some(now_ms());
    assert!(
        handle
            .runtime_handle()
            .block_on(executor.deliver(&task, &run))
    );
    let verify = |handle: &AgentHandle| {
        let session = record(handle, &router);
        assert_eq!(session.question_results.len(), 0);
        assert_eq!(session.open_goals.len(), 0);
        let results = session
            .messages
            .iter()
            .filter(|m| matches!(m.source, MessageSource::AutomationResult(_)))
            .collect::<Vec<_>>();
        assert_eq!(results.len(), 1);
        assert!(results[0].text().contains("eviction-report-128"));
        assert!(
            !session
                .messages
                .iter()
                .any(|m| m.text().contains("[WorkEventBatch]"))
        );
        assert!(
            !session
                .dispatch_requests
                .values()
                .any(|d| d.worker_id == *worker)
        );
    };
    verify(&handle);
    let engine = lock(&handle.inner.engine).clone().unwrap();
    engine.insert_session(record(&handle, &router)).unwrap();
    drop(engine);
    drop(executor);
    drop(handle);
    let reopened = AgentHandle::with_config(root.0.clone(), server.config());
    // Boot repairs the dispatch index from durable receipts. Evict again
    // before replay so a repaired cache cannot mask a provenance regression.
    assert_eq!(
        record(&reopened, worker).worker_provenance,
        flowy_agent_core::WorkerProvenance::Automation
    );
    evict_dispatch_index(&reopened, &router, &[worker]);
    verify(&reopened);
    assert!(reopened.inner.deliver_run(&task, &run).unwrap());
    verify(&reopened);
    assert!(!server.recorded().iter().any(is_router_req));
}

impl AgentHandle {
    pub(in crate::handle) fn seed_delayed_automation_for_scope_test(
        &self,
        router: &str,
        scope: &TurnScope,
    ) {
        let mut task = automation(router, Access::Read);
        task.context_scope_json = Some(serde_json::to_string(scope).unwrap());
        let run = Run {
            status: RunStatus::Succeeded,
            output: Some("REPORT_ALPHA_9510 alpha/quote.xlsx".into()),
            finished_at_ms: Some(now_ms()),
            ..Run::started(task.id, now_ms())
        };
        for _ in 0..2 {
            assert!(self.inner.deliver_run(&task, &run).unwrap());
        }
        let engine = lock(&self.inner.engine).clone().unwrap();
        let mut rec = record(self, router);
        assert_eq!(
            rec.messages
                .iter()
                .filter(|m| matches!(
                    m.source,
                    MessageSource::AutomationResult(_)
                ))
                .count(),
            1
        );
        rec.status = flowy_agent_core::TurnState::Running;
        engine.insert_session(rec).unwrap();
        let text = "REMINDER_ALPHA_9511";
        let reminder = Automation {
            action: Action::Reminder {
                text: text.to_owned(),
            },
            ..task
        };
        assert!(
            self.inner
                .post_reminder(&reminder, RunId::generate(), text)
                .unwrap()
        );
        let mut rec = record(self, router);
        assert!(
            !rec.messages
                .iter()
                .any(|m| matches!(m.source, MessageSource::Reminder { .. }))
        );
        rec.status = flowy_agent_core::TurnState::Completed;
        engine.insert_session(rec).unwrap();
        crate::handle::router_tests::common::wait_until(
            Duration::from_secs(5),
            || {
                record(self, router)
                    .messages
                    .iter()
                    .any(|m| matches!(m.source, MessageSource::Reminder { .. }))
            },
            "deferred reminder is durable before reopening",
        );
    }
}

#[test]
fn cold_interrupted_delivery_is_bound_to_the_original_account_service() {
    let root = Scratch::new("cold-interrupted-account");
    let handle = echo_handle(&root.0);
    let router = handle.create_router_session().unwrap();
    let store = install_service(&handle);
    let service = lock(&handle.inner.state.automation).clone().unwrap();
    let template = automation(&router, Access::Read);
    let task = service
        .create_in_scope(
            &router,
            flowy_automation::AutomationInput {
                title: template.title,
                action: template.action,
                trigger: template.trigger,
                access: template.access,
            },
            template.context_scope_json.as_deref().unwrap(),
        )
        .unwrap();
    let interrupted = Run {
        status: RunStatus::Interrupted,
        output: Some("account-a-private".into()),
        finished_at_ms: Some(11),
        ..Run::started(task.id, 10)
    };
    store.save_run(&interrupted).unwrap();
    let original = handle.automation_executor();
    let pending = original.deliver(&task, &interrupted);
    // Keep the old service alive to model an in-flight callback.
    let previous = lock(&handle.inner.state.automation).clone().unwrap();
    handle.set_automation_service(None);
    install_service(&handle);
    assert!(!handle.runtime_handle().block_on(pending));
    assert_eq!(record(&handle, &router).messages.len(), 0);

    handle.set_automation_service(Some(previous));
    let current = handle.automation_executor();
    assert!(
        handle
            .runtime_handle()
            .block_on(current.deliver(&task, &interrupted))
    );
    assert_eq!(record(&handle, &router).messages.len(), 1);
}

#[test]
fn review_r13_cold_recovery_rechecks_archived_task_and_router() {
    let root = Scratch::new("recovery-archived");
    let handle = echo_handle(&root.0);
    let router = handle.create_router_session().unwrap();
    let store = install_service(&handle);
    let service = lock(&handle.inner.state.automation).clone().unwrap();
    let template = automation(&router, Access::Read);
    let task = service
        .create_in_scope(
            &router,
            flowy_automation::AutomationInput {
                title: template.title,
                action: template.action,
                trigger: template.trigger,
                access: template.access,
            },
            template.context_scope_json.as_deref().unwrap(),
        )
        .unwrap();
    let interrupted = Run {
        status: RunStatus::Interrupted,
        finished_at_ms: Some(11),
        ..Run::started(task.id, 10)
    };
    store.save_run(&interrupted).unwrap();
    let executor = handle.automation_executor();
    let pending = executor.deliver(&task, &interrupted);
    assert_eq!(service.archive_conversation(&router).unwrap(), 1);
    assert!(!handle.runtime_handle().block_on(pending));
    assert_eq!(record(&handle, &router).messages.len(), 0);
    service.unarchive_conversation(&router).unwrap();
    handle.set_session_archived(&router, true).unwrap();
    assert!(
        !handle
            .runtime_handle()
            .block_on(executor.deliver(&task, &interrupted))
    );
    handle.set_session_archived(&router, false).unwrap();
    assert_eq!(record(&handle, &router).messages.len(), 0);
    assert!(
        handle
            .runtime_handle()
            .block_on(executor.deliver(&task, &interrupted))
    );
    assert_eq!(record(&handle, &router).messages.len(), 1);
}

#[test]
fn review_r22_confirming_route_retries_only_interrupted_messages() {
    let root = Scratch::new("route-recovery");
    let handle = echo_handle(&root.0);
    let router = handle.create_router_session().unwrap();
    handle
        .set_service_route(Some(
            crate::route_identity::ServiceRouteDescriptor {
                channel: "flowy_cloud".into(),
                issuer: "https://issuer.example.com".into(),
                service: "flowy".into(),
                endpoint: "https://api.example.com/v1".into(),
                verified_subject: Some("uid:101".into()),
                billing_identity: "flowy_cloud_jwt".into(),
                credential_ref_version: None,
            },
        ))
        .unwrap();
    let crate::SessionRouteStatus::ConfirmationRequired {
        confirmation, ..
    } = handle.session_route_status(&router)
    else {
        panic!("route must require confirmation")
    };
    let store = Arc::new(AutomationStore::open_in_memory().unwrap());
    let task = automation(&router, Access::Read);
    store.bind_host(task.owner_key.as_deref().unwrap()).unwrap();
    store.save(&task).unwrap();
    let run = Run::started(task.id, 10);
    store.save_run(&run).unwrap();
    let interrupted = store.mark_running_interrupted(11).unwrap().remove(0);
    let worker = Worker::start(
        Arc::clone(&store),
        handle.automation_executor(),
        WorkerConfig::default(),
        handle.runtime_handle(),
    );
    handle.set_automation_service(Some(Arc::new(AutomationService::new(
        Arc::clone(&store),
        worker,
    ))));
    assert!(
        !handle.runtime_handle().block_on(
            handle.automation_executor().deliver(&task, &interrupted)
        )
    );
    assert_eq!(record(&handle, &router).messages.len(), 0);
    handle.confirm_session_route(&confirmation).unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while store
        .run(run.id)
        .unwrap()
        .unwrap()
        .delivered_at_ms
        .is_none()
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        store
            .run(run.id)
            .unwrap()
            .unwrap()
            .delivered_at_ms
            .is_some()
    );
    assert_eq!(record(&handle, &router).messages.len(), 1);
    assert_eq!(store.runs_for(task.id, 10).unwrap().len(), 1);
    assert!(handle.confirm_session_route(&confirmation).is_err());
}

fn await_delivery(service: &AutomationService, run_id: RunId) -> Run {
    let deadline = std::time::Instant::now()
        + flowy_core::test_wait_timeout(Duration::from_secs(15));
    loop {
        let run = service.run(run_id).unwrap().unwrap();
        if run.delivered_at_ms.is_some() {
            return run;
        }
        assert!(std::time::Instant::now() < deadline, "undelivered: {run:?}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn ab_relative_read_uses_persisted_project() {
    use crate::handle::router_tests::common::{
        MockReply, PromptGate, RouterMockServer,
    };
    use flowy_agent_core::TurnScope;

    let scratch = Scratch::new("relative-read");
    let a = scratch.0.join("A");
    let b = scratch.0.join("B");
    let files = [
        (a.join("测试记录.md"), "离线重试仍然失败（A-472）"),
        (b.join("测试记录.md"), "已全部通过（B-819）"),
    ];
    for (path, body) in &files {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    }
    let observed = Arc::new(std::sync::Mutex::new(None));
    let result = observed.clone();
    let server = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(move |req, _| {
            if let Some(text) = &req.last_tool_result {
                *result.lock().unwrap() = Some(text.clone());
                MockReply::Text("检查完成。".into())
            } else {
                MockReply::ToolCalls(vec![(
                    "ab-read".into(),
                    "read_file".into(),
                    serde_json::json!({"path":"测试记录.md"}),
                )])
            }
        }),
    );
    let handle = AgentHandle::with_config(scratch.0.clone(), server.config());
    handle.set_autonomous_drain(true);
    install_service(&handle);
    let service = lock(&handle.inner.state.automation).clone().unwrap();
    service.set_signed_in(true);
    let router = handle.ensure_primary_router_session().unwrap();
    handle.rename_session(&router, "AB").unwrap();
    let scope = TurnScope::project(Some("alpha".into()), a);
    let task = service
        .create_in_scope(
            &router,
            flowy_automation::AutomationInput {
                title: "AB".into(),
                action: Action::AgentTask {
                    prompt: "读取测试记录.md".into(),
                },
                trigger: TriggerSpec::Once {
                    scheduled_at_ms: now_ms() + 3_600_000,
                },
                access: Access::Read,
            },
            &serde_json::to_string(&scope).unwrap(),
        )
        .unwrap();
    handle.set_workspace_for_new_sessions(Some(
        crate::AgentWorkspace::for_root(b),
    ));
    let run = service.run_now(task.id).unwrap();
    await_delivery(&service, run.id);
    for (path, body) in files {
        assert_eq!(std::fs::read_to_string(path).unwrap(), body);
    }
    let text = observed.lock().unwrap().clone().expect("read_file result");
    assert!(text.contains("A-472") && !text.contains("B-819"), "{text}");
}

#[test]
fn t3e_partial_is_not_success() {
    assert_ne!(
        settled(ChildWorkState::Partial),
        Some(RunOutcome::Succeeded)
    );
}

fn run_trial(
    deliver: bool,
    access: Access,
    prompt: &str,
    reply: &'static str,
) -> (ChildWorkState, SessionRecord, Run, Automation) {
    use crate::handle::router_tests::common::{
        MockReply, PromptGate, RouterMockServer,
    };
    let scratch = Scratch::new("automation-trial");
    let server = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(move |req, _| {
            if deliver {
                if req.last_tool_result.is_none() {
                    let path =
                        std::path::Path::new(req.turn_output_dir().unwrap())
                            .join("summary.md");
                    return MockReply::ToolCalls(vec![(
                        "write-trial".into(),
                        "write_file".into(),
                        serde_json::json!({"path":path,"content":reply}),
                    )]);
                }
                if !req
                    .last_tool_result
                    .as_deref()
                    .unwrap_or_default()
                    .contains("staged")
                {
                    return MockReply::ToolCalls(vec![(
                        "publish-trial".into(),
                        "publish_file".into(),
                        serde_json::json!({"path":"summary.md","display_name":"summary.md","delivery_key":"summary"}),
                    )]);
                }
            }
            MockReply::Text(reply.into())
        }),
    );
    let handle = AgentHandle::with_config(scratch.0.clone(), server.config());
    handle.set_autonomous_drain(true);
    install_service(&handle);
    let service = lock(&handle.inner.state.automation).clone().unwrap();
    service.set_signed_in(true);
    let router = handle.ensure_primary_router_session().unwrap();
    handle.rename_session(&router, "Trial").unwrap();
    let task = service
        .create_pending_in_scope(
            &router,
            flowy_automation::AutomationInput {
                title: "统计人数".into(),
                action: Action::AgentTask {
                    prompt: prompt.into(),
                },
                trigger: TriggerSpec::Once {
                    scheduled_at_ms: now_ms() + 3_600_000,
                },
                access,
            },
            &serde_json::to_string(&flowy_agent_core::TurnScope::home())
                .unwrap(),
        )
        .unwrap();
    assert!(!task.enabled && task.next_run_at_ms.is_none());
    let trial = service
        .approve(task.id, service.review(&task).unwrap())
        .unwrap()
        .unwrap();
    let run = await_delivery(&service, trial.id);
    let workers = handle.child_works(&router);
    let worker = workers
        .iter()
        .find(|w| Some(&w.work_id) == run.work_id.as_ref())
        .unwrap();
    (
        worker.state,
        record(&handle, &worker.work_id),
        run,
        service.get(task.id).unwrap(),
    )
}

#[test]
fn t3e_partial_keeps_result_and_stays_disabled() {
    // The Home write path derives required files from the prompt even
    // though automation dispatch supplies no explicit expected_files.
    let reply = "甲地 7 人。\n缺项：乙地名单";
    let (state, record, run, after) = run_trial(
        false,
        Access::Write,
        "分别统计甲地和乙地人数，生成并交付文件 summary.xlsx 和 detail.xlsx。",
        reply,
    );
    assert_eq!(state, ChildWorkState::Partial, "invalid partial fixture");
    assert_eq!(run.status, RunStatus::Failed);
    assert_eq!(run.error.as_deref(), Some("partial"));
    let outcomes = &record.submission_outcomes;
    assert_eq!(outcomes.len(), 1);
    let Some(flowy_agent_core::SubmissionOutcome::Partial { missing }) =
        outcomes.values().next()
    else {
        panic!("expected a partial submission, got {outcomes:?}");
    };
    for file in ["summary.xlsx", "detail.xlsx"] {
        assert!(missing.iter().any(|name| name == file), "{missing:?}");
    }
    assert_eq!(
        (
            after.enabled,
            after.next_run_at_ms,
            run.output
                .as_deref()
                .is_some_and(|text| text.contains(reply))
        ),
        (false, None, true),
        "worker={state:?}, run={run:?}"
    );
}

#[test]
fn t3e_complete_enables_and_keeps_result() {
    let reply = "甲地 7 人。乙地 5 人。";
    let (state, _, run, after) =
        run_trial(false, Access::Read, "分别统计甲地和乙地人数。", reply);
    assert!(matches!(
        state,
        ChildWorkState::Completed | ChildWorkState::Delivered
    ));
    assert_eq!(run.status, RunStatus::Succeeded);
    assert!(after.enabled && after.next_run_at_ms.is_some());
    assert!(
        run.output
            .as_deref()
            .is_some_and(|text| text.contains(reply))
    );
}

#[test]
fn t3e_write_complete_enables_and_keeps_result() {
    let reply = "甲地 7 人。乙地 5 人。";
    let (state, record, run, after) = run_trial(
        true,
        Access::Write,
        "分别统计甲地和乙地人数，生成并交付文件 summary.md。",
        reply,
    );
    assert_eq!(
        state,
        ChildWorkState::Delivered,
        "{run:?} {:?}",
        record.submission_outcomes
    );
    assert_eq!(run.status, RunStatus::Succeeded);
    assert!(after.enabled && after.next_run_at_ms.is_some());
    assert!(
        run.output
            .as_deref()
            .is_some_and(|text| text.contains(reply))
    );
}
