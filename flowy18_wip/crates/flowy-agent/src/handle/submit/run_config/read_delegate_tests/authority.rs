//! Adversarial handoffs at real Worker and provider boundaries.
use super::{
    ChildWorkState, Fixture, MockReply, WAIT, ask_once, child_reply, is_child,
    task, verified, wait_idle, wait_until,
};
use crate::handle::lock;
use flowy_agent_core::PermissionMode;
use serde_json::{Value, json};
use std::sync::atomic::{AtomicUsize, Ordering};

#[test]
fn parent_reserves_across_batches_and_rejects_duplicate_or_fifth_item() {
    let step = AtomicUsize::new(0);
    let run = Fixture::start(3, 1024, move |req, g| {
        if is_child(req) {
            if let Some(text) = req.last_tool_result.as_deref()
                && let Some(n) =
                    (1..=3).find(|n| text.contains(&format!("red-1-{n}")))
            {
                g.enter_and_wait(&format!("result-{n}"));
            }
            return child_reply(req);
        }
        if !req.last_user.contains("worker-check-")
            && req.last_tool_result.is_none()
        {
            return MockReply::Text("收到。".into());
        }
        let (id, tasks) = match step.fetch_add(1, Ordering::SeqCst) {
            0 => ("first", vec![task(1), task(2), task(3)]),
            1 => ("second", vec![task(4)]),
            2 => ("fifth", vec![task(4)]),
            _ => return MockReply::Text("已核对。".into()),
        };
        MockReply::ToolCalls(vec![(
            id.into(),
            "delegate_read".into(),
            json!({"tasks":tasks}),
        )])
    });
    let router = run.submit(1, 1, 4);
    run.gate.wait_for_arrivals(3, WAIT);
    for n in (1..=3).rev() {
        let key = format!("result-{n}");
        run.gate.wait_for_key(&key, WAIT);
        run.gate.release(&key);
        if n > 1 {
            wait_until(
                WAIT,
                || run.handle.work_read_delegation_stats().0 == n - 1,
                "summaries released in reverse order",
            );
        }
    }
    run.settled(&router, ChildWorkState::Completed);
    assert_eq!(run.child_posts().len(), 8);
    let calls = run.handle.session_invocation_records(&run.worker(&router));
    assert_eq!(calls.len(), 3);
    let mut successes = Vec::new();
    for call in &calls {
        if !call.is_error {
            let value: Value =
                serde_json::from_str(call.output.as_deref().unwrap()).unwrap();
            successes.push(value["results"].clone());
        }
    }
    assert_eq!(successes.len(), 2);
    let three = successes
        .iter()
        .find(|x| x.as_array().unwrap().len() == 3)
        .unwrap();
    for n in 1..=3 {
        verified(&three[n - 1], n);
    }
    let one = successes
        .iter()
        .find(|x| x.as_array().unwrap().len() == 1)
        .unwrap();
    verified(&one[0], 4);
    assert_eq!(run.handle.work_read_delegation_stats(), (0, 0, 8, 8));
    assert_eq!(run.handle.work_read_delegation_usage(), (8, 4, 0, 0));
}

#[test]
fn repeated_parent_call_id_cannot_open_a_second_section() {
    let turn = AtomicUsize::new(0);
    let run = Fixture::start(1, 1024, move |req, _| {
        if is_child(req) {
            return child_reply(req);
        }
        match turn.fetch_add(1, Ordering::SeqCst) {
            0 => ask_once(req, json!([task(1)])),
            1 => super::tool("delegate_read", json!({"tasks":[task(2)]})),
            _ => MockReply::Text("已核对。".into()),
        }
    });
    let router = run.submit(1, 1, 2);
    run.settled(&router, ChildWorkState::Completed);
    let posts = run.child_posts();
    assert_eq!(posts.len(), 2);
    let text = posts[1].last_tool_result.as_deref().unwrap();
    assert!(text.contains("red-1-1") && !text.contains("red-1-2"));
    assert_eq!(run.handle.work_read_delegation_stats(), (0, 0, 2, 2));
}

fn revoke_at_boundary(
    after_read: bool,
    revoke: impl FnOnce(&Fixture, &str, &str),
) {
    let run = Fixture::start(1, 1024, move |req, g| {
        if is_child(req) {
            if req.last_tool_result.is_some() == after_read {
                g.enter_and_wait("in-flight");
            }
            return child_reply(req);
        }
        ask_once(req, json!([task(1)]))
    });
    let router = run.submit(1, 1, 1);
    run.gate.wait_for_key("in-flight", WAIT);
    let worker = run.worker(&router);
    wait_idle(&run.handle, &router, "router available");
    let expected = if after_read { 2 } else { 1 };
    assert_eq!(run.child_posts().len(), expected);
    revoke(&run, &router, &worker);
    run.gate.release("in-flight");
    wait_idle(&run.handle, &worker, "worker exited after revocation");
    wait_until(
        WAIT,
        || run.handle.active_claim_count() == 0,
        "claim returned",
    );
    let calls = run.handle.session_invocation_records(&worker);
    assert_eq!(calls.len(), 1);
    assert_eq!(run.child_posts().len(), expected, "sends after revocation");
    assert!(calls[0].is_error);
    assert!(
        !calls[0]
            .output
            .as_deref()
            .unwrap_or_default()
            .contains("verified")
    );
    assert_eq!(run.child_posts().len(), expected);
    assert_eq!(
        run.handle.work_read_delegation_stats(),
        (0, 0, expected as u64, expected as u64)
    );
}

#[test]
fn permission_change_after_read_rejects_even_a_correct_late_answer() {
    revoke_at_boundary(true, |run, root, _| {
        run.handle
            .inner
            .state
            .set_runtime_permission_mode(root, PermissionMode::Auto);
    });
}

#[test]
fn revised_worker_cannot_attach_the_prior_versions_result() {
    revoke_at_boundary(true, |run, _, worker| {
        let engine = lock(&run.handle.inner.engine).clone().unwrap();
        let version = engine.current_task_version(worker).unwrap();
        engine
            .initialize_worker_task_version(worker, version + 1)
            .unwrap();
    });
}

#[test]
fn service_generation_change_prevents_second_send() {
    revoke_at_boundary(false, |run, _, _| {
        let _ = run.handle.inner.bump_service_epoch();
    });
    // A credential rotation at the same endpoint preserves both route counters.
    revoke_at_boundary(false, |run, _, _| {
        let mut config = run.handle.current_config();
        let epoch = run.handle.inner.service_epoch();
        let revision = run.handle.inner.route_revision();
        config.api_key = Some("rotated-local-fixture".into());
        run.handle.apply_config(config).unwrap();
        assert_eq!(run.handle.inner.service_epoch(), epoch);
        assert_eq!(run.handle.inner.route_revision(), revision);
    });
}

#[test]
fn unconfirmed_lease_or_disabled_grant_stops_only_the_child() {
    for failure in [false, true] {
        revoke_at_boundary(false, |run, _, worker| {
            let state = &run.handle.inner.state;
            let (id, attempt) = lock(&state.active_claims)
                .values()
                .find(|c| c.session_id == worker)
                .map(|c| (c.receipt_id.clone(), c.attempt_id.clone()))
                .unwrap();
            let lease = state.work_read_lease(&attempt).unwrap();
            let queue =
                flowy_agent_core::AcceptanceQueue::new(state.root.clone());
            let renewed = if failure {
                Err(std::io::Error::other("test renewal unavailable"))
            } else {
                let stale = queue.renew_lease(
                    &id,
                    "not-current",
                    crate::handle::now_ms(),
                    30_000,
                );
                assert!(matches!(stale, Ok(false)));
                stale
            };
            crate::handle::HostState::observe_work_read_renewal(
                Some(&lease),
                &renewed,
            );
            crate::handle::HostState::observe_work_read_renewal(
                Some(&lease),
                &Ok(true),
            );
            assert!(lease.is_cancelled());
            assert!(
                !lock(&state.active_claims)
                    .get(&id)
                    .unwrap()
                    .heartbeat_cancel
                    .is_cancelled()
            );
        });
    }
    revoke_at_boundary(false, |run, _, _| {
        run.handle.set_work_read_delegation_limit(0);
    });
}

#[test]
fn new_user_turn_on_same_root_withdraws_pending_read() {
    revoke_at_boundary(false, |run, root, _| {
        run.handle
            .submit_router_message(root, 99, "先别发，等待我确认。")
            .unwrap();
        wait_idle(&run.handle, root, "new user turn persisted");
    });
}

#[test]
fn replacement_reference_under_same_message_id_does_not_inherit_a_grant() {
    revoke_at_boundary(false, |run, root, _| {
        let state = &run.handle.inner.state;
        let origin = format!("submission-{:032x}", 1);
        let mut context = state.router_turn_submission(root, &origin).unwrap();
        context.context_references =
            vec![super::reference(&run.root.join("project-1"), 1, 2)];
        state.record_router_turn_submission(root, &origin, context);
    });
}

#[test]
fn dispatched_prerequisite_cannot_enable_an_unverified_plan() {
    use super::{
        AgentHandle, AgentWorkspace, PromptGate, PromptSubmission,
        RouterMockServer, has_tool, is_router_req, reference, temp_dir,
    };
    use std::sync::Arc;
    let root = temp_dir("no-delegation-in-plan");
    let project = root.join("project");
    std::fs::create_dir_all(&project).unwrap();
    let gate = PromptGate::new();
    let server = RouterMockServer::start(
        gate.clone(),
        Arc::new(|req, g| {
            if is_router_req(req)
                && req.last_tool_result.is_none()
                && req.last_user.contains("plan-parent")
            {
                return super::tool(
                    "dispatch_work",
                    json!({"request_id":"step","brief":"first-step-only","completes_request":false}),
                );
            }
            if !is_router_req(req) && req.last_user.contains("first-step-only")
            {
                g.record_arrival("step");
            }
            MockReply::Text("收到。".into())
        }),
    );
    let mut config = server.config();
    config.max_tokens = 1024;
    config.context_window = 32_768;
    let handle = AgentHandle::with_config(root.to_path_buf(), config);
    handle.set_autonomous_drain(true);
    handle.set_work_read_delegation_limit(1);
    let router = handle
        .create_router_project_session(AgentWorkspace {
            root: project.clone(),
            project_id: "p".to_owned(),
        })
        .unwrap();
    handle
        .submit_router_submission_if_active(
            1,
            PromptSubmission {
                text: "plan-parent".to_owned(),
                references: vec![reference(&project, 1, 1)],
                ..PromptSubmission::default()
            },
            Some(&router),
            handle.context_generation(),
            None,
        )
        .unwrap();
    gate.wait_for_key("step", WAIT);
    let worker = handle.child_works(&router).remove(0).work_id;
    wait_idle(&handle, &worker, "prerequisite settled");
    let receipts = flowy_agent_core::AcceptanceQueue::new(root.to_path_buf())
        .all()
        .unwrap();
    assert!(receipts.iter().any(|r| {
        r.target_session_id.as_ref() == Some(&worker)
            && r.dispatch_fingerprint
                .as_deref()
                .is_some_and(|s| s.starts_with("dispatch-v2:step:"))
    }));
    assert!(
        server
            .recorded()
            .iter()
            .all(|req| !has_tool(req, "delegate_read") && !is_child(req))
    );
}

#[test]
fn parent_ticket_outlives_a_cancelled_blocking_read_and_permit_is_free() {
    let run = Fixture::start(1, 1024, |req, _| {
        if is_child(req) {
            return child_reply(req);
        }
        ask_once(req, json!([task(1)]))
    });
    let granted = lock(&run.handle.inner.state.read_delegation)
        .clone()
        .unwrap();
    let gate = run.gate.clone();
    let first = AtomicUsize::new(0);
    assert!(
        granted
            .before_read
            .set(std::sync::Arc::new(move || {
                if first.fetch_add(1, Ordering::SeqCst) == 0 {
                    gate.enter_and_wait("blocking-read");
                }
            }))
            .is_ok()
    );
    let router = run.submit(1, 1, 1);
    run.gate.wait_for_key("blocking-read", WAIT);
    let worker = run.worker(&router);
    let engine = lock(&run.handle.inner.engine).clone().unwrap();
    assert_eq!(run.handle.work_read_delegation_stats(), (0, 0, 1, 1));
    std::thread::scope(|scope| {
        let cancel = scope.spawn(|| run.handle.cancel_work(&router, &worker));
        wait_until(
            WAIT,
            || engine.is_cancelling(&worker),
            "parent received stop",
        );
        assert!(engine.is_active(&worker));
        assert_eq!(run.handle.work_pool().active_slot_count(), 1);
        let other = run.submit(2, 2, 1);
        run.settled(&other, ChildWorkState::Completed);
        verified(&run.results(&other)[0], 1);
        assert!(engine.is_active(&worker));
        assert_eq!(run.child_posts().len(), 3);
        run.gate.release("blocking-read");
        cancel.join().unwrap().unwrap();
    });
    run.settled(&router, ChildWorkState::Stopped);
    wait_until(
        WAIT,
        || {
            !engine.is_active(&worker)
                && run.handle.work_pool().active_slot_count() == 0
        },
        "real read and parent exited",
    );
    assert_eq!(run.child_posts().len(), 3);
    assert_eq!(run.handle.work_read_delegation_stats(), (0, 0, 3, 3));
    assert_eq!(run.handle.work_read_delegation_usage(), (3, 2, 0, 0));
}

#[test]
fn temporary_check_cannot_satisfy_the_parent_tool_goal() {
    use super::{has_tool, is_router_req, tool};
    use flowy_agent_core::{ContentBlock, MessageSource, SubmissionOutcome};
    for goal in ["delegate_read", "glob"] {
        let step = AtomicUsize::new(0);
        let run = Fixture::with_replies(1, 1024, move |req, _| {
            if is_router_req(req) {
                if req.last_user.contains("project-request-1")
                    && req.last_tool_result.is_none()
                {
                    return tool(
                        "dispatch_work",
                        json!({"request_id":"goal", "brief":"worker-check-1","mode":"read_write","goal_capability":goal}),
                    );
                }
                return MockReply::Text("已受理。".into());
            }
            if !has_tool(req, "glob") {
                return MockReply::Text("收到。".into());
            }
            match step.fetch_add(1, Ordering::SeqCst) {
                0 if goal == "glob" => {
                    tool("glob", json!({"pattern":"source-*.txt"}))
                }
                // The selected file only has three lines. A diagnostic reply
                // still counts as a tool reply but cannot prove delivery.
                0 if has_tool(req, "delegate_read") => tool(
                    "delegate_read",
                    json!({"tasks":[{"source":1,"start":4,"end":4,"check":"nonempty_lines"}]}),
                ),
                n if n
                    == usize::from(
                        goal == "glob" || has_tool(req, "delegate_read"),
                    ) =>
                {
                    MockReply::ToolCalls(vec![(
                        "inspect".into(),
                        "grep".into(),
                        json!({"pattern":"["}),
                    )])
                }
                _ if goal == "delegate_read" => {
                    MockReply::HttpStatus(400, "parent failed".into())
                }
                _ => MockReply::Text("处理结束。".into()),
            }
        });
        run.handle.set_autonomous_drain(false);
        let router = run.submit(1, 1, 1);
        wait_idle(&run.handle, &router, "capability dispatched");
        let worker = run.worker(&router);
        let turn = run.handle.run_accepted_once().unwrap().unwrap();
        assert_eq!(turn.session_id, worker);
        wait_idle(&run.handle, &worker, "Worker settled after grep error");
        let engine = lock(&run.handle.inner.engine).clone().unwrap();
        let rec = engine.session(&worker).unwrap();
        let sub = format!("submission-{:032x}", turn.submission);
        let results = rec
            .messages
            .iter()
            .filter_map(|m| match (&m.source, m.content.as_slice()) {
                (
                    MessageSource::Tool { tool },
                    [ContentBlock::ToolResult { is_error, .. }],
                ) => Some((tool.as_str(), *is_error)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(results.last(), Some(&("grep", Some(true))));
        let outcome = &rec.submission_outcomes[&sub];
        assert_eq!(
            crate::handle::work_events::capability_goal_met(
                &engine,
                &worker,
                Some(&sub)
            ),
            goal == "glob",
            "{goal} {outcome:?} {results:?}"
        );
        let offered = run
            .server
            .recorded()
            .iter()
            .any(|req| has_tool(req, "delegate_read"));
        if goal == "glob" {
            assert_eq!(results, [("glob", Some(false)), ("grep", Some(true))]);
            assert_eq!(outcome, &SubmissionOutcome::Completed);
            assert!(offered);
        } else {
            assert!(
                matches!(outcome, SubmissionOutcome::Failed { .. }),
                "{outcome:?}, {results:?}"
            );
            assert!(!offered);
        }
        assert!(run.server.recorded().iter().all(|req| !is_child(req)));
    }
}
