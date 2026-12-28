use std::time::Duration;

use flowy_automation::{
    AutomationStore, CancelToken, RunExecutor, RunFuture, RunOutcome,
    RunReport, Worker, WorkerConfig,
};

use super::*;

#[derive(Default)]
struct Succeeds(std::sync::atomic::AtomicUsize);

impl RunExecutor for Succeeds {
    fn account_key(&self) -> Option<String> {
        Some("test-a".into())
    }

    // The tool tests finish the trial explicitly. Keep its authorization
    // alive until then by simulating successful result delivery.
    fn deliver<'a>(
        &'a self,
        _: &'a Automation,
        _: &'a flowy_automation::Run,
    ) -> flowy_automation::DeliverFuture<'a> {
        Box::pin(async { true })
    }

    fn run<'a>(
        &'a self,
        _automation: &'a Automation,
        _run_id: RunId,
        _cancel: CancelToken,
    ) -> RunFuture<'a> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Box::pin(async {
            RunReport::new(Some("w-1".to_owned()), RunOutcome::Succeeded)
        })
    }
}

fn service() -> Arc<AutomationService> {
    counted_service(Arc::default())
}

fn counted_service(executor: Arc<Succeeds>) -> Arc<AutomationService> {
    let store = Arc::new(AutomationStore::open_in_memory().unwrap());
    let worker = Worker::start(
        Arc::clone(&store),
        executor,
        WorkerConfig {
            tick: Duration::from_secs(3600),
            run_timeout: Duration::from_secs(60),
        },
        tokio::runtime::Handle::current(),
    );
    Arc::new(AutomationService::new(store, worker))
}

fn registry(
    service: &Arc<AutomationService>,
    conversation: &str,
) -> ToolRegistry {
    let registry = ToolRegistry::new();
    register(&registry, service, conversation, &TurnScope::home());
    registry
}

async fn call(registry: &ToolRegistry, name: &str, arguments: Value) -> Value {
    let tool = registry.get(name).expect("tool registered");
    let result = (tool.execute)(
        ToolCallArgs {
            call_id: "call-1".to_owned(),
            name: name.to_owned(),
            arguments,
        },
        ToolRunContext {
            project_session_id: None,
            signal: flowy_agent_core::types::CancelToken::new(),
            agent_id: Some("w-0".to_owned()),
            cwd: None,
            todos: None,
            submission_id: None,
            session_origin: flowy_agent_core::SessionOrigin::Home,
            output_root: None,
            artifact_delivery_available: false,
        },
    )
    .await;
    match result {
        ToolExecutionResult::Success { value, .. } => value,
        ToolExecutionResult::Error { code, message, .. } => {
            json!({ "error": code, "message": message })
        }
    }
}

fn weekly_definition(access: &str) -> Value {
    json!({
        "title": "Inbox digest",
        "action": { "kind": "agent_task", "prompt": "Summarise new mail" },
        "schedule": { "trigger": {
            "kind": "calendar",
            "time_zone": "Asia/Singapore",
            "local_time": "08:30:00",
            "frequency": { "kind": "weekly", "weekday": "Mon" }
        }},
        "access": access
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn ten_tools_are_registered_including_run_now() {
    let service = service();
    let mut names: Vec<_> = registry(&service, "r-1")
        .schemas()
        .into_iter()
        .map(|schema| schema.name)
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "automation_cancel_run",
            "automation_create",
            "automation_delete",
            "automation_get",
            "automation_history",
            "automation_list",
            "automation_pause",
            "automation_resume",
            "automation_run_now",
            "automation_update",
        ]
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn run_now_starts_a_test_run_in_this_conversation() {
    let service = service();
    let owner = registry(&service, "r-1");
    let other = registry(&service, "r-2");
    let created = call(
        &owner,
        "automation_create",
        json!({ "definition": weekly_definition("write") }),
    )
    .await;
    let id = created["id"].clone();

    let signed_out =
        call(&owner, "automation_run_now", json!({ "automation_id": id }))
            .await;
    assert_eq!(signed_out["error"], "not_verified");

    service.set_signed_in(true);
    let foreign =
        call(&other, "automation_run_now", json!({ "automation_id": id }))
            .await;
    assert_eq!(foreign["error"], "not_found");
    let trial = approve(&service, &id);
    wait_for_trial(&service, &trial).await;
    let before = service.get(trial.automation_id).unwrap();
    let started =
        call(&owner, "automation_run_now", json!({ "automation_id": id }))
            .await;
    assert_eq!(started["run"]["automation_id"], id);
    assert_eq!(started["run"]["status"], "running");

    let mut history = json!(null);
    for _ in 0..500 {
        history =
            call(&owner, "automation_history", json!({ "automation_id": id }))
                .await;
        if history["runs"][0]["status"] == "succeeded" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(history["runs"][0]["status"], "succeeded");
    assert_eq!(history["runs"][0]["work_id"], "w-1");
    let after =
        call(&owner, "automation_get", json!({ "automation_id": id })).await;
    assert_eq!(after["next_run_at_ms"], before.next_run_at_ms.unwrap());
}

#[tokio::test(flavor = "multi_thread")]
async fn tools_manage_this_conversations_automations() {
    let service = service();
    let tools = registry(&service, "r-1");
    let created = call(
        &tools,
        "automation_create",
        json!({ "definition": weekly_definition("write") }),
    )
    .await;
    assert_eq!(created["conversation_id"], "r-1");
    assert_eq!(created["access"], "write");
    // Created by the agent: paused and unscheduled until the user confirms.
    assert_eq!(created["enabled"], false);
    assert_eq!(created["paused_reason"], "unconfirmed");
    assert!(created["next_run_at_ms"].is_null());
    let id = created["id"].clone();
    service.set_signed_in(true);
    let trial = approve(&service, &id);
    wait_for_trial(&service, &trial).await;
    let confirmed = service.get(trial.automation_id).unwrap();
    assert!(confirmed.enabled);
    assert!(confirmed.next_run_at_ms.is_some());

    let listed = call(&tools, "automation_list", json!({})).await;
    assert_eq!(listed["automations"].as_array().unwrap().len(), 1);

    let updated = call(
        &tools,
        "automation_update",
        json!({
            "automation_id": id,
            "definition": {
                "title": "Stand-up",
                "action": { "kind": "reminder", "text": "Stand-up in 5 minutes" },
                "schedule": { "trigger": {
                    "kind": "once", "scheduled_at_ms": 4_102_444_800_000_i64
                }}
            }
        }),
    )
    .await;
    assert_eq!(updated["title"], "Stand-up");
    assert_eq!(updated["trigger"]["kind"], "once");
    assert_eq!(updated["access"], "read");

    let paused =
        call(&tools, "automation_pause", json!({ "automation_id": id })).await;
    assert_eq!(paused["enabled"], false);
    for op in ["automation_run_now", "automation_resume"] {
        let blocked = call(&tools, op, json!({ "automation_id": id })).await;
        assert_eq!(blocked["error"], "not_verified", "{op}: {blocked}");
    }
    let history =
        call(&tools, "automation_history", json!({ "automation_id": id }))
            .await;
    // Only the test run that confirming required; nothing ran on schedule.
    assert_eq!(history["runs"].as_array().map(Vec::len), Some(1));
    assert_eq!(history["runs"][0]["status"], "succeeded");

    let deleted =
        call(&tools, "automation_delete", json!({ "automation_id": id })).await;
    assert_eq!(deleted["deleted"], true);
    let missing =
        call(&tools, "automation_get", json!({ "automation_id": id })).await;
    assert_eq!(missing["error"], "not_found");
}

#[tokio::test(flavor = "multi_thread")]
async fn other_conversations_cannot_see_or_change_an_automation() {
    let service = service();
    let owner = registry(&service, "r-1");
    let other = registry(&service, "r-2");
    let created = call(
        &owner,
        "automation_create",
        json!({ "definition": weekly_definition("read") }),
    )
    .await;
    let id = created["id"].clone();

    let listed = call(&other, "automation_list", json!({})).await;
    assert_eq!(listed["automations"], json!([]));
    for name in ["automation_get", "automation_pause", "automation_delete"] {
        let result = call(&other, name, json!({ "automation_id": id })).await;
        assert_eq!(result["error"], "not_found", "{name}");
    }
    // Still there and untouched: other conversations could neither pause,
    // delete nor otherwise change it.
    let kept = service
        .get(AutomationId::parse(id.as_str().unwrap()).unwrap())
        .unwrap();
    assert_eq!(kept.conversation_id, "r-1");
    assert_eq!(
        kept.paused_reason,
        Some(flowy_automation::PausedReason::Unconfirmed)
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn invalid_arguments_are_reported_to_the_model() {
    let service = service();
    let tools = registry(&service, "r-1");
    let unknown = call(
        &tools,
        "automation_create",
        json!({ "definition": weekly_definition("read"), "budget": 1 }),
    )
    .await;
    assert_eq!(unknown["error"], "invalid_request");
    let no_schedule = call(
        &tools,
        "automation_create",
        json!({ "definition": {
            "title": "x",
            "action": { "kind": "reminder", "text": "x" }
        }}),
    )
    .await;
    assert_eq!(no_schedule["error"], "invalid_request");
    let manual = call(
        &tools,
        "automation_create",
        json!({ "definition": {
            "title": "x",
            "action": { "kind": "reminder", "text": "x" },
            "schedule": { "trigger": { "kind": "manual" } }
        }}),
    )
    .await;
    assert_eq!(manual["error"], "invalid_request");
}

#[tokio::test(flavor = "multi_thread")]
async fn same_conversation_scopes_isolate_all_management_tools() {
    let service = service();
    service.set_signed_in(true);
    let scope_a = TurnScope::project(
        Some("alpha".to_owned()),
        std::env::temp_dir().join("flowy-auto-scope-alpha"),
    );
    let scope_b = TurnScope::project(
        Some("beta".to_owned()),
        std::env::temp_dir().join("flowy-auto-scope-beta"),
    );
    let registry_a = ToolRegistry::new();
    register(&registry_a, &service, "r-shared", &scope_a);
    let registry_b = ToolRegistry::new();
    register(&registry_b, &service, "r-shared", &scope_b);
    let registry_home = registry(&service, "r-shared");

    let created = call(
        &registry_a,
        "automation_create",
        json!({ "definition": weekly_definition("read") }),
    )
    .await;
    let id = created["id"].clone();
    assert!(id.is_string(), "{created:?}");
    let trial = approve(&service, &id);
    let owner_run_id = trial.id.to_string();
    let foreign_cancel = call(
        &registry_b,
        "automation_cancel_run",
        json!({ "run_id": owner_run_id }),
    )
    .await;
    assert_eq!(
        foreign_cancel["error"], "not_found",
        "B must not cancel A's actual run: {foreign_cancel:?}"
    );
    assert_eq!(
        call(&registry_b, "automation_list", json!({})).await["automations"],
        json!([])
    );
    assert_eq!(
        call(&registry_home, "automation_list", json!({})).await["automations"],
        json!([])
    );
    let definition = weekly_definition("write");
    for (principal, label) in [(&registry_b, "B"), (&registry_home, "Home")] {
        for name in [
            "automation_get",
            "automation_pause",
            "automation_resume",
            "automation_delete",
            "automation_history",
            "automation_run_now",
        ] {
            let result =
                call(principal, name, json!({ "automation_id": id })).await;
            assert_eq!(
                result["error"], "not_found",
                "{label} {name}: {result:?}"
            );
        }
        let updated = call(
            principal,
            "automation_update",
            json!({ "automation_id": id, "definition": definition }),
        )
        .await;
        assert_eq!(
            updated["error"], "not_found",
            "{label} update: {updated:?}"
        );
        let cancelled = call(
            principal,
            "automation_cancel_run",
            json!({ "run_id": owner_run_id }),
        )
        .await;
        assert_eq!(
            cancelled["error"], "not_found",
            "{label} cancel: {cancelled:?}"
        );
    }
    // Legacy rows without a persisted scope are invisible even to Home.
    let legacy = service
        .create(
            "r-shared",
            AutomationInput {
                title: "legacy unscoped".into(),
                action: Action::Reminder {
                    text: "legacy".into(),
                },
                trigger: TriggerSpec::Once {
                    scheduled_at_ms: flowy_automation::now_ms() + 86_400_000,
                },
                access: Access::Read,
            },
        )
        .unwrap();
    assert_eq!(
        call(&registry_home, "automation_list", json!({})).await["automations"],
        json!([])
    );
    assert_eq!(
        call(
            &registry_home,
            "automation_get",
            json!({ "automation_id": legacy.id.to_string() })
        )
        .await["error"],
        "not_found"
    );
    let owner_get = call(
        &registry_a,
        "automation_get",
        json!({ "automation_id": id }),
    )
    .await;
    assert_eq!(owner_get["conversation_id"], "r-shared");
    assert!(owner_get.get("context_scope_json").is_none());
}

// start_now records the run before spawning the executor. On the current-thread
// runtime these synchronous tool calls can inspect it before the first poll.
#[tokio::test]
async fn home_can_cancel_its_own_live_run_but_project_cannot() {
    let service = service();
    service.set_signed_in(true);
    let home = registry(&service, "shared");
    let project = ToolRegistry::new();
    register(
        &project,
        &service,
        "shared",
        &TurnScope::project(Some("alpha".into()), std::env::temp_dir()),
    );
    let task = call(
        &home,
        "automation_create",
        json!({ "definition": weekly_definition("read") }),
    )
    .await;
    let trial = approve(&service, &task["id"]);
    let id = trial.id.to_string();
    let args = json!({ "run_id": id });
    let denied = call(&project, "automation_cancel_run", args.clone()).await;
    assert_eq!(denied["error"], "not_found");
    let cancelled = call(&home, "automation_cancel_run", args).await;
    assert_eq!(cancelled["run_id"], id);
    assert_eq!(cancelled["cancelled"], true);
}

async fn check_pending(access: &str) {
    let executor = Arc::new(Succeeds::default());
    let service = counted_service(executor.clone());
    let owner = registry(&service, "r-1");
    let task = call(
        &owner,
        "automation_create",
        json!({"definition": weekly_definition(access)}),
    )
    .await;
    let args = json!({"automation_id":task["id"].as_str().unwrap()});
    service.set_signed_in(true);
    let result = call(&owner, "automation_run_now", args.clone()).await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let history = call(&owner, "automation_history", args).await;
    assert_eq!(
        (
            result["error"] == "not_verified",
            history["runs"].as_array().unwrap().len(),
            executor.0.load(std::sync::atomic::Ordering::SeqCst)
        ),
        (true, 0, 0),
        "{result}"
    );
}

#[tokio::test]
async fn t3d_pending_read() {
    check_pending("read").await;
}

#[tokio::test]
async fn t3d_pending_write() {
    check_pending("write").await;
}

fn approve(service: &AutomationService, id: &Value) -> flowy_automation::Run {
    let task = service
        .get(AutomationId::parse(id.as_str().unwrap()).unwrap())
        .unwrap();
    service
        .approve(task.id, service.review(&task).unwrap())
        .unwrap()
        .unwrap()
}

async fn wait_for_trial(
    service: &AutomationService,
    trial: &flowy_automation::Run,
) {
    for _ in 0..500 {
        let run = service.run(trial.id).unwrap().unwrap();
        if run.delivered_at_ms.is_some() {
            assert_eq!(run.status, flowy_automation::RunStatus::Succeeded);
            assert!(
                service
                    .finish_trial(trial.automation_id, trial.id)
                    .unwrap()
                    .is_some()
            );
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("trial result was not delivered");
}
