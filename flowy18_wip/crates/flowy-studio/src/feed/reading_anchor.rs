//! Per-session reading anchor, follow-bottom state, turn-counted unread pill,
//! edge pagination banners, and bounded quote-jump return anchor for `ChatFeed`.

use std::hash::{Hash, Hasher};

use flowy_agent::{ChatHistoryRowKind, ChatLine};
use flowy_i18n::I18n;
use flowy_ui as theme;
use gpui::{AnyElement, FontWeight, ListOffset, div, prelude::*, px};

/// Saved viewport anchor before a quote jump so the user can return cleanly.
/// Stores only a 16-byte content fingerprint when `message_id` is `None` so
/// large message bodies are never retained across pagination or session switches.
#[derive(Clone, Debug, PartialEq)]
pub struct QuoteReturnAnchor {
    pub row_kind: Option<ChatHistoryRowKind>,
    pub message_id: Option<String>,
    /// Global 0-based turn index of the anchor row for ID-less rows
    /// (`Status` / `ToolCall` / `Verification` / legacy ID-less messages) so
    /// a cross-page return can re-open `Around(TurnIndex)` and land on the
    /// owning turn even after the original loaded window is replaced.
    pub turn_index: Option<usize>,
    pub row_id: Option<u64>,
    pub content_fingerprint: Option<(u64, u64)>,
    pub offset_px: f32,
}

/// Per-conversation lightweight reading position preserved across Work visits,
/// background writebacks, and session switches (heavy row entities are evicted).
#[derive(Clone, Debug, PartialEq)]
pub struct ReadingAnchorState {
    pub follow_bottom: bool,
    pub unread_turns: usize,
    pub anchor_row_kind: Option<ChatHistoryRowKind>,
    pub anchor_message_id: Option<String>,
    pub anchor_row_id: Option<u64>,
    /// Bounded `(item_ix, fingerprint)` fallback strictly for ID-less legacy
    /// rows when switching away and back after `StoredFeed` eviction.
    pub anchor_fallback_ix: Option<(usize, (u64, u64))>,
    /// Global 0-based turn index of the anchor row (used to reopen `Around`).
    pub anchor_turn: Option<usize>,
    pub anchor_offset_px: f32,
    pub last_turn_count: usize,
    pub quote_return: Option<QuoteReturnAnchor>,
}

impl Default for ReadingAnchorState {
    fn default() -> Self {
        Self {
            follow_bottom: true,
            unread_turns: 0,
            anchor_row_kind: None,
            anchor_message_id: None,
            anchor_row_id: None,
            anchor_fallback_ix: None,
            anchor_turn: None,
            anchor_offset_px: 0.0,
            last_turn_count: 0,
            quote_return: None,
        }
    }
}

/// Extracts the typed `(kind, stable_id)` of a feed row when present,
/// preventing collisions between identical IDs across different row categories.
#[must_use]
pub fn line_stable_key(line: &ChatLine) -> Option<(ChatHistoryRowKind, &str)> {
    match line {
        ChatLine::User {
            message_id: Some(id),
            ..
        } if !id.trim().is_empty() => {
            Some((ChatHistoryRowKind::User, id.as_str()))
        }
        ChatLine::Assistant {
            message_id: Some(id),
            ..
        } if !id.trim().is_empty() => {
            Some((ChatHistoryRowKind::Assistant, id.as_str()))
        }
        ChatLine::Artifact { artifact_id }
            if !artifact_id.trim().is_empty() =>
        {
            Some((ChatHistoryRowKind::Artifact, artifact_id.as_str()))
        }
        ChatLine::ToolCall { call_id, .. } if !call_id.trim().is_empty() => {
            Some((ChatHistoryRowKind::ToolCall, call_id.as_str()))
        }
        ChatLine::Verification { report_id, .. }
            if !report_id.trim().is_empty() =>
        {
            Some((ChatHistoryRowKind::Verification, report_id.as_str()))
        }
        ChatLine::AutomationResult {
            meta: Some(meta), ..
        } if !meta.run_id.trim().is_empty() => {
            Some((ChatHistoryRowKind::AutomationResult, meta.run_id.as_str()))
        }
        _ => None,
    }
}

/// Extracts the stable message ID of a feed row when present.
#[cfg(test)]
#[must_use]
pub fn line_stable_message_id(line: &ChatLine) -> Option<&str> {
    line_stable_key(line).map(|(_, id)| id)
}

fn fnv1a(seed: u64, bytes: &[u8]) -> u64 {
    let mut h = seed;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Deterministic 128-bit fingerprint of a `ChatLine` used strictly to verify
/// ID-less rows without retaining arbitrary message bodies in memory.
#[must_use]
pub fn line_content_fingerprint(line: &ChatLine) -> (u64, u64) {
    let mut h1 = std::collections::hash_map::DefaultHasher::new();
    std::mem::discriminant(line).hash(&mut h1);
    let mut h2: u64 = 0x8422_2325_cbf2_9ce4;
    let mut mix = |tag: &[u8], s: &str| {
        tag.hash(&mut h1);
        s.hash(&mut h1);
        h2 = fnv1a(h2, tag);
        h2 = fnv1a(h2, &(s.len() as u64).to_le_bytes());
        h2 = fnv1a(h2, s.as_bytes());
    };
    match line {
        ChatLine::User {
            text, message_id, ..
        }
        | ChatLine::Assistant { text, message_id } => {
            mix(b"id", message_id.as_deref().unwrap_or(""));
            mix(b"tx", text);
        }
        ChatLine::ArtifactText { text }
        | ChatLine::Tool { text }
        | ChatLine::Status { text } => mix(b"tx", text),
        ChatLine::Reasoning {
            text,
            duration_secs,
            live,
        } => {
            mix(b"tx", text);
            duration_secs.hash(&mut h1);
            live.hash(&mut h1);
        }
        ChatLine::ToolCall {
            name,
            target,
            call_id,
            running,
        } => {
            mix(b"n", name);
            mix(b"t", target);
            mix(b"c", call_id);
            running.hash(&mut h1);
        }
        ChatLine::ToolResult { text, is_error, .. } => {
            mix(b"tx", text);
            is_error.hash(&mut h1);
        }
        ChatLine::TaskReceipt { task_id, goal } => {
            mix(b"t", task_id);
            mix(b"g", goal);
        }
        ChatLine::FileChange {
            path,
            added,
            removed,
            ..
        } => {
            mix(b"p", path);
            added.hash(&mut h1);
            removed.hash(&mut h1);
        }
        ChatLine::FileChanges { files } => {
            for f in files {
                mix(b"p", &f.path);
            }
        }
        ChatLine::Artifact { artifact_id } => mix(b"a", artifact_id),
        ChatLine::Reminder { title, text } => {
            mix(b"t", title);
            mix(b"tx", text);
        }
        ChatLine::AutomationResult { text, meta } => {
            mix(b"tx", text);
            if let Some(m) = meta {
                mix(b"r", &m.run_id);
            }
        }
        ChatLine::Verification {
            report_id,
            artifact_path,
            ok,
            override_used,
            ..
        } => {
            mix(b"r", report_id);
            mix(b"p", artifact_path);
            ok.hash(&mut h1);
            override_used.hash(&mut h1);
        }
    }
    (h1.finish(), h2)
}

/// Counts incoming reply rows (assistant replies and standalone background
/// writeback/automation replies) when authoritative global counts are absent.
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
    anchor_turn: Option<usize>,
) {
    state.anchor_offset_px = f32::from(top.offset_in_item).max(0.0);
    state.anchor_row_id = row_ids.get(top.item_ix).copied();
    state.anchor_turn = anchor_turn;
    if let Some(line) = lines.get(top.item_ix) {
        if let Some((kind, id)) = line_stable_key(line) {
            state.anchor_row_kind = Some(kind);
            state.anchor_message_id = Some(id.to_owned());
            state.anchor_fallback_ix = None;
        } else {
            state.anchor_row_kind = None;
            state.anchor_message_id = None;
            state.anchor_fallback_ix =
                Some((top.item_ix, line_content_fingerprint(line)));
        }
    } else {
        state.anchor_row_kind = None;
        state.anchor_message_id = None;
        state.anchor_fallback_ix = None;
    }
}

/// Resolves the best matching row index for a saved [`ReadingAnchorState`],
/// requiring exact typed `(kind, message_id)` when an explicit ID was saved,
/// and falling back to `row_id` or fingerprinted index strictly for ID-less rows.
#[must_use]
pub fn resolve_anchor_index(
    state: &ReadingAnchorState,
    lines: &[ChatLine],
    row_ids: &[u64],
) -> Option<usize> {
    if let Some(msg_id) = state.anchor_message_id.as_deref() {
        return lines.iter().position(|line| {
            match (state.anchor_row_kind, line_stable_key(line)) {
                (Some(want), Some((got, id))) => want == got && id == msg_id,
                (None, Some((_, id))) => id == msg_id,
                _ => false,
            }
        });
    }
    if let Some(ix) = state
        .anchor_row_id
        .and_then(|rid| row_ids.iter().position(|&candidate| candidate == rid))
    {
        return Some(ix);
    }
    if let Some((ix, expected_fp)) = state.anchor_fallback_ix
        && let Some(line) = lines.get(ix)
        && line_stable_key(line).is_none()
        && line_content_fingerprint(line) == expected_fp
    {
        return Some(ix);
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum JumpHint {
    Latest,
    Writing,
    Ready,
}

/// Renders the bottom-floating unread turns / jump-to-latest pill and/or
/// quote-return capsule.
#[must_use]
pub(super) fn render_floating_reading_pills(
    unread_turns: usize,
    jump_hint: Option<JumpHint>,
    has_quote_return: bool,
    theme: theme::ResolvedTheme,
    i18n: &I18n,
    on_jump_latest: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App)
    + 'static,
    on_return_quote: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App)
    + 'static,
) -> Option<AnyElement> {
    if unread_turns == 0 && jump_hint.is_none() && !has_quote_return {
        return None;
    }
    let mut row = div()
        .id("chat-reading-float-bar")
        .absolute()
        .bottom(px(16.))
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
                .hover(move |s| s.bg(theme.hover_bg()))
                .child(
                    div()
                        .text_size(theme.caption_size())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.ink())
                        .child(label),
                )
                .on_click(on_return_quote),
        );
    }

    if unread_turns > 0 || jump_hint.is_some() {
        let count_str = unread_turns.to_string();
        let jump_label = match jump_hint {
            Some(JumpHint::Writing) => Some(i18n.t("chat.reply_writing")),
            Some(JumpHint::Ready) => Some(i18n.t("chat.reply_ready")),
            _ => None,
        };
        let status = jump_label.is_some();
        let unread = (unread_turns > 0).then(|| {
            i18n.tf("chat.unread_turns_pill", &[("count", count_str.as_str())])
        });
        let label = match (unread, jump_label) {
            (Some(count), Some(state)) => format!("{count} · {state}"),
            (Some(text), None) | (None, Some(text)) => text,
            (None, None) => i18n.t("chat.jump_to_latest"),
        };
        let wide = unread_turns > 0 || status;
        let accent = unread_turns > 0;
        let selector = if accent {
            "chat-unread-pill"
        } else {
            "chat-jump-latest-pill"
        };
        row = row.child(
            theme::interactive(
                selector,
                if status {
                    format!("{label} · {}", i18n.t("chat.jump_to_latest"))
                } else {
                    label.clone()
                },
                &theme,
            )
            .debug_selector(move || selector.to_owned())
            .occlude()
            .when(wide, |el| el.h(px(28.)).px(theme.space(12.)))
            .when(!wide, |el| el.size(px(32.)).justify_center())
            .rounded(theme.radius_pill())
            .border_1()
            .border_color(if accent {
                theme.accent().opacity(0.45)
            } else {
                theme.control_border()
            })
            .bg(theme.card())
            .shadow_sm()
            .flex()
            .items_center()
            .gap(px(5.))
            .cursor_pointer()
            .hover(move |s| s.bg(theme.hover_bg()))
            .when(accent, |el| {
                el.child(
                    div()
                        .size(px(6.))
                        .flex_none()
                        .rounded_full()
                        .bg(theme.accent()),
                )
            })
            .when(wide, |el| {
                el.child(
                    div()
                        .text_size(theme.caption_size())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.ink())
                        .child(label),
                )
            })
            .when(!accent || status, |el| {
                el.child(
                    theme::icons::arrow_up()
                        .with_transformation(gpui::Transformation::rotate(
                            gpui::radians(std::f32::consts::PI),
                        ))
                        .size(px(18.))
                        .text_color(theme.ink()),
                )
            })
            .on_click(on_jump_latest),
        );
    }

    Some(row.into_any_element())
}

/// Renders a compact top-edge history pagination banner when older turns are
/// loading or when loading failed and offers retry without discarding the window.
#[must_use]
pub fn render_older_history_banner(
    loading: bool,
    error: bool,
    theme: theme::ResolvedTheme,
    i18n: &I18n,
    on_retry: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App)
    + 'static,
) -> Option<AnyElement> {
    if !loading && !error {
        return None;
    }
    let label = if loading {
        i18n.t("ui.loading")
    } else {
        format!(
            "{} · {}",
            i18n.t("chat.load_older_history"),
            i18n.t("library.retry")
        )
    };
    let pill = if error {
        theme::interactive("chat-history-older-retry", label.clone(), &theme)
            .debug_selector(|| "chat-history-older-retry".to_owned())
            .occlude()
            .cursor_pointer()
            .hover(move |s| s.bg(theme.hover_bg()))
            .on_click(on_retry)
            .h(px(26.))
            .px(theme.space(12.))
            .rounded(theme.radius_pill())
            .border_1()
            .border_color(theme.danger().opacity(0.45))
            .bg(theme.card())
            .shadow_sm()
            .flex()
            .items_center()
            .text_size(theme.caption_size())
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.danger())
            .child(label)
            .into_any_element()
    } else {
        div()
            .id("chat-history-older-loading")
            .debug_selector(|| "chat-history-older-loading".to_owned())
            .h(px(26.))
            .px(theme.space(12.))
            .rounded(theme.radius_pill())
            .border_1()
            .border_color(theme.control_border())
            .bg(theme.card())
            .shadow_sm()
            .flex()
            .items_center()
            .text_size(theme.caption_size())
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.muted())
            .child(label)
            .into_any_element()
    };
    Some(
        div()
            .id("chat-history-older-bar")
            .absolute()
            .top(px(8.))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .child(pill)
            .into_any_element(),
    )
}
