//! Composer top banners: legacy handoff, revision target, reply quote, and
//! an extension slot for Slice 4 Home draft recovery.

use flowy_i18n::I18n;
use flowy_ui as theme;
use gpui::{
    AnyElement, ClickEvent, FontWeight, IntoElement, Window, div, prelude::*,
    px,
};

const QUOTE_PREFIX: &str = "> \u{275d} ";
const MAX_QUOTE_CHARS: usize = 160;

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum QuoteRole {
    User,
    Assistant,
}

impl QuoteRole {
    #[must_use]
    pub const fn protocol_tag(self) -> &'static str {
        match self {
            Self::User => "User",
            Self::Assistant => "Flowy",
        }
    }

    fn parse_tag(tag: &str) -> Option<Self> {
        match tag.trim() {
            "User" | "You" => Some(Self::User),
            "Flowy" | "Assistant" => Some(Self::Assistant),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ActiveQuote {
    pub role: QuoteRole,
    pub excerpt: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveRevisionTarget {
    pub root_session_id: String,
    pub work_id: String,
    pub label: String,
}

/// Optional recovery banner descriptor reserved for Slice 4 Home restart
/// draft recovery so `view.rs` stays free of ad-hoc conditionals.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftRecoveryBannerSpec {
    pub preview_excerpt: String,
    pub restore_label: String,
    pub dismiss_label: String,
}

#[must_use]
pub fn make_quote_excerpt(raw: &str) -> String {
    truncate_quote_excerpt(raw, MAX_QUOTE_CHARS)
}

#[must_use]
pub fn truncate_quote_excerpt(raw: &str, max_chars: usize) -> String {
    let limit = max_chars.max(2);
    let (_, source) = split_quoted_prompt(raw);
    let compact: String =
        source.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = compact.chars();
    let head: String = chars.by_ref().take(limit).collect();
    if chars.next().is_some() {
        let clamped: String = head.chars().take(limit - 1).collect();
        format!("{clamped}\u{2026}")
    } else {
        head
    }
}

#[must_use]
pub fn compose_quoted_prompt(
    quote: Option<&ActiveQuote>,
    prompt: &str,
) -> String {
    let trimmed = prompt.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let Some(quote) = quote.filter(|q| !q.excerpt.trim().is_empty()) else {
        return prompt.to_owned();
    };
    let excerpt = make_quote_excerpt(&quote.excerpt);
    let header =
        format!("{QUOTE_PREFIX}{}: {excerpt}", quote.role.protocol_tag());
    if trimmed.starts_with("/skill:") {
        let (skill_cmd, rest) = match prompt.trim_start().split_once(' ') {
            Some((head, tail)) => (head, tail.trim_start()),
            None => (trimmed, ""),
        };
        if rest.is_empty() {
            format!("{skill_cmd} {header}")
        } else {
            format!("{skill_cmd} {header}\n\n{rest}")
        }
    } else {
        format!("{header}\n\n{prompt}")
    }
}

#[must_use]
pub fn split_quoted_prompt(text: &str) -> (Option<ActiveQuote>, String) {
    let (skill_prefix, rest) = if let Some(after_slash) =
        text.strip_prefix("/skill:")
        && let Some((cmd, tail)) = after_slash.split_once(' ')
        && !cmd.is_empty()
        && tail.starts_with(QUOTE_PREFIX)
    {
        (Some(format!("/skill:{cmd}")), tail)
    } else {
        (None, text)
    };
    let Some(after_marker) = rest.strip_prefix(QUOTE_PREFIX) else {
        return (None, text.to_owned());
    };
    let (header_line, body) =
        if let Some((h, b)) = after_marker.split_once("\n\n") {
            (h, b)
        } else if skill_prefix.is_some() && !after_marker.contains('\n') {
            (after_marker, "")
        } else {
            return (None, text.to_owned());
        };
    let Some((role_raw, excerpt_raw)) = header_line.split_once(": ") else {
        return (None, text.to_owned());
    };
    let Some(role) = QuoteRole::parse_tag(role_raw) else {
        return (None, text.to_owned());
    };
    let excerpt = excerpt_raw.trim();
    if excerpt.is_empty() {
        return (None, text.to_owned());
    }
    let display_body = match skill_prefix {
        Some(skill) if body.trim().is_empty() => skill,
        Some(skill) => format!("{skill} {body}"),
        None => body.to_owned(),
    };
    (
        Some(ActiveQuote {
            role,
            excerpt: excerpt.to_owned(),
        }),
        display_body,
    )
}

pub fn legacy_handoff_banner(
    theme: theme::ResolvedTheme,
    i18n: &I18n,
    on_continue: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let hint = i18n.t("chat.legacy_session_handoff_hint");
    div()
        .id("composer-legacy-handoff-banner")
        .debug_selector(|| "composer-legacy-handoff-banner".to_owned())
        .role(gpui::Role::Status)
        .aria_label(hint.clone())
        .w_full()
        .px(theme.space(12.))
        .py(theme.space(8.))
        .rounded(theme.radius_control())
        .border_1()
        .border_color(theme.hairline())
        .bg(theme.soft().opacity(0.65))
        .flex()
        .items_center()
        .justify_between()
        .gap(theme.space(12.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(theme.space(8.))
                .child(
                    theme::icons::circle_alert()
                        .size(px(14.))
                        .flex_none()
                        .text_color(theme.muted()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font(theme::ui_font())
                        .text_size(theme.helper_size())
                        .text_color(theme.muted())
                        .whitespace_normal()
                        .child(crate::selectable::label(hint)),
                ),
        )
        .child(
            div()
                .flex_none()
                .debug_selector(|| "composer-continue-new-chat".to_owned())
                .child(
                    theme::Button::new(
                        "composer-continue-new-chat",
                        i18n.t("chat.continue_in_new_chat"),
                    )
                    .variant(theme::ControlVariant::Primary)
                    .size(theme::ControlSize::Small)
                    .render(&theme, on_continue),
                ),
        )
        .into_any_element()
}

pub fn quote_banner(
    quote: &ActiveQuote,
    theme: theme::ResolvedTheme,
    i18n: &I18n,
    on_clear: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let hover_bg = theme.dock_hover();
    let ink = theme.ink();
    div()
        .id("composer-quote-banner")
        .debug_selector(|| "composer-quote-banner".to_owned())
        .w_full()
        .px(theme.space(12.))
        .py(px(6.))
        .rounded(theme.radius_control())
        .border_1()
        .border_color(theme.hairline())
        .bg(theme.status_active_bg())
        .flex()
        .items_center()
        .justify_between()
        .gap(theme.space(8.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(theme.space(8.))
                .child(
                    div()
                        .size(px(20.))
                        .flex_none()
                        .rounded(theme.radius_control())
                        .bg(theme.status_active_bg())
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            theme::icons::quote()
                                .size(px(12.))
                                .text_color(theme.status_active()),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .font(theme::ui_font())
                        .text_size(theme.helper_size())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.status_active())
                        .child(crate::selectable::label(format!(
                            "{}:",
                            i18n.t("chat.quoted_label")
                        ))),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .font(theme::ui_font())
                        .text_size(theme.helper_size())
                        .text_color(theme.ink())
                        .child(crate::selectable::label(quote.excerpt.clone())),
                ),
        )
        .child(
            theme::interactive(
                "composer-quote-clear",
                i18n.t("composer.quote_clear"),
                &theme,
            )
            .debug_selector(|| "composer-quote-clear".to_owned())
            .size(px(20.))
            .flex_none()
            .rounded(theme.radius_pill())
            .flex()
            .items_center()
            .justify_center()
            .text_color(theme.muted())
            .cursor_pointer()
            .hover(move |style| style.bg(hover_bg).text_color(ink))
            .child(theme::icons::x().size(px(11.)))
            .on_click(on_clear),
        )
        .into_any_element()
}

pub fn revision_banner(
    target: &ActiveRevisionTarget,
    theme: theme::ResolvedTheme,
    i18n: &I18n,
    on_clear: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let hover_bg = theme.dock_hover();
    let ink = theme.ink();
    div()
        .id("composer-revision-banner")
        .debug_selector(|| "composer-revision-banner".to_owned())
        .w_full()
        .px(theme.space(12.))
        .py(px(6.))
        .rounded(theme.radius_control())
        .border_1()
        .border_color(theme.hairline())
        .bg(theme.status_attention_bg())
        .flex()
        .items_center()
        .justify_between()
        .gap(theme.space(8.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(theme.space(8.))
                .child(
                    div()
                        .size(px(20.))
                        .flex_none()
                        .rounded(theme.radius_control())
                        .bg(theme.status_attention_bg())
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            theme::icons::square_pen()
                                .size(px(12.))
                                .text_color(theme.status_attention()),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .font(theme::ui_font())
                        .text_size(theme.helper_size())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.status_attention())
                        .child(crate::selectable::label(format!(
                            "{}:",
                            i18n.t("chat.revising_target_label")
                        ))),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .font(theme::ui_font())
                        .text_size(theme.helper_size())
                        .text_color(theme.ink())
                        .child(crate::selectable::label(target.label.clone())),
                ),
        )
        .child(
            theme::interactive(
                "composer-revision-clear",
                i18n.t("composer.revision_clear"),
                &theme,
            )
            .debug_selector(|| "composer-revision-clear".to_owned())
            .size(px(20.))
            .flex_none()
            .rounded(theme.radius_pill())
            .flex()
            .items_center()
            .justify_center()
            .text_color(theme.muted())
            .cursor_pointer()
            .hover(move |style| style.bg(hover_bg).text_color(ink))
            .child(theme::icons::x().size(px(11.)))
            .on_click(on_clear),
        )
        .into_any_element()
}

/// Home restart draft recovery banner.
pub fn home_draft_recovery_banner(
    spec: &DraftRecoveryBannerSpec,
    theme: theme::ResolvedTheme,
    on_restore: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
    on_dismiss: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let hover_bg = theme.dock_hover();
    let ink = theme.ink();
    div()
        .id("composer-home-draft-recovery-banner")
        .debug_selector(|| "composer-home-draft-recovery-banner".to_owned())
        .w_full()
        .px(theme.space(12.))
        .py(px(6.))
        .rounded(theme.radius_control())
        .border_1()
        .border_color(theme.hairline())
        .bg(theme.soft().opacity(0.75))
        .flex()
        .items_center()
        .justify_between()
        .gap(theme.space(8.))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .truncate()
                .font(theme::ui_font())
                .text_size(theme.helper_size())
                .text_color(theme.muted())
                .child(spec.preview_excerpt.clone()),
        )
        .child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(4.))
                .child(
                    theme::Button::new(
                        "composer-draft-restore",
                        spec.restore_label.clone(),
                    )
                    .variant(theme::ControlVariant::Secondary)
                    .size(theme::ControlSize::Small)
                    .render(&theme, on_restore),
                )
                .child(
                    theme::interactive(
                        "composer-draft-dismiss",
                        spec.dismiss_label.clone(),
                        &theme,
                    )
                    .size(px(20.))
                    .rounded(theme.radius_pill())
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(theme.muted())
                    .cursor_pointer()
                    .hover(move |style| style.bg(hover_bg).text_color(ink))
                    .child(theme::icons::x().size(px(11.)))
                    .on_click(on_dismiss),
                ),
        )
        .into_any_element()
}
