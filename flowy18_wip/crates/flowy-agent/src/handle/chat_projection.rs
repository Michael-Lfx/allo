//! Read-only UI chat history, child-card, and turn-status projection.
//!
//! Projects `LiveSessionState`, child Worker verification/artifact cards,
//! committed `QuestionResultRecord`s, and queued Router follow-ups into
//! `ChatHistory` rows and `QuestionTurnStatus` entries, plus shared batch
//! record projection helpers consumed by `board_snapshot`, `attention`,
//! `router`, `work`, and `work_events`.

use std::borrow::Cow;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::sync::Mutex;

use flowy_agent_core::{
    AcceptedMessage, QuestionResultRecord, SessionRecord, SessionRole,
    SessionTurnUsageIndex, SubmissionOutcome, TurnUsageRuntimeContext,
    types::Role,
};

use super::{
    AcceptedClaim, AgentHandle, ArtifactRecord, ArtifactStore, ChatHistory,
    ChatLine, ChatLineRole, ChildWorkState, ChildWorkSummary,
    QuestionTurnPhase, QuestionTurnStatus, TurnStatus, attention, lock,
    observer, work_events,
};

/// Old histories without IDs used ordered results. Identified replies must
/// never consume a sibling's pending call, including duplicate receipts.
pub(super) fn take_tool_name<T: AsRef<str>>(
    pending: &mut VecDeque<(T, T)>,
    id: &str,
) -> Option<T> {
    let index = if id.is_empty() {
        0
    } else {
        pending.iter().position(|(key, _)| key.as_ref() == id)?
    };
    pending.remove(index).map(|(_, name)| name)
}

impl AgentHandle {
    pub fn chat_history(&self) -> ChatHistory {
        let Some(active_id) = lock(&self.inner.state.active).clone() else {
            return ChatHistory::default();
        };
        let Some((mut rows, streaming, status, role)) =
            lock(&self.inner.state.live).get(&active_id).map(|session| {
                (
                    session.projection.visible_lines(),
                    session.projection.streaming_row(),
                    session.status.clone(),
                    session.role,
                )
            })
        else {
            return ChatHistory::default();
        };
        if role == SessionRole::Router {
            let stream_snapshot =
                streaming.and_then(|idx| rows.get(idx).cloned());
            let mut projected_result_rows =
                self.append_projected_question_results(&active_id, &mut rows);
            self.append_projected_child_cards(
                &active_id,
                &mut rows,
                &mut projected_result_rows,
            );
            let shifted_streaming = match (streaming, stream_snapshot.as_ref())
            {
                (Some(idx), Some(target)) => {
                    let floor = idx.min(rows.len());
                    rows[floor..]
                        .iter()
                        .rposition(|line| line == target)
                        .map(|rel| floor + rel)
                        .or(Some(idx))
                }
                _ => streaming,
            };
            let active_end = rows.len();
            self.append_pending_router_followups(&active_id, &mut rows);
            let pending_user_rows = rows.len() - active_end;
            let (roles, question_statuses) =
                self.classify_history_projection(&HistoryClassifyInput {
                    session_id: &active_id,
                    role,
                    rows: &rows,
                    streaming: shifted_streaming,
                    status: &status,
                    pending_user_rows,
                    projected_result_rows: &projected_result_rows,
                });
            return ChatHistory {
                pending_user_rows,
                rows,
                roles,
                question_statuses,
                streaming: shifted_streaming,
                status,
            };
        }
        let empty_results = BTreeSet::new();
        let (roles, question_statuses) =
            self.classify_history_projection(&HistoryClassifyInput {
                session_id: &active_id,
                role,
                rows: &rows,
                streaming,
                status: &status,
                pending_user_rows: 0,
                projected_result_rows: &empty_results,
            });
        ChatHistory {
            rows,
            roles,
            question_statuses,
            streaming,
            status,
            pending_user_rows: 0,
        }
    }

    /// Deterministically project host-saved per-question Worker conclusions
    /// under their originating Router user prompt (strictly before any later prompt),
    /// returning the final row indices in `rows` that belong to committed results.
    pub(super) fn append_projected_question_results(
        &self,
        router_id: &str,
        rows: &mut Vec<ChatLine>,
    ) -> BTreeSet<usize> {
        let Some(engine) = lock(&self.inner.engine).clone() else {
            return BTreeSet::new();
        };
        // Resolve the Worker and its commits in one engine snapshot, then
        // consult the live artifact store only after releasing the engine.
        let Some((results, supplements, origins)) =
            engine.with_sessions(|records| {
                let router = records.iter().find(|rec| rec.id == router_id)?;
                if router.question_results.is_empty() {
                    return None;
                }
                let supplements = question_supplements(router, |id| {
                    records.iter().find(|rec| rec.id == id)
                });
                Some((
                    router.question_results.clone(),
                    supplements,
                    attention::build_origin_turn_index(router),
                ))
            })
        else {
            return BTreeSet::new();
        };
        let artifacts = self
            .inner
            .state
            .artifact_store
            .get()
            .map(ArtifactLookup::Live);
        append_full_results(
            &projected_question_results(&results, &supplements, artifacts),
            &origins,
            rows,
        )
    }

    /// Deterministically project owned child Workers' `Verification` (tagged
    /// with `source_session_id`) and `Artifact` cards onto a parent Router
    /// timeline, deduplicated by report/artifact identity so refresh and
    /// restart render each card strictly once.
    fn append_projected_child_cards(
        &self,
        router_id: &str,
        rows: &mut Vec<ChatLine>,
        tracked_result_rows: &mut BTreeSet<usize>,
    ) {
        let Some(engine) = lock(&self.inner.engine).clone() else {
            return;
        };
        let child_ids = engine.child_session_ids(router_id);
        let router_record = engine.session(router_id);
        let has_qr_artifacts = router_record.as_ref().is_some_and(|rec| {
            rec.question_results.iter().any(|qr| {
                !qr.is_error
                    && !qr.legacy_fallback
                    && qr.delivered_to_chat
                    && !qr.artifact_ids.is_empty()
            })
        });
        if child_ids.is_empty() && !has_qr_artifacts {
            return;
        }

        #[derive(Clone, Copy)]
        enum CardSlot {
            Row(usize),
            Turn(usize, usize),
            Tail(usize),
        }

        let mut seen_artifacts: BTreeSet<String> = rows
            .iter()
            .filter_map(|line| match line {
                ChatLine::Artifact { artifact_id } => Some(artifact_id.clone()),
                _ => None,
            })
            .collect();
        let mut seen_reports: HashMap<String, CardSlot> = HashMap::new();
        for (idx, line) in rows.iter().enumerate() {
            if let ChatLine::Verification {
                report_id,
                artifact_path,
                ..
            } = line
            {
                let key = verification_dedup_key(report_id, artifact_path);
                seen_reports.insert(key, CardSlot::Row(idx));
            }
        }

        let live = lock(&self.inner.state.live);
        let user_positions: Vec<usize> = rows
            .iter()
            .enumerate()
            .filter_map(|(idx, line)| {
                matches!(line, ChatLine::User { .. }).then_some(idx)
            })
            .collect();
        let work_turns =
            Self::collect_work_dispatch_turns(rows, &user_positions);
        let origin_index = router_record
            .as_ref()
            .map(attention::build_origin_turn_index);
        let resolve_card_turn = |work_id: &str, receipt_id: Option<&str>| {
            if let Some(turn) = work_turns.resolve(work_id, receipt_id) {
                return Some(turn);
            }
            if let Some(receipt) = receipt_id
                && let Some(record) = router_record.as_ref()
                && let Some(origin) = record
                    .dispatch_requests
                    .values()
                    .find(|request| {
                        request.worker_id == work_id
                            && request.receipt_id == receipt
                    })
                    .and_then(|request| request.origin_message_id.as_deref())
            {
                return origin_index
                    .as_ref()?
                    .origin_to_turn
                    .get(origin)
                    .copied();
            }
            None
        };
        let mut turn_inserts: Vec<Vec<(ChatLine, bool)>> =
            vec![Vec::new(); user_positions.len()];
        let mut tail_inserts: Vec<(ChatLine, bool)> = Vec::new();
        let push_to_slot = |target_turn: Option<usize>,
                            card: ChatLine,
                            turn_inserts: &mut [Vec<(ChatLine, bool)>],
                            tail_inserts: &mut Vec<(ChatLine, bool)>|
         -> CardSlot {
            if let Some(turn) = target_turn {
                let pos = turn_inserts[turn].len();
                turn_inserts[turn].push((card, false));
                CardSlot::Turn(turn, pos)
            } else {
                let pos = tail_inserts.len();
                tail_inserts.push((card, false));
                CardSlot::Tail(pos)
            }
        };
        for child_id in &child_ids {
            let Some(child_live) = live.get(child_id) else {
                continue;
            };
            for line in &child_live.projection.lines {
                match line {
                    ChatLine::Verification {
                        report_id,
                        artifact_path,
                        artifact_hash,
                        ok,
                        issues,
                        semantic_hint,
                        override_used,
                        provenance_warnings,
                        ..
                    } => {
                        let key =
                            verification_dedup_key(report_id, artifact_path);
                        let receipt_id = child_live
                            .card_receipts
                            .get(&verification_receipt_key(
                                report_id,
                                artifact_path,
                            ))
                            .map(String::as_str);
                        let Some(target_turn) =
                            resolve_card_turn(child_id, receipt_id)
                                .filter(|&turn| turn < user_positions.len())
                        else {
                            continue;
                        };
                        let card = ChatLine::Verification {
                            report_id: report_id.clone(),
                            artifact_path: artifact_path.clone(),
                            artifact_hash: artifact_hash.clone(),
                            ok: *ok,
                            issues: issues.clone(),
                            semantic_hint: semantic_hint.clone(),
                            override_used: *override_used,
                            provenance_warnings: provenance_warnings.clone(),
                            source_session_id: Some(child_id.clone()),
                        };
                        match seen_reports.get(&key).copied() {
                            Some(CardSlot::Row(idx)) => rows[idx] = card,
                            Some(CardSlot::Turn(t, p)) => {
                                turn_inserts[t][p] = (card, false);
                            }
                            Some(CardSlot::Tail(p)) => {
                                tail_inserts[p] = (card, false);
                            }
                            None => {
                                let slot = push_to_slot(
                                    Some(target_turn),
                                    card,
                                    &mut turn_inserts,
                                    &mut tail_inserts,
                                );
                                seen_reports.insert(key, slot);
                            }
                        }
                    }
                    ChatLine::Artifact { artifact_id } => {
                        let receipt_id = child_live
                            .card_receipts
                            .get(&artifact_receipt_key(artifact_id))
                            .map(String::as_str);
                        let Some(target_turn) =
                            resolve_card_turn(child_id, receipt_id)
                                .filter(|&turn| turn < user_positions.len())
                        else {
                            continue;
                        };
                        if !seen_artifacts.insert(artifact_id.clone()) {
                            continue;
                        }
                        push_to_slot(
                            Some(target_turn),
                            ChatLine::Artifact {
                                artifact_id: artifact_id.clone(),
                            },
                            &mut turn_inserts,
                            &mut tail_inserts,
                        );
                    }
                    _ => {}
                }
            }
        }
        if let Some(router_rec) = router_record
            && let Some(store) = self.inner.state.artifact_store.get()
        {
            let origin_index = attention::build_origin_turn_index(&router_rec);
            for qr in &router_rec.question_results {
                if qr.is_error || qr.legacy_fallback || !qr.delivered_to_chat {
                    continue;
                }
                let is_paste = qr.result_key.starts_with("paste:");
                let target_turn = if is_paste && qr.origin_message_id.is_none()
                {
                    None
                } else {
                    let Some(turn) = qr
                        .origin_message_id
                        .as_deref()
                        .and_then(|o| {
                            origin_index.origin_to_turn.get(o).copied()
                        })
                        .filter(|&t| t < user_positions.len())
                    else {
                        continue;
                    };
                    Some(turn)
                };
                for aid in &qr.artifact_ids {
                    let already_here = if is_paste {
                        match target_turn {
                            Some(t) => {
                                let seg_start = user_positions[t];
                                let seg_end = user_positions
                                    .get(t + 1)
                                    .copied()
                                    .unwrap_or(rows.len());
                                rows[seg_start..seg_end].iter().any(|l| {
                                    matches!(l, ChatLine::Artifact { artifact_id } if artifact_id == aid)
                                }) || turn_inserts[t].iter().any(|(l, _)| {
                                    matches!(l, ChatLine::Artifact { artifact_id } if artifact_id == aid)
                                })
                            }
                            None => tail_inserts.iter().any(|(l, _)| {
                                matches!(l, ChatLine::Artifact { artifact_id } if artifact_id == aid)
                            }),
                        }
                    } else {
                        seen_artifacts.contains(aid)
                    };
                    if !already_here
                        && store.get(aid).ok().flatten().is_some_and(|item| {
                            item.available
                                && !item.corrupt
                                && matches!(
                                    item.manifest.publication_state,
                                    crate::artifact_store::PublicationState::Committed
                                )
                                && !item.manifest.superseded
                                && item.preference.trashed_at_ms.is_none()
                        })
                    {
                        seen_artifacts.insert(aid.clone());
                        push_to_slot(
                            target_turn,
                            ChatLine::Artifact {
                                artifact_id: aid.clone(),
                            },
                            &mut turn_inserts,
                            &mut tail_inserts,
                        );
                    }
                }
            }
        }
        drop(live);
        splice_turn_inserts(
            rows,
            &user_positions,
            turn_inserts,
            tail_inserts,
            tracked_result_rows,
        );
    }

    fn classify_history_projection(
        &self,
        input: &HistoryClassifyInput<'_>,
    ) -> (Vec<ChatLineRole>, Vec<QuestionTurnStatus>) {
        let mut roles = Vec::with_capacity(input.rows.len());
        let mut statuses = Vec::new();
        let user_positions: Vec<usize> = input
            .rows
            .iter()
            .enumerate()
            .filter_map(|(idx, line)| {
                matches!(line, ChatLine::User { .. }).then_some(idx)
            })
            .collect();
        let prefix_end =
            user_positions.first().copied().unwrap_or(input.rows.len());
        for line in &input.rows[..prefix_end] {
            roles.push(default_non_turn_role(line));
        }
        if user_positions.is_empty() {
            return (roles, statuses);
        }

        let active_turn_end =
            input.rows.len().saturating_sub(input.pending_user_rows);
        let engine = lock(&self.inner.engine).clone();
        let session_rec =
            engine.as_ref().and_then(|e| e.session(input.session_id));
        let origin_index =
            session_rec.as_ref().map(attention::build_origin_turn_index);
        let child_ids = if input.role == SessionRole::Router {
            engine.as_ref().map_or_else(Vec::new, |e| {
                e.child_session_ids(input.session_id)
            })
        } else {
            Vec::new()
        };
        let child_works = if child_ids.is_empty() {
            Vec::new()
        } else {
            self.child_works(input.session_id)
        };
        let work_turns =
            Self::collect_work_dispatch_turns(input.rows, &user_positions);

        // Map each child Worker deterministically to its originating user turn.
        let mut works_by_turn: HashMap<usize, Vec<&ChildWorkSummary>> =
            HashMap::new();
        if !child_works.is_empty()
            && let Some(rec) = session_rec.as_ref()
            && let Some(oi) = origin_index.as_ref()
        {
            for work in &child_works {
                let child_rec =
                    engine.as_ref().and_then(|e| e.session(&work.work_id));
                let origin_opt =
                    child_status_origin(rec, &work.work_id, child_rec.as_ref());
                let turn_opt = match origin_opt.as_deref() {
                    Some(origin) => oi.origin_to_turn.get(origin).copied(),
                    None if child_rec.as_ref().is_some_and(|child| {
                        child.active_task_version.is_none()
                            && child.revision_ledger.is_empty()
                    }) =>
                    {
                        work_turns.latest_by_work.get(&work.work_id).copied()
                    }
                    None => None,
                };
                if let Some(t) = turn_opt
                    && t < user_positions.len()
                {
                    works_by_turn.entry(t).or_default().push(work);
                }
            }
        }

        // Map Router-owned and Worker-owned PendingCards to their originating user turn.
        let mut cards_by_turn: HashMap<usize, Vec<(String, String)>> =
            HashMap::new();
        if let Some(rec) = session_rec.as_ref() {
            for card in &rec.pending_cards {
                let cid = card.card_id().to_owned();
                let turn_opt = rec.card_origins.get(&cid).and_then(|o| {
                    origin_index.as_ref()?.origin_to_turn.get(o).copied()
                });
                if let Some(t) = turn_opt {
                    cards_by_turn.entry(t).or_default().push((
                        cid,
                        attention::pending_card_summary_title(card),
                    ));
                }
            }
            for (t, works) in &works_by_turn {
                for w in works {
                    for card in &w.pending_cards {
                        let cid = card.card_id().to_owned();
                        let t_resolved = if let Some(origin) =
                            rec.card_origins.get(&cid)
                        {
                            let Some(turn) =
                                origin_index.as_ref().and_then(|index| {
                                    index.origin_to_turn.get(origin).copied()
                                })
                            else {
                                continue;
                            };
                            turn
                        } else {
                            *t
                        };
                        cards_by_turn.entry(t_resolved).or_default().push((
                            cid,
                            attention::pending_card_summary_title(card),
                        ));
                    }
                }
            }
        }

        // Map committed QuestionResultRecords to their originating turn.
        let mut results_by_turn: HashMap<
            usize,
            Vec<&flowy_agent_core::QuestionResultRecord>,
        > = HashMap::new();
        if let Some(rec) = session_rec.as_ref() {
            let active_user_turns = user_positions
                .iter()
                .filter(|&&pos| pos < active_turn_end)
                .count();
            for res in &rec.question_results {
                if res.legacy_fallback || !res.delivered_to_chat {
                    continue;
                }
                let target = res
                    .origin_message_id
                    .as_deref()
                    .and_then(|o| {
                        origin_index.as_ref()?.origin_to_turn.get(o).copied()
                    })
                    .filter(|&t| t < active_user_turns);
                if let Some(t) = target {
                    results_by_turn.entry(t).or_default().push(res);
                }
            }
        }

        let active_user_turns = user_positions
            .iter()
            .filter(|&&pos| pos < active_turn_end)
            .count();
        let legacy_work_event_turns =
            session_rec.as_ref().map_or_default(|rec| {
                observer::persisted_legacy_work_event_projection(
                    engine.as_deref(),
                    rec,
                )
                .turns
            });

        for turn_idx in 0..user_positions.len() {
            let start = user_positions[turn_idx];
            let end = user_positions
                .get(turn_idx + 1)
                .copied()
                .unwrap_or(input.rows.len());
            let is_pending_followup = start >= active_turn_end;
            let origin_msg_id = origin_index
                .as_ref()
                .and_then(|oi| oi.turn_message_ids.get(turn_idx).cloned())
                .or_else(|| {
                    if !is_pending_followup {
                        return None;
                    }
                    let rec = session_rec.as_ref()?;
                    let unprinted: Vec<
                        &flowy_agent_core::PendingRouterFollowup,
                    > = rec
                        .pending_router_followups
                        .iter()
                        .filter(|item| {
                            !rec.messages.iter().any(|m| {
                                m.role == Role::User
                                    && m.id == item.submission_id
                            })
                        })
                        .collect();
                    let fu_idx = turn_idx.saturating_sub(active_user_turns);
                    unprinted.get(fu_idx).map(|item| item.submission_id.clone())
                });
            classify_single_turn(
                &SingleTurnClassifyInput {
                    role: input.role,
                    rows: input.rows,
                    start,
                    end,
                    active_turn_end,
                    streaming: input.streaming,
                    status_is_busy: input.status.is_busy(),
                    is_last_base_turn: !is_pending_followup
                        && end == active_turn_end,
                    is_pending_followup,
                    global_turn: turn_idx,
                    origin_msg_id,
                    projected_result_rows: input.projected_result_rows,
                    turn_works: works_by_turn
                        .get(&turn_idx)
                        .map_or(&[][..], Vec::as_slice),
                    turn_cards: cards_by_turn
                        .get(&turn_idx)
                        .map_or(&[][..], Vec::as_slice),
                    turn_results: results_by_turn
                        .get(&turn_idx)
                        .map_or(&[][..], Vec::as_slice),
                    in_legacy_work_event_turns: legacy_work_event_turns
                        .contains(&turn_idx),
                },
                &mut roles,
                &mut statuses,
            );
        }
        (roles, statuses)
    }

    /// Project queued FIFO Router follow-up user messages strictly at the end
    /// of the timeline without prematurely closing or interleaving an active
    /// streaming turn in `live.projection`.
    pub(super) fn append_pending_router_followups(
        &self,
        router_id: &str,
        rows: &mut Vec<ChatLine>,
    ) {
        let Some(engine) = lock(&self.inner.engine).clone() else {
            return;
        };
        let _ = engine.with_session(router_id, |router_rec| {
            append_pending_router_followups_for_record(router_rec, rows);
        });
    }

    /// Map each dispatched/revised `(work_id, receipt_id)` (and latest
    /// `work_id` fallback for legacy untagged cards) to its Router user turn
    /// index in `user_positions`.
    pub(super) fn collect_work_dispatch_turns(
        rows: &[ChatLine],
        user_positions: &[usize],
    ) -> WorkDispatchTurns {
        let mut work_turns = WorkDispatchTurns::default();
        if user_positions.is_empty() {
            return work_turns;
        }
        let mut current_turn: Option<usize> = None;
        let mut user_cursor = 0_usize;
        let mut pending_tools: VecDeque<(&str, &str)> = VecDeque::new();
        for (idx, line) in rows.iter().enumerate() {
            while user_cursor < user_positions.len()
                && user_positions[user_cursor] <= idx
            {
                current_turn = Some(user_cursor);
                pending_tools.clear();
                user_cursor += 1;
            }
            match line {
                ChatLine::ToolCall { name, call_id, .. } => {
                    pending_tools.push_back((call_id, name));
                }
                ChatLine::ToolResult {
                    text,
                    is_error: false,
                    call_id,
                } => {
                    let prev_tool = take_tool_name(&mut pending_tools, call_id);
                    if let Some(turn) = current_turn
                        && (text.contains("work_id") || text.contains("\\u"))
                        && let Ok(val) =
                            serde_json::from_str::<serde_json::Value>(text)
                        && let Some(work_id) = val
                            .get("work_id")
                            .and_then(serde_json::Value::as_str)
                        && !work_id.is_empty()
                    {
                        let receipt_id = val
                            .get("receipt_id")
                            .and_then(serde_json::Value::as_str)
                            .map(str::trim)
                            .filter(|rid| !rid.is_empty());
                        if val.get("receipt_id").is_some()
                            || matches!(prev_tool, Some("dispatch_work"))
                        {
                            work_turns
                                .latest_by_work
                                .insert(work_id.to_owned(), turn);
                            if let Some(rid) = receipt_id {
                                work_turns
                                    .by_receipt
                                    .entry(work_id.to_owned())
                                    .or_default()
                                    .entry(rid.to_owned())
                                    .or_insert(turn);
                            }
                        }
                    }
                }
                ChatLine::ToolResult {
                    is_error: true,
                    call_id,
                    ..
                } => {
                    let _ = take_tool_name(&mut pending_tools, call_id);
                }
                _ => {}
            }
        }
        work_turns
    }
}

pub(super) fn splice_turn_inserts(
    rows: &mut Vec<ChatLine>,
    user_positions: &[usize],
    mut turn_inserts: Vec<Vec<(ChatLine, bool)>>,
    tail_inserts: Vec<(ChatLine, bool)>,
    tracked_rows: &mut BTreeSet<usize>,
) {
    let prev_tracked = std::mem::take(tracked_rows);
    if turn_inserts.iter().any(|bucket| !bucket.is_empty()) {
        let extra: usize = turn_inserts.iter().map(Vec::len).sum::<usize>()
            + tail_inserts.len();
        let existing = std::mem::take(rows);
        let mut out = Vec::with_capacity(existing.len() + extra);
        let mut iter = existing.into_iter().enumerate();
        let mut emitted = 0_usize;
        for (turn_idx, bucket) in turn_inserts
            .iter_mut()
            .enumerate()
            .take(user_positions.len())
        {
            let end = user_positions
                .get(turn_idx + 1)
                .copied()
                .unwrap_or(usize::MAX);
            while emitted < end {
                let Some((old_ix, row)) = iter.next() else {
                    break;
                };
                if prev_tracked.contains(&old_ix) {
                    tracked_rows.insert(out.len());
                }
                out.push(row);
                emitted += 1;
            }
            for (row, is_tracked) in bucket.drain(..) {
                if is_tracked {
                    tracked_rows.insert(out.len());
                }
                out.push(row);
            }
        }
        for (old_ix, row) in iter {
            if prev_tracked.contains(&old_ix) {
                tracked_rows.insert(out.len());
            }
            out.push(row);
        }
        for (row, is_tracked) in tail_inserts {
            if is_tracked {
                tracked_rows.insert(out.len());
            }
            out.push(row);
        }
        *rows = out;
    } else {
        *tracked_rows = prev_tracked;
        for (row, is_tracked) in tail_inserts {
            if is_tracked {
                tracked_rows.insert(rows.len());
            }
            rows.push(row);
        }
    }
}

struct HistoryClassifyInput<'a> {
    session_id: &'a str,
    role: SessionRole,
    rows: &'a [ChatLine],
    streaming: Option<usize>,
    status: &'a TurnStatus,
    pending_user_rows: usize,
    projected_result_rows: &'a BTreeSet<usize>,
}

pub(super) struct SingleTurnClassifyInput<'a> {
    pub(super) role: SessionRole,
    pub(super) rows: &'a [ChatLine],
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) active_turn_end: usize,
    pub(super) streaming: Option<usize>,
    pub(super) status_is_busy: bool,
    pub(super) is_last_base_turn: bool,
    pub(super) is_pending_followup: bool,
    pub(super) global_turn: usize,
    pub(super) origin_msg_id: Option<String>,
    pub(super) projected_result_rows: &'a BTreeSet<usize>,
    pub(super) turn_works: &'a [&'a ChildWorkSummary],
    pub(super) turn_cards: &'a [(String, String)],
    pub(super) turn_results: &'a [&'a flowy_agent_core::QuestionResultRecord],
    pub(super) in_legacy_work_event_turns: bool,
}

/// Shared single-source-of-truth classifier for one complete user turn slice
/// `rows[start..end]`, used by both full `chat_history()` and windowed reads.
pub(super) fn classify_single_turn(
    input: &SingleTurnClassifyInput<'_>,
    roles: &mut Vec<ChatLineRole>,
    statuses: &mut Vec<QuestionTurnStatus>,
) {
    let start = input.start;
    let end = input.end;
    let is_active_turn = !input.is_pending_followup
        && input.is_last_base_turn
        && (end == input.active_turn_end)
        && input.status_is_busy;
    let origin_key = input.origin_msg_id.as_deref().map_or_else(
        || format!("turn:{}", input.global_turn),
        |id| format!("msg:{id}"),
    );
    let has_dispatch_tool = input.rows[start + 1..end].iter().any(|l| {
        matches!(l, ChatLine::ToolCall { name, .. } if name == "dispatch_work")
    });
    let turn_has_child_work = !input.turn_works.is_empty();
    let turn_has_results = !input.turn_results.is_empty();
    let legacy_router_delivered = input
        .turn_results
        .iter()
        .any(|entry| entry.delivered_via_router_message);
    let legacy_empty_results_compat = !turn_has_results
        && input.in_legacy_work_event_turns
        && !input.turn_works.is_empty()
        && input.turn_works.iter().all(|w| {
            matches!(
                w.state,
                ChildWorkState::Completed
                    | ChildWorkState::Delivered
                    | ChildWorkState::Partial
            )
        });
    let turn_aborted_or_failed = matches!(
        (start + 1..end)
            .rev()
            .find(|idx| !input.projected_result_rows.contains(idx))
            .map(|idx| &input.rows[idx]),
        Some(ChatLine::Status { text })
            if matches!(
                text.as_str(),
                "chat.status_stopped"
                    | "chat.status_error"
                    | "chat.error_turn_limit_reached"
                    | "chat.result_missing_deliverable"
            )
    );
    let last_process_or_tool = input.rows[start + 1..end]
        .iter()
        .enumerate()
        .rfind(|(rel, l)| {
            !input.projected_result_rows.contains(&(start + 1 + *rel))
                && matches!(
                    l,
                    ChatLine::Reasoning { .. }
                        | ChatLine::Tool { .. }
                        | ChatLine::ToolCall { .. }
                        | ChatLine::ToolResult { .. }
                )
        })
        .map(|(rel, _)| start + 1 + rel);
    let direct_final_assistant = if is_active_turn
        || turn_aborted_or_failed
        || (has_dispatch_tool
            && turn_has_child_work
            && !legacy_router_delivered
            && !legacy_empty_results_compat)
        || turn_has_results
            && !legacy_router_delivered
            && !legacy_empty_results_compat
    {
        None
    } else {
        let floor = last_process_or_tool.map_or(start + 1, |idx| idx + 1);
        (floor..end).rfind(|&idx| {
            !input.projected_result_rows.contains(&idx)
                && input.streaming != Some(idx)
                && matches!(input.rows[idx], ChatLine::Assistant { .. })
        })
    };
    let turn_has_status = (start + 1..end).any(|idx| {
        !input.projected_result_rows.contains(&idx)
            && matches!(input.rows[idx], ChatLine::Status { .. })
    });
    let turn_recovered = direct_final_assistant.is_some()
        || input.turn_results.iter().any(|r| !r.is_error);

    roles.push(ChatLineRole::User);
    for row_ix in start + 1..end {
        let role = if input.projected_result_rows.contains(&row_ix)
            && !matches!(input.rows[row_ix], ChatLine::Status { .. })
        {
            ChatLineRole::PublicReply
        } else {
            match &input.rows[row_ix] {
                ChatLine::User { .. } => ChatLineRole::User,
                ChatLine::Reasoning { .. }
                | ChatLine::Tool { .. }
                | ChatLine::ToolCall { .. }
                | ChatLine::ToolResult {
                    is_error: false, ..
                } => ChatLineRole::Process,
                ChatLine::ToolResult { is_error: true, .. } => {
                    let has_later_step = (row_ix + 1..end).any(|idx| {
                        !matches!(
                            input.rows[idx],
                            ChatLine::ToolResult { is_error: true, .. }
                        )
                    });
                    if input.role == SessionRole::Router
                        || turn_recovered
                        || turn_has_status
                        || !is_active_turn
                        || has_later_step
                    {
                        ChatLineRole::Process
                    } else {
                        ChatLineRole::HostFact
                    }
                }
                ChatLine::AutomationResult { .. }
                | ChatLine::ArtifactText { .. } => ChatLineRole::PublicReply,
                ChatLine::Assistant { .. } => {
                    if Some(row_ix) == direct_final_assistant {
                        ChatLineRole::PublicReply
                    } else {
                        ChatLineRole::Process
                    }
                }
                ChatLine::Status { .. }
                | ChatLine::TaskReceipt { .. }
                | ChatLine::FileChange { .. }
                | ChatLine::FileChanges { .. }
                | ChatLine::Artifact { .. }
                | ChatLine::Verification { .. }
                | ChatLine::Reminder { .. } => ChatLineRole::HostFact,
            }
        };
        roles.push(role);
    }

    let status_input = QuestionStatusInput {
        origin_key,
        turn_index: input.global_turn,
        is_pending_followup: input.is_pending_followup,
        is_active_turn,
        works: input.turn_works,
        cards: input.turn_cards,
        results: input.turn_results,
    };
    if input.turn_works.len() > 1 && !input.is_pending_followup {
        // A turn-wide phase must never navigate to an arbitrary sibling.
        // Approval cards remain independently anchored to their own targets.
        for work in input.turn_works {
            if let Some(qs) = build_question_turn_status(&QuestionStatusInput {
                works: std::slice::from_ref(work),
                cards: &[],
                origin_key: status_input.origin_key.clone(),
                ..status_input
            }) {
                statuses.push(qs);
            }
        }
    } else if let Some(qs) = build_question_turn_status(&status_input) {
        statuses.push(qs);
    }
}

pub(super) struct QuestionStatusInput<'a> {
    pub(super) origin_key: String,
    pub(super) turn_index: usize,
    pub(super) is_pending_followup: bool,
    pub(super) is_active_turn: bool,
    pub(super) works: &'a [&'a ChildWorkSummary],
    pub(super) cards: &'a [(String, String)],
    pub(super) results: &'a [&'a flowy_agent_core::QuestionResultRecord],
}

pub(super) const fn default_non_turn_role(line: &ChatLine) -> ChatLineRole {
    match line {
        ChatLine::User { .. } => ChatLineRole::User,
        ChatLine::Reasoning { .. }
        | ChatLine::Tool { .. }
        | ChatLine::ToolCall { .. }
        | ChatLine::ToolResult {
            is_error: false, ..
        } => ChatLineRole::Process,
        ChatLine::Assistant { .. }
        | ChatLine::AutomationResult { .. }
        | ChatLine::ArtifactText { .. } => ChatLineRole::PublicReply,
        ChatLine::Status { .. }
        | ChatLine::TaskReceipt { .. }
        | ChatLine::FileChange { .. }
        | ChatLine::FileChanges { .. }
        | ChatLine::Artifact { .. }
        | ChatLine::Verification { .. }
        | ChatLine::Reminder { .. }
        | ChatLine::ToolResult { is_error: true, .. } => ChatLineRole::HostFact,
    }
}

pub(super) fn build_question_turn_status(
    input: &QuestionStatusInput<'_>,
) -> Option<QuestionTurnStatus> {
    if input.is_pending_followup {
        return Some(QuestionTurnStatus {
            origin_key: input.origin_key.clone(),
            turn_index: input.turn_index,
            phase: QuestionTurnPhase::Queued,
            goal: None,
            stage_hint: None,
            work_id: None,
            card_id: None,
        });
    }
    if !input.works.is_empty() || !input.cards.is_empty() {
        let waiting = !input.cards.is_empty()
            || input
                .works
                .iter()
                .any(|w| w.state == ChildWorkState::AwaitingApproval);
        let running = input.works.iter().find(|w| {
            matches!(
                w.state,
                ChildWorkState::Running
                    | ChildWorkState::Stopping
                    | ChildWorkState::Verifying
            )
        });
        let phase = if waiting {
            QuestionTurnPhase::WaitingForUser
        } else if running.is_some() {
            QuestionTurnPhase::Running
        } else if input
            .works
            .iter()
            .any(|w| w.state == ChildWorkState::Retrying)
        {
            QuestionTurnPhase::Retrying
        } else if input
            .works
            .iter()
            .any(|w| w.state == ChildWorkState::Queued)
        {
            QuestionTurnPhase::Queued
        } else if input
            .works
            .iter()
            .any(|w| w.state == ChildWorkState::NeedsVerification)
        {
            QuestionTurnPhase::NeedsVerification
        } else if input
            .works
            .iter()
            .any(|w| w.state == ChildWorkState::Failed)
        {
            QuestionTurnPhase::Failed
        } else if input
            .works
            .iter()
            .any(|w| w.state == ChildWorkState::Stopped)
        {
            QuestionTurnPhase::Stopped
        } else if input.works.iter().any(|w| {
            w.state == ChildWorkState::Partial || !w.missing_items.is_empty()
        }) {
            // A terminal turn can still lack deliverables. Studio renders
            // Completed as a success checkmark, so omit that optional badge.
            return None;
        } else {
            QuestionTurnPhase::Completed
        };
        let primary = running.copied().or_else(|| input.works.first().copied());
        let goal = primary
            .and_then(|w| {
                let clean =
                    work_events::sanitize_user_facing_text(w.title.trim());
                let trimmed = clean.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            })
            .or_else(|| {
                input.cards.first().and_then(|(_, label)| {
                    let clean =
                        work_events::sanitize_user_facing_text(label.trim());
                    let trimmed = clean.trim();
                    (!trimmed.is_empty()).then(|| trimmed.to_owned())
                })
            });
        let stage_hint = if phase == QuestionTurnPhase::Running {
            primary.and_then(|w| w.heartbeat.as_ref()).and_then(|hb| {
                let clean = work_events::sanitize_user_facing_text(
                    hb.current_action.trim(),
                );
                let trimmed = clean.trim();
                (!trimmed.is_empty()).then(|| trimmed.to_owned())
            })
        } else {
            None
        };
        return Some(QuestionTurnStatus {
            origin_key: input.origin_key.clone(),
            turn_index: input.turn_index,
            phase,
            goal,
            stage_hint,
            work_id: primary.map(|w| w.work_id.clone()),
            card_id: input.cards.first().map(|(cid, _)| cid.clone()),
        });
    }
    if input.is_active_turn {
        return Some(QuestionTurnStatus {
            origin_key: input.origin_key.clone(),
            turn_index: input.turn_index,
            phase: QuestionTurnPhase::Processing,
            goal: None,
            stage_hint: None,
            work_id: None,
            card_id: None,
        });
    }
    if input.results.iter().any(|r| r.is_error) {
        return Some(QuestionTurnStatus {
            origin_key: input.origin_key.clone(),
            turn_index: input.turn_index,
            phase: QuestionTurnPhase::Failed,
            goal: None,
            stage_hint: None,
            work_id: None,
            card_id: None,
        });
    }
    None
}

#[derive(Clone, Debug, Default)]
pub(super) struct WorkDispatchTurns {
    /// `work_id -> (receipt_id -> router_user_turn_index)` (first turn owning a receipt wins).
    pub(super) by_receipt: HashMap<String, HashMap<String, usize>>,
    /// `work_id -> latest_router_user_turn_index` fallback for legacy untagged cards.
    pub(super) latest_by_work: HashMap<String, usize>,
}

impl WorkDispatchTurns {
    pub(super) fn resolve(
        &self,
        work_id: &str,
        receipt_id: Option<&str>,
    ) -> Option<usize> {
        if let Some(receipt_id) =
            receipt_id.map(str::trim).filter(|rid| !rid.is_empty())
        {
            self.by_receipt.get(work_id)?.get(receipt_id).copied()
        } else {
            self.latest_by_work.get(work_id).copied()
        }
    }
}

/// Canonical deduplication key for projected verification cards across refresh
/// and restart (prefers non-empty `report_id`, falls back to normalized path).
pub(super) fn verification_dedup_key(
    report_id: &str,
    artifact_path: &str,
) -> String {
    let rid = report_id.trim();
    if rid.is_empty() {
        format!(
            "path:{}",
            crate::delivery::artifact_key(std::path::Path::new(artifact_path))
        )
    } else {
        format!("report:{rid}")
    }
}

pub(super) fn verification_receipt_key(
    report_id: &str,
    artifact_path: &str,
) -> String {
    format!(
        "verify:{}",
        verification_dedup_key(report_id, artifact_path)
    )
}

pub(super) fn artifact_receipt_key(artifact_id: &str) -> String {
    format!("artifact:{artifact_id}")
}

/// Remove and return all active receipt claims targeting `session_id`.
pub(super) fn take_session_claims(
    claims: &Mutex<HashMap<String, AcceptedClaim>>,
    session_id: &str,
) -> Vec<AcceptedClaim> {
    let mut map = lock(claims);
    let mut removed = Vec::new();
    map.retain(|_, claim| {
        if claim.session_id == session_id {
            removed.push(claim.clone());
            false
        } else {
            true
        }
    });
    drop(map);
    removed
}

/// Read-only artifact lookup shared by live single-session queries and
/// preloaded in-memory board snapshots (so `Engine` locks never perform disk I/O).
#[derive(Clone, Copy)]
pub(super) enum ArtifactLookup<'a> {
    Live(&'a ArtifactStore),
    Snapshot(&'a HashMap<String, ArtifactRecord>),
}

impl ArtifactLookup<'_> {
    pub(super) fn get(self, artifact_id: &str) -> Option<ArtifactRecord> {
        match self {
            Self::Live(store) => store.get(artifact_id).ok().flatten(),
            Self::Snapshot(records) => records.get(artifact_id).cloned(),
        }
    }

    pub(super) fn payload_readable(self, artifact_id: &str) -> bool {
        match self {
            Self::Live(store) => store.read_payload(artifact_id).is_ok(),
            Self::Snapshot(_) => {
                debug_assert!(
                    false,
                    "ArtifactLookup::Snapshot must not be used for payload_readable"
                );
                false
            }
        }
    }
}

pub(super) fn index_receipts_by_owner(
    receipts: &[AcceptedMessage],
) -> HashMap<&str, Vec<&AcceptedMessage>> {
    let mut by_owner: HashMap<&str, Vec<&AcceptedMessage>> = HashMap::new();
    for receipt in receipts {
        if let Some(sid) = receipt
            .target_session_id
            .as_deref()
            .or(receipt.session_hint.as_deref())
        {
            by_owner.entry(sid).or_default().push(receipt);
        }
    }
    by_owner
}

pub(super) fn turn_usage_index_for_record(
    root: &SessionRecord,
    children: &[&SessionRecord],
    runtime: TurnUsageRuntimeContext<'_>,
) -> SessionTurnUsageIndex {
    if root.role != SessionRole::Router {
        return SessionTurnUsageIndex::merge_records_with_runtime(
            std::iter::once(root),
            runtime,
        );
    }
    let mut records: Vec<&SessionRecord> =
        Vec::with_capacity(1 + children.len());
    records.push(root);
    let mut sorted_children: Vec<&SessionRecord> = children.to_vec();
    sorted_children.sort_by_key(|rec| (rec.updated_at, rec.id.as_str()));
    records.extend(sorted_children);
    SessionTurnUsageIndex::merge_records_with_runtime(records, runtime)
}

/// Prefer the current submission's origin. Dispatch request IDs sort by key.
pub(super) fn child_status_origin(
    router: &SessionRecord,
    work_id: &str,
    child: Option<&SessionRecord>,
) -> Option<String> {
    let current = child.and_then(|worker| {
        let sub = super::work::latest_session_submission_id(worker)?;
        worker.submission_attributions.get(&sub)
    });
    if let Some(attr) = current
        && let Some(origin) = attr.origin_message_id.as_ref()
        && attr
            .router_session_id
            .as_deref()
            .is_none_or(|id| id == router.id)
    {
        return Some(origin.clone());
    }
    router
        .dispatch_requests
        .values()
        .find(|d| d.worker_id == work_id)
        .and_then(|d| d.origin_message_id.clone())
        .or_else(|| child.and_then(attention::default_origin_message_id))
}

#[derive(Debug)]
pub(super) struct QuestionSupplement {
    index: usize,
    resolved: Vec<String>,
    receipts: Vec<(String, String)>,
}

/// Retain just the proof needed to check a later delivery outside the engine
/// lock. A newer contract cannot settle a previous question.
pub(super) fn question_supplements<'w>(
    router: &SessionRecord,
    lookup: impl Fn(&str) -> Option<&'w SessionRecord>,
) -> Vec<QuestionSupplement> {
    let mut updates = Vec::new();
    for (index, result) in router.question_results.iter().enumerate() {
        if result.missing_items.is_empty()
            || result.is_error
            || result.legacy_fallback
        {
            continue;
        }
        let (Some(sub), Some(worker)) =
            (result.submission_id.as_deref(), lookup(&result.worker_id))
        else {
            continue;
        };
        let revision = result.contract_revision;
        if worker.root_session_id.as_deref() != Some(router.id.as_str())
            || worker.role != SessionRole::Worker
            || revision == 0
            || worker.submission_revisions.get(sub) != Some(&revision)
        {
            continue;
        }
        let outstanding: &[String] = match worker.submission_outcomes.get(sub) {
            Some(SubmissionOutcome::Completed) => &[],
            Some(SubmissionOutcome::Partial { missing }) => missing,
            _ => continue,
        };
        let resolved: Vec<_> = result
            .missing_items
            .iter()
            .filter(|m| {
                !outstanding.iter().any(|item| item.eq_ignore_ascii_case(m))
            })
            .cloned()
            .collect();
        if resolved.is_empty() {
            continue;
        }
        let mut receipts = Vec::new();
        for commit in &worker.delivery_commits {
            if commit.session_id == worker.id
                && commit.completed_successfully
                && worker.submission_revisions.get(&commit.submission_id)
                    == Some(&revision)
            {
                receipts.extend(
                    commit
                        .artifact_ids
                        .iter()
                        .map(|id| (id.clone(), commit.submission_id.clone())),
                );
            }
        }
        if !receipts.is_empty() {
            updates.push(QuestionSupplement {
                index,
                resolved,
                receipts,
            });
        }
    }
    updates
}

pub(super) fn projected_question_results<'a>(
    records: &'a [QuestionResultRecord],
    updates: &[QuestionSupplement],
    artifacts: Option<ArtifactLookup<'_>>,
) -> Cow<'a, [QuestionResultRecord]> {
    let mut projected = Cow::Borrowed(records);
    let Some(store) = artifacts else {
        return projected;
    };
    for update in updates {
        let result = &records[update.index];
        // Match the whole set at once, including outstanding files, so
        // one receipt cannot clear both a filename and a format requirement.
        let contract = flowy_agent_core::WorkContract {
            required_items: result
                .missing_items
                .iter()
                // Settlement records the formal label separately from a
                // sentence-final mention. Do not count punctuation as an extension.
                .filter(|label| !label.ends_with(['.', '。']))
                .filter_map(|label| super::work::deliverable_from_label(label))
                .collect(),
            ..Default::default()
        };
        if contract.required_items.is_empty() {
            continue;
        }
        let delivered: Vec<_> = update
            .receipts
            .iter()
            .filter_map(|(id, sub)| {
                store.get(id).filter(|item| {
                    item.manifest.receipt.session_id == result.worker_id
                        && item.manifest.receipt.submission_id == *sub
                        && work_events::available_delivery(item)
                })
            })
            .collect();
        let pairs: Vec<_> = delivered
            .iter()
            .filter_map(work_events::formal_delivery_pair)
            .collect();
        let missing = contract.missing_deliverables(&pairs);
        let supplied: Vec<_> = contract
            .required_items
            .iter()
            .map(flowy_agent_core::RequiredDeliverable::label)
            .filter(|label| {
                update.resolved.contains(label) && !missing.contains(label)
            })
            .collect();
        if !supplied.is_empty() {
            revise_explicit_gaps(
                &mut projected.to_mut()[update.index],
                &supplied,
            );
        }
    }
    projected
}

/// Only rewrite standalone tagged lists in the display copy. Never substitute
/// filenames in ordinary prose or code.
fn revise_explicit_gaps(
    result: &mut QuestionResultRecord,
    supplied: &[String],
) {
    // Only normalize a list entry when comparing it with a proven label.
    let supplied_label = |item: &str| {
        let name = item.trim_end_matches(['.', '。']);
        supplied
            .iter()
            .map(String::as_str)
            .find(|label| label.eq_ignore_ascii_case(name))
    };
    result
        .missing_items
        .retain(|item| supplied_label(item).is_none());
    let mut fence = None;
    let mut confirmed = Vec::new();
    let mut lines = Vec::new();
    for line in result.body.lines() {
        if let Some(marker) = ["```", "~~~"]
            .into_iter()
            .find(|&marker| line.trim_start().starts_with(marker))
        {
            if fence == Some(marker) {
                fence = None;
            } else if fence.is_none() {
                fence = Some(marker);
            }
        }
        if fence.is_none()
            && let Some((tag, list)) = line.split_once([':', '：'])
            && matches!(tag, "缺项" | "未获取到" | "Missing" | "missing")
        {
            let mut resolved = Vec::new();
            let mut remaining = Vec::new();
            for item in list.split(['、', ',', '，']).map(str::trim) {
                if let Some(label) = supplied_label(item) {
                    resolved.push(label);
                } else {
                    remaining.push(item);
                }
            }
            if !resolved.is_empty()
                && remaining.iter().all(|&item| {
                    result.missing_items.iter().any(|label| label == item)
                })
            {
                for item in resolved {
                    if !confirmed.contains(&item) {
                        confirmed.push(item);
                    }
                }
                if !remaining.is_empty() {
                    lines.push(format!("缺项：{}", remaining.join("、")));
                }
                continue;
            }
        }
        lines.push(line.to_owned());
    }
    if !confirmed.is_empty() {
        lines.push(format!("已补交：{}", confirmed.join("、")));
        result.body = lines.join("\n");
    }
}

pub(super) fn append_projected_question_results_for_record<'w>(
    router_rec: &SessionRecord,
    rows: &mut Vec<ChatLine>,
    artifacts: Option<ArtifactLookup<'_>>,
    lookup: impl Fn(&str) -> Option<&'w SessionRecord>,
) -> BTreeSet<usize> {
    if router_rec.question_results.is_empty() {
        return BTreeSet::new();
    }
    let supplements = question_supplements(router_rec, lookup);
    let results = projected_question_results(
        &router_rec.question_results,
        &supplements,
        artifacts,
    );
    append_full_results(
        &results,
        &attention::build_origin_turn_index(router_rec),
        rows,
    )
}

fn append_full_results(
    results: &[QuestionResultRecord],
    origins: &attention::OriginTurnIndex,
    rows: &mut Vec<ChatLine>,
) -> BTreeSet<usize> {
    let total_turns = rows
        .iter()
        .filter(|line| matches!(line, ChatLine::User { .. }))
        .count();
    append_projected_question_results_for_range(
        results,
        &origins.origin_to_turn,
        0,
        total_turns,
        true,
        total_turns,
        rows,
    )
}

pub(super) fn valid_summary<'a>(
    group: &[&'a QuestionResultRecord],
) -> Option<(&'a str, u32, Vec<&'a str>)> {
    let max_rev = group.iter().map(|r| r.contract_revision).max().unwrap_or(0);
    let mut cur_keys: Vec<&str> =
        group.iter().map(|r| r.result_key.as_str()).collect();
    cur_keys.sort_unstable();
    cur_keys.dedup();
    let body = group.iter().find_map(|r| {
        let body = r.summary_body.as_deref()?;
        let rev = r.summary_contract_revision?;
        let mut sum_keys: Vec<&str> =
            r.summary_result_keys.iter().map(String::as_str).collect();
        sum_keys.sort_unstable();
        sum_keys.dedup();
        (rev == max_rev && sum_keys == cur_keys).then_some(body)
    })?;
    Some((body, max_rev, cur_keys))
}

/// Projects committed `QuestionResultRecord`s into a contiguous window of
/// Router user turns `[first_turn_index, end_turn_index)` (plus `tail_inserts`
/// only when `include_tail` is true), matching full-history projection verbatim.
pub(super) fn append_projected_question_results_for_range(
    question_results: &[flowy_agent_core::QuestionResultRecord],
    origin_to_turn: &HashMap<String, usize>,
    first_turn_index: usize,
    end_turn_index: usize,
    include_tail: bool,
    total_turns: usize,
    rows: &mut Vec<ChatLine>,
) -> BTreeSet<usize> {
    let mut tracked_rows = BTreeSet::new();
    if question_results.is_empty() {
        return tracked_rows;
    }
    let user_positions: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter_map(|(idx, line)| {
            matches!(line, ChatLine::User { .. }).then_some(idx)
        })
        .collect();
    let mut turn_inserts: Vec<Vec<(ChatLine, bool)>> =
        vec![Vec::new(); user_positions.len()];
    let mut tail_inserts: Vec<(ChatLine, bool)> = Vec::new();

    // Partition committed QuestionResultRecords per `(target_turn, origin_message_id)`
    // so valid multi-worker optional summaries replace the individual lines strictly
    // when the summary matches all current records for that origin; otherwise each
    // committed record stays readable directly under its originating question.
    let mut grouped: Vec<(
        Option<usize>,
        Option<String>,
        Vec<&flowy_agent_core::QuestionResultRecord>,
    )> = Vec::new();
    for result in question_results {
        if result.delivered_via_router_message || !result.delivered_to_chat {
            continue;
        }
        let unanchored_sync_paste = result.result_key.starts_with("paste:")
            && result.origin_message_id.is_none();
        let global_target = if result.legacy_fallback || unanchored_sync_paste {
            if !include_tail {
                continue;
            }
            None
        } else {
            let Some(turn) = result
                .origin_message_id
                .as_deref()
                .and_then(|o| origin_to_turn.get(o).copied())
                .filter(|&t| t < total_turns)
            else {
                // Post-S2 records without a resolvable originating turn in
                // this Router session must never fall through to
                // `tail_inserts`, which would attach them onto the latest
                // user turn.
                continue;
            };
            if turn < first_turn_index || turn >= end_turn_index {
                continue;
            }
            Some(turn - first_turn_index)
        };
        let origin_opt = (!result.legacy_fallback)
            .then(|| result.origin_message_id.clone())
            .flatten();
        if let Some(bucket) = origin_opt.as_ref().and_then(|origin| {
            grouped.iter_mut().find(|(t, o, _)| {
                *t == global_target && o.as_deref() == Some(origin.as_str())
            })
        }) {
            bucket.2.push(result);
        } else {
            grouped.push((global_target, origin_opt, vec![result]));
        }
    }

    for (target_turn, _origin_opt, group) in grouped {
        let valid_turn = target_turn.filter(|&t| t < user_positions.len());
        let (seg_start, seg_end) = match valid_turn {
            Some(t) => (
                user_positions[t],
                user_positions.get(t + 1).copied().unwrap_or(rows.len()),
            ),
            None => (user_positions.last().copied().unwrap_or(0), rows.len()),
        };
        if let Some((summary, max_rev, cur_keys)) = valid_summary(&group) {
            let combined_raw_body = group
                .iter()
                .filter(|r| !r.is_error && !r.body.trim().is_empty())
                .map(|r| {
                    let title = work_events::sanitize_user_facing_text(
                        r.worker_title.trim(),
                    );
                    let body =
                        work_events::sanitize_user_facing_text(r.body.trim());
                    if title.is_empty() {
                        body
                    } else {
                        format!("**{title}**\n\n{body}")
                    }
                })
                .collect::<Vec<_>>()
                .join("\n\n");
            let summary_is_longer = !combined_raw_body.trim().is_empty()
                && summary.trim().chars().count()
                    > combined_raw_body.chars().count();
            if summary_is_longer {
                let raw_line = ChatLine::Reasoning {
                    text: combined_raw_body,
                    duration_secs: 0,
                    live: false,
                };
                if let Some(t) = valid_turn {
                    turn_inserts[t].push((raw_line, false));
                } else {
                    tail_inserts.push((raw_line, false));
                }
            }
            let rendered =
                work_events::render_origin_group_text(summary, &group);
            let line = ChatLine::Assistant {
                text: rendered,
                message_id: Some(format!(
                    "qsum:{}:v{max_rev}",
                    cur_keys.join("+")
                )),
            };
            if let Some(t) = valid_turn {
                turn_inserts[t].push((line, true));
            } else {
                tail_inserts.push((line, true));
            }
            continue;
        }

        for result in group {
            if result.result_key.starts_with("paste:")
                && result.artifact_ids.is_empty()
                && !result.worker_id.starts_with("paste:")
            {
                let row = (
                    ChatLine::ArtifactText {
                        text: result.body.clone(),
                    },
                    true,
                );
                if let Some(turn) = valid_turn {
                    turn_inserts[turn].push(row);
                } else {
                    tail_inserts.push(row);
                }
                continue;
            }
            if result.is_error {
                let trimmed = result.body.trim();
                let status_key = if trimmed.starts_with("chat.")
                    || trimmed.starts_with("notice.")
                    || trimmed.starts_with("board.")
                {
                    trimmed.to_owned()
                } else {
                    "chat.status_error".to_owned()
                };
                let already = rows[seg_start..seg_end].iter().any(|l| {
                    matches!(l, ChatLine::Status { text } if text == &status_key)
                }) || match valid_turn {
                    Some(t) => turn_inserts[t].iter().any(|(l, _)| {
                        matches!(l, ChatLine::Status { text } if text == &status_key)
                    }),
                    None => tail_inserts.iter().any(|(l, _)| {
                        matches!(l, ChatLine::Status { text } if text == &status_key)
                    }),
                };
                if !already {
                    let line = ChatLine::Status { text: status_key };
                    if let Some(t) = valid_turn {
                        turn_inserts[t].push((line, false));
                    } else {
                        tail_inserts.push((line, true));
                    }
                }
                continue;
            }
            let rendered = work_events::render_question_result_text(result);
            if result.legacy_fallback {
                let needle = result.body.trim();
                let existing_pos =
                    rows[seg_start..seg_end].iter().position(|l| {
                        matches!(
                            l,
                            ChatLine::Assistant { text, .. }
                                if text == &rendered
                                    || (!needle.is_empty()
                                        && text.contains(needle))
                        )
                    });
                if let Some(rel) = existing_pos {
                    tracked_rows.insert(seg_start + rel);
                    continue;
                }
            }
            let dup_pending = match valid_turn {
                Some(t) => turn_inserts[t].iter().any(|(l, _)| {
                    matches!(l, ChatLine::Assistant { text, .. } if text == &rendered)
                }),
                None => tail_inserts.iter().any(|(l, _)| {
                    matches!(l, ChatLine::Assistant { text, .. } if text == &rendered)
                }),
            };
            if !dup_pending {
                let message_id = result
                    .delivered_router_message_id
                    .clone()
                    .or_else(|| Some(format!("qres:{}", result.result_key)));
                let line = ChatLine::Assistant {
                    text: rendered,
                    message_id,
                };
                if let Some(t) = valid_turn {
                    turn_inserts[t].push((line, true));
                } else {
                    tail_inserts.push((line, true));
                }
            }
        }
    }
    splice_turn_inserts(
        rows,
        &user_positions,
        turn_inserts,
        tail_inserts,
        &mut tracked_rows,
    );
    tracked_rows
}

pub(super) fn append_pending_router_followups_for_record(
    router_rec: &SessionRecord,
    rows: &mut Vec<ChatLine>,
) {
    if router_rec.pending_router_followups.is_empty() {
        return;
    }
    let mut committed_counts: HashMap<String, usize> = HashMap::new();
    for msg in &router_rec.messages {
        if work_events::is_visible_user_prompt(msg) {
            let fallback = msg.text();
            let label = msg
                .display_text
                .as_deref()
                .unwrap_or(fallback.as_str())
                .trim();
            if !label.is_empty() {
                *committed_counts.entry(label.to_owned()).or_insert(0) += 1;
            }
        }
    }
    let mut projected_counts: HashMap<String, usize> = HashMap::new();
    for line in rows.iter() {
        if let ChatLine::User { text, .. } = line {
            *projected_counts.entry(text.trim().to_owned()).or_insert(0) += 1;
        }
    }
    let mut extra_projected: HashMap<String, usize> = HashMap::new();
    for (text, proj) in projected_counts {
        let committed = committed_counts.get(&text).copied().unwrap_or(0);
        if proj > committed {
            extra_projected.insert(text, proj - committed);
        }
    }
    for followup in &router_rec.pending_router_followups {
        let already_committed = router_rec
            .messages
            .iter()
            .any(|m| m.role == Role::User && m.id == followup.submission_id);
        if already_committed {
            continue;
        }
        let key = followup.text.trim();
        if let Some(rem) = extra_projected.get_mut(key)
            && *rem > 0
        {
            *rem -= 1;
            continue;
        }
        rows.push(ChatLine::User {
            text: followup.text.clone(),
            message_id: Some(followup.submission_id.clone()),
            submission: followup.submission.clone().map(Box::new),
        });
    }
}
