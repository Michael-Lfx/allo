//! Toolbar chrome whose label metrics live with the control.
use crate::{ControlSize, InteractiveDiv, ResolvedTheme, interactive, ui_font};
use gpui::{
    AnyElement, App, ClickEvent, Div, ElementId, FontWeight, IntoElement,
    ParentElement, Role, SharedString, Stateful, Window, div, prelude::*, px,
};

pub fn filter_chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    theme: &ResolvedTheme,
) -> InteractiveDiv {
    let label = label.into();
    let metrics = theme.control_metrics();
    let selected_bg = theme.tab_selected_bg();
    let selected_ink = theme.tab_selected();
    let mut chip = interactive(id, label.clone(), theme)
        .role(Role::Tab)
        .aria_selected(selected)
        .h(theme.control_height(ControlSize::Medium))
        .px(px(12.))
        .rounded(theme.radius_control())
        .flex()
        .items_center()
        .font(ui_font())
        .text_size(metrics.size)
        .line_height(metrics.line_height)
        .font_weight(FontWeight::NORMAL)
        .whitespace_nowrap()
        .bg(if selected {
            selected_bg
        } else {
            theme.canvas().opacity(0.)
        })
        .text_color(if selected {
            selected_ink
        } else {
            theme.tab_idle()
        })
        .child(label);
    if !selected {
        chip = chip
            .hover(move |style| style.bg(selected_bg).text_color(selected_ink));
    }
    chip
}

/// Shared layout and accessibility semantics for page-level category tabs.
#[must_use]
pub struct FilterTabs {
    id: ElementId,
    label: SharedString,
    children: Vec<gpui::AnyElement>,
    single_row: bool,
}

impl FilterTabs {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            children: Vec::new(),
            single_row: false,
        }
    }

    pub fn child(mut self, child: impl IntoElement) -> Self {
        self.children.push(child.into_any_element());
        self
    }

    /// Keeps every tab on one row at its natural width, so a host can wrap
    /// the tab list in a horizontal scroll area instead of growing taller.
    pub const fn single_row(mut self) -> Self {
        self.single_row = true;
        self
    }

    pub fn render(self) -> Stateful<Div> {
        let tabs = div()
            .id(self.id)
            .role(Role::TabList)
            .aria_label(self.label)
            .flex()
            .items_center()
            .gap(px(4.));
        if self.single_row {
            tabs.flex_none().children(self.children)
        } else {
            tabs.w_full().flex_wrap().children(self.children)
        }
    }
}

impl std::fmt::Debug for FilterTabs {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("FilterTabs")
            .field("id", &self.id)
            .field("label", &self.label)
            .finish_non_exhaustive()
    }
}

pub fn icon_segment_group(theme: &ResolvedTheme) -> Div {
    div()
        .h(px(32.))
        .flex()
        .items_center()
        .p(px(2.))
        .bg(theme.chrome_track())
        .border_1()
        .border_color(theme.chrome_line())
        .rounded(theme.radius_tile())
}

pub fn icon_segment(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    icon: impl IntoElement,
    selected: bool,
    theme: &ResolvedTheme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let hover = theme.chrome_line();
    let mut segment = interactive(id, label, theme)
        .h_full()
        .w(px(28.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(7.))
        .bg(if selected {
            theme.card()
        } else {
            hover.opacity(0.)
        })
        .text_color(if selected {
            theme.ink()
        } else {
            theme.toolbar_icon()
        })
        .when(selected, gpui::Styled::shadow_sm)
        .child(icon)
        .on_click(on_click);
    if !selected {
        segment = segment.hover(move |style| style.bg(hover));
    }
    crate::A11yElement::new(segment.into_element()).into_any_element()
}
