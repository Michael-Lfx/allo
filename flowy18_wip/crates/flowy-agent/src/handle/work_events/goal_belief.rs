//! Whether a declared capability was fulfilled by this Worker submission.

use std::collections::HashMap;

use flowy_agent_core::{
    AcceptanceQueue, ContentBlock, Engine, Message, MessageSource, Role,
    SessionRecord, SessionRole,
};

use super::deliverable_verification::{
    is_visible_user_prompt, submission_message_slice,
};
use crate::handle::{router::space_state, work::receipt_matches_submission};

pub(in crate::handle) fn capability_goal_met(
    engine: &Engine,
    worker_id: &str,
    submission_id: Option<&str>,
) -> bool {
    let Some(worker) = engine.session(worker_id) else {
        return false;
    };
    let Some(contract) = worker.work_contract.as_ref() else {
        return false;
    };
    if !contract.required_items.is_empty()
        || !contract.objects.is_empty()
        || worker.scoped_target_lock.is_some()
    {
        return false;
    }
    let tools = succeeded_tool_names(&worker, submission_id);
    if tools.is_empty() {
        return false;
    }
    submission_goal(
        engine,
        &worker,
        submission_id,
        tools.iter().map(String::as_str),
    )
    .is_some()
}

pub(super) fn submission_goal<'a>(
    engine: &Engine,
    worker: &SessionRecord,
    submission_id: Option<&str>,
    mut candidates: impl Iterator<Item = &'a str>,
) -> Option<&'a str> {
    let sub = submission_id?;
    let root = worker.root_session_id.as_ref()?;
    let attr = worker.submission_attributions.get(sub)?;
    let id = attr.receipt_id.as_deref()?;
    let receipt = AcceptanceQueue::new(engine.root()).get(id).ok()??;
    if !receipt.strict_target
        || receipt.cancelled
        || receipt.dead
        || receipt.quarantined
        || receipt.needs_verification
        || !receipt.expected_deliverables.is_empty()
        || !receipt.expected_write_paths.is_empty()
        || receipt.router_session_id.as_ref() != Some(root)
        || attr.origin_message_id != receipt.origin_message_id
        || attr.router_session_id != receipt.router_session_id
        || attr.attempt_id != receipt.last_attempt_id
        || receipt.last_attempt_id.is_none()
        || !receipt_matches_submission(worker, sub, &receipt)
    {
        return None;
    }
    candidates.find(|name| {
        crate::handle::router::receipt_has_tool_goal(worker, &receipt, name)
    })
}

pub(super) fn submission_scope_matches(
    worker: &SessionRecord,
    sub: &str,
) -> bool {
    let scope = space_state::outbound_scope_for_origin(
        &worker.origin,
        worker.workspace.as_ref().map(|ws| ws.root.as_path()),
    );
    !space_state::message_recorded_scope_mismatch(worker, sub, &scope)
        && worker.submission_scopes.get(sub).is_none_or(|recorded| {
            let expected = space_state::outbound_scope_for_origin(
                &recorded.origin,
                recorded.workspace.as_ref().map(|ws| ws.root.as_path()),
            );
            scope == expected
        })
}

/// The same attributed turn bounds tool successes and failure diagnostics.
/// Missing or compacted anchors must never reopen the whole conversation.
pub(super) fn submission_tool_messages<'a>(
    worker: &'a SessionRecord,
    submission_id: Option<&str>,
) -> &'a [Message] {
    let Some(sub) = submission_id else {
        return &[];
    };
    let (Some(attr), Some(&version)) = (
        worker.submission_attributions.get(sub),
        worker.submission_revisions.get(sub),
    ) else {
        return &[];
    };
    let messages = submission_message_slice(&worker.messages, Some(sub));
    let Some((anchor, messages)) = messages.split_first() else {
        return &[];
    };
    let Some(turn) =
        anchor.turn_id.as_deref().filter(|id| !id.trim().is_empty())
    else {
        return &[];
    };
    let Some(receipt) = attr
        .receipt_id
        .as_deref()
        .filter(|id| !id.trim().is_empty())
    else {
        return &[];
    };
    if worker.role != SessionRole::Worker
        || version == 0
        || version != worker.current_task_version()
        || worker
            .work_contract
            .as_ref()
            .is_some_and(|c| c.revision != 0 && c.revision != version)
        || worker
            .root_session_id
            .as_deref()
            .is_none_or(|id| id.trim().is_empty())
        || attr.router_session_id != worker.root_session_id
        || attr
            .attempt_id
            .as_deref()
            .is_none_or(|id| id.trim().is_empty())
        || worker
            .receipt_attributions
            .get(receipt)
            .is_some_and(|issued| {
                issued.router_session_id != attr.router_session_id
                    || issued.dispatch_identity != attr.dispatch_identity
                    || issued.receipt_id != attr.receipt_id
                    || issued.origin_message_id.is_some()
                        && issued.origin_message_id != attr.origin_message_id
            })
        || !is_visible_user_prompt(anchor)
        || anchor.dispatch_receipt_id.as_deref() != Some(receipt)
        || worker
            .messages
            .iter()
            .filter(|msg| msg.id == sub)
            .nth(1)
            .is_some()
    {
        return &[];
    }

    if !submission_scope_matches(worker, sub) {
        return &[];
    }
    for message in messages {
        if message.turn_id.as_deref() != Some(turn)
            || message
                .dispatch_receipt_id
                .as_deref()
                .is_some_and(|id| id != receipt)
            || !message.content.iter().all(|block| match block {
                ContentBlock::ToolCall { .. } => {
                    message.role == Role::Assistant
                        && matches!(message.source, MessageSource::Model { .. })
                }
                ContentBlock::ToolResult { .. } => {
                    message.role == Role::User
                        && matches!(message.source, MessageSource::Tool { .. })
                }
                _ => true,
            })
        {
            return &[];
        }
    }
    messages
}

/// Provider ids can repeat across tools. A repeated call or reply for the
/// same (id, tool) is ambiguous even when one reply reports success.
pub(in crate::handle) fn succeeded_tool_names(
    worker: &SessionRecord,
    submission_id: Option<&str>,
) -> Vec<String> {
    #[derive(PartialEq, Eq)]
    enum Call {
        Pending,
        Succeeded,
        Rejected,
    }

    let mut calls = HashMap::new();
    let mut arguments = HashMap::new();
    let mut order = Vec::new();
    for message in submission_tool_messages(worker, submission_id) {
        for block in &message.content {
            match block {
                ContentBlock::ToolCall {
                    id,
                    name,
                    arguments: raw,
                } if !id.trim().is_empty() && !name.trim().is_empty() => {
                    calls
                        .entry((id, name))
                        .and_modify(|state| *state = Call::Rejected)
                        .or_insert(Call::Pending);

                    // Without a typed target on the goal, different argument
                    // objects cannot prove that two calls address the same item.
                    let args = serde_json::from_str::<serde_json::Value>(raw)
                        .ok()
                        .filter(serde_json::Value::is_object);
                    arguments
                        .entry(name)
                        .and_modify(|prior| {
                            if *prior != args {
                                *prior = None;
                            }
                        })
                        .or_insert(args);
                }
                ContentBlock::ToolResult {
                    tool_call_id,
                    is_error,
                    ..
                } => {
                    let MessageSource::Tool { tool } = &message.source else {
                        continue;
                    };
                    let key = (tool_call_id, tool);
                    let state = calls.entry(key).or_insert(Call::Rejected);
                    if *state == Call::Pending && *is_error == Some(false) {
                        *state = Call::Succeeded;
                        order.push(key);
                    } else {
                        *state = Call::Rejected;
                    }
                }
                _ => {}
            }
        }
    }
    let mut names = Vec::new();
    for key in order {
        if calls[&key] == Call::Succeeded
            && arguments.remove(key.1).flatten().is_some()
        {
            names.push(key.1.clone());
        }
    }
    names
}

#[cfg(test)]
mod tests {
    use super::submission_tests::{Fixture, trace};
    use super::succeeded_tool_names;
    use flowy_agent_core::{ContentBlock, RequiredDeliverable};

    #[test]
    fn success_then_a_later_error_still_meets_the_declared_tool() {
        let f = Fixture::for_goal("A", "opus_create");
        let mut record = f.record();
        record
            .messages
            .extend(trace(&f.sub, "c1", "opus_create", "A", true));
        record
            .messages
            .extend(trace(&f.sub, "c2", "powershell", "A", false));
        assert!(f.met(record.clone()));
        assert_eq!(
            succeeded_tool_names(&record, Some(&f.sub)),
            vec!["opus_create".to_owned()]
        );
    }

    #[test]
    fn an_error_result_does_not_meet_the_declared_tool() {
        let f = Fixture::for_goal("A", "opus_create");
        let mut record = f.record();
        record
            .messages
            .extend(trace(&f.sub, "c1", "opus_create", "A", false));
        assert!(!f.met(record));
    }

    #[test]
    fn a_file_predicate_keeps_the_capability_from_completing_the_task() {
        let f = Fixture::for_goal("A", "create_docx");
        let mut record = f.record();
        let [call, mut result] = trace(&f.sub, "c1", "create_docx", "A", true);
        if let ContentBlock::ToolResult { is_error, .. } =
            &mut result.content[0]
        {
            *is_error = None;
        }
        record.messages.extend([call, result]);
        record.work_contract.as_mut().unwrap().required_items.push(
            RequiredDeliverable {
                filename: Some("chapter.docx".into()),
                extension: "docx".into(),
            },
        );
        assert!(!f.met(record));
    }
}

#[cfg(test)]
mod submission_tests;
