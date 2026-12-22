use super::{
    ChildWorkState, Fixture, MockReply, WAIT, ask_once, child_reply, is_child,
    json, task, verified, wait_idle, wait_until,
};
use crate::ChatLine;
use std::time::Instant;

fn stalled(limit: usize) -> Fixture {
    Fixture::start(limit, 1024, |req, _| {
        if !is_child(req) {
            let mut item = task(1);
            item["timeout_ms"] = json!(30_000);
            return ask_once(req, json!([item]));
        }
        if req.last_tool_result.is_some() {
            return child_reply(req);
        }
        gated_read("first-frame".into())
    })
}

// The loopback server flushes the first SSE frame before entering the gate.
pub(super) fn gated_read(gate_key: String) -> MockReply {
    MockReply::GatedTextThenToolCalls {
        preamble: String::new(),
        gate_key,
        rest_text: String::new(),
        calls: vec![("read".into(), "read_section".into(), json!({}))],
    }
}

pub(super) fn foreground_router(run: &Fixture) -> String {
    let root = run.root.join("foreground-project");
    std::fs::create_dir_all(&root).unwrap();
    let router = run
        .handle
        .create_router_project_session(crate::AgentWorkspace {
            project_id: "foreground-project".into(),
            root,
        })
        .unwrap();
    wait_idle(&run.handle, &router, "router ready for followup");
    router
}

pub(super) fn foreground_visible(run: &Fixture, router: &str) -> bool {
    run.handle.session_lines(router).iter().any(|line|{
        matches!(line,ChatLine::Assistant {text,..} if text.contains("foreground-response"))
    })
}

fn check_foreground(run: &Fixture) {
    let router = &foreground_router(run);
    let start = Instant::now();
    run.handle
        .submit_router_message(router, 99, "foreground-check")
        .unwrap();
    let accepted = start.elapsed();
    wait_until(
        WAIT,
        || foreground_visible(run, router),
        "foreground answer visible before releasing child requests",
    );
    let visible = start.elapsed();
    wait_idle(&run.handle, router, "foreground settled");
    assert_eq!(run.handle.child_works(router).len(), 0);
    eprintln!(
        "foreground accepted={accepted:?} first visible={visible:?} settled={:?}",
        start.elapsed()
    );
}

fn check_counts(run: &Fixture, routers: usize, active: usize) {
    let handle = &run.handle;
    assert_eq!(handle.list_sessions().len(), routers);
    let engine = crate::handle::lock(&handle.inner.engine).clone().unwrap();
    assert_eq!(engine.with_sessions(<[_]>::len), routers + 4);
    assert_eq!(handle.work_pool().active_slot_count(), active);
    assert_eq!(handle.work_pool().pending_queued_count(), 0);
    assert_eq!(handle.active_claim_count(), active);
    assert_eq!(handle.visible_acceptances().len(), active);
}

fn check_saturation(cancel: bool) {
    let run = stalled(4);
    let routers: Vec<_> = (1..=4).map(|id| run.submit(id, id, 1)).collect();
    run.gate.wait_for_arrivals(4, WAIT);
    for router in &routers {
        wait_idle(&run.handle, router, "all routers settled");
        let worker = run.worker(router);
        assert!(run.handle.active_claimed_session_ids().contains(&worker));
    }
    check_counts(&run, 4, 4);
    assert_eq!(run.child_posts().len(), 4);
    assert_eq!(run.handle.work_read_delegation_stats().0, 4);
    check_foreground(&run);
    check_counts(&run, 5, 4);
    if cancel {
        let worker = run.worker(&routers[0]);
        run.handle.cancel_work(&routers[0], &worker).unwrap();
        run.settled(&routers[0], ChildWorkState::Stopped);
        wait_until(
            WAIT,
            || run.handle.work_read_delegation_stats().0 == 3,
            "only cancelled child left",
        );
        assert_eq!(run.child_posts().len(), 4);
    }
    run.gate.release("first-frame");
    for router in routers.iter().skip(usize::from(cancel)) {
        run.settled(router, ChildWorkState::Completed);
        verified(&run.results(router)[0], 1);
    }
    wait_until(
        WAIT,
        || {
            run.handle.active_claim_count() == 0
                && run.handle.work_pool().active_slot_count() == 0
        },
        "formal worker permits released",
    );
    check_counts(&run, 5, 0);
    let posts = run.child_posts();
    let sent = if cancel { 7 } else { 8 };
    assert_eq!(posts.len(), sent);
    let reads: Vec<_> = posts
        .iter()
        .filter_map(|post| post.last_tool_result.as_deref())
        .collect();
    assert_eq!(reads.len(), sent - 4);
    for id in 1..=4 {
        let expected = usize::from(!cancel || id != 1);
        let marker = format!("red-{id}-1");
        assert_eq!(
            reads.iter().filter(|r| r.contains(&marker)).count(),
            expected
        );
    }
    assert_eq!(
        run.handle.work_read_delegation_stats(),
        (0, 0, sent as u64, sent as u64)
    );
}

#[test]
fn four_workers_keep_all_slots_while_eight_child_posts_and_foreground_finish() {
    check_saturation(false);
}

#[test]
fn cancelling_one_of_four_workers_after_first_frames_yields_seven_posts() {
    check_saturation(true);
}

#[test]
fn same_directory_serializes_formal_workers_using_different_files() {
    let run = stalled(2);
    let first = run.submit(1, 1, 1);
    run.gate.wait_for_key("first-frame", WAIT);
    let second = run.submit(2, 1, 1);
    let second_worker = run.worker(&second);
    wait_idle(&run.handle, &second, "second dispatch completed");
    assert_eq!(
        run.handle.child_works(&second)[0].state,
        ChildWorkState::Queued
    );
    assert!(
        !run.handle
            .active_claimed_session_ids()
            .contains(&second_worker)
    );
    assert_eq!(run.child_posts().len(), 1);
    run.gate.release("first-frame");
    for router in [&first, &second] {
        run.settled(router, ChildWorkState::Completed);
        verified(&run.results(router)[0], 1);
    }
    assert_eq!(run.child_posts().len(), 4);
}

#[test]
fn one_and_two_permits_queue_and_cancel_without_blocking_the_foreground() {
    for limit in [1, 2] {
        let run = stalled(limit);
        let routers: Vec<_> =
            (1..=limit as u32).map(|id| run.submit(id, id, 1)).collect();
        run.gate.wait_for_arrivals(limit, WAIT);
        let waiting = run.submit(3, 3, 1);
        let worker = run.worker(&waiting);
        wait_until(
            WAIT,
            || run.handle.work_read_delegation_stats().1 == 1,
            "queued child under saturated route",
        );
        check_foreground(&run);
        assert_eq!(run.child_posts().len(), limit);
        run.handle.cancel_work(&waiting, &worker).unwrap();
        run.settled(&waiting, ChildWorkState::Stopped);
        wait_until(
            WAIT,
            || run.handle.work_read_delegation_stats().1 == 0,
            "cancelled waiter left",
        );
        assert_eq!(run.handle.work_read_delegation_stats().0, limit);
        run.gate.release("first-frame");
        for router in &routers {
            run.settled(router, ChildWorkState::Completed);
            verified(&run.results(router)[0], 1);
        }
        let posts = run.child_posts();
        assert_eq!(posts.len(), limit * 2);
        assert!(posts.iter().all(|req| {
            !req.last_tool_result
                .as_deref()
                .unwrap_or_default()
                .contains("red-3-")
        }));
        let sent = posts.len() as u64;
        assert_eq!(run.handle.work_read_delegation_stats(), (0, 0, sent, sent));
    }
}

#[test]
fn stopping_a_parent_cancels_every_inflight_and_queued_sibling() {
    for limit in [1, 2] {
        let run = Fixture::start(limit, 1024, |req, g| {
            if is_child(req) {
                g.enter_and_wait("before-reply");
                return child_reply(req);
            }
            ask_once(req, json!([task(1), task(2), task(3)]))
        });
        let router = run.submit(1, 1, 3);
        run.gate.wait_for_arrivals(limit, WAIT);
        wait_until(
            WAIT,
            || run.handle.work_read_delegation_stats().1 == 3 - limit,
            "queued siblings",
        );
        let worker = run.worker(&router);
        let sent = limit as u64;
        assert_eq!(
            run.handle.work_read_delegation_stats(),
            (limit, 3 - limit, sent, sent)
        );
        run.handle.cancel_work(&router, &worker).unwrap();
        run.settled(&router, ChildWorkState::Stopped);
        wait_until(
            WAIT,
            || run.handle.work_read_delegation_stats() == (0, 0, sent, sent),
            "all siblings left before late replies",
        );
        run.gate.release("before-reply");
        assert_eq!(run.child_posts().len(), limit);
        assert!(run.handle.session_invocation_records(&worker).iter().all(
            |call| {
                !call
                    .output
                    .as_deref()
                    .unwrap_or_default()
                    .contains("verified")
            }
        ));
    }
}

#[test]
fn verified_sibling_is_not_reread_after_revocation_or_parent_stop() {
    for cancel in [false, true] {
        let run = Fixture::start(2, 1024, |req, gate| {
            if is_child(req) {
                if req
                    .last_tool_result
                    .as_deref()
                    .is_some_and(|text| text.contains("red-1-2"))
                {
                    gate.enter_and_wait("second-result");
                }
                return child_reply(req);
            }
            ask_once(req, json!([task(1), task(2)]))
        });
        let grant =
            crate::handle::lock(&run.handle.inner.state.read_delegation)
                .clone()
                .unwrap();
        let router = run.submit(1, 1, 2);
        run.gate.wait_for_key("second-result", WAIT);
        wait_until(
            WAIT,
            || grant.first_verified_reads.get().is_some(),
            "first file verified while the second reply is pending",
        );
        let reads = grant.first_verified_reads.get().unwrap();
        let before = reads.load(std::sync::atomic::Ordering::SeqCst);
        assert!(before > 0);
        let worker = run.worker(&router);
        if cancel {
            run.handle.cancel_work(&router, &worker).unwrap();
        } else {
            run.handle.set_work_read_delegation_limit(0);
        }
        run.gate.release("second-result");
        wait_idle(&run.handle, &worker, "batch exited");
        assert_eq!(
            reads.load(std::sync::atomic::Ordering::SeqCst),
            before,
            "cancel={cancel}"
        );
        if cancel {
            run.settled(&router, ChildWorkState::Stopped);
        } else {
            let calls = run.handle.session_invocation_records(&worker);
            assert_eq!(calls.len(), 1);
            assert!(calls[0].is_error);
        }
    }
}
