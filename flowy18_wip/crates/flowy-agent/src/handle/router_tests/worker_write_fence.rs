//! Keep a real project Worker's blocking tool alive past the host response.
//! Only the model and the timing of the filesystem operation are controlled.

use std::sync::Arc;
use std::time::Duration;

use flowy_agent_core::PendingCard;
use flowy_agent_core::tools::{PreparedWriteToken, WriteFence};
use flowy_agent_store::{ContentDigest, TaskId, WalIntentState};
use serde_json::json;

use super::super::{
    AgentHandle, AgentWorkspace, CardAction, CardSelection, ReceiptState, lock,
};
use super::common::{
    MockReply, PromptGate, RouterMockServer, is_router_req, wait_idle,
    wait_until,
};

const FIRST: &str = "更新并交付 A.txt";
const NEXT: &str = "只读 A.txt，禁止再写 A.txt，另存并只交付 B.txt";
const WAIT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stop {
    Cancel,
    Revise,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pause {
    BeforeApproval,
    AfterApproval,
    TempReady,
    Replaced,
}

struct Observed {
    inner: Box<dyn PreparedWriteToken>,
    gate: Arc<PromptGate>,
    pause: Pause,
}

impl PreparedWriteToken for Observed {
    fn write_fence(&self) -> Option<&WriteFence> {
        if self.pause != Pause::Replaced {
            self.gate.enter_and_wait("writer");
        }
        self.inner.write_fence()
    }

    fn commit(self: Box<Self>, bytes: &[u8]) -> Result<(), String> {
        if self.pause == Pause::Replaced {
            self.gate.enter_and_wait("writer");
        }
        self.inner.commit(bytes)?;
        self.gate.record_arrival("committed");
        Ok(())
    }

    fn abort(self: Box<Self>, reason: &str) -> Result<(), String> {
        self.inner.abort(reason)?;
        self.gate.record_arrival("aborted");
        Ok(())
    }
}

fn stop_worker(handle: &AgentHandle, router: &str, worker: &str, stop: Stop) {
    match stop {
        Stop::Cancel => {
            let result = handle.cancel_work(router, worker).unwrap();
            assert!(
                matches!(result.outcome.as_str(), "stopping" | "cancelled"),
                "{result:?}"
            );
        }
        Stop::Revise => {
            let result = handle
                .revise_work(router, worker, NEXT, "replace-a")
                .unwrap();
            assert_eq!(result.status, "queued");
            assert!(!result.deduplicated);
            assert_eq!(
                handle.receipt_state(&result.receipt_id),
                Some(ReceiptState::Queued)
            );
        }
    }
}

fn exercise(stop: Stop, pause: Pause) {
    let root = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let file = project.path().join("A.txt");
    std::fs::write(&file, "original").unwrap();
    let gate = PromptGate::new();
    let server = RouterMockServer::start(
        gate.clone(),
        Arc::new(move |req, _| {
            if is_router_req(req) {
                if req.last_user == FIRST && req.last_tool_result.is_none() {
                    return MockReply::ToolCalls(vec![(
                        "delegate".into(),
                        "dispatch_work".into(),
                        json!({"brief":FIRST, "mode":"read_write", "expected_files":["A.txt"], "request_id":"first"}),
                    )]);
                }
            } else if req.last_tool_result.is_none() {
                let approved = req.last_user.contains("[ScopeApproved]");
                return MockReply::ToolCalls(vec![(
                    format!("write-{approved}"),
                    "write_file".into(),
                    json!({"path":"A.txt","content":"attempt"}),
                )]);
            }
            MockReply::Text("收到".into())
        }),
    );
    let handle =
        AgentHandle::with_config(root.path().to_owned(), server.config());
    // Manually claim the first receipt so B stays queued while checking A.
    handle.set_autonomous_drain(false);
    let router = handle
        .create_router_project_session(AgentWorkspace {
            project_id: "fence".into(),
            root: project.path().to_owned(),
        })
        .unwrap();
    let state = &handle.inner.state;
    let observer = gate.clone();
    *lock(&state.write_hook_observer) = Some(Arc::new(move |begin| {
        let gate = observer.clone();
        Arc::new(move |path| {
            let inner = begin(path)?;
            Ok(Box::new(Observed {
                inner,
                gate: gate.clone(),
                pause,
            }))
        })
    }));
    let approval =
        matches!(pause, Pause::BeforeApproval | Pause::AfterApproval);
    if approval {
        // Exercise the real irreversible-write approval and one-shot bypass
        // without needing a multi-gigabyte file in the temporary workspace.
        state
            .rollback_reserve_override_bytes
            .store(1, std::sync::atomic::Ordering::Release);
    }
    handle.submit_router_message(&router, 80601, FIRST).unwrap();
    wait_idle(&handle, &router, "dispatch first worker");
    let run = handle.run_accepted_once().unwrap().unwrap();
    let worker = &run.session_id;
    assert_eq!(&handle.child_works(&router)[0].work_id, worker);
    let store = state.work_pool.runtime_store().unwrap();
    let task = TaskId::new(&run.receipt_id).unwrap();
    if approval {
        wait_until(
            WAIT,
            || {
                !handle.session_pending_cards(worker).is_empty()
                    && !handle.has_active_claim()
                    && !handle.session_status(worker).is_busy()
            },
            "first write parked for approval",
        );
        let PendingCard::ScopeConfirm {
            card_id, ticket_id, ..
        } = handle.session_pending_cards(worker).remove(0)
        else {
            panic!("expected scope confirmation")
        };
        let approve = CardAction::ResolveCard {
            session_id: worker.clone(),
            card_id,
            selection: CardSelection::ApproveScope { ticket_id },
        };
        assert_eq!(std::fs::read(&file).unwrap(), b"original");
        assert_eq!(store.list_mutation_wal(&task).unwrap().len(), 0);
        if pause == Pause::BeforeApproval {
            stop_worker(&handle, &router, worker, stop);
            assert!(handle.apply_card_action(approve).is_err());
            assert_eq!(handle.session_pending_cards(worker).len(), 0);
            assert_eq!(std::fs::read(&file).unwrap(), b"original");
            return;
        }
        handle.apply_card_action(approve).unwrap();
    }
    gate.wait_for_key("writer", WAIT);
    let fence = lock(&state.write_fences)[worker].1.clone();
    assert!(!fence.is_revoked());
    assert!(
        lock(&handle.inner.engine)
            .as_ref()
            .unwrap()
            .is_active(worker)
    );
    let replaced = pause == Pause::Replaced;
    let temp = || {
        std::fs::read_dir(project.path())
            .unwrap()
            .map(Result::unwrap)
            .find(|entry| {
                entry.file_name().to_string_lossy().starts_with(".flw.")
            })
    };
    if !replaced {
        assert_eq!(std::fs::read(temp().unwrap().path()).unwrap(), b"attempt");
    }
    if !approval {
        let wal = store.list_mutation_wal(&task).unwrap();
        assert_eq!(wal.len(), 1);
        assert_eq!(wal[0].intent_state, WalIntentState::Prepared);
    }
    stop_worker(&handle, &router, worker, stop);
    assert!(
        fence.is_revoked(),
        "host returned with the old writer still authorized"
    );
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        if replaced { "attempt" } else { "original" }
    );
    if replaced {
        std::fs::write(&file, "user edit").unwrap();
    }
    gate.release("writer");
    gate.wait_for_key(if replaced { "committed" } else { "aborted" }, WAIT);
    wait_idle(&handle, worker, "old worker settled");
    assert!(temp().is_none());
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        if replaced { "user edit" } else { "original" }
    );
    if !approval {
        let wal = store.list_mutation_wal(&task).unwrap();
        assert_eq!(wal.len(), 1);
        assert_eq!(
            wal[0].intent_state,
            if replaced {
                WalIntentState::Committed
            } else {
                WalIntentState::Failed
            }
        );
        assert_eq!(
            wal[0].after_sha256,
            replaced.then(|| ContentDigest::from_bytes(b"attempt"))
        );
    }
}

#[test]
fn cancel_active_worker_before_and_after_replace() {
    exercise(Stop::Cancel, Pause::TempReady);
    exercise(Stop::Cancel, Pause::Replaced);
}

#[test]
fn revise_active_worker_before_and_after_replace() {
    exercise(Stop::Revise, Pause::TempReady);
    exercise(Stop::Revise, Pause::Replaced);
}

#[test]
fn revise_denies_late_approval_and_revokes_an_approved_write() {
    exercise(Stop::Revise, Pause::BeforeApproval);
    exercise(Stop::Revise, Pause::AfterApproval);
}
