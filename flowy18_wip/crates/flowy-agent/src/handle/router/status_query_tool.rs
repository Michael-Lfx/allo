//! Router `query_work_status` tool and child-Work JSON serialization.

use std::collections::BTreeMap;
use std::sync::{Arc, Weak};

use flowy_agent_core::{
    FactStatus, ObjectVerifyState, OutboundContextScope, PendingCard,
    TrackedObjectKind,
    tools::ToolDefinition,
    types::{ToolCallArgs, ToolExecutionResult, ToolRunContext},
};
use serde_json::{Value, json};

use super::ChildWorkSummary;
use super::artifact_read::{
    RestrictedReadInput, WorkStatusResult, deliverable_metadata_json,
    handle_restricted_artifact_read,
};
use super::dispatch_planner::arg_opt_str;
use super::ownership_guard::verify_child_ownership;
use super::space_state;
use crate::handle::{AgentRuntime, WorkspaceTargetCandidate, lock};

pub(super) fn query_work_status_tool(
    harness: Weak<AgentRuntime>,
    router_id: String,
    is_announcement: bool,
    turn_scope: OutboundContextScope,
) -> Arc<ToolDefinition> {
    // Keep the tool JSON Schema 100% byte-identical between normal and
    // `[WorkEventBatch]` announcement turns so L0 KV cache Breakpoint #1 never
    // busts; announcement-turn full-text/artifact reads remain physically
    // blocked below with `ARTIFACT_READ_DISALLOWED`.
    let schema = json!({
        "type": "object",
        "properties": {
            "work_id": { "type": "string", "description": "Optional specific child task ID to inspect or read from." },
            "artifact_id": { "type": "string", "description": "Optional specific committed deliverable artifact ID from this conversation to inspect or display." },
            "include_full_text": { "type": "boolean", "description": "When true on a user turn, host validates deliverable ownership/integrity and projects small readable text directly to chat (or preview cards for multiple/large/binary files). Tool returns metadata/status only." }
        }
    });
    Arc::new(ToolDefinition::new(
        "query_work_status",
        "Read authoritative host status of child Works (state, verification, deliverables, records, pending approvals/cards, and stop handoffs). `automations` lists this conversation's scheduled automations as saved by the host, each with `next_run_local` and its `last_run`.",
        schema,
        move |args: ToolCallArgs, ctx: ToolRunContext| {
            let harness = Weak::clone(&harness);
            let router_id = router_id.clone();
            let turn_scope = turn_scope.clone();
            Box::pin(async move {
                let Some(harness) = harness.upgrade() else {
                    return ToolExecutionResult::error(
                        "HOST_UNAVAILABLE",
                        "agent host is shutting down",
                    );
                };
                let filter_work_id = arg_opt_str(&args.arguments, "work_id");
                let include_full_text = args
                    .arguments
                    .get("include_full_text")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                let req_artifact_id =
                    arg_opt_str(&args.arguments, "artifact_id");
                let read_request_id =
                    arg_opt_str(&args.arguments, "read_request_id");
                if is_announcement
                    && (include_full_text
                        || req_artifact_id.is_some()
                        || read_request_id.is_some())
                {
                    return ToolExecutionResult::error(
                        "ARTIFACT_READ_DISALLOWED",
                        "full-text deliverable reading is only allowed during user-initiated turns",
                    );
                }
                let caller_submission_id = ctx.submission_id.clone();
                let h = Arc::clone(&harness);
                let rid = router_id.clone();
                let res = tokio::task::spawn_blocking(
                    move || -> WorkStatusResult {
                        let engine =
                            lock(&h.engine).clone().ok_or_else(|| {
                                (
                                    "HOST_UNAVAILABLE",
                                    "engine unavailable".to_owned(),
                                )
                            })?;
                        if let Some(work_id) = filter_work_id.as_deref() {
                            verify_child_ownership(&engine, &rid, work_id)
                                .map_err(|code| {
                                    (
                                        code,
                                        format!(
                                            "cannot query work `{work_id}`: {code}"
                                        ),
                                    )
                                })?;
                            let in_scope = engine
                                .session(work_id)
                                .is_some_and(|rec| {
                                    space_state::session_record_matches_scope(
                                        &rec,
                                        &turn_scope,
                                    )
                                });
                            if !in_scope {
                                return Err((
                                    "WORK_SCOPE_DENIED",
                                    format!(
                                        "cannot query work `{work_id}`: WORK_SCOPE_DENIED"
                                    ),
                                ));
                            }
                        }
                        let mut works = h.child_works(&rid);
                        works.retain(|w| {
                            space_state::child_work_matches_scope(
                                w,
                                &turn_scope,
                            )
                        });
                        let store = h.state.artifact_store.get();
                        let read_outcome = if !is_announcement
                            && (include_full_text || req_artifact_id.is_some())
                        {
                            let caller_sub = caller_submission_id
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty());
                            let origin_message_id = caller_sub.and_then(|sub| {
                                engine.origin_message_id_for_submission(
                                    &rid, sub,
                                )
                            });
                            let req_key = caller_sub
                                .or(origin_message_id.as_deref())
                                .unwrap_or("read")
                                .to_owned();
                            Some(handle_restricted_artifact_read(
                                &h,
                                &engine,
                                RestrictedReadInput {
                                    router_id: &rid,
                                    filter_work_id: filter_work_id.as_deref(),
                                    req_artifact_id: req_artifact_id.as_deref(),
                                    req_key: &req_key,
                                    origin_message_id,
                                    works: &works,
                                    turn_scope: &turn_scope,
                                },
                            )?)
                        } else {
                            None
                        };
                        let filtered: Vec<Value> = works
                            .into_iter()
                            .filter(|w| {
                                filter_work_id
                                    .as_deref()
                                    .is_none_or(|id| w.work_id == id)
                            })
                            .map(|w| {
                                let cands: Vec<WorkspaceTargetCandidate> =
                                    engine
                                        .session(&w.work_id)
                                        .map_or_default(|rec| {
                                            rec.target_candidates
                                                .values()
                                                .cloned()
                                                .collect()
                                        });
                                let meta = deliverable_metadata_json(
                                    store,
                                    &w.delivered_artifact_ids,
                                    w.contract_revision,
                                );
                                let mut obj = child_work_to_json(w, &cands);
                                if let Some(map) = obj.as_object_mut() {
                                    map.insert(
                                        "delivered_artifacts".to_owned(),
                                        Value::Array(meta),
                                    );
                                }
                                obj
                            })
                            .collect();
                        let router_rec = engine.session(&rid);
                        let router_matches_scope = router_rec
                            .as_ref()
                            .is_some_and(|rec| {
                                space_state::session_record_matches_scope(
                                    rec,
                                    &turn_scope,
                                )
                            });
                        let automations = if matches!(
                            turn_scope,
                            OutboundContextScope::UnknownFailClosed
                        ) {
                            Vec::new()
                        } else {
                            h.conversation_automations(&rid)
                                .into_iter()
                                .filter(|item| {
                                    let run_worker = item
                                        .get("last_run")
                                        .and_then(Value::as_object)
                                        .and_then(|run| {
                                            run.get("work_id")
                                                .and_then(Value::as_str)
                                                .map(str::to_owned)
                                                .or_else(|| {
                                                    let run_id = run
                                                        .get("id")
                                                        .and_then(Value::as_str)?;
                                                    let req_key = format!(
                                                        "automation-run-{run_id}"
                                                    );
                                                    router_rec
                                                        .as_ref()?
                                                        .dispatch_requests
                                                        .get(&req_key)
                                                        .map(|d| {
                                                            d.worker_id.clone()
                                                        })
                                                })
                                        });
                                    match run_worker {
                                        Some(worker_id) => engine
                                            .session(&worker_id)
                                            .is_some_and(|w| {
                                                space_state::session_record_matches_scope(
                                                    &w,
                                                    &turn_scope,
                                                )
                                            }),
                                        None => router_matches_scope,
                                    }
                                })
                                .collect()
                        };
                        let mut root_obj = serde_json::Map::new();
                        root_obj.insert(
                            "root_session_id".to_owned(),
                            json!(rid),
                        );
                        root_obj.insert("works".to_owned(), Value::Array(filtered));
                        root_obj.insert(
                            "automations".to_owned(),
                            Value::Array(automations),
                        );
                        if let Some(extra) =
                            read_outcome.and_then(|v| v.as_object().cloned())
                        {
                            for (k, v) in extra {
                                root_obj.insert(k, v);
                            }
                        }
                        Ok(Value::Object(root_obj))
                    },
                )
                .await;
                match res {
                    Ok(Ok(val)) => ToolExecutionResult::success_value(val),
                    Ok(Err((code, msg))) => {
                        ToolExecutionResult::error(code, msg)
                    }
                    Err(err) => ToolExecutionResult::error(
                        "INTERNAL_ERROR",
                        err.to_string(),
                    ),
                }
            })
        },
    ))
}

fn child_work_to_json(
    summary: ChildWorkSummary,
    target_candidates: &[WorkspaceTargetCandidate],
) -> Value {
    let objects: Vec<Value> = summary
        .objects
        .iter()
        .map(|obj| {
            let confirmed: BTreeMap<&str, &str> = obj
                .overrides
                .iter()
                .filter(|(_, e)| e.status == FactStatus::Confirmed)
                .map(|(k, e)| (k.as_str(), e.value.as_str()))
                .collect();
            let pending_proposals: BTreeMap<&str, &str> = obj
                .overrides
                .iter()
                .filter(|(_, e)| e.status == FactStatus::PendingProposal)
                .map(|(k, e)| (k.as_str(), e.value.as_str()))
                .collect();
            let verify_state = match &obj.verify_state {
                ObjectVerifyState::Unverified => "unverified".to_owned(),
                ObjectVerifyState::Passed {
                    report_id,
                    revision,
                } => format!("passed(rev={revision},report={report_id})"),
                ObjectVerifyState::Failed { report_id } => {
                    format!("failed(report={report_id})")
                }
                ObjectVerifyState::Overridden { report_id } => {
                    format!("overridden(report={report_id})")
                }
            };
            json!({
                "object_id": obj.object_id,
                "kind": match obj.kind {
                    TrackedObjectKind::Deliverable => "deliverable",
                    TrackedObjectKind::Record => "record",
                },
                "label": obj.display_label(),
                "filename": obj.filename,
                "extension": obj.extension,
                "anchor_summary": obj.anchor_summary,
                "verify_state": verify_state,
                "confirmed_facts": confirmed,
                "pending_proposals": pending_proposals,
            })
        })
        .collect();
    let pending_cards: Vec<Value> = summary
        .pending_cards
        .iter()
        .map(|card| match card {
            PendingCard::ToolApproval {
                card_id,
                tool_name,
                target_summary,
                risk_reason,
                ..
            } => json!({
                "kind": "tool_approval",
                "card_id": card_id,
                "tool_name": tool_name,
                "target_summary": target_summary,
                "risk_reason": risk_reason,
            }),
            PendingCard::Disambiguation {
                card_id,
                prompt,
                options,
                ..
            } => json!({
                "kind": "disambiguation",
                "card_id": card_id,
                "prompt": prompt,
                "option_count": options.len(),
            }),
            PendingCard::ScopeConfirm {
                card_id,
                ticket_id,
                tool_name,
                summary,
                targets,
                ..
            } => json!({
                "kind": "scope_confirm",
                "card_id": card_id,
                "ticket_id": ticket_id,
                "tool_name": tool_name,
                "summary": summary,
                "target_count": targets.len(),
            }),
        })
        .collect();
    let cand_json: Vec<Value> = target_candidates
        .iter()
        .map(|c| {
            json!({
                "object_id": c.candidate_id,
                "rel_path": c.rel_path,
                "sha256_prefix": &c.sha256[..c.sha256.len().min(12)],
            })
        })
        .collect();
    json!({
        "work_id": summary.work_id,
        "title": summary.title,
        "access_mode": summary.access_mode,
        "state": summary.state.as_str(),
        "contract_revision": summary.contract_revision,
        "heartbeat": summary.heartbeat,
        "delivered_artifact_ids": summary.delivered_artifact_ids,
        "missing_items": summary.missing_items,
        "pending_cards": pending_cards,
        "objects": objects,
        "target_candidates": cand_json,
        "last_stop_handoff": summary.last_stop_handoff,
    })
}
