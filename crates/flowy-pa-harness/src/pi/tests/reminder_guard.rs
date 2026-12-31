use super::*;
use crate::{Reminders, concierge::Effects};

fn fixed(id: &str) -> Content {
    Content::tool_call(
        id,
        "defer",
        json!({"note":"pay rent","at":"2100-04-01T09:00"}),
    )
}

async fn attempts(script: Vec<Vec<Content>>) -> usize {
    let invoked = Arc::new(AtomicUsize::new(0));
    let count = invoked.clone();
    let port = Reminders {
        clock: "test".into(),
        execute: Box::new(move |_| {
            count.fetch_add(1, Ordering::Relaxed);
            Ok(json!({"applied":true}))
        }),
    };
    let mut tools = Vec::new();
    let effects = Arc::new(Effects::default());
    port.install(&mut tools, &effects, &std::sync::Weak::new(), "fixture");
    let mut messages = script
        .into_iter()
        .map(|actions| (StopReason::ToolUse, actions))
        .collect::<Vec<_>>();
    messages.push((StopReason::Stop, vec![Content::text("done")]));
    let _ = run(
        local(),
        stream(messages),
        "local".into(),
        "hello".to_owned().into(),
        tools,
        CancellationToken::new(),
        "chat/source".into(),
    )
    .await;
    invoked.load(Ordering::Relaxed)
}

#[tokio::test]
async fn reminder_raw_arguments_are_checked_before_coercion() {
    for (name, args) in [
        (
            "delete_routine",
            json!({"plan_id":"id","expected_revision":1}),
        ),
        (
            "update_routine",
            json!({"plan_id":"id","expected_revision":"1","at":"2100-03-01T09:00","time_zone":null}),
        ),
        (
            "defer",
            json!({"note":"test","at":"2100-03-01T09:00","owner":"another"}),
        ),
        ("defer", json!({"note":13,"at":"2100-03-01T09:00"})),
        (
            "defer",
            json!({"note":"test","at":"2100-03-01T09:00","notify":true}),
        ),
        ("search_routine", json!({"query":true})),
        ("brief_configure", json!({})),
        ("brief_configure", json!({"enabled":"false"})),
        ("brief_configure", json!({"times":[900]})),
        ("brief_configure", json!({"enabled":true,"times":null})),
        ("brief_configure", json!({"enabled":true,"owner":"other"})),
    ] {
        assert_eq!(
            attempts(vec![vec![Content::tool_call(
                "call",
                name,
                args.clone()
            )]])
            .await,
            0,
            "{name} {args}"
        );
    }
    assert_eq!(attempts(vec![vec![fixed("one")]]).await, 1);
}

#[tokio::test]
async fn a_reminder_write_needs_a_separate_result_before_another_call() {
    assert_eq!(attempts(vec![vec![fixed("one"), fixed("two")]]).await, 0);
    let speak = Content::tool_call("reply", "say", json!({"text":"done"}));
    assert_eq!(attempts(vec![vec![fixed("one"), speak]]).await, 0);
    assert_eq!(
        attempts(vec![vec![fixed("one")], vec![fixed("two")]]).await,
        1
    );
}
