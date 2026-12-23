//! Keep child activity out of the Router transcript and deliverables.
use super::{Arc, CachedSessionWindowIndex, ChatLine, HashMap, HashSet};
use crate::{QuestionTurnPhase, QuestionTurnStatus};

/// Only public, committed conclusions are eligible for the collapsed tree.
#[derive(Clone, Debug, Default)]
pub struct ChildActivitySnapshot {
    pub rows: Arc<[ChatLine]>,
    pub started_ms: Option<u64>,
    pub ended_ms: Option<u64>,
    pub conclusion: Option<String>,
}

pub(super) fn visible_runs(
    cache: &CachedSessionWindowIndex,
    statuses: &[QuestionTurnStatus],
) -> HashMap<String, ChildActivitySnapshot> {
    let Some(meta) = cache.router_meta.as_ref() else {
        return HashMap::new();
    };
    let mut runs = HashMap::new();
    for status in statuses {
        let Some(id) = status.work_id.as_ref() else {
            continue;
        };
        let origin = status.origin_key.strip_prefix("msg:");
        let dispatch = meta
            .dispatch_requests
            .values()
            .filter(|d| {
                &d.worker_id == id
                    && origin.is_none_or(|o| {
                        d.origin_message_id.as_deref() == Some(o)
                    })
            })
            .max_by_key(|d| d.created_at_ms);
        let work = cache.child_works.iter().find(|w| &w.work_id == id);
        let revision = work.and_then(|w| w.contract_revision);
        let result = meta
            .question_results
            .iter()
            .filter(|r| {
                &r.worker_id == id
                    && r.delivered_to_chat
                    && !r.is_error
                    && !r.legacy_fallback
                    && r.missing_items.is_empty()
                    && origin.is_some()
                    && r.origin_message_id.as_deref() == origin
                    && revision.is_none_or(|v| r.contract_revision == v)
                    && dispatch.is_none_or(|d| {
                        r.receipt_id
                            .as_ref()
                            .is_none_or(|receipt| receipt == &d.receipt_id)
                    })
            })
            .max_by_key(|r| r.updated_at_ms);
        let started_ms = dispatch.map(|d| d.created_at_ms).filter(|&ms| ms > 0);
        let ended_ms = match status.phase {
            QuestionTurnPhase::Completed
            | QuestionTurnPhase::Failed
            | QuestionTurnPhase::Stopped => result
                .map(|r| r.updated_at_ms)
                .or_else(|| work.map(|w| w.updated_at))
                .filter(|&end| started_ms.is_some_and(|start| end >= start)),
            _ => None,
        };
        let conclusion = result
            .filter(|_| status.phase == QuestionTurnPhase::Completed)
            .and_then(|r| {
                let clean =
                    crate::handle::work_events::sanitize_user_facing_text(
                        &r.body,
                    );
                let line = clean.lines().map(str::trim).find(|l| {
                    !l.is_empty()
                        && !l.starts_with(['#', '|', '{', '[', '`'])
                        && !l.contains("://")
                })?;
                Some(line.trim_matches('*').chars().take(120).collect())
            });
        let rows = cache
            .child_lines
            .iter()
            .find(|c| &c.child_id == id)
            .map_or_default(|c| Arc::clone(&c.activity));
        runs.insert(
            id.clone(),
            ChildActivitySnapshot {
                rows,
                started_ms,
                ended_ms,
                conclusion,
            },
        );
    }
    runs
}

pub(super) fn tool_rows(lines: &[ChatLine]) -> Arc<[ChatLine]> {
    let mut web = HashSet::new();
    lines
        .iter()
        .filter_map(|row| match row {
            ChatLine::ToolCall {
                name,
                call_id,
                running,
                target,
            } => {
                if matches!(name.as_str(), "web_search" | "web_fetch") {
                    web.insert(call_id);
                }
                Some(ChatLine::ToolCall {
                    name: name.clone(),
                    call_id: call_id.clone(),
                    running: *running,
                    target: if matches!(
                        name.as_str(),
                        "read_file" | "write_file" | "edit_file"
                    ) {
                        target.clone()
                    } else {
                        String::new()
                    },
                })
            }
            ChatLine::ToolResult {
                call_id,
                text,
                is_error,
            } => Some(ChatLine::ToolResult {
                call_id: call_id.clone(),
                is_error: *is_error,
                text: if text == "chat.status_waiting_for_user" {
                    text.clone()
                } else if !is_error && web.contains(call_id) {
                    web_metadata(text)
                } else {
                    String::new()
                },
            }),
            _ => None,
        })
        .collect()
}

// Drop fetched bodies, snippets and provider notices before caching.
fn web_metadata(text: &str) -> String {
    let Ok(serde_json::Value::Object(mut data)) = serde_json::from_str(text)
    else {
        return String::new();
    };
    data.retain(|key, value| match key.as_str() {
        "status" | "title" | "final_url" => value.is_string(),
        "results" => {
            if let Some(items) = value.as_array_mut() {
                items.retain_mut(|item| {
                    let Some(fields) = item.as_object_mut() else {
                        return false;
                    };
                    fields.retain(|k, v| {
                        matches!(k.as_str(), "url" | "title") && v.is_string()
                    });
                    fields.contains_key("url")
                });
                true
            } else {
                false
            }
        }
        _ => false,
    });
    serde_json::Value::Object(data).to_string()
}

#[test]
fn worker_activity_excludes_private_content() {
    let rows=tool_rows(&[
        ChatLine::ToolCall{name:"web_search".into(),call_id:"a".into(),running:false,target:"private".into()},
        ChatLine::ToolResult{call_id:"a".into(),text:r#"{"status":"parsed","results":[{"url":"https://example.org","title":"Guide","snippet":"private"}]}"#.into(),is_error:false},
        ChatLine::ToolResult{call_id:"b".into(),text:"private".into(),is_error:false},
    ]);
    let rendered = format!("{rows:?}");
    assert!(rendered.contains("Guide") && !rendered.contains("private"));
}
