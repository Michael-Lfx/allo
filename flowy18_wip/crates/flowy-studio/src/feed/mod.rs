//! Independently rendered, variable-height message feed and elapsed-time indicator.

use std::collections::{HashMap, HashSet};

use flowy_agent::{
    ChatHistory, ChatLine, QuestionTurnPhase, QuestionTurnStatus, TurnStatus,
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
mod indicator;
mod navigation;
mod process_blocks;
mod settlement;
#[cfg(test)]
mod tests;
mod user_bubble;

pub use indicator::{WorkingIndicator, WorkingIndicatorEvent};
#[cfg(test)]
pub use process_blocks::tool_result_display_label;
#[cfg(test)]
use settlement::collect_latest_deliverables;
pub use settlement::session_verification_summary;
pub use settlement::{
    DeliverableItem, DeliverableVerifyBadge, FailedVerificationItem,
};
use settlement::{
    analyze_session_verifications, attach_badges, collect_settled_entries,
};

pub struct ChatFeed {
    pub(in crate::feed) lines: Vec<ChatLine>,
    session: String,
    states: HashMap<String, StoredFeed>,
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
    _theme_sub: Subscription,
    #[cfg(test)]
    rendered: usize,
    #[cfg(test)]
    rendered_rows: HashSet<u64>,
}

pub struct OpenTask(pub String);
pub struct OpenAttention(pub crate::work_actions::AttentionNavTarget);
#[derive(Clone, Debug)]
pub enum ArtifactAction {
    Preview(String),
    SaveAs(String),
    LocateSource {
        session_id: String,
        artifact_id: String,
    },
    OverrideDeliver {
        session_id: Option<String>,
        report_id: String,
        artifact_path: String,
    },
}

impl gpui::EventEmitter<OpenTask> for ChatFeed {}
impl gpui::EventEmitter<OpenAttention> for ChatFeed {}
impl gpui::EventEmitter<ArtifactAction> for ChatFeed {}

/// Ask the panel to reveal a file's folder. The feed only emits: opening can
/// fail, and the failure needs the panel's notice channel.
pub struct RevealFile(pub String);

impl gpui::EventEmitter<RevealFile> for ChatFeed {}

/// Ask the panel to open the deliverables drawer for one turn's files.
pub struct OpenDeliverables(pub Vec<flowy_agent::FileEntry>);

impl gpui::EventEmitter<OpenDeliverables> for ChatFeed {}

/// Ask the panel to attach a structured quote from a chat bubble.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuoteMessage {
    pub role: crate::quote::QuoteRole,
    pub text: String,
    pub source_message_id: Option<String>,
    pub attachment_summary: Option<String>,
    pub preview_image: Option<std::path::PathBuf>,
}

impl QuoteMessage {
    #[must_use]
    pub fn from_active_quote(quote: crate::quote::ActiveQuote) -> Self {
        Self {
            role: quote.role,
            text: quote.excerpt,
            source_message_id: quote.source_message_id,
            attachment_summary: quote.attachment_summary,
            preview_image: quote.preview_image,
        }
    }
}

impl gpui::EventEmitter<QuoteMessage> for ChatFeed {}
impl gpui::EventEmitter<crate::ports::InspectRequest> for ChatFeed {}

/// Ask the panel to execute a context chip action clicked inside a sent bubble.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BubbleChipActivated(pub crate::context_chips::ContextChipAction);

impl gpui::EventEmitter<BubbleChipActivated> for ChatFeed {}

/// Ask the panel to open the shared local-file / image lightbox preview modal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewLocalFile(pub crate::panel::LocalFilePreviewRequest);

impl gpui::EventEmitter<PreviewLocalFile> for ChatFeed {}

/// Ask the panel to show a localized transient notice triggered by a feed click.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeedNotice(pub &'static str);

impl gpui::EventEmitter<FeedNotice> for ChatFeed {}

/// Ask the panel to retry a failed or interrupted scheduled automation run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RetryAutomation(pub String);

impl gpui::EventEmitter<RetryAutomation> for ChatFeed {}

struct StoredFeed {
    lines: Vec<ChatLine>,
    row_ids: Vec<u64>,
    list: ListState,
}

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

const fn line_affects_deliverables_cache(line: &ChatLine) -> bool {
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

    fn rebuild_user_turn_ordinals(&mut self) {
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
                    .filter(|row| {
                        projection.folds.get(row)
                            != self.projection.folds.get(row)
                    })
                    .copied(),
            )
            .chain(
                projection
                    .folds
                    .keys()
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
                    .filter(|row| {
                        projection.fold_meta.get(row)
                            != self.projection.fold_meta.get(row)
                    })
                    .copied(),
            )
            .chain(
                projection
                    .fold_meta
                    .keys()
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

    pub(in crate::feed) fn origin_attention_pills(
        &self,
        index: usize,
        row_id: u64,
        cx: &Context<'_, Self>,
    ) -> Vec<gpui::AnyElement> {
        self.user_turn_ordinals
            .get(&index)
            .and_then(|turn| self.turn_attentions.get(turn))
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .enumerate()
            .map(|(ix, item)| {
                let (fg, bg) =
                    if item.severity == flowy_agent::AttentionSeverity::Error {
                        (self.theme.danger(), self.theme.danger_bg())
                    } else {
                        (
                            self.theme.status_attention(),
                            self.theme.status_attention_bg(),
                        )
                    };
                let state_key = match item.kind {
                    flowy_agent::AttentionKind::PendingCard => {
                        "board.state_needs_approval"
                    }
                    flowy_agent::AttentionKind::NeedsVerification => {
                        "chat.status_needs_verification"
                    }
                    flowy_agent::AttentionKind::DeliveryFailed => {
                        "chat.status_delivery_failed"
                    }
                    flowy_agent::AttentionKind::Partial => {
                        "chat.status_partial"
                    }
                    flowy_agent::AttentionKind::LegacyCardlessWaiting => {
                        "notice.legacy_waiting_no_card"
                    }
                    flowy_agent::AttentionKind::Failed
                    | flowy_agent::AttentionKind::VerificationFailed => {
                        "chat.status_error"
                    }
                };
                let state = self.t(state_key);
                let title = crate::ports::redact_trace_text(item.title.trim());
                let summary = if title.is_empty() {
                    state
                } else {
                    format!("{state} \u{00b7} {title}")
                };
                let a11y = self.i18n.tf(
                    "a11y.origin_attention_target_titled",
                    &[("title", summary.as_str())],
                );
                let nav =
                    crate::work_actions::AttentionNavTarget::from_item(item);
                flowy_ui::interactive(
                    ("chat-origin-attn", row_id * 31 + ix as u64),
                    a11y,
                    &self.theme,
                )
                .debug_selector(|| "chat-origin-attention-pill".to_owned())
                .max_w(px(560.))
                .px(self.theme.space(10.))
                .py(px(3.))
                .rounded(self.theme.radius_pill())
                .border_1()
                .border_color(fg.opacity(0.45))
                .bg(bg)
                .cursor_pointer()
                .hover(|s| s.opacity(0.85))
                .flex()
                .items_center()
                .gap(self.theme.space(6.))
                .child(div().size(px(6.)).flex_none().rounded_full().bg(fg))
                .child(
                    div()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .text_xs()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(fg)
                        .child(summary),
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(OpenAttention(nav.clone()));
                }))
                .into_any_element()
            })
            .collect()
    }

    pub(in crate::feed) fn question_status_badge(
        &self,
        index: usize,
        row_id: u64,
    ) -> Option<gpui::AnyElement> {
        let turn = self.user_turn_ordinals.get(&index)?;
        let qs = self.turn_question_statuses.get(turn)?;
        let status_label = if qs.phase == QuestionTurnPhase::Processing {
            self.t("chat.question_processing")
        } else {
            let phase_text = match qs.phase {
                QuestionTurnPhase::Processing => {
                    self.t("chat.question_processing")
                }
                QuestionTurnPhase::Queued => self.t("chat.bg_work_queued"),
                QuestionTurnPhase::Running => qs
                    .stage_hint
                    .as_deref()
                    .and_then(|raw| {
                        crate::pending_card::sanitize_public_progress_segment(
                            raw,
                            &|k| self.t(k),
                        )
                    })
                    .unwrap_or_else(|| self.t("chat.status_running")),
                QuestionTurnPhase::Retrying => self.t("chat.question_retrying"),
                QuestionTurnPhase::WaitingForUser => {
                    self.t("chat.status_waiting_for_user")
                }
                QuestionTurnPhase::Completed => self.t("chat.status_completed"),
                QuestionTurnPhase::Stopped => self.t("chat.status_stopped"),
                QuestionTurnPhase::Failed => self.t("chat.status_error"),
                QuestionTurnPhase::NeedsVerification => {
                    self.t("chat.status_needs_verification")
                }
            };
            if qs.work_id.is_some() || qs.goal.is_some() {
                let clean_goal =
                    qs.goal.as_deref().map(str::trim).filter(|g| !g.is_empty());
                let scheduled = clean_goal.map_or_else(
                    || self.t("chat.question_scheduled"),
                    |goal| {
                        self.i18n.tf(
                            "chat.question_scheduled_titled",
                            &[("goal", goal)],
                        )
                    },
                );
                format!("{scheduled} · {phase_text}")
            } else {
                phase_text
            }
        };
        let policy = self.theme.motion_policy();
        let (leading, qs_fg, qs_border, qs_bg) = match qs.phase {
            QuestionTurnPhase::Processing
            | QuestionTurnPhase::Queued
            | QuestionTurnPhase::Running
            | QuestionTurnPhase::Retrying => (
                crate::motion::live_dot(
                    ("chat-question-dot", row_id),
                    self.theme.status_active(),
                    policy,
                ),
                self.theme.ink(),
                self.theme.status_active().opacity(0.35),
                self.theme.status_active_bg(),
            ),
            QuestionTurnPhase::WaitingForUser
            | QuestionTurnPhase::NeedsVerification => (
                div()
                    .size(px(6.))
                    .flex_none()
                    .rounded_full()
                    .bg(self.theme.status_attention())
                    .into_any_element(),
                self.theme.status_attention(),
                self.theme.status_attention().opacity(0.45),
                self.theme.status_attention_bg(),
            ),
            QuestionTurnPhase::Failed => (
                div()
                    .size(px(6.))
                    .flex_none()
                    .rounded_full()
                    .bg(self.theme.danger())
                    .into_any_element(),
                self.theme.danger(),
                self.theme.danger().opacity(0.45),
                self.theme.danger_bg(),
            ),
            QuestionTurnPhase::Completed => (
                flowy_ui::icons::check()
                    .size(px(12.))
                    .text_color(self.theme.status_verified())
                    .into_any_element(),
                self.theme.muted(),
                self.theme.hairline(),
                self.theme.soft().opacity(0.55),
            ),
            QuestionTurnPhase::Stopped => (
                div()
                    .size(px(6.))
                    .flex_none()
                    .rounded_full()
                    .bg(self.theme.muted())
                    .into_any_element(),
                self.theme.muted(),
                self.theme.hairline(),
                self.theme.soft().opacity(0.55),
            ),
        };
        Some(
            div()
                .w_full()
                .pt(px(2.))
                .flex()
                .justify_start()
                .child(
                    div()
                        .id(("chat-question-status", row_id))
                        .debug_selector(|| "chat-question-status".to_owned())
                        .role(gpui::Role::Status)
                        .aria_label(status_label.clone())
                        .max_w(px(560.))
                        .px(self.theme.space(10.))
                        .py(px(4.))
                        .rounded(self.theme.radius_pill())
                        .border_1()
                        .border_color(qs_border)
                        .bg(qs_bg)
                        .flex()
                        .items_center()
                        .gap(self.theme.space(6.))
                        .child(leading)
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .text_xs()
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(qs_fg)
                                .child(status_label),
                        ),
                )
                .into_any_element(),
        )
    }

    fn sync_rows(
        &mut self,
        session: Option<String>,
        lines: Vec<ChatLine>,
        cx: &mut Context<'_, Self>,
    ) {
        let session = session.unwrap_or_default();
        let changed_session = self.session != session;
        if changed_session {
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
            self.highlighted_quote_row = None;
            self.quote_highlight_task = None;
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
                self.rebuild_user_turn_ordinals();
                self.refresh_deliverables_cache();
                cx.notify();
            }
            return;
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
        let old_top = self.list.logical_scroll_top();
        let top_id = self.row_ids.get(old_top.item_ix).copied();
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
        if let Some(top) = top_id
            .and_then(|id| ids.iter().position(|candidate| *candidate == id))
        {
            self.list.scroll_to(gpui::ListOffset {
                item_ix: top,
                offset_in_item: old_top.offset_in_item,
            });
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

    fn refresh_session_artifacts_cache(&mut self) {
        let mut seen = HashSet::new();
        let mut resolved = Vec::new();
        for line in self.lines.iter().rev() {
            if let ChatLine::Artifact { artifact_id } = line
                && seen.insert(artifact_id.as_str())
                && let Some(item) = self.artifacts.get(artifact_id)
            {
                resolved.push(item.clone());
            }
        }
        self.cached_session_artifacts = resolved;
    }

    fn refresh_deliverables_cache(&mut self) {
        let (settled, badges, failures) =
            analyze_session_verifications(&self.lines);
        self.cached_failed_verifications = failures
            .into_iter()
            .map(|verdict| {
                let formatted = self.format_verification_issues(verdict.issues);
                let summary = if formatted.is_empty() {
                    self.t("verify.card.failed")
                } else {
                    formatted.join(" · ")
                };
                FailedVerificationItem {
                    report_id: verdict.report_id.to_owned(),
                    artifact_path: verdict.artifact_path.to_owned(),
                    issue_count: verdict.issues.len(),
                    summary,
                }
            })
            .collect();
        let latest_entries =
            collect_settled_entries(&self.lines, &settled, true);
        let all_entries = collect_settled_entries(&self.lines, &settled, false);
        self.cached_latest_items = latest_entries
            .clone()
            .map(|entries| attach_badges(entries, &badges));
        self.cached_all_items =
            all_entries.map(|entries| attach_badges(entries, &badges));
        self.cached_latest_deliverables = latest_entries;
        self.verification_settlement = settled;
        self.verification_badges = badges;
        self.cached_has_trace_attention =
            !self.cached_failed_verifications.is_empty()
                || self.lines.iter().any(|line| match line {
                    ChatLine::ToolResult { is_error: true, .. } => true,
                    ChatLine::Verification {
                        provenance_warnings,
                        ..
                    } => !provenance_warnings.is_empty(),
                    _ => false,
                });
        self.refresh_session_artifacts_cache();
    }

    /// The most recent turn's deliverable files for the drawer toggle,
    /// combining file-change summaries with verified/overridden artifacts
    /// while excluding failed unverified verification cards (§8.3).
    pub(crate) fn latest_deliverables(
        &self,
    ) -> Option<Vec<flowy_agent::FileEntry>> {
        self.cached_latest_deliverables.clone()
    }

    pub fn latest_deliverable_items(&self) -> Option<Vec<DeliverableItem>> {
        self.cached_latest_items.clone()
    }

    pub fn all_deliverable_items(&self) -> Option<Vec<DeliverableItem>> {
        self.cached_all_items.clone()
    }

    #[must_use]
    pub fn failed_verifications(&self) -> &[FailedVerificationItem] {
        &self.cached_failed_verifications
    }

    #[must_use]
    pub fn session_artifacts(&self) -> &[LibraryItem] {
        &self.cached_session_artifacts
    }

    #[must_use]
    pub const fn has_trace_attention(&self) -> bool {
        self.cached_has_trace_attention
    }

    /// Cached count of current-session deliverables (O(1) for `top_bar`).
    #[must_use]
    pub(crate) fn latest_deliverable_count(&self) -> usize {
        self.cached_latest_deliverables.as_ref().map_or(0, Vec::len)
    }

    /// Returns `true` when `path` has an unsettled failed verification as its
    /// latest chronological verdict in the active session (§8.3).
    #[must_use]
    pub(crate) fn is_path_failed(&self, path: &str) -> bool {
        let key = crate::ports::canonical_path_key(path);
        self.verification_settlement.get(&key) == Some(&false)
    }

    /// Filters a historical file list against the session's latest
    /// verification settlement and deduplicates canonical paths (§8.3).
    pub(crate) fn filter_settled_deliverables(
        &self,
        files: Vec<flowy_agent::FileEntry>,
    ) -> Vec<flowy_agent::FileEntry> {
        let mut seen = HashSet::new();
        files
            .into_iter()
            .filter(|file| {
                let key = crate::ports::canonical_path_key(&file.path);
                self.verification_settlement.get(&key) != Some(&false)
                    && seen.insert(key)
            })
            .collect()
    }

    pub fn filter_settled_deliverable_items(
        &self,
        files: Vec<flowy_agent::FileEntry>,
    ) -> Vec<DeliverableItem> {
        let filtered = self.filter_settled_deliverables(files);
        attach_badges(filtered, &self.verification_badges)
    }

    pub(crate) fn sync_i18n(&mut self, i18n: I18n, cx: &mut Context<'_, Self>) {
        self.i18n = i18n;
        self.list.remeasure_items(0..self.lines.len());
        cx.notify();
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
        flowy_ui::scroll_list_host(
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
        )
    }
}

pub(in crate::feed) fn is_known_i18n_key(text: &str) -> bool {
    text.starts_with("chat.")
        || text.starts_with("notice.")
        || text.starts_with("board.")
}

fn sanitize_line_if_key(
    line: &str,
    t: &dyn Fn(&str) -> String,
) -> Option<String> {
    let lt = line.trim();
    if let Some(fname) = lt.strip_prefix("chat.full_text_truncated_open_file:")
    {
        Some(
            t("chat.full_text_truncated_open_file")
                .replace("{name}", fname.trim()),
        )
    } else if is_known_i18n_key(lt) && lt.split_whitespace().count() == 1 {
        Some(t(lt))
    } else {
        None
    }
}

/// Sanitize default user-facing assistant bubbles by localizing leaked i18n keys
/// or suspension control tokens and stripping internal runtime jargon/IDs.
pub fn sanitize_user_facing_bubble(
    text: &str,
    t: &dyn Fn(&str) -> String,
) -> String {
    let trimmed = text.trim();
    if trimmed.starts_with("USER_CHOICE_REQUIRED:") {
        return t("chat.status_waiting_for_user");
    }
    if trimmed.starts_with("TOOL_APPROVAL_REQUIRED:") {
        return t("board.state_needs_approval");
    }
    if let Some(single) = sanitize_line_if_key(trimmed, t) {
        return single;
    }
    if text.lines().any(|l| sanitize_line_if_key(l, t).is_some()) {
        return text
            .lines()
            .map(|l| {
                sanitize_line_if_key(l, t).unwrap_or_else(|| {
                    flowy_agent::sanitize_user_facing_text(l)
                })
            })
            .collect::<Vec<_>>()
            .join("\n");
    }
    flowy_agent::sanitize_user_facing_text(text)
}

/// Sanitize and redact user-facing summary/preview text.
///
/// Strips leaked i18n keys, suspension tokens, raw Markdown markers, runtime
/// jargon, and secrets before rendering in Board cards, Notification Center
/// rows, or Dock previews.
pub fn sanitize_user_facing_summary(
    raw: &str,
    t: &dyn Fn(&str) -> String,
) -> String {
    let bubble = sanitize_user_facing_bubble(raw, t);
    let plain = flowy_agent::strip_markdown_inline(&bubble);
    crate::ports::redact_trace_text(&plain)
}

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
