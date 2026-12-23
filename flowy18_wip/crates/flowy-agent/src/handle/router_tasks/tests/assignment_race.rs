//! Real queue, execution store and loopback model. A completed competing
//! drain is the negative barrier. The watchdog never licenses a zero count.
mod eviction;
mod recovery;
mod replacements;
mod windows;
use super::*;
use crate::handle::{
    router, router_tasks::RouterTaskRole, router_tests::common::ScratchDir,
};
use flowy_agent_core::{AcceptedMessage, WorkAccessMode};
use flowy_agent_store::{
    AssignmentPhase, RouterAssignment, RouterTaskScope, RuntimeStore, TaskId,
    WorkQueueStatus,
};
use std::sync::mpsc;

const WORK: &str = "WORK_T17 check frozen evidence and return text";
const TIMEOUT: Duration = Duration::from_secs(20);

struct Plan {
    host: AgentHandle,
    dir: ScratchDir,
    server: RouterMockServer,
    root: String,
    grant: String,
    task: RouterTask,
    role: RouterTaskRole,
    row: RouterAssignment,
    scope: RouterTaskScope,
}

#[expect(
    clippy::disallowed_methods,
    reason = "inject settlement failures only on the normalized test fixture path"
)]
fn interrupt_settlement(p: &Plan) -> rusqlite::Connection {
    let db = rusqlite::Connection::open(
        flowy_core::persistence::windows_extended_path(
            &p.dir.join("runtime.sqlite"),
        ),
    )
    .unwrap();
    db.execute_batch("CREATE TRIGGER cut_settlement BEFORE UPDATE OF outcome ON task_assignments
        WHEN NEW.outcome IS NOT NULL BEGIN SELECT RAISE(ABORT,'interrupted'); END;").unwrap();
    db
}

fn posts(server: &RouterMockServer) -> usize {
    server
        .recorded()
        .iter()
        .filter(|req| req.last_user.contains("WORK_T17"))
        .count()
}

impl Plan {
    fn new() -> Self {
        let dir = temp_dir("assignment-wakeup");
        let server = RouterMockServer::start(
            PromptGate::new(),
            Arc::new(|_, _| MockReply::Text("Sources verified.".into())),
        );
        let host = AgentHandle::with_config(dir.to_path_buf(), server.config());
        host.set_autonomous_drain(false);
        let root = host.ensure_primary_router_session().unwrap();
        host.rename_session(&root, "Planning").unwrap();
        host.submit_primary_router_chat_if_active(
            101,
            "Authorize only T17 read-only checks.",
            Some(&root),
            host.context_generation(),
            None,
        )
        .unwrap();
        wait_idle(&host, &root, "authorization");
        let grant = format!("submission-{:032x}", 101_u128);
        let items = (1..=65)
            .map(|i| draft(&format!("T{i:02}")))
            .collect::<Vec<_>>();
        let before = activity(&host, &root, &server);
        let tasks =
            host.save_router_tasks(&root, &grant, None, &items).unwrap();
        let task = tasks[16].clone();
        assert_eq!(task.item_key, "T17");
        let role = RouterTaskRole {
            slot_key: "review".into(),
            required: true,
            operation_key: "plan17".into(),
            brief: WORK.into(),
            access_mode: WorkAccessMode::ReadOnly,
            target_work_id: None,
            expected_files: Vec::new(),
        };
        let row = host
            .prepare_router_assignments(
                &root,
                &grant,
                &task.task_id,
                task.goal_rev,
                std::slice::from_ref(&role),
            )
            .unwrap()
            .remove(0);
        assert_eq!(activity(&host, &root, &server), before);
        assert_eq!(
            host.router_assignments(&root, &tasks).unwrap(),
            std::slice::from_ref(&row)
        );
        let scope = RouterTaskScope {
            root_session_id: root.clone(),
            scope_key: host.active_context_scope_key().unwrap(),
        };
        Self {
            host,
            dir,
            server,
            root,
            grant,
            task,
            role,
            row,
            scope,
        }
    }

    fn dispatch(&self) -> Result<RouterAssignment, &'static str> {
        self.host.dispatch_router_assignment(
            &self.root,
            &self.grant,
            &self.row.assignment_id,
            &self.role,
        )
    }
    fn store(&self) -> Arc<RuntimeStore> {
        self.host.inner.state.work_pool.runtime_store().unwrap()
    }
    fn read(&self) -> RouterAssignment {
        self.store()
            .assignment(&self.scope, &self.row.assignment_id)
            .unwrap()
    }
    fn receipt(&self) -> AcceptedMessage {
        AcceptanceQueue::new(self.dir.to_path_buf())
            .find_assignment(self.row.assignment_id.as_str())
            .unwrap()
            .unwrap()
    }
    fn restart(mut self) -> Self {
        drop(self.host);
        self.host = AgentHandle::with_config(
            self.dir.to_path_buf(),
            self.server.config(),
        );
        self.host.set_autonomous_drain(false);
        self
    }
    fn prove_blocked(&self) {
        self.host.set_autonomous_drain(true);
        for _ in 0..4 {
            self.host.inner.kick_autonomous_drain();
            assert!(self.host.run_accepted_once().unwrap().is_none());
        }
        self.host.set_autonomous_drain(false);
        let row = self.read();
        let journal = self.receipt();
        assert_eq!(journal.attempts, 0);
        assert!(journal.lease.is_none() && journal.submission_id.is_none());
        assert_eq!(row.receipt_id.as_deref(), Some(journal.id.as_str()));
        assert!(row.attempt_id.is_none() && row.submission_id.is_none());
        assert_eq!(self.host.active_claim_count(), 0);
        assert_eq!(posts(&self.server), 0);
    }
}

#[test]
fn interrupted_assignment_cannot_be_taken_by_another_wakeup() {
    let p = Plan::new();
    let runtime = p.host.inner.clone();
    let db = p.store();
    let scope = p.scope.clone();
    let id = p.row.assignment_id.clone();
    p.host.set_autonomous_drain(true);
    p.host
        .set_after_worker_strict_enqueue_before_ledger_hook(Some(Arc::new(
            move |_, _| {
                let row = db.assignment(&scope, &id).unwrap();
                assert_eq!(row.phase, AssignmentPhase::Bound);
                assert!(!row.ready);
                let receipt = AcceptanceQueue::new(runtime.state.root.clone())
                    .find_assignment(id.as_str())
                    .unwrap()
                    .unwrap();
                let queued = db
                    .get_work_item(&TaskId::new(&receipt.id).unwrap())
                    .unwrap()
                    .unwrap();
                assert_eq!(queued.status, WorkQueueStatus::Queued);
                assert_eq!(row.receipt_id.as_ref(), Some(&receipt.id));
                runtime.kick_autonomous_drain();
                let second = runtime.clone();
                let (done, completed) = mpsc::sync_channel(1);
                let drain = std::thread::spawn(move || {
                    let result =
                        second.run_accepted_once().map(|r| r.is_none());
                    let _ = done.send(result);
                });
                assert_eq!(completed.recv_timeout(TIMEOUT), Ok(Ok(true)));
                drain.join().unwrap();
                Err("SC_INTERRUPTED")
            },
        )));
    assert_eq!(p.dispatch().unwrap_err(), "SC_INTERRUPTED");
    p.host
        .set_after_worker_strict_enqueue_before_ledger_hook(None);
    let engine = lock(&p.host.inner.engine).clone().unwrap();
    assert!(
        engine
            .session(&p.root)
            .unwrap()
            .dispatch_requests
            .is_empty()
    );
    drop(engine);
    p.prove_blocked();
    let saved = p.read();
    let p = p.restart();
    p.prove_blocked();
    assert_eq!(p.read(), saved);
    let published = p.dispatch().unwrap();
    assert!(published.ready);
    assert_eq!(published.receipt_id, saved.receipt_id);
    assert_eq!(p.store().pending_work_count().unwrap(), 1);
    assert_eq!(p.dispatch().unwrap(), published);
    assert_eq!(
        p.host
            .router_assignments(&p.root, std::slice::from_ref(&p.task))
            .unwrap(),
        [published]
    );
}

#[test]
fn task_evidence_rejects_same_count_rebinding_without_dispatching() {
    let p = Plan::new();
    let page = p.host.router_task_page(&p.root, None, 256).unwrap();
    let revision = p.host.router_task_revision();
    let before = p.host.router_page_assignments(&page, &[]).unwrap();
    assert_eq!(before.len(), 1);
    assert_eq!(
        p.host
            .router_task_evidence(&page, &before)
            .unwrap()
            .results
            .len(),
        0
    );
    p.dispatch().unwrap();
    assert!(p.host.router_task_revision() > revision);
    let current = p.host.router_page_assignments(&page, &[]).unwrap();
    assert_eq!(current.len(), before.len());
    assert_ne!(current, before);
    assert!(p.host.router_task_evidence(&page, &before).is_err());
    assert_eq!(
        p.host
            .router_task_evidence(&page, &current)
            .unwrap()
            .results
            .len(),
        0
    );
    assert_eq!(posts(&p.server), 0);
}

#[test]
fn task_revision_revokes_published_answer_in_same_context() {
    let p = Plan::new();
    p.dispatch().unwrap();
    let dispatched = p.host.router_task_revision();
    p.host.set_autonomous_drain(true);
    p.host.inner.kick_autonomous_drain();
    wait_until(
        TIMEOUT,
        || p.receipt().assignment_acknowledged && !p.host.has_active_claim(),
        "task answer",
    );
    let page = p.host.router_task_page(&p.root, None, 256).unwrap();
    let before = p.host.router_page_assignments(&page, &[]).unwrap();
    let revision = p.host.router_task_revision();
    assert!(revision > dispatched);
    let epoch = p.host.context_generation();
    let evidence = p.host.router_task_evidence(&page, &before).unwrap();
    assert_eq!(evidence.results.len(), 1);
    assert_eq!(p.host.router_task_revision(), revision);
    let _ = p.host.drain_updates();
    p.host
        .revoke_router_assignment(&p.root, &before[0])
        .unwrap();
    assert_eq!(p.host.context_generation(), epoch);
    assert!(p.host.router_task_revision() > revision);
    assert!(
        p.host
            .drain_updates()
            .iter()
            .any(|u| matches!(u, crate::AgentUpdate::Sessions))
    );
    assert!(p.host.router_task_evidence(&page, &before).is_err());
    let after = p.host.router_page_assignments(&page, &[]).unwrap();
    assert_eq!(before.len(), after.len());
    assert_eq!(
        p.host
            .router_task_evidence(&page, &after)
            .unwrap()
            .results
            .len(),
        0
    );
    let revoked = p.host.router_task_revision();
    assert!(
        p.host
            .revoke_router_assignment(&p.root, &before[0])
            .is_err()
    );
    assert_eq!(p.host.router_task_revision(), revoked);
    assert_eq!(posts(&p.server), 1);
}

#[test]
fn off_page_work_is_current_only_until_the_goal_changes() {
    let p = Plan::new();
    let bound = p.dispatch().unwrap();
    let p = p.restart();
    let page = p.host.router_task_page(&p.root, None, 1).unwrap();
    assert_ne!(page.page.tasks[0].task_id, bound.task_id);
    let workers = [bound.work_id.clone().unwrap()];
    let read = |snapshot: &crate::ScopedRouterTaskPage| {
        p.host.router_page_assignments(snapshot, &workers)
    };
    assert_eq!(read(&page).unwrap(), [bound], "visible member {workers:?}");
    p.host
        .change_router_task(
            &p.root,
            &p.task.task_id,
            p.task.row_rev,
            RouterTaskChange::Edit {
                title: p.task.title.clone(),
                acceptance: "revised".into(),
                position: p.task.position,
                depends_on: Vec::new(),
            },
        )
        .unwrap();
    assert!(read(&page).is_err());
    let fresh = p.host.router_task_page(&p.root, None, 1).unwrap();
    assert_eq!(read(&fresh).unwrap(), Vec::<RouterAssignment>::new());
    assert_eq!(posts(&p.server), 0);
}

#[test]
fn published_once_executes_once_across_kicks_and_reopen() {
    let p = Plan::new();
    let published = p.dispatch().unwrap();
    assert!(published.ready);
    let mut changed = p.role.clone();
    changed.brief.push_str(" different intent");
    assert!(
        p.host
            .dispatch_router_assignment(
                &p.root,
                &p.grant,
                &p.row.assignment_id,
                &changed
            )
            .is_err()
    );
    assert_eq!(p.dispatch().unwrap(), published);
    p.host.set_autonomous_drain(true);
    for _ in 0..32 {
        p.host.inner.kick_autonomous_drain();
    }
    wait_until(
        TIMEOUT,
        || p.receipt().assignment_acknowledged && !p.host.has_active_claim(),
        "one committed result",
    );
    assert_eq!(posts(&p.server), 1);
    assert_eq!(p.receipt().attempts, 1);
    let row = p.read();
    assert!(row.attempt_id.is_some() && row.submission_id.is_some());
    assert_eq!(row.submission_id, p.receipt().submission_id);
    assert_eq!(row.attempt_id, p.receipt().last_attempt_id);
    let p = p.restart();
    assert_eq!(p.dispatch().unwrap(), p.read());
    assert!(p.host.run_accepted_once().unwrap().is_none());
    assert_eq!(posts(&p.server), 1);
    assert_eq!(
        p.host
            .router_assignment_history(&p.root, &row.assignment_id)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(p.receipt().attempts, 1);
}

fn invalidate_before_activation(late: bool, revoke: bool) {
    let p = Plan::new();
    let row = p.dispatch().unwrap();
    let task = p.task.clone();
    let scope = p.scope.clone();
    let store = p.store();
    let cut = Arc::new(move |_: &str| {
        if revoke {
            store.cancel_assignment(&scope, &row).unwrap();
        } else {
            store
                .change_router_task(
                    &scope,
                    &task.task_id,
                    task.row_rev,
                    RouterTaskChange::Edit {
                        title: task.title.clone(),
                        acceptance: "new criteria".into(),
                        position: task.position,
                        depends_on: Vec::new(),
                    },
                )
                .unwrap();
        }
    });
    if late {
        p.host.set_before_accepted_submit_hook(Some(cut));
    } else {
        p.host.set_before_accepted_bind_hook(Some(cut));
    }
    assert!(!matches!(p.host.run_accepted_once(), Ok(Some(_))));
    p.host.set_before_accepted_submit_hook(None);
    p.host.set_before_accepted_bind_hook(None);
    assert_eq!(p.read().phase, AssignmentPhase::Cancelled);
    assert!(p.read().attempt_id.is_none());
    assert_eq!(p.store().list_running_work_items().unwrap().len(), 0);
    assert_eq!(p.host.active_claim_count(), 0);
    let p = p.restart();
    assert!(p.host.run_accepted_once().unwrap().is_none());
    assert_eq!(posts(&p.server), 0);
    assert!(p.read().outcome.is_none());
}

#[test]
fn edits_and_revocation_before_or_after_lease_binding_prevent_start() {
    for late in [false, true] {
        for revoke in [false, true] {
            invalidate_before_activation(late, revoke);
        }
    }
}

#[test]
fn ordinary_revision_cannot_drop_assignment_but_explicit_stop_still_works() {
    let p = Plan::new();
    let row = p.dispatch().unwrap();
    let work = row.work_id.as_deref().unwrap();
    let revise = |host: &AgentHandle| {
        host.revise_work(
            &p.root,
            work,
            "只读 A.txt，另存并只交付 B.txt",
            "revision",
        )
    };
    assert_eq!(revise(&p.host), Err("ASSIGNMENT_CONFLICT"));
    assert_eq!(p.read(), row);
    assert!(!p.receipt().cancelled);
    let stop = p.host.cancel_work(&p.root, work).unwrap();
    assert_eq!(stop.cancelled_receipt_ids, [p.receipt().id]);
    assert!(p.receipt().cancelled && p.receipt().assignment_acknowledged);
    assert_eq!(p.read().phase, AssignmentPhase::Cancelled);
    assert_eq!(revise(&p.host), Err("ASSIGNMENT_CONFLICT"));
    let p = p.restart();
    assert!(p.host.run_accepted_once().unwrap().is_none());
    assert_eq!(posts(&p.server), 0);
}

#[test]
fn cancelling_queued_receipt_revokes_assignment_across_restart() {
    let p = Plan::new();
    cancel_unstarted(p, false);
}

#[test]
fn cancel_after_bind_before_activation_revokes_the_exact_assignment() {
    cancel_unstarted(Plan::new(), true);
}

fn cancel_unstarted(p: Plan, bound: bool) {
    let id = p.dispatch().unwrap().receipt_id.unwrap();
    let host = p.host.clone();
    let cancel = move |_: &str| {
        host.cancel_task(crate::handle::TaskTarget::Receipt(id.clone()))
            .unwrap();
    };
    if bound {
        p.host
            .set_before_accepted_submit_hook(Some(Arc::new(cancel)));
        assert!(!matches!(p.host.run_accepted_once(), Ok(Some(_))));
        p.host.set_before_accepted_submit_hook(None);
        assert!(p.receipt().submission_id.is_some());
    } else {
        cancel("");
        drop(cancel);
    }
    assert_eq!(p.read().phase, AssignmentPhase::Cancelled);
    assert!(p.receipt().assignment_acknowledged);
    let p = p.restart();
    assert_eq!(p.dispatch().unwrap().phase, AssignmentPhase::Cancelled);
    assert!(p.host.run_accepted_once().unwrap().is_none());
    assert_eq!(posts(&p.server), 0);
}

#[test]
fn ordinary_dispatch_does_not_require_a_business_assignment() {
    let p = Plan::new();
    let sent = p
        .host
        .inner
        .dispatch_work_from_router(
            &p.root,
            router::DispatchWorkRequest {
                brief: WORK.into(),
                caller_submission_id: Some(p.grant.clone()),
                request_id: Some("ordinary".into()),
                requested_mode: Some(WorkAccessMode::ReadOnly),
                explicit_dispatch_turn_scope: Some(TurnScope::home()),
                ..Default::default()
            },
        )
        .unwrap();
    p.host.set_autonomous_drain(true);
    let queue = AcceptanceQueue::new(p.dir.to_path_buf());
    wait_until(
        TIMEOUT,
        || {
            queue
                .get(&sent.receipt_id)
                .unwrap()
                .unwrap()
                .completed_at_ms
                .is_some()
        },
        "ordinary control",
    );
    assert_eq!(posts(&p.server), 1);
    assert_eq!(p.read(), p.row);
}
