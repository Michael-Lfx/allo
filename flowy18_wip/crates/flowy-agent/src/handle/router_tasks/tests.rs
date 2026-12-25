mod assignment_race;

use std::sync::Arc;
use std::time::Duration;

use flowy_agent_core::{AcceptanceQueue, OutboundContextScope, TurnScope};
use flowy_core::fs;

use super::{AgentHandle, RouterTask, RouterTaskChange, RouterTaskDraft};
use crate::handle::lock;
use crate::handle::router_tests::common::{
    MockReply, PromptGate, RouterMockServer, temp_dir, wait_idle, wait_until,
};
use crate::{
    AgentWorkspace, LlmConfig, issue_router_managed_plan_write,
    resolve_safe_local_dir, write_managed_plan,
};

fn admit(
    handle: &AgentHandle,
    router: &str,
    n: u128,
    workspace: Option<&AgentWorkspace>,
) -> String {
    handle.set_workspace_for_new_sessions(workspace.cloned());
    let target = handle
        .submit_primary_router_chat_if_active(
            n,
            "Plan only. Do not run anything.",
            Some(router),
            handle.context_generation(),
            workspace.cloned(),
        )
        .unwrap();
    assert_eq!(target, router);
    wait_idle(handle, router, "settle the admitted user turn");
    format!("submission-{n:032x}")
}

fn draft(key: &str) -> RouterTaskDraft {
    RouterTaskDraft {
        item_key: key.into(),
        title: "Review".into(),
        acceptance: "All sources checked".into(),
        depends_on: Vec::new(),
    }
}

fn project(root: &std::path::Path) -> AgentWorkspace {
    fs::create_dir_all(root).unwrap();
    AgentWorkspace {
        project_id: "same".into(),
        root: resolve_safe_local_dir(root).unwrap(),
    }
}

fn tasks(handle: &AgentHandle, router: &str) -> Vec<RouterTask> {
    handle
        .router_task_page(router, None, 32)
        .unwrap()
        .page
        .tasks
}

fn assert_denied(
    handle: &AgentHandle,
    router: &str,
    source: &str,
    task: &RouterTask,
) {
    assert!(handle.router_task_page(router, None, 32).is_err());
    assert!(
        handle
            .save_router_tasks(router, source, None, &[draft("a")])
            .is_err()
    );
    assert!(
        handle
            .change_router_task(
                router,
                &task.task_id,
                task.row_rev,
                RouterTaskChange::Delete
            )
            .is_err()
    );
}

#[derive(Debug, PartialEq, Eq)]
struct Activity {
    workers: usize,
    dispatches: usize,
    queued: usize,
    pending: usize,
    running: usize,
    claims: usize,
    receipts: usize,
    model: usize,
    titles: usize,
}

fn activity(
    handle: &AgentHandle,
    router: &str,
    server: &RouterMockServer,
) -> Activity {
    let engine = lock(&handle.inner.engine).clone().unwrap();
    let record = engine.session(router).unwrap();
    let state = &handle.inner.state;
    let store = state.work_pool.runtime_store().unwrap();
    let activity = Activity {
        workers: engine.child_session_ids(router).len(),
        dispatches: record.dispatch_requests.len(),
        queued: store.list_task_ids_for_session(router).unwrap().len(),
        pending: store.pending_work_count().unwrap(),
        running: store.list_running_work_items().unwrap().len(),
        claims: handle.active_claim_count(),
        receipts: AcceptanceQueue::new(state.root.clone())
            .all()
            .unwrap()
            .len(),
        model: server.recorded().len(),
        titles: server.title_prompts().len(),
    };
    eprintln!("router plan activity {activity:?}");
    activity
}

#[test]
fn plan_only_survives_restart_without_dispatch() {
    let dir = temp_dir("plan-reopen");
    let server = RouterMockServer::start(
        PromptGate::new(),
        Arc::new(|_, _| MockReply::Text("Ready".into())),
    );
    let host = AgentHandle::with_config(dir.to_path_buf(), server.config());
    let router = host.ensure_primary_router_session().unwrap();
    host.rename_session(&router, "Planning").unwrap();
    let cap = issue_router_managed_plan_write(
        &dir,
        &router,
        &OutboundContextScope::Scoped("home".into()),
    )
    .unwrap();
    let doc =
        write_managed_plan(&cap, "legacy.md", "- [ ] Legacy plan").unwrap();
    let source = admit(&host, &router, 101, None);
    let second = admit(&host, &router, 102, None);
    assert_eq!(tasks(&host, &router).len(), 0);
    let before = activity(&host, &router, &server);
    assert!(before.model >= 2);
    assert_eq!(
        [
            before.workers,
            before.dispatches,
            before.queued,
            before.pending,
            before.running,
            before.claims,
            before.receipts
        ],
        [0; 7]
    );
    drop(
        host.save_router_tasks(&router, &source, None, &[draft("a")])
            .unwrap(),
    );
    assert_eq!(activity(&host, &router, &server), before);
    let db =
        Arc::downgrade(&host.inner.state.work_pool.runtime_store().unwrap());
    host.prepare_shutdown();
    drop(host);
    wait_until(
        Duration::from_secs(5),
        || db.upgrade().is_none(),
        "the original runtime store must close",
    );
    let reopened = AgentHandle::with_config(dir.to_path_buf(), server.config());
    reopened.select_session(&router).unwrap();
    assert_eq!(fs::read_to_string(&doc.path).unwrap(), "- [ ] Legacy plan");
    let page = reopened.router_task_page(&router, None, 32).unwrap();
    assert_eq!(page.turn_scope, TurnScope::home());
    assert_eq!(page.page.tasks.len(), 1);
    assert_eq!(
        page.page.tasks,
        reopened
            .save_router_tasks(&router, &source, None, &[draft("a")])
            .unwrap()
    );
    let mut summary = draft("summary");
    summary.depends_on = vec!["a".into(), "b".into()];
    let items = [draft("a"), draft("b"), summary];
    let three = reopened
        .save_router_tasks(&router, &second, None, &items)
        .unwrap();
    assert_eq!(three.len(), 3);
    assert_eq!(three[2].depends_on.len(), 2);
    for predecessor in &three[..2] {
        assert!(three[2].depends_on.contains(&predecessor.task_id));
    }
    assert_eq!(
        three,
        reopened
            .save_router_tasks(&router, &second, None, &items)
            .unwrap()
    );
    assert_eq!(tasks(&reopened, &router).len(), 4);
    assert_eq!(activity(&reopened, &router, &server), before);
}

#[test]
fn router_tasks_follow_authorized_home_and_projects() {
    let dir = temp_dir("plan-spaces");
    let a = project(&dir.join("a/same"));
    let b = project(&dir.join("b/same"));
    let host = AgentHandle::with_config(dir.join("data"), LlmConfig::default());
    let router = host.ensure_primary_router_session().unwrap();
    let mut rows = Vec::new();
    for (n, space) in [(201, None), (202, Some(&a)), (203, Some(&b))] {
        let source = admit(&host, &router, n, space);
        assert_eq!(tasks(&host, &router).len(), 0);
        let batch = host
            .save_router_tasks(&router, &source, None, &[draft("a")])
            .unwrap();
        assert_eq!(batch.len(), 1);
        assert_eq!(tasks(&host, &router), batch);
        rows.push(batch);
    }
    for (space, expected) in [None, Some(&a), Some(&b)].into_iter().zip(&rows) {
        host.set_workspace_for_new_sessions(space.cloned());
        assert_eq!(&tasks(&host, &router), expected);
    }
    let other = host.create_router_project_session(b.clone()).unwrap();
    assert_eq!(tasks(&host, &other).len(), 0);
    assert_denied(&host, &router, &rows[2][0].plan_key, &rows[2][0]);
    assert!(
        host.save_router_tasks(
            &other,
            &rows[2][0].plan_key,
            None,
            &[draft("a")]
        )
        .is_err()
    );
    let own = admit(&host, &other, 204, Some(&b));
    let saved = host
        .save_router_tasks(&other, &own, None, &[draft("a")])
        .unwrap();
    assert_ne!(saved[0].task_id, rows[2][0].task_id);
    assert!(
        host.change_router_task(
            &other,
            &rows[2][0].task_id,
            rows[2][0].row_rev,
            RouterTaskChange::Delete
        )
        .is_err()
    );
    assert_eq!(tasks(&host, &other), saved);
}

#[test]
fn rejects_untrusted_sources_and_cross_scope_changes() {
    let dir = temp_dir("plan-sources");
    let ws = project(&dir.join("project"));
    let host = AgentHandle::with_config(dir.join("data"), LlmConfig::default());
    let router = host.ensure_primary_router_session().unwrap();
    let home = admit(&host, &router, 301, None);
    let initial = host
        .save_router_tasks(&router, &home, None, &[draft("a")])
        .unwrap();
    host.set_workspace_for_new_sessions(Some(AgentWorkspace::for_root(
        ws.root.clone(),
    )));
    assert_denied(&host, &router, &home, &initial[0]);
    let project_source = admit(&host, &router, 302, Some(&ws));
    let fake = format!("submission-{:032x}", 999);
    for source in ["call-1", &fake, &home] {
        assert!(
            host.save_router_tasks(&router, source, None, &[draft("a")])
                .is_err()
        );
    }
    assert!(
        host.save_router_tasks(
            &router,
            &project_source,
            Some(&home),
            &[draft("b")]
        )
        .is_err()
    );
    assert!(
        host.change_router_task(
            &router,
            &initial[0].task_id,
            initial[0].row_rev,
            RouterTaskChange::Delete
        )
        .is_err()
    );
    assert_eq!(tasks(&host, &router).len(), 0);
    let saved = host
        .save_router_tasks(&router, &project_source, None, &[draft("a")])
        .unwrap();
    let append = admit(&host, &router, 303, Some(&ws));
    let more = host
        .save_router_tasks(
            &router,
            &append,
            Some(&project_source),
            &[draft("b")],
        )
        .unwrap();
    assert_eq!(more[0].plan_key, project_source);
    assert_eq!(tasks(&host, &router).len(), 2);
    fs::rename(&ws.root, dir.join("unavailable")).unwrap();
    assert_denied(&host, &router, &project_source, &saved[0]);
    host.set_workspace_for_new_sessions(None);
    assert_eq!(tasks(&host, &router), initial);
    let standard = host.create_home_session().unwrap();
    assert_denied(&host, &standard, &home, &initial[0]);
    assert_denied(&host, "missing", &home, &initial[0]);
}

#[test]
fn stale_hosts_reject_archived_and_deleted_roots() {
    let dir = temp_dir("plan-stale");
    let stale =
        AgentHandle::with_config(dir.to_path_buf(), LlmConfig::default());
    let router = stale.ensure_primary_router_session().unwrap();
    let source = admit(&stale, &router, 401, None);
    let saved = stale
        .save_router_tasks(&router, &source, None, &[draft("a")])
        .unwrap();
    // Single execution host authority: `stale` hands off its execution lock
    // while keeping its pre-archive in-memory session snapshot live so `owner`
    // can legally mutate the data root.
    stale
        .inner
        .state
        .work_pool
        .release_execution_authority_on_drop();
    let owner =
        AgentHandle::with_config(dir.to_path_buf(), LlmConfig::default());
    owner.select_session(&router).unwrap();
    assert_eq!(tasks(&owner, &router), saved);
    owner.set_session_archived(&router, true).unwrap();
    assert_denied(&stale, &router, &source, &saved[0]);
    owner.set_session_archived(&router, false).unwrap();
    assert_eq!(tasks(&stale, &router), saved);
    owner.delete_session(&router).unwrap();
    assert_denied(&stale, &router, &source, &saved[0]);
    let store = stale.inner.state.work_pool.runtime_store().unwrap();
    let scope = super::RouterTaskScope {
        root_session_id: router,
        scope_key: "home".into(),
    };
    assert!(matches!(
        store.save_router_tasks(&scope, &source, None, &[draft("a")]),
        Err(super::StoreError::RouterTaskNotFound)
    ));
}

#[test]
fn prepared_deletion_retires_tasks_on_restart() {
    recover_root_deletion(false, false);
}

#[test]
fn legacy_committed_deletion_retires_tasks_on_restart() {
    recover_root_deletion(true, false);
}

#[test]
fn legacy_committed_deletion_retries_after_busy_runtime() {
    recover_root_deletion(true, true);
}

fn recover_root_deletion(committed: bool, block_first_boot: bool) {
    let dir = temp_dir("plan-interrupted-delete");
    let router = {
        let host =
            AgentHandle::with_config(dir.to_path_buf(), LlmConfig::default());
        let router = host.ensure_primary_router_session().unwrap();
        let source = admit(&host, &router, 402, None);
        host.save_router_tasks(&router, &source, None, &[draft("a")])
            .unwrap();
        host.artifact_store()
            .unwrap()
            .prepare_session_deletion(&router, &[], &[])
            .unwrap();
        let engine = lock(&host.inner.engine).clone().unwrap();
        engine.remove_session(&router).unwrap();
        drop(engine);
        // Interrupt either side of the old host's artifact-only commit.
        if committed {
            let marker = host
                .artifact_store()
                .unwrap()
                .root()
                .join("session-deletions")
                .join(format!("{router}.json"));
            let mut plan: serde_json::Value =
                serde_json::from_slice(&fs::read(&marker).unwrap()).unwrap();
            plan["state"] = serde_json::json!("committed");
            plan.as_object_mut().unwrap().remove("router_tasks_retired");
            fs::write(marker, serde_json::to_vec(&plan).unwrap()).unwrap();
        }
        let db = Arc::downgrade(
            &host.inner.state.work_pool.runtime_store().unwrap(),
        );
        host.prepare_shutdown();
        drop(host);
        wait_until(
            Duration::from_secs(5),
            || db.upgrade().is_none(),
            "the original runtime store must close",
        );
        router
    };
    if block_first_boot {
        // Hold a real SQLite write transaction on a second independent
        // physical connection until startup has tried to persist the index
        // and finalize the deletion.
        let blocker = crate::handle::open_existing_test_runtime_db(&dir);
        blocker.execute_batch("BEGIN IMMEDIATE").unwrap();
        let first =
            AgentHandle::with_config(dir.to_path_buf(), LlmConfig::default());
        assert!(
            first
                .artifact_store()
                .unwrap()
                .has_active_deletion_plan(&router),
            "lost the retry marker while runtime.sqlite was busy"
        );
        assert!(first.router_task_page(&router, None, 1).is_err());
        first.prepare_shutdown();
        drop(first);
        blocker.execute_batch("ROLLBACK").unwrap();
        drop(blocker);
    }
    let host =
        AgentHandle::with_config(dir.to_path_buf(), LlmConfig::default());
    assert!(
        !host
            .artifact_store()
            .unwrap()
            .has_active_deletion_plan(&router)
    );
    let store = host.inner.state.work_pool.runtime_store().unwrap();
    let scope = super::RouterTaskScope {
        root_session_id: router,
        scope_key: "home".into(),
    };
    assert!(matches!(
        store.router_task_page(&scope, None, 1),
        Err(super::StoreError::RouterTaskNotFound)
    ));
}
mod scheduling;
