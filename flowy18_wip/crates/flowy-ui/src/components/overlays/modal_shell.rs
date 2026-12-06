//! Centered modal layers, dialog primitives, animated scrims, and `ModalShell`.

use std::sync::Arc;

use gpui::{
    AnyElement, App, Div, ElementId, IntoElement, ObjectFit, ParentElement,
    Pixels, RenderImage, Role, SharedString, Stateful, Window, div, img,
    prelude::*, px,
};

use super::{
    CloseReason, MODAL_HEADER_HEIGHT, MODAL_VIEWPORT_INSET, ModalCloseHandler,
    ModalSize, OverlayHost, modal_shadow,
};
use crate::prelude::*;
use crate::{ResolvedTheme, UiContext};

fn modal_layer_chrome(
    id: impl Into<ElementId>,
    ui: &UiContext,
) -> Stateful<Div> {
    let host = ui.overlays.downgrade();
    div()
        .id(id)
        .occlude()
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .on_mouse_down(
            gpui::MouseButton::Left,
            move |_: &gpui::MouseDownEvent, _: &mut Window, cx: &mut App| {
                let _ = host.update(cx, |host, cx| {
                    host.request_close(CloseReason::Outside, cx);
                });
                cx.stop_propagation();
            },
        )
}

fn modal_center_slot(content: impl IntoElement) -> Div {
    div()
        .relative()
        .size_full()
        .p(MODAL_VIEWPORT_INSET)
        .flex()
        .items_center()
        .justify_center()
        .child(content)
}

/// Full-window modal presentation with scrim, `24px` inset, and centering.
///
/// Handles outside-click dismissal. The panel `.occlude()`s so the scrim is
/// not hovered for clicks inside the dialog; business state stays in the app.
pub fn modal_layer(
    id: impl Into<ElementId>,
    theme: &ResolvedTheme,
    ui: &UiContext,
    content: impl IntoElement,
) -> Stateful<Div> {
    modal_layer_chrome(id, ui)
        .bg(theme.scrim())
        .child(modal_center_slot(content))
}

/// Base panel; callers supply header, scroll body and actions as children.
pub fn dialog(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    theme: &ResolvedTheme,
    ui: &UiContext,
    cx: &App,
) -> Stateful<Div> {
    let focus = ui.overlays.read(cx).modal_focus();
    div()
        .id(id)
        .role(Role::Dialog)
        .aria_label(label)
        .key_context("FlowyDialog")
        .when_some(focus, |panel, focus| {
            panel.track_focus(&focus).tab_stop(true)
        })
        .relative()
        .bg(theme.card())
        .text_color(theme.ink())
        .rounded(theme.modal_radius())
        .border_1()
        .border_color(theme.modal_border())
        .shadow(modal_shadow(*theme))
        // Occlude so the backdrop's outside-click handler is not hovered.
        // Do not `stop_propagation` on mouse down: that races window-scoped
        // `TextSelectionLayer` in the bubble phase and makes dialog copy
        // (settings labels, etc.) undraggable.
        .occlude()
}

fn fade_in_element<E: gpui::Element + Sized>(
    element: E,
    id: ElementId,
    animate: bool,
    animator: impl Fn(E, f32) -> E + 'static,
) -> AnyElement {
    if animate {
        gpui::AnimationExt::with_animation(
            element,
            id,
            gpui::Animation::new(crate::motion::FAST)
                .with_easing(crate::motion::entrance()),
            animator,
        )
        .into_any_element()
    } else {
        element.into_any_element()
    }
}

pub(super) fn resolved_modal_backdrop(
    host: &OverlayHost,
    theme: ResolvedTheme,
    stacked: bool,
) -> (Option<Arc<RenderImage>>, bool, gpui::Rgba) {
    let backdrop = if stacked {
        None
    } else {
        host.modal_backdrop(theme.dark)
    };
    let pending_capture = !stacked && host.modal_backdrop_pending();
    let scrim_color = if backdrop.is_some() {
        theme.scrim_over_blur()
    } else {
        theme.scrim()
    };
    (backdrop, pending_capture, scrim_color)
}

pub(super) fn animate_modal_layer(
    layer_id: ElementId,
    panel_id: ElementId,
    panel: Stateful<Div>,
    theme: ResolvedTheme,
    stacked: bool,
    ui: &UiContext,
    cx: &App,
) -> AnyElement {
    let (backdrop, pending_capture, scrim_color) =
        resolved_modal_backdrop(ui.overlays.read(cx), theme, stacked);

    if pending_capture {
        // Hold the entire modal layer visually transparent for Frame N+1 so
        // the OS window presents a popup-free & modal-free surface before
        // Frame N+2 captures the blurred backdrop. Keep `panel` mounted so
        // focus registration (`focus_after_paint`) stays deterministic.
        return modal_layer_chrome(layer_id, ui)
            .opacity(0.0)
            .child(modal_center_slot(panel))
            .into_any_element();
    }

    let animate = crate::motion::travel_scale(theme.motion_policy()) > 0.0;
    let animated_panel = if animate {
        gpui::AnimationExt::with_spring(
            panel,
            (panel_id, "spring"),
            gpui::SpringAnimation::new(crate::motion::spring_sheet())
                .to(1.0_f32)
                .from(0.0_f32),
            |el, phase| {
                el.opacity(phase.clamp(0.0, 1.0))
                    .relative()
                    .top(px(16.0 * (1.0 - phase)))
            },
        )
        .into_any_element()
    } else {
        panel.into_any_element()
    };

    // Keep the child slot structure identical (`blur-slot` -> `scrim` ->
    // `modal_center_slot`) whether a blurred snapshot is active or we fall
    // back to solid `theme.scrim()` so live resize / theme toggles never shift
    // `(layer_id, "scrim")`'s element path and replay its 150ms fade-in.
    let blur_slot = div()
        .id((layer_id.clone(), "blur-slot"))
        .absolute()
        .top_0()
        .left_0()
        .size_full()
        .when_some(backdrop, |slot, snapshot| {
            let backdrop_img = img(snapshot)
                .absolute()
                .top_0()
                .left_0()
                .size_full()
                .object_fit(ObjectFit::Fill);
            slot.child(fade_in_element(
                backdrop_img,
                (layer_id.clone(), "blur").into(),
                animate,
                gpui::Styled::opacity,
            ))
        });
    let veil_el = fade_in_element(
        div()
            .absolute()
            .top_0()
            .left_0()
            .size_full()
            .bg(scrim_color),
        (layer_id.clone(), "scrim").into(),
        animate,
        move |el, delta| el.bg(scrim_color.opacity(delta)),
    );

    modal_layer_chrome(layer_id, ui)
        .child(blur_slot)
        .child(veil_el)
        .child(modal_center_slot(animated_panel))
        .into_any_element()
}

pub(super) fn render_modal_header(
    panel_id: &ElementId,
    title: Option<SharedString>,
    custom_header: Option<AnyElement>,
    actions: Option<AnyElement>,
    close: Option<(SharedString, ModalCloseHandler)>,
    round_top_left: bool,
    theme: ResolvedTheme,
) -> Option<Div> {
    if title.is_none()
        && custom_header.is_none()
        && actions.is_none()
        && close.is_none()
    {
        return None;
    }
    let r = theme.modal_radius();
    let close_button = close.map(|(label, on_close)| {
        crate::IconButton::new(
            (panel_id.clone(), "close"),
            label,
            crate::icons::x().size(px(16.)),
        )
        .variant(crate::ControlVariant::Ghost)
        .size(crate::ControlSize::Small)
        .theme(theme)
        .on_click(move |event, window, cx| {
            on_close(event, window, cx);
        })
    });
    let mut header = div()
        .w_full()
        .h(MODAL_HEADER_HEIGHT)
        .flex_none()
        .px(px(24.))
        .bg(theme.card())
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.));
    header = if round_top_left {
        header.rounded_t(r)
    } else {
        header.rounded_tr(r)
    };
    if let Some(custom) = custom_header {
        header = header.child(div().flex_1().min_w_0().child(custom));
    } else if let Some(title) = title {
        header = header.child(
            div()
                .flex_1()
                .min_w_0()
                .font(crate::ui_font())
                .text_size(theme.page_title_size())
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(theme.ink())
                .whitespace_nowrap()
                .truncate()
                .cursor_text()
                .child(crate::selectable::text(
                    (panel_id.clone(), "title"),
                    title,
                )),
        );
    } else {
        header = header.child(div().flex_1().min_w_0());
    }
    if actions.is_some() || close_button.is_some() {
        header = header.child(
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(8.))
                .children(actions)
                .children(close_button),
        );
    }
    Some(
        div()
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .child(header)
            .child(crate::h_divider().theme(theme)),
    )
}

pub(super) fn render_modal_footer(
    leading: Option<AnyElement>,
    trailing: Option<AnyElement>,
    round_bottom_left: bool,
    theme: ResolvedTheme,
) -> Option<Div> {
    if leading.is_none() && trailing.is_none() {
        return None;
    }
    let r = theme.modal_radius();
    let has_leading = leading.is_some();
    let mut bar = div()
        .w_full()
        .flex_none()
        .px(px(24.))
        .py(px(14.))
        .bg(theme.card())
        .flex()
        .items_center()
        .gap(px(12.));
    bar = if round_bottom_left {
        bar.rounded_b(r)
    } else {
        bar.rounded_br(r)
    };
    bar = if has_leading {
        bar.justify_between()
            .child(div().flex().items_center().gap(px(8.)).children(leading))
            .child(div().flex().items_center().gap(px(8.)).children(trailing))
    } else {
        bar.justify_end().children(trailing)
    };
    Some(
        div()
            .w_full()
            .flex_none()
            .flex()
            .flex_col()
            .child(crate::h_divider().theme(theme))
            .child(bar),
    )
}

/// Unified centered modal shell with auto-rounded Header, Body, and Footer slots.
///
/// Renders a `56px` Header slot, built-in `ScrollArea` Body slot
/// (`scrollbar_inset(modal_radius)` + `px(24)`), and optional Footer slot
/// separated by 1px [`crate::h_divider`] rules.
#[must_use]
pub struct ModalShell {
    layer_id: ElementId,
    panel_id: ElementId,
    label: SharedString,
    size: ModalSize,
    max_width: Option<Pixels>,
    height: Option<Pixels>,
    body_max_height: Option<Pixels>,
    title: Option<SharedString>,
    header: Option<AnyElement>,
    header_actions: Option<AnyElement>,
    close: Option<(SharedString, ModalCloseHandler)>,
    body: Option<AnyElement>,
    body_padding: Pixels,
    scrollable: bool,
    scroll_a11y_label: Option<SharedString>,
    footer_leading: Option<AnyElement>,
    footer: Option<AnyElement>,
    stacked: bool,
    debug_selector: Option<SharedString>,
}

impl ModalShell {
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
            size: ModalSize::Medium,
            max_width: None,
            height: None,
            body_max_height: None,
            title: None,
            header: None,
            header_actions: None,
            close: None,
            body: None,
            body_padding: px(24.),
            scrollable: true,
            scroll_a11y_label: None,
            footer_leading: None,
            footer: None,
            stacked: false,
            debug_selector: None,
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
        self.height = Some(height);
        self
    }

    pub const fn body_max_height(mut self, height: Pixels) -> Self {
        self.body_max_height = Some(height);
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

    pub fn scroll_a11y_label(mut self, label: impl Into<SharedString>) -> Self {
        self.scroll_a11y_label = Some(label.into());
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

    /// Marks a secondary modal stacked over another active modal so its
    /// backdrop paints translucent [`ResolvedTheme::scrim`] instead of covering
    /// the lower modal with an opaque workspace blur snapshot.
    pub const fn stacked(mut self, stacked: bool) -> Self {
        self.stacked = stacked;
        self
    }

    /// Attaches a debug selector to the dialog panel for pixel-level layout tests.
    pub fn debug_selector(mut self, key: impl Into<SharedString>) -> Self {
        self.debug_selector = Some(key.into());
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
        let header = render_modal_header(
            &self.panel_id,
            self.title,
            self.header,
            self.header_actions,
            self.close,
            true,
            *theme,
        );
        let footer =
            render_modal_footer(self.footer_leading, self.footer, true, *theme);
        let has_header = header.is_some();
        let has_footer = footer.is_some();

        let body_px = self.body_padding;
        let body_slot: AnyElement = if self.scrollable {
            let mut scroll = crate::scroll_area(
                (self.panel_id.clone(), "body-scroll"),
                theme,
            )
            .scrollbar_inset(r)
            .w_full()
            .min_h_0()
            .viewport_style(move |view| {
                view.px(body_px).py(px(20.)).flex().flex_col()
            })
            .children(self.body);
            if let Some(a11y_label) = self.scroll_a11y_label {
                scroll = scroll.a11y_label(a11y_label);
            }
            if self.height.is_some() {
                scroll = scroll.flex_1();
            } else {
                scroll = scroll
                    .flex_shrink_1()
                    .max_h_viewport(self.body_max_height.unwrap_or(px(680.)));
            }
            div()
                .w_full()
                .min_h_0()
                .when(self.height.is_some(), Styled::flex_1)
                .when(self.height.is_none(), Styled::flex_shrink_1)
                .flex()
                .flex_col()
                .when(!has_header, |d| d.rounded_t(r))
                .when(!has_footer, |d| d.rounded_b(r))
                .overflow_hidden()
                .child(scroll)
                .into_any_element()
        } else {
            div()
                .w_full()
                .min_h_0()
                .when(self.height.is_some(), Styled::flex_1)
                .px(body_px)
                .py(px(20.))
                .when(!has_header, |d| d.rounded_t(r))
                .when(!has_footer, |d| d.rounded_b(r))
                .overflow_hidden()
                .flex()
                .flex_col()
                .children(self.body)
                .into_any_element()
        };

        let mut panel =
            dialog(self.panel_id.clone(), self.label, theme, ui, cx)
                .flex_1()
                .min_w_0()
                .max_w(max_width)
                .when_some(self.height, Styled::h)
                .max_h_full()
                .overflow_hidden()
                .flex()
                .flex_col()
                .children(header)
                .child(body_slot)
                .children(footer);
        if let Some(key) = self.debug_selector {
            panel = panel.debug_selector(move || key.to_string());
        }

        animate_modal_layer(
            self.layer_id,
            self.panel_id,
            panel,
            *theme,
            self.stacked,
            ui,
            cx,
        )
    }
}

impl std::fmt::Debug for ModalShell {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModalShell")
            .field("layer_id", &self.layer_id)
            .field("panel_id", &self.panel_id)
            .field("label", &self.label)
            .field("size", &self.size)
            .field("max_width", &self.max_width)
            .field("height", &self.height)
            .field("scrollable", &self.scrollable)
            .field("stacked", &self.stacked)
            .finish_non_exhaustive()
    }
}
