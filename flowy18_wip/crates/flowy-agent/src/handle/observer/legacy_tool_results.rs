//! Repair missing call IDs in legacy session indexes from the durable log.
use std::collections::{HashMap, HashSet};

use super::message_projection::{
    is_suspension_control_signal, tool_result_display_text,
};
use crate::handle::{ChatLine, ContentBlock, Message, MessageSource};

/// Older index.json rows contain the result but omit its call ID. The index
/// is in completion order, which can differ from the durable message order.
/// Keep the UI rows intact and match only exact, unclaimed receipts.
pub(super) fn backfill_tool_result_ids(
    lines: &mut [ChatLine],
    messages: &[Message],
) {
    if !lines.iter().any(|line| {
        matches!(line, ChatLine::ToolResult { call_id, .. } if call_id.is_empty())
    }) {
        return;
    }
    let mut pending = HashSet::new();
    let mut claimed = HashSet::new();
    let mut missing = [HashMap::<_, (Vec<_>, Vec<_>)>::new(), HashMap::new()];
    for line in lines {
        match line {
            ChatLine::ToolCall { call_id, .. } if !call_id.is_empty() => {
                pending.insert(call_id.as_str());
            }
            ChatLine::ToolResult {
                call_id,
                text,
                is_error,
            } => {
                if call_id.is_empty() {
                    let (slots, _) = missing[usize::from(*is_error)]
                        .entry(text.as_str())
                        .or_default();
                    slots.push(call_id);
                } else {
                    claimed.insert(call_id.as_str());
                }
            }
            _ => {}
        }
    }
    for message in messages {
        let MessageSource::Tool { tool } = &message.source else {
            continue;
        };
        for block in &message.content {
            let ContentBlock::ToolResult {
                tool_call_id,
                content,
                is_error,
                ..
            } = block
            else {
                continue;
            };
            if claimed.contains(tool_call_id.as_str())
                || !pending.remove(tool_call_id.as_str())
            {
                continue;
            }
            let raw = content
                .iter()
                .filter_map(ContentBlock::as_text)
                .collect::<Vec<_>>()
                .join("\n");
            let error = is_error.unwrap_or(false)
                && !is_suspension_control_signal(&raw);
            let text = tool_result_display_text(tool, &raw);
            if let Some((_, ids)) =
                missing[usize::from(error)].get_mut(text.as_str())
            {
                ids.push(tool_call_id);
            }
        }
    }
    // Identical receipts are interchangeable only if every slot is accounted for.
    for (slots, ids) in missing.into_iter().flat_map(HashMap::into_values) {
        if ids.len() == slots.len() {
            for (slot, id) in slots.into_iter().zip(ids) {
                slot.clone_from(id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn receipt(id: &str, tool: &str, text: &str) -> Message {
        serde_json::from_value(json!({
            "id":id, "role":"user", "source":{"kind":"tool","tool":tool},
            "content":[{"type":"tool-result","tool_call_id":id,
                "content":[{"type":"text","text":text}],"is_error":false}]
        }))
        .unwrap()
    }

    #[test]
    fn repairs_old_dispatch_and_parallel_web_results_in_completion_order() {
        let dispatch = r#"{"work_id":"w"}"#;
        let search = r#"{"status":"parsed","results":[]}"#;
        let fetch = r#"{"status":"blocked"}"#;
        let mut rows: Vec<ChatLine> = serde_json::from_value(json!([
            {"kind":"tool_call","name":"dispatch_work","call_id":"d"},
            {"kind":"tool_result","text":dispatch},
            {"kind":"tool_call","name":"web_search","call_id":"s"},
            {"kind":"tool_call","name":"web_fetch","call_id":"f"},
            {"kind":"tool_result","text":fetch},
            {"kind":"tool_result","text":search}
        ]))
        .unwrap();
        let messages = [
            receipt("d", "dispatch_work", dispatch),
            receipt("s", "web_search", search),
            receipt("f", "web_fetch", fetch),
        ];
        backfill_tool_result_ids(&mut rows, &messages);
        let ids: Vec<_> = rows
            .iter()
            .filter_map(|line| match line {
                ChatLine::ToolResult { call_id, .. } => Some(call_id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(ids, ["d", "f", "s"]);
        let repaired = rows.clone();
        backfill_tool_result_ids(&mut rows, &messages);
        assert_eq!(rows, repaired);
    }

    #[test]
    fn leaves_ambiguous_missing_or_already_claimed_results_alone() {
        let mut rows: Vec<ChatLine> = serde_json::from_value(json!([
            {"kind":"tool_call","name":"web_search","call_id":"a"},
            {"kind":"tool_call","name":"web_search","call_id":"b"},
            {"kind":"tool_call","name":"web_search","call_id":"c"},
            {"kind":"tool_result","text":"same"},
            {"kind":"tool_result","text":"claimed","call_id":"c"},
            {"kind":"tool_result","text":"claimed"},
            {"kind":"tool_result","text":"no call"}
        ]))
        .unwrap();
        let original = rows.clone();
        backfill_tool_result_ids(
            &mut rows,
            &[
                receipt("a", "web_search", "same"),
                receipt("b", "web_search", "same"),
                receipt("c", "web_search", "claimed"),
                receipt("missing", "web_search", "no call"),
            ],
        );
        assert_eq!(rows, original);
    }
}
