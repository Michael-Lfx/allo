//! Anchored sort/item popups and modal file preview overlay layer.

use super::{LibraryEvent, LibraryPanel, Popup};
use crate::model::{ArtifactAvailability, LibrarySort};
use flowy_ui as theme;
use gpui::{
    Context, IntoElement, ParentElement, SharedString, Window, div, prelude::*,
    px,
};

impl LibraryPanel {
    fn action_menu_row(
        id: &'static str,
        label: String,
        icon: impl IntoElement,
        theme: theme::ResolvedTheme,
        on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
    ) -> impl IntoElement {
        theme::menu_item_with_icon(id, label, icon, false, &theme, on_click)
            .debug_selector(move || id.to_owned())
            .h(px(36.))
            .max_h(px(36.))
            .px(px(11.))
            .border_0()
            .rounded(theme.radius_control())
            .overflow_hidden()
            .flex()
            .items_center()
            .gap(px(12.))
            .text_size(theme.body_size())
            .line_height(px(20.))
            .font_weight(gpui::FontWeight::NORMAL)
            .text_color(theme.ink())
            .bg(theme.card())
            .hover(move |style| style.bg(theme.hover_bg()))
    }

    fn sort_menu_row(
        selector: &'static str,
        id: impl Into<gpui::ElementId>,
        label: String,
        mark: impl IntoElement,
        theme: theme::ResolvedTheme,
        on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
    ) -> impl IntoElement {
        let metrics = theme.control_metrics();
        let hover = theme.hover_bg();
        theme::menu_item_with_icon(id, label, mark, false, &theme, on_click)
            .debug_selector(move || selector.to_owned())
            .h(px(32.))
            .max_h(px(32.))
            .px(px(8.))
            .border_0()
            .rounded(theme.radius_control())
            .overflow_hidden()
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(metrics.size)
            .line_height(metrics.line_height)
            .font_weight(gpui::FontWeight::NORMAL)
            .text_color(theme.tab_selected())
            .hover(move |style| style.bg(hover))
    }

    pub(super) fn popup(
        &self,
        window: &Window,
        cx: &Context<'_, Self>,
    ) -> Option<gpui::AnyElement> {
        if self.preview.is_some() {
            return None;
        }
        let popup = self.popup.as_ref()?;
        let t = self.theme(cx);
        let metrics = t.control_metrics();
        let mut menu = theme::menu(
            "library-menu",
            self.t("library.more"),
            &t,
            &self.ui,
            cx,
        )
        .p(px(4.))
        .text_size(metrics.size)
        .line_height(metrics.line_height)
        .font_weight(gpui::FontWeight::NORMAL);
        let (scope, anchor) = match popup {
            Popup::Sort => {
                for sort in [
                    LibrarySort::Newest,
                    LibrarySort::Oldest,
                    LibrarySort::Name,
                ] {
                    let label = self.t(sort.key());
                    let check = div()
                        .size(px(16.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(sort == self.model.sort, |mark| {
                            mark.child(theme::icons::check().size(px(14.)))
                        });
                    menu = menu.child(Self::sort_menu_row(
                        match sort {
                            LibrarySort::Newest => "library-sort-newest",
                            LibrarySort::Oldest => "library-sort-oldest",
                            LibrarySort::Name => "library-sort-name",
                        },
                        SharedString::from(format!(
                            "library-sort-{}",
                            sort.key()
                        )),
                        label,
                        check,
                        t,
                        cx.listener(move |panel, _, _, cx| {
                            panel.model.sort = sort;
                            panel.popup = None;
                            cx.notify();
                        }),
                    ));
                }
                ("library-sort-menu", SharedString::from("library-sort"))
            }
            Popup::Item { id, anchor_id } => {
                let favorite_label = if self.model.is_favorite(id) {
                    self.t("library.favorite.remove")
                } else {
                    self.t("library.favorite.add")
                };
                let item =
                    self.model.items.iter().find(|item| &item.id == id)?;
                menu = menu.w(px(220.)).rounded(t.radius_card());
                let is_available =
                    item.availability == ArtifactAvailability::Available;
                let can_locate = !item.source_deleted
                    && !item.source_unavailable
                    && !item.source_session_id.is_empty();
                let save_id = id.clone();
                let send_id = id.clone();
                let open_id = id.clone();
                let favorite_id = id.clone();
                let next_favorite = !item.favorite;
                if self.show_opuses && item.can_adopt_as_opus() {
                    let adopt_id = id.clone();
                    menu = menu.child(Self::action_menu_row(
                        "library-menu-adopt-opus",
                        self.t("library.opus.adopt"),
                        theme::icons::book().size(px(16.)),
                        t,
                        cx.listener(move |panel, _, _, cx| {
                            cx.emit(LibraryEvent::AdoptAsOpusRequested(
                                adopt_id.clone(),
                            ));
                            panel.popup = None;
                            cx.notify();
                        }),
                    ));
                }
                if is_available {
                    menu = menu.child(Self::action_menu_row(
                        "library-menu-send-to-composer",
                        self.t("library.send_to_composer"),
                        theme::icons::square_pen().size(px(16.)),
                        t,
                        cx.listener(move |panel, _, _, cx| {
                            cx.emit(LibraryEvent::SendToComposerRequested(
                                send_id.clone(),
                            ));
                            panel.popup = None;
                            cx.notify();
                        }),
                    ));
                    menu = menu.child(Self::action_menu_row(
                        "library-menu-save-as",
                        self.t("library.save_as"),
                        theme::icons::download().size(px(16.)),
                        t,
                        cx.listener(move |panel, _, _, cx| {
                            cx.emit(LibraryEvent::SaveAsRequested(
                                save_id.clone(),
                            ));
                            panel.popup = None;
                            cx.notify();
                        }),
                    ));
                }
                if item.default_open_supported() {
                    menu = menu.child(Self::action_menu_row(
                        "library-menu-open-default",
                        self.t("library.open_default"),
                        theme::icons::external_link().size(px(16.)),
                        t,
                        cx.listener(move |panel, _, _, cx| {
                            cx.emit(LibraryEvent::OpenWithDefaultRequested(
                                open_id.clone(),
                            ));
                            panel.popup = None;
                            cx.notify();
                        }),
                    ));
                }
                if can_locate {
                    let session_id = item.source_session_id.clone();
                    let artifact_id = id.clone();
                    menu = menu.child(Self::action_menu_row(
                        "library-menu-locate-source",
                        self.t("library.locate_task"),
                        theme::icons::arrow_up_right().size(px(16.)),
                        t,
                        cx.listener(move |panel, _, _, cx| {
                            cx.emit(LibraryEvent::LocateSourceRequested {
                                session_id: session_id.clone(),
                                artifact_id: artifact_id.clone(),
                            });
                            panel.popup = None;
                            cx.notify();
                        }),
                    ));
                }
                menu = menu.child(Self::action_menu_row(
                    "library-menu-favorite",
                    favorite_label,
                    theme::icons::star().size(px(16.)),
                    t,
                    cx.listener(move |panel, _, _, cx| {
                        // Ignore repeat clicks while the host is still working.
                        if panel.favorite_pending.insert(favorite_id.clone()) {
                            cx.emit(LibraryEvent::SetFavoriteRequested {
                                artifact_id: favorite_id.clone(),
                                favorite: next_favorite,
                            });
                        }
                        panel.popup = None;
                        cx.notify();
                    }),
                ));
                ("library-item-menu", anchor_id.clone())
            }
        };
        Some(theme::popover(
            scope,
            anchor,
            menu,
            &self.ui,
            window,
            cx,
            self.i18n.locale().is_rtl(),
        ))
    }

    pub(super) fn preview_layer(&self) -> Option<gpui::AnyElement> {
        self.preview.as_ref()?;
        let view = self.preview_view.as_ref()?;
        Some(
            div()
                .id("library-preview-layer-host")
                .occlude()
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .child(view.clone())
                .into_any_element(),
        )
    }
}
