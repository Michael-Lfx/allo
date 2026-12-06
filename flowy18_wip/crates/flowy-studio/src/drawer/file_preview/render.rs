use flowy_ui as theme;
use gpui::{
    AnyElement, Context, FontWeight, IntoElement, ObjectFit, Window, div, img,
    prelude::*, px,
};

use super::{
    PreviewBody, PreviewMode, copyable_text, extension_supports_fullscreen,
    format_file_size, supports_mode_toggle,
};
use crate::drawer::shell::effective_motion_policy;
use crate::drawer::short_parent_path;
use crate::library::bound_display_text;
use crate::panel::{StudioEvent, StudioPanel};

impl StudioPanel {
    pub fn preview_view(
        &self,
        path: &str,
        body: &PreviewBody,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let name = crate::ports::basename(path);
        let parent = short_parent_path(path);
        let mode = self.preview_state.mode;
        let generation = self.preview_state.generation;
        let copied = self.preview_state.copied_generation == Some(generation);

        let back_button = self.icon_tooltip_button(
            "preview-back",
            "preview-back-tip",
            self.t("chat.back"),
            theme::icons::arrow_left().size(px(14.)),
            theme::ControlVariant::Ghost,
            |panel, _, cx| {
                panel.set_preview_file(None, cx);
            },
            window,
            cx,
        );

        let mode_segment = supports_mode_toggle(body).then(|| {
            theme::SegmentedControl::new("preview-mode-seg", &self.theme)
                .option(
                    theme::SegmentedOption::new(
                        "preview-mode-rendered",
                        self.t("drawer.mode_rendered"),
                    )
                    .selected(mode == PreviewMode::Rendered)
                    .on_click(cx.listener(
                        |panel, _, _, cx| {
                            panel.set_preview_state_mode(
                                PreviewMode::Rendered,
                                cx,
                            );
                        },
                    )),
                )
                .option(
                    theme::SegmentedOption::new(
                        "preview-mode-source",
                        self.t("drawer.mode_source"),
                    )
                    .selected(mode == PreviewMode::Source)
                    .on_click(cx.listener(
                        |panel, _, _, cx| {
                            panel.set_preview_state_mode(
                                PreviewMode::Source,
                                cx,
                            );
                        },
                    )),
                )
        });

        let copy_button = copyable_text(
            body,
            mode,
            self.preview_state.active_sheet,
        )
        .map(|text| {
            let text = text.to_owned();
            let (label, icon) = if copied {
                (self.t("chat.copied"), theme::icons::check().size(px(14.)))
            } else {
                (self.t("drawer.copy"), theme::icons::copy().size(px(14.)))
            };
            self.icon_tooltip_button(
                "preview-copy",
                "preview-copy-tip",
                label,
                icon,
                theme::ControlVariant::Ghost,
                move |panel, _, cx| {
                    panel.copy_preview_state(generation, text.clone(), cx);
                },
                window,
                cx,
            )
        });

        let quote_path = path.to_owned();
        let quote_button = self.icon_tooltip_button(
            "preview-quote-file",
            "preview-quote-file-tip",
            self.t("drawer.quote_file"),
            theme::icons::quote().size(px(14.)),
            theme::ControlVariant::Ghost,
            move |panel, window, cx| {
                panel.quote_file_to_composer(&quote_path, Some(window), cx);
            },
            window,
            cx,
        );

        let reveal_path = path.to_owned();
        let reveal_button = self.icon_tooltip_button(
            "preview-reveal-folder",
            "preview-reveal-folder-tip",
            self.t("board.reveal_folder"),
            theme::icons::folder_open().size(px(14.)),
            theme::ControlVariant::Ghost,
            move |panel, _, cx| {
                panel.reveal_file(&reveal_path, cx);
            },
            window,
            cx,
        );

        let is_missing =
            matches!(body, PreviewBody::Notice("chat.preview_missing"));
        let open_path = path.to_owned();
        let open_button = (!is_missing
            && flowy_agent::can_open_with_default_app(&open_path))
        .then(|| {
            self.icon_tooltip_button(
                "preview-open-external",
                "preview-open-external-tip",
                self.t("deliverables.open_external"),
                theme::icons::external_link().size(px(14.)),
                theme::ControlVariant::Ghost,
                move |panel, _, cx| {
                    panel.open_file_externally(&open_path, cx);
                },
                window,
                cx,
            )
        });

        let fullscreen_path = path.to_owned();
        let fullscreen_button =
            (!matches!(body, PreviewBody::Loading | PreviewBody::Notice(_))
                && extension_supports_fullscreen(&fullscreen_path))
            .then(|| {
                self.icon_tooltip_button(
                    "preview-fullscreen",
                    "preview-fullscreen-tip",
                    self.t("drawer.open_fullscreen"),
                    theme::icons::maximize().size(px(14.)),
                    theme::ControlVariant::Ghost,
                    move |_, _, cx| {
                        cx.emit(StudioEvent::PreviewLocalFile(
                            crate::panel::LocalFilePreviewRequest::new(
                                fullscreen_path.clone(),
                            ),
                        ));
                    },
                    window,
                    cx,
                )
            });

        let rendered_body =
            self.render_preview_state_body(path, body, mode, cx);

        div()
            .w_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(self.theme.space(6.))
                    .px(self.theme.space(12.))
                    .py(self.theme.space(8.))
                    .child(back_button)
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(self.theme.ink())
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .truncate()
                                    .child(crate::selectable::label(name)),
                            )
                            .when(!parent.is_empty(), |col| {
                                col.child(
                                    div()
                                        .text_xs()
                                        .text_color(self.theme.muted())
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .truncate()
                                        .child(crate::selectable::label(
                                            parent,
                                        )),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(2.))
                            .children(copy_button)
                            .child(quote_button)
                            .child(reveal_button)
                            .children(open_button)
                            .children(fullscreen_button),
                    ),
            )
            .when_some(mode_segment, |col, seg| {
                col.child(
                    div()
                        .w_full()
                        .px(self.theme.space(12.))
                        .pb(self.theme.space(8.))
                        .flex()
                        .items_center()
                        .child(seg),
                )
            })
            .child(theme::h_divider(&self.theme))
            .child(rendered_body)
            .into_any_element()
    }

    fn render_preview_state_body(
        &self,
        path: &str,
        body: &PreviewBody,
        mode: PreviewMode,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let policy = effective_motion_policy(self.theme.motion_policy(), cx);
        match body {
            PreviewBody::Loading => div()
                .w_full()
                .p(self.theme.space(16.))
                .flex()
                .items_center()
                .gap(self.theme.space(8.))
                .text_xs()
                .text_color(self.theme.muted())
                .child(
                    theme::icons::loader_circle()
                        .size(px(14.))
                        .text_color(self.theme.muted())
                        .spinning(policy),
                )
                .child(crate::selectable::label(
                    self.t("library.preview.loading"),
                ))
                .into_any_element(),
            PreviewBody::Notice(key) => self.render_notice_body(path, key, cx),
            PreviewBody::Markdown(text) => {
                if mode == PreviewMode::Source {
                    self.render_source_code_block(None, None, text)
                } else {
                    let (bounded, truncated) = bound_display_text(text);
                    div()
                        .w_full()
                        .p(self.theme.space(12.))
                        .flex()
                        .flex_col()
                        .gap(self.theme.space(8.))
                        .child(crate::markdown::render(
                            bounded, self.theme, &self.i18n,
                        ))
                        .when(truncated, |col| {
                            col.child(self.preview_truncated_banner())
                        })
                        .into_any_element()
                }
            }
            PreviewBody::Table {
                headers,
                rows,
                truncated_rows,
                raw,
            } => {
                if mode == PreviewMode::Source {
                    self.render_source_code_block(None, None, raw)
                } else {
                    div()
                        .w_full()
                        .p(self.theme.space(12.))
                        .flex()
                        .flex_col()
                        .gap(self.theme.space(8.))
                        .child(crate::library::render_table_preview(
                            crate::library::TablePreview {
                                headers,
                                rows,
                                truncated_rows: *truncated_rows,
                            },
                            self.theme,
                            self.t("a11y.scroll_table_preview"),
                        ))
                        .when(*truncated_rows, |col| {
                            col.child(
                                div()
                                    .text_xs()
                                    .text_color(self.theme.muted())
                                    .child(crate::selectable::label(
                                        self.t("drawer.table_truncated"),
                                    )),
                            )
                        })
                        .into_any_element()
                }
            }
            PreviewBody::Code {
                language,
                formatted,
                raw,
                line_count,
            } => {
                let text = if mode == PreviewMode::Source {
                    raw.as_str()
                } else {
                    formatted.as_deref().unwrap_or(raw.as_str())
                };
                self.render_source_code_block(
                    Some(language.as_str()),
                    Some(*line_count),
                    text,
                )
            }
            PreviewBody::PlainText(text) => {
                self.render_source_code_block(None, None, text)
            }
            PreviewBody::Image {
                image,
                dims,
                ext,
                bytes,
            } => {
                let full_path = path.to_owned();
                let drawer_w = self.active_drawer_width();
                let pad = f32::from(self.theme.space(12.));
                let inner_w = (drawer_w - pad - pad - 3.0).max(64.0);
                let (img_w, img_h) =
                    (dims.0.max(1) as f32, dims.1.max(1) as f32);
                let scale = (inner_w / img_w).min(420.0 / img_h).min(1.0);
                let display_h = (img_h * scale).round().max(1.0);
                div()
                    .w_full()
                    .p(self.theme.space(12.))
                    .flex()
                    .flex_col()
                    .gap(self.theme.space(8.))
                    .child(
                        div()
                            .id("drawer-image-preview")
                            .debug_selector(|| {
                                "drawer-image-preview".to_owned()
                            })
                            .w_full()
                            .rounded(self.theme.radius_card())
                            .border_1()
                            .border_color(self.theme.hairline())
                            .overflow_hidden()
                            .bg(self.theme.canvas())
                            .child(
                                img(image.clone())
                                    .w_full()
                                    .h(px(display_h))
                                    .object_fit(ObjectFit::Contain),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(self.theme.space(8.))
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(self.theme.muted())
                                    .child(crate::selectable::label(format!(
                                        "{} | {}×{} | {}",
                                        ext.to_ascii_uppercase(),
                                        dims.0,
                                        dims.1,
                                        format_file_size(*bytes)
                                    ))),
                            )
                            .child(
                                theme::Button::new(
                                    "drawer-image-fullscreen",
                                    self.t("drawer.open_fullscreen"),
                                )
                                .variant(theme::ControlVariant::Secondary)
                                .size(theme::ControlSize::Small)
                                .icon(theme::icons::maximize())
                                .render(
                                    &self.theme,
                                    cx.listener(move |_, _, _, cx| {
                                        cx.emit(StudioEvent::PreviewLocalFile(
                                            crate::panel::LocalFilePreviewRequest::new(
                                                full_path.clone(),
                                            ),
                                        ));
                                    }),
                                ),
                            ),
                    )
                    .into_any_element()
            }
            PreviewBody::DocumentCard { kind, bytes } => {
                self.render_document_card_body(path, *kind, *bytes, cx)
            }
            PreviewBody::OfficeDocument {
                markdown,
                truncated,
                bytes,
            } => self.render_office_document_body(
                markdown, *truncated, *bytes, mode,
            ),
            PreviewBody::Workbook {
                sheets,
                truncated_sheets,
                bytes,
            } => self.render_workbook_body(
                sheets,
                *truncated_sheets,
                *bytes,
                mode,
                cx,
            ),
            PreviewBody::PresentationOutline {
                slide_count,
                outline_markdown,
                truncated,
                bytes,
            } => self.render_presentation_outline_body(
                path,
                super::office::PresentationOutlineView {
                    slide_count: *slide_count,
                    outline_markdown,
                    truncated: *truncated,
                    bytes: *bytes,
                },
                mode,
                cx,
            ),
        }
    }

    fn render_notice_body(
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
                            .text_xs()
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
                                    .render(
                                        &self.theme,
                                        cx.listener(move |panel, _, _, cx| {
                                            panel.open_file_externally(
                                                &open_path, cx,
                                            );
                                        }),
                                    ),
                                )
                            })
                            .child(
                                theme::Button::new(
                                    "drawer-notice-reveal",
                                    self.t("board.reveal_folder"),
                                )
                                .variant(theme::ControlVariant::Secondary)
                                .size(theme::ControlSize::Small)
                                .render(
                                    &self.theme,
                                    cx.listener(move |panel, _, _, cx| {
                                        panel.reveal_file(&reveal_path, cx);
                                    }),
                                ),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_document_card_body(
        &self,
        path: &str,
        kind: super::PaginatedDocumentKind,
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
            |fk| fk.icon().size(px(32.)).into_any_element(),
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
                                            .font_weight(FontWeight::SEMIBOLD)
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
                                            .text_xs()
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
                            .text_xs()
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
                                        .render(
                                            &self.theme,
                                            cx.listener(
                                                move |panel, _, _, cx| {
                                                    panel.open_file_externally(
                                                        &ext_path, cx,
                                                    );
                                                },
                                            ),
                                        ),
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
                                .render(
                                    &self.theme,
                                    cx.listener(move |_, _, _, cx| {
                                        cx.emit(StudioEvent::PreviewLocalFile(
                                            crate::panel::LocalFilePreviewRequest::new(
                                                full_path.clone(),
                                            ),
                                        ));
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
                        .text_xs()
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
                        move |s| {
                            s.pb(px(14.))
                                .text_xs()
                                .text_color(ink)
                                .font_family(font_family)
                        }
                    })
                    .child(bounded.to_owned()),
            )
            .into_any_element();
        (card, truncated)
    }

    fn render_source_code_block(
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

    fn preview_truncated_banner(&self) -> AnyElement {
        self.preview_notice_banner("drawer.preview_truncated")
    }

    pub(super) fn preview_notice_banner(
        &self,
        key: &'static str,
    ) -> AnyElement {
        div()
            .w_full()
            .px(self.theme.space(8.))
            .py(px(4.))
            .rounded(self.theme.radius_control())
            .bg(self.theme.soft())
            .text_xs()
            .text_color(self.theme.muted())
            .whitespace_normal()
            .child(crate::selectable::label(self.t(key)))
            .into_any_element()
    }
}
