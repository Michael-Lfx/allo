use super::*;
use crate::handle::router_tests::common::{ScratchDir, is_router_req};
use flowy_agent_store::{AssignmentOutcome, AssignmentPhase};
use serde_json::json;

struct Batch {
    host: AgentHandle,
    root: String,
    server: RouterMockServer,
    dir: ScratchDir,
}

impl Batch {
    fn new(count: usize) -> Self {
        Self::plan(count, false)
    }
    fn plan(count: usize, chained: bool) -> Self {
        Self::run(count, chained, false)
    }
    fn run(count: usize, chained: bool, poll: bool) -> Self {
        Self::with_gate(count, chained, poll, None)
    }
    fn with_gate(
        count: usize,
        chained: bool,
        poll: bool,
        gate: Option<Arc<PromptGate>>,
    ) -> Self {
        let gated = gate.is_some();
        let dir = temp_dir("scheduled-read");
        let server = RouterMockServer::start(
            gate.unwrap_or_else(PromptGate::new),
            Arc::new(move |req, gate| {
                if is_router_req(req)
                    && req.last_user.contains("S4_PLAN")
                    && req.last_tool_result.is_none()
                {
                    let items = (1..=count).map(|i| {
                        let deps = if chained && i == 2 {vec!["i1"]} else {vec![]};
                        json!({
                            "item_key":format!("i{i}"),
                            "title":format!("S4_ITEM_{i:02}"),
                            "acceptance":"Read only. Do not create report.csv. Return a text summary.",
                            "depends_on":deps
                        })
                    }).collect::<Vec<_>>();
                    return MockReply::ToolCalls(vec![(
                        "s4-call".into(),
                        "schedule_plan".into(),
                        json!({"items":items}),
                    )]);
                }
                if poll
                    && is_router_req(req)
                    && req
                        .last_tool_result
                        .as_ref()
                        .is_some_and(|r| r.contains("\"scheduled\""))
                {
                    return MockReply::ToolCalls(vec![(
                        "s4-poll".into(),
                        "query_work_status".into(),
                        json!({"include_full_text":true}),
                    )]);
                }
                if gated
                    && !is_router_req(req)
                    && req.last_user.contains("S4_ITEM_")
                {
                    gate.enter_and_wait(&gate.arrived_count().to_string());
                }
                MockReply::Text("Analysis complete".into())
            }),
        );
        let host = AgentHandle::with_config(dir.to_path_buf(), server.config());
        host.set_autonomous_drain(false);
        let root = host.ensure_primary_router_session().unwrap();
        host.rename_session(&root, "Batch").unwrap();
        host.submit_primary_router_chat_if_active(
            101,
            "S4_PLAN execute read-only analysis plan",
            Some(&root),
            host.context_generation(),
            None,
        )
        .unwrap();
        wait_idle(&host, &root, "plan admitted");
        assert_eq!(
            tasks(&host, &root).len(),
            count,
            "{:?}",
            server
                .recorded()
                .iter()
                .filter_map(|r| r.last_tool_result.as_ref())
                .collect::<Vec<_>>()
        );
        assert_eq!(activity(&host, &root, &server).workers, 0);
        Self {
            host,
            root,
            server,
            dir,
        }
    }
    fn rows(&self) -> Vec<crate::RouterAssignment> {
        self.host
            .router_assignments(&self.root, &tasks(&self.host, &self.root))
            .unwrap()
    }
    fn finish(&self, count: usize) {
        self.host.set_autonomous_drain(true);
        self.assert_finished(count);
    }
    fn assert_finished(&self, count: usize) {
        wait_until(
            Duration::from_secs(60),
            || {
                self.rows()
                    .iter()
                    .filter(|r| r.outcome == Some(AssignmentOutcome::Verified))
                    .count()
                    == count
            },
            "all scheduled work verified",
        );
        for i in 1..=count {
            assert_eq!(
                self.server
                    .recorded()
                    .iter()
                    .filter(|req| !is_router_req(req)
                        && req.last_user.contains(&format!("S4_ITEM_{i:02}")))
                    .count(),
                1
            );
        }
    }
}

#[test]
fn s4_plan_status_poll_never_injects_missing_file() {
    let b = Batch::run(2, false, true);
    let engine = lock(&b.host.inner.engine).clone().unwrap();
    let rec = engine.session(&b.root).unwrap();
    assert!(
        b.server.recorded().iter().any(|r| {
            r.last_tool_result.as_ref().is_some_and(|raw| {
                serde_json::from_str::<serde_json::Value>(raw).is_ok_and(|v| {
                    v["works"].is_array() && v.get("pasted_to_chat").is_none()
                })
            })
        }),
        "polling must return work status"
    );
    assert!(
        rec.question_results.is_empty(),
        "polling a text plan must not paste a missing report"
    );
}

#[test]
fn s4_refill_after_terminal() {
    let b = Batch::new(17);
    b.host.inner.refill_plans().unwrap();
    assert_eq!(b.rows().iter().filter(|r| r.ready).count(), 16);
    let last = tasks(&b.host, &b.root)[16].task_id.clone();
    assert!(
        b.rows()
            .iter()
            .any(|r| r.task_id == last && r.phase == AssignmentPhase::Prepared)
    );
    b.finish(17);
}

#[test]
fn s4_recover_after_restart() {
    let mut b = Batch::new(2);
    let ids = tasks(&b.host, &b.root);
    drop(b.host);
    b.host = AgentHandle::with_config(b.dir.to_path_buf(), b.server.config());
    assert_eq!(b.host.ensure_primary_router_session().unwrap(), b.root);
    assert_eq!(tasks(&b.host, &b.root), ids);
    b.finish(2);
}

#[test]
fn s4_concurrent_wake() {
    let b = Batch::new(3);
    std::thread::scope(|s| {
        for _ in 0..3 {
            s.spawn(|| b.host.inner.refill_plans().unwrap());
        }
    });
    assert_eq!(activity(&b.host, &b.root, &b.server).workers, 3);
    b.finish(3);
}

#[test]
fn s4_dependency_waits_without_blocking_a_sibling() {
    let b = Batch::plan(3, true);
    b.host.inner.refill_plans().unwrap();
    let second = tasks(&b.host, &b.root)[1].task_id.clone();
    assert!(
        b.rows().iter().any(
            |r| r.task_id == second && r.phase == AssignmentPhase::Prepared
        )
    );
    assert_eq!(b.rows().iter().filter(|r| r.ready).count(), 2);
    b.finish(3);
}

#[test]
fn s4_cancelled_predecessor_and_wrong_scope_do_not_dispatch() {
    let b = Batch::plan(2, true);
    let first = tasks(&b.host, &b.root)[0].task_id.clone();
    let rows = b.rows();
    let row = rows.iter().find(|r| r.task_id == first).unwrap();
    b.host
        .set_workspace_for_new_sessions(Some(project(&b.dir.join("other"))));
    b.host.inner.refill_plans().unwrap();
    assert_eq!(activity(&b.host, &b.root, &b.server).workers, 0);
    b.host.set_workspace_for_new_sessions(None);
    b.host.revoke_router_assignment(&b.root, row).unwrap();
    b.host.inner.refill_plans().unwrap();
    assert_eq!(activity(&b.host, &b.root, &b.server).workers, 0);
}

#[test]
fn s4_return_to_scope_wakes_unsent_plan() {
    let b = Batch::new(1);
    b.host
        .set_workspace_for_new_sessions(Some(project(&b.dir.join("away"))));
    b.host.set_autonomous_drain(true);
    wait_until(
        Duration::from_secs(10),
        || lock(&b.host.inner.state.plan_pass).is_none(),
        "other scope examined",
    );
    assert_eq!(activity(&b.host, &b.root, &b.server).workers, 0);
    b.host.set_workspace_for_new_sessions(None);
    b.assert_finished(1);
}

#[test]
fn s4_orphan_reservation_does_not_create_a_second_worker() {
    let b = Batch::new(2);
    let initial = b.rows();
    let task = tasks(&b.host, &b.root)[0].task_id.clone();
    let row = initial.iter().find(|r| r.task_id == task).unwrap();
    let scope = flowy_agent_store::RouterTaskScope {
        root_session_id: b.root.clone(),
        scope_key: b.host.active_context_scope_key().unwrap(),
    };
    let db = b.host.inner.state.work_pool.runtime_store().unwrap();
    let reserved = db
        .reserve_assignment(&scope, row, "w-interrupted", 1)
        .unwrap();
    for _ in 0..2 {
        b.host.inner.refill_plans().unwrap();
    }
    assert_eq!(db.assignment(&scope, &row.assignment_id).unwrap(), reserved);
    assert_eq!(activity(&b.host, &b.root, &b.server).workers, 1);
}

mod recovery;
