//! Independently rendered, variable-height message feed and elapsed-time indicator.

use std::collections::{HashMap, HashSet};

#[cfg(test)]
use flowy_agent::TurnStatus;
use flowy_agent::{ChatHistory, ChatLine, QuestionTurnStatus};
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
mod navigation;
mod process_blocks;
mod projection_sync;
mod reading_anchor;
mod settlement;
#[cfg(test)]
mod tests;
mod turn_badges;
mod user_bubble;
mod verify_summary_banner;

pub use events::{
    ArtifactAction, BubbleChipActivated, FeedNotice, OpenAttention,
    OpenDeliverables, OpenTask, PreviewLocalFile, QuoteMessage,
    RetryAutomation, RevealFile,
};
pub use indicator::{WorkingIndicator, WorkingIndicatorEvent};
#[cfg(test)]
pub use process_blocks::tool_result_display_label;
#[cfg(test)]
use projection_sync::line_affects_deliverables_cache;
#[cfg(test)]
use settlement::collect_latest_deliverables;
pub use settlement::session_verification_summary;
pub use settlement::{
    DeliverableItem, DeliverableVerifyBadge, FailedVerificationItem,
};
pub use verify_summary_banner::{
    VerifySummaryBanner, VerifySummaryRefreshSlot, VerifyUndoCallback,
};

pub struct ChatFeed {
    pub(in crate::feed) lines: Vec<ChatLine>,
    session: String,
    states: HashMap<String, StoredFeed>,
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
    expanded_turns: HashMap<String, HashSet<usize>>,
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

struct StoredFeed {
    lines: Vec<ChatLine>,
    row_ids: Vec<u64>,
    list: ListState,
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
            row_ids: Vec::new(),
            next_row_id: 0,
            row_focus: HashMap::new(),
            artifacts: HashMap::new(),
            pending_row_focus: None,
            override_checked: HashSet::new(),
            session: session.unwrap_or_default(),
            states: HashMap::new(),
            reading_states: HashMap::new(),
            last_seen_scroll_top: None,
            list,
            expanded_rows: HashSet::new(),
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
            expanded_turns: HashMap::new(),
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
        let turns = reading_anchor::count_logical_turns(&self.lines);
        let lines = &self.lines;
        let row_ids = &self.row_ids;
        let state =
            self.reading_states.entry(self.session.clone()).or_default();
        state.follow_bottom = false;
        state.last_turn_count = turns;
        reading_anchor::capture_visible_anchor(state, top, lines, row_ids);
        cx.notify();
    }

    /// Explicitly scrolls back to the newest message, clears unread turn count,
    /// and resumes following the bottom.
    pub(crate) fn jump_to_latest(&mut self, cx: &mut Context<'_, Self>) {
        let len = self.lines.len();
        let turns = reading_anchor::count_logical_turns(&self.lines);
        let state = self.current_reading_state_mut();
        state.follow_bottom = true;
        state.unread_turns = 0;
        state.anchor_message_id = None;
        state.anchor_row_id = None;
        state.anchor_offset_px = 0.0;
        state.last_turn_count = turns;
        let bottom = gpui::ListOffset {
            item_ix: len,
            offset_in_item: px(0.),
        };
        self.list.scroll_to(bottom);
        self.last_seen_scroll_top = Some(bottom);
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
        if self.lines.is_empty() {
            cx.emit(FeedNotice("notice.quote_target_missing"));
            cx.notify();
            return false;
        }
        let target_ix = if let Some(msg_id) = anchor.message_id.as_deref() {
            self.lines.iter().position(|line| {
                reading_anchor::line_stable_message_id(line) == Some(msg_id)
            })
        } else {
            anchor.row_id.and_then(|rid| {
                let ix = self.row_ids.iter().position(|&c| c == rid)?;
                let line = self.lines.get(ix)?;
                (reading_anchor::line_stable_message_id(line).is_none()
                    && anchor.line_snapshot.as_ref() == Some(line))
                .then_some(ix)
            })
        };
        let Some(target_ix) = target_ix else {
            cx.emit(FeedNotice("notice.quote_target_missing"));
            cx.notify();
            return false;
        };
        let top = gpui::ListOffset {
            item_ix: target_ix,
            offset_in_item: px(anchor.offset_px),
        };
        self.list.scroll_to(top);
        let lines = &self.lines;
        let row_ids = &self.row_ids;
        let state =
            self.reading_states.entry(self.session.clone()).or_default();
        state.follow_bottom = false;
        reading_anchor::capture_visible_anchor(state, top, lines, row_ids);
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

    /// 0-based turn index owning `self.lines[index]`, aligned with
    /// `collect_step_turns` and `project_diagnostic_spans`.
    #[must_use]
    pub(in crate::feed) fn turn_index_for_row(&self, index: usize) -> usize {
        let end = (index + 1).min(self.lines.len());
        let user_count = self.lines[..end]
            .iter()
            .filter(|line| matches!(line, ChatLine::User { .. }))
            .count();
        user_count.saturating_sub(1)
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
                    div()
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
                        .into_any_element()
                })
                .unwrap_or_else(|_| div().into_any_element())
            })
            .size_full(),
        );
        let top = self.list.logical_scroll_top();
        let scroll_changed = self.last_seen_scroll_top != Some(top);
        let viewport_laid_out =
            self.list.viewport_bounds().size.height > px(0.);
        if !self.lines.is_empty() && scroll_changed {
            let lines = &self.lines;
            let row_ids = &self.row_ids;
            let state =
                self.reading_states.entry(self.session.clone()).or_default();
            if top.item_ix < lines.len() {
                state.follow_bottom = false;
                reading_anchor::capture_visible_anchor(
                    state, top, lines, row_ids,
                );
            } else if viewport_laid_out
                && self
                    .last_seen_scroll_top
                    .is_some_and(|prev| prev.item_ix < lines.len())
            {
                state.follow_bottom = true;
                state.unread_turns = 0;
                state.anchor_message_id = None;
                state.anchor_row_id = None;
                state.anchor_offset_px = 0.0;
            }
            self.last_seen_scroll_top = Some(top);
        }
        let reading_state = self.current_reading_state();
        let weak_jump = cx.weak_entity();
        let weak_quote = cx.weak_entity();
        let floating_pills = reading_anchor::render_floating_reading_pills(
            reading_state.unread_turns,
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
            .child(scroll_host)
            .children(floating_pills);
        let Some(summary) = self.verify_summary.clone() else {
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
