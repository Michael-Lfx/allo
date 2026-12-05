use super::{ArtifactAvailability, LibraryItem, preview};
use flowy_i18n::I18n;
use flowy_ui::{self as ui, UiContext};
use gpui::{
    Context, Entity, EventEmitter, Focusable, Render, RenderImage, Task,
    Window, div, prelude::*, px,
};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

#[derive(Clone, Debug)]
pub enum PreviewEvent {
    Close,
    ReadRequested {
        artifact_id: String,
        request_id: u64,
    },
    Retry,
    SaveAs(String),
    OpenDefault,
    LocateSource {
        session_id: String,
        artifact_id: String,
    },
    SendToComposer,
}

pub struct PreviewPanel {
    item: LibraryItem,
    ui: UiContext,
    i18n: I18n,
    document: Option<Arc<preview::Document>>,
    error: Option<&'static str>,
    status: Option<&'static str>,
    page: usize,
    page_input: Option<Entity<gpui_kit::base::input::InputState>>,
    /// Page number waiting for the next render, which is the first point with a
    /// `Window` available to build or update the page field.
    page_pending: Option<String>,
    zoom: Option<f32>,
    effective_zoom: f32,
    cache: BTreeMap<(usize, u32), Arc<RenderImage>>,
    failed_prefetch: BTreeSet<usize>,
    pending_drops: Vec<Arc<RenderImage>>,
    requested: Option<(usize, u32)>,
    load_task: Option<Task<()>>,
    render_task: Option<Task<()>>,
    generation: u64,
    request_id: u64,
    scroll: gpui::ScrollHandle,
    focus: gpui::FocusHandle,
    stage_size: Option<(f32, f32)>,
    allow_send_to_composer: bool,
}

impl std::fmt::Debug for PreviewPanel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreviewPanel")
            .field("item", &self.item)
            .field("page", &self.page)
            .field("error", &self.error)
            .field("request_id", &self.request_id)
            .finish_non_exhaustive()
    }
}

impl EventEmitter<PreviewEvent> for PreviewPanel {}
impl Focusable for PreviewPanel {
    fn focus_handle(&self, cx: &gpui::App) -> gpui::FocusHandle {
        self.ui
            .overlays
            .read(cx)
            .modal_focus()
            .unwrap_or_else(|| self.focus.clone())
    }
}

impl PreviewPanel {
    pub fn new(
        item: LibraryItem,
        request_id: u64,
        i18n: I18n,
        ui: UiContext,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let page_input = None;
        Self {
            item,
            ui,
            i18n,
            document: None,
            error: None,
            status: None,
            page: 0,
            page_input,
            page_pending: Some("1".to_owned()),
            zoom: None,
            effective_zoom: 1.,
            cache: BTreeMap::new(),
            failed_prefetch: BTreeSet::new(),
            pending_drops: Vec::new(),
            requested: None,
            load_task: None,
            render_task: None,
            generation: 0,
            request_id,
            scroll: gpui::ScrollHandle::new(),
            focus: cx.focus_handle(),
            stage_size: None,
            allow_send_to_composer: true,
        }
    }

    #[must_use]
    pub const fn with_send_to_composer(mut self, allow: bool) -> Self {
        self.allow_send_to_composer = allow;
        self
    }
    pub fn set_i18n(&mut self, i18n: I18n, cx: &mut Context<'_, Self>) {
        self.i18n = i18n;
        cx.notify();
    }
    pub fn set_status(
        &mut self,
        status: Option<&'static str>,
        cx: &mut Context<'_, Self>,
    ) {
        self.status = status;
        cx.notify();
    }
    #[must_use]
    pub const fn is_loaded(&self) -> bool {
        self.document.is_some()
    }
    #[must_use]
    pub const fn load_error(&self) -> Option<&'static str> {
        self.error
    }
    #[must_use]
    pub fn item_title(&self) -> &str {
        &self.item.title
    }
    pub fn set_item(&mut self, item: LibraryItem, cx: &mut Context<'_, Self>) {
        if item.id == self.item.id {
            if item.availability != ArtifactAvailability::Available {
                self.generation = self.generation.wrapping_add(1);
                self.request_id = self.request_id.wrapping_add(1);
                self.load_task = None;
                self.render_task = None;
                self.document = None;
                self.requested = None;
                self.pending_drops
                    .extend(std::mem::take(&mut self.cache).into_values());
                self.error = Some(match item.availability {
                    ArtifactAvailability::Missing => {
                        "library.availability.missing"
                    }
                    ArtifactAvailability::Corrupt => {
                        "library.availability.corrupt"
                    }
                    ArtifactAvailability::Available => unreachable!(),
                });
            }
            self.item = item;
            cx.notify();
        }
    }
    fn t(&self, key: &str) -> String {
        self.i18n.t(key)
    }

    pub fn request_bytes(
        &mut self,
        request_id: u64,
        cx: &mut Context<'_, Self>,
    ) {
        self.request_id = request_id;
        self.generation = self.generation.wrapping_add(1);
        self.load_task = None;
        self.render_task = None;
        self.requested = None;
        self.failed_prefetch.clear();
        self.error = None;
        self.document = None;
        self.page = 0;
        self.zoom = None;
        self.page_pending = Some("1".to_owned());
        cx.notify();
        self.pending_drops
            .extend(std::mem::take(&mut self.cache).into_values());
        if !self.item.inline_preview_supported()
            && self.item.availability == ArtifactAvailability::Available
        {
            self.error = Some("library.error.unsupported");
            cx.notify();
            return;
        }
        cx.emit(PreviewEvent::ReadRequested {
            artifact_id: self.item.id.clone(),
            request_id,
        });
    }

    pub fn set_bytes(
        &mut self,
        request_id: u64,
        result: Result<Vec<u8>, &'static str>,
        cx: &mut Context<'_, Self>,
    ) {
        if request_id != self.request_id {
            return;
        }
        let bytes = match result {
            Ok(bytes) => bytes,
            Err(error) => {
                self.error = Some(error);
                self.status = None;
                cx.notify();
                return;
            }
        };
        let generation = self.generation;
        let extension = self.item.extension.clone();
        let job = cx
            .background_executor()
            .spawn(async move { preview::load(bytes, &extension) });
        self.load_task = Some(cx.spawn(async move |weak, cx| {
            let result = job.await;
            let _ = weak.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                match result {
                    Ok(doc) => this.document = Some(doc),
                    Err(error) => this.error = Some(error),
                }
                cx.notify();
            });
        }));
    }

    pub fn release(&mut self, window: &mut Window, cx: &mut Context<'_, Self>) {
        self.generation = self.generation.wrapping_add(1);
        self.request_id = self.request_id.wrapping_add(1);
        self.load_task = None;
        self.render_task = None;
        self.document = None;
        self.pending_drops
            .extend(std::mem::take(&mut self.cache).into_values());
        for image in self.pending_drops.drain(..) {
            cx.drop_image(image, Some(window));
        }
    }

    fn go(&mut self, page: usize, cx: &mut Context<'_, Self>) {
        let Some(doc) = &self.document else {
            return;
        };
        if page >= doc.dims.len() {
            return;
        }
        self.page = page;
        self.requested = None;
        self.error = None;
        self.page_pending = Some((page + 1).to_string());
        self.scroll.set_offset(gpui::point(px(0.), px(0.)));
        cx.notify();
    }

    fn go_input(&mut self, cx: &mut Context<'_, Self>) {
        let typed = self
            .page_input
            .as_ref()
            .map_or_default(|input| input.read(cx).value());
        if let Ok(page) = typed.parse::<usize>()
            && page > 0
        {
            self.go(page - 1, cx);
        }
        self.page_pending = Some((self.page + 1).to_string());
        cx.notify();
    }

    /// Build or update the page field.
    ///
    /// `InputState` needs a `Window` to shape its text, and the panel is
    /// constructed from `cx.new` callbacks that have none, so the field is
    /// created on the first render and updated there from `page_pending`.
    fn page_field(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Entity<gpui_kit::base::input::InputState> {
        if let Some(input) = self.page_input.clone() {
            if let Some(text) = self.page_pending.take() {
                input.update(cx, |state, cx| state.set_value(text, window, cx));
            }
            return input;
        }
        let text = self.page_pending.take().unwrap_or_else(|| "1".to_owned());
        let input = cx.new(|cx| {
            gpui_kit::base::input::InputState::new(window, cx)
                .default_value(text)
        });
        self.page_input = Some(input.clone());
        input
    }

    fn change_zoom(&mut self, multiplier: f32, cx: &mut Context<'_, Self>) {
        self.set_zoom(
            Some((self.effective_zoom * multiplier).clamp(0.1, 4.)),
            cx,
        );
    }

    fn set_zoom(&mut self, zoom: Option<f32>, cx: &mut Context<'_, Self>) {
        self.zoom = zoom;
        self.requested = None;
        if self.document.is_some() {
            self.error = None;
        }
        cx.notify();
    }

    fn request_render(
        &mut self,
        scale: f32,
        cache_budget: usize,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(document) = self.document.clone() else {
            return;
        };
        let scale_key = if document.is_image() {
            100
        } else {
            (scale * 100.).round().clamp(1., 1600.) as u32
        };
        let page = self.page;
        let key = (page, scale_key);
        if self.requested != Some(key) {
            self.requested = Some(key);
            self.failed_prefetch.clear();
        }
        // Keep one job in flight even when the page or zoom changes. Admit the
        // next result only after reserving room alongside all retained rasters.
        if self.render_task.is_some() || self.error.is_some() {
            return;
        }
        let current_cached = self.cache.contains_key(&key);
        self.cache.retain(|(index, zoom), image| {
            let keep = (*zoom == scale_key && index.abs_diff(page) <= 1)
                || (!current_cached && *index == page);
            if !keep {
                cx.drop_image(image.clone(), Some(window));
            }
            keep
        });
        let available = cache_budget
            - self
                .cache
                .values()
                .map(|image| raster_bytes(image))
                .sum::<usize>();
        let scale = scale_key as f32 / 100.;
        let (index, reserved) = if current_cached {
            let next = [Some(page + 1), page.checked_sub(1)]
                .into_iter()
                .flatten()
                .filter(|index| {
                    *index < document.dims.len()
                        && !self.cache.contains_key(&(*index, scale_key))
                        && !self.failed_prefetch.contains(index)
                })
                .find_map(|index| {
                    let bytes = document.raster_bytes(index, scale).ok()?;
                    (bytes <= available).then_some((index, bytes))
                });
            let Some(next) = next else { return };
            next
        } else {
            let reserved = match document.raster_bytes(page, scale) {
                Ok(bytes) if bytes <= cache_budget => bytes,
                Ok(_) => {
                    self.error = Some("library.error.large");
                    return;
                }
                Err(error) => {
                    self.error = Some(error);
                    return;
                }
            };
            if reserved > available {
                for image in std::mem::take(&mut self.cache).into_values() {
                    cx.drop_image(image, Some(window));
                }
            }
            (page, reserved)
        };
        let generation = self.generation;
        let job = cx.background_executor().spawn(async move {
            preview::render(&document, index, scale).and_then(|image| {
                (raster_bytes(&image) <= reserved)
                    .then_some(image)
                    .ok_or("library.error.render")
            })
        });
        self.render_task = Some(cx.spawn(async move |weak, cx| {
            let result = job.await;
            let _ = weak.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.render_task = None;
                if this.requested == Some(key) {
                    match result {
                        Ok(image) => {
                            this.cache.insert((index, scale_key), image);
                        }
                        Err(error) if index == page => this.error = Some(error),
                        Err(_) => {
                            this.failed_prefetch.insert(index);
                        }
                    }
                }
                cx.notify();
            });
        }));
    }

    fn controls(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> (gpui::AnyElement, gpui::AnyElement) {
        let t = self.ui.theme.read(cx).resolved();
        let count = self.document.as_ref().map_or(0, |doc| doc.dims.len());
        let previous = super::test_control(
            "preview-previous",
            ui::IconButton::new(
                "preview-previous",
                self.t("library.preview.previous"),
                ui::icons::chevron_left(),
            )
            .size(ui::ControlSize::Small)
            .disabled(self.page == 0)
            .render(
                &t,
                cx.listener(|this, _, _, cx| {
                    this.go(this.page.saturating_sub(1), cx);
                }),
            ),
        );
        let next = super::test_control(
            "preview-next",
            ui::IconButton::new(
                "preview-next",
                self.t("library.preview.next"),
                ui::icons::chevron_right(),
            )
            .size(ui::ControlSize::Small)
            .disabled(self.page + 1 >= count)
            .render(
                &t,
                cx.listener(|this, _, _, cx| this.go(this.page + 1, cx)),
            ),
        );
        let page = div()
            .w(px(60.))
            .child(
                ui::TextField::new(
                    "preview-page",
                    self.t("library.preview.page"),
                    self.page_field(window, cx),
                )
                .size(ui::ControlSize::Small)
                .render(&t, cx),
            )
            .on_action(cx.listener(
                |this, _: &gpui_kit::base::input::Enter, _, cx| {
                    this.go_input(cx);
                },
            ));
        let go = ui::Button::new("preview-go", self.t("library.preview.go"))
            .size(ui::ControlSize::Small)
            .render(&t, cx.listener(|this, _, _, cx| this.go_input(cx)));
        let out = ui::IconButton::new(
            "preview-zoom-out",
            self.t("library.preview.zoom_out"),
            ui::icons::minus(),
        )
        .size(ui::ControlSize::Small)
        .render(&t, cx.listener(|this, _, _, cx| this.change_zoom(0.8, cx)));
        let zoom_in = super::test_control(
            "preview-zoom-in",
            ui::IconButton::new(
                "preview-zoom-in",
                self.t("library.preview.zoom_in"),
                ui::icons::plus(),
            )
            .size(ui::ControlSize::Small)
            .render(
                &t,
                cx.listener(|this, _, _, cx| this.change_zoom(1.25, cx)),
            ),
        );
        let fit = super::test_control(
            "preview-fit",
            ui::Button::new("preview-fit", self.t("library.preview.fit"))
                .size(ui::ControlSize::Small)
                .variant(ui::ControlVariant::Ghost)
                .render(
                    &t,
                    cx.listener(|this, _, _, cx| this.set_zoom(None, cx)),
                ),
        );
        let actual =
            ui::Button::new("preview-actual", self.t("library.preview.actual"))
                .size(ui::ControlSize::Small)
                .variant(ui::ControlVariant::Ghost)
                .render(
                    &t,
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
                    .child(crate::selectable::label(format!("/ {count}")))
                    .child(go)
            })
            .into_any_element();
        let trailing = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(out)
            .child(crate::selectable::label(format!(
                "{:.0}%",
                self.effective_zoom * 100.
            )))
            .child(zoom_in)
            .child(fit)
            .child(actual)
            .into_any_element();
        (leading, trailing)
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
        let open = super::test_control(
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
            .render(
                &t,
                cx.listener(|_, _, _, cx| cx.emit(PreviewEvent::OpenDefault)),
            ),
        );
        // One primary action: "open with default app" when the format allows
        // it, otherwise "save as". The other becomes an icon-only control.
        let save_unavailable =
            self.item.availability != ArtifactAvailability::Available;
        let save_as = if open_is_primary {
            super::test_control(
                "preview-save-as",
                ui::IconButton::new(
                    "preview-save-as",
                    self.t("library.save_as"),
                    ui::icons::download(),
                )
                .size(ui::ControlSize::Small)
                .disabled(save_unavailable)
                .render(
                    &t,
                    cx.listener(|this, _, _, cx| {
                        cx.emit(PreviewEvent::SaveAs(this.item.id.clone()));
                    }),
                ),
            )
            .into_any_element()
        } else {
            super::test_control(
                "preview-save-as",
                ui::Button::new("preview-save-as", self.t("library.save_as"))
                    .size(ui::ControlSize::Small)
                    .variant(ui::ControlVariant::Primary)
                    .icon(ui::icons::download())
                    .disabled(save_unavailable)
                    .render(
                        &t,
                        cx.listener(|this, _, _, cx| {
                            cx.emit(PreviewEvent::SaveAs(this.item.id.clone()));
                        }),
                    ),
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
                if bytes < 1024 {
                    self.i18n.tf(
                        "library.preview.file_info_bytes",
                        &[("format", &format), ("size", &bytes.to_string())],
                    )
                } else {
                    self.i18n.tf(
                        "library.preview.file_info",
                        &[
                            ("format", &format),
                            ("size", &format!("{:.1}", bytes as f64 / 1024.)),
                        ],
                    )
                }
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
            header_actions = header_actions.child(super::test_control(
                "preview-send-to-composer",
                ui::IconButton::new(
                    "preview-send-to-composer",
                    self.t("library.send_to_composer"),
                    ui::icons::square_pen(),
                )
                .size(ui::ControlSize::Small)
                .render(
                    &t,
                    cx.listener(|_, _, _, cx| {
                        cx.emit(PreviewEvent::SendToComposer);
                    }),
                ),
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
                .render(
                    &t,
                    cx.listener(|this, _, _, cx| {
                        cx.emit(PreviewEvent::LocateSource {
                            session_id: this.item.source_session_id.clone(),
                            artifact_id: this.item.id.clone(),
                        });
                    }),
                ),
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
                            .render(&t)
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
                                .render(
                                    &t,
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
            scroll_body = scroll_body.child(
                div().w_full().p(px(16.)).child(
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
                        .child(crate::markdown::render(src, t, &self.i18n)),
                ),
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
            scroll_body = scroll_body.child(
                div().w_full().p(px(16.)).child(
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
                        .text_xs()
                        .text_color(t.ink())
                        .whitespace_normal()
                        .child(crate::selectable::label(text.to_owned())),
                ),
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
                    .child(
                        ui::Text::new(
                            ui::TextRole::Body,
                            self.t("library.preview.loading"),
                        )
                        .render(&t),
                    ),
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
            .child(
                ui::Text::new(ui::TextRole::Meta, meta_line)
                    .truncate()
                    .render(&t),
            )
            .when_some(self.status, |col, key| {
                col.child(
                    ui::Text::new(ui::TextRole::Body, self.t(key))
                        .render(&t)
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
                            .render(&t)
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

fn table_cell_units(text: &str) -> usize {
    text.lines()
        .map(|line| {
            line.chars()
                .map(|ch| if ch.is_ascii() { 1 } else { 2 })
                .sum::<usize>()
        })
        .max()
        .unwrap_or(0)
}

pub fn render_table_preview(
    table: preview::TablePreview<'_>,
    t: ui::ResolvedTheme,
    scroll_label: impl Into<gpui::SharedString>,
) -> gpui::Stateful<gpui::Div> {
    let preview::TablePreview {
        headers,
        rows,
        truncated_rows,
    } = table;
    let col_count = headers
        .len()
        .max(rows.iter().map(Vec::len).max().unwrap_or(0));
    let mut col_widths = vec![80.0_f32; col_count];
    for (col, width) in col_widths.iter_mut().enumerate() {
        let mut max_units = headers.get(col).map_or(0, |s| table_cell_units(s));
        for row in rows {
            if let Some(cell) = row.get(col) {
                max_units = max_units.max(table_cell_units(cell));
            }
        }
        *width = (max_units as f32).mul_add(8., 24.).clamp(80., 260.);
    }
    let table_rows = div()
        .flex()
        .flex_col()
        .when(!headers.is_empty(), |col| {
            col.child(
                div()
                    .flex()
                    .bg(t.soft())
                    .border_b_1()
                    .border_color(t.hairline())
                    .children((0..col_count).map(|c| {
                        div()
                            .w(px(col_widths[c]))
                            .flex_none()
                            .px(px(10.))
                            .py(px(6.))
                            .text_xs()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(t.ink())
                            .whitespace_normal()
                            .when(c + 1 < col_count, |cell| {
                                cell.border_r_1().border_color(t.hairline())
                            })
                            .child(headers.get(c).cloned().unwrap_or_default())
                    })),
            )
        })
        .children(rows.iter().enumerate().map(|(row_idx, row)| {
            div()
                .flex()
                .when(row_idx + 1 < rows.len() || truncated_rows, |el| {
                    el.border_b_1().border_color(t.hairline())
                })
                .children((0..col_count).map(|c| {
                    div()
                        .w(px(col_widths[c]))
                        .flex_none()
                        .px(px(10.))
                        .py(px(6.))
                        .text_xs()
                        .text_color(t.ink())
                        .whitespace_normal()
                        .when(c + 1 < col_count, |cell| {
                            cell.border_r_1().border_color(t.hairline())
                        })
                        .child(row.get(c).cloned().unwrap_or_default())
                }))
        }))
        .when(truncated_rows, |col| {
            col.child(
                div()
                    .px(px(10.))
                    .py(px(6.))
                    .text_xs()
                    .text_color(t.muted())
                    .child("…"),
            )
        });
    div()
        .id("preview-table")
        .debug_selector(|| "preview-table".to_owned())
        .w_full()
        .rounded(t.radius_card())
        .bg(t.card())
        .border_1()
        .border_color(t.hairline())
        .overflow_hidden()
        .child(
            ui::scroll_area("preview-table-scroll", &t)
                .horizontal()
                .a11y_label(scroll_label)
                .debug_selector(|| "preview-table-scroll".to_owned())
                .w_full()
                .viewport_style(|s| s.pb(px(14.)))
                .child(table_rows),
        )
}

fn raster_bytes(image: &RenderImage) -> usize {
    image.as_bytes(0).map_or(0, <[u8]>::len)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{TestAppContext, VisualTestContext};

    fn load_preview(cx: &mut VisualTestContext) -> Entity<PreviewPanel> {
        // Keep the test window empty so only explicit render requests drive the
        // scheduler. The existing three-page fixture exercises real rasters.
        let panel = cx.update(|_, cx| {
            let ui = UiContext::new(ui::ThemeOptions::default(), false, cx);
            cx.new(|cx| {
                PreviewPanel::new(
                    LibraryItem {
                        id: "preview-test".into(),
                        title: "Preview test".into(),
                        original_name: "preview-test.pdf".into(),
                        description: String::new(),
                        category: super::super::Category::Document,
                        date: String::new(),
                        time: String::new(),
                        pending: false,
                        preview: None,
                        size_bytes: None,
                        extension: "pdf".into(),
                        media_type: None,
                        delivered_at_ms: 0,
                        delivered_date: String::new(),
                        delivered_time: String::new(),
                        source_session_id: "session".into(),
                        source_title: "Preview test".into(),
                        source_deleted: false,
                        source_unavailable: false,
                        favorite: false,
                        availability: ArtifactAvailability::Available,
                        override_used: false,
                    },
                    1,
                    I18n::embedded("Flowy"),
                    ui,
                    cx,
                )
            })
        });
        panel.update(cx, |panel, cx| {
            panel.set_bytes(
                1,
                Ok(include_bytes!(
                    "../../examples/fixtures/preview/sample.pdf"
                )
                .to_vec()),
                cx,
            );
        });
        cx.run_until_parked();
        cx.read_entity(&panel, |panel, _| assert!(panel.document.is_some()));
        panel
    }

    fn request(
        cx: &mut VisualTestContext,
        panel: &Entity<PreviewPanel>,
        scale: f32,
        budget: usize,
    ) {
        cx.update(|window, cx| {
            panel.update(cx, |panel, cx| {
                panel.request_render(scale, budget, window, cx);
            });
        });
    }

    #[gpui::test]
    fn unavailable_item_invalidates_preview_and_late_host_bytes(
        cx: &mut TestAppContext,
    ) {
        let cx = cx.add_empty_window();
        let panel = load_preview(cx);
        request(cx, &panel, 0.01, preview::CACHE_BYTES);
        cx.run_until_parked();
        panel.update(cx, |panel, cx| {
            assert!(panel.document.is_some());
            let mut missing = panel.item.clone();
            missing.availability = ArtifactAvailability::Missing;
            panel.set_item(missing, cx);
            assert!(panel.document.is_none());
            assert!(panel.cache.is_empty());
            assert_eq!(panel.error, Some("library.availability.missing"));
            panel.set_bytes(
                1,
                Ok(include_bytes!(
                    "../../examples/fixtures/preview/sample.pdf"
                )
                .to_vec()),
                cx,
            );
            assert!(panel.load_task.is_none());
        });
        cx.run_until_parked();
        cx.read_entity(&panel, |panel, _| assert!(panel.document.is_none()));
    }

    #[gpui::test]
    fn newer_host_read_ignores_previous_payload(cx: &mut TestAppContext) {
        let cx = cx.add_empty_window();
        let panel = load_preview(cx);
        panel.update(cx, |panel, cx| {
            panel.request_bytes(2, cx);
            panel.set_bytes(
                1,
                Ok(include_bytes!(
                    "../../examples/fixtures/preview/sample.pdf"
                )
                .to_vec()),
                cx,
            );
            assert!(panel.load_task.is_none());
            panel.set_bytes(
                2,
                Ok(include_bytes!(
                    "../../examples/fixtures/preview/sample.pdf"
                )
                .to_vec()),
                cx,
            );
        });
        cx.run_until_parked();
        cx.read_entity(&panel, |panel, _| {
            assert_eq!(panel.document.as_ref().unwrap().dims.len(), 3);
        });
    }

    #[gpui::test]
    fn current_raster_has_priority_over_prefetch_and_zoom_fallback(
        cx: &mut TestAppContext,
    ) {
        let cx = cx.add_empty_window();
        let panel = load_preview(cx);
        let budget = 800;
        request(cx, &panel, 0.01, budget);
        cx.run_until_parked();
        cx.read_entity(&panel, |panel, _| {
            assert_eq!(
                panel.cache.keys().copied().collect::<Vec<_>>(),
                [(0, 1)]
            );
        });
        request(cx, &panel, 0.01, budget);
        cx.run_until_parked();
        cx.read_entity(&panel, |panel, _| {
            assert!(panel.cache.contains_key(&(1, 1)));
        });

        panel.update(cx, |panel, cx| panel.set_zoom(Some(0.02), cx));
        request(cx, &panel, 0.02, budget);
        cx.read_entity(&panel, |panel, _| {
            // The old current-page fallback plus this output would exceed
            // the budget, so release the fallback before starting the job.
            assert!(panel.cache.is_empty());
            assert!(panel.render_task.is_some());
        });
        cx.run_until_parked();
        request(cx, &panel, 0.02, budget);
        cx.read_entity(&panel, |panel, _| {
            assert!(panel.render_task.is_none());
            assert_eq!(
                panel.cache.keys().copied().collect::<Vec<_>>(),
                [(0, 2)]
            );
            assert!(raster_bytes(&panel.cache[&(0, 2)]) <= budget);
        });
    }

    #[gpui::test]
    fn page_and_zoom_changes_discard_the_in_flight_raster(
        cx: &mut TestAppContext,
    ) {
        let cx = cx.add_empty_window();
        let panel = load_preview(cx);
        let budget = 800;
        cx.update(|window, cx| {
            panel.update(cx, |panel, cx| {
                panel.request_render(0.01, budget, window, cx);
                panel.go(2, cx);
                panel.set_zoom(Some(0.02), cx);
                panel.request_render(0.02, budget, window, cx);
                assert!(panel.render_task.is_some());
                assert_eq!(panel.requested, Some((2, 2)));
            });
        });
        cx.run_until_parked();
        cx.read_entity(&panel, |panel, _| {
            assert!(panel.render_task.is_none());
            assert!(panel.cache.is_empty());
            assert!(panel.error.is_none());
        });
        request(cx, &panel, 0.02, budget);
        cx.run_until_parked();
        cx.read_entity(&panel, |panel, _| {
            assert_eq!(
                panel.cache.keys().copied().collect::<Vec<_>>(),
                [(2, 2)]
            );
        });
    }

    fn open_panel_with_bytes<'a>(
        cx: &'a mut TestAppContext,
        extension: &str,
        bytes: Vec<u8>,
    ) -> (Entity<PreviewPanel>, &'a mut VisualTestContext) {
        let ext = extension.to_owned();
        let (panel, cx) = cx.add_window_view(|_, cx| {
            let ui = UiContext::new(ui::ThemeOptions::default(), false, cx);
            PreviewPanel::new(
                LibraryItem {
                    id: format!("preview-{ext}"),
                    title: format!("sample.{ext}"),
                    original_name: format!("sample.{ext}"),
                    description: String::new(),
                    category: super::super::Category::Document,
                    date: String::new(),
                    time: String::new(),
                    pending: false,
                    preview: None,
                    size_bytes: None,
                    extension: ext.clone(),
                    media_type: None,
                    delivered_at_ms: 0,
                    delivered_date: String::new(),
                    delivered_time: String::new(),
                    source_session_id: "session".into(),
                    source_title: "Preview test".into(),
                    source_deleted: false,
                    source_unavailable: false,
                    favorite: false,
                    availability: ArtifactAvailability::Available,
                    override_used: false,
                },
                1,
                I18n::embedded("Flowy"),
                ui,
                cx,
            )
        });
        panel.update(cx, |panel, cx| {
            panel.set_bytes(1, Ok(bytes), cx);
        });
        for _ in 0..3 {
            cx.run_until_parked();
            cx.update(|window, cx| {
                window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
            });
        }
        cx.run_until_parked();
        (panel, cx)
    }

    #[gpui::test]
    fn markdown_preview_renders_without_pagination_footer(
        cx: &mut TestAppContext,
    ) {
        let (panel, cx) = open_panel_with_bytes(
            cx,
            "md",
            b"# Title\n\n- [x] Done\n\n~~old~~".to_vec(),
        );
        cx.read_entity(&panel, |panel, _| {
            let doc = panel.document.as_ref().unwrap();
            assert!(!doc.is_paginated());
            assert!(doc.markdown_source().is_some());
            assert!(panel.render_task.is_none());
            assert!(panel.cache.is_empty());
        });
        assert!(cx.debug_bounds("preview-markdown").is_some());
        assert!(cx.debug_bounds("preview-zoom-in").is_none());
    }

    #[gpui::test]
    fn csv_and_tsv_preview_render_table_without_pagination_footer(
        cx: &mut TestAppContext,
    ) {
        {
            let (panel, cx) = open_panel_with_bytes(
                cx,
                "csv",
                "\u{feff}name,note\r\n\"Alice, B.\",\"line1\n\"\"ok\"\"\"\r\n中文,42\r\n"
                    .as_bytes()
                    .to_vec(),
            );
            cx.read_entity(&panel, |panel, _| {
                let doc = panel.document.as_ref().unwrap();
                assert!(!doc.is_paginated());
                let table = doc.table_data().unwrap();
                assert_eq!(table.headers, ["name", "note"]);
                assert_eq!(table.rows.len(), 2);
                assert!(!table.truncated_rows);
            });
            let table_bounds = cx
                .debug_bounds("preview-table")
                .expect("preview-table bounds");
            let scroll_bounds = cx
                .debug_bounds("preview-table-scroll")
                .expect("preview-table-scroll bounds");
            assert!(
                table_bounds.size.height >= gpui::px(50.),
                "horizontal table ScrollArea must preserve height; got {:?}",
                table_bounds.size
            );
            assert!(
                scroll_bounds.size.height >= gpui::px(40.),
                "preview-table-scroll must preserve non-collapsed height; got {:?}",
                scroll_bounds.size
            );
            assert!(cx.debug_bounds("preview-zoom-in").is_none());
        }
        let (panel, cx) =
            open_panel_with_bytes(cx, "tsv", b"a\tb\n1\t2\n".to_vec());
        cx.read_entity(&panel, |panel, _| {
            let doc = panel.document.as_ref().unwrap();
            let table = doc.table_data().unwrap();
            assert_eq!(table.headers, ["a", "b"]);
            assert_eq!(table.rows, vec![vec!["1", "2"]]);
        });
        assert!(cx.debug_bounds("preview-table").is_some());
    }

    #[gpui::test]
    fn code_json_and_error_guards_render_cleanly(cx: &mut TestAppContext) {
        {
            let (panel, cx) =
                open_panel_with_bytes(cx, "json", b"{\"hello\":true}".to_vec());
            cx.read_entity(&panel, |panel, _| {
                let doc = panel.document.as_ref().unwrap();
                assert!(!doc.is_paginated());
                assert!(doc.code_text().unwrap().contains('\n'));
            });
            assert!(cx.debug_bounds("preview-code").is_some());
            assert!(cx.debug_bounds("preview-zoom-in").is_none());
        }
        {
            let (panel, cx) =
                open_panel_with_bytes(cx, "txt", b"bad\0binary".to_vec());
            cx.read_entity(&panel, |panel, _| {
                assert!(panel.document.is_none());
                assert_eq!(panel.error, Some("library.error.unsupported"));
            });
        }
        let (panel, cx) =
            open_panel_with_bytes(cx, "rs", vec![b'x'; 1024 * 1024 + 1]);
        cx.read_entity(&panel, |panel, _| {
            assert!(panel.document.is_none());
            assert_eq!(panel.error, Some("library.error.large"));
        });
    }

    #[gpui::test]
    fn preview_modal_shell_centers_and_recomputes_stage_on_resize(
        cx: &mut TestAppContext,
    ) {
        let (panel, cx) = open_panel_with_bytes(
            cx,
            "pdf",
            include_bytes!("../../examples/fixtures/preview/sample.pdf")
                .to_vec(),
        );
        let settle = |cx: &mut VisualTestContext| {
            for _ in 0..80 {
                cx.executor()
                    .advance_clock(std::time::Duration::from_millis(32));
                let callbacks = cx.update(Window::simulate_next_frame);
                cx.run_until_parked();
                cx.update(|window, cx| window.draw(cx).clear(cx));
                if callbacks == 0 {
                    break;
                }
            }
            cx.update(|window, cx| window.draw(cx).clear(cx));
        };

        cx.simulate_resize(gpui::size(px(1200.), px(800.)));
        settle(cx);
        let large_bounds = cx
            .debug_bounds("library-preview-dialog")
            .expect("library-preview-dialog bounds at 1200x800");
        assert!(
            large_bounds.size.width <= px(960.),
            "unexpected wide bounds: {large_bounds:?}"
        );
        assert!(
            large_bounds.left() >= ui::MODAL_VIEWPORT_INSET - px(0.5),
            "wide left inset violated: {large_bounds:?}"
        );
        assert!(
            px(1200.) - large_bounds.right()
                >= ui::MODAL_VIEWPORT_INSET - px(0.5),
            "wide right inset violated: {large_bounds:?}"
        );
        assert!(
            (large_bounds.left() - (px(1200.) - large_bounds.right())).abs()
                <= px(2.),
            "wide dialog not centered: {large_bounds:?}"
        );
        let large_stage = cx
            .read_entity(&panel, |panel, _| panel.stage_size)
            .expect("measured stage_size at 1200x800");
        let large_zoom =
            cx.read_entity(&panel, |panel, _| panel.effective_zoom);

        cx.simulate_resize(gpui::size(px(640.), px(520.)));
        settle(cx);
        let compact_bounds = cx
            .debug_bounds("library-preview-dialog")
            .expect("library-preview-dialog bounds at 640x520");
        assert!(
            compact_bounds.left() >= ui::MODAL_VIEWPORT_INSET - px(0.5),
            "compact left inset violated: {compact_bounds:?}"
        );
        assert!(
            px(640.) - compact_bounds.right()
                >= ui::MODAL_VIEWPORT_INSET - px(0.5),
            "compact right inset violated: {compact_bounds:?}"
        );
        assert!(
            compact_bounds.top() >= ui::MODAL_VIEWPORT_INSET - px(0.5),
            "compact top inset violated: {compact_bounds:?}"
        );
        assert!(
            px(520.) - compact_bounds.bottom()
                >= ui::MODAL_VIEWPORT_INSET - px(0.5),
            "compact bottom inset violated: {compact_bounds:?}"
        );
        let compact_stage = cx
            .read_entity(&panel, |panel, _| panel.stage_size)
            .expect("measured stage_size at 640x520");
        assert!(compact_stage.0 < large_stage.0);
        assert!(compact_stage.1 < large_stage.1);
        assert!(
            cx.read_entity(&panel, |panel, _| panel.effective_zoom)
                < large_zoom
        );
    }

    #[gpui::test]
    fn fit_mode_skips_premature_frame_one_render_and_fits_without_overflow_scrollbars(
        cx: &mut TestAppContext,
    ) {
        let (panel, cx) = cx.add_window_view(|_, cx| {
            let ui = UiContext::new(ui::ThemeOptions::default(), false, cx);
            PreviewPanel::new(
                LibraryItem {
                    id: "preview-fit-test".into(),
                    title: "sample.pdf".into(),
                    original_name: "sample.pdf".into(),
                    description: String::new(),
                    category: super::super::Category::Document,
                    date: String::new(),
                    time: String::new(),
                    pending: false,
                    preview: None,
                    size_bytes: None,
                    extension: "pdf".into(),
                    media_type: None,
                    delivered_at_ms: 0,
                    delivered_date: String::new(),
                    delivered_time: String::new(),
                    source_session_id: "session".into(),
                    source_title: "Preview test".into(),
                    source_deleted: false,
                    source_unavailable: false,
                    favorite: false,
                    availability: ArtifactAvailability::Available,
                    override_used: false,
                },
                1,
                I18n::embedded("Flowy"),
                ui,
                cx,
            )
        });
        cx.simulate_resize(gpui::size(px(1100.), px(760.)));
        panel.update(cx, |panel, cx| {
            panel.set_bytes(
                1,
                Ok(include_bytes!(
                    "../../examples/fixtures/preview/sample.pdf"
                )
                .to_vec()),
                cx,
            );
        });
        // Wait for document load, then reset `stage_size` / render state to
        // exercise the exact frame-1 condition where `dims == Some(...)`,
        // `zoom == None`, and `stage_size == None` before `PrepaintBounds` runs.
        cx.run_until_parked();
        panel.update(cx, |panel, _| {
            panel.stage_size = None;
            panel.zoom = None;
            panel.requested = None;
            panel.render_task = None;
            panel.cache.clear();
        });
        cx.read_entity(&panel, |panel, _| {
            assert!(panel.document.is_some());
            assert!(panel.stage_size.is_none());
            assert!(panel.requested.is_none());
            assert!(panel.render_task.is_none());
        });

        // Frame 1: must NOT fire a premature fallback-sized raster request,
        // while `PrepaintBounds` measures the real inner stage dimensions.
        cx.update(|window, cx| window.draw(cx).clear(cx));
        cx.read_entity(&panel, |panel, _| {
            assert!(
                panel.requested.is_none(),
                "frame 1 must skip premature Fit render before stage_size is measured"
            );
            assert!(
                panel.render_task.is_none(),
                "frame 1 must not spawn a wasted fallback raster task"
            );
            assert!(
                panel.stage_size.is_some(),
                "PrepaintBounds must measure real inner stage size during frame 1"
            );
        });

        // Frame 2+: now that `stage_size` is known, render runs once and the
        // Fit canvas fits cleanly inside the inner scroll viewport with zero
        // overflow scrollbar delta.
        for _ in 0..80 {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(32));
            let callbacks = cx.update(Window::simulate_next_frame);
            cx.run_until_parked();
            cx.update(|window, cx| window.draw(cx).clear(cx));
            if callbacks == 0 {
                break;
            }
        }
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));

        cx.read_entity(&panel, |panel, _| {
            assert!(panel.requested.is_some());
            assert!(!panel.cache.is_empty());
            let max_offset = panel.scroll.max_offset();
            assert!(
                max_offset.x <= px(0.5) && max_offset.y <= px(0.5),
                "Fit mode must not produce overflow scrollbars; got max_offset={max_offset:?}"
            );
        });
        let inner = cx
            .debug_bounds("preview-stage-inner")
            .expect("preview-stage-inner bounds");
        let canvas = cx
            .debug_bounds("preview-fit-canvas")
            .expect("preview-fit-canvas bounds");
        assert!(
            canvas.size.width <= inner.size.width + px(0.5)
                && canvas.size.height <= inner.size.height + px(0.5),
            "Fit canvas {canvas:?} must fit cleanly inside inner viewport {inner:?}"
        );
    }
}
