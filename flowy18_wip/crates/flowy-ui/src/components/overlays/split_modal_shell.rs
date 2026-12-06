//! Split-pane centered modal shell (`SplitModalShell`) with fixed left
//! navigation rail and stable right content pane.

use gpui::{
    AnyElement, App, ElementId, IntoElement, ParentElement, Pixels,
    SharedString, Window, div, prelude::*, px,
};

use super::modal_shell::{
    animate_modal_layer, dialog, render_modal_footer, render_modal_header,
};
use super::{
    ModalCloseHandler, ModalSize, SPLIT_MODAL_DEFAULT_HEIGHT,
    SPLIT_MODAL_RAIL_WIDTH,
};
use crate::{ResolvedTheme, UiContext};

/// Split-pane centered modal shell for Settings, Skills, and multi-tab dialogs.
///
/// Pairs a fixed `224px` auto-rounded left navigation rail and 1px
/// [`crate::v_divider`] with a stable right content pane so switching tabs
/// never jumps outer shell geometry.
#[must_use]
pub struct SplitModalShell {
    layer_id: ElementId,
    panel_id: ElementId,
    label: SharedString,
    size: ModalSize,
    max_width: Option<Pixels>,
    height: Pixels,
    rail_width: Pixels,
    rail_header: Option<AnyElement>,
    rail_nav: Option<AnyElement>,
    rail_footer: Option<AnyElement>,
    rail_scroll_a11y_label: Option<SharedString>,
    title: Option<SharedString>,
    header: Option<AnyElement>,
    header_actions: Option<AnyElement>,
    close: Option<(SharedString, ModalCloseHandler)>,
    body: Option<AnyElement>,
    body_padding: Pixels,
    scrollable: bool,
    body_scroll_a11y_label: Option<SharedString>,
    footer_leading: Option<AnyElement>,
    footer: Option<AnyElement>,
    debug_selector: Option<SharedString>,
    rail_debug_selector: Option<SharedString>,
    pane_debug_selector: Option<SharedString>,
}

impl SplitModalShell {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
    ) -> Self {
        let panel_id = id.into();
        let layer_id: ElementId = (panel_id.clone(), "layer").into();
        Self {
            layer_id,
            panel_id,
            label: label.into(),
            size: ModalSize::Large,
            max_width: None,
            height: SPLIT_MODAL_DEFAULT_HEIGHT,
            rail_width: SPLIT_MODAL_RAIL_WIDTH,
            rail_header: None,
            rail_nav: None,
            rail_footer: None,
            rail_scroll_a11y_label: None,
            title: None,
            header: None,
            header_actions: None,
            close: None,
            body: None,
            body_padding: px(24.),
            scrollable: true,
            body_scroll_a11y_label: None,
            footer_leading: None,
            footer: None,
            debug_selector: None,
            rail_debug_selector: None,
            pane_debug_selector: None,
        }
    }

    pub fn layer_id(mut self, id: impl Into<ElementId>) -> Self {
        self.layer_id = id.into();
        self
    }

    pub const fn size(mut self, size: ModalSize) -> Self {
        self.size = size;
        self
    }

    pub const fn max_width(mut self, width: Pixels) -> Self {
        self.max_width = Some(width);
        self
    }

    pub const fn height(mut self, height: Pixels) -> Self {
        self.height = height;
        self
    }

    pub const fn rail_width(mut self, width: Pixels) -> Self {
        self.rail_width = width;
        self
    }

    pub fn rail_header(mut self, content: impl IntoElement) -> Self {
        self.rail_header = Some(content.into_any_element());
        self
    }

    pub fn rail_nav(mut self, content: impl IntoElement) -> Self {
        self.rail_nav = Some(content.into_any_element());
        self
    }

    pub fn rail_footer(mut self, content: impl IntoElement) -> Self {
        self.rail_footer = Some(content.into_any_element());
        self
    }

    pub fn rail_scroll_a11y_label(
        mut self,
        label: impl Into<SharedString>,
    ) -> Self {
        self.rail_scroll_a11y_label = Some(label.into());
        self
    }

    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        self.title = Some(title.into());
        self
    }

    pub fn header(mut self, content: impl IntoElement) -> Self {
        self.header = Some(content.into_any_element());
        self
    }

    pub fn header_actions(mut self, content: impl IntoElement) -> Self {
        self.header_actions = Some(content.into_any_element());
        self
    }

    pub fn close_button(
        mut self,
        a11y_label: impl Into<SharedString>,
        on_close: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.close = Some((a11y_label.into(), Box::new(on_close)));
        self
    }

    pub fn body(mut self, content: impl IntoElement) -> Self {
        self.body = Some(content.into_any_element());
        self
    }

    pub const fn body_padding(mut self, padding: Pixels) -> Self {
        self.body_padding = padding;
        self
    }

    pub const fn scrollable(mut self, value: bool) -> Self {
        self.scrollable = value;
        self
    }

    pub fn body_scroll_a11y_label(
        mut self,
        label: impl Into<SharedString>,
    ) -> Self {
        self.body_scroll_a11y_label = Some(label.into());
        self
    }

    pub fn footer_leading(mut self, content: impl IntoElement) -> Self {
        self.footer_leading = Some(content.into_any_element());
        self
    }

    pub fn footer(mut self, content: impl IntoElement) -> Self {
        self.footer = Some(content.into_any_element());
        self
    }

    pub fn debug_selector(mut self, key: impl Into<SharedString>) -> Self {
        self.debug_selector = Some(key.into());
        self
    }

    pub fn rail_debug_selector(mut self, key: impl Into<SharedString>) -> Self {
        self.rail_debug_selector = Some(key.into());
        self
    }

    pub fn pane_debug_selector(mut self, key: impl Into<SharedString>) -> Self {
        self.pane_debug_selector = Some(key.into());
        self
    }

    pub fn render(
        self,
        theme: &ResolvedTheme,
        ui: &UiContext,
        cx: &App,
    ) -> AnyElement {
        let r = theme.modal_radius();
        let max_width = self.max_width.unwrap_or_else(|| self.size.max_width());

        let mut rail_scroll =
            crate::scroll_area((self.panel_id.clone(), "rail-scroll"), theme)
                .scrollbar_inset(r)
                .flex_1()
                .min_h_0()
                .w_full()
                .viewport_style(|view| {
                    view.px(px(8.)).py(px(8.)).flex().flex_col()
                })
                .children(self.rail_nav);
        if let Some(a11y_label) = self.rail_scroll_a11y_label {
            rail_scroll = rail_scroll.a11y_label(a11y_label);
        }

        let mut rail = div()
            .w(self.rail_width)
            .flex_none()
            .h_full()
            .rounded_l(r)
            .bg(theme.dock())
            .overflow_hidden()
            .flex()
            .flex_col()
            .children(self.rail_header)
            .child(rail_scroll)
            .children(self.rail_footer);
        if let Some(key) = self.rail_debug_selector {
            rail = rail.debug_selector(move || key.to_string());
        }

        let header = render_modal_header(
            &self.panel_id,
            self.title,
            self.header,
            self.header_actions,
            self.close,
            false,
            *theme,
        );
        let footer = render_modal_footer(
            self.footer_leading,
            self.footer,
            false,
            *theme,
        );
        let has_header = header.is_some();
        let has_footer = footer.is_some();
        let body_px = self.body_padding;
        let body_slot: AnyElement = if self.scrollable {
            let mut body_scroll = crate::scroll_area(
                (self.panel_id.clone(), "body-scroll"),
                theme,
            )
            .scrollbar_inset(r)
            .flex_1()
            .min_h_0()
            .w_full()
            .viewport_style(move |view| {
                view.px(body_px).py(px(20.)).flex().flex_col()
            })
            .children(self.body);
            if let Some(a11y_label) = self.body_scroll_a11y_label {
                body_scroll = body_scroll.a11y_label(a11y_label);
            }
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_col()
                .when(!has_header, |d| d.rounded_tr(r))
                .when(!has_footer, |d| d.rounded_br(r))
                .overflow_hidden()
                .child(body_scroll)
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .px(body_px)
                .py(px(20.))
                .when(!has_header, |d| d.rounded_tr(r))
                .when(!has_footer, |d| d.rounded_br(r))
                .overflow_hidden()
                .flex()
                .flex_col()
                .children(self.body)
                .into_any_element()
        };

        let mut right_pane = div()
            .flex_1()
            .min_w_0()
            .h_full()
            .rounded_r(r)
            .bg(theme.card())
            .overflow_hidden()
            .flex()
            .flex_col()
            .children(header)
            .child(body_slot)
            .children(footer);
        if let Some(key) = self.pane_debug_selector {
            right_pane = right_pane.debug_selector(move || key.to_string());
        }

        let mut panel =
            dialog(self.panel_id.clone(), self.label, theme, ui, cx)
                .flex_1()
                .min_w_0()
                .max_w(max_width)
                .h(self.height)
                .max_h_full()
                .overflow_hidden()
                .flex()
                .flex_row()
                .child(rail)
                .child(crate::v_divider().theme(*theme))
                .child(right_pane);
        if let Some(key) = self.debug_selector {
            panel = panel.debug_selector(move || key.to_string());
        }

        animate_modal_layer(
            self.layer_id,
            self.panel_id,
            panel,
            *theme,
            false,
            ui,
            cx,
        )
    }
}

impl std::fmt::Debug for SplitModalShell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SplitModalShell")
            .field("layer_id", &self.layer_id)
            .field("panel_id", &self.panel_id)
            .field("label", &self.label)
            .field("size", &self.size)
            .field("max_width", &self.max_width)
            .field("height", &self.height)
            .field("rail_width", &self.rail_width)
            .field("scrollable", &self.scrollable)
            .finish_non_exhaustive()
    }
}
