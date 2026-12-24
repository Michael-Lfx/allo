//! Selection and disclosure controls: [`SelectField`], [`Switch`],
//! [`Choice`], [`RadioGroup`], [`Tabs`], and [`disclosure`].

use std::rc::Rc;

use crate::prelude::*;
use crate::{
    ControlSize, InteractiveDiv, ResolvedTheme, UiContext, interactive, ui_font,
};
use gpui::{
    AnyElement, App, ClickEvent, ElementId, IntoElement, ParentElement, Pixels,
    RenderOnce, Role, SharedString, Styled, Window, accesskit, div, prelude::*,
    px,
};
use gpui_kit::base::TestSupportExt as _;

use super::a11y_element::A11yElement;

type ClickCallback = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;
type BoolCallback = Box<dyn Fn(&bool, &mut Window, &mut App) + 'static>;
type ChoiceCallback =
    Box<dyn Fn(&SharedString, &mut Window, &mut App) + 'static>;

/// Unified dropdown trigger pixel-aligned with [`super::TextField`] (same
/// `control_height`, `radius_control` 8px, `1px control_border`, `px(12.)`,
/// explicit `body_size`, and trailing chevron).
#[derive(IntoElement)]
#[must_use]
pub struct SelectField {
    id: ElementId,
    a11y_label: SharedString,
    value_label: SharedString,
    size: ControlSize,
    width: Option<Pixels>,
    height: Option<Pixels>,
    full_width: bool,
    disabled: bool,
    expanded: bool,
    leading: Option<AnyElement>,
    anchor: Option<(SharedString, UiContext)>,
    theme_override: Option<ResolvedTheme>,
    on_click: Option<ClickCallback>,
}

impl SelectField {
    pub fn new(
        id: impl Into<ElementId>,
        a11y_label: impl Into<SharedString>,
        value_label: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            a11y_label: a11y_label.into(),
            value_label: value_label.into(),
            size: ControlSize::Medium,
            width: None,
            height: None,
            full_width: false,
            disabled: false,
            expanded: false,
            leading: None,
            anchor: None,
            theme_override: None,
            on_click: None,
        }
    }

    pub const fn size(mut self, value: ControlSize) -> Self {
        self.size = value;
        self
    }

    /// Pins a fixed control width (e.g. `px(220.)` in setting rows).
    pub const fn width(mut self, value: Pixels) -> Self {
        self.width = Some(value);
        self
    }

    /// Pins a fixed control height (e.g. `top_bar_control_height` inside a 44px top bar).
    pub const fn height(mut self, value: Pixels) -> Self {
        self.height = Some(value);
        self
    }

    pub const fn full_width(mut self) -> Self {
        self.full_width = true;
        self
    }

    /// Visual open state only (omits `.aria_expanded(...)` to preserve Windows
    /// UIA `InvokePattern` in `gpui-pre 0.3.14`).
    pub const fn expanded(mut self, value: bool) -> Self {
        self.expanded = value;
        self
    }

    pub fn leading(mut self, value: impl IntoElement) -> Self {
        self.leading = Some(value.into_any_element());
        self
    }

    /// Wraps this field directly in [`crate::anchor_trigger`] so dropdown
    /// popovers attach without an extra wrapper or double tab stop.
    pub fn anchor(
        mut self,
        anchor_id: impl Into<SharedString>,
        ui: &UiContext,
    ) -> Self {
        self.anchor = Some((anchor_id.into(), ui.clone()));
        self
    }

    pub const fn theme(mut self, theme: ResolvedTheme) -> Self {
        self.theme_override = Some(theme);
        self
    }
}

impl Clickable for SelectField {
    fn on_click(
        mut self,
        listener: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(listener));
        self
    }
}

impl Disableable for SelectField {
    fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}

impl RenderOnce for SelectField {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme_override.unwrap_or_else(|| cx.theme());
        let border = if self.expanded {
            theme.control_border_hover()
        } else {
            theme.control_border()
        };
        let hover_border = theme.control_border_hover();
        let hover_bg = theme.hover_bg();
        let on_click = self.on_click;

        let element = crate::button(
            self.id,
            self.a11y_label,
            self.disabled,
            &theme,
            move |event, window, cx| {
                if let Some(cb) = &on_click {
                    cb(event, window, cx);
                }
            },
        )
        .when_some(self.width, Styled::w)
        .when(self.full_width && self.width.is_none(), Styled::w_full)
        .h(self
            .height
            .unwrap_or_else(|| theme.control_height(self.size)))
        .px(px(12.))
        .rounded(theme.radius_control())
        .border_1()
        .border_color(border)
        .bg(theme.card())
        .font(ui_font())
        .text_size(theme.body_size())
        .line_height(theme.control_line_height())
        .text_color(theme.ink())
        .flex()
        .items_center()
        .justify_between()
        .gap(px(8.))
        .when(self.disabled, |el| el.opacity(0.5))
        .when(!self.disabled, move |el| {
            el.hover(move |style| style.border_color(hover_border).bg(hover_bg))
        })
        .child(
            h_flex()
                .flex_fill()
                .gap(px(8.))
                .children(self.leading)
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .whitespace_nowrap()
                        .truncate()
                        .child(self.value_label),
                ),
        )
        .child(
            crate::icons::chevron_down()
                .size(px(14.))
                .flex_none()
                .text_color(theme.muted()),
        );
        let a11y = A11yElement::new(element).disabled(self.disabled);
        if let Some((anchor_id, ui)) = self.anchor {
            crate::anchor_trigger(a11y, anchor_id, &ui).into_any_element()
        } else {
            a11y.into_any_element()
        }
    }
}

impl std::fmt::Debug for SelectField {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SelectField")
            .field("id", &self.id)
            .field("a11y_label", &self.a11y_label)
            .field("value_label", &self.value_label)
            .field("size", &self.size)
            .field("width", &self.width)
            .field("height", &self.height)
            .field("full_width", &self.full_width)
            .field("disabled", &self.disabled)
            .field("expanded", &self.expanded)
            .field("has_leading", &self.leading.is_some())
            .field("has_anchor", &self.anchor.is_some())
            .finish_non_exhaustive()
    }
}

#[derive(IntoElement)]
#[must_use]
pub struct Switch {
    id: ElementId,
    label: SharedString,
    checked: bool,
    disabled: bool,
    theme_override: Option<ResolvedTheme>,
    on_change: Option<BoolCallback>,
}
impl Switch {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        checked: bool,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            checked,
            disabled: false,
            theme_override: None,
            on_change: None,
        }
    }
    pub fn on_change(
        mut self,
        handler: impl Fn(&bool, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_change = Some(Box::new(handler));
        self
    }
    pub const fn theme(mut self, theme: ResolvedTheme) -> Self {
        self.theme_override = Some(theme);
        self
    }
}
impl Disableable for Switch {
    fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }
}
impl RenderOnce for Switch {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme_override.unwrap_or_else(|| cx.theme());
        let checked = self.checked;
        let on_change = self.on_change;
        crate::button(
            self.id,
            self.label,
            self.disabled,
            &theme,
            move |_, w, c| {
                if let Some(cb) = &on_change {
                    cb(&!checked, w, c);
                }
            },
        )
        .role(Role::Switch)
        .aria_toggled(if checked {
            accesskit::Toggled::True
        } else {
            accesskit::Toggled::False
        })
        .w(px(40.))
        .min_h(px(24.))
        .rounded_full()
        .px(px(2.))
        .bg(if checked {
            theme.fill()
        } else {
            theme.border_strong()
        })
        .flex()
        .items_center()
        .when(checked, Styled::justify_end)
        .child(div().size(px(18.)).rounded_full().bg(if checked {
            theme.on_fill()
        } else {
            theme.card()
        }))
        .test_support()
    }
}
impl std::fmt::Debug for Switch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Switch")
            .field("id", &self.id)
            .field("label", &self.label)
            .field("checked", &self.checked)
            .field("disabled", &self.disabled)
            .finish_non_exhaustive()
    }
}

/// A stable key and localized label for radio and tab choices.
#[derive(Clone, Debug)]
pub struct Choice {
    pub id: SharedString,
    pub label: SharedString,
    pub disabled: bool,
}
impl Choice {
    pub fn new(
        id: impl Into<SharedString>,
        label: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            disabled: false,
        }
    }
}

/// A controlled radio group. Arrow keys select the next enabled option, wrapping.
#[derive(IntoElement)]
#[must_use]
pub struct RadioGroup {
    id: ElementId,
    label: SharedString,
    selected: SharedString,
    choices: Vec<Choice>,
    tabs: bool,
    theme_override: Option<ResolvedTheme>,
    on_change: Option<ChoiceCallback>,
}
impl RadioGroup {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        selected: impl Into<SharedString>,
        choices: Vec<Choice>,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            selected: selected.into(),
            choices,
            tabs: false,
            theme_override: None,
            on_change: None,
        }
    }
    pub fn on_change(
        mut self,
        handler: impl Fn(&SharedString, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_change = Some(Box::new(handler));
        self
    }
    pub const fn theme(mut self, theme: ResolvedTheme) -> Self {
        self.theme_override = Some(theme);
        self
    }
}
impl RenderOnce for RadioGroup {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme_override.unwrap_or_else(|| cx.theme());
        let callback = self.on_change.map(Rc::new);
        let enabled: Vec<SharedString> = self
            .choices
            .iter()
            .filter(|c| !c.disabled)
            .map(|c| c.id.clone())
            .collect();
        let enabled = Rc::new(enabled);
        let focus_state = window.use_keyed_state(self.id.clone(), cx, |_, _| std::collections::HashMap::<SharedString, gpui::FocusHandle>::new());
        let handles = focus_state.update(cx, |handles, cx| {
            for choice in &self.choices {
                handles
                    .entry(choice.id.clone())
                    .or_insert_with(|| cx.focus_handle());
            }
            handles.clone()
        });
        let handles = Rc::new(handles);
        let tab_choice = if enabled.contains(&self.selected) {
            Some(self.selected.clone())
        } else {
            enabled.first().cloned()
        };
        let mut root = div()
            .id(self.id)
            .role(if self.tabs {
                Role::TabList
            } else {
                Role::RadioGroup
            })
            .aria_label(self.label)
            .flex()
            .gap_2();
        for choice in self.choices {
            let selected = choice.id == self.selected;
            let chosen = choice.id.clone();
            let click = callback.clone();
            let keyboard = callback.clone();
            let options = enabled.clone();
            let current = choice.id.clone();
            let focus_handles = handles.clone();
            let focus_handle = handles[&choice.id].clone().tab_stop(
                !choice.disabled && tab_choice.as_ref() == Some(&choice.id),
            );
            let mut item = crate::button(
                choice.id.clone(),
                choice.label.clone(),
                choice.disabled,
                &theme,
                move |_, w, c| {
                    if let Some(cb) = &click {
                        cb(&chosen, w, c);
                    }
                },
            )
            .track_focus(&focus_handle)
            .tab_stop(
                !choice.disabled && tab_choice.as_ref() == Some(&choice.id),
            )
            .role(if self.tabs {
                Role::Tab
            } else {
                Role::RadioButton
            })
            .min_h(theme.control_height(ControlSize::Medium))
            .px_3()
            .py_1()
            .rounded_lg()
            .bg(if selected {
                theme.selected_bg()
            } else {
                theme.soft()
            })
            .text_color(if selected {
                theme.selected_ink()
            } else {
                theme.ink()
            })
            .when(!selected && !choice.disabled, |el| {
                el.hover(|s| s.bg(theme.hover_bg()))
            })
            .child(choice.label);
            item = if self.tabs {
                item.aria_selected(selected)
            } else {
                item.aria_toggled(if selected {
                    accesskit::Toggled::True
                } else {
                    accesskit::Toggled::False
                })
            };
            if !choice.disabled {
                item = item.on_key_down(move |event, w, c| {
                    let Some(index) =
                        options.iter().position(|v| v == &current)
                    else {
                        return;
                    };
                    if options.is_empty() {
                        return;
                    }
                    let next = match event.keystroke.key.as_str() {
                        "right" | "down" => Some((index + 1) % options.len()),
                        "left" | "up" => {
                            Some((index + options.len() - 1) % options.len())
                        }
                        "home" => Some(0),
                        "end" => Some(options.len() - 1),
                        _ => None,
                    };
                    if let Some(next) = next {
                        w.focus(&focus_handles[&options[next]], c);
                        if let Some(cb) = &keyboard {
                            cb(&options[next], w, c);
                        }
                        c.stop_propagation();
                    }
                });
            }
            root = root.child(item);
        }
        root.test_support()
    }
}
impl std::fmt::Debug for RadioGroup {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RadioGroup")
            .field("id", &self.id)
            .field("label", &self.label)
            .field("selected", &self.selected)
            .field("choices", &self.choices)
            .field("tabs", &self.tabs)
            .finish_non_exhaustive()
    }
}
#[derive(Debug, IntoElement)]
#[must_use]
pub struct Tabs(RadioGroup);
impl Tabs {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        selected: impl Into<SharedString>,
        choices: Vec<Choice>,
    ) -> Self {
        let mut group = RadioGroup::new(id, label, selected, choices);
        group.tabs = true;
        Self(group)
    }
    pub fn on_change(
        mut self,
        handler: impl Fn(&SharedString, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.0 = self.0.on_change(handler);
        self
    }
    pub const fn theme(mut self, theme: ResolvedTheme) -> Self {
        self.0.theme_override = Some(theme);
        self
    }
}
impl RenderOnce for Tabs {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        self.0
    }
}

pub fn disclosure(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    expanded: bool,
    theme: &ResolvedTheme,
    on_change: impl Fn(&bool, &mut Window, &mut App) + 'static,
) -> InteractiveDiv {
    let id = id.into();
    let arrow_id: ElementId = (id.clone(), "arrow").into();
    let label = label.into();
    // Omit `.aria_expanded(...)`: gpui-pre 0.3.14 drops AccessKit
    // `Action::Expand`, which breaks Windows UIA invocation on buttons.
    interactive(id, label.clone(), theme)
        .flex()
        .items_center()
        .gap_2()
        .child(div().id(arrow_id).child(if expanded {
            crate::icons::chevron_down()
        } else {
            crate::icons::chevron_right()
        }))
        .child(label)
        .on_click(move |_, w, c| on_change(&!expanded, w, c))
        .test_support()
}
