use super::{CycleGuard, CycleTrip, ToolOutcomeClass};
use rpi_agent::AgentMessage;
use rpi_ai::types::{
    Api, AssistantMessage, Content, ToolCall, ToolCallType, ToolResultMessage,
    ToolResultRole,
};

fn listing(n: u64) -> [(String, serde_json::Value); 1] {
    [(
        "powershell".into(),
        serde_json::json!({"command":format!("list {n}")}),
    )]
}

#[test]
fn evidence_follows_call_ids_across_missing_and_reversed_results() {
    let mut msg =
        AssistantMessage::empty(Api::Other("test".into()), "flowy", "m", 0);
    msg.content = ["a", "b", "c"]
        .map(|id| {
            Content::ToolCall(ToolCall {
                kind: ToolCallType,
                id: id.into(),
                name: "read_file".into(),
                arguments: serde_json::json!({"path":id}),
                thought_signature: None,
                namespace: None,
                recorded: None,
            })
        })
        .to_vec();
    let result = |id: &str| {
        AgentMessage::ToolResult(Box::new(ToolResultMessage {
            role: ToolResultRole,
            tool_call_id: id.into(),
            tool_name: "read_file".into(),
            content: vec![Content::text(id)],
            details: None,
            usage: None,
            added_tool_names: Vec::new(),
            is_error: false,
            timestamp: 0,
        }))
    };
    let turn = super::latest_assistant_turn_calls_and_outcomes(&[
        AgentMessage::Assistant(Box::new(msg)),
        result("c"),
        result("a"),
    ]);
    assert_eq!(turn.outcomes, [OK, None, OK]);
    assert_eq!(
        turn.evidence,
        [
            Some(super::sha256_hex(b"a")),
            None,
            Some(super::sha256_hex(b"c"))
        ]
    );
}

const OK: Option<ToolOutcomeClass> = Some(ToolOutcomeClass::Success);

#[test]
fn shell_evidence_ignores_timing_and_rejects_incomplete_or_mutating_runs() {
    let mut value = serde_json::json!({"status":"OK","exit_code":0,"stdout":"42","changed_files":[]});
    let digest = |v: &serde_json::Value| {
        super::read_digest(
            "powershell",
            ToolOutcomeClass::Success,
            &v.to_string(),
        )
    };
    let original = digest(&value);
    assert!(original.is_some());
    value["duration_ms"] = 123.into();
    assert_eq!(digest(&value), original);
    for (key, bad) in [
        ("stdout", serde_json::json!("  ")),
        ("stdout_truncated", serde_json::json!(true)),
        ("exit_code", serde_json::json!(1)),
        ("status", serde_json::json!("TIMEOUT")),
        ("changed_files", serde_json::json!(["result.txt"])),
    ] {
        let mut invalid = value.clone();
        invalid[key] = bad;
        assert_eq!(digest(&invalid), None);
    }
}

#[test]
fn shell_search_has_bounded_credit_for_distinct_commands_and_outputs() {
    let mut guard = CycleGuard::new(24);
    guard.seed_wal_seq(0);
    for n in 0..15 {
        let trip = guard.record_observed_turn(
            &listing(n),
            &[OK],
            Some(0),
            None,
            &[Some(n.to_string())],
        );
        assert_eq!(
            matches!(trip, Some(CycleTrip::ZeroCommitStall { .. })),
            n == 14
        );
    }
}

#[test]
fn changing_stdout_alone_or_a_poll_committing_itself_still_trips() {
    for own_commit in [false, true] {
        let mut guard = CycleGuard::new(24);
        guard.seed_wal_seq(0);
        for n in 1..=6 {
            let trip = guard.record_observed_turn(
                &listing(0),
                &[OK],
                Some(if own_commit { n } else { 0 }),
                None,
                &[Some(n.to_string())],
            );
            assert_eq!(
                matches!(trip, Some(CycleTrip::IdenticalCallLimit { .. })),
                n == 6
            );
        }
    }
}

#[test]
fn unrelated_commits_and_oscillation_cannot_keep_a_check_alive() {
    for states in [["a", "a"], ["a", "b"]] {
        let mut guard = CycleGuard::new(24);
        for n in 0..7 {
            assert!(
                guard
                    .record_turn(
                        &[("edit_file".into(), serde_json::json!({"edit":n}))],
                        &[ToolOutcomeClass::Success],
                        Some(n)
                    )
                    .is_none()
            );
            let state = states[usize::from(n % 2 != 0)];
            let trip = guard.record_observed_turn(
                &listing(0),
                &[OK],
                Some(n),
                None,
                &[Some(state.into())],
            );
            if trip.is_some() {
                assert!(matches!(
                    trip,
                    Some(CycleTrip::IdenticalCallLimit { .. })
                ));
                assert_eq!(n, if states[0] == states[1] { 5 } else { 6 });
                break;
            }
            assert!(n < 6);
        }
    }
}

#[test]
fn ledger_progress_breaks_abab_only_for_a_new_observation() {
    for advancing in [false, true] {
        let mut guard = CycleGuard::new(24);
        guard.seed_ledger_seq(0);
        for n in 1..=3 {
            let edit =
                [("edit_file".into(), serde_json::json!({"path":"file"}))];
            assert!(
                guard
                    .record_turn_with_ledger(&edit, &[OK], None, Some(n))
                    .is_none()
            );
            let value = if advancing {
                n.to_string()
            } else {
                "same".into()
            };
            let trip = guard.record_observed_turn(
                &listing(0),
                &[OK],
                None,
                Some(n),
                &[Some(value)],
            );
            assert_eq!(
                matches!(trip, Some(CycleTrip::AlternatingCycle { .. })),
                !advancing && n == 3
            );
        }
    }
}
