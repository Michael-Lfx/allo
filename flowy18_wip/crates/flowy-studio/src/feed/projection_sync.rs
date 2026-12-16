//! History-to-projection reconciliation, incremental row diffing, session
//! list-state switching, and fold expansion for `ChatFeed`. Owns row/scroll
//! synchronization only; does not render rows or format verification cards.

use std::collections::HashMap;

use flowy_agent::{ChatHistory, ChatLine, QuestionTurnStatus, TurnStatus};
use gpui::{Context, ListAlignment, ListState, px};

use super::{ChatFeed, StoredFeed};
use crate::history::Projection;

/// A tool call has a real domain identity; streamed prose keeps its row
/// identity while its text grows. Exact prefix/suffix matches handle insertions.
fn same_row_kind(old: &ChatLine, new: &ChatLine) -> bool {
    match (old, new) {
        (
            ChatLine::ToolCall { call_id: old, .. },
            ChatLine::ToolCall { call_id: new, .. },
        )
        | (
            ChatLine::Artifact { artifact_id: old },
            ChatLine::Artifact { artifact_id: new },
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

impl ChatFeed {
    pub(in crate::feed) fn rebuild_user_turn_ordinals(&mut self) {
        self.user_turn_ordinals.clear();
        let mut ord = 0_usize;
        for (idx, line) in self.lines.iter().enumerate() {
            if matches!(line, ChatLine::User { .. }) {
                self.user_turn_ordinals.insert(idx, ord);
                ord += 1;
            }
        }
    }

    pub(crate) fn sync_history(
        &mut self,
        session: Option<String>,
        history: ChatHistory,
        cx: &mut Context<'_, Self>,
    ) {
        let next_statuses: HashMap<usize, QuestionTurnStatus> = history
            .question_statuses
            .iter()
            .map(|qs| (qs.turn_index, qs.clone()))
            .collect();
        let mut changed_status_turns = Vec::new();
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
        let anchor = same_session
            .then(|| self.projection.source_rows.get(top.item_ix).copied())
            .flatten();
        let anchor = anchor.filter(|&source| {
            history.rows.get(source) == self.history.rows.get(source)
        });
        self.history = history;
        self.apply_projection(session, anchor, cx);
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

    fn apply_projection(
        &mut self,
        session: Option<String>,
        hidden_anchor: Option<usize>,
        cx: &mut Context<'_, Self>,
    ) {
        let name = session.as_deref().unwrap_or_default();
        let mut projection = Projection::build_live_with_roles(
            &self.history.rows,
            &self.history.roles,
            self.history.streaming,
            !self.history.status.is_busy(),
            self.history.pending_user_rows,
            self.expanded_turns.get(name),
        );
        // When a detailed StopHandoffManifest card already surfaces "已停止"
        // directly below the feed, omit the redundant trailing status row at
        // projection time so no empty list item or padding row is emitted.
        // Fast-cancels and restored stopped sessions without a manifest keep
        // the trailing status row visible.
        if self.suppress_trailing_stopped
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
        let changed = projection != self.projection;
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
            .collect();
        let rows = projection
            .source_rows
            .iter()
            .map(|&index| self.history.rows[index].clone())
            .collect();
        self.projection = projection;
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
        let expanded =
            self.expanded_turns.entry(self.session.clone()).or_default();
        let changed = if show {
            expanded.insert(key)
        } else {
            expanded.remove(&key)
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
            self.list.scroll_to(gpui::ListOffset {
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
            });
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
        if changed_session {
            if !self.session.is_empty() && !self.lines.is_empty() {
                let outgoing_top = self.list.logical_scroll_top();
                let outgoing_turns =
                    super::reading_anchor::count_logical_turns(&self.lines);
                let lines_ref = &self.lines;
                let row_ids_ref = &self.row_ids;
                let st = self
                    .reading_states
                    .entry(self.session.clone())
                    .or_default();
                if outgoing_top.item_ix < lines_ref.len() {
                    st.follow_bottom = false;
                    super::reading_anchor::capture_visible_anchor(
                        st,
                        outgoing_top,
                        lines_ref,
                        row_ids_ref,
                    );
                }
                st.last_turn_count = outgoing_turns;
            }
            self.states.insert(
                self.session.clone(),
                StoredFeed {
                    lines: std::mem::take(&mut self.lines),
                    row_ids: std::mem::take(&mut self.row_ids),
                    list: self.list.clone(),
                },
            );
            let stored =
                self.states.remove(&session).unwrap_or_else(|| StoredFeed {
                    lines: Vec::new(),
                    row_ids: Vec::new(),
                    list: ListState::new(0, ListAlignment::Bottom, px(200.))
                        .with_uniform_item_height(px(36.)),
                });
            self.lines = stored.lines;
            self.row_ids = stored.row_ids;
            self.list = stored.list;
            self.session = session;
            self.last_seen_scroll_top = None;
            self.highlighted_quote_row = None;
            self.quote_highlight_task = None;
            self.verify_summary = None;
            self.verify_undo_in_flight = false;
            // Saved sessions may have been measured with another theme/locale.
            self.list.remeasure_items(0..self.lines.len());
        }
        let old_len = self.lines.len();
        let new_len = lines.len();
        let prefix = self
            .lines
            .iter()
            .zip(&lines)
            .take_while(|(old, new)| old == new)
            .count();
        if prefix == old_len && old_len == new_len {
            if changed_session {
                let saved = self.current_reading_state();
                if !saved.follow_bottom
                    && let Some(target_ix) =
                        super::reading_anchor::resolve_anchor_index(
                            &saved,
                            &self.lines,
                            &self.row_ids,
                        )
                {
                    self.list.scroll_to(gpui::ListOffset {
                        item_ix: target_ix,
                        offset_in_item: px(saved.anchor_offset_px),
                    });
                }
                self.rebuild_user_turn_ordinals();
                self.refresh_deliverables_cache();
                cx.notify();
            }
            return;
        }
        let old_top = self.list.logical_scroll_top();
        let top_id = self.row_ids.get(old_top.item_ix).copied();
        let prev_turns_in_lines =
            super::reading_anchor::count_logical_turns(&self.lines);
        {
            let lines_ref = &self.lines;
            let row_ids_ref = &self.row_ids;
            let st =
                self.reading_states.entry(self.session.clone()).or_default();
            if !changed_session && old_top.item_ix < old_len {
                st.follow_bottom = false;
                super::reading_anchor::capture_visible_anchor(
                    st,
                    old_top,
                    lines_ref,
                    row_ids_ref,
                );
            }
            if st.last_turn_count == 0 && prev_turns_in_lines > 0 {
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
            || self.lines[prefix..old_end]
                .iter()
                .any(line_affects_deliverables_cache)
            || lines[prefix..new_end]
                .iter()
                .any(line_affects_deliverables_cache);
        let mut ids = self.row_ids[..prefix].to_vec();
        for (offset, row) in lines[prefix..new_end].iter().enumerate() {
            let previous = prefix + offset;
            if previous < old_end && same_row_kind(&self.lines[previous], row) {
                ids.push(self.row_ids[previous]);
            } else {
                let id = self.next_row_id;
                ids.push(id);
                self.row_focus.insert(id, cx.focus_handle().tab_stop(false));
                self.next_row_id += 1;
            }
        }
        ids.extend_from_slice(&self.row_ids[old_end..]);
        // Splicing a replacement would reset an offset inside a streaming row.
        // Remeasure only when the number of rows is unchanged.
        let old_ids = &self.row_ids[prefix..old_end];
        let new_ids = &ids[prefix..new_end];
        if old_ids != new_ids {
            self.list.splice_focusable(
                prefix..old_end,
                new_ids.iter().map(|id| Some(self.row_focus[id].clone())),
            );
            for (offset, id) in old_ids.iter().enumerate() {
                if new_ids.get(offset) != Some(id) {
                    self.row_focus.remove(id);
                    self.expanded_rows.remove(id);
                    self.measured_heights.remove(id);
                }
            }
        }
        let new_turns = super::reading_anchor::count_logical_turns(&lines);
        let restore_target = {
            let st =
                self.reading_states.entry(self.session.clone()).or_default();
            let prev_turns = st.last_turn_count;
            st.last_turn_count = new_turns;
            if st.follow_bottom {
                st.unread_turns = 0;
                None
            } else {
                if (prev_turns > 0 || old_len > 0) && new_turns > prev_turns {
                    st.unread_turns =
                        st.unread_turns.saturating_add(new_turns - prev_turns);
                }
                super::reading_anchor::resolve_anchor_index(st, &lines, &ids)
                    .map(|ix| (ix, px(st.anchor_offset_px)))
                    .or_else(|| {
                        top_id
                            .and_then(|id| {
                                ids.iter()
                                    .position(|candidate| *candidate == id)
                            })
                            .map(|ix| (ix, old_top.offset_in_item))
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
        self.row_ids = ids;
        self.lines = lines;
        self.rebuild_user_turn_ordinals();
        if deliverables_dirty {
            self.refresh_deliverables_cache();
        }
        cx.notify();
    }
}
