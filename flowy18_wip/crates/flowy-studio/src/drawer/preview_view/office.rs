//! Office document (`DOCX`, `XLSX`, `PPTX`) inline preview views hosted on
//! [`WorkbenchDrawer`].

use flowy_ui as theme;
use flowy_ui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, IntoElement, div, prelude::*, px};

use crate::drawer::file_preview::{PreviewMode, format_file_size};
use crate::drawer::workbench::WorkbenchDrawer;
use crate::library::bound_display_text;

pub(super) struct PresentationOutlineView<'a> {
    pub(super) slide_count: usize,
    pub(super) outline_markdown: &'a str,
    pub(super) truncated: bool,
    pub(super) bytes: u64,
}

impl WorkbenchDrawer {
    pub(super) fn render_office_document_body(
        &self,
        markdown: &str,
        truncated: bool,
        bytes: u64,
        mode: PreviewMode,
    ) -> AnyElement {
        let (content, display_truncated) =
            self.render_office_markdown_content(Some("md"), markdown, mode);
        div()
            .id("drawer-office-docx-body")
            .debug_selector(|| "drawer-office-docx-body".to_owned())
            .w_full()
            .p(self.theme.space(12.))
            .flex()
            .flex_col()
            .gap(self.theme.space(8.))
            .child(self.render_office_quick_hint(Some(("DOCX", bytes))))
            .child(content)
            .when(truncated || display_truncated, |col| {
                col.child(
                    self.preview_notice_banner(
                        "drawer.preview_office_truncated",
                    ),
                )
            })
            .into_any_element()
    }

    pub(super) fn render_workbook_body(
        &self,
        sheets: &[flowy_agent::OfficeSheetTable],
        truncated_sheets: bool,
        bytes: u64,
        mode: PreviewMode,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let active_idx = self
            .preview_state
            .active_sheet
            .min(sheets.len().saturating_sub(1));
        let sheet_strip = (sheets.len() > 1).then(|| {
            div()
                .id("drawer-xlsx-sheet-strip")
                .debug_selector(|| "drawer-xlsx-sheet-strip".to_owned())
                .w_full()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(4.))
                .children(sheets.iter().enumerate().map(|(idx, sheet)| {
                    let active = idx == active_idx;
                    let label = if sheet.name.is_empty() {
                        self.tf(
                            "drawer.preview_xlsx_sheet_fallback",
                            &[("index", &(idx + 1).to_string())],
                        )
                    } else {
                        sheet.name.clone()
                    };
                    theme::interactive(
                        ("drawer-xlsx-sheet", idx),
                        label.clone(),
                        &self.theme,
                    )
                    .debug_selector(move || format!("drawer-xlsx-sheet-{idx}"))
                    .h(px(24.))
                    .px(self.theme.space(8.))
                    .rounded(self.theme.radius_control())
                    .flex()
                    .items_center()
                    .text_size(self.theme.caption_size())
                    .cursor_pointer()
                    .when(active, |pill| {
                        pill.bg(self.theme.tab_selected_bg())
                            .text_color(self.theme.ink())
                            .font_weight(FontWeight::MEDIUM)
                    })
                    .when(!active, |pill| {
                        pill.text_color(self.theme.muted()).hover(|s| {
                            s.bg(self.theme.hover_bg())
                                .text_color(self.theme.ink())
                        })
                    })
                    .child(label)
                    .on_click(cx.listener(
                        move |drawer, _, _, cx| {
                            drawer.set_preview_active_sheet(idx, cx);
                        },
                    ))
                }))
        });
        let sheet_body = if let Some(sheet) = sheets.get(active_idx) {
            let is_empty = sheet.headers.is_empty() && sheet.rows.is_empty();
            if is_empty {
                div()
                    .id("drawer-office-empty")
                    .debug_selector(|| "drawer-office-empty".to_owned())
                    .w_full()
                    .child(
                        self.preview_notice_banner(
                            "drawer.preview_office_empty",
                        ),
                    )
                    .into_any_element()
            } else {
                let is_truncated = sheet.truncated_rows
                    || sheet.truncated_cols
                    || truncated_sheets;
                let (content, source_truncated) = if mode == PreviewMode::Source
                {
                    self.render_source_card(Some("tsv"), None, &sheet.raw_tsv)
                } else {
                    (
                        crate::library::render_table_preview(
                            crate::library::TablePreview {
                                headers: &sheet.headers,
                                rows: &sheet.rows,
                                truncated_rows: sheet.truncated_rows,
                            },
                            self.theme,
                            self.t("a11y.scroll_table_preview"),
                        )
                        .into_any_element(),
                        false,
                    )
                };
                div()
                    .id(("drawer-xlsx-active-sheet", active_idx))
                    .debug_selector(move || {
                        format!("drawer-xlsx-active-sheet-{active_idx}")
                    })
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(self.theme.space(8.))
                    .child(content)
                    .when(is_truncated || source_truncated, |col| {
                        col.child(self.preview_notice_banner(
                            "drawer.preview_xlsx_truncated_hint",
                        ))
                    })
                    .into_any_element()
            }
        } else {
            div()
                .id("drawer-office-empty")
                .debug_selector(|| "drawer-office-empty".to_owned())
                .w_full()
                .child(
                    self.preview_notice_banner("drawer.preview_office_empty"),
                )
                .into_any_element()
        };
        div()
            .id("drawer-office-xlsx-body")
            .debug_selector(|| "drawer-office-xlsx-body".to_owned())
            .w_full()
            .p(self.theme.space(12.))
            .flex()
            .flex_col()
            .gap(self.theme.space(8.))
            .child(self.render_office_quick_hint(Some(("XLSX", bytes))))
            .children(sheet_strip)
            .child(sheet_body)
            .into_any_element()
    }

    pub(super) fn render_presentation_outline_body(
        &self,
        path: &str,
        outline: PresentationOutlineView<'_>,
        mode: PreviewMode,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let PresentationOutlineView {
            slide_count,
            outline_markdown,
            truncated,
            bytes,
        } = outline;
        let full_path = path.to_owned();
        let ext_path = path.to_owned();
        let slides_meta = format!(
            "{} | {}",
            self.tf(
                "drawer.preview_pptx_slides_count",
                &[("count", &slide_count.to_string())],
            ),
            format_file_size(bytes),
        );
        let (content, display_truncated) = self.render_office_markdown_content(
            Some("md"),
            outline_markdown,
            mode,
        );
        div()
            .id("drawer-office-pptx-body")
            .debug_selector(|| "drawer-office-pptx-body".to_owned())
            .w_full()
            .p(self.theme.space(12.))
            .flex()
            .flex_col()
            .gap(self.theme.space(8.))
            .child(
                div()
                    .w_full()
                    .px(self.theme.space(10.))
                    .py(self.theme.space(8.))
                    .rounded(self.theme.radius_card())
                    .bg(self.theme.soft().opacity(0.6))
                    .flex()
                    .flex_col()
                    .gap(self.theme.space(6.))
                    .child(
                        div()
                            .text_size(self.theme.caption_size())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.ink())
                            .child(crate::selectable::text(
                                ("drawer-pptx-meta", slide_count),
                                slides_meta,
                            )),
                    )
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(self.theme.space(6.))
                            .child(crate::library::test_control(
                                "drawer-pptx-fullscreen",
                                theme::Button::new(
                                    "drawer-pptx-fullscreen-btn",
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
                            ))
                            .when(
                                flowy_agent::can_open_with_default_app(
                                    &ext_path,
                                ),
                                |row| {
                                    row.child(
                                        theme::Button::new(
                                            "drawer-pptx-external",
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
                            ),
                    ),
            )
            .child(self.render_office_quick_hint(None))
            .child(content)
            .when(truncated || display_truncated, |col| {
                col.child(
                    self.preview_notice_banner(
                        "drawer.preview_office_truncated",
                    ),
                )
            })
            .into_any_element()
    }

    fn render_office_quick_hint(
        &self,
        meta: Option<(&str, u64)>,
    ) -> AnyElement {
        div()
            .id("drawer-office-quick-hint")
            .debug_selector(|| "drawer-office-quick-hint".to_owned())
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(self.theme.space(6.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_size(self.theme.caption_size())
                    .text_color(self.theme.muted())
                    .whitespace_normal()
                    .child(crate::selectable::label(
                        self.t("drawer.preview_office_quick_hint"),
                    )),
            )
            .when_some(meta, |row, (badge, bytes)| {
                row.child(
                    div()
                        .flex_none()
                        .text_size(self.theme.caption_size())
                        .text_color(self.theme.muted())
                        .child(crate::selectable::text(
                            ("drawer-office-meta", bytes),
                            format!("{badge} | {}", format_file_size(bytes)),
                        )),
                )
            })
            .into_any_element()
    }

    fn render_office_markdown_content(
        &self,
        source_lang: Option<&str>,
        markdown: &str,
        mode: PreviewMode,
    ) -> (AnyElement, bool) {
        if mode == PreviewMode::Source {
            self.render_source_card(source_lang, None, markdown)
        } else {
            let (bounded, truncated) = bound_display_text(markdown);
            (
                crate::markdown::render(bounded, self.theme, &self.i18n)
                    .into_any_element(),
                truncated,
            )
        }
    }
}
