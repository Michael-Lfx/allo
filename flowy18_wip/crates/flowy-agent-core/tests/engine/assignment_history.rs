//! Exercise the two bounded dispatch indexes and the durable Worker session
//! independently of host scheduling. Only the model and file publisher are
//! test doubles. Explicit releases below exercise storage, not retry policy.

use super::{
    CommitRecorder, Recorder, Scratch, config, delivery_config,
    delivery_stream, text_stream,
};
use flowy_agent_core::{
    AcceptanceQueue, AcceptedMessage, DispatchOrigin, DispatchRecord, Engine,
    EngineConfig, LoopOutcome, PromptTurn, RequiredDeliverable, SessionOrigin,
    SessionRole, SessionWorkspace, SubmissionAttribution, SubmissionOutcome,
    WorkAccessMode, WorkContract,
};
use rpi_ai::types::StopReason;
use std::sync::{Arc, Mutex};

const ROOT: &str = "router";
const WORKER: &str = "worker";
const SOURCE: &str = "same-user-message";
const TEXT: &str = "Check this report";

fn reopen(scratch: &Scratch, observer: &Arc<Recorder>) -> Arc<Engine> {
    Arc::new(
        Engine::open(scratch.0.clone(), config(), observer.clone()).unwrap(),
    )
}

fn dispatch(
    queue: &AcceptanceQueue,
    engine: &Engine,
    number: u64,
) -> AcceptedMessage {
    let (root, worker) = if (131..=198).contains(&number) {
        ("other-router", "other-worker")
    } else {
        (ROOT, WORKER)
    };
    // No explicit key for #2. The 129th explicit request occurs at #130.
    let request = (number <= 130 && number != 2).then(|| format!("d{number}"));
    let identity = request
        .as_ref()
        .map_or_else(|| format!("call:{number}"), |key| format!("req:{key}"));
    let fingerprint = format!("fp-{number}");
    let accepted = queue
        .accept_strict_with_origin(
            worker,
            TEXT,
            request.as_deref(),
            DispatchOrigin {
                router_session_id: Some(root.into()),
                origin_message_id: Some(SOURCE.into()),
                dispatch_identity: Some(identity.clone()),
                dispatch_fingerprint: Some(fingerprint.clone()),
                ..DispatchOrigin::default()
            },
            number * 100,
        )
        .unwrap();
    if let Some(request_id) = request {
        engine
            .record_dispatch_request(
                root,
                DispatchRecord {
                    request_id,
                    fingerprint,
                    worker_id: worker.into(),
                    receipt_id: accepted.id.clone(),
                    origin_message_id: Some(SOURCE.into()),
                    dispatch_identity: Some(identity),
                    created_at_ms: accepted.created_at_ms,
                },
            )
            .unwrap();
    }
    accepted
}

fn claim(
    queue: &AcceptanceQueue,
    receipt: &AcceptedMessage,
    id: u128,
    at: u64,
) -> String {
    let attempt = format!("attempt-{id:032x}");
    let submission = format!("submission-{id:032x}");
    let taken = queue
        .take(&receipt.id, &attempt, at, 5_000)
        .unwrap()
        .unwrap();
    assert!(
        queue
            .bind(
                &receipt.id,
                &attempt,
                taken.session_hint.as_deref().unwrap(),
                &submission,
                at + 1,
            )
            .unwrap()
    );
    attempt
}

async fn execute(
    engine: &Arc<Engine>,
    queue: &AcceptanceQueue,
    receipt: &AcceptedMessage,
    mut cfg: EngineConfig,
    revision: u32,
    at: u64,
    stop: Option<StopReason>,
) -> String {
    let id = u128::from(revision);
    let attempt = claim(queue, receipt, id, at);
    let mut prompt = PromptTurn::plain(&receipt.text).with_attribution(
        SubmissionAttribution {
            router_session_id: receipt.router_session_id.clone(),
            origin_message_id: receipt.origin_message_id.clone(),
            dispatch_identity: receipt.dispatch_identity.clone(),
            receipt_id: Some(receipt.id.clone()),
            attempt_id: Some(attempt.clone()),
        },
    );
    prompt.dispatch_receipt_id = Some(receipt.id.clone());
    cfg.work_contract = Some(WorkContract {
        revision,
        required_items: vec![RequiredDeliverable {
            filename: Some("report.csv".into()),
            extension: "csv".into(),
        }],
        ..WorkContract::default()
    });
    let expected = if stop == Some(StopReason::Error) {
        LoopOutcome::Failed
    } else {
        LoopOutcome::Completed
    };
    let stream = stop.map_or_else(|| text_stream("done"), delivery_stream);
    let run = engine
        .start_with_config(WORKER.into(), prompt, cfg, Some(stream), Some(id))
        .unwrap();
    assert_eq!(run.await.unwrap(), expected);
    attempt
}

fn check_history(engine: &Engine, receipts: &[(String, &str)]) {
    let worker = engine.session(WORKER).unwrap();
    assert_eq!(worker.root_session_id.as_deref(), Some(ROOT));
    assert_eq!(worker.submission_attributions.len(), receipts.len());
    assert_eq!(worker.submission_revisions.len(), receipts.len());
    assert_eq!(worker.submission_outcomes.len(), receipts.len());
    for (index, (receipt, identity)) in receipts.iter().enumerate() {
        let rev = u32::try_from(index + 1).unwrap();
        let submission = format!("submission-{rev:032x}");
        assert_eq!(
            worker.submission_attributions[&submission],
            SubmissionAttribution {
                router_session_id: Some(ROOT.into()),
                origin_message_id: Some(SOURCE.into()),
                dispatch_identity: Some((*identity).into()),
                receipt_id: Some(receipt.clone()),
                attempt_id: Some(format!("attempt-{rev:032x}")),
            }
        );
        assert_eq!(worker.submission_revisions[&submission], rev);
        let outcome = &worker.submission_outcomes[&submission];
        match rev {
            2 => assert_eq!(outcome, &SubmissionOutcome::Completed),
            4 | 6 => assert_eq!(
                outcome,
                &SubmissionOutcome::Partial {
                    missing: vec!["report.csv".into()],
                }
            ),
            _ => assert!(matches!(outcome, SubmissionOutcome::Failed { .. })),
        }
    }
    // Even failed turns contain prepared tool receipts with the same names.
    // Only the successful X submission committed a delivery.
    assert_eq!(worker.delivery_commits.len(), 1);
    let delivery = &worker.delivery_commits[0];
    assert!(delivery.completed_successfully);
    assert_eq!(delivery.session_id, WORKER);
    assert_eq!(delivery.submission_id, format!("submission-{:032x}", 2));
    assert_eq!(delivery.artifact_ids, ["artifact-one", "artifact-two"]);
    for artifact in &delivery.artifact_ids {
        assert!(worker.messages.iter().flat_map(|m| &m.content).any(|block| {
            matches!(block, flowy_agent_core::ContentBlock::ToolResult {artifact: Some(file), ..}
                if file.session_id == WORKER
                    && file.submission_id == delivery.submission_id
                    && file.artifact_id == *artifact)
        }));
    }
}

fn check_compacted_attempt(scratch: &Scratch, receipt: &str) {
    let journal =
        std::fs::read_to_string(AcceptanceQueue::path(&scratch.0)).unwrap();
    let events: Vec<_> = journal
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .filter(|event| event["id"] == receipt)
        .collect();
    let attempts: Vec<_> = events
        .iter()
        .filter(|event| event["event"] == "taken")
        .map(|event| event["attempt_id"].as_str().unwrap())
        .collect();
    let last = format!("attempt-{:032x}", 6);
    assert_eq!(attempts, ["compacted-attempt-1", last.as_str()]);
    let bindings: Vec<_> = events
        .iter()
        .filter(|event| event["event"] == "bound")
        .collect();
    assert_eq!(bindings.len(), 1);
    assert_eq!(bindings[0]["attempt_id"], last);
    assert_eq!(
        bindings[0]["submission_id"],
        format!("submission-{:032x}", 6)
    );
}

fn check_indexes(
    engine: &Engine,
    queue: &AcceptanceQueue,
    count: u64,
    first: &str,
    second: &str,
) {
    let router = engine.session(ROOT).unwrap();
    assert_eq!(router.dispatch_requests.len(), 128);
    assert_eq!(
        engine
            .lookup_dispatch_request(ROOT, "d1")
            .map(|r| r.receipt_id),
        (count == 129).then(|| first.to_owned())
    );
    for (identity, key, receipt, retained) in [
        (Some("req:d1"), None, first, count <= 200),
        (None, Some("d1"), first, count <= 200),
        (Some("call:2"), None, second, count <= 201),
    ] {
        let found = queue
            .find_by_dispatch_identity(ROOT, identity, key)
            .unwrap();
        assert_eq!(
            found.as_ref().map(|r| r.id.as_str()),
            retained.then_some(receipt)
        );
    }
    assert!(
        queue
            .find_by_dispatch_identity("other-router", Some("req:d1"), None)
            .unwrap()
            .is_none()
    );
    let replay = queue.replay().unwrap();
    assert_eq!(
        replay
            .iter()
            .filter(|r| r.completed_at_ms.is_some())
            .count(),
        count.min(200) as usize
    );
    assert!(
        replay
            .iter()
            .any(|r| r.dispatch_request_id.as_deref() == Some("d3"))
    );
}

#[tokio::test]
async fn original_submissions_survive_eviction_and_reclaim() {
    let scratch = Scratch::new("assignment-history");
    let observer = Arc::new(Recorder::default());
    let mut engine = reopen(&scratch, &observer);
    let mut queue = AcceptanceQueue::new(&scratch.0);
    let cfg = delivery_config(
        Arc::new(CommitRecorder {
            root: scratch.0.clone(),
            commits: Mutex::new(Vec::new()),
            fail: false,
        }),
        true,
    );
    for (id, role, root) in [
        (ROOT, SessionRole::Router, None),
        (WORKER, SessionRole::Worker, Some(ROOT.to_owned())),
    ] {
        engine
            .create_session_with_role(
                id.into(),
                1,
                SessionOrigin::Home,
                Some(SessionWorkspace {
                    root: scratch.0.join("workspaces").join(id),
                }),
                role,
                root,
                WorkAccessMode::ReadWrite,
            )
            .unwrap();
    }
    // A take without a turn must not create an execution record.
    let pending = queue.accept_strict(WORKER, TEXT, None, 50).unwrap();
    queue.take(&pending.id, "unused", 51, 500).unwrap().unwrap();
    assert!(queue.release(&pending.id, "unused", 52, 0).unwrap());

    let isolated = Scratch::new("other-assignment-history");
    let separate = AcceptanceQueue::new(&isolated.0);
    let control = separate
        .accept_strict_with_origin(
            WORKER,
            TEXT,
            Some("d1"),
            DispatchOrigin {
                router_session_id: Some(ROOT.into()),
                dispatch_identity: Some("req:d1".into()),
                ..DispatchOrigin::default()
            },
            100,
        )
        .unwrap();
    let x = dispatch(&queue, &engine, 1);
    let failed = Some(StopReason::Error);
    let first = execute(&engine, &queue, &x, cfg.clone(), 1, 101, failed).await;
    assert!(queue.release(&x.id, &first, 104, 0).unwrap());
    let retry = execute(
        &engine,
        &queue,
        &x,
        cfg.clone(),
        2,
        105,
        Some(StopReason::Stop),
    )
    .await;
    assert!(queue.complete(&x.id, &retry, 108).unwrap());
    let y = queue
        .accept_strict_with_origin(
            WORKER,
            TEXT,
            None,
            DispatchOrigin {
                router_session_id: Some(ROOT.into()),
                origin_message_id: Some(SOURCE.into()),
                dispatch_identity: Some("call:y".into()),
                ..DispatchOrigin::default()
            },
            150,
        )
        .unwrap();
    let dead = execute(&engine, &queue, &y, cfg.clone(), 3, 151, failed).await;
    assert!(queue.give_up(&y.id, &dead, 154).unwrap());
    let call = dispatch(&queue, &engine, 2);
    let partial =
        execute(&engine, &queue, &call, cfg.clone(), 4, 201, None).await;
    assert!(queue.complete(&call.id, &partial, 204).unwrap());

    let mut history = vec![
        (x.id.clone(), "req:d1"),
        (x.id.clone(), "req:d1"),
        (y.id.clone(), "call:y"),
        (call.id.clone(), "call:2"),
    ];
    for number in 3..=202 {
        let receipt = dispatch(&queue, &engine, number);
        let at = receipt.created_at_ms;
        let attempt = if number == 199 {
            let old = execute(
                &engine,
                &queue,
                &receipt,
                cfg.clone(),
                5,
                at + 1,
                failed,
            )
            .await;
            assert!(queue.release(&receipt.id, &old, at + 3, 0).unwrap());
            history.extend([
                (receipt.id.clone(), "call:199"),
                (receipt.id.clone(), "call:199"),
            ]);
            execute(&engine, &queue, &receipt, cfg.clone(), 6, at + 4, None)
                .await
        } else {
            // Queue-only traffic supplies the other ordinary terminal records.
            claim(&queue, &receipt, u128::from(number) + 1000, at + 1)
        };
        assert!(queue.complete(&receipt.id, &attempt, at + 7).unwrap());
        if !matches!(number, 129 | 130 | 198..=202) {
            continue;
        }
        drop(engine);
        engine = reopen(&scratch, &observer);
        queue = AcceptanceQueue::new(&scratch.0);
        check_indexes(&engine, &queue, number, &x.id, &call.id);
        assert!(queue.get(&y.id).unwrap().unwrap().dead);
        let available = queue.pending_at(at + 8).unwrap();
        assert_eq!(available.len(), 1);
        assert_eq!(available[0].id, pending.id);
        if number >= 199 {
            check_compacted_attempt(&scratch, &history[4].0);
        }
        check_history(&engine, &history);
    }
    assert_eq!(
        separate
            .find_by_dispatch_identity(ROOT, Some("req:d1"), None)
            .unwrap()
            .unwrap()
            .id,
        control.id
    );
    // Replay the unmodified journal at a fresh path, outside the process cache.
    let cold = Scratch::new("assignment-history-cold");
    let copy = AcceptanceQueue::path(&cold.0);
    std::fs::create_dir_all(copy.parent().unwrap()).unwrap();
    std::fs::copy(AcceptanceQueue::path(&scratch.0), copy).unwrap();
    let replay = AcceptanceQueue::new(&cold.0);
    assert_eq!(replay.replay().unwrap(), queue.replay().unwrap());
    check_indexes(&engine, &replay, 202, &x.id, &call.id);
    assert_eq!(observer.finished.lock().unwrap().len(), 6);
    assert_eq!(observer.deliveries.lock().unwrap().len(), 1);
}
