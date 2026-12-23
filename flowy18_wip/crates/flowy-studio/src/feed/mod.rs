//! Independently rendered, variable-height message feed and elapsed-time indicator.

use std::collections::{HashMap, HashSet, VecDeque};

#[cfg(test)]
use flowy_agent::TurnStatus;
use flowy_agent::{
    ChatHistory, ChatHistoryAnchor, ChatLine, FoldBoundary, QuestionTurnStatus,
};
use flowy_i18n::I18n;
use flowy_ui::{ResolvedTheme, UiContext};
use gpui::{
    Context, ListAlignment, ListState, Render, SharedString, Subscription,
    Window, div, list, prelude::*, px,
};

use crate::history::Projection;
use crate::library::LibraryItem;

mod automation_card;
mod bubbles;
mod cards;
mod deliverables_cache;
mod events;
mod indicator;
mod message_body;
mod navigation;
mod process_blocks;
mod projection_sync;
mod reading_anchor;
mod section_fold;
mod settlement;
mod stream_follow;
#[cfg(test)]
mod tests;
mod turn_badges;
mod user_bubble;
mod verify_summary_banner;
mod window_controller;

pub use events::{
    ArtifactAction, BubbleChipActivated, FeedNotice, OpenAttention,
    OpenDeliverables, OpenTask, PreviewLocalFile, QuoteMessage,
    RetryAutomation, RevealFile, SaveMessageAsMemory,
};
pub use indicator::{WorkingIndicator, WorkingIndicatorEvent};
pub use message_body::assistant_body;
#[cfg(test)]
pub use process_blocks::tool_result_display_label;
#[cfg(test)]
use projection_sync::line_affects_deliverables_cache;
pub use reading_anchor::QuoteReturnAnchor;
#[cfg(test)]
use settlement::collect_latest_deliverables;
pub use settlement::session_verification_summary;
pub use settlement::{
    DeliverableItem, DeliverableVerifyBadge, FailedVerificationItem,
};
pub use verify_summary_banner::{
    VerifySummaryBanner, VerifySummaryRefreshSlot, VerifyUndoCallback,
};
pub use window_controller::{
    HistoryPageKind, HistoryPageRequest, HistoryWindowController,
};

pub struct ChatFeed {
    pub(in crate::feed) lines: Vec<ChatLine>,
    // Initialized only for rendered replies. None means the original text was clean.
    cleaned_replies: Vec<std::cell::OnceCell<Option<String>>>,
    session: String,
    pub(in crate::feed) session_lru: VecDeque<String>,
    pub(in crate::feed) reading_states:
        HashMap<String, reading_anchor::ReadingAnchorState>,
    pub(in crate::feed) last_seen_scroll_top: Option<gpui::ListOffset>,
    pub(in crate::feed) row_ids: Vec<u64>,
    next_row_id: u64,
    pub(in crate::feed) row_focus: HashMap<u64, gpui::FocusHandle>,
    pub(in crate::feed) artifacts: HashMap<String, LibraryItem>,
    pending_row_focus: Option<u64>,
    /// Verification cards whose explicit override checkbox has been ticked by
    /// the user; always starts empty so override is never pre-checked (§8.3).
    pub(in crate::feed) override_checked: HashSet<String>,
    pub(in crate::feed) list: ListState,
    pub(in crate::feed) expanded_rows: HashSet<u64>,
    finished_reply: Option<(u64, std::time::Instant)>,
    measured_heights: HashMap<u64, gpui::Entity<f32>>,
    pub(in crate::feed) copied_row: Option<(u64, u64)>,
    pub(in crate::feed) copy_epoch: u64,
    pub(in crate::feed) highlighted_quote_row: Option<(u64, u64)>,
    pub(in crate::feed) quote_highlight_epoch: u64,
    pub(in crate::feed) quote_highlight_task: Option<gpui::Task<()>>,
    pub(in crate::feed) thumbnails:
        gpui::Entity<crate::media::ImageThumbnailCache>,
    thumbnails_sub: Subscription,
    verification_settlement: HashMap<String, bool>,
    verification_badges: HashMap<String, DeliverableVerifyBadge>,
    cached_latest_deliverables: Option<Vec<flowy_agent::FileEntry>>,
    cached_latest_items: Option<Vec<DeliverableItem>>,
    cached_all_items: Option<Vec<DeliverableItem>>,
    cached_failed_verifications: Vec<FailedVerificationItem>,
    cached_session_artifacts: Vec<LibraryItem>,
    cached_has_trace_attention: bool,
    pub(in crate::feed) turn_attentions:
        HashMap<usize, Vec<flowy_agent::AttentionItem>>,
    pub(in crate::feed) turn_question_statuses:
        HashMap<usize, QuestionTurnStatus>,
    pub(in crate::feed) user_turn_ordinals: HashMap<usize, usize>,
    history: ChatHistory,
    suppress_trailing_stopped: bool,
    pub(in crate::feed) projection: Projection,
    /// Per-session expanded process-fold turns keyed by stable `msg:<id>` or
    /// `turn:<global_turn>` so prepending older pages never collapses folds.
    pub(in crate::feed) expanded_turn_keys: HashMap<String, HashSet<String>>,
    /// Session ID owning `fold_boundaries` and `pending_fold_turn_id`.
    pub(in crate::feed) fold_session: String,
    pub(in crate::feed) fold_boundaries: Vec<FoldBoundary>,
    pub(in crate::feed) pending_fold_turn_id: Option<String>,
    /// Per-session transient UI-only expanded folded section `end_turn_id`s.
    pub(in crate::feed) expanded_fold_sections:
        HashMap<String, HashSet<String>>,
    pub(in crate::feed) section_bars: HashMap<usize, section_fold::SectionBar>,
    pub(in crate::feed) section_row_turns: Vec<Option<usize>>,
    pub(in crate::feed) fold_labels: section_fold::FoldSectionLabels,
    /// Global 0-based turn index of the first user turn in the active window.
    pub(in crate::feed) window_first_turn: usize,
    pub(in crate::feed) window_end_turn: usize,
    pub(in crate::feed) window_total_turns: usize,
    pub(in crate::feed) window_has_older: bool,
    pub(in crate::feed) window_has_newer: bool,
    pub(in crate::feed) window_oldest_anchor: Option<ChatHistoryAnchor>,
    pub(in crate::feed) window_newest_anchor: Option<ChatHistoryAnchor>,
    pub(in crate::feed) window_loading_older: bool,
    pub(in crate::feed) window_loading_newer: bool,
    pub(in crate::feed) window_error_older: bool,
    pub(in crate::feed) window_error_newer: bool,
    pub(in crate::feed) global_reply_count_override: Option<usize>,
    pub(in crate::feed) global_running_tools: Option<usize>,
    pub(in crate::feed) global_verifications: Option<usize>,
    pub(in crate::feed) window_total_source_lines: Option<usize>,
    pub(in crate::feed) global_deliverables_lines: Option<Vec<ChatLine>>,
    pub(in crate::feed) deliverables_force_dirty: bool,
    pub(in crate::feed) suppress_unread_delta_once: bool,
    pub(in crate::feed) outgoing_anchor_captured: bool,
    pub(in crate::feed) window_total_turns_changed: bool,
    pub(in crate::feed) window_edges_changed: bool,
    pub(in crate::feed) theme: ResolvedTheme,
    pub(in crate::feed) i18n: I18n,
    verify_summary: Option<flowy_studio_ports::VerifySummaryProjection>,
    verify_undo_in_flight: bool,
    _theme_sub: Subscription,
    #[cfg(test)]
    rendered: usize,
    #[cfg(test)]
    rendered_rows: HashSet<u64>,
}

impl ChatFeed {
    pub(crate) fn new(
        ui: UiContext,
        i18n: I18n,
        session: Option<String>,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let theme = ui.theme.read(cx).resolved();
        let theme_sub = cx.observe(&ui.theme, |feed, entity, cx| {
            feed.theme = entity.read(cx).resolved();
            feed.list.remeasure_items(0..feed.lines.len());
            cx.notify();
        });
        // A conservative row estimate keeps bottom-aligned chat feeds
        // measurable before the first paint; real row heights replace it as
        // rows enter the viewport.
        let list = ListState::new(0, ListAlignment::Bottom, px(200.))
            .with_uniform_item_height(px(36.));
        let thumbnails = cx.new(|_| crate::media::ImageThumbnailCache::new());
        let thumbnails_sub = cx.observe(&thumbnails, |_, _, cx| {
            cx.notify();
        });
        Self {
            lines: Vec::new(),
            cleaned_replies: Vec::new(),
            row_ids: Vec::new(),
            next_row_id: 0,
            row_focus: HashMap::new(),
            artifacts: HashMap::new(),
            pending_row_focus: None,
            override_checked: HashSet::new(),
            session: session.unwrap_or_default(),
            session_lru: VecDeque::new(),
            reading_states: HashMap::new(),
            last_seen_scroll_top: None,
            list,
            expanded_rows: HashSet::new(),
            finished_reply: None,
            measured_heights: HashMap::new(),
            copied_row: None,
            copy_epoch: 0,
            highlighted_quote_row: None,
            quote_highlight_epoch: 0,
            quote_highlight_task: None,
            thumbnails,
            thumbnails_sub,
            verification_settlement: HashMap::new(),
            verification_badges: HashMap::new(),
            cached_latest_deliverables: None,
            cached_latest_items: None,
            cached_all_items: None,
            cached_failed_verifications: Vec::new(),
            cached_session_artifacts: Vec::new(),
            cached_has_trace_attention: false,
            turn_attentions: HashMap::new(),
            turn_question_statuses: HashMap::new(),
            user_turn_ordinals: HashMap::new(),
            history: ChatHistory::default(),
            suppress_trailing_stopped: false,
            projection: Projection::default(),
            expanded_turn_keys: HashMap::new(),
            fold_session: String::new(),
            fold_boundaries: Vec::new(),
            pending_fold_turn_id: None,
            expanded_fold_sections: HashMap::new(),
            section_bars: HashMap::new(),
            section_row_turns: Vec::new(),
            fold_labels: section_fold::FoldSectionLabels::from_i18n(&i18n),
            window_first_turn: 0,
            window_end_turn: 0,
            window_total_turns: 0,
            window_has_older: false,
            window_has_newer: false,
            window_oldest_anchor: None,
            window_newest_anchor: None,
            window_loading_older: false,
            window_loading_newer: false,
            window_error_older: false,
            window_error_newer: false,
            global_reply_count_override: None,
            global_running_tools: None,
            global_verifications: None,
            window_total_source_lines: None,
            global_deliverables_lines: None,
            deliverables_force_dirty: false,
            suppress_unread_delta_once: false,
            outgoing_anchor_captured: false,
            window_total_turns_changed: false,
            window_edges_changed: false,
            theme,
            i18n,
            verify_summary: None,
            verify_undo_in_flight: false,
            _theme_sub: theme_sub,
            #[cfg(test)]
            rendered: 0,
            #[cfg(test)]
            rendered_rows: HashSet::new(),
        }
    }

    pub(crate) fn share_thumbnail_cache(
        &mut self,
        cache: gpui::Entity<crate::media::ImageThumbnailCache>,
        cx: &mut Context<'_, Self>,
    ) {
        self.thumbnails_sub = cx.observe(&cache, |_, _, cx| {
            cx.notify();
        });
        self.thumbnails = cache;
    }

    pub(in crate::feed) fn current_reading_state(
        &self,
    ) -> reading_anchor::ReadingAnchorState {
        self.reading_states
            .get(&self.session)
            .cloned()
            .unwrap_or_default()
    }

    pub(in crate::feed) fn current_reading_state_mut(
        &mut self,
    ) -> &mut reading_anchor::ReadingAnchorState {
        self.reading_states.entry(self.session.clone()).or_default()
    }

    #[must_use]
    pub(in crate::feed) const fn is_windowed(&self) -> bool {
        self.window_has_older || self.window_has_newer
    }

    #[must_use]
    pub(crate) fn active_anchor_turn(&self) -> Option<usize> {
        let top = self.list.logical_scroll_top();
        if top.item_ix < self.lines.len() {
            self.global_turn_for_row(top.item_ix)
        } else {
            self.current_reading_state().anchor_turn
        }
    }

    #[must_use]
    pub(crate) fn saved_reading_anchor_for(
        &self,
        session_id: &str,
    ) -> (bool, Option<ChatHistoryAnchor>) {
        let Some(st) = self.reading_states.get(session_id) else {
            return (true, None);
        };
        if st.follow_bottom {
            return (true, None);
        }
        let anchor = if let Some(id) = st.anchor_message_id.clone() {
            Some(ChatHistoryAnchor::Message {
                kind: st.anchor_row_kind,
                id,
            })
        } else {
            st.anchor_turn.map(ChatHistoryAnchor::TurnIndex)
        };
        (false, anchor)
    }

    pub(crate) fn clear_saved_anchor(&mut self, session_id: &str) {
        if let Some(st) = self.reading_states.get_mut(session_id) {
            st.follow_bottom = true;
            st.anchor_row_kind = None;
            st.anchor_message_id = None;
            st.anchor_row_id = None;
            st.anchor_fallback_ix = None;
            st.anchor_turn = None;
            st.anchor_offset_px = 0.0;
        }
    }

    pub(crate) fn set_window_edges(
        &mut self,
        has_older: bool,
        has_newer: bool,
        cx: &mut Context<'_, Self>,
    ) {
        if self.window_has_older != has_older
            || self.window_has_newer != has_newer
        {
            self.window_has_older = has_older;
            self.window_has_newer = has_newer;
            cx.notify();
        }
    }

    pub(crate) fn set_window_load_status(
        &mut self,
        (loading_older, error_older): (bool, bool),
        (loading_newer, error_newer): (bool, bool),
        cx: &mut Context<'_, Self>,
    ) {
        if self.window_loading_older != loading_older
            || self.window_loading_newer != loading_newer
            || self.window_error_older != error_older
            || self.window_error_newer != error_newer
        {
            self.window_loading_older = loading_older;
            self.window_loading_newer = loading_newer;
            self.window_error_older = error_older;
            self.window_error_newer = error_newer;
            cx.notify();
        }
    }

    pub(crate) fn forget_session_state(&mut self, session_id: &str) {
        self.reading_states.remove(session_id);
        self.expanded_turn_keys.remove(session_id);
        self.expanded_fold_sections.remove(session_id);
        self.session_lru.retain(|s| s != session_id);
    }

    pub(crate) fn retain_sessions(&mut self, live_ids: &HashSet<&str>) {
        self.reading_states
            .retain(|sid, _| sid.is_empty() || live_ids.contains(sid.as_str()));
        self.expanded_turn_keys
            .retain(|sid, _| sid.is_empty() || live_ids.contains(sid.as_str()));
        self.expanded_fold_sections
            .retain(|sid, _| sid.is_empty() || live_ids.contains(sid.as_str()));
        self.session_lru
            .retain(|sid| live_ids.contains(sid.as_str()));
    }

    #[must_use]
    pub(in crate::feed) fn global_turn_for_row(
        &self,
        index: usize,
    ) -> Option<usize> {
        if !self.section_row_turns.is_empty() {
            return self.section_row_turns.get(index).copied().flatten();
        }
        let end = (index + 1).min(self.lines.len());
        let user_count = self.lines[..end]
            .iter()
            .filter(|line| matches!(line, ChatLine::User { .. }))
            .count();
        (user_count > 0).then(|| self.window_first_turn + user_count - 1)
    }

    /// Pins the feed to a historical row + pixel offset (disabling follow-bottom)
    /// so subsequent background writebacks preserve this reading anchor.
    #[cfg(test)]
    pub(crate) fn set_historical_scroll_anchor(
        &mut self,
        item_ix: usize,
        offset_px: f32,
        cx: &mut Context<'_, Self>,
    ) {
        if self.lines.is_empty() {
            return;
        }
        let clamped_ix = item_ix.min(self.lines.len().saturating_sub(1));
        let top = gpui::ListOffset {
            item_ix: clamped_ix,
            offset_in_item: px(offset_px),
        };
        self.list.scroll_to(top);
        self.last_seen_scroll_top = Some(top);
        let turns = self.global_reply_count_override.unwrap_or_else(|| {
            reading_anchor::count_logical_turns(&self.lines)
        });
        let anchor_turn = self.global_turn_for_row(clamped_ix);
        let lines = &self.lines;
        let row_ids = &self.row_ids;
        let state =
            self.reading_states.entry(self.session.clone()).or_default();
        state.follow_bottom = false;
        state.last_turn_count = turns;
        reading_anchor::capture_visible_anchor(
            state,
            top,
            lines,
            row_ids,
            anchor_turn,
        );
        cx.notify();
    }

    /// Explicitly scrolls back to the newest message, clears unread turn count,
    /// and resumes following the bottom (requesting `Latest` when detached).
    pub(crate) fn jump_to_latest(&mut self, cx: &mut Context<'_, Self>) {
        let len = self.lines.len();
        let turns = self.global_reply_count_override.unwrap_or_else(|| {
            reading_anchor::count_logical_turns(&self.lines)
        });
        let need_fetch = self.window_has_newer;
        let state = self.current_reading_state_mut();
        state.follow_bottom = true;
        state.unread_turns = 0;
        state.anchor_row_kind = None;
        state.anchor_message_id = None;
        state.anchor_row_id = None;
        state.anchor_fallback_ix = None;
        state.anchor_turn = None;
        state.anchor_offset_px = 0.0;
        state.last_turn_count = turns;
        let bottom = gpui::ListOffset {
            item_ix: len,
            offset_in_item: px(0.),
        };
        self.list.scroll_to(bottom);
        self.last_seen_scroll_top = Some(bottom);
        if need_fetch {
            cx.emit(HistoryPageRequest::JumpToLatest);
        }
        cx.notify();
    }

    /// Restores the saved scroll anchor captured right before a quote jump.
    pub(crate) fn return_to_quote_origin(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let anchor = {
            let state = self.current_reading_state_mut();
            state.quote_return.take()
        };
        let Some(anchor) = anchor else {
            return false;
        };
        self.restore_quote_return_anchor(anchor, true, cx)
    }

    pub(crate) fn restore_quote_return_anchor(
        &mut self,
        anchor: reading_anchor::QuoteReturnAnchor,
        allow_remote: bool,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        self.restore_quote_return_anchor_inner(anchor, allow_remote, false, cx)
    }

    /// Restores a saved return anchor after a windowed `Around` page has
    /// loaded for it. Unlike the local attempt, this permits resolving an
    /// ID-less anchor through its saved global turn index once the original
    /// row entities have been replaced by the fetched page.
    pub(crate) fn restore_loaded_quote_return_anchor(
        &mut self,
        anchor: reading_anchor::QuoteReturnAnchor,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        self.restore_quote_return_anchor_inner(anchor, false, true, cx)
    }

    fn restore_quote_return_anchor_inner(
        &mut self,
        anchor: reading_anchor::QuoteReturnAnchor,
        allow_remote: bool,
        allow_turn_fallback: bool,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        if self.lines.is_empty() {
            cx.emit(FeedNotice("notice.quote_target_missing"));
            cx.notify();
            return false;
        }
        let target_ix = if let Some(msg_id) = anchor.message_id.as_deref() {
            self.lines.iter().position(|line| {
                match (anchor.row_kind, reading_anchor::line_stable_key(line)) {
                    (Some(want), Some((got, id))) => {
                        want == got && id == msg_id
                    }
                    (None, Some((_, id))) => id == msg_id,
                    _ => false,
                }
            })
        } else {
            let exact_row = anchor.row_id.and_then(|rid| {
                let ix = self.row_ids.iter().position(|&c| c == rid)?;
                let line = self.lines.get(ix)?;
                (reading_anchor::line_stable_key(line).is_none()
                    && anchor.content_fingerprint
                        == Some(reading_anchor::line_content_fingerprint(line)))
                .then_some(ix)
            });
            exact_row.or_else(|| {
                if !allow_turn_fallback {
                    return None;
                }
                // Reject a locally mutated/reinserted row whose old `row_id`
                // still exists: only a replaced window may re-anchor by turn.
                if anchor.row_id.is_some_and(|rid| self.row_ids.contains(&rid))
                {
                    return None;
                }
                anchor.turn_index.and_then(|turn| {
                    (0..self.lines.len())
                        .find(|&ix| self.global_turn_for_row(ix) == Some(turn))
                })
            })
        };
        let Some(target_ix) = target_ix else {
            if allow_remote
                && (anchor.message_id.is_some() || anchor.turn_index.is_some())
                && self.is_windowed()
            {
                cx.emit(HistoryPageRequest::ReturnToQuoteOrigin { anchor });
                return false;
            }
            cx.emit(FeedNotice("notice.quote_target_missing"));
            cx.notify();
            return false;
        };
        let top = gpui::ListOffset {
            item_ix: target_ix,
            offset_in_item: px(anchor.offset_px.max(0.0)),
        };
        self.list.scroll_to(top);
        self.last_seen_scroll_top = Some(top);
        let anchor_turn = self.global_turn_for_row(target_ix);
        let lines = &self.lines;
        let row_ids = &self.row_ids;
        let state =
            self.reading_states.entry(self.session.clone()).or_default();
        state.follow_bottom = false;
        reading_anchor::capture_visible_anchor(
            state,
            top,
            lines,
            row_ids,
            anchor_turn,
        );
        cx.notify();
        true
    }

    #[cfg(test)]
    pub(crate) fn reading_anchor_snapshot(
        &self,
    ) -> reading_anchor::ReadingAnchorState {
        self.current_reading_state()
    }

    #[cfg(test)]
    pub(crate) fn test_lines(&self) -> &[ChatLine] {
        &self.lines
    }

    #[cfg(test)]
    pub(crate) fn test_fold_after(
        &self,
        start_ix: usize,
        max_offset: usize,
    ) -> Option<(usize, bool)> {
        self.projection
            .folds
            .iter()
            .find(|&(&disp, _)| {
                disp > start_ix && disp <= start_ix + max_offset
            })
            .map(|(_, f)| (f.key, f.expanded))
    }

    #[cfg(test)]
    pub(crate) fn test_set_turn_expanded(
        &mut self,
        key: usize,
        show: bool,
        cx: &mut Context<'_, Self>,
    ) {
        self.set_turn_expanded(key, show, cx);
    }

    #[cfg(test)]
    pub(crate) const fn test_user_turn_ordinals(
        &self,
    ) -> &HashMap<usize, usize> {
        &self.user_turn_ordinals
    }

    #[cfg(test)]
    pub(crate) const fn test_turn_question_statuses(
        &self,
    ) -> &HashMap<usize, QuestionTurnStatus> {
        &self.turn_question_statuses
    }

    #[cfg(test)]
    pub(crate) const fn test_window_error_older(&self) -> bool {
        self.window_error_older
    }

    #[cfg(test)]
    pub(crate) fn test_row_ids(&self) -> &[u64] {
        &self.row_ids
    }

    #[cfg(test)]
    pub(crate) fn test_any_live_fold(&self) -> bool {
        self.projection.fold_meta.values().any(|m| m.live)
    }

    #[cfg(test)]
    pub(crate) fn test_unread_and_last_turn(&self) -> (usize, usize) {
        let st = self.current_reading_state();
        (st.unread_turns, st.last_turn_count)
    }

    #[cfg(test)]
    pub(crate) fn test_saved_reading_state(
        &self,
        session_id: &str,
    ) -> Option<reading_anchor::ReadingAnchorState> {
        self.reading_states.get(session_id).cloned()
    }

    #[cfg(test)]
    pub(crate) fn test_resource_counts(
        &self,
    ) -> (usize, usize, usize, usize, usize) {
        (
            self.lines.len(),
            self.row_focus.len(),
            self.expanded_rows.len(),
            self.measured_heights.len(),
            self.reading_states.len(),
        )
    }

    #[cfg(test)]
    pub(crate) fn first_visible_offset(&self) -> gpui::ListOffset {
        self.list.logical_scroll_top()
    }

    #[cfg(test)]
    pub(crate) fn first_visible_stable_message_id(&self) -> Option<String> {
        let top = self.list.logical_scroll_top();
        self.lines
            .get(top.item_ix)
            .and_then(reading_anchor::line_stable_message_id)
            .map(str::to_owned)
    }

    #[cfg(test)]
    pub(crate) fn highlighted_quote_row_id(&self) -> Option<u64> {
        self.highlighted_quote_row.map(|(row_id, _)| row_id)
    }

    pub(crate) fn set_artifacts(
        &mut self,
        artifacts: Vec<LibraryItem>,
        cx: &mut Context<'_, Self>,
    ) {
        self.artifacts = artifacts
            .into_iter()
            .map(|item| (item.id.clone(), item))
            .collect();
        self.refresh_session_artifacts_cache();
        self.list.remeasure_items(0..self.lines.len());
        cx.notify();
    }

    /// Snapshot of known deliverable artifacts for `@` mention search.
    #[must_use]
    pub(crate) fn artifact_items(&self) -> Vec<LibraryItem> {
        let mut items: Vec<LibraryItem> =
            self.artifacts.values().cloned().collect();
        items.sort_by_key(|item| std::cmp::Reverse(item.delivered_at_ms));
        items
    }

    pub fn artifact_title(&self, artifact_id: &str) -> Option<String> {
        self.artifacts
            .get(artifact_id)
            .map(|item| item.title.clone())
    }

    pub(crate) const fn set_suppress_trailing_stopped(
        &mut self,
        suppress: bool,
    ) {
        self.suppress_trailing_stopped = suppress;
    }

    /// Updates durable section-fold boundaries for `session_id`. Recomputes
    /// visible rows only when the boundary set actually changed for the active
    /// session (zero per-paint projection, zero model/memory side effects).
    pub(crate) fn set_fold_state(
        &mut self,
        session_id: Option<&str>,
        boundaries: Vec<FoldBoundary>,
        pending_turn_id: Option<String>,
        cx: &mut Context<'_, Self>,
    ) {
        let next_session = session_id.unwrap_or_default();
        let same_session = self.fold_session == next_session;
        let boundaries_changed =
            !same_session || self.fold_boundaries != boundaries;
        let pending_changed =
            !same_session || self.pending_fold_turn_id != pending_turn_id;
        if !boundaries_changed && !pending_changed {
            return;
        }
        self.fold_session.clear();
        self.fold_session.push_str(next_session);
        self.fold_boundaries = boundaries;
        self.pending_fold_turn_id = pending_turn_id;
        if boundaries_changed && self.session == next_session {
            self.apply_projection(Some(self.session.clone()), None, cx);
        } else if pending_changed && self.session == next_session {
            cx.notify();
        }
    }

    /// Toggles the transient UI-only expansion of one folded section.
    pub(crate) fn toggle_fold_section(
        &mut self,
        end_turn_id: &str,
        cx: &mut Context<'_, Self>,
    ) {
        let session_name = self.session.clone();
        self.touch_session_lru(&session_name);
        let expanded =
            self.expanded_fold_sections.entry(session_name).or_default();
        if !expanded.remove(end_turn_id) {
            expanded.insert(end_turn_id.to_owned());
        }
        self.apply_projection(Some(self.session.clone()), None, cx);
    }

    /// Ensures the folded section ending at `end_turn_id` is expanded in the
    /// active session (e.g. before scrolling to a search-anchor match).
    pub(crate) fn expand_fold_section_for(
        &mut self,
        end_turn_id: &str,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let session_name = self.session.clone();
        self.expand_fold_section_for_session(&session_name, end_turn_id, cx)
    }

    /// Ensures the folded section ending at `end_turn_id` is expanded for
    /// `session_id`, immediately re-projecting if `session_id` is active.
    pub(crate) fn expand_fold_section_for_session(
        &mut self,
        session_id: &str,
        end_turn_id: &str,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        if end_turn_id.trim().is_empty() {
            return false;
        }
        self.touch_session_lru(session_id);
        let inserted = self
            .expanded_fold_sections
            .entry(session_id.to_owned())
            .or_default()
            .insert(end_turn_id.to_owned());
        if inserted && self.session == session_id {
            self.apply_projection(Some(self.session.clone()), None, cx);
        }
        inserted
    }

    #[must_use]
    pub(in crate::feed) fn active_fold_boundaries(&self) -> &[FoldBoundary] {
        if self.fold_session == self.session {
            &self.fold_boundaries
        } else {
            &[]
        }
    }

    pub(crate) fn set_turn_attentions(
        &mut self,
        items: Vec<(usize, flowy_agent::AttentionItem)>,
        cx: &mut Context<'_, Self>,
    ) {
        let mut next: HashMap<usize, Vec<flowy_agent::AttentionItem>> =
            HashMap::new();
        for (turn_idx, item) in items {
            next.entry(turn_idx).or_default().push(item);
        }
        if next != self.turn_attentions {
            self.turn_attentions = next;
            self.rebuild_user_turn_ordinals();
            self.list.remeasure_items(0..self.lines.len());
            cx.notify();
        }
    }

    pub(in crate::feed) fn copy_row(
        &mut self,
        row_id: u64,
        text: String,
        cx: &mut Context<'_, Self>,
    ) {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        self.copy_epoch = self.copy_epoch.wrapping_add(1);
        let epoch = self.copy_epoch;
        self.copied_row = Some((row_id, epoch));
        cx.notify();
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(crate::motion::COPY_FEEDBACK)
                .await;
            let _ = weak.update(cx, |feed, cx| {
                if feed.copied_row == Some((row_id, epoch)) {
                    feed.copied_row = None;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(in crate::feed) fn toggle_detail(
        &mut self,
        id: u64,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(index) = self.row_ids.iter().position(|&row| row == id) {
            if self.expanded_rows.remove(&id) {
                // Keep the measured height cached so re-opening immediately
                // animates smoothly from 0 to its exact measured height.
            } else {
                self.expanded_rows.insert(id);
                self.measured_heights
                    .entry(id)
                    .or_insert_with(|| cx.new(|_| 0.0));
            }
            self.list.remeasure_items(index..index + 1);
            cx.notify();
        }
    }

    fn measured_height_for(
        &self,
        id: u64,
        cx: &Context<'_, Self>,
    ) -> (f32, Option<gpui::Entity<f32>>) {
        self.measured_heights
            .get(&id)
            .map_or((0.0, None), |entity| {
                (*entity.read(cx), Some(entity.clone()))
            })
    }

    pub(in crate::feed) fn reveal_collapsible(
        &self,
        anim_id: (&'static str, u64),
        row_id: u64,
        content: gpui::Div,
        cx: &Context<'_, Self>,
    ) -> gpui::AnyElement {
        // shortcut: first expansion plays opacity+slide while PrepaintBounds
        // captures natural height; subsequent expansions animate 0->H height.
        let policy = self.theme.motion_policy();
        let (measured, handle) = self.measured_height_for(row_id, cx);
        if let Some(entity) = handle {
            crate::motion::auto_height_reveal(
                anim_id,
                measured,
                policy,
                crate::motion::measure_height(content, entity),
            )
        } else {
            crate::motion::auto_height_reveal(
                anim_id, measured, policy, content,
            )
        }
    }

    pub(crate) fn sync_i18n(&mut self, i18n: I18n, cx: &mut Context<'_, Self>) {
        self.i18n = i18n;
        self.cleaned_replies.fill_with(Default::default);
        self.fold_labels =
            section_fold::FoldSectionLabels::from_i18n(&self.i18n);
        self.list.remeasure_items(0..self.lines.len());
        cx.notify();
    }

    #[cfg(test)]
    pub const fn verify_summary(
        &self,
    ) -> Option<&flowy_studio_ports::VerifySummaryProjection> {
        self.verify_summary.as_ref()
    }

    pub fn set_verify_summary(
        &mut self,
        summary: Option<flowy_studio_ports::VerifySummaryProjection>,
        cx: &mut Context<'_, Self>,
    ) {
        if self.verify_summary != summary {
            self.verify_summary = summary;
            cx.notify();
        }
    }

    pub fn set_verify_undo_in_flight(
        &mut self,
        in_flight: bool,
        cx: &mut Context<'_, Self>,
    ) {
        if self.verify_undo_in_flight != in_flight {
            self.verify_undo_in_flight = in_flight;
            cx.notify();
        }
    }

    pub(in crate::feed) fn t(&self, key: &str) -> String {
        self.i18n.t(key)
    }
    pub(in crate::feed) fn tf(
        &self,
        key: &str,
        vars: &[(&str, &str)],
    ) -> String {
        self.i18n.tf(key, vars)
    }
    pub(in crate::feed) fn format_duration_secs(&self, secs: u64) -> String {
        self.tf("chat.duration_secs", &[("n", &secs.max(1).to_string())])
    }

    /// Lightweight structural stamp `(line_count, running_tools, verifications)`
    /// that stays invariant across streaming text deltas so Diagnostics cache
    /// refresh never acquires the agent engine mutex per token.
    #[must_use]
    pub(crate) fn diagnostics_structural_stamp(&self) -> (usize, usize, usize) {
        if let (Some(total), Some(running), Some(verif)) = (
            self.window_total_source_lines,
            self.global_running_tools,
            self.global_verifications,
        ) {
            return (total, running, verif);
        }
        let mut running_tools = 0usize;
        let mut verifications = 0usize;
        for line in &self.lines {
            match line {
                ChatLine::ToolCall { running: true, .. } => running_tools += 1,
                ChatLine::Verification { .. } => verifications += 1,
                _ => {}
            }
        }
        (self.lines.len(), running_tools, verifications)
    }

    /// 0-based global turn index owning `self.lines[index]`, aligned with
    /// `collect_step_turns` and `project_diagnostic_spans`.
    #[must_use]
    pub(in crate::feed) fn turn_index_for_row(&self, index: usize) -> usize {
        self.global_turn_for_row(index).unwrap_or(0)
    }

    /// Resolves the immediately preceding `ToolCall::call_id` for an error
    /// `ToolResult` row, if present.
    #[must_use]
    pub(in crate::feed) fn tool_call_id_for_error_row(
        &self,
        index: usize,
    ) -> Option<String> {
        if index == 0 {
            return None;
        }
        match self.lines.get(index - 1) {
            Some(ChatLine::ToolCall { call_id, .. })
                if !call_id.trim().is_empty() =>
            {
                Some(call_id.clone())
            }
            _ => None,
        }
    }
}

impl Render for ChatFeed {
    fn render(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        if let Some(row_id) = self.pending_row_focus.take()
            && let Some(focus) = self.row_focus.get(&row_id)
        {
            focus.focus(window, cx);
        }
        let weak = cx.weak_entity();
        // Extend only the scroll viewport under the composer. Its flex slot
        // still tracks the live editor, attachments and any intervening cards.
        let overlap = px(24.);
        let canvas = self.theme.canvas();
        let follow = self
            .streaming_reply()
            .filter(|_| {
                self.list.logical_scroll_top().item_ix == self.lines.len()
                    && !self.window_has_newer
                    && self.effective_motion_policy(cx)
                        != flowy_ui::MotionPolicy::Reduced
            })
            .map(|id| stream_follow::Frame::new(id, window, cx));
        let scroll_host = flowy_ui::scroll_list_host(
            SharedString::from(format!("chat-feed-{}", self.session)),
            &self.list,
            &self.theme,
            self.t("a11y.scroll_chat_feed"),
            list(self.list.clone(), move |index, _, cx| {
                weak.update(cx, |feed, cx| {
                    #[cfg(test)]
                    {
                        feed.rendered += 1;
                        feed.rendered_rows.insert(feed.row_ids[index]);
                    }
                    let row = div()
                        .id(("chat-row", feed.row_ids[index]))
                        .when(
                            !matches!(
                                feed.lines[index],
                                ChatLine::Artifact { .. }
                            ),
                            |row| {
                                row.track_focus(
                                    &feed.row_focus[&feed.row_ids[index]],
                                )
                            },
                        )
                        .w_full()
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .max_w(px(crate::STAGE_MAX_W))
                                .px(feed.theme.space(32.))
                                .py(feed.theme.space(4.))
                                .child(feed.history_line(index, cx)),
                        )
                        .into_any_element();
                    if let Some(frame) = &follow {
                        frame.wrap(feed.row_ids[index], row)
                    } else {
                        row
                    }
                })
                .unwrap_or_else(|_| div().into_any_element())
            })
            .size_full()
            .pb(overlap + px(12.)),
        );
        let top = self.list.logical_scroll_top();
        let scroll_changed = self.last_seen_scroll_top != Some(top);
        let viewport_laid_out =
            self.list.viewport_bounds().size.height > px(0.);
        if !self.lines.is_empty() && scroll_changed {
            let anchor_turn = (top.item_ix < self.lines.len())
                .then(|| self.global_turn_for_row(top.item_ix))
                .flatten();
            let lines = &self.lines;
            let row_ids = &self.row_ids;
            let state =
                self.reading_states.entry(self.session.clone()).or_default();
            if top.item_ix < lines.len() {
                state.follow_bottom = false;
                reading_anchor::capture_visible_anchor(
                    state,
                    top,
                    lines,
                    row_ids,
                    anchor_turn,
                );
            } else if viewport_laid_out
                && !self.window_has_newer
                && self
                    .last_seen_scroll_top
                    .is_some_and(|prev| prev.item_ix < lines.len())
            {
                state.follow_bottom = true;
                state.unread_turns = 0;
                state.anchor_row_kind = None;
                state.anchor_message_id = None;
                state.anchor_row_id = None;
                state.anchor_fallback_ix = None;
                state.anchor_turn = None;
                state.anchor_offset_px = 0.0;
            }
            self.last_seen_scroll_top = Some(top);
            if viewport_laid_out && !self.session.is_empty() {
                if self.window_has_older
                    && !self.window_loading_older
                    && !self.window_error_older
                    && top.item_ix <= 2
                    && let Some(anchor) = self.window_oldest_anchor.clone()
                {
                    self.window_loading_older = true;
                    let weak_load = cx.weak_entity();
                    let req_session = self.session.clone();
                    cx.defer(move |cx| {
                        let _ = weak_load.update(cx, |feed, cx| {
                            if feed.session == req_session {
                                cx.emit(HistoryPageRequest::LoadOlder {
                                    anchor,
                                });
                            }
                        });
                    });
                } else if self.window_has_newer
                    && !self.window_loading_newer
                    && !self.window_error_newer
                    && top.item_ix >= self.lines.len().saturating_sub(6)
                    && let Some(anchor) = self.window_newest_anchor.clone()
                {
                    self.window_loading_newer = true;
                    let weak_load = cx.weak_entity();
                    let req_session = self.session.clone();
                    cx.defer(move |cx| {
                        let _ = weak_load.update(cx, |feed, cx| {
                            if feed.session == req_session {
                                cx.emit(HistoryPageRequest::LoadNewer {
                                    anchor,
                                });
                            }
                        });
                    });
                }
            }
        }
        let reading_state = self.current_reading_state();
        let weak_jump = cx.weak_entity();
        let weak_quote = cx.weak_entity();
        let weak_retry_older = cx.weak_entity();
        let older_banner = reading_anchor::render_older_history_banner(
            self.window_loading_older,
            self.window_error_older,
            self.theme,
            &self.i18n,
            move |_, _, cx| {
                let _ = weak_retry_older.update(cx, |feed, cx| {
                    if let Some(anchor) = feed.window_oldest_anchor.clone() {
                        feed.window_error_older = false;
                        feed.window_loading_older = true;
                        cx.emit(HistoryPageRequest::LoadOlder { anchor });
                        cx.notify();
                    }
                });
            },
        );
        let floating_pills = reading_anchor::render_floating_reading_pills(
            reading_state.unread_turns,
            (self.window_has_newer || !reading_state.follow_bottom).then(
                || {
                    if self.streaming_reply().is_some() {
                        reading_anchor::JumpHint::Writing
                    } else if self.finished_reply.is_some() {
                        reading_anchor::JumpHint::Ready
                    } else {
                        reading_anchor::JumpHint::Latest
                    }
                },
            ),
            reading_state.quote_return.is_some(),
            self.theme,
            &self.i18n,
            move |_, _, cx| {
                let _ = weak_jump.update(cx, |feed, cx| {
                    feed.jump_to_latest(cx);
                });
            },
            move |_, _, cx| {
                let _ = weak_quote.update(cx, |feed, cx| {
                    let _ = feed.return_to_quote_origin(cx);
                });
            },
        );
        let feed_host = div()
            .relative()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .size_full()
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .bottom(-overlap)
                    .child(scroll_host),
            )
            .child(
                div()
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom(-overlap)
                    .h(overlap + px(12.))
                    .bg(gpui::linear_gradient(
                        180.,
                        gpui::linear_color_stop(canvas.opacity(0.), 0.),
                        gpui::linear_color_stop(canvas, 1.),
                    )),
            )
            .children(older_banner)
            .children(floating_pills);
        let pending_fold_banner = (self.fold_session == self.session
            && self.pending_fold_turn_id.is_some())
        .then(|| {
            section_fold::render_pending_fold_banner(
                &self.fold_labels,
                self.theme,
            )
        });
        let Some(summary) = self.verify_summary.clone() else {
            if let Some(pending_banner) = pending_fold_banner {
                return div()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .size_full()
                    .flex()
                    .flex_col()
                    .child(feed_host)
                    .child(pending_banner)
                    .into_any_element();
            }
            return feed_host.into_any_element();
        };
        let undo_weak = cx.weak_entity();
        let banner = VerifySummaryBanner::new(summary, self.i18n.clone())
            .undo_in_flight(self.verify_undo_in_flight)
            .theme(self.theme)
            .on_undo(std::rc::Rc::new(
                move |run_id, task_id, target_wal_seq, _, cx| {
                    let _ = undo_weak.update(cx, |_, cx| {
                        cx.emit(ArtifactAction::UndoVerifiedMutation {
                            run_id: run_id.to_owned(),
                            task_id: task_id.to_owned(),
                            target_wal_seq,
                        });
                    });
                },
            ));
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .size_full()
            .flex()
            .flex_col()
            .child(feed_host)
            .children(pending_fold_banner)
            .child(
                div()
                    .flex_none()
                    .w_full()
                    .flex()
                    .justify_center()
                    .px(self.theme.space(32.))
                    .py(self.theme.space(6.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .max_w(px(crate::STAGE_MAX_W))
                            .child(banner),
                    ),
            )
            .into_any_element()
    }
}

pub(in crate::feed) use crate::ports::sanitize::is_known_i18n_key;
pub use crate::ports::sanitize::{
    sanitize_user_facing_bubble, sanitize_user_facing_summary,
};

#[cfg(test)]
mod summary_tests {
    use super::sanitize_user_facing_summary;

    #[test]
    fn summary_strips_markdown_headings_emphasis_links_and_redacts_secrets() {
        let out = sanitize_user_facing_summary(
            "## Summary\n\n- **Done** see [report](https://example.com) in `main.rs` with token=sk-1234567890abcdef",
            &|k| k.to_owned(),
        );
        assert!(
            !out.contains("##")
                && !out.contains("**")
                && !out.contains("https://example.com")
                && !out.contains('`'),
            "raw markdown leaked in summary: {out}"
        );
        assert!(
            out.contains("Summary")
                && out.contains("Done")
                && out.contains("report")
                && out.contains("main.rs"),
            "plain text content lost in summary: {out}"
        );
        assert!(
            !out.contains("sk-1234567890abcdef"),
            "secret must remain redacted: {out}"
        );
    }
}
