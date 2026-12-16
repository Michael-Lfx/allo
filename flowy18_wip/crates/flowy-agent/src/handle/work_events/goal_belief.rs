//! Whether a declared capability predicate is already true.

use flowy_agent_core::{
    ContentBlock, Engine, Message, SessionRecord, SessionRole,
};

/// The worker declared one tool as its goal, has no file predicate left,
/// and that tool already returned success.
pub(in crate::handle) fn capability_goal_met(
    engine: &Engine,
    worker_id: &str,
) -> bool {
    engine
        .session(worker_id)
        .is_some_and(|record| declared_capability_succeeded(&record))
}

fn declared_capability_succeeded(record: &SessionRecord) -> bool {
    if record.role != SessionRole::Worker {
        return false;
    }
    let Some(contract) = record.work_contract.as_ref() else {
        return false;
    };
    if !contract.required_items.is_empty() {
        return false;
    }
    let Some(name) = contract.goal_capability.as_deref() else {
        return false;
    };
    succeeded_tool_names(&record.messages)
        .iter()
        .any(|tool| tool == name)
}

/// Tool names that already have a non-error result, in first-success order.
pub(in crate::handle) fn succeeded_tool_names(
    messages: &[Message],
) -> Vec<String> {
    let mut names = Vec::new();
    for message in messages {
        for block in &message.content {
            let ContentBlock::ToolResult {
                tool_call_id,
                is_error,
                ..
            } = block
            else {
                continue;
            };
            if *is_error == Some(true) {
                continue;
            }
            let Some(name) = tool_name_for_call(messages, tool_call_id) else {
                continue;
            };
            if names.iter().any(|existing| existing == &name) {
                continue;
            }
            names.push(name);
        }
    }
    names
}

fn tool_name_for_call(messages: &[Message], call_id: &str) -> Option<String> {
    for message in messages {
        for block in &message.content {
            if let ContentBlock::ToolCall { id, name, .. } = block
                && id == call_id
            {
                return Some(name.clone());
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use flowy_agent_core::{
        Message, MessageSource, RequiredDeliverable, Role, WorkContract,
    };

    fn message(content: Vec<ContentBlock>) -> Message {
        Message {
            id: "m".into(),
            role: Role::Assistant,
            content,
            source: MessageSource::Model {
                provider: "t".into(),
                model: "t".into(),
            },
            display_text: None,
            dispatch_receipt_id: None,
            turn_id: None,
            submission: None,
        }
    }

    fn call(id: &str, name: &str) -> ContentBlock {
        ContentBlock::ToolCall {
            id: id.into(),
            name: name.into(),
            arguments: "{}".into(),
        }
    }

    fn result(id: &str, is_error: Option<bool>) -> ContentBlock {
        ContentBlock::ToolResult {
            tool_call_id: id.into(),
            content: vec![ContentBlock::text("ok")],
            is_error,
            artifact: None,
        }
    }

    fn worker(goal: Option<&str>, messages: Vec<Message>) -> SessionRecord {
        let mut record = SessionRecord {
            role: SessionRole::Worker,
            ..SessionRecord::default()
        };
        record.work_contract = goal.map(|name| WorkContract {
            goal_capability: Some(name.to_owned()),
            ..WorkContract::default()
        });
        record.messages = messages;
        record
    }

    #[test]
    fn success_then_a_later_error_still_meets_the_declared_tool() {
        let record = worker(
            Some("opus_create"),
            vec![
                message(vec![call("c1", "opus_create")]),
                message(vec![result("c1", Some(false))]),
                message(vec![call("c2", "powershell")]),
                message(vec![result("c2", Some(true))]),
            ],
        );
        assert!(declared_capability_succeeded(&record));
        assert_eq!(
            succeeded_tool_names(&record.messages),
            vec!["opus_create".to_owned()]
        );
    }

    #[test]
    fn an_error_result_does_not_meet_the_declared_tool() {
        let record = worker(
            Some("opus_create"),
            vec![
                message(vec![call("c1", "opus_create")]),
                message(vec![result("c1", Some(true))]),
            ],
        );
        assert!(!declared_capability_succeeded(&record));
    }

    #[test]
    fn a_file_predicate_keeps_the_capability_from_completing_the_task() {
        let mut record = worker(
            Some("create_docx"),
            vec![
                message(vec![call("c1", "create_docx")]),
                message(vec![result("c1", None)]),
            ],
        );
        if let Some(contract) = record.work_contract.as_mut() {
            contract.required_items.push(RequiredDeliverable {
                filename: Some("chapter.docx".into()),
                extension: "docx".into(),
            });
        }
        assert!(!declared_capability_succeeded(&record));
    }
}
