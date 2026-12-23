mod content;
mod opus_shelf;
mod overlays;
#[cfg(test)]
mod tests;
mod toolbar;

use crate::model::{Category, LibraryItem, LibraryModel};
use crate::preview_view::{PreviewEvent, PreviewPanel};
use flowy_core::file_kind::{self, FileKind};
use flowy_creation::OpusLibraryEntry;
use flowy_i18n::I18n;
use flowy_ui::{self as theme, UiContext};
use gpui::{
    Context, Entity, FocusHandle, IntoElement, ParentElement, Render,
    SharedString, Subscription, Window, div, prelude::*,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LibraryEvent {
    PreviewRequested(String),
    ReadPreviewRequested {
        artifact_id: String,
        request_id: u64,
    },
    SaveAsRequested(String),
    OpenWithDefaultRequested(String),
    LocateSourceRequested {
        session_id: String,
        artifact_id: String,
    },
    SendToComposerRequested(String),
    SetFavoriteRequested {
        artifact_id: String,
        favorite: bool,
    },
    StartConversationRequested,
    ClearFiltersRequested,
    /// Re-run the host catalogue load after a failed first load or refresh.
    RetryLoadRequested,
    /// Open the project session bound to this opus.
    ContinueOpusRequested(String),
    /// Open this opus in the creation studio.
    ProduceOpusRequested(String),
    /// Ask the host to confirm removing this opus from the library shelf.
    DeleteOpusRequested(String),
    /// Copy this document into a new opus folder. The deliverable stays.
    AdoptAsOpusRequested(String),
}

impl gpui::EventEmitter<LibraryEvent> for LibraryPanel {}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Popup {
    Sort,
    Item { id: String, anchor_id: SharedString },
}

/// Resolves a library item to its canonical [`FileKind`] artwork (returning
/// `None` for non-file categories such as websites and apps).
fn file_kind_for_library_item(item: &LibraryItem) -> Option<FileKind> {
    let titled = file_kind::from_path(item.title.as_str());
    let extension = item.extension.trim_start_matches('.').to_ascii_lowercase();
    let extended = if extension.is_empty() {
        None
    } else {
        file_kind::from_path(&format!("file.{extension}"))
    };
    if let Some(kind) = titled.or(extended) {
        return Some(kind);
    }
    match item.category {
        Category::Document => Some(FileKind::Document),
        Category::Table => Some(FileKind::Spreadsheet),
        Category::Image => Some(FileKind::Image),
        Category::Slides => Some(FileKind::Presentation),
        Category::Video => Some(FileKind::Video),
        Category::Audio => Some(FileKind::Audio),
        Category::Other => Some(FileKind::Archive),
        Category::All
        | Category::Website
        | Category::Game
        | Category::MobileApp => None,
    }
}

pub fn artifact_file_icon(item: &LibraryItem) -> Option<gpui::Img> {
    file_kind_for_library_item(item).map(crate::file_kind_icon)
}

const LIST_ROW_HEIGHT: f32 = 64.0;

/// A resource library whose contents are supplied by its host.
pub struct LibraryPanel {
    pub model: LibraryModel,
    ui: UiContext,
    i18n: I18n,
    query: Option<Entity<gpui_kit::base::input::InputState>>,
    popup: Option<Popup>,
    preview: Option<String>,
    preview_view: Option<Entity<PreviewPanel>>,
    preview_subscription: Option<Subscription>,
    preview_observer: Option<Subscription>,
    return_focus: Option<FocusHandle>,
    status: Option<&'static str>,
    loading: bool,
    internal_previews: bool,
    host_top_bar: bool,
    preview_request_id: u64,
    focus: FocusHandle,
    scroll: gpui::ScrollHandle,
    category_focus: Vec<FocusHandle>,
    item_focus: std::collections::HashMap<String, FocusHandle>,
    /// Artifacts whose favorite change was sent to the host and is not yet
    /// confirmed. Cleared when the host reloads items or reports a status.
    favorite_pending: std::collections::HashSet<String>,
    subscriptions: Vec<Subscription>,
    opuses: Vec<OpusLibraryEntry>,
    show_opuses: bool,
}

impl std::fmt::Debug for LibraryPanel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LibraryPanel")
            .field("model", &self.model)
            .field("popup", &self.popup)
            .field("preview", &self.preview)
            .finish_non_exhaustive()
    }
}

impl LibraryPanel {
    pub fn new(
        items: Vec<LibraryItem>,
        i18n: I18n,
        ui: UiContext,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        // `gpui_kit`'s `InputState` is created from a window, so the search
        // field is built on the first render (`ensure_query`) instead of here;
        // hosts construct the panel from windowless boot paths.
        let subscriptions = vec![
            cx.observe(&ui.theme, |_, _, cx| cx.notify()),
            cx.observe(&ui.overlays, |_, _, cx| cx.notify()),
            cx.subscribe(
                &ui.overlays,
                |panel, _, event: &theme::OverlayEvent, cx| {
                    let theme::OverlayEvent::CloseRequested { scope, .. } =
                        event;
                    if scope.starts_with("library-") {
                        if scope.as_ref() == "library-preview" {
                            panel.preview = None;
                        } else {
                            panel.popup = None;
                            panel.ui.overlays.update(
                                cx,
                                theme::OverlayHost::clear_point_anchors,
                            );
                        }
                        cx.notify();
                    }
                },
            ),
        ];
        let item_focus = items
            .iter()
            .map(|item| (item.id.clone(), cx.focus_handle()))
            .collect();
        Self {
            model: LibraryModel::new(items),
            ui,
            i18n,
            query: None,
            popup: None,
            preview: None,
            preview_view: None,
            preview_subscription: None,
            preview_observer: None,
            return_focus: None,
            status: None,
            loading: false,
            internal_previews: false,
            host_top_bar: false,
            preview_request_id: 0,
            focus: cx.focus_handle(),
            scroll: gpui::ScrollHandle::new(),
            category_focus: Category::ALL
                .iter()
                .map(|_| cx.focus_handle())
                .collect(),
            item_focus,
            favorite_pending: std::collections::HashSet::new(),
            subscriptions,
            opuses: Vec::new(),
            show_opuses: false,
        }
    }

    /// Builds the search input on the first render, where a window is
    /// available, and notifies on its events from then on.
    fn ensure_query(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Entity<gpui_kit::base::input::InputState> {
        if let Some(query) = &self.query {
            return query.clone();
        }
        let query =
            cx.new(|cx| gpui_kit::base::input::InputState::new(window, cx));
        self.subscriptions.push(cx.subscribe(
            &query,
            |_, _, _: &gpui_kit::base::input::InputEvent, cx| cx.notify(),
        ));
        self.query = Some(query.clone());
        query
    }

    /// The search input, created by [`Self::ensure_query`] on the first render.
    fn query_state(&self) -> Option<Entity<gpui_kit::base::input::InputState>> {
        self.query.clone()
    }

    pub fn set_i18n(&mut self, i18n: I18n, cx: &mut Context<'_, Self>) {
        if let Some(view) = &self.preview_view {
            view.update(cx, |view, cx| view.set_i18n(i18n.clone(), cx));
        }
        self.i18n = i18n;
        cx.notify();
    }

    pub fn set_items(
        &mut self,
        items: Vec<LibraryItem>,
        cx: &mut Context<'_, Self>,
    ) {
        self.item_focus
            .retain(|id, _| items.iter().any(|item| &item.id == id));
        for item in &items {
            self.item_focus
                .entry(item.id.clone())
                .or_insert_with(|| cx.focus_handle());
        }
        self.model.items = items;
        self.favorite_pending.clear();
        if let Some(Popup::Item { id, .. }) = &self.popup
            && !self.model.items.iter().any(|item| &item.id == id)
        {
            self.popup = None;
            self.ui
                .overlays
                .update(cx, theme::OverlayHost::clear_point_anchors);
        }
        self.loading = false;
        cx.notify();
    }

    /// Read-only slice of all host-loaded library deliverables for global search.
    #[must_use]
    pub fn items(&self) -> &[LibraryItem] {
        &self.model.items
    }

    pub fn set_loading(&mut self, loading: bool, cx: &mut Context<'_, Self>) {
        self.loading = loading;
        cx.notify();
    }

    /// Isolated examples may host the shared preview themselves. Production
    /// keeps this off and routes `PreviewRequested` to the application dialog.
    pub const fn use_internal_previews(&mut self) {
        self.internal_previews = true;
    }

    /// Lets an outer shell (`FlowyApp`) host the 44px top bar alongside global
    /// navigation and status triggers while standalone demos keep their own.
    pub const fn set_host_top_bar(&mut self, owned: bool) {
        self.host_top_bar = owned;
    }

    pub fn item_focus_handle(&self, id: &str) -> Option<FocusHandle> {
        self.item_focus.get(id).cloned()
    }

    pub fn artifact_focus(&self, id: &str) -> Option<FocusHandle> {
        self.item_focus_handle(id)
    }

    /// Complete an asynchronous host read. The request token prevents bytes
    /// from an earlier artifact or retry replacing the current preview.
    pub fn set_preview_bytes(
        &mut self,
        artifact_id: &str,
        request_id: u64,
        result: Result<Vec<u8>, &'static str>,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(preview) = self.preview_view.as_ref() else {
            return;
        };
        if self.preview.as_deref() != Some(artifact_id) {
            return;
        }
        preview.update(cx, |preview, cx| {
            preview.set_bytes(request_id, result, cx);
        });
    }

    pub fn set_status(
        &mut self,
        status: Option<&'static str>,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(view) = &self.preview_view {
            view.update(cx, |view, cx| view.set_status(status, cx));
        }
        self.status = status;
        // A reported status means the host finished (or failed) the request.
        self.favorite_pending.clear();
        cx.notify();
    }

    pub fn preview_item(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        self.close_popup(cx);
        if !self.internal_previews {
            cx.emit(LibraryEvent::PreviewRequested(id.to_owned()));
            return;
        }
        let Some(item) =
            self.model.items.iter().find(|item| item.id == id).cloned()
        else {
            return;
        };
        if let Some(old) = self.preview_view.take() {
            old.update(cx, |view, cx| view.release(window, cx));
        }
        self.return_focus = self
            .item_focus
            .get(id)
            .cloned()
            .or_else(|| window.focused(cx));
        if let Some(focus) = self.return_focus.as_ref() {
            self.ui.overlays.update(cx, |host, _| {
                host.set_modal_restore_focus(focus);
            });
        }
        self.preview_request_id = self.preview_request_id.wrapping_add(1);
        let request_id = self.preview_request_id;
        let view = cx.new(|cx| {
            PreviewPanel::new(
                item,
                request_id,
                self.i18n.clone(),
                self.ui.clone(),
                cx,
            )
        });
        self.preview_observer =
            Some(cx.observe_in(&view, window, |_, _, window, cx| {
                window.refresh();
                cx.notify();
            }));
        self.preview_subscription =
            Some(cx.subscribe(&view, |panel, _, event: &PreviewEvent, cx| {
                match event {
                    PreviewEvent::Close => panel.preview = None,
                    PreviewEvent::ReadRequested {
                        artifact_id,
                        request_id,
                    } => {
                        cx.emit(LibraryEvent::ReadPreviewRequested {
                            artifact_id: artifact_id.clone(),
                            request_id: *request_id,
                        });
                    }
                    PreviewEvent::Retry => {
                        panel.preview_request_id =
                            panel.preview_request_id.wrapping_add(1);
                        let request_id = panel.preview_request_id;
                        if let Some(preview) = panel.preview_view.as_ref() {
                            preview.update(cx, |preview, cx| {
                                preview.request_bytes(request_id, cx);
                            });
                        }
                    }
                    PreviewEvent::SaveAs(artifact_id) => {
                        cx.emit(LibraryEvent::SaveAsRequested(
                            artifact_id.clone(),
                        ));
                    }
                    PreviewEvent::LocateSource {
                        session_id,
                        artifact_id,
                    } => {
                        cx.emit(LibraryEvent::LocateSourceRequested {
                            session_id: session_id.clone(),
                            artifact_id: artifact_id.clone(),
                        });
                    }
                    PreviewEvent::OpenDefault => {
                        if let Some(id) = &panel.preview {
                            cx.emit(LibraryEvent::OpenWithDefaultRequested(
                                id.clone(),
                            ));
                        }
                    }
                    PreviewEvent::SendToComposer => {
                        if let Some(id) = panel.preview.take() {
                            cx.emit(LibraryEvent::SendToComposerRequested(id));
                        }
                    }
                }
                cx.notify();
            }));
        self.preview_view = Some(view);
        self.preview = Some(id.to_owned());
        if let Some(view) = self.preview_view.as_ref() {
            view.update(cx, |preview, cx| {
                preview.request_bytes(request_id, cx);
            });
        }
        cx.notify();
    }

    pub fn close_popup(&mut self, cx: &mut Context<'_, Self>) {
        if self.popup.take().is_some() {
            self.ui
                .overlays
                .update(cx, theme::OverlayHost::clear_point_anchors);
            cx.notify();
        }
    }

    pub fn modal_scope(&self) -> Option<SharedString> {
        self.preview.as_ref().map(|_| "library-preview".into())
    }

    pub fn popup_scope(&self) -> Option<SharedString> {
        self.popup.as_ref().map(|popup| match popup {
            Popup::Sort => "library-sort-menu".into(),
            Popup::Item { .. } => "library-item-menu".into(),
        })
    }

    fn open_item_menu_anchored(
        &mut self,
        id: String,
        anchor_id: SharedString,
        cx: &mut Context<'_, Self>,
    ) {
        self.ui
            .overlays
            .update(cx, theme::OverlayHost::clear_point_anchors);
        let popup = Popup::Item { id, anchor_id };
        self.popup = if self.popup.as_ref() == Some(&popup) {
            None
        } else {
            Some(popup)
        };
        cx.notify();
    }

    fn open_item_menu_at(
        &mut self,
        id: String,
        position: gpui::Point<gpui::Pixels>,
        cx: &mut Context<'_, Self>,
    ) {
        let anchor_id = SharedString::from(format!("library-point-{id}"));
        self.ui.overlays.update(cx, |host, cx| {
            host.set_point_anchor(anchor_id.clone(), position, cx);
        });
        self.popup = Some(Popup::Item { id, anchor_id });
        cx.notify();
    }

    /// Standalone example hosts call this before drawing the panel. App hosts
    /// merge these scopes into their existing root overlay lifecycle instead.
    pub fn sync_overlays(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let modal = self.modal_scope();
        let popup = self.popup_scope();
        self.ui.overlays.update(cx, |host, cx| {
            host.begin_frame(window);
            host.set_fallback_focus(&self.focus);
            host.set_modal_with_restore(
                modal,
                self.return_focus.as_ref(),
                window,
                cx,
            );
            host.set_popup(popup, window, cx);
        });
    }

    fn t(&self, key: &str) -> String {
        self.i18n.t(key)
    }

    fn theme(&self, cx: &Context<'_, Self>) -> theme::ResolvedTheme {
        self.ui.theme.read(cx).resolved()
    }
}

impl Render for LibraryPanel {
    fn render(
        &mut self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        if self.preview.is_none()
            && let Some(view) = self.preview_view.take()
        {
            view.update(cx, |view, cx| view.release(window, cx));
            self.preview_subscription = None;
            self.preview_observer = None;
            // `OverlayHost` is the sole owner of focus restoration on modal
            // close (`set_modal_with_restore` / `set_modal_restore_focus`); do
            // not synchronously call `focus.focus(...)` here and race with
            // `restore_after_paint`.
            self.return_focus = None;
        }
        let _ = self.ensure_query(window, cx);
        let t = self.theme(cx);
        let mut root = div()
            .id("library")
            .track_focus(&self.focus)
            .relative()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .bg(t.canvas())
            .text_color(t.library_ink())
            .flex()
            .flex_col()
            .child(self.toolbar(cx))
            // With no items the content area owns the error and its retry;
            // with items kept, a failed refresh is a non-blocking banner.
            .when_some(
                self.status.filter(|_| !self.model.items.is_empty()),
                |root, key| root.child(self.status_banner(key, cx)),
            )
            .child(
                theme::scroll_area("library-scroll", &t)
                    .track_scroll(&self.scroll)
                    .a11y_label(self.t("a11y.scroll_library_list"))
                    .flex_1()
                    .min_h_0()
                    .child(
                        theme::PageColumn::new()
                            .children(self.opus_shelf(cx))
                            .child(self.filters(cx))
                            .child(
                                self.result_summary(cx).unwrap_or_else(|| {
                                    gpui::Empty.into_any_element()
                                }),
                            )
                            .child(self.content(cx)),
                    ),
            );
        if self.preview.is_none()
            && let Some(popup) = self.popup(window, cx)
        {
            root = root.child(popup);
        }
        if let Some(preview) = self.preview_layer() {
            root = root.child(preview);
        }
        root
    }
}
