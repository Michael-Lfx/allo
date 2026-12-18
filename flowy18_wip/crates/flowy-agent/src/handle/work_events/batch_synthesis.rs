//! Stage-synthesis eligibility predicates and authoritative `[WorkEventBatch]` formatting.

use std::fmt::Write as _;

use flowy_agent_core::{
    Engine, OutboundContextScope, QuestionResultRecord, SessionRecord,
    TurnState,
};

use crate::handle::router::space_state;
use crate::handle::{AgentRuntime, lock};

use super::deliverable_verification::origin_resolves_to_visible_user_turn;
use super::inbox::{WorkEvent, WorkEventKind};

/// Count non-terminal `(active_running, waiting_user)` sibling Workers so
/// both `[WorkEventBatch]` metadata and Router prompts stay consistent.
pub(in crate::handle) fn sibling_work_counts(
    works: &[crate::handle::router::ChildWorkSummary],
) -> (usize, usize) {
    use crate::handle::router::ChildWorkState;

    let mut active_running = 0_usize;
    let mut waiting_user = 0_usize;
    for work in works {
        if matches!(
            work.state,
            ChildWorkState::Running
                | ChildWorkState::Queued
                | ChildWorkState::Retrying
        ) {
            active_running += 1;
        }
        if work.state == ChildWorkState::AwaitingApproval
            || !work.pending_cards.is_empty()
        {
            waiting_user += 1;
        }
    }
    (active_running, waiting_user)
}

/// Returns `true` when settled `[WorkEventBatch]` events warrant invoking
/// structured stage-synthesis guidance rather than a single clean relay.
pub(super) fn result_for_event<'a>(
    router: &'a SessionRecord,
    event: &WorkEvent,
) -> Option<&'a QuestionResultRecord> {
    router.question_results.iter().find(|saved| {
        saved.worker_id == event.worker_id
            && event
                .contract_revision
                .is_none_or(|revision| saved.contract_revision == revision)
            && event.result_key.as_ref().map_or_else(
                || saved.submission_id == event.submission_id,
                |key| saved.result_key == *key,
            )
    })
}

pub(super) fn is_host_closed_terminal_error(
    rec: &QuestionResultRecord,
) -> bool {
    rec.is_error
        && matches!(
            rec.body.trim(),
            "chat.result_missing_deliverable" | "chat.error_turn_limit_reached"
        )
}

pub(in crate::handle) fn worker_needs_optional_summary(
    engine: &Engine,
    router_id: &str,
    _worker_id: &str,
    origin_message_id: Option<&str>,
    kind: WorkEventKind,
    record: Option<&QuestionResultRecord>,
) -> bool {
    let Some(router_rec) = engine.session(router_id) else {
        return false;
    };
    if record.is_some_and(|rec| {
        !rec.legacy_fallback
            && !origin_resolves_to_visible_user_turn(
                &router_rec,
                rec.origin_message_id.as_deref(),
            )
    }) {
        return false;
    }
    let Some(origin) = origin_message_id
        .filter(|o| origin_resolves_to_visible_user_turn(&router_rec, Some(o)))
    else {
        return false;
    };
    if record.is_some_and(|rec| {
        !rec.is_error
            && rec.body.trim().is_empty()
            && !rec.artifact_ids.is_empty()
    }) {
        return true;
    }
    let children = engine.child_sessions(router_id);
    let matching_workers = children
        .iter()
        .filter(|child| {
            let child_origin = router_rec
                .dispatch_requests
                .values()
                .find(|d| d.worker_id == child.id)
                .and_then(|d| d.origin_message_id.clone())
                .or_else(|| {
                    crate::handle::attention::default_origin_message_id(child)
                });
            child_origin.as_deref() == Some(origin)
                && child.status != TurnState::Stopped
        })
        .count();
    let matching_results = router_rec
        .question_results
        .iter()
        .filter(|q| {
            !q.legacy_fallback && q.origin_message_id.as_deref() == Some(origin)
        })
        .count();
    if matching_workers >= 2 || matching_results >= 2 {
        return true;
    }
    kind == WorkEventKind::Failed
        && record.is_none_or(|r| !is_host_closed_terminal_error(r))
}

pub(super) fn event_has_visible_origin(
    router: &SessionRecord,
    event: &WorkEvent,
) -> bool {
    let origin = match result_for_event(router, event) {
        Some(record) if record.legacy_fallback => return false,
        Some(record) => record.origin_message_id.as_deref(),
        None => event.origin_message_id.as_deref(),
    };
    origin_resolves_to_visible_user_turn(router, origin)
}

pub(in crate::handle) fn batch_needs_stage_synthesis(
    works: &[crate::handle::router::ChildWorkSummary],
    router_rec: Option<&SessionRecord>,
    events: &[WorkEvent],
) -> bool {
    let deliverable_event = |event: &WorkEvent| -> bool {
        let Some(router) = router_rec else {
            return true;
        };
        event_has_visible_origin(router, event)
    };
    if events.iter().any(|event| {
        deliverable_event(event)
            && event.kind == WorkEventKind::Failed
            && router_rec
                .and_then(|router| result_for_event(router, event))
                .is_none_or(|r| !is_host_closed_terminal_error(r))
    }) {
        return true;
    }
    let mut origin_counts: std::collections::HashMap<&str, usize> =
        std::collections::HashMap::new();
    for event in events {
        if !deliverable_event(event) {
            continue;
        }
        let rec_opt =
            router_rec.and_then(|router| result_for_event(router, event));
        if let Some(rec) = rec_opt
            && rec.body.trim().is_empty()
            && !rec.artifact_ids.is_empty()
        {
            return true;
        }
        let origin_opt = event
            .origin_message_id
            .as_deref()
            .or_else(|| rec_opt.and_then(|r| r.origin_message_id.as_deref()))
            .filter(|origin| {
                router_rec.is_none_or(|router| {
                    origin_resolves_to_visible_user_turn(router, Some(origin))
                })
            });
        if let Some(origin) = origin_opt {
            let count = origin_counts.entry(origin).or_insert(0);
            *count += 1;
            if *count >= 2 {
                return true;
            }
            if let Some(router) = router_rec {
                let dispatches_for_origin = router
                    .dispatch_requests
                    .values()
                    .filter(|d| d.origin_message_id.as_deref() == Some(origin))
                    .filter(|d| {
                        works
                            .iter()
                            .find(|w| w.work_id == d.worker_id)
                            .is_none_or(|w| {
                                w.state
                                    != crate::handle::router::ChildWorkState::Stopped
                            })
                    })
                    .count();
                let results_for_origin = router
                    .question_results
                    .iter()
                    .filter(|r| {
                        !r.legacy_fallback
                            && r.origin_message_id.as_deref() == Some(origin)
                    })
                    .count();
                if dispatches_for_origin >= 2 || results_for_origin >= 2 {
                    return true;
                }
            }
        }
    }
    false
}

/// Format `[WorkEventBatch]` ONLY after re-reading each Worker's authoritative
/// current state and `contract_revision`, ensuring delayed older-revision
/// events can never overwrite or misrepresent a newer revision.
pub(super) fn format_work_event_batch(
    harness: &AgentRuntime,
    router_id: &str,
    events: &[WorkEvent],
    turn_scope: &OutboundContextScope,
) -> String {
    let mut works = harness.child_works(router_id);
    works.retain(|w| space_state::child_work_matches_scope(w, turn_scope));
    let router_rec = lock(&harness.engine)
        .clone()
        .and_then(|engine| engine.session(router_id));
    let complex =
        batch_needs_stage_synthesis(&works, router_rec.as_ref(), events);
    let mut out = String::from("[WorkEventBatch]\n");
    for event in events {
        let current = works.iter().find(|w| w.work_id == event.worker_id);
        let committed_rec = router_rec
            .as_ref()
            .and_then(|router| result_for_event(router, event));
        let sources_count = committed_rec.map_or(0, |qr| qr.sources.len());
        let timestamp_hint = committed_rec
            .and_then(|qr| qr.data_timestamp.as_deref())
            .unwrap_or("-");
        let has_result = committed_rec.is_some_and(|qr| {
            !qr.body.trim().is_empty() || !qr.artifact_ids.is_empty()
        });
        match current {
            Some(work) => {
                let stale = matches!(
                    (event.contract_revision, work.contract_revision),
                    (Some(ev_rev), Some(cur_rev)) if ev_rev < cur_rev
                );
                let rev_note = match (
                    event.contract_revision,
                    work.contract_revision,
                ) {
                    (Some(ev_rev), Some(cur_rev)) if ev_rev < cur_rev => {
                        format!(
                            "stale_event_superseded(event_rev=v{ev_rev},current_rev=v{cur_rev})"
                        )
                    }
                    (_, Some(cur_rev)) => format!("rev=v{cur_rev}"),
                    (Some(ev_rev), None) => format!("rev=v{ev_rev}"),
                    (None, None) => "rev=-".to_owned(),
                };
                let succeeded = lock(&harness.engine)
                    .as_ref()
                    .and_then(|engine| engine.session(&work.work_id))
                    .map_or_default(|record| {
                        super::goal_belief::succeeded_tool_names(
                            &record.messages,
                        )
                        .join(",")
                    });
                let _ = writeln!(
                    out,
                    "- work_id={} event={} authoritative_state={} {} delivered={} missing=[{}] pending_cards={} stale={} result_committed={} sources={} timestamp={} succeeded=[{succeeded}]",
                    work.work_id,
                    event.kind.as_str(),
                    work.state.as_str(),
                    rev_note,
                    work.delivered_artifact_ids.len(),
                    work.missing_items.join(","),
                    work.pending_cards.len(),
                    stale,
                    has_result,
                    sources_count,
                    timestamp_hint,
                );
            }
            None => {
                let _ = writeln!(
                    out,
                    "- work_id={} event={} authoritative_state=removed result_committed={} sources={} timestamp={}",
                    event.worker_id,
                    event.kind.as_str(),
                    has_result,
                    sources_count,
                    timestamp_hint,
                );
            }
        }
    }
    // Only the evidence for this batch enters the Router prompt.
    let per_result_chars = (12_000 / events.len().max(1)).min(4_000);
    for event in events {
        // Evidence is emitted only for an authoritative Worker still present
        // in the already scope-filtered snapshot for this batch.
        let Some(work) =
            works.iter().find(|work| work.work_id == event.worker_id)
        else {
            continue;
        };
        let stale = matches!(
            (event.contract_revision, work.contract_revision),
            (Some(event_rev), Some(work_rev)) if event_rev < work_rev
        );
        if !stale
            && let Some(rec) = router_rec
                .as_ref()
                .and_then(|router| result_for_event(router, event))
        {
            let cand_json: Vec<serde_json::Value> = lock(&harness.engine)
                .as_ref()
                .and_then(|eng| eng.session(&event.worker_id))
                .map_or_default(|w| {
                    w.target_candidates
                        .values()
                        .map(|c| {
                            serde_json::json!({
                                "object_id": c.candidate_id,
                                "rel_path": c.rel_path,
                            })
                        })
                        .collect()
                });
            let evidence = serde_json::json!({
                "work_id": rec.worker_id,
                "body": evidence_body(harness, rec, per_result_chars),
                "sources": rec.sources,
                "data_timestamp": rec.data_timestamp,
                "missing_items": rec.missing_items,
                "artifact_ids": rec.artifact_ids,
                "target_candidates": cand_json,
            });
            let _ = writeln!(out, "result_evidence={evidence}");
        }
    }
    let (active_running, waiting_user) = sibling_work_counts(&works);
    let _ = writeln!(
        out,
        "[SiblingWorks active_running={active_running} waiting_user={waiting_user}]"
    );
    let _ = writeln!(out, "[SynthesisMode complex={complex}]");
    out
}

fn evidence_body(
    harness: &AgentRuntime,
    rec: &QuestionResultRecord,
    limit: usize,
) -> String {
    let raw = if rec.is_error {
        lock(&harness.engine).as_ref().map_or_else(
            || rec.body.clone(),
            |engine| {
                super::result_settlement::worker_failure_evidence(
                    engine,
                    &rec.worker_id,
                    rec.submission_id.as_deref(),
                    flowy_creation_tools::production_generation(
                        &harness.state.root,
                    ),
                )
            },
        )
    } else {
        rec.body.clone()
    };
    raw.chars().take(limit).collect()
}
