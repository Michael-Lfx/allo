//! Project Router → ordinary queued Worker → isolated read over loopback HTTP.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use crate::handle::router_tests::common::{
    MockReply, PromptGate, RecordedRequest, RouterMockServer, ScratchDir,
    is_router_req, temp_dir, wait_idle, wait_until,
};
use crate::{
    AgentHandle, AgentWorkspace, ChildWorkState, ContextReference,
    PromptSubmission, WorkAccessMode,
};

const WAIT: Duration = Duration::from_secs(12);

fn has_tool(req: &RecordedRequest, name: &str) -> bool {
    req.tool_names.iter().any(|t| t == name)
}

fn is_child(req: &RecordedRequest) -> bool {
    has_tool(req, "read_section")
}

fn tool(name: &str, args: Value) -> MockReply {
    MockReply::ToolCalls(vec![("op".into(), name.into(), args)])
}

fn task(source: usize) -> Value {
    json!({"source":source,"start":1,"end":2,"check":"nonempty_lines"})
}

fn dispatch(req: &RecordedRequest) -> MockReply {
    if req.last_user.contains("foreground-check") {
        return MockReply::Text("foreground-response".into());
    }
    if req.last_tool_result.is_none()
        && let Some(id) = (1..=4)
            .find(|i| req.last_user.contains(&format!("project-request-{i}")))
    {
        return tool(
            "dispatch_work",
            json!({
                "brief":format!("核对所选文件前两行 worker-check-{id}"),
                "mode":"read_write",
                "request_id":format!("read-{id}")
            }),
        );
    }
    MockReply::Text("已受理。".into())
}

fn reference(project: &Path, id: u32, n: usize) -> ContextReference {
    let physical = flowy_core::fs::canonicalize(project).unwrap();
    let path = crate::local_path::strip_verbatim_prefix(&physical)
        .join(format!("source-{id}-{n}.txt"));
    std::fs::write(
        &path,
        format!("red-{id}-{n}\nblue-{id}-{n}\nprivate-{id}-{n}\n"),
    )
    .unwrap();
    ContextReference::WorkspaceFile {
        path,
        display_label: None,
        is_dir: false,
    }
}

struct Fixture {
    server: RouterMockServer,
    wire: wire::Wire,
    gate: Arc<PromptGate>,
    handle: AgentHandle,
    root: ScratchDir,
}

impl Fixture {
    fn start(
        limit: usize,
        max_tokens: u64,
        reply: impl Fn(&RecordedRequest, &PromptGate) -> MockReply
        + Send
        + Sync
        + 'static,
    ) -> Self {
        Self::with_replies(limit, max_tokens, move |req, g| {
            if is_router_req(req) {
                return dispatch(req);
            }
            reply(req, g)
        })
    }

    fn with_replies(
        limit: usize,
        max_tokens: u64,
        reply: impl Fn(&RecordedRequest, &PromptGate) -> MockReply
        + Send
        + Sync
        + 'static,
    ) -> Self {
        let root = temp_dir("project-read-delegate");
        let gate = PromptGate::new();
        let (server, wire) =
            wire::Wire::start(Arc::clone(&gate), Arc::new(reply));
        let mut config = server.config();
        config.base_url = wire.base_url();
        config.context_window = 32_768;
        config.max_tokens = max_tokens;
        let handle = AgentHandle::with_config(root.to_path_buf(), config);
        handle.set_autonomous_drain(true);
        if limit != 0 {
            handle.set_work_read_delegation_limit(limit);
        }
        Self {
            server,
            wire,
            gate,
            handle,
            root,
        }
    }

    fn submit(&self, id: u32, project_id: u32, sources: usize) -> String {
        let project = self.root.join(format!("project-{project_id}"));
        std::fs::create_dir_all(&project).unwrap();
        let references =
            (1..=sources).map(|n| reference(&project, id, n)).collect();
        let router = self
            .handle
            .create_router_project_session(AgentWorkspace {
                project_id: format!("project-{project_id}"),
                root: project,
            })
            .unwrap();
        let accepted = self
            .handle
            .submit_router_submission_if_active(
                u128::from(id),
                PromptSubmission {
                    text: format!(
                        "核对所选文件前两行，允许只读查证。project-request-{id}"
                    ),
                    references,
                    ..PromptSubmission::default()
                },
                Some(&router),
                self.handle.context_generation(),
                None,
            )
            .unwrap();
        assert_eq!(accepted, router);
        router
    }

    fn worker(&self, router: &str) -> String {
        wait_until(
            WAIT,
            || self.handle.child_works(router).len() == 1,
            "one dispatched worker",
        );
        let work = self.handle.child_works(router).remove(0);
        assert_eq!(work.access_mode, WorkAccessMode::ReadWrite);
        work.work_id
    }

    fn settled(&self, router: &str, expected: ChildWorkState) {
        wait_until(
            WAIT,
            || {
                self.handle
                    .child_works(router)
                    .first()
                    .is_some_and(|work| work.state == expected)
            },
            "worker reached expected terminal state",
        );
        wait_idle(&self.handle, router, "router settled");
        assert_eq!(self.handle.child_works(router).len(), 1);
    }

    fn results(&self, router: &str) -> Value {
        let worker = self.worker(router);
        let calls = self.handle.session_invocation_records(&worker);
        assert_eq!(calls.len(), 1, "{calls:?}");
        assert_eq!(calls[0].tool_name, "delegate_read");
        assert!(!calls[0].is_error, "{calls:?}");
        let output = calls[0].output.as_deref().expect("delegation receipt");
        let value: Value = serde_json::from_str(output).unwrap_or_else(|e| {
            panic!("delegation receipt should be JSON: {e}: {output}")
        });
        value["results"].clone()
    }

    fn child_posts(&self) -> Vec<RecordedRequest> {
        self.wire.children.lock().unwrap().clone()
    }
}

fn verified(result: &Value, source: usize) {
    assert_eq!(result["source"], source, "{result}");
    assert_eq!(result["status"], "verified", "{result}");
    let evidence = &result["evidence"];
    assert_eq!(evidence["start_line"], 1);
    assert_eq!(evidence["end_line"], 2);
    assert_eq!(evidence["count"], 2);
    assert!(evidence["version"].as_str().is_some_and(|s| !s.is_empty()));
}

fn assert_advertisement(
    limit: usize,
    max_tokens: u64,
    sources: usize,
    expected: bool,
) {
    let run = Fixture::start(limit, max_tokens, |_, _| {
        MockReply::Text("已核对。".into())
    });
    let router = run.submit(1, 1, sources);
    run.settled(&router, ChildWorkState::Completed);
    let requests = run.server.recorded();
    assert!(requests.iter().any(is_router_req));
    assert!(
        requests
            .iter()
            .filter(|req| is_router_req(req))
            .all(|req| !has_tool(req, "delegate_read"))
    );
    let worker = requests
        .iter()
        .find(|req| {
            !is_router_req(req) && req.last_user.contains("worker-check-1")
        })
        .expect("ordinary project worker request");
    assert_eq!(
        has_tool(worker, "delegate_read"),
        expected,
        "worker tools: {:?}",
        worker.tool_names
    );
    assert!(has_tool(worker, "read_file") && has_tool(worker, "write_file"));
    if !expected {
        assert!(!worker.system_prompt.contains("delegate_read"));
        assert!(
            !worker
                .dynamic_context_tail
                .as_deref()
                .unwrap_or_default()
                .contains("delegate_read")
        );
    }
    assert!(run.child_posts().is_empty());
    assert_eq!(run.handle.work_read_delegation_stats(), (0, 0, 0, 0));
}

#[test]
fn project_worker_alone_offers_read_delegate() {
    assert_advertisement(1, 1024, 2, true);
}

#[test]
fn closed_or_unscoped_or_unmetered_worker_omits_delegation() {
    assert_advertisement(0, 1024, 2, false);
    assert_advertisement(1, 1024, 0, false);
    assert_advertisement(1, 0, 2, false);
}

fn child_reply(req: &RecordedRequest) -> MockReply {
    if req.last_tool_result.is_some() {
        MockReply::Text(json!({"count":2}).to_string())
    } else {
        MockReply::ToolCalls(vec![(
            "child-call-id".into(),
            "read_section".into(),
            json!({}),
        )])
    }
}

fn ask_once(req: &RecordedRequest, tasks: Value) -> MockReply {
    if req.last_tool_result.is_none() && req.last_user.contains("worker-check-")
    {
        return tool("delegate_read", json!({"tasks":tasks}));
    }
    MockReply::Text("已核对。".into())
}

#[test]
fn only_selected_section_leaves_parent_and_only_evidence_returns() {
    let run = Fixture::start(2, 1024, |req, _| {
        if is_child(req) {
            return child_reply(req);
        }
        ask_once(req, json!([task(2)]))
    });
    let router = run.submit(1, 1, 2);
    run.settled(&router, ChildWorkState::Completed);
    let posts = run.child_posts();
    assert_eq!(posts.len(), 2);
    assert!(posts[0].last_tool_result.is_none());
    let read = posts[1].last_tool_result.as_deref().unwrap();
    assert!(read.contains("red-1-2") && read.contains("blue-1-2"));
    for post in &posts {
        assert_eq!(post.tool_names, ["read_section"]);
        assert_eq!(post.last_user_image_urls.len(), 0);
        assert!(post.dynamic_context_tail.is_none());
        for marker in [
            "red-1-1",
            "blue-1-1",
            "private-",
            "worker-check-",
            "project-request-",
            "delegate_read",
        ] {
            assert!(!post.system_prompt.contains(marker));
            assert!(!post.last_user.contains(marker));
            assert!(!read.contains(marker));
        }
    }
    let results = run.results(&router);
    assert_eq!(results.as_array().unwrap().len(), 1);
    verified(&results[0], 2);
    let requests = run.server.recorded();
    let output = requests
        .iter()
        .find(|req| {
            !is_router_req(req)
                && !is_child(req)
                && req.last_tool_result.is_some()
        })
        .and_then(|req| req.last_tool_result.as_deref())
        .expect("worker must receive receipt");
    assert!(output.contains("verified"));
    let worker = run.worker(&router);
    let engine = crate::handle::lock(&run.handle.inner.engine)
        .clone()
        .unwrap();
    run.wire.check();
    let messages = engine.session(&worker).unwrap().messages;
    let saved = serde_json::to_string(&messages).unwrap();
    assert!(saved.contains("verified"));
    for marker in ["red-1-", "blue-1-", "private-", "read_section"] {
        assert!(!output.contains(marker));
        assert!(!saved.contains(marker));
    }
    assert_eq!(run.handle.work_read_delegation_stats(), (0, 0, 2, 2));
    let config = run.handle.current_config();
    drop(engine);
    drop(run.handle);
    let reopened = AgentHandle::with_config(run.root.to_path_buf(), config);
    reopened.select_session(&router).unwrap();
    let recovered =
        crate::handle::lock(&reopened.inner.engine).clone().unwrap();
    let restored =
        serde_json::to_string(&recovered.session(&worker).unwrap().messages)
            .unwrap();
    assert_eq!(restored, saved);
}

#[test]
fn child_cannot_recursively_dispatch_or_forge_evidence() {
    let run = Fixture::start(1, 1024, |req, _| {
        if is_child(req) && req.last_tool_result.is_none() {
            return tool("delegate_read", json!({"tasks":[task(1)]}));
        }
        if is_child(req) {
            return MockReply::Text(json!({"count":2}).to_string());
        }
        ask_once(req, json!([task(1)]))
    });
    let router = run.submit(1, 1, 2);
    run.settled(&router, ChildWorkState::Completed);
    let posts = run.child_posts();
    assert_eq!(posts.len(), 1);
    for req in &posts {
        assert_eq!(req.tool_names, ["read_section"]);
        assert!(
            !req.last_tool_result
                .as_deref()
                .unwrap_or_default()
                .contains("red-1-")
        );
    }
    let results = run.results(&router);
    assert_eq!(results[0]["status"], "unavailable", "{results}");
    assert!(results[0]["evidence"].is_null());
    let sent = posts.len() as u64;
    assert_eq!(run.handle.work_read_delegation_stats(), (0, 0, sent, sent));
}

#[test]
fn timeout_while_summarizing_one_source_preserves_its_sibling() {
    let run = Fixture::start(2, 1024, |req, g| {
        if is_child(req) {
            if let Some(read) = req.last_tool_result.as_deref() {
                g.enter_and_wait(if read.contains("red-1-2") {
                    "slow"
                } else {
                    "sibling"
                });
            }
            return child_reply(req);
        }
        let mut second = task(2);
        second["timeout_ms"] = json!(4000);
        ask_once(req, json!([second, task(1)]))
    });
    let router = run.submit(1, 1, 2);
    run.gate.wait_for_key("slow", WAIT);
    run.gate.wait_for_key("sibling", WAIT);
    assert_eq!(run.handle.work_read_delegation_stats().0, 2);
    wait_until(
        WAIT,
        || run.handle.work_read_delegation_stats().0 == 1,
        "timed-out request released its permit",
    );
    run.gate.release("sibling");
    run.settled(&router, ChildWorkState::Completed);
    run.gate.release("slow");
    let results = run.results(&router);
    assert_eq!(results.as_array().unwrap().len(), 2);
    assert_eq!(results[0]["source"], 2);
    assert_eq!(results[0]["status"], "timeout", "{results}");
    assert!(results[0]["evidence"].is_null());
    verified(&results[1], 1);
    assert_eq!(run.child_posts().len(), 4);
    assert_eq!(run.handle.work_read_delegation_stats(), (0, 0, 4, 4));
}

#[test]
fn stale_source_after_read_cannot_certify_the_original_section() {
    let run = Fixture::start(1, 1024, |req, g| {
        if is_child(req) {
            if req.last_tool_result.is_some() {
                g.enter_and_wait("after-read");
            }
            return child_reply(req);
        }
        ask_once(req, json!([task(1)]))
    });
    let router = run.submit(1, 1, 1);
    run.gate.wait_for_key("after-read", WAIT);
    let posts = run.child_posts();
    assert_eq!(posts.len(), 2);
    assert!(
        posts[1]
            .last_tool_result
            .as_deref()
            .unwrap()
            .contains("red-1-1")
    );
    // Same count and byte length, different content. The old answer still says two.
    std::fs::write(
        run.root.join("project-1/source-1-1.txt"),
        "new-1-1\nblue-1-1\nprivate-1-1\n",
    )
    .unwrap();
    run.gate.release("after-read");
    run.settled(&router, ChildWorkState::Completed);
    let result = run.results(&router);
    assert_eq!(result[0]["status"], "unavailable", "{result}");
    assert!(result[0]["evidence"].is_null());
    assert_eq!(run.handle.work_read_delegation_stats(), (0, 0, 2, 2));
}

#[test]
fn child_provider_failure_neither_retries_nor_exports_the_raw_error() {
    let run = Fixture::start(1, 1024, |req, _| {
        if is_child(req) {
            return MockReply::HttpStatus(503, "only-in-provider-error".into());
        }
        ask_once(req, json!([task(1)]))
    });
    let router = run.submit(1, 1, 1);
    run.settled(&router, ChildWorkState::Completed);
    assert_eq!(run.child_posts().len(), 1);
    let result = run.results(&router);
    assert_eq!(result[0]["status"], "unavailable", "{result}");
    assert!(result[0]["evidence"].is_null());
    for req in run.server.recorded() {
        assert!(
            !req.last_tool_result
                .as_deref()
                .unwrap_or_default()
                .contains("only-in-provider-error")
        );
    }
    let engine = crate::handle::lock(&run.handle.inner.engine)
        .clone()
        .unwrap();
    let saved = serde_json::to_string(&engine.sessions()).unwrap();
    assert!(saved.contains("unavailable"));
    assert!(!saved.contains("only-in-provider-error"));
    assert_eq!(run.handle.work_read_delegation_stats(), (0, 0, 1, 1));
}

mod authority;
mod capacity;
mod concurrency;
mod settlement;
mod wire;
