//! Multi-step open-goal continuation wakeups and read-only file disambiguation parking.

use std::fmt::Write as _;
use std::sync::Arc;

use flowy_agent_core::{
    Engine, GoalPhase, GoalStep, MessageSource, PendingCard, Role,
    SessionRecord,
};

use crate::handle::observer::persist_index;
use crate::handle::{
    AgentRuntime, ChatLine, HostState, ResumedSubmission, lock, now_ms,
};

use super::deliverable_verification::{
    is_result_deliverable_to_chat, is_visible_user_prompt,
};
use super::inbox::{WorkEvent, WorkEventKind};

struct ArmedContinuation {
    origin_message_id: String,
    work_id: String,
    previous_through: Option<String>,
    prompt: String,
}

fn later_user_message(record: &SessionRecord, origin_message_id: &str) -> bool {
    let Some(pos) = record
        .messages
        .iter()
        .position(|message| message.id == origin_message_id)
    else {
        return false;
    };
    record.messages[pos + 1..].iter().any(|message| {
        message.role == Role::User && message.source == MessageSource::User
    })
}

fn settled_failure_sig(
    state: crate::handle::router::ChildWorkState,
    missing: &[String],
) -> Option<String> {
    use crate::handle::router::ChildWorkState;

    match state {
        ChildWorkState::Completed | ChildWorkState::Delivered => {
            Some(String::new())
        }
        ChildWorkState::Stopped => Some("stopped".to_owned()),
        ChildWorkState::Failed | ChildWorkState::Partial => {
            let missing: String = missing.join(",").chars().take(180).collect();
            Some(format!("{}:{missing}", state.as_str()))
        }
        _ => None,
    }
}

fn refresh_goal_step(
    step: &mut GoalStep,
    works: &[crate::handle::router::ChildWorkSummary],
    settled_results: &[(String, String)],
) -> bool {
    let sig = works
        .iter()
        .find(|work| work.work_id == step.work_id)
        .and_then(|work| settled_failure_sig(work.state, &work.missing_items))
        .or_else(|| {
            settled_results
                .iter()
                .rev()
                .find(|(worker_id, _)| worker_id == &step.work_id)
                .map(|(_, sig)| sig.clone())
        });
    let Some(sig) = sig else {
        return false;
    };
    if step.failure_sig.as_deref() == Some(sig.as_str()) {
        return false;
    }
    step.failure_sig = Some(sig);
    true
}

fn clip_chars(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

fn format_goal_continuation(
    record: &SessionRecord,
    goal: &flowy_agent_core::OpenGoal,
) -> String {
    let mut out = String::from(
        "[GoalContinuation]\nThe user's request is still open. Dispatch the next background step that advances it. Reuse constraints the user already gave; do not ask them to restate those constraints. Do not repeat a brief listed below. Set completes_request to false when the step is still only a prerequisite, and true only when that step finishes the request. If the request is already met, impossible, or you cannot proceed, say in one sentence where it stopped and do not dispatch.\n\nRequest:\n",
    );
    out.push_str(&clip_chars(&goal.objective, 1_200));
    out.push_str("\n\nSteps already dispatched:\n");
    for (index, step) in goal.steps.iter().enumerate() {
        let outcome = match step.failure_sig.as_deref() {
            Some("") => "completed",
            Some("stopped") => "stopped",
            Some(sig) => sig,
            None => "running",
        };
        let evidence = record
            .question_results
            .iter()
            .rev()
            .find(|result| result.worker_id == step.work_id)
            .map_or_default(|result| clip_chars(result.body.trim(), 240));
        let _ = writeln!(
            out,
            "{}. brief: {}\n   outcome: {outcome}\n   evidence: {evidence}",
            index + 1,
            clip_chars(&step.brief_preview, 180),
        );
    }
    clip_chars(&out, 3_500)
}

/// True when `worker_id` is the latest step of an active goal that has not
/// yet woken a continuation turn.
pub(in crate::handle) fn worker_goal_needs_wake(
    engine: &Engine,
    router_id: &str,
    worker_id: &str,
) -> bool {
    engine.session(router_id).is_some_and(|record| {
        record.open_goals.iter().any(|goal| {
            goal.phase == GoalPhase::Active
                && goal.steps.last().is_some_and(|step| {
                    step.work_id == worker_id
                        && goal.continued_through_work_id.as_deref()
                            != Some(worker_id)
                })
        })
    })
}

pub(super) fn schedule_goal_continuation(
    harness: &Arc<AgentRuntime>,
    router_id: &str,
) {
    if lock(&harness.state.router_inboxes)
        .get(router_id)
        .is_some_and(|inbox| {
            inbox.announcement_in_flight || !inbox.events.is_empty()
        })
        || harness.is_session_busy_or_active(router_id)
        || harness.is_blocking_waiting_for_user(router_id)
    {
        return;
    }
    let Some(engine) = lock(&harness.engine).clone() else {
        return;
    };
    let works = harness.child_works(router_id);
    let mut armed: Option<ArmedContinuation> = None;
    let saved = engine.update_open_goals(router_id, |record| {
        armed = None;
        let settled_results: Vec<(String, String)> = record
            .question_results
            .iter()
            .map(|result| {
                let sig = if result.is_error {
                    format!("failed:{}", clip_chars(result.body.trim(), 120))
                } else if result.missing_items.is_empty() {
                    String::new()
                } else {
                    format!(
                        "partial:{}",
                        clip_chars(&result.missing_items.join(","), 180)
                    )
                };
                (result.worker_id.clone(), sig)
            })
            .collect();
        let mut changed = false;
        for goal in &mut record.open_goals {
            for step in &mut goal.steps {
                changed |= refresh_goal_step(step, &works, &settled_results);
            }
        }
        for index in 0..record.open_goals.len() {
            if record.open_goals[index].phase != GoalPhase::Active {
                continue;
            }
            let origin = record.open_goals[index].origin_message_id.clone();
            let stopped = record.open_goals[index]
                .steps
                .iter()
                .any(|step| step.failure_sig.as_deref() == Some("stopped"));
            if later_user_message(record, &origin) || stopped {
                record.open_goals[index].phase = GoalPhase::Done;
                changed = true;
                continue;
            }
            let settled = !record.open_goals[index].steps.is_empty()
                && record.open_goals[index]
                    .steps
                    .iter()
                    .all(|step| step.failure_sig.is_some());
            if !settled || armed.is_some() {
                continue;
            }
            let latest = record.open_goals[index]
                .steps
                .last()
                .map_or_default(|step| step.work_id.clone());
            if latest.is_empty()
                || record.open_goals[index]
                    .continued_through_work_id
                    .as_deref()
                    == Some(latest.as_str())
            {
                continue;
            }
            let previous_through =
                record.open_goals[index].continued_through_work_id.clone();
            let prompt =
                format_goal_continuation(record, &record.open_goals[index]);
            record.open_goals[index].continued_through_work_id =
                Some(latest.clone());
            armed = Some(ArmedContinuation {
                origin_message_id: origin,
                work_id: latest,
                previous_through,
                prompt,
            });
            changed = true;
        }
        changed
    });
    if !matches!(saved, Ok(true)) {
        return;
    }
    let Some(armed) = armed else {
        return;
    };
    let rollback_continuation =
        |origin: &str, work_id: &str, previous: Option<String>| {
            let _ = engine.update_open_goals(router_id, |record| {
                let Some(goal) = record
                    .open_goals
                    .iter_mut()
                    .find(|goal| goal.origin_message_id == origin)
                else {
                    return false;
                };
                if goal.continued_through_work_id.as_deref() != Some(work_id) {
                    return false;
                }
                goal.continued_through_work_id.clone_from(&previous);
                true
            });
        };
    let Some(router_record) = engine.session(router_id) else {
        rollback_continuation(
            &armed.origin_message_id,
            &armed.work_id,
            armed.previous_through.clone(),
        );
        return;
    };
    let Some(recovered_scope) =
        crate::handle::router::space_state::recover_card_resume_turn_scope(
            &harness.state.root,
            &router_record,
            Some(&armed.origin_message_id),
        )
        .ok()
        .flatten()
    else {
        rollback_continuation(
            &armed.origin_message_id,
            &armed.work_id,
            armed.previous_through.clone(),
        );
        return;
    };
    let mut bytes = [0_u8; 16];
    let submission = getrandom::fill(&mut bytes)
        .ok()
        .map(|()| u128::from_le_bytes(bytes));
    tracing::info!(
        target: "flowy.timeline",
        event = "goal_continuation_dispatched",
        root_session_id = %router_id,
        origin_message_id = %armed.origin_message_id,
        "dispatched goal continuation"
    );
    let res = harness.submit_message_targeted(
        Some(router_id),
        &armed.prompt,
        submission,
        None,
        None,
        Some(ResumedSubmission {
            skip_contract_evolve: true,
            model_prompt_override: Some(armed.prompt.clone()),
            display_text_override: Some(String::new()),
            skip_push_user_line: true,
            prompt_source: MessageSource::SystemEvent {
                event_kind: "goal_continuation".to_owned(),
            },
            is_router_announcement: false,
            bypass_busy_queue: true,
            origin_message_id: Some(armed.origin_message_id.clone()),
            turn_scope: Some(recovered_scope),
            ..ResumedSubmission::default()
        }),
    );
    if res.is_err() {
        rollback_continuation(
            &armed.origin_message_id,
            &armed.work_id,
            armed.previous_through.clone(),
        );
    }
}

pub(in crate::handle) fn try_park_readonly_disambiguation_for_worker(
    engine: &Engine,
    state: &HostState,
    router_id: &str,
    worker_id: &str,
    submission_id: Option<&str>,
    result_key: Option<&str>,
) -> bool {
    let Some(router) = engine.session(router_id) else {
        return false;
    };
    let Some(worker) = engine.session(worker_id) else {
        return false;
    };
    if worker.target_candidates.is_empty()
        || worker.scoped_target_lock.is_some()
    {
        return false;
    }
    let origin_id = submission_id
        .and_then(|sub| worker.submission_attributions.get(sub))
        .and_then(|entry| entry.origin_message_id.clone())
        .or_else(|| {
            let mut origins = worker
                .target_candidates
                .values()
                .filter_map(|candidate| candidate.origin_message_id.as_ref());
            let first = origins.next()?;
            origins.all(|origin| origin == first).then(|| first.clone())
        });
    if let Some(ref oid) = origin_id
        && (router.resolved_target_locks.contains_key(oid)
            || router.pending_cards.iter().any(|card| {
                router.card_origins.get(card.card_id()).map(String::as_str)
                    == Some(oid.as_str())
            }))
    {
        return false;
    }
    let Some(origin) = origin_id.as_deref() else {
        return false;
    };
    let Some(prompt_message) = router.messages.iter().find(|message| {
        is_visible_user_prompt(message)
            && (message.id == origin
                || router
                    .submission_attributions
                    .get(&message.id)
                    .and_then(|entry| entry.origin_message_id.as_deref())
                    == Some(origin))
    }) else {
        return false;
    };
    let prompt_text = prompt_message.text();
    if prompt_text.trim().is_empty()
        || !crate::handle::target_scope::prompt_has_edit_intent(&prompt_text)
    {
        return false;
    }
    let cands: Vec<_> = worker
        .target_candidates
        .values()
        .filter(|candidate| {
            candidate.origin_message_id.as_deref() == Some(origin)
        })
        .cloned()
        .collect();
    let Some((_basename, mut group)) =
        crate::handle::target_scope::find_ambiguous_candidate_group(
            &cands,
            Some(&prompt_text),
        )
    else {
        return false;
    };
    if let flowy_agent_core::SessionOrigin::Project {
        project_id: Some(ref pid),
    } = worker.origin
        && !pid.trim().is_empty()
    {
        for cand in &mut group {
            if cand.project_id.is_none() {
                cand.project_id = Some(pid.trim().to_owned());
            }
        }
    }
    let _ = engine.record_target_candidates(router_id, group.clone());
    let now = now_ms();
    let card_id = format!("choice-{now}-{}", crate::handle::next_stamp());
    let options = group
        .iter()
        .map(|c| flowy_agent_core::DisambiguationOption {
            object_id: c.candidate_id.clone(),
            label: c.rel_path.clone(),
            anchor_summary: c.rel_path.clone(),
            extension: std::path::Path::new(&c.rel_path)
                .extension()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_owned(),
        })
        .collect();
    let card = PendingCard::Disambiguation {
        card_id,
        created_at_ms: now,
        prompt: prompt_text,
        impact_boundary: "仅修改你选中的这 1 个文件，其他同名文件保持原样"
            .to_owned(),
        options,
        allow_multi: false,
        dispatch_receipt_id: None,
        submission: None,
    };
    if engine
        .park_pending_card_with_origin(router_id, card, None, origin_id)
        .is_err()
    {
        return false;
    }
    if let Some(key) = result_key
        && router.question_results.iter().any(|rec| {
            rec.result_key == key && is_result_deliverable_to_chat(&router, rec)
        })
    {
        let _ = engine.mark_question_results_delivered(
            router_id,
            &[key.to_owned()],
            false,
            None,
        );
    }
    if let Some(live) = lock(&state.live).get_mut(router_id) {
        live.status = crate::handle::TurnStatus::WaitingForUser;
        live.updated_at = now;
        let already_waiting = matches!(
            live.projection.lines.last(),
            Some(ChatLine::Status { text })
                if text == crate::handle::TurnStatus::WaitingForUser.key()
        );
        if !already_waiting {
            live.projection.lines.push(ChatLine::Status {
                text: crate::handle::TurnStatus::WaitingForUser.key().into(),
            });
        }
    }
    let _ = persist_index(state);
    state.push_update(crate::handle::AgentUpdate::Session {
        id: router_id.to_owned(),
    });
    state.push_update(crate::handle::AgentUpdate::Sessions);
    true
}

/// If a settled `ReadOnly` Worker discovered `>= 2` same-basename regular
/// workspace files for an originating user prompt expressing modification
/// intent, park a [`PendingCard::Disambiguation`] directly on the Router
/// anchored to `origin_message_id` (0 premature writes, skips unnecessary
/// `[WorkEventBatch]` LLM turn).
pub(super) fn park_readonly_file_disambiguations(
    harness: &Arc<AgentRuntime>,
    router_id: &str,
    drained: &mut Vec<WorkEvent>,
) {
    let Some(engine) = lock(&harness.engine).clone() else {
        return;
    };
    drained.retain(|event| {
        if event.kind != WorkEventKind::Completed {
            return true;
        }
        if event.contract_revision.is_some_and(|ev_ver| {
            engine
                .current_task_version(&event.worker_id)
                .is_some_and(|cur| ev_ver < cur)
        }) {
            return true;
        }
        !try_park_readonly_disambiguation_for_worker(
            &engine,
            &harness.state,
            router_id,
            &event.worker_id,
            event.submission_id.as_deref(),
            event.result_key.as_deref(),
        )
    });
}
