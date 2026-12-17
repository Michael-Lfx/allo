//! Turn-range resolution, child-card projection, and row classification helpers
//! for [`super::AgentHandle::chat_history_window`].

use std::collections::{BTreeSet, HashMap};

use flowy_agent_core::{QuestionResultRecord, SessionRole};

use super::index::{CachedOriginIndex, HistoryBoundaryIndex};
use super::{
    ChatHistoryAnchor, ChatHistoryDirection, ChatHistoryRowKind,
    ChatHistoryWindowOutcome, ChildLineSnapshot, RouterMetaSnapshot,
};
use crate::artifact_store::{ArtifactStore, PublicationState};
use crate::handle::chat_projection::{
    SingleTurnClassifyInput, artifact_receipt_key, classify_single_turn,
    default_non_turn_role, splice_turn_inserts, verification_dedup_key,
    verification_receipt_key,
};
use crate::handle::{
    ChatLine, ChatLineRole, ChildWorkSummary, LiveSessionState,
    QuestionTurnStatus, TurnStatus, attention,
};

pub(super) struct CardProjectInput<'a> {
    pub(super) boundary: &'a HistoryBoundaryIndex,
    pub(super) origin: &'a CachedOriginIndex,
    pub(super) meta: &'a RouterMetaSnapshot,
    pub(super) child_lines: &'a [ChildLineSnapshot],
    pub(super) artifact_store: Option<&'a ArtifactStore>,
    pub(super) first_turn: usize,
    pub(super) end_turn: usize,
    pub(super) include_tail: bool,
    pub(super) total_turns: usize,
    pub(super) slice_start_line: usize,
    pub(super) slice_end_line: usize,
    pub(super) need_summary: bool,
}

pub(super) struct WindowClassifyInput<'a> {
    pub(super) role: SessionRole,
    pub(super) rows: &'a [ChatLine],
    pub(super) streaming: Option<usize>,
    pub(super) status: &'a TurnStatus,
    pub(super) pending_user_rows: usize,
    pub(super) projected_result_rows: &'a BTreeSet<usize>,
    pub(super) first_turn_index: usize,
    pub(super) total_base_turns: usize,
    pub(super) router_meta: Option<&'a RouterMetaSnapshot>,
    pub(super) origin: &'a CachedOriginIndex,
    pub(super) boundary: &'a HistoryBoundaryIndex,
    pub(super) child_works: &'a [ChildWorkSummary],
}

pub(super) fn resolve_turn_range(
    direction: &ChatHistoryDirection,
    boundary: &HistoryBoundaryIndex,
    origin: &CachedOriginIndex,
    live: &HashMap<String, LiveSessionState>,
    child_ids: &[String],
    router_meta: Option<&RouterMetaSnapshot>,
    budget: (usize, usize),
) -> Result<(usize, usize), ChatHistoryWindowOutcome> {
    let (max_turns, max_bytes) = budget;
    let total = boundary.total_turns();
    match direction {
        ChatHistoryDirection::Latest => {
            if total == 0 {
                return Ok((0, 0));
            }
            Ok(take_backward_from(boundary, total, max_turns, max_bytes))
        }
        ChatHistoryDirection::Before(anchor) => {
            let Some(anchor_turn) = resolve_anchor_turn(
                anchor,
                boundary,
                origin,
                live,
                child_ids,
                router_meta,
            ) else {
                return Err(ChatHistoryWindowOutcome::AnchorMissing);
            };
            if anchor_turn == 0 {
                return Ok((0, 0));
            }
            Ok(take_backward_from(
                boundary,
                anchor_turn,
                max_turns,
                max_bytes,
            ))
        }
        ChatHistoryDirection::After(anchor) => {
            let Some(anchor_turn) = resolve_anchor_turn(
                anchor,
                boundary,
                origin,
                live,
                child_ids,
                router_meta,
            ) else {
                return Err(ChatHistoryWindowOutcome::AnchorMissing);
            };
            let start = (anchor_turn + 1).min(total);
            if start >= total {
                return Ok((total, total));
            }
            Ok(take_forward_from(boundary, start, max_turns, max_bytes))
        }
        ChatHistoryDirection::Around(anchor) => {
            let Some(center) = resolve_anchor_turn(
                anchor,
                boundary,
                origin,
                live,
                child_ids,
                router_meta,
            ) else {
                return Err(ChatHistoryWindowOutcome::TargetMissing);
            };
            if total == 0 {
                return Ok((0, 0));
            }
            let half = max_turns / 2;
            let mut first = center.saturating_sub(half);
            let end = (first + max_turns).min(total);
            if end - first < max_turns {
                first = end.saturating_sub(max_turns);
            }
            let mut used = boundary.turn_bytes[center];
            let mut lo = center;
            let mut hi = center + 1;
            while lo > first || hi < end {
                let mut grew = false;
                if lo > first {
                    let next_b = boundary.turn_bytes[lo - 1];
                    if used.saturating_add(next_b) <= max_bytes {
                        used += next_b;
                        lo -= 1;
                        grew = true;
                    }
                }
                if hi < end {
                    let next_b = boundary.turn_bytes[hi];
                    if used.saturating_add(next_b) <= max_bytes {
                        used += next_b;
                        hi += 1;
                        grew = true;
                    }
                }
                if !grew {
                    break;
                }
            }
            Ok((lo, hi))
        }
        ChatHistoryDirection::Range {
            first_turn,
            end_turn,
        } => {
            let f = (*first_turn).min(total);
            let e = (*end_turn).min(total).max(f);
            Ok((f, e))
        }
    }
}

fn take_backward_from(
    boundary: &HistoryBoundaryIndex,
    end_exclusive: usize,
    max_turns: usize,
    max_bytes: usize,
) -> (usize, usize) {
    let mut first = end_exclusive;
    let mut used = 0_usize;
    let floor = end_exclusive.saturating_sub(max_turns);
    while first > floor {
        let next = first - 1;
        let b = boundary.turn_bytes[next];
        if first < end_exclusive && used.saturating_add(b) > max_bytes {
            break;
        }
        used = used.saturating_add(b);
        first = next;
    }
    (first, end_exclusive)
}

fn take_forward_from(
    boundary: &HistoryBoundaryIndex,
    start: usize,
    max_turns: usize,
    max_bytes: usize,
) -> (usize, usize) {
    let total = boundary.total_turns();
    let ceil = start.saturating_add(max_turns).min(total);
    let mut end = start;
    let mut used = 0_usize;
    while end < ceil {
        let b = boundary.turn_bytes[end];
        if end > start && used.saturating_add(b) > max_bytes {
            break;
        }
        used = used.saturating_add(b);
        end += 1;
    }
    (start, end)
}

pub(super) fn resolve_card_origin_turn(
    work_id: &str,
    receipt_id: Option<&str>,
    boundary: &HistoryBoundaryIndex,
    origin: &CachedOriginIndex,
    router_meta: Option<&RouterMetaSnapshot>,
) -> Option<usize> {
    if let Some(turn) = boundary.work_turns.resolve(work_id, receipt_id) {
        return Some(turn);
    }
    if let Some(receipt) = receipt_id
        && let Some(meta) = router_meta
        && let Some(orig) = meta
            .dispatch_requests
            .values()
            .find(|r| r.worker_id == work_id && r.receipt_id == receipt)
            .and_then(|r| r.origin_message_id.as_deref())
    {
        return origin.origin_to_turn.get(orig).copied();
    }
    None
}

fn resolve_anchor_turn(
    anchor: &ChatHistoryAnchor,
    boundary: &HistoryBoundaryIndex,
    origin: &CachedOriginIndex,
    live: &HashMap<String, LiveSessionState>,
    child_ids: &[String],
    router_meta: Option<&RouterMetaSnapshot>,
) -> Option<usize> {
    let total = boundary.total_turns();
    match anchor {
        ChatHistoryAnchor::TurnIndex(t) => (*t < total).then_some(*t),
        ChatHistoryAnchor::Message { kind, id } => {
            let trimmed = id.trim();
            if trimmed.is_empty() {
                return None;
            }
            if *kind == Some(ChatHistoryRowKind::Artifact) {
                return resolve_anchor_turn(
                    &ChatHistoryAnchor::Artifact(trimmed.to_owned()),
                    boundary,
                    origin,
                    live,
                    child_ids,
                    router_meta,
                );
            }
            if *kind == Some(ChatHistoryRowKind::Verification) {
                return resolve_anchor_turn(
                    &ChatHistoryAnchor::Verification {
                        report_id: trimmed.to_owned(),
                        artifact_path: String::new(),
                    },
                    boundary,
                    origin,
                    live,
                    child_ids,
                    router_meta,
                );
            }
            let direct = match kind {
                Some(k) => boundary.find_line_by_kind_id(*k, trimmed),
                None => boundary.find_message_line(trimmed),
            };
            if let Some(ix) = direct {
                return boundary.line_to_turn(ix);
            }
            if matches!(kind, None | Some(ChatHistoryRowKind::Assistant))
                && let Some(meta) = router_meta
            {
                for qr in &meta.question_results {
                    if !qr.delivered_to_chat || qr.delivered_via_router_message
                    {
                        continue;
                    }
                    let qr_id =
                        qr.delivered_router_message_id.as_deref().unwrap_or("");
                    let matches_qsum = trimmed
                        .strip_prefix("qsum:")
                        .and_then(|rest| rest.rsplit_once(":v"))
                        .filter(|(_, ver)| {
                            !ver.is_empty()
                                && ver.bytes().all(|b| b.is_ascii_digit())
                        })
                        .is_some_and(|(keys, _)| {
                            keys.split('+').any(|rk| rk == qr.result_key)
                        });
                    let matches_id = qr_id == trimmed
                        || trimmed
                            .strip_prefix("qres:")
                            .is_some_and(|rk| rk == qr.result_key)
                        || matches_qsum;
                    if matches_id {
                        if let Some(orig) = qr.origin_message_id.as_deref() {
                            return origin
                                .origin_to_turn
                                .get(orig)
                                .copied()
                                .filter(|&t| t < total);
                        }
                        if qr.legacy_fallback && total > 0 {
                            return Some(total - 1);
                        }
                    }
                }
            }
            None
        }
        ChatHistoryAnchor::Artifact(aid) => {
            if let Some(ix) =
                boundary.find_line_by_kind_id(ChatHistoryRowKind::Artifact, aid)
            {
                return boundary.line_to_turn(ix);
            }
            for cid in child_ids {
                if let Some(child) = live.get(cid)
                    && child.projection.lines.iter().any(|l| {
                        matches!(l, ChatLine::Artifact { artifact_id } if artifact_id == aid)
                    })
                {
                    let receipt = child
                        .card_receipts
                        .get(&artifact_receipt_key(aid))
                        .map(String::as_str);
                    if let Some(t) = resolve_card_origin_turn(
                        cid,
                        receipt,
                        boundary,
                        origin,
                        router_meta,
                    )
                    .filter(|&t| t < total)
                    {
                        return Some(t);
                    }
                }
            }
            if let Some(meta) = router_meta {
                for qr in &meta.question_results {
                    if qr.is_error
                        || qr.legacy_fallback
                        || !qr.delivered_to_chat
                    {
                        continue;
                    }
                    if qr.artifact_ids.iter().any(|a| a == aid) {
                        if let Some(orig) = qr.origin_message_id.as_deref() {
                            return origin
                                .origin_to_turn
                                .get(orig)
                                .copied()
                                .filter(|&t| t < total);
                        }
                        if qr.result_key.starts_with("paste:") && total > 0 {
                            return Some(total - 1);
                        }
                    }
                }
            }
            None
        }
        ChatHistoryAnchor::Verification {
            report_id,
            artifact_path,
        } => {
            let trimmed_id = report_id.trim();
            let trimmed_path = artifact_path.trim();
            if !trimmed_id.is_empty() {
                let key = verification_dedup_key(trimmed_id, trimmed_path);
                if let Some(&ix) = boundary.report_last_line.get(&key) {
                    return boundary.line_to_turn(ix);
                }
            }
            let path_key = (!trimmed_path.is_empty())
                .then(|| verification_dedup_key("", trimmed_path));
            if let Some(ref pk) = path_key
                && let Some(&ix) = boundary.report_last_line_by_path.get(pk)
            {
                return boundary.line_to_turn(ix);
            }
            for cid in child_ids {
                let Some(child) = live.get(cid) else {
                    continue;
                };
                for line in &child.projection.lines {
                    if let ChatLine::Verification {
                        report_id: rid,
                        artifact_path: ap,
                        ..
                    } = line
                        && ((!trimmed_id.is_empty()
                            && rid.trim() == trimmed_id)
                            || path_key.as_ref().is_some_and(|pk| {
                                !ap.trim().is_empty()
                                    && verification_dedup_key("", ap.trim())
                                        == *pk
                            }))
                    {
                        let receipt = child
                            .card_receipts
                            .get(&verification_receipt_key(rid, ap))
                            .map(String::as_str);
                        if let Some(t) = resolve_card_origin_turn(
                            cid,
                            receipt,
                            boundary,
                            origin,
                            router_meta,
                        )
                        .filter(|&t| t < total)
                        {
                            return Some(t);
                        }
                    }
                }
            }
            None
        }
    }
}

pub(super) fn is_valid_committed_artifact(
    store: &ArtifactStore,
    aid: &str,
) -> bool {
    store.get(aid).ok().flatten().is_some_and(|item| {
        item.available
            && !item.corrupt
            && matches!(
                item.manifest.publication_state,
                PublicationState::Committed
            )
            && !item.manifest.superseded
            && item.preference.trashed_at_ms.is_none()
    })
}

pub(super) enum SummaryCardOp {
    /// Insert a newly surfaced card at `turn` (`None` = unanchored tail paste).
    Insert { turn: Option<usize>, line: ChatLine },
    /// Replace the last matching base `ChatLine::Verification` in place so
    /// prefix and same-turn chronological order match `chat_history`.
    ReplaceBaseVerification {
        dedup_key: String,
        turn: Option<usize>,
        line: ChatLine,
    },
}

pub(super) fn project_child_and_qr_cards(
    input: &CardProjectInput<'_>,
    rows: &mut Vec<ChatLine>,
    tracked_result_rows: &mut BTreeSet<usize>,
) -> Vec<SummaryCardOp> {
    let has_qr_artifacts = input.meta.question_results.iter().any(|qr| {
        !qr.is_error
            && !qr.legacy_fallback
            && qr.delivered_to_chat
            && !qr.artifact_ids.is_empty()
    });
    if input.child_lines.is_empty() && !has_qr_artifacts {
        return Vec::new();
    }
    let user_positions: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter_map(|(idx, line)| {
            matches!(line, ChatLine::User { .. }).then_some(idx)
        })
        .collect();
    let mut added_artifacts: BTreeSet<String> = BTreeSet::new();
    #[derive(Clone, Copy)]
    enum Slot {
        BaseInWindow(usize, Option<usize>),
        BaseOffWindow(Option<usize>),
        ChildTurn(usize, usize, Option<usize>),
        ChildOffWindow(Option<usize>),
    }
    let mut seen_reports: HashMap<String, Slot> = HashMap::new();
    for (key, &src_ix) in &input.boundary.report_last_line {
        let base_turn = input.boundary.line_to_turn(src_ix);
        if src_ix >= input.slice_start_line
            && src_ix < input.slice_end_line
            && let Some(local_ix) = rows.iter().enumerate().rev().find_map(
                |(i, l)| {
                    matches!(
                        l,
                        ChatLine::Verification { report_id, artifact_path, .. }
                            if verification_dedup_key(report_id, artifact_path) == *key
                    )
                    .then_some(i)
                },
            )
        {
            seen_reports
                .insert(key.clone(), Slot::BaseInWindow(local_ix, base_turn));
        } else {
            seen_reports.insert(key.clone(), Slot::BaseOffWindow(base_turn));
        }
    }
    let mut turn_inserts: Vec<Vec<(ChatLine, bool)>> =
        vec![Vec::new(); user_positions.len()];
    let mut tail_inserts: Vec<(ChatLine, bool)> = Vec::new();
    let mut summary_cards: Vec<SummaryCardOp> = Vec::new();

    for child in input.child_lines {
        for line in &child.card_lines {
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
                    let key = verification_dedup_key(report_id, artifact_path);
                    let receipt = child
                        .card_receipts
                        .get(&verification_receipt_key(
                            report_id,
                            artifact_path,
                        ))
                        .map(String::as_str);
                    let Some(target_turn) = resolve_card_origin_turn(
                        &child.child_id,
                        receipt,
                        input.boundary,
                        input.origin,
                        Some(input.meta),
                    )
                    .filter(|&t| t < input.total_turns) else {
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
                        source_session_id: Some(child.child_id.clone()),
                    };
                    match seen_reports.get(&key).copied() {
                        Some(Slot::BaseInWindow(ix, existing_turn)) => {
                            rows[ix] = card.clone();
                            if input.need_summary {
                                summary_cards.push(
                                    SummaryCardOp::ReplaceBaseVerification {
                                        dedup_key: key,
                                        turn: existing_turn,
                                        line: card,
                                    },
                                );
                            }
                        }
                        Some(Slot::BaseOffWindow(existing_turn)) => {
                            if input.need_summary {
                                summary_cards.push(
                                    SummaryCardOp::ReplaceBaseVerification {
                                        dedup_key: key,
                                        turn: existing_turn,
                                        line: card,
                                    },
                                );
                            }
                        }
                        Some(Slot::ChildTurn(lt, p, sum_ix)) => {
                            turn_inserts[lt][p] = (card.clone(), false);
                            if let Some(si) = sum_ix {
                                summary_cards[si] = SummaryCardOp::Insert {
                                    turn: Some(input.first_turn + lt),
                                    line: card,
                                };
                            }
                        }
                        Some(Slot::ChildOffWindow(sum_ix)) => {
                            if let Some(si) = sum_ix
                                && let SummaryCardOp::Insert {
                                    line: ref mut dst,
                                    ..
                                } = summary_cards[si]
                            {
                                *dst = card;
                            }
                        }
                        None => {
                            let sum_ix = input.need_summary.then(|| {
                                let si = summary_cards.len();
                                summary_cards.push(SummaryCardOp::Insert {
                                    turn: Some(target_turn),
                                    line: card.clone(),
                                });
                                si
                            });
                            if target_turn >= input.first_turn
                                && target_turn < input.end_turn
                            {
                                let lt = target_turn - input.first_turn;
                                let p = turn_inserts[lt].len();
                                turn_inserts[lt].push((card, false));
                                seen_reports.insert(
                                    key,
                                    Slot::ChildTurn(lt, p, sum_ix),
                                );
                            } else {
                                seen_reports
                                    .insert(key, Slot::ChildOffWindow(sum_ix));
                            }
                        }
                    }
                }
                ChatLine::Artifact { artifact_id } => {
                    let receipt = child
                        .card_receipts
                        .get(&artifact_receipt_key(artifact_id))
                        .map(String::as_str);
                    let Some(target_turn) = resolve_card_origin_turn(
                        &child.child_id,
                        receipt,
                        input.boundary,
                        input.origin,
                        Some(input.meta),
                    )
                    .filter(|&t| t < input.total_turns) else {
                        continue;
                    };
                    if input.boundary.artifact_ids.contains(artifact_id)
                        || !added_artifacts.insert(artifact_id.clone())
                    {
                        continue;
                    }
                    let card = ChatLine::Artifact {
                        artifact_id: artifact_id.clone(),
                    };
                    if input.need_summary {
                        summary_cards.push(SummaryCardOp::Insert {
                            turn: Some(target_turn),
                            line: card.clone(),
                        });
                    }
                    if target_turn >= input.first_turn
                        && target_turn < input.end_turn
                    {
                        turn_inserts[target_turn - input.first_turn]
                            .push((card, false));
                    }
                }
                _ => {}
            }
        }
    }

    if let Some(store) = input.artifact_store {
        let mut paste_seen_off_window: HashMap<
            Option<usize>,
            BTreeSet<String>,
        > = HashMap::new();
        for qr in &input.meta.question_results {
            if qr.is_error || qr.legacy_fallback || !qr.delivered_to_chat {
                continue;
            }
            let is_paste = qr.result_key.starts_with("paste:");
            let target_turn = if is_paste && qr.origin_message_id.is_none() {
                None
            } else {
                let Some(turn) = qr
                    .origin_message_id
                    .as_deref()
                    .and_then(|o| input.origin.origin_to_turn.get(o).copied())
                    .filter(|&t| t < input.total_turns)
                else {
                    continue;
                };
                Some(turn)
            };
            for aid in &qr.artifact_ids {
                let already_here = if is_paste {
                    match target_turn {
                        Some(t)
                            if t >= input.first_turn && t < input.end_turn =>
                        {
                            let lt = t - input.first_turn;
                            let seg_start = user_positions[lt];
                            let seg_end = user_positions
                                .get(lt + 1)
                                .copied()
                                .unwrap_or(rows.len());
                            rows[seg_start..seg_end].iter().any(|l| {
                                matches!(l, ChatLine::Artifact { artifact_id } if artifact_id == aid)
                            }) || turn_inserts[lt].iter().any(|(l, _)| {
                                matches!(l, ChatLine::Artifact { artifact_id } if artifact_id == aid)
                            })
                        }
                        None if input.include_tail => {
                            tail_inserts.iter().any(|(l, _)| {
                                matches!(l, ChatLine::Artifact { artifact_id } if artifact_id == aid)
                            })
                        }
                        other => paste_seen_off_window
                            .get(&other)
                            .is_some_and(|s| s.contains(aid)),
                    }
                } else {
                    input.boundary.artifact_ids.contains(aid)
                        || added_artifacts.contains(aid)
                };
                let in_window = matches!(
                    target_turn,
                    Some(t) if t >= input.first_turn && t < input.end_turn
                ) || (target_turn.is_none()
                    && input.include_tail);
                if already_here {
                    continue;
                }
                if !in_window && !input.need_summary {
                    // Always record `aid` in `added_artifacts` (matching
                    // `chat_projection.rs`, where `paste:` QRs also insert into
                    // `seen_artifacts` and suppress later non-paste QRs):
                    // either `aid` is valid (claimed off-window) or invalid
                    // (rejected everywhere).
                    added_artifacts.insert(aid.clone());
                    if is_paste {
                        paste_seen_off_window
                            .entry(target_turn)
                            .or_default()
                            .insert(aid.clone());
                    }
                    continue;
                }
                if is_valid_committed_artifact(store, aid) {
                    added_artifacts.insert(aid.clone());
                    let card = ChatLine::Artifact {
                        artifact_id: aid.clone(),
                    };
                    if input.need_summary {
                        summary_cards.push(SummaryCardOp::Insert {
                            turn: target_turn,
                            line: card.clone(),
                        });
                    }
                    match target_turn {
                        Some(t)
                            if t >= input.first_turn && t < input.end_turn =>
                        {
                            turn_inserts[t - input.first_turn]
                                .push((card, false));
                        }
                        None if input.include_tail => {
                            tail_inserts.push((card, false));
                        }
                        other => {
                            paste_seen_off_window
                                .entry(other)
                                .or_default()
                                .insert(aid.clone());
                        }
                    }
                }
            }
        }
    }

    splice_turn_inserts(
        rows,
        &user_positions,
        turn_inserts,
        tail_inserts,
        tracked_result_rows,
    );
    summary_cards
}

/// Merges base deliverable rows with projected child/QR cards in chronological
/// turn order, inserting one minimal `ChatLine::User` separator per distinct
/// turn so `settlement::collect_settled_entries` matches full-history semantics.
pub(super) fn build_sparse_summary_lines(
    mut base: Vec<(Option<usize>, ChatLine)>,
    extra: Vec<SummaryCardOp>,
) -> Vec<ChatLine> {
    let mut inserts: Vec<(Option<usize>, ChatLine)> = Vec::new();
    for op in extra {
        match op {
            SummaryCardOp::Insert { turn, line } => inserts.push((turn, line)),
            SummaryCardOp::ReplaceBaseVerification {
                dedup_key,
                turn,
                line,
            } => {
                if let Some(slot) = base.iter_mut().rev().find(|(t, l)| {
                    *t == turn
                        && matches!(
                            l,
                            ChatLine::Verification { report_id, artifact_path, .. }
                                if verification_dedup_key(report_id, artifact_path) == dedup_key
                        )
                }) {
                    slot.1 = line;
                }
            }
        }
    }
    let mut tagged: Vec<(usize, Option<usize>, ChatLine)> =
        Vec::with_capacity(base.len() + inserts.len());
    for (t, line) in base {
        let key = t.map_or(0, |turn| turn.saturating_add(1));
        tagged.push((key, t, line));
    }
    if !inserts.is_empty() {
        for (t, line) in inserts {
            let key = t.map_or(usize::MAX, |turn| turn.saturating_add(1));
            tagged.push((key, t, line));
        }
        tagged.sort_by_key(|(key, _, _)| *key);
    }
    let mut out = Vec::with_capacity(tagged.len() + 8);
    let mut last_turn: Option<usize> = None;
    for (_, turn, line) in tagged {
        if let Some(t) = turn
            && last_turn != Some(t)
        {
            out.push(ChatLine::User {
                text: String::new(),
                message_id: None,
                submission: None,
            });
            last_turn = Some(t);
        }
        out.push(line);
    }
    out
}

pub(super) fn compute_pending_router_followups(
    meta: &RouterMetaSnapshot,
    origin: &CachedOriginIndex,
    projected_counts: &HashMap<String, usize>,
) -> Vec<ChatLine> {
    if meta.pending_router_followups.is_empty() {
        return Vec::new();
    }
    let mut extra_projected: HashMap<&str, usize> = HashMap::new();
    for followup in &meta.pending_router_followups {
        let key = followup.text.trim();
        extra_projected.entry(key).or_insert_with(|| {
            let proj = projected_counts.get(key).copied().unwrap_or(0);
            let committed = origin
                .committed_user_text_counts
                .get(key)
                .copied()
                .unwrap_or(0);
            proj.saturating_sub(committed)
        });
    }
    let mut out = Vec::new();
    for followup in &meta.pending_router_followups {
        if origin.user_msg_ids.contains(&followup.submission_id) {
            continue;
        }
        let key = followup.text.trim();
        if let Some(rem) = extra_projected.get_mut(key)
            && *rem > 0
        {
            *rem -= 1;
            continue;
        }
        out.push(ChatLine::User {
            text: followup.text.clone(),
            message_id: Some(followup.submission_id.clone()),
            submission: followup.submission.clone().map(Box::new),
        });
    }
    out
}

pub(super) fn classify_window_rows(
    input: &WindowClassifyInput<'_>,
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
    let mut works_by_turn: HashMap<usize, Vec<&ChildWorkSummary>> =
        HashMap::new();
    if !input.child_works.is_empty()
        && let Some(meta) = input.router_meta
    {
        for work in input.child_works {
            let child_info = meta.child_meta.get(&work.work_id);
            let origin_opt = meta
                .dispatch_requests
                .values()
                .find(|d| d.worker_id == work.work_id)
                .and_then(|d| d.origin_message_id.clone())
                .or_else(|| child_info.and_then(|c| c.default_origin.clone()));
            let turn_opt = match origin_opt.as_deref() {
                Some(orig) => input.origin.origin_to_turn.get(orig).copied(),
                None if child_info.is_some_and(|c| c.is_legacy_unversioned) => {
                    input
                        .boundary
                        .work_turns
                        .latest_by_work
                        .get(&work.work_id)
                        .copied()
                }
                None => None,
            };
            if let Some(t) = turn_opt
                && t < input.total_base_turns + input.pending_user_rows
            {
                works_by_turn.entry(t).or_default().push(work);
            }
        }
    }

    let mut cards_by_turn: HashMap<usize, Vec<(String, String)>> =
        HashMap::new();
    if let Some(meta) = input.router_meta {
        for card in &meta.pending_cards {
            let cid = card.card_id().to_owned();
            if let Some(t) = meta
                .card_origins
                .get(&cid)
                .and_then(|o| input.origin.origin_to_turn.get(o).copied())
            {
                cards_by_turn
                    .entry(t)
                    .or_default()
                    .push((cid, attention::pending_card_summary_title(card)));
            }
        }
        for (&t, works) in &works_by_turn {
            for w in works {
                for card in &w.pending_cards {
                    let cid = card.card_id().to_owned();
                    let t_resolved =
                        if let Some(orig) = meta.card_origins.get(&cid) {
                            let Some(turn) =
                                input.origin.origin_to_turn.get(orig).copied()
                            else {
                                continue;
                            };
                            turn
                        } else {
                            t
                        };
                    cards_by_turn.entry(t_resolved).or_default().push((
                        cid,
                        attention::pending_card_summary_title(card),
                    ));
                }
            }
        }
    }

    let mut results_by_turn: HashMap<usize, Vec<&QuestionResultRecord>> =
        HashMap::new();
    if let Some(meta) = input.router_meta {
        for res in &meta.question_results {
            if res.legacy_fallback || !res.delivered_to_chat {
                continue;
            }
            if let Some(t) = res
                .origin_message_id
                .as_deref()
                .and_then(|o| input.origin.origin_to_turn.get(o).copied())
                .filter(|&t| t < input.total_base_turns)
            {
                results_by_turn.entry(t).or_default().push(res);
            }
        }
    }

    let unprinted_followups: Vec<&str> = if input.pending_user_rows > 0
        && let Some(meta) = input.router_meta
    {
        meta.pending_router_followups
            .iter()
            .filter(|item| {
                !input.origin.user_msg_ids.contains(&item.submission_id)
            })
            .map(|item| item.submission_id.as_str())
            .collect()
    } else {
        Vec::new()
    };

    for (local_turn, &start) in user_positions.iter().enumerate() {
        let global_turn = input.first_turn_index + local_turn;
        let end = user_positions
            .get(local_turn + 1)
            .copied()
            .unwrap_or(input.rows.len());
        let is_pending_followup = start >= active_turn_end;
        let origin_msg_id = input
            .origin
            .turn_message_ids
            .get(global_turn)
            .cloned()
            .or_else(|| {
                if !is_pending_followup {
                    return None;
                }
                let fu_idx = global_turn.saturating_sub(input.total_base_turns);
                unprinted_followups.get(fu_idx).map(|s| (*s).to_owned())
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
                    && global_turn + 1 == input.total_base_turns,
                is_pending_followup,
                global_turn,
                origin_msg_id,
                projected_result_rows: input.projected_result_rows,
                turn_works: works_by_turn
                    .get(&global_turn)
                    .map_or(&[][..], Vec::as_slice),
                turn_cards: cards_by_turn
                    .get(&global_turn)
                    .map_or(&[][..], Vec::as_slice),
                turn_results: results_by_turn
                    .get(&global_turn)
                    .map_or(&[][..], Vec::as_slice),
                in_legacy_work_event_turns: input
                    .origin
                    .legacy_work_event_turns
                    .contains(&global_turn),
            },
            &mut roles,
            &mut statuses,
        );
    }
    (roles, statuses)
}
