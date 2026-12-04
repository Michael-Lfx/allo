//! Composer top banners: legacy handoff, revision target, reply quote, and
//! an extension slot for Slice 4 Home draft recovery.

use flowy_i18n::I18n;
use flowy_ui as theme;
use gpui::{
    AnyElement, ClickEvent, FontWeight, IntoElement, Window, div, prelude::*,
    px,
};

use crate::media::{
    ThumbnailFallbackTone, ThumbnailState, ThumbnailTileSpec,
    render_thumbnail_tile,
};
use crate::quote::ActiveQuote;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActiveRevisionTarget {
    pub root_session_id: String,
    pub work_id: String,
    pub label: String,
}

/// Optional recovery banner descriptor for Home restart draft recovery so
/// `view.rs` stays free of ad-hoc conditionals.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DraftRecoveryBannerSpec {
    pub preview_excerpt: String,
    pub restore_label: String,
    pub dismiss_label: String,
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
    preview_thumb: Option<ThumbnailState>,
    theme: theme::ResolvedTheme,
    i18n: &I18n,
    on_clear: impl Fn(&ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let hover_bg = theme.dock_hover();
    let ink = theme.ink();
    let preview_el =
        preview_thumb
            .filter(|state| !state.is_unavailable())
            .map(|state| {
                render_thumbnail_tile(
                    ThumbnailTileSpec {
                        id: gpui::ElementId::Name(
                            "composer-quote-preview-thumb".into(),
                        ),
                        debug_selector: Some(
                            "composer-quote-preview-thumb".to_owned(),
                        ),
                        width: px(24.),
                        height: px(24.),
                        radius: px(5.),
                        aria_label: gpui::SharedString::from(
                            i18n.t("chat.quoted_label"),
                        ),
                        fallback_label: gpui::SharedString::from(
                            i18n.t("chat.quoted_label"),
                        ),
                        fallback_tone: ThumbnailFallbackTone::Calm,
                        state,
                    },
                    theme,
                    None,
                )
            });
    let summary_badge = quote
        .attachment_summary
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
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
                .children(preview_el)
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
                )
                .when_some(summary_badge, |row, summary| {
                    row.child(
                        div()
                            .debug_selector(|| {
                                "composer-quote-attachment-summary".to_owned()
                            })
                            .flex_none()
                            .px(px(6.))
                            .py(px(2.))
                            .rounded(theme.radius_pill())
                            .border_1()
                            .border_color(theme.hairline())
                            .bg(theme.card())
                            .font(theme::ui_font())
                            .text_size(theme.caption_size())
                            .text_color(theme.muted())
                            .child(summary),
                    )
                }),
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
