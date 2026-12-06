//! Layout patterns shared by settings and forms. Content is supplied by the caller.
use crate::prelude::*;
use crate::{InteractiveDiv, ResolvedTheme, Text, TextRole, Title, TitleLevel};
use gpui::StatefulInteractiveElement;
use gpui::{
    AnyElement, App, Div, ElementId, InteractiveElement, IntoElement,
    ParentElement, RenderOnce, Role, SharedString, Stateful, Styled, Window,
    div, linear, prelude::*,
};
use gpui_kit::component::{Icon, Sizable, Size, spinner::Spinner};

pub fn loading_status(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    theme: &ResolvedTheme,
) -> Stateful<Div> {
    let spinner = Spinner::new()
        .icon(Icon::default().data(include_bytes!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/assets/icons/loader-circle.svg"
        ))))
        .with_size(Size::Small)
        .color(theme.muted().into())
        .ease(linear);

    div()
        .id(id)
        .role(Role::Status)
        .flex()
        .items_center()
        .gap(theme.space(6.))
        .text_size(theme.caption_size())
        .text_color(theme.muted())
        .child(spinner)
        .child(label.into())
}

pub fn form_field(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    help: Option<SharedString>,
    error: Option<SharedString>,
    input: impl IntoElement,
    theme: &ResolvedTheme,
) -> Stateful<Div> {
    let id = id.into();
    let error_id: ElementId = (id.clone(), "error").into();
    let mut field = div()
        .id(id)
        .flex()
        .flex_col()
        .gap_1()
        .child(div().text_sm().text_color(theme.ink()).child(label.into()))
        .child(input);
    if let Some(help) = help {
        field =
            field.child(div().text_sm().text_color(theme.muted()).child(help));
    }
    if let Some(error) = error {
        field = field.child(
            div()
                .id(error_id)
                .role(Role::Alert)
                .text_sm()
                .text_color(theme.danger())
                .child(error),
        );
    }
    field
}
pub fn nav_item(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    icon: impl IntoElement,
    theme: &ResolvedTheme,
) -> InteractiveDiv {
    let label = label.into();
    crate::interactive(id, label.clone(), theme)
        .mx_2()
        .px(theme.space(8.))
        .py(theme.space(4.))
        .rounded(theme.radius_control())
        .flex()
        .items_center()
        .gap_2()
        .bg(if selected {
            theme.dock_selected()
        } else {
            theme.dock()
        })
        .when(!selected, |row| row.hover(|row| row.bg(theme.dock_hover())))
        .child(icon)
        .child(
            div()
                .font(crate::ui_font())
                .text_size(theme.body_size())
                .line_height(theme.control_line_height())
                .overflow_hidden()
                .whitespace_nowrap()
                .child(label),
        )
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NoticeKind {
    #[default]
    Info,
    Error,
}
pub fn notice(
    id: impl Into<ElementId>,
    message: impl Into<SharedString>,
    kind: NoticeKind,
    theme: &ResolvedTheme,
) -> Stateful<Div> {
    div()
        .id(id)
        .role(if kind == NoticeKind::Error {
            Role::Alert
        } else {
            Role::Status
        })
        .px_3()
        .py_2()
        .rounded(theme.radius_card())
        .bg(theme.soft())
        .font(crate::ui_font())
        .text_size(theme.body_size())
        .line_height(theme.control_line_height())
        .whitespace_normal()
        .text_color(if kind == NoticeKind::Error {
            theme.danger()
        } else {
            theme.muted()
        })
        .child(message.into())
}
#[derive(IntoElement)]
#[must_use]
pub struct EmptyState {
    title: SharedString,
    description: SharedString,
    icon: Option<AnyElement>,
    theme_override: Option<ResolvedTheme>,
}

impl EmptyState {
    pub fn new(
        title: impl Into<SharedString>,
        description: impl Into<SharedString>,
    ) -> Self {
        Self {
            title: title.into(),
            description: description.into(),
            icon: None,
            theme_override: None,
        }
    }

    pub fn icon(mut self, icon: impl IntoElement) -> Self {
        self.icon = Some(icon.into_any_element());
        self
    }

    pub const fn theme(mut self, theme: ResolvedTheme) -> Self {
        self.theme_override = Some(theme);
        self
    }
}

impl RenderOnce for EmptyState {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme_override.unwrap_or_else(|| cx.theme());
        let mut state = v_flex().items_center().justify_center().gap_3().p_6();
        if let Some(icon) = self.icon {
            state = state.child(div().text_color(theme.muted()).child(icon));
        }
        state
            .child(Title::new(TitleLevel::Section, self.title).theme(theme))
            .child(
                Text::new(TextRole::Body, self.description)
                    .theme(theme)
                    .whitespace_normal(),
            )
    }
}

impl std::fmt::Debug for EmptyState {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("EmptyState")
            .field("title", &self.title)
            .field("description", &self.description)
            .finish_non_exhaustive()
    }
}

/// Compact rounded status pill shared across boards, drawers, popovers, and modals.
pub fn status_pill(
    bg: gpui::Rgba,
    fg: gpui::Rgba,
    label: impl Into<SharedString>,
    leading: Option<AnyElement>,
) -> AnyElement {
    div()
        .flex_none()
        .px(gpui::px(8.))
        .py(gpui::px(2.))
        .rounded_full()
        .bg(bg)
        .flex()
        .items_center()
        .gap(gpui::px(5.))
        .children(leading)
        .child(
            div()
                .text_xs()
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(fg)
                .child(label.into()),
        )
        .into_any_element()
}
