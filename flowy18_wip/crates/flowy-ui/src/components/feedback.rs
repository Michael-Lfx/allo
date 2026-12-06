//! Layout patterns shared by settings and forms. Content is supplied by the caller.
use crate::prelude::*;
use crate::{InteractiveDiv, ResolvedTheme, Text, TextRole, Title, TitleLevel};
use gpui::StatefulInteractiveElement;
use gpui::{
    AnyElement, App, Div, ElementId, FontWeight, InteractiveElement,
    IntoElement, ParentElement, Refineable as _, RenderOnce, Rgba, Role,
    SharedString, Stateful, StyleRefinement, Styled, Window, div, linear,
    prelude::*, px,
};
use gpui_kit::base::TestSupportExt as _;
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

/// Inline status or error notice banner (`RenderOnce`).
#[derive(IntoElement)]
#[must_use]
pub struct Notice {
    id: ElementId,
    title: Option<SharedString>,
    message: SharedString,
    error: bool,
    single_line: bool,
    role_override: Option<Role>,
    aria_label: Option<SharedString>,
    bordered: bool,
    icon: Option<AnyElement>,
    trailing: Option<AnyElement>,
    debug_selector: Option<SharedString>,
    style: StyleRefinement,
    theme_override: Option<ResolvedTheme>,
}

impl Notice {
    pub fn new(
        id: impl Into<ElementId>,
        message: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            title: None,
            message: message.into(),
            error: false,
            single_line: false,
            role_override: None,
            aria_label: None,
            bordered: false,
            icon: None,
            trailing: None,
            debug_selector: None,
            style: StyleRefinement::default(),
            theme_override: None,
        }
    }

    pub const fn error(mut self) -> Self {
        self.error = true;
        self
    }

    /// Keeps the message on a single truncated line instead of wrapping.
    pub const fn single_line(mut self) -> Self {
        self.single_line = true;
        self
    }

    pub fn title(mut self, title: impl Into<SharedString>) -> Self {
        let value = title.into();
        self.title = (!value.is_empty()).then_some(value);
        self
    }

    pub const fn role(mut self, role: Role) -> Self {
        self.role_override = Some(role);
        self
    }

    pub fn aria_label(mut self, label: impl Into<SharedString>) -> Self {
        self.aria_label = Some(label.into());
        self
    }

    pub const fn bordered(mut self) -> Self {
        self.bordered = true;
        self
    }

    pub fn icon(mut self, icon: impl IntoElement) -> Self {
        self.icon = Some(icon.into_any_element());
        self
    }

    pub fn trailing(mut self, trailing: impl IntoElement) -> Self {
        self.trailing = Some(trailing.into_any_element());
        self
    }

    pub fn debug_selector(mut self, key: impl Into<SharedString>) -> Self {
        self.debug_selector = Some(key.into());
        self
    }

    pub const fn theme(mut self, theme: ResolvedTheme) -> Self {
        self.theme_override = Some(theme);
        self
    }
}

impl Styled for Notice {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Notice {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme_override.unwrap_or_else(|| cx.theme());
        let role = self.role_override.unwrap_or(if self.error {
            Role::Alert
        } else {
            Role::Status
        });
        let text_color = if self.error {
            theme.danger()
        } else {
            theme.muted()
        };
        let border_color = if self.error {
            theme.danger()
        } else {
            theme.hairline()
        };
        let title_id: ElementId = (self.id.clone(), "title").into();
        let message_id: ElementId = (self.id.clone(), "message").into();
        let selectable_message =
            crate::selectable::text(message_id, self.message.clone());

        let mut box_el = div()
            .id(self.id)
            .role(role)
            .when_some(self.aria_label, StatefulInteractiveElement::aria_label)
            .px_3()
            .py_2()
            .rounded(theme.radius_card())
            .bg(theme.soft())
            .when(self.bordered, |el| el.border_1().border_color(border_color))
            .font(crate::ui_font())
            .text_size(theme.body_size())
            .line_height(theme.control_line_height())
            .when(!self.single_line, Styled::whitespace_normal)
            .text_color(text_color);

        if self.icon.is_none()
            && self.trailing.is_none()
            && self.title.is_none()
        {
            if self.single_line {
                box_el = box_el
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .truncate()
                    .child(selectable_message);
            } else {
                box_el = box_el.child(selectable_message);
            }
        } else {
            let text_col = if let Some(title) = self.title {
                v_flex()
                    .flex_fill()
                    .gap(px(2.))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(if self.error {
                                theme.danger()
                            } else {
                                theme.ink()
                            })
                            .child(crate::selectable::text(title_id, title)),
                    )
                    .when(!self.message.is_empty(), |col| {
                        col.child(
                            div()
                                .when(
                                    !self.single_line,
                                    Styled::whitespace_normal,
                                )
                                .when(self.single_line, |el| {
                                    el.overflow_hidden()
                                        .whitespace_nowrap()
                                        .truncate()
                                })
                                .child(selectable_message),
                        )
                    })
                    .into_any_element()
            } else {
                div()
                    .flex_1()
                    .min_w_0()
                    .when(!self.single_line, Styled::whitespace_normal)
                    .when(self.single_line, |el| {
                        el.overflow_hidden().whitespace_nowrap().truncate()
                    })
                    .child(selectable_message)
                    .into_any_element()
            };

            box_el = box_el
                .flex()
                .items_center()
                .justify_between()
                .gap(theme.space(10.))
                .child(
                    h_flex()
                        .flex_fill()
                        .gap(theme.space(8.))
                        .when_some(self.icon, |row, icon| {
                            row.child(div().flex_none().child(icon))
                        })
                        .child(text_col),
                )
                .when_some(self.trailing, |row, trailing| {
                    row.child(h_flex().flex_none().gap(px(4.)).child(trailing))
                });
        }

        box_el.style().refine(&self.style);
        if let Some(key) = self.debug_selector {
            box_el = box_el.debug_selector(move || key.to_string());
        }
        box_el.test_support()
    }
}

impl std::fmt::Debug for Notice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Notice")
            .field("id", &self.id)
            .field("title", &self.title)
            .field("message", &self.message)
            .field("error", &self.error)
            .field("single_line", &self.single_line)
            .field("bordered", &self.bordered)
            .finish_non_exhaustive()
    }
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

/// Semantic color tone for [`StatusPill`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PillTone {
    #[default]
    Neutral,
    Active,
    Success,
    Warning,
    Danger,
}

impl PillTone {
    fn resolve(self, theme: ResolvedTheme) -> (Rgba, Rgba) {
        match self {
            Self::Neutral => (theme.soft(), theme.muted()),
            Self::Active => (theme.status_active_bg(), theme.status_active()),
            Self::Success => {
                (theme.status_verified_bg(), theme.status_verified())
            }
            Self::Warning => {
                (theme.status_attention_bg(), theme.status_attention())
            }
            Self::Danger => (theme.danger_bg(), theme.danger()),
        }
    }
}

/// Compact rounded status pill shared across boards, drawers, popovers, and modals (`RenderOnce`).
#[derive(IntoElement)]
#[must_use]
pub struct StatusPill {
    label: SharedString,
    tone: PillTone,
    custom_colors: Option<(Rgba, Rgba)>,
    border_color: Option<Rgba>,
    compact: bool,
    leading: Option<AnyElement>,
    debug_selector: Option<SharedString>,
    style: StyleRefinement,
    theme_override: Option<ResolvedTheme>,
}

impl StatusPill {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            tone: PillTone::Neutral,
            custom_colors: None,
            border_color: None,
            compact: false,
            leading: None,
            debug_selector: None,
            style: StyleRefinement::default(),
            theme_override: None,
        }
    }

    pub const fn tone(mut self, tone: PillTone) -> Self {
        self.tone = tone;
        self
    }

    pub const fn active(self) -> Self {
        self.tone(PillTone::Active)
    }

    pub const fn success(self) -> Self {
        self.tone(PillTone::Success)
    }

    pub const fn warning(self) -> Self {
        self.tone(PillTone::Warning)
    }

    pub const fn danger(self) -> Self {
        self.tone(PillTone::Danger)
    }

    pub const fn colors(mut self, bg: Rgba, fg: Rgba) -> Self {
        self.custom_colors = Some((bg, fg));
        self
    }

    pub const fn bordered(mut self, color: Rgba) -> Self {
        self.border_color = Some(color);
        self
    }

    pub const fn compact(mut self) -> Self {
        self.compact = true;
        self
    }

    pub fn leading(mut self, leading: impl IntoElement) -> Self {
        self.leading = Some(leading.into_any_element());
        self
    }

    pub fn debug_selector(mut self, key: impl Into<SharedString>) -> Self {
        self.debug_selector = Some(key.into());
        self
    }

    pub const fn theme(mut self, theme: ResolvedTheme) -> Self {
        self.theme_override = Some(theme);
        self
    }
}

impl Styled for StatusPill {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for StatusPill {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme_override.unwrap_or_else(|| cx.theme());
        let (bg, fg) = self
            .custom_colors
            .unwrap_or_else(|| self.tone.resolve(theme));
        let (pad_x, pad_y) = if self.compact {
            (px(6.), px(1.))
        } else {
            (px(8.), px(2.))
        };
        let mut pill = h_flex()
            .flex_none()
            .px(pad_x)
            .py(pad_y)
            .rounded_full()
            .bg(bg)
            .when_some(self.border_color, |el, color| {
                el.border_1().border_color(color)
            })
            .gap(px(5.))
            .font(crate::ui_font())
            .text_size(theme.caption_size())
            .font_weight(FontWeight::MEDIUM)
            .text_color(fg)
            .children(self.leading)
            .child(self.label);
        pill.style().refine(&self.style);
        if let Some(key) = self.debug_selector {
            pill = pill.debug_selector(move || key.to_string());
        }
        pill
    }
}

impl std::fmt::Debug for StatusPill {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StatusPill")
            .field("label", &self.label)
            .field("tone", &self.tone)
            .field("compact", &self.compact)
            .field("has_leading", &self.leading.is_some())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Context, Render, TestAppContext, accesskit};
    use gpui_kit::test::TestQueryExt as _;

    #[gpui::test]
    fn notice_and_status_pill_render_roles_and_selectors(
        cx: &mut TestAppContext,
    ) {
        struct FeedbackHarness;
        impl Render for FeedbackHarness {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<'_, Self>,
            ) -> impl IntoElement {
                v_flex()
                    .w(px(480.))
                    .gap_2()
                    .child(
                        Notice::new("info-note", "Local only")
                            .bordered()
                            .aria_label("Local only notice")
                            .debug_selector("notice-info"),
                    )
                    .child(
                        Notice::new("err-note", "Sync failed")
                            .error()
                            .bordered()
                            .title("Error title")
                            .aria_label("Sync failed alert")
                            .icon(crate::icons::circle_alert().size(px(14.)))
                            .trailing(div().child("Retry"))
                            .debug_selector("notice-err"),
                    )
                    .child(
                        Notice::new(
                            "single-line-note",
                            "Very long single line draft recovery preview text that should stay on one line without wrapping taller than the bar",
                        )
                        .bordered()
                        .single_line()
                        .trailing(div().child("Restore"))
                        .debug_selector("notice-single-line")
                        .w(px(220.)),
                    )
                    .child(
                        StatusPill::new("Active")
                            .active()
                            .compact()
                            .debug_selector("pill-active"),
                    )
                    .child(
                        StatusPill::new("Tiny")
                            .compact()
                            .colors(
                                ResolvedTheme::default().soft(),
                                ResolvedTheme::default().ink(),
                            )
                            .bordered(ResolvedTheme::default().hairline())
                            .text_size(px(9.5))
                            .font_weight(FontWeight::NORMAL)
                            .debug_selector("pill-custom"),
                    )
            }
        }

        let (_view, vcx) = cx.add_window_view(|_, _| FeedbackHarness);
        vcx.update(|window, cx| window.draw(cx).clear(cx));

        assert!(vcx.debug_bounds("notice-info").is_some());
        assert!(vcx.debug_bounds("notice-err").is_some());
        let single = vcx
            .debug_bounds("notice-single-line")
            .expect("single-line notice paints");
        assert!(
            single.size.height <= px(44.),
            "single_line Notice must stay single-line; got {single:?}"
        );
        let active_pill =
            vcx.debug_bounds("pill-active").expect("active pill paints");
        let custom_pill = vcx
            .debug_bounds("pill-custom")
            .expect("custom tiny pill paints");
        assert!(
            custom_pill.size.height <= active_pill.size.height,
            "Styled text_size(9.5) on StatusPill must take effect; tiny={custom_pill:?}, active={active_pill:?}"
        );
        vcx.update(|window, _| {
            let info = window
                .find_all_by_label("Local only notice")
                .into_iter()
                .find(gpui_kit::test::ElementSnapshot::visible)
                .expect("info notice visible");
            assert_eq!(info.role(), Some(accesskit::Role::Status));
            let err = window
                .find_all_by_label("Sync failed alert")
                .into_iter()
                .find(gpui_kit::test::ElementSnapshot::visible)
                .expect("error notice visible");
            assert_eq!(err.role(), Some(accesskit::Role::Alert));
        });
    }
}
