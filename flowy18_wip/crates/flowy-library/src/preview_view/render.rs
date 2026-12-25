//! Lightbox preview modal toolbar controls, truncation banner, and `Render` impl.

use flowy_ui as ui;
use flowy_ui::prelude::*;
use gpui::{
    AnyElement, Context, Focusable, IntoElement, Render, Window, div,
    prelude::*, px,
};

use super::table::render_table_preview;
use super::{PreviewEvent, PreviewPanel};
use crate::{ArtifactAvailability, preview, test_control};

impl PreviewPanel {
    fn controls(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> (AnyElement, AnyElement) {
        let count = self.document.as_ref().map_or(0, |doc| doc.dims.len());
        let previous = test_control(
            "preview-previous",
            ui::IconButton::new(
                "preview-previous",
                self.t("library.preview.previous"),
                ui::icons::chevron_left(),
            )
            .size(ui::ControlSize::Small)
            .disabled(self.page == 0)
            .on_click(cx.listener(|this, _, _, cx| {
                this.go(this.page.saturating_sub(1), cx);
            })),
        );
        let next = test_control(
            "preview-next",
            ui::IconButton::new(
                "preview-next",
                self.t("library.preview.next"),
                ui::icons::chevron_right(),
            )
            .size(ui::ControlSize::Small)
            .disabled(self.page + 1 >= count)
            .on_click(cx.listener(|this, _, _, cx| this.go(this.page + 1, cx))),
        );
        let page = div()
            .w(px(60.))
            .child(
                ui::TextField::new(
                    "preview-page",
                    self.t("library.preview.page"),
                    self.page_field(window, cx),
                )
                .size(ui::ControlSize::Small),
            )
            .on_action(cx.listener(
                |this, _: &gpui_kit::base::input::Enter, _, cx| {
                    this.go_input(cx);
                },
            ));
        let go = ui::Button::new("preview-go", self.t("library.preview.go"))
            .size(ui::ControlSize::Small)
            .on_click(cx.listener(|this, _, _, cx| this.go_input(cx)));
        let out = ui::IconButton::new(
            "preview-zoom-out",
            self.t("library.preview.zoom_out"),
            ui::icons::minus(),
        )
        .size(ui::ControlSize::Small)
        .on_click(cx.listener(|this, _, _, cx| this.change_zoom(0.8, cx)));
        let zoom_in = test_control(
            "preview-zoom-in",
            ui::IconButton::new(
                "preview-zoom-in",
                self.t("library.preview.zoom_in"),
                ui::icons::plus(),
            )
            .size(ui::ControlSize::Small)
            .on_click(cx.listener(|this, _, _, cx| this.change_zoom(1.25, cx))),
        );
        let fit = test_control(
            "preview-fit",
            ui::Button::new("preview-fit", self.t("library.preview.fit"))
                .size(ui::ControlSize::Small)
                .variant(ui::ControlVariant::Ghost)
                .on_click(
                    cx.listener(|this, _, _, cx| this.set_zoom(None, cx)),
                ),
        );
        let actual =
            ui::Button::new("preview-actual", self.t("library.preview.actual"))
                .size(ui::ControlSize::Small)
                .variant(ui::ControlVariant::Ghost)
                .on_click(
                    cx.listener(|this, _, _, cx| this.set_zoom(Some(1.), cx)),
                );
        let leading = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .when(count > 1, |row| {
                row.child(previous)
                    .child(next)
                    .child(page)
                    .child(ui::selectable::label(format!("/ {count}")))
                    .child(go)
            })
            .into_any_element();
        let trailing = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(out)
            .child(ui::selectable::label(format!(
                "{:.0}%",
                self.effective_zoom * 100.
            )))
            .child(zoom_in)
            .child(fit)
            .child(actual)
            .into_any_element();
        (leading, trailing)
    }

    fn truncated_banner(&self, t: ui::ResolvedTheme) -> impl IntoElement {
        ui::Notice::new(
            "preview-truncated-banner",
            self.t("drawer.preview_truncated"),
        )
        .bordered()
        .debug_selector("preview-truncated-banner")
        .w_full()
        .py(px(6.))
        .rounded(t.radius_control())
        .bg(t.card())
        .text_size(t.caption_size())
    }
}

impl Render for PreviewPanel {
    fn render(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        for image in self.pending_drops.drain(..) {
            cx.drop_image(image, Some(window));
        }
        let t = self.ui.theme.read(cx).resolved();
        let stage = self.stage_size.unwrap_or((720., 480.));
        let paginated =
            self.document.as_ref().is_some_and(|doc| doc.is_paginated());
        let dims = self
            .document
            .as_ref()
            .filter(|doc| doc.is_paginated())
            .and_then(|doc| doc.dims.get(self.page))
            .copied();
        if let Some((w, h)) = dims
            && (self.zoom.is_some() || self.stage_size.is_some())
        {
            self.effective_zoom =
                self.zoom.unwrap_or_else(|| (stage.0 / w).min(stage.1 / h));
            self.request_render(
                self.effective_zoom * window.scale_factor(),
                preview::CACHE_BYTES,
                window,
                cx,
            );
        }
        let open_is_primary = self.item.default_open_supported();
        let open = test_control(
            "preview-open-default",
            ui::Button::new(
                "preview-open-default",
                self.t("library.open_default"),
            )
            .variant(if open_is_primary {
                ui::ControlVariant::Primary
            } else {
                ui::ControlVariant::Secondary
            })
            .size(ui::ControlSize::Small)
            .icon(ui::icons::external_link())
            .disabled(!open_is_primary)
            .on_click(
                cx.listener(|_, _, _, cx| cx.emit(PreviewEvent::OpenDefault)),
            ),
        );
        // One primary action: "open with default app" when the format allows
        // it, otherwise "save as". The other becomes an icon-only control.
        let save_unavailable =
            self.item.availability != ArtifactAvailability::Available;
        let save_as = if open_is_primary {
            test_control(
                "preview-save-as",
                ui::IconButton::new(
                    "preview-save-as",
                    self.t("library.save_as"),
                    ui::icons::download(),
                )
                .size(ui::ControlSize::Small)
                .disabled(save_unavailable)
                .on_click(cx.listener(|this, _, _, cx| {
                    cx.emit(PreviewEvent::SaveAs(this.item.id.clone()));
                })),
            )
            .into_any_element()
        } else {
            test_control(
                "preview-save-as",
                ui::Button::new("preview-save-as", self.t("library.save_as"))
                    .size(ui::ControlSize::Small)
                    .variant(ui::ControlVariant::Primary)
                    .icon(ui::icons::download())
                    .disabled(save_unavailable)
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.emit(PreviewEvent::SaveAs(this.item.id.clone()));
                    })),
            )
            .into_any_element()
        };
        let format = self.item.extension.to_uppercase();
        let file_info = self
            .document
            .as_ref()
            .map(|doc| doc.file_size)
            .or(self.item.size_bytes)
            .map(|bytes| {
                preview::format_library_file_info(&self.i18n, &format, bytes)
            });
        let source_label = if self.item.source_deleted {
            self.t("library.source.deleted")
        } else if self.item.source_unavailable {
            self.t("library.source.unavailable")
        } else if self.item.source_title.is_empty() {
            self.t("library.source.label")
        } else {
            self.item.source_title.clone()
        };
        let mut header_actions = div().flex().items_center().gap(px(8.));
        if self.allow_send_to_composer
            && self.item.availability == ArtifactAvailability::Available
        {
            header_actions = header_actions.child(test_control(
                "preview-send-to-composer",
                ui::IconButton::new(
                    "preview-send-to-composer",
                    self.t("library.send_to_composer"),
                    ui::icons::square_pen(),
                )
                .size(ui::ControlSize::Small)
                .on_click(cx.listener(|_, _, _, cx| {
                    cx.emit(PreviewEvent::SendToComposer);
                })),
            ));
        }
        if !self.item.source_deleted
            && !self.item.source_unavailable
            && !self.item.source_session_id.is_empty()
        {
            header_actions = header_actions.child(
                ui::IconButton::new(
                    "preview-locate-source",
                    self.t("library.locate_task"),
                    ui::icons::external_link(),
                )
                .size(ui::ControlSize::Small)
                .on_click(cx.listener(|this, _, _, cx| {
                    cx.emit(PreviewEvent::LocateSource {
                        session_id: this.item.source_session_id.clone(),
                        artifact_id: this.item.id.clone(),
                    });
                })),
            );
        }
        if !self.item.id.is_empty() {
            header_actions = header_actions.child(save_as);
        }
        if open_is_primary {
            header_actions = header_actions.child(open);
        }

        let mut scroll_body = ui::scroll_area("preview-scroll", &t)
            .both_axes()
            .track_scroll(&self.scroll)
            .a11y_label(self.t("a11y.scroll_library_preview"))
            .flex_1()
            .min_h_0()
            .min_w_0()
            .scrollbar_inset(t.radius_card())
            .bg(t.soft());
        if let Some(error) = self.error {
            scroll_body = scroll_body.child(
                div()
                    .size_full()
                    .p(px(24.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(14.))
                    .child(
                        ui::icons::file_text()
                            .size(px(36.))
                            .text_color(t.muted()),
                    )
                    .child(
                        ui::Text::new(ui::TextRole::Body, self.t(error))
                            .whitespace_normal(),
                    )
                    .when(
                        !matches!(
                            error,
                            "library.error.unsupported" | "library.error.large"
                        ),
                        |body| {
                            body.child(
                                ui::Button::new(
                                    "preview-retry",
                                    self.t("library.preview.retry"),
                                )
                                .icon(ui::icons::refresh_cw())
                                .on_click(
                                    cx.listener(|_, _, _, cx| {
                                        cx.emit(PreviewEvent::Retry);
                                    }),
                                ),
                            )
                        },
                    ),
            );
        } else if let Some(((w, h), image)) = dims.zip(
            self.requested
                .and_then(|key| self.cache.get(&key))
                .or_else(|| {
                    self.cache
                        .range((self.page, 0)..=(self.page, u32::MAX))
                        .next()
                        .map(|(_, image)| image)
                })
                .cloned(),
        ) {
            let (fit_w, fit_h) = if self.zoom.is_none() {
                (
                    (w * self.effective_zoom).floor().min(stage.0),
                    (h * self.effective_zoom).floor().min(stage.1),
                )
            } else {
                (w * self.effective_zoom, h * self.effective_zoom)
            };
            scroll_body = scroll_body.child(
                div()
                    .debug_selector(|| "preview-fit-canvas".to_owned())
                    .w(px((stage.0 + 32.).max(fit_w + 32.)))
                    .h(px((stage.1 + 32.).max(fit_h + 32.)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(px(16.))
                    .child(
                        gpui::img(image)
                            .w(px(fit_w))
                            .h(px(fit_h))
                            .object_fit(gpui::ObjectFit::Contain),
                    ),
            );
        } else if let Some(src) =
            self.document.as_ref().and_then(|doc| doc.markdown_source())
        {
            let (bounded, truncated) = preview::bound_display_text(src);
            scroll_body = scroll_body.child(
                div()
                    .w_full()
                    .p(px(16.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .id("preview-markdown")
                            .debug_selector(|| "preview-markdown".to_owned())
                            .w_full()
                            .p(px(20.))
                            .rounded(t.radius_card())
                            .bg(t.card())
                            .border_1()
                            .border_color(t.hairline())
                            .text_color(t.ink())
                            .child(crate::markdown::render(
                                bounded, t, &self.i18n,
                            )),
                    )
                    .when(truncated, |col| col.child(self.truncated_banner(t))),
            );
        } else if let Some(table) =
            self.document.as_ref().and_then(|doc| doc.table_data())
        {
            scroll_body = scroll_body.child(div().w_full().p(px(16.)).child(
                render_table_preview(
                    table,
                    t,
                    self.t("a11y.scroll_table_preview"),
                ),
            ));
        } else if let Some(text) =
            self.document.as_ref().and_then(|doc| doc.code_text())
        {
            let (bounded, truncated) = preview::bound_display_text(text);
            scroll_body = scroll_body.child(
                div()
                    .w_full()
                    .p(px(16.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .id("preview-code")
                            .debug_selector(|| "preview-code".to_owned())
                            .w_full()
                            .p(px(16.))
                            .rounded(t.radius_card())
                            .bg(t.card())
                            .border_1()
                            .border_color(t.hairline())
                            .font_family(ui::mono_font().family)
                            .text_size(t.caption_size())
                            .text_color(t.ink())
                            .whitespace_normal()
                            .child(ui::selectable::label(bounded.to_owned())),
                    )
                    .when(truncated, |col| col.child(self.truncated_banner(t))),
            );
        } else {
            scroll_body = scroll_body.child(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .w(px(160.))
                            .h(px(5.))
                            .rounded_full()
                            .bg(t.hairline()),
                    )
                    .child(ui::Text::new(
                        ui::TextRole::Body,
                        self.t("library.preview.loading"),
                    )),
            );
        }
        let weak_panel = cx.entity().downgrade();
        // Mount `PrepaintBounds` inside `.border_1()` so Fit mode measures the
        // true inner viewport (excluding the 2px border) and never triggers
        // permanent overflow scrollbars.
        let stage_inner = ui::PrepaintBounds::new(
            div()
                .debug_selector(|| "preview-stage-inner".to_owned())
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_col()
                .child(scroll_body),
            move |bounds, cx| {
                let inner_w = f32::from(bounds.size.width).floor();
                let inner_h = f32::from(bounds.size.height).floor();
                if inner_w >= 100. && inner_h >= 80. {
                    let next_w = (inner_w - 32.).max(64.);
                    let next_h = (inner_h - 32.).max(48.);
                    let _ = weak_panel.update(cx, |this, cx| {
                        let changed = this.stage_size.is_none_or(|(w, h)| {
                            (w - next_w).abs() > 1.0 || (h - next_h).abs() > 1.0
                        });
                        if changed {
                            this.stage_size = Some((next_w, next_h));
                            cx.notify();
                        }
                    });
                }
            },
        );
        let stage_box = div()
            .flex_1()
            .min_h_0()
            .w_full()
            .rounded(t.radius_card())
            .border_1()
            .border_color(t.hairline())
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(stage_inner);
        let warning = self.document.as_ref().is_some_and(|doc| doc.warning);
        let meta_line = match file_info {
            Some(info) => format!("{source_label} \u{00b7} {info}"),
            None => source_label,
        };
        let modal_body = div()
            .flex_1()
            .min_h_0()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(ui::Text::new(ui::TextRole::Meta, meta_line).truncate())
            .when_some(self.status, |col, key| {
                col.child(
                    ui::Text::new(ui::TextRole::Body, self.t(key))
                        .whitespace_normal(),
                )
            })
            .when(warning, |col| {
                col.child(
                    div()
                        .px(px(10.))
                        .py(px(6.))
                        .rounded(t.radius_control())
                        .bg(t.soft())
                        .child(
                            ui::Text::new(
                                ui::TextRole::Meta,
                                self.t("library.preview.approximate"),
                            )
                            .whitespace_normal(),
                        ),
                )
            })
            .child(stage_box);

        let mut shell = ui::ModalShell::new(
            "library-preview-dialog",
            self.item.title.clone(),
        )
        .layer_id("library-preview-layer")
        .size(ui::ModalSize::Large)
        .height(px(760.))
        .scrollable(false)
        .body_padding(px(24.))
        .title(self.item.title.clone())
        .header_actions(header_actions)
        .close_button(
            self.t("library.close"),
            cx.listener(|_, _, _, cx| cx.emit(PreviewEvent::Close)),
        )
        .body(modal_body)
        .debug_selector("library-preview-dialog");
        if paginated {
            let (leading, trailing) = self.controls(window, cx);
            shell = shell.footer_leading(leading).footer(trailing);
        }
        let modal = shell.render(&t, &self.ui, cx);
        div()
            .id("library-preview-root")
            .size_full()
            .on_key_down(cx.listener(
                |this, event: &gpui::KeyDownEvent, window, cx| {
                    let page_focus = this
                        .page_input
                        .as_ref()
                        .map(|input| input.read(cx).focus_handle(cx));
                    if page_focus.as_ref().is_some_and(|focus| {
                        window.focused(cx).as_ref() == Some(focus)
                    }) {
                        return;
                    }
                    match event.keystroke.key.as_str() {
                        "left" | "pageup" => {
                            this.go(this.page.saturating_sub(1), cx);
                        }
                        "right" | "pagedown" => this.go(this.page + 1, cx),
                        _ => return,
                    }
                    cx.stop_propagation();
                },
            ))
            .child(modal)
    }
}
