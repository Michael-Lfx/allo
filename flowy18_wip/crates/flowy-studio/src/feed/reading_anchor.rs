//! Per-session reading anchor, follow-bottom state, turn-counted unread pill,
//! and quote-jump return anchor for `ChatFeed`.

use flowy_agent::ChatLine;
use flowy_i18n::I18n;
use flowy_ui as theme;
use gpui::{AnyElement, FontWeight, ListOffset, div, prelude::*, px};

/// Saved viewport anchor before a quote jump so the user can return cleanly.
#[derive(Clone, Debug, PartialEq)]
pub struct QuoteReturnAnchor {
    pub message_id: Option<String>,
    pub row_id: Option<u64>,
    /// Verbatim snapshot captured only when `message_id` is `None`, preventing
    /// return jumps onto a different row that reused the same `row_id`.
    pub line_snapshot: Option<ChatLine>,
    pub offset_px: f32,
}

/// Per-conversation reading position state preserved across Work visits,
/// background writebacks, and session switches.
#[derive(Clone, Debug, PartialEq)]
pub struct ReadingAnchorState {
    pub follow_bottom: bool,
    pub unread_turns: usize,
    pub anchor_message_id: Option<String>,
    pub anchor_row_id: Option<u64>,
    pub anchor_offset_px: f32,
    pub last_turn_count: usize,
    pub quote_return: Option<QuoteReturnAnchor>,
}

impl Default for ReadingAnchorState {
    fn default() -> Self {
        Self {
            follow_bottom: true,
            unread_turns: 0,
            anchor_message_id: None,
            anchor_row_id: None,
            anchor_offset_px: 0.0,
            last_turn_count: 0,
            quote_return: None,
        }
    }
}

/// Extracts the stable message ID of a feed row when present.
#[must_use]
pub fn line_stable_message_id(line: &ChatLine) -> Option<&str> {
    match line {
        ChatLine::User {
            message_id: Some(id),
            ..
        }
        | ChatLine::Assistant {
            message_id: Some(id),
            ..
        } if !id.trim().is_empty() => Some(id.as_str()),
        ChatLine::Artifact { artifact_id }
            if !artifact_id.trim().is_empty() =>
        {
            Some(artifact_id.as_str())
        }
        ChatLine::ToolCall { call_id, .. } if !call_id.trim().is_empty() => {
            Some(call_id.as_str())
        }
        ChatLine::Verification { report_id, .. }
            if !report_id.trim().is_empty() =>
        {
            Some(report_id.as_str())
        }
        _ => None,
    }
}

/// Counts incoming reply rows (assistant replies and standalone background
/// writeback/automation replies) so sending a user prompt and scrolling up
/// still triggers a 1-turn unread pill when the first reply arrives, while
/// streaming deltas of that same reply never double-count.
#[must_use]
pub fn count_logical_turns(lines: &[ChatLine]) -> usize {
    lines
        .iter()
        .filter(|line| {
            matches!(
                line,
                ChatLine::Assistant { .. } | ChatLine::AutomationResult { .. }
            )
        })
        .count()
}

/// Captures the current first visible row's stable anchor metadata.
pub fn capture_visible_anchor(
    state: &mut ReadingAnchorState,
    top: ListOffset,
    lines: &[ChatLine],
    row_ids: &[u64],
) {
    state.anchor_offset_px = f32::from(top.offset_in_item);
    state.anchor_row_id = row_ids.get(top.item_ix).copied();
    state.anchor_message_id = lines
        .get(top.item_ix)
        .and_then(line_stable_message_id)
        .map(str::to_owned);
}

/// Resolves the best matching row index for a saved [`ReadingAnchorState`],
/// preferring exact `anchor_message_id`, then `anchor_row_id`.
#[must_use]
pub fn resolve_anchor_index(
    state: &ReadingAnchorState,
    lines: &[ChatLine],
    row_ids: &[u64],
) -> Option<usize> {
    if let Some(msg_id) = state.anchor_message_id.as_deref()
        && let Some(ix) = lines
            .iter()
            .position(|line| line_stable_message_id(line) == Some(msg_id))
    {
        return Some(ix);
    }
    state
        .anchor_row_id
        .and_then(|rid| row_ids.iter().position(|&candidate| candidate == rid))
}

/// Renders the bottom-floating unread turns pill and/or quote-return capsule.
#[must_use]
pub fn render_floating_reading_pills(
    unread_turns: usize,
    has_quote_return: bool,
    theme: theme::ResolvedTheme,
    i18n: &I18n,
    on_jump_latest: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App)
    + 'static,
    on_return_quote: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App)
    + 'static,
) -> Option<AnyElement> {
    if unread_turns == 0 && !has_quote_return {
        return None;
    }
    let mut row = div()
        .id("chat-reading-float-bar")
        .absolute()
        .bottom(px(10.))
        .left_0()
        .right_0()
        .flex()
        .items_center()
        .justify_center()
        .gap(theme.space(8.));

    if has_quote_return {
        let label = i18n.t("chat.quote_return_pill");
        row = row.child(
            theme::interactive("chat-quote-return-pill", label.clone(), &theme)
                .debug_selector(|| "chat-quote-return-pill".to_owned())
                .occlude()
                .h(px(28.))
                .px(theme.space(12.))
                .rounded(theme.radius_pill())
                .border_1()
                .border_color(theme.control_border())
                .bg(theme.card())
                .shadow_sm()
                .flex()
                .items_center()
                .gap(px(5.))
                .cursor_pointer()
                .hover(move |s| s.bg(theme.soft()))
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.ink())
                        .child(label),
                )
                .on_click(on_return_quote),
        );
    }

    if unread_turns > 0 {
        let count_str = unread_turns.to_string();
        let label =
            i18n.tf("chat.unread_turns_pill", &[("count", count_str.as_str())]);
        row = row.child(
            theme::interactive("chat-unread-pill", label.clone(), &theme)
                .debug_selector(|| "chat-unread-pill".to_owned())
                .occlude()
                .h(px(28.))
                .px(theme.space(12.))
                .rounded(theme.radius_pill())
                .border_1()
                .border_color(theme.accent().opacity(0.45))
                .bg(theme.card())
                .shadow_sm()
                .flex()
                .items_center()
                .gap(px(5.))
                .cursor_pointer()
                .hover(move |s| s.bg(theme.soft()))
                .child(
                    div()
                        .size(px(6.))
                        .flex_none()
                        .rounded_full()
                        .bg(theme.accent()),
                )
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.ink())
                        .child(label),
                )
                .on_click(on_jump_latest),
        );
    }

    Some(row.into_any_element())
}
