//! Inline rich file preview view hosted on [`WorkbenchDrawer`].

mod cards;
mod office;

use flowy_ui as theme;
use flowy_ui::prelude::*;
use gpui::{
    AnyElement, Context, FontWeight, IntoElement, ObjectFit, Window, div, img,
    prelude::*, px,
};

use crate::drawer::file_preview::{
    PreviewBody, PreviewMode, copyable_text, extension_supports_fullscreen,
    format_file_size, supports_mode_toggle,
};
use crate::drawer::shell_view::effective_motion_policy;
use crate::drawer::short_parent_path;
use crate::drawer::workbench::WorkbenchDrawer;
use crate::library::bound_display_text;

impl WorkbenchDrawer {
    pub fn preview_view(
        &self,
        path: &str,
        body: &PreviewBody,
        window: &mut Window,
        cx: &Context<'_, Self>,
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
            |drawer, _, cx| {
                drawer.set_preview_file(None, cx);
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
                        |drawer, _, _, cx| {
                            drawer.set_preview_state_mode(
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
                        |drawer, _, _, cx| {
                            drawer.set_preview_state_mode(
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
                move |drawer, _, cx| {
                    drawer.copy_preview_state(generation, text.clone(), cx);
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
            move |_drawer, _, cx| {
                cx.emit(crate::drawer::DrawerEvent::QuoteFileToComposer {
                    path: quote_path.clone(),
                });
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
            move |_drawer, _, cx| {
                cx.emit(crate::drawer::DrawerEvent::RevealFile(
                    reveal_path.clone(),
                ));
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
                move |_drawer, _, cx| {
                    cx.emit(crate::drawer::DrawerEvent::OpenFileExternally(
                        open_path.clone(),
                    ));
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
                    move |_drawer, _, cx| {
                        cx.emit(crate::drawer::DrawerEvent::PreviewLocalFile(
                            crate::LocalFilePreviewRequest::new(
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
        let continue_editing_footer = if matches!(body, PreviewBody::Notice(_))
        {
            None
        } else if let (Some(root_id), Some(work_id)) = (
            self.preview_state.source_root_session_id.clone(),
            self.preview_state.source_work_id.clone(),
        ) {
            let title = self
                .preview_state
                .source_work_title
                .clone()
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| name.clone());
            let artifact_id = self.preview_state.artifact_id.clone();
            let keep_path = Some(path.to_owned());
            let label = self.hub_labels.continue_editing.clone();
            Some(
                div()
                    .w_full()
                    .px(self.theme.space(12.))
                    .py(self.theme.space(10.))
                    .debug_selector(|| {
                        "drawer-preview-continue-editing".to_owned()
                    })
                    .child(
                        theme::Button::new(
                            "drawer-preview-continue-editing",
                            label,
                        )
                        .variant(theme::ControlVariant::Primary)
                        .size(theme::ControlSize::Medium)
                        .full_width()
                        .on_click(cx.listener(
                            move |drawer, _, _, cx| {
                                drawer.arm_keep_preview_for_revision(
                                    crate::drawer::PreviewKeepTarget {
                                        root_session_id: root_id.clone(),
                                        work_id: work_id.clone(),
                                        artifact_id: artifact_id.clone(),
                                        path: keep_path.clone(),
                                    },
                                );
                                cx.emit(
                                crate::drawer::DrawerEvent::BeginWorkRevision {
                                    root_session_id: root_id.clone(),
                                    work_id: work_id.clone(),
                                    title: title.clone(),
                                },
                            );
                            },
                        )),
                    ),
            )
        } else {
            None
        };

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
            .child(theme::h_divider())
            .child(rendered_body)
            .when_some(continue_editing_footer, |col, footer| {
                col.child(theme::h_divider()).child(footer)
            })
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
                office::PresentationOutlineView {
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
}
