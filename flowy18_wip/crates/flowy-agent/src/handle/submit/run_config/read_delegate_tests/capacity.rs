//! Shared physical response budget enforced by the loopback provider.
//! The host's child-only semaphore is deliberately independent of this limit.
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Instant;

use super::concurrency::{foreground_router, foreground_visible, gated_read};
use super::{
    ChildWorkState, Fixture, WAIT, ask_once, child_reply, is_child, task,
    verified, wait_idle, wait_until,
};
use serde_json::{Value, json};

#[derive(Default)]
struct State {
    limit: usize,
    active: usize,
    peak: usize,
    issued: usize,
    admitted: usize,
    foreground_waiting: bool,
    worker_posts: usize,
    child_posts: usize,
}

#[derive(Default)]
pub(super) struct Capacity {
    state: Mutex<State>,
    ready: Condvar,
}

pub(super) struct Response<'a>(&'a Capacity);

impl Drop for Response<'_> {
    fn drop(&mut self) {
        self.0.state.lock().unwrap().active -= 1;
        self.0.ready.notify_all();
    }
}

impl Capacity {
    pub(super) fn enter(&self, body: &Value) -> Option<Response<'_>> {
        let mut state = self.state.lock().unwrap();
        if state.limit == 0 {
            return None;
        }
        let has_tool = |name: &str| {
            body["tools"].as_array().is_some_and(|tools| {
                tools.iter().any(|tool| tool["function"]["name"] == name)
            })
        };
        let foreground = has_tool("query_work_status")
            && body["messages"].to_string().contains("foreground-check");
        let ticket = state.issued;
        state.issued += 1;
        state.foreground_waiting |= foreground;
        // Keep the response FIFO while service threads remain free to accept
        // and measure new requests, including the foreground one.
        state = self
            .ready
            .wait_while(state, |s| ticket != s.admitted || s.active == s.limit)
            .unwrap();
        state.foreground_waiting &= !foreground;
        state.admitted += 1;
        state.active += 1;
        state.peak = state.peak.max(state.active);
        state.worker_posts += usize::from(has_tool("delegate_read"));
        state.child_posts += usize::from(has_tool("read_section"));
        drop(state);
        self.ready.notify_all();
        Some(Response(self))
    }
}

#[test]
fn shared_service_capacity_queues_foreground_until_one_child_stream_closes() {
    for limit in [1, 2] {
        let index = AtomicUsize::new(0);
        let run = Fixture::start(limit, 1024, move |req, _| {
            if !is_child(req) {
                let tasks: Vec<_> = (1..=limit)
                    .map(|id| {
                        let mut item = task(id);
                        item["timeout_ms"] = json!(30_000);
                        item
                    })
                    .collect();
                return ask_once(req, json!(tasks));
            }
            if req.last_tool_result.is_some() {
                return child_reply(req);
            }
            let n = index.fetch_add(1, Ordering::SeqCst);
            gated_read(format!("held-{n}"))
        });
        let state = &run.wire.capacity.state;
        state.lock().unwrap().limit = limit;
        let router = run.submit(1, 1, limit);
        run.gate.wait_for_arrivals(limit, WAIT);
        let front = foreground_router(&run);
        let start = Instant::now();
        let accepted = run
            .handle
            .submit_router_message(&front, 99, "foreground-check")
            .unwrap();
        assert_eq!(accepted, front);
        let accepted_at = start.elapsed();
        wait_until(
            WAIT,
            || state.lock().unwrap().foreground_waiting,
            "foreground POST entered the shared service queue",
        );
        assert_eq!(state.lock().unwrap().active, limit);
        assert_eq!(run.child_posts().len(), limit);
        assert!(run.handle.session_status(&front).is_busy());
        assert!(!foreground_visible(&run, &front));
        assert!(
            !run.server
                .recorded()
                .iter()
                .any(|req| req.last_user.contains("foreground-check"))
        );
        let queued_at = start.elapsed();
        run.gate.release("held-0");
        wait_until(
            WAIT,
            || foreground_visible(&run, &front),
            "one free response stream serves foreground",
        );
        let visible_at = start.elapsed();
        wait_idle(&run.handle, &front, "foreground completed");
        assert_eq!(run.handle.child_works(&front).len(), 0);
        eprintln!(
            "K={limit} accepted={accepted_at:?} queued={queued_at:?} visible={visible_at:?}"
        );
        if limit == 2 {
            assert_eq!(run.handle.work_pool().active_slot_count(), 1);
            run.gate.release("held-1");
        }
        run.settled(&router, ChildWorkState::Completed);
        let results = run.results(&router);
        assert_eq!(results.as_array().unwrap().len(), limit);
        for (i, item) in results.as_array().unwrap().iter().enumerate() {
            verified(item, i + 1);
        }
        wait_until(
            WAIT,
            || {
                let s = state.lock().unwrap();
                s.active == 0 && s.admitted == s.issued
            },
            "all shared service permits returned",
        );
        let s = state.lock().unwrap();
        assert_eq!(s.peak, limit);
        assert_eq!(s.child_posts, 2 * limit);
        assert!(s.worker_posts >= 2);
        drop(s);
    }
}
