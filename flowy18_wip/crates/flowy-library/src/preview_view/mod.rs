//! Lightbox modal preview panel state, background decode scheduling, and page/zoom controls.

mod render;
mod table;
#[cfg(test)]
mod tests;

pub use table::render_table_preview;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use flowy_i18n::I18n;
use flowy_ui::UiContext;
use gpui::{
    Context, Entity, EventEmitter, Focusable, RenderImage, Task, Window,
    prelude::*, px,
};

use crate::{ArtifactAvailability, LibraryItem, preview};
use table::raster_bytes;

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
            let unavailable_error = match item.availability {
                ArtifactAvailability::Available => None,
                ArtifactAvailability::Missing => {
                    Some("library.availability.missing")
                }
                ArtifactAvailability::Corrupt => {
                    Some("library.availability.corrupt")
                }
            };
            if let Some(error_key) = unavailable_error {
                self.generation = self.generation.wrapping_add(1);
                self.request_id = self.request_id.wrapping_add(1);
                self.load_task = None;
                self.render_task = None;
                self.document = None;
                self.requested = None;
                self.pending_drops
                    .extend(std::mem::take(&mut self.cache).into_values());
                self.error = Some(error_key);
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
}
