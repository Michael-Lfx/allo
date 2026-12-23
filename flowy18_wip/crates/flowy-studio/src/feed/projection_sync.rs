//! History-to-projection reconciliation, incremental row diffing with typed
//! identity reuse, session-switch heavy-resource eviction, and stable fold
//! expansion for `ChatFeed`.

use std::collections::{HashMap, HashSet, VecDeque};

use flowy_agent::{
    ChatHistory, ChatHistoryRowKind, ChatHistoryWindow, ChatLine,
    QuestionTurnStatus, TurnStatus,
};
use gpui::{Context, ListAlignment, ListState, px};

use super::ChatFeed;
use super::reading_anchor::{
    capture_visible_anchor, count_logical_turns, line_stable_key,
    resolve_anchor_index,
};
use crate::history::Projection;

/// Maximum number of sessions whose lightweight reading anchor and fold keys
/// are retained in memory (heavy row entities are evicted on every switch).
const MAX_RETAINED_SESSION_ANCHORS: usize = 256;

/// A tool call has a real domain identity; streamed prose keeps its row
/// identity while its text grows.
fn same_row_kind(old: &ChatLine, new: &ChatLine) -> bool {
    match (old, new) {
        (
            ChatLine::ToolCall { call_id: old, .. },
            ChatLine::ToolCall { call_id: new, .. },
        )
        | (
            ChatLine::Artifact { artifact_id: old },
            ChatLine::Artifact { artifact_id: new },
        )
        | (
            ChatLine::User {
                message_id: Some(old),
                ..
            },
            ChatLine::User {
                message_id: Some(new),
                ..
            },
        )
        | (
            ChatLine::Assistant {
                message_id: Some(old),
                ..
            },
            ChatLine::Assistant {
                message_id: Some(new),
                ..
            },
        ) => old == new,
        (
            ChatLine::Verification {
                report_id: old_id,
                artifact_path: old_path,
                ..
            },
            ChatLine::Verification {
                report_id: new_id,
                artifact_path: new_path,
                ..
            },
        ) => old_id == new_id && old_path == new_path,
        (
            ChatLine::AutomationResult {
                meta: Some(old), ..
            },
            ChatLine::AutomationResult {
                meta: Some(new), ..
            },
        ) => old.run_id == new.run_id,
        _ => std::mem::discriminant(old) == std::mem::discriminant(new),
    }
}

pub(in crate::feed) const fn line_affects_deliverables_cache(
    line: &ChatLine,
) -> bool {
    match line {
        ChatLine::User { .. }
        | ChatLine::FileChange { .. }
        | ChatLine::FileChanges { .. }
        | ChatLine::Artifact { .. }
        | ChatLine::Verification { .. }
        | ChatLine::ToolResult { is_error: true, .. } => true,
        ChatLine::Assistant { .. }
        | ChatLine::AutomationResult { .. }
        | ChatLine::ArtifactText { .. }
        | ChatLine::Reminder { .. }
        | ChatLine::Reasoning { .. }
        | ChatLine::Tool { .. }
        | ChatLine::ToolCall { .. }
        | ChatLine::ToolResult {
            is_error: false, ..
        }
        | ChatLine::Status { .. }
        | ChatLine::TaskReceipt { .. } => false,
    }
}

fn stable_turn_key_for_user(line: &ChatLine, global_turn: usize) -> String {
    if let ChatLine::User {
        message_id: Some(id),
        ..
    } = line
        && !id.trim().is_empty()
    {
        return format!("msg:{id}");
    }
    format!("turn:{global_turn}")
}

fn stable_turn_key_for_source_row(
    rows: &[ChatLine],
    first_turn: usize,
    source_ix: usize,
) -> Option<String> {
    if source_ix >= rows.len() {
        return None;
    }
    let mut local_turn = 0_usize;
    let mut owning: Option<(usize, &ChatLine)> = None;
    for line in rows.iter().take(source_ix + 1) {
        if matches!(line, ChatLine::User { .. }) {
            owning = Some((first_turn + local_turn, line));
            local_turn += 1;
        }
    }
    let (global_turn, user_line) = owning?;
    Some(stable_turn_key_for_user(user_line, global_turn))
}

/// Maps persisted stable turn keys (`msg:<id>` / `turn:<global_turn>`) onto
/// every non-`User` source index in that turn so `Projection::build_live_with_roles`
/// keeps folds expanded even when older turns are prepended or evicted.
fn local_expanded_source_indices(
    rows: &[ChatLine],
    first_turn: usize,
    saved_keys: Option<&HashSet<String>>,
) -> Option<HashSet<usize>> {
    let saved = saved_keys.filter(|s| !s.is_empty())?;
    let mut out = HashSet::new();
    let mut local_turn = 0_usize;
    let mut current_expanded = false;
    for (ix, line) in rows.iter().enumerate() {
        if matches!(line, ChatLine::User { .. }) {
            let key = stable_turn_key_for_user(line, first_turn + local_turn);
            current_expanded = saved.contains(&key);
            local_turn += 1;
        } else if current_expanded {
            out.insert(ix);
        }
    }
    (!out.is_empty()).then_some(out)
}

impl ChatFeed {
    pub(in crate::feed) fn touch_session_lru(&mut self, session: &str) {
        if session.is_empty() {
            return;
        }
        if let Some(pos) = self.session_lru.iter().position(|s| s == session) {
            self.session_lru.remove(pos);
        }
        self.session_lru.push_back(session.to_owned());
        while self.session_lru.len() > MAX_RETAINED_SESSION_ANCHORS {
            let Some(oldest) = self.session_lru.pop_front() else {
                break;
            };
            if oldest != self.session {
                self.reading_states.remove(&oldest);
                self.expanded_turn_keys.remove(&oldest);
                self.expanded_fold_sections.remove(&oldest);
            }
        }
    }

    pub(in crate::feed) fn rebuild_user_turn_ordinals(&mut self) {
        self.user_turn_ordinals.clear();
        if !self.section_row_turns.is_empty() {
            for (idx, line) in self.lines.iter().enumerate() {
                let is_collapsed_bar = self
                    .section_bars
                    .get(&idx)
                    .is_some_and(|bar| !bar.expanded);
                if matches!(line, ChatLine::User { .. })
                    && !is_collapsed_bar
                    && let Some(Some(ord)) = self.section_row_turns.get(idx)
                {
                    self.user_turn_ordinals.insert(idx, *ord);
                }
            }
            return;
        }
        let mut ord = self.window_first_turn;
        for (idx, line) in self.lines.iter().enumerate() {
            if matches!(line, ChatLine::User { .. }) {
                self.user_turn_ordinals.insert(idx, ord);
                ord += 1;
            }
        }
    }

    fn capture_outgoing_anchor(&mut self, record_turns: bool) {
        if self.session.is_empty() || self.lines.is_empty() {
            return;
        }
        let outgoing_top = self.list.logical_scroll_top();
        let outgoing_turns = self
            .global_reply_count_override
            .unwrap_or_else(|| count_logical_turns(&self.lines));
        let outgoing_anchor_turn = (outgoing_top.item_ix < self.lines.len())
            .then(|| self.global_turn_for_row(outgoing_top.item_ix))
            .flatten();
        let lines_ref = &self.lines;
        let row_ids_ref = &self.row_ids;
        let st = self.reading_states.entry(self.session.clone()).or_default();
        if outgoing_top.item_ix < lines_ref.len() {
            st.follow_bottom = false;
            capture_visible_anchor(
                st,
                outgoing_top,
                lines_ref,
                row_ids_ref,
                outgoing_anchor_turn,
            );
        }
        if record_turns {
            st.last_turn_count = outgoing_turns;
        }
        self.outgoing_anchor_captured = true;
    }

    /// Updates `last_turn_count` and `unread_turns` from an authoritative reply
    /// count. Returns `true` when `unread_turns` changed.
    fn reconcile_window_reply_counters(
        st: &mut super::reading_anchor::ReadingAnchorState,
        new_turns: usize,
        window_has_newer: bool,
        reset_floor: bool,
        allow_unread: bool,
    ) -> bool {
        let prev_turns = st.last_turn_count;
        let prev_unread = st.unread_turns;
        // Keep `last_turn_count` non-decreasing within the same turn count so
        // mid-turn `apply_text -> push_tool_call -> final reply` is counted once.
        st.last_turn_count = if reset_floor {
            new_turns
        } else {
            prev_turns.max(new_turns)
        };
        if st.follow_bottom && !window_has_newer {
            st.unread_turns = 0;
        } else if allow_unread && new_turns > prev_turns {
            st.unread_turns =
                st.unread_turns.saturating_add(new_turns - prev_turns);
        }
        st.unread_turns != prev_unread
    }

    /// Synchronizes an authoritative windowed snapshot from
    /// [`flowy_agent::AgentHandle::chat_history_window`].
    pub(crate) fn sync_window(
        &mut self,
        window: ChatHistoryWindow,
        is_paging_or_jump: bool,
        cx: &mut Context<'_, Self>,
    ) {
        let session_changed = self.session != window.session_id;
        if session_changed {
            // Capture the outgoing session's reading anchor *before* replacing
            // `window_first_turn` and `global_reply_count_override`.
            self.capture_outgoing_anchor(true);
            self.global_deliverables_lines = None;
        }
        self.window_total_turns_changed =
            !session_changed && window.total_turns != self.window_total_turns;
        self.window_edges_changed = !session_changed
            && (self.window_has_older != window.has_older
                || self.window_has_newer != window.has_newer);
        self.window_first_turn = window.first_turn_index;
        self.window_end_turn = window.end_turn_index;
        self.window_total_turns = window.total_turns;
        self.window_has_older = window.has_older;
        self.window_has_newer = window.has_newer;
        self.window_oldest_anchor = window.oldest_anchor;
        self.window_newest_anchor = window.newest_anchor;
        self.global_reply_count_override = Some(window.global_reply_count);
        self.global_running_tools = Some(window.global_running_tools);
        self.global_verifications = Some(window.global_verifications);
        self.window_total_source_lines = Some(window.total_source_lines);
        if let Some(summary) = window.summary {
            self.global_deliverables_lines = Some(summary.lines);
            self.deliverables_force_dirty = true;
        }
        if is_paging_or_jump || session_changed {
            self.suppress_unread_delta_once = true;
        }
        self.sync_history_inner(
            Some(window.session_id),
            window.history,
            window.child_activity,
            is_paging_or_jump,
            cx,
        );
    }

    /// Updates only global reply/unread/`has_newer` counters when the agent
    /// reports `ChatHistoryWindowOutcome::Unchanged` for the active window.
    pub(crate) fn sync_window_unchanged(
        &mut self,
        window: &ChatHistoryWindow,
        cx: &mut Context<'_, Self>,
    ) {
        if self.session != window.session_id {
            return;
        }
        let prev_total = self.window_total_turns;
        let edges_changed = self.window_has_older != window.has_older
            || self.window_has_newer != window.has_newer;
        self.window_total_turns = window.total_turns;
        self.window_has_older = window.has_older;
        self.window_has_newer = window.has_newer;
        self.global_reply_count_override = Some(window.global_reply_count);
        self.global_running_tools = Some(window.global_running_tools);
        self.global_verifications = Some(window.global_verifications);
        self.window_total_source_lines = Some(window.total_source_lines);
        let has_lines = !self.lines.is_empty();
        let has_newer = window.has_newer;
        let st = self.reading_states.entry(self.session.clone()).or_default();
        let reset_floor = window.total_turns != prev_total
            || (st.follow_bottom && !has_newer);
        let allow_unread = st.last_turn_count > 0 || has_lines;
        let unread_changed = Self::reconcile_window_reply_counters(
            st,
            window.global_reply_count,
            has_newer,
            reset_floor,
            allow_unread,
        );
        if unread_changed || edges_changed {
            cx.notify();
        }
    }

    pub(crate) fn sync_history(
        &mut self,
        session: Option<String>,
        history: ChatHistory,
        cx: &mut Context<'_, Self>,
    ) {
        if self.session != session.as_deref().unwrap_or_default() {
            self.capture_outgoing_anchor(true);
        }
        self.window_first_turn = 0;
        self.window_end_turn = 0;
        self.window_total_turns = 0;
        self.window_total_turns_changed = false;
        self.window_edges_changed = false;
        self.window_has_older = false;
        self.window_has_newer = false;
        self.window_oldest_anchor = None;
        self.window_newest_anchor = None;
        self.window_loading_older = false;
        self.window_loading_newer = false;
        self.window_error_older = false;
        self.window_error_newer = false;
        self.global_reply_count_override = None;
        self.global_running_tools = None;
        self.global_verifications = None;
        self.window_total_source_lines = None;
        self.global_deliverables_lines = None;
        self.sync_history_inner(session, history, HashMap::new(), false, cx);
    }

    pub(crate) fn sync_history_inner(
        &mut self,
        session: Option<String>,
        history: ChatHistory,
        activity: HashMap<String, flowy_agent::ChildActivitySnapshot>,
        is_paging_or_jump: bool,
        cx: &mut Context<'_, Self>,
    ) {
        let mut next_statuses: HashMap<usize, Vec<QuestionTurnStatus>> =
            HashMap::new();
        for status in &history.question_statuses {
            next_statuses
                .entry(status.turn_index)
                .or_default()
                .push(status.clone());
        }
        if session.as_deref() != Some(self.session.as_str()) {
            self.child_activity.clear();
        }
        let mut changed_status_turns =
            self.sync_child_activity(&history.question_statuses, activity, cx);
        for (turn, prev) in &self.turn_question_statuses {
            if next_statuses.get(turn) != Some(prev) {
                changed_status_turns.push(*turn);
            }
        }
        for (turn, next) in &next_statuses {
            if self.turn_question_statuses.get(turn) != Some(next)
                && !changed_status_turns.contains(turn)
            {
                changed_status_turns.push(*turn);
            }
        }
        self.turn_question_statuses = next_statuses;
        let same_session =
            session.as_deref().unwrap_or_default() == self.session;
        let top = self.list.logical_scroll_top();
        let anchor = (same_session && !is_paging_or_jump)
            .then(|| self.projection.source_rows.get(top.item_ix).copied())
            .flatten();
        let anchor = anchor.filter(|&source| {
            history.rows.get(source) == self.history.rows.get(source)
        });
        let previous = self.streaming_reply();
        let completed = matches!(history.status, TurnStatus::Completed);
        self.history = history;
        self.apply_projection(session, anchor, cx);
        if !same_session || !completed {
            self.finished_reply = None;
        } else if let Some(id) = previous
            && self.row_ids.contains(&id)
        {
            self.finished_reply = Some((id, std::time::Instant::now()));
        }
        if !changed_status_turns.is_empty() {
            let mut touched_any = false;
            for (&row_ix, &turn_ix) in &self.user_turn_ordinals {
                if changed_status_turns.contains(&turn_ix)
                    && row_ix < self.lines.len()
                {
                    self.list.remeasure_items(row_ix..row_ix + 1);
                    touched_any = true;
                }
            }
            if touched_any {
                cx.notify();
            }
        }
    }

    pub(in crate::feed) fn apply_projection(
        &mut self,
        session: Option<String>,
        hidden_anchor: Option<usize>,
        cx: &mut Context<'_, Self>,
    ) {
        let name = session.as_deref().unwrap_or_default();
        let local_expanded = local_expanded_source_indices(
            &self.history.rows,
            self.window_first_turn,
            self.expanded_turn_keys.get(name),
        );
        // Flat legacy histories use individual list rows as reading anchors.
        let legacy_expanded = local_expanded.as_ref().map(|keys| {
            keys.iter()
                .copied()
                .filter(|&ix| {
                    matches!(self.history.rows[ix], ChatLine::Tool { .. })
                })
                .collect()
        });
        let mut projection = Projection::build_live_with_roles(
            &self.history.rows,
            &self.history.roles,
            self.history
                .streaming
                .filter(|_| matches!(self.history.status, TurnStatus::Running)),
            !self.history.status.is_busy() || self.window_has_newer,
            self.history.pending_user_rows,
            legacy_expanded.as_ref(),
        );
        // The public timeline lives inside the anchor. Never expand raw
        // reasoning, tool parameters or result payloads into the message feed.
        if let Some(expanded) = local_expanded {
            for fold in projection.folds.values_mut() {
                fold.expanded = expanded.contains(&fold.key);
            }
        }
        if self.suppress_trailing_stopped
            && !self.window_has_newer
            && matches!(self.history.status, TurnStatus::Stopped)
            && projection.source_rows.last().is_some_and(|&idx| {
                matches!(
                    self.history.rows.get(idx),
                    Some(ChatLine::Status { text })
                        if text == "chat.status_stopped"
                )
            })
        {
            projection.source_rows.pop();
        }
        let boundaries = if self.fold_session == name {
            self.fold_boundaries.as_slice()
        } else {
            &[]
        };
        let next_layout = super::section_fold::apply_section_folds(
            &mut projection,
            &self.history.rows,
            self.window_first_turn,
            boundaries,
            self.expanded_fold_sections.get(name),
        );
        let bars_changed = next_layout.bars != self.section_bars;
        let bar_remeasure: Vec<usize> = if bars_changed {
            self.section_bars
                .keys()
                .chain(next_layout.bars.keys())
                .filter(|row| {
                    self.section_bars.get(row) != next_layout.bars.get(row)
                })
                .copied()
                .collect()
        } else {
            Vec::new()
        };
        let changed = projection != self.projection || bars_changed;
        let remeasure: Vec<_> = self
            .projection
            .streaming
            .into_iter()
            .chain(projection.streaming)
            .chain(
                self.projection
                    .folds
                    .keys()
                    .chain(projection.folds.keys())
                    .filter(|row| {
                        projection.folds.get(row)
                            != self.projection.folds.get(row)
                    })
                    .copied(),
            )
            .chain(
                self.projection
                    .fold_meta
                    .keys()
                    .chain(projection.fold_meta.keys())
                    .filter(|row| {
                        projection.fold_meta.get(row)
                            != self.projection.fold_meta.get(row)
                    })
                    .copied(),
            )
            .chain(
                self.projection
                    .ack_rows
                    .symmetric_difference(&projection.ack_rows)
                    .copied(),
            )
            .chain(
                self.projection
                    .process_rows
                    .symmetric_difference(&projection.process_rows)
                    .copied(),
            )
            .chain(bar_remeasure)
            .collect();
        let rows = projection
            .source_rows
            .iter()
            .map(|&index| self.history.rows[index].clone())
            .collect();
        self.projection = projection;
        self.section_bars = next_layout.bars;
        self.section_row_turns = next_layout.row_turns;
        self.sync_rows(session, rows, cx);
        if let Some(&row) =
            hidden_anchor.and_then(|source| self.projection.hidden.get(&source))
        {
            self.list.scroll_to(gpui::ListOffset {
                item_ix: row,
                offset_in_item: px(0.),
            });
        }
        if changed {
            for row in
                remeasure.into_iter().filter(|&row| row < self.lines.len())
            {
                self.list.remeasure_items(row..row + 1);
            }
            cx.notify();
        }
    }

    pub(in crate::feed) fn set_turn_expanded(
        &mut self,
        key: usize,
        show: bool,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(stable_key) = stable_turn_key_for_source_row(
            &self.history.rows,
            self.window_first_turn,
            key,
        ) else {
            return;
        };
        let session_name = self.session.clone();
        self.touch_session_lru(&session_name);
        let expanded = self.expanded_turn_keys.entry(session_name).or_default();
        let changed = if show {
            expanded.insert(stable_key)
        } else {
            expanded.remove(&stable_key)
        };
        if !changed {
            return;
        }
        let top = self.list.logical_scroll_top();
        let source = self.projection.source_rows.get(top.item_ix).copied();
        self.apply_projection(Some(self.session.clone()), source, cx);
        if let Some(index) = source.and_then(|source| {
            self.projection
                .source_rows
                .iter()
                .position(|&row| row == source)
        }) {
            let restored = gpui::ListOffset {
                item_ix: index,
                offset_in_item: if self
                    .projection
                    .folds
                    .get(&index)
                    .is_some_and(|fold| !fold.expanded)
                {
                    px(0.)
                } else {
                    top.offset_in_item
                },
            };
            self.list.scroll_to(restored);
            self.last_seen_scroll_top = Some(restored);
        }
    }

    pub(in crate::feed) fn sync_rows(
        &mut self,
        session: Option<String>,
        lines: Vec<ChatLine>,
        cx: &mut Context<'_, Self>,
    ) {
        let session = session.unwrap_or_default();
        let changed_session = self.session != session;
        let already_captured =
            std::mem::take(&mut self.outgoing_anchor_captured);
        if changed_session {
            if !already_captured {
                self.capture_outgoing_anchor(!self.suppress_unread_delta_once);
                self.outgoing_anchor_captured = false;
            }
            // Evict ALL heavy resources for the outgoing session so cycling
            // 100+ sessions keeps rows, FocusHandles, and Entity<f32> bounded.
            self.lines.clear();
            self.cleaned_replies.clear();
            self.row_ids.clear();
            self.row_focus.clear();
            self.expanded_rows.clear();
            self.measured_heights.clear();
            self.list = ListState::new(0, ListAlignment::Bottom, px(200.))
                .with_uniform_item_height(px(36.));
            self.session.clone_from(&session);
            self.touch_session_lru(&session);
            self.last_seen_scroll_top = None;
            self.highlighted_quote_row = None;
            self.quote_highlight_task = None;
            self.pending_row_focus = None;
            self.copied_row = None;
            self.override_checked.clear();
            self.verify_summary = None;
            self.verify_undo_in_flight = false;
        }
        let suppress_unread =
            std::mem::take(&mut self.suppress_unread_delta_once);
        let total_turns_changed =
            std::mem::take(&mut self.window_total_turns_changed);
        let edges_changed = std::mem::take(&mut self.window_edges_changed);
        let force_deliv = std::mem::take(&mut self.deliverables_force_dirty);
        let old_len = self.lines.len();
        let new_len = lines.len();
        let prefix = self
            .lines
            .iter()
            .zip(&lines)
            .take_while(|(old, new)| old == new)
            .count();
        if prefix == old_len && old_len == new_len {
            let unread_changed = if !changed_session
                && let Some(new_turns) = self.global_reply_count_override
            {
                let has_newer = self.window_has_newer;
                let has_lines = !self.lines.is_empty();
                let st = self
                    .reading_states
                    .entry(self.session.clone())
                    .or_default();
                let reset_floor =
                    (st.follow_bottom && !has_newer) || total_turns_changed;
                let allow_unread =
                    !suppress_unread && (st.last_turn_count > 0 || has_lines);
                Self::reconcile_window_reply_counters(
                    st,
                    new_turns,
                    has_newer,
                    reset_floor,
                    allow_unread,
                )
            } else {
                false
            };
            if changed_session || force_deliv || edges_changed || unread_changed
            {
                if changed_session {
                    let saved = self.current_reading_state();
                    if !saved.follow_bottom
                        && let Some(target_ix) = resolve_anchor_index(
                            &saved,
                            &self.lines,
                            &self.row_ids,
                        )
                    {
                        let restored = gpui::ListOffset {
                            item_ix: target_ix,
                            offset_in_item: px(saved.anchor_offset_px.max(0.0)),
                        };
                        self.list.scroll_to(restored);
                        self.last_seen_scroll_top = Some(restored);
                    }
                    self.rebuild_user_turn_ordinals();
                }
                if changed_session || force_deliv {
                    self.refresh_deliverables_cache();
                }
                cx.notify();
            }
            return;
        }
        let old_top = self.list.logical_scroll_top();
        let top_id = self.row_ids.get(old_top.item_ix).copied();
        let prev_turns_in_lines = self
            .global_reply_count_override
            .unwrap_or_else(|| count_logical_turns(&self.lines));
        let prev_anchor_turn = (!changed_session && old_top.item_ix < old_len)
            .then(|| self.global_turn_for_row(old_top.item_ix))
            .flatten();
        {
            let lines_ref = &self.lines;
            let row_ids_ref = &self.row_ids;
            let st =
                self.reading_states.entry(self.session.clone()).or_default();
            if !changed_session && old_top.item_ix < old_len {
                st.follow_bottom = false;
                capture_visible_anchor(
                    st,
                    old_top,
                    lines_ref,
                    row_ids_ref,
                    prev_anchor_turn,
                );
            }
            if self.global_reply_count_override.is_none()
                && st.last_turn_count == 0
                && prev_turns_in_lines > 0
                && !changed_session
            {
                st.last_turn_count = prev_turns_in_lines;
            }
        }
        let suffix = self.lines[prefix..]
            .iter()
            .rev()
            .zip(lines[prefix..].iter().rev())
            .take_while(|(old, new)| old == new)
            .count();
        let old_end = old_len - suffix;
        let new_end = new_len - suffix;
        let deliverables_dirty = changed_session
            || force_deliv
            || (self.global_deliverables_lines.is_none()
                && (self.lines[prefix..old_end]
                    .iter()
                    .any(line_affects_deliverables_cache)
                    || lines[prefix..new_end]
                        .iter()
                        .any(line_affects_deliverables_cache)));

        // Build typed-ID pool across `prefix..old_end` so simultaneous prepend +
        // suffix eviction (sliding window shift) reuses surviving row IDs and
        // preserves FocusHandles and expanded detail state.
        let mut reusable_by_key: HashMap<
            (ChatHistoryRowKind, String),
            VecDeque<u64>,
        > = HashMap::new();
        for ix in prefix..old_end {
            if let Some((kind, id)) = line_stable_key(&self.lines[ix]) {
                reusable_by_key
                    .entry((kind, id.to_owned()))
                    .or_default()
                    .push_back(self.row_ids[ix]);
            }
        }
        let mut claimed_ids: HashSet<u64> = HashSet::new();
        let mut ids = self.row_ids[..prefix].to_vec();
        for (offset, row) in lines[prefix..new_end].iter().enumerate() {
            let previous = prefix + offset;
            let can_reuse_unkeyed = previous < old_end
                && line_stable_key(&self.lines[previous]).is_none()
                && same_row_kind(&self.lines[previous], row);
            let reused = if let Some((kind, id)) = line_stable_key(row) {
                reusable_by_key
                    .get_mut(&(kind, id.to_owned()))
                    .and_then(VecDeque::pop_front)
                    .filter(|rid| claimed_ids.insert(*rid))
                    .or_else(|| {
                        (can_reuse_unkeyed
                            && claimed_ids.insert(self.row_ids[previous]))
                        .then(|| self.row_ids[previous])
                    })
            } else if can_reuse_unkeyed
                && claimed_ids.insert(self.row_ids[previous])
            {
                Some(self.row_ids[previous])
            } else {
                None
            };
            if let Some(id) = reused {
                ids.push(id);
            } else {
                let id = self.next_row_id;
                ids.push(id);
                self.row_focus.insert(id, cx.focus_handle().tab_stop(false));
                self.next_row_id += 1;
            }
        }
        ids.extend_from_slice(&self.row_ids[old_end..]);

        let old_ids = &self.row_ids[prefix..old_end];
        let new_ids = &ids[prefix..new_end];
        if old_ids != new_ids {
            self.list.splice_focusable(
                prefix..old_end,
                new_ids.iter().map(|id| Some(self.row_focus[id].clone())),
            );
            let surviving: HashSet<u64> = new_ids.iter().copied().collect();
            for id in old_ids {
                if !surviving.contains(id) {
                    self.row_focus.remove(id);
                    self.expanded_rows.remove(id);
                    self.measured_heights.remove(id);
                }
            }
        }
        let new_turns = self
            .global_reply_count_override
            .unwrap_or_else(|| count_logical_turns(&lines));
        let restore_target = {
            let has_newer = self.window_has_newer;
            let unwindowed_shrink = self.global_reply_count_override.is_none()
                && new_len < old_len
                && !suppress_unread;
            let st =
                self.reading_states.entry(self.session.clone()).or_default();
            let reset_floor = changed_session
                || (st.follow_bottom && !has_newer)
                || total_turns_changed
                || unwindowed_shrink;
            let allow_unread = !suppress_unread
                && !changed_session
                && (st.last_turn_count > 0 || old_len > 0);
            let _ = Self::reconcile_window_reply_counters(
                st,
                new_turns,
                has_newer,
                reset_floor,
                allow_unread,
            );
            if st.follow_bottom && !has_newer {
                None
            } else {
                let resolved = resolve_anchor_index(st, &lines, &ids)
                    .map(|ix| (ix, st.anchor_offset_px.max(0.0)))
                    .or_else(|| {
                        top_id
                            .and_then(|id| {
                                ids.iter()
                                    .position(|candidate| *candidate == id)
                            })
                            .map(|ix| {
                                (ix, f32::from(old_top.offset_in_item).max(0.0))
                            })
                    })
                    .or_else(|| {
                        // Deleted anchor fallback: snap to nearest surviving row.
                        (!lines.is_empty()).then(|| {
                            (
                                old_top
                                    .item_ix
                                    .min(lines.len().saturating_sub(1)),
                                0.0,
                            )
                        })
                    });
                resolved.map(|(ix, raw_px)| {
                    let clamped_px = self
                        .list
                        .bounds_for_item(ix)
                        .map(|b| f32::from(b.size.height))
                        .filter(|&h| h > 0.0)
                        .map_or(raw_px, |h| {
                            raw_px.clamp(0.0, (h - 1.0).max(0.0))
                        });
                    (ix, px(clamped_px))
                })
            }
        };
        if let Some((item_ix, offset_in_item)) = restore_target {
            let restored = gpui::ListOffset {
                item_ix,
                offset_in_item,
            };
            self.list.scroll_to(restored);
            self.last_seen_scroll_top = Some(restored);
        }
        self.list.remeasure_items(prefix..new_end);
        // Streaming updates can retain the row ID while replacing its text.
        // Keep only the equal prefix and suffix, including on history prepend.
        self.cleaned_replies.splice(
            prefix..old_end,
            (prefix..new_end).map(|_| std::cell::OnceCell::new()),
        );
        self.row_ids = ids;
        self.lines = lines;
        self.rebuild_user_turn_ordinals();
        if deliverables_dirty {
            self.refresh_deliverables_cache();
        }
        cx.notify();
    }
}
