//! Reusable notice, paginated document, and source-code preview cards hosted
//! on [`WorkbenchDrawer`].

use flowy_ui as theme;
use flowy_ui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, IntoElement, div, prelude::*, px};

use crate::drawer::file_preview::{PaginatedDocumentKind, format_file_size};
use crate::drawer::workbench::WorkbenchDrawer;
use crate::library::bound_display_text;

impl WorkbenchDrawer {
    pub(super) fn render_notice_body(
        &self,
        path: &str,
        key: &'static str,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let reveal_path = path.to_owned();
        let open_path = path.to_owned();
        let can_open = key != "chat.preview_missing"
            && flowy_agent::can_open_with_default_app(&open_path);
        div()
            .w_full()
            .p(self.theme.space(12.))
            .flex()
            .flex_col()
            .gap(self.theme.space(8.))
            .child(
                div()
                    .w_full()
                    .p(self.theme.space(12.))
                    .rounded(self.theme.radius_card())
                    .border_1()
                    .border_color(self.theme.hairline())
                    .bg(self.theme.canvas())
                    .flex()
                    .flex_col()
                    .gap(self.theme.space(8.))
                    .child(
                        div()
                            .text_size(self.theme.caption_size())
                            .text_color(self.theme.muted())
                            .whitespace_normal()
                            .child(crate::selectable::label(self.t(key))),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(self.theme.space(6.))
                            .when(can_open, |row| {
                                row.child(
                                    theme::Button::new(
                                        "drawer-notice-open-external",
                                        self.t("deliverables.open_external"),
                                    )
                                    .variant(theme::ControlVariant::Secondary)
                                    .size(theme::ControlSize::Small)
                                    .icon(theme::icons::external_link())
                                    .on_click(cx.listener(
                                        move |_drawer, _, _, cx| {
                                            cx.emit(
                                                crate::drawer::DrawerEvent::OpenFileExternally(
                                                    open_path.clone(),
                                                ),
                                            );
                                        },
                                    )),
                                )
                            })
                            .child(
                                theme::Button::new(
                                    "drawer-notice-reveal",
                                    self.t("board.reveal_folder"),
                                )
                                .variant(theme::ControlVariant::Secondary)
                                .size(theme::ControlSize::Small)
                                .on_click(
                                    cx.listener(move |_drawer, _, _, cx| {
                                        cx.emit(
                                            crate::drawer::DrawerEvent::RevealFile(
                                                reveal_path.clone(),
                                            ),
                                        );
                                    }),
                                ),
                            ),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn render_document_card_body(
        &self,
        path: &str,
        kind: PaginatedDocumentKind,
        bytes: u64,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let full_path = path.to_owned();
        let ext_path = path.to_owned();
        let name = crate::ports::basename(path);
        let icon = crate::file_kind::from_path(path).map_or_else(
            || {
                theme::icons::file_text()
                    .size(px(28.))
                    .text_color(self.theme.muted())
                    .into_any_element()
            },
            |fk| {
                flowy_library::file_kind_icon(fk)
                    .size(px(32.))
                    .into_any_element()
            },
        );
        div()
            .w_full()
            .p(self.theme.space(12.))
            .child(
                div()
                    .w_full()
                    .p(self.theme.space(16.))
                    .rounded(self.theme.radius_card())
                    .border_1()
                    .border_color(self.theme.hairline())
                    .bg(self.theme.canvas())
                    .flex()
                    .flex_col()
                    .gap(self.theme.space(10.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(self.theme.space(10.))
                            .child(div().flex_none().child(icon))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(self.theme.ink())
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .truncate()
                                            .child(crate::selectable::label(
                                                name,
                                            )),
                                    )
                                    .child(
                                        div()
                                            .text_size(self.theme.caption_size())
                                            .text_color(self.theme.muted())
                                            .child(crate::selectable::text(
                                                ("drawer-entry-meta", bytes),
                                                format!(
                                                    "{} | {}",
                                                    kind.badge_label(),
                                                    format_file_size(bytes)
                                                ),
                                            )),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .text_size(self.theme.caption_size())
                            .text_color(self.theme.muted())
                            .whitespace_normal()
                            .child(crate::selectable::label(
                                self.t("drawer.document_preview_hint"),
                            )),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(self.theme.space(8.))
                            .when(
                                flowy_agent::can_open_with_default_app(
                                    &ext_path,
                                ),
                                |row| {
                                    row.child(
                                        theme::Button::new(
                                            "drawer-document-external",
                                            self.t(
                                                "deliverables.open_external",
                                            ),
                                        )
                                        .variant(
                                            theme::ControlVariant::Secondary,
                                        )
                                        .size(theme::ControlSize::Small)
                                        .icon(theme::icons::external_link())
                                        .on_click(cx.listener(
                                            move |_drawer, _, _, cx| {
                                                cx.emit(
                                                    crate::drawer::DrawerEvent::OpenFileExternally(
                                                        ext_path.clone(),
                                                    ),
                                                );
                                            },
                                        )),
                                    )
                                },
                            )
                            .child(
                                theme::Button::new(
                                    "drawer-document-fullscreen",
                                    self.t("drawer.open_fullscreen"),
                                )
                                .variant(theme::ControlVariant::Primary)
                                .size(theme::ControlSize::Small)
                                .icon(theme::icons::maximize())
                                .on_click(
                                    cx.listener(move |_drawer, _, _, cx| {
                                        cx.emit(
                                            crate::drawer::DrawerEvent::PreviewLocalFile(
                                                crate::LocalFilePreviewRequest::new(
                                                    full_path.clone(),
                                                ),
                                            ),
                                        );
                                    }),
                                ),
                            ),
                    ),
            )
            .into_any_element()
    }

    pub(super) fn render_source_card(
        &self,
        language: Option<&str>,
        line_count: Option<usize>,
        text: &str,
    ) -> (AnyElement, bool) {
        let (bounded, truncated) = bound_display_text(text);
        let meta = match (language, line_count) {
            (Some(lang), Some(lines)) => {
                let line_label = self
                    .tf("drawer.code_lines", &[("count", &lines.to_string())]);
                Some(format!("{} | {line_label}", lang.to_ascii_uppercase()))
            }
            (Some(lang), None) => Some(lang.to_ascii_uppercase()),
            _ => None,
        };
        let card = div()
            .w_full()
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(self.theme.hairline())
            .bg(self.theme.soft().opacity(0.6))
            .p(self.theme.space(10.))
            .flex()
            .flex_col()
            .gap(self.theme.space(6.))
            .when_some(meta, |card, meta_text| {
                card.child(
                    div()
                        .text_size(self.theme.caption_size())
                        .text_color(self.theme.muted())
                        .child(crate::selectable::label(meta_text)),
                )
            })
            .child(
                theme::scroll_area("drawer-source-scroll", &self.theme)
                    .horizontal()
                    .a11y_label(self.t("a11y.scroll_source_code"))
                    .debug_selector(|| "drawer-source-scroll".to_owned())
                    .w_full()
                    .viewport_style({
                        let ink = self.theme.ink();
                        let font_family = theme::mono_font().family;
                        let size = self.theme.caption_size();
                        move |s| {
                            s.pb(px(14.))
                                .text_size(size)
                                .text_color(ink)
                                .font_family(font_family)
                        }
                    })
                    .child(bounded.to_owned()),
            )
            .into_any_element();
        (card, truncated)
    }

    pub(super) fn render_source_code_block(
        &self,
        language: Option<&str>,
        line_count: Option<usize>,
        text: &str,
    ) -> AnyElement {
        let (card, truncated) =
            self.render_source_card(language, line_count, text);
        div()
            .w_full()
            .p(self.theme.space(12.))
            .flex()
            .flex_col()
            .gap(self.theme.space(8.))
            .child(card)
            .when(truncated, |col| col.child(self.preview_truncated_banner()))
            .into_any_element()
    }

    pub(super) fn preview_truncated_banner(&self) -> AnyElement {
        self.preview_notice_banner("drawer.preview_truncated")
    }

    pub(super) fn preview_notice_banner(
        &self,
        key: &'static str,
    ) -> AnyElement {
        theme::Notice::new(
            gpui::SharedString::from(format!("drawer-preview-notice-{key}")),
            self.t(key),
        )
        .w_full()
        .px(self.theme.space(8.))
        .py(px(4.))
        .rounded(self.theme.radius_control())
        .text_size(self.theme.caption_size())
        .into_any_element()
    }
}
