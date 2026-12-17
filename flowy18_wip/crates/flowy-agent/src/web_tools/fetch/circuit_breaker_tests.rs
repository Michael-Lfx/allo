//! Regression tests for the task-scoped fake-IP fetch circuit breaker.

use std::net::IpAddr;
use std::sync::Arc;

use flowy_agent_core::CancelToken;
use flowy_net::safe_http::{
    AllowLoopbackIpPolicy, FakeDnsResolver, SafeHttpClient, SafeHttpPolicy, Url,
};

use super::{
    BlockReason, FetchConfig, FetchFailure, FetchOutcome, FetchRequest,
    FetchService,
};

fn request(session_id: &str, host: &str) -> FetchRequest {
    FetchRequest {
        session_id: session_id.to_owned(),
        url: Url::parse(&format!("https://{host}/article")).expect("test URL"),
    }
}

fn fake_ip_service() -> FetchService {
    let fake_ip: IpAddr = "198.18.0.1".parse().expect("fake IP");
    // The scripted resolver consumes answers in order and repeats its last
    // answer. The third lookup is for a different session and must still run.
    let resolver = FakeDnsResolver::new(vec![vec![fake_ip], vec![fake_ip]]);
    let client = SafeHttpClient::with_parts(
        SafeHttpPolicy::default(),
        Arc::new(AllowLoopbackIpPolicy),
        Arc::new(resolver),
    );
    FetchService::new(client, FetchConfig::default())
}

fn failure(outcome: &FetchOutcome) -> FetchFailure {
    match outcome {
        FetchOutcome::Failed(failure) => *failure,
        other => panic!("expected failure, got {other:?}"),
    }
}

#[tokio::test]
async fn fake_ip_opens_a_circuit_for_only_the_current_task_session() {
    let service = fake_ip_service();
    let cancel = CancelToken::new();

    let first = service
        .fetch(&request("worker-task-a", "one.example"), &cancel)
        .await;
    assert_eq!(
        failure(&first),
        FetchFailure::blocked(BlockReason::FakeIpDetected)
    );

    // A different URL in the same Worker task is rejected before DNS/network
    // access and carries a stable internal marker for diagnostics.
    let second = service
        .fetch(&request("worker-task-a", "two.example"), &cancel)
        .await;
    let second_failure = failure(&second);
    assert_eq!(second_failure.block, Some(BlockReason::FakeIpDetected));
    assert_eq!(second_failure.error_kind, Some("fake_ip_circuit_open"));

    // A separate Worker task has an independent breaker and still performs its
    // own DNS check (which this fixture also makes return fake-IP space).
    let other_task = service
        .fetch(&request("worker-task-b", "three.example"), &cancel)
        .await;
    let other_failure = failure(&other_task);
    assert_eq!(other_failure.block, Some(BlockReason::FakeIpDetected));
    assert_eq!(other_failure.error_kind, None);
}
