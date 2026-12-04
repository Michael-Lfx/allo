//! Structural dividers, flat setting rows, and object cards.
use crate::{InteractiveDiv, ResolvedTheme, interactive, selectable, ui_font};
use gpui::{
    AnyElement, App, ClickEvent, Div, ElementId, FontWeight, IntoElement,
    ParentElement, Rgba, SharedString, Styled, Window, div, prelude::*, px,
};

/// Single-pixel horizontal structural hairline divider.
#[must_use]
pub fn h_divider(theme: &ResolvedTheme) -> Div {
    div().w_full().h(px(1.)).flex_none().bg(theme.hairline())
}

/// Single-pixel vertical structural hairline divider.
#[must_use]
pub fn v_divider(theme: &ResolvedTheme) -> Div {
    div().w(px(1.)).h_full().flex_none().bg(theme.hairline())
}

/// Flat setting row: left title + optional muted helper copy, right vertically
/// centered control slot, with zero nested card chrome.
#[must_use]
pub struct SettingRow {
    title_id: ElementId,
    description_id: Option<ElementId>,
    title: SharedString,
    description: Option<SharedString>,
    control: AnyElement,
    top_divider: bool,
}

impl SettingRow {
    /// Creates a row. Title selection id defaults to this call site.
    #[track_caller]
    pub fn new(
        title: impl Into<SharedString>,
        control: impl IntoElement,
    ) -> Self {
        let title: SharedString = title.into();
        let caller = ElementId::CodeLocation(*std::panic::Location::caller());
        Self {
            title_id: (caller, title.clone()).into(),
            description_id: None,
            title,
            description: None,
            control: control.into_any_element(),
            top_divider: false,
        }
    }

    /// Sets muted helper copy under the title. Selection id defaults to this
    /// call site plus the description text, so helper rows from one builder
    /// stay unique.
    #[track_caller]
    pub fn description(mut self, value: impl Into<SharedString>) -> Self {
        let value: SharedString = value.into();
        let caller = ElementId::CodeLocation(*std::panic::Location::caller());
        self.description_id = Some((caller, value.clone()).into());
        self.description = (!value.is_empty()).then_some(value);
        self
    }

    /// Prepends a 1px hairline divider above the row when rendered standalone.
    pub const fn top_divider(mut self) -> Self {
        self.top_divider = true;
        self
    }

    #[must_use]
    pub fn render(self, theme: &ResolvedTheme) -> Div {
        let helper_size = theme.helper_size();
        let description = self.description;
        let description_id =
            self.description_id.unwrap_or_else(|| self.title_id.clone());
        let row = div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(24.))
            .py(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .font(ui_font())
                            .text_size(theme.body_size())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.ink())
                            .cursor_text()
                            .child(selectable::text(self.title_id, self.title)),
                    )
                    .when_some(description, |col, desc| {
                        col.child(
                            div()
                                .font(ui_font())
                                .text_size(helper_size)
                                .line_height(helper_size * 1.5)
                                .text_color(theme.muted())
                                .whitespace_normal()
                                .cursor_text()
                                .child(selectable::text(description_id, desc)),
                        )
                    }),
            )
            .child(div().flex_none().flex().items_center().child(self.control));

        if self.top_divider {
            div()
                .w_full()
                .flex()
                .flex_col()
                .child(h_divider(theme))
                .child(row)
        } else {
            row
        }
    }
}

impl std::fmt::Debug for SettingRow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SettingRow")
            .field("title", &self.title)
            .field("description", &self.description)
            .field("top_divider", &self.top_divider)
            .finish_non_exhaustive()
    }
}

/// Flat setting section grouping [`SettingRow`] items under a section title
/// separated by 1px [`h_divider`] rules rather than nested cards.
#[must_use]
pub struct SettingSection {
    title_id: ElementId,
    description_id: Option<ElementId>,
    title: SharedString,
    description: Option<SharedString>,
    top_divider: bool,
    divided_rows: bool,
    rows: Vec<AnyElement>,
}

impl SettingSection {
    /// Creates a section. Title selection id defaults to this call site.
    #[track_caller]
    pub fn new(title: impl Into<SharedString>) -> Self {
        let title: SharedString = title.into();
        let caller = ElementId::CodeLocation(*std::panic::Location::caller());
        Self {
            title_id: (caller, title.clone()).into(),
            description_id: None,
            title,
            description: None,
            top_divider: false,
            divided_rows: true,
            rows: Vec::new(),
        }
    }

    /// Sets muted helper copy under the section title.
    #[track_caller]
    pub fn description(mut self, value: impl Into<SharedString>) -> Self {
        let value: SharedString = value.into();
        let caller = ElementId::CodeLocation(*std::panic::Location::caller());
        self.description_id = Some((caller, value.clone()).into());
        self.description = (!value.is_empty()).then_some(value);
        self
    }

    /// Prepends a 1px hairline divider above this section.
    pub const fn top_divider(mut self) -> Self {
        self.top_divider = true;
        self
    }

    /// Controls whether 1px [`h_divider`] lines separate sibling rows (default `true`).
    pub const fn divided_rows(mut self, value: bool) -> Self {
        self.divided_rows = value;
        self
    }

    pub fn child(mut self, row: impl IntoElement) -> Self {
        self.rows.push(row.into_any_element());
        self
    }

    pub fn children(
        mut self,
        rows: impl IntoIterator<Item = impl IntoElement>,
    ) -> Self {
        self.rows
            .extend(rows.into_iter().map(IntoElement::into_any_element));
        self
    }

    #[must_use]
    pub fn render(self, theme: &ResolvedTheme) -> Div {
        let helper_size = theme.helper_size();
        let mut body = div().w_full().flex().flex_col();
        for (index, row) in self.rows.into_iter().enumerate() {
            if self.divided_rows && index > 0 {
                body = body.child(h_divider(theme));
            }
            body = body.child(row);
        }

        let title = self.title;
        let title_id = self.title_id;
        let description = self.description;
        let description_id =
            self.description_id.unwrap_or_else(|| title_id.clone());
        let section = div()
            .w_full()
            .flex()
            .flex_col()
            .py(px(16.))
            .when(!title.is_empty() || description.is_some(), |s| {
                s.child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .pb(px(8.))
                        .when(!title.is_empty(), |hdr| {
                            hdr.child(
                                div()
                                    .font(ui_font())
                                    .text_size(theme.section_title_size())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.ink())
                                    .cursor_text()
                                    .child(selectable::text(
                                        title_id.clone(),
                                        title,
                                    )),
                            )
                        })
                        .when_some(description, |hdr, desc| {
                            hdr.child(
                                div()
                                    .font(ui_font())
                                    .text_size(helper_size)
                                    .line_height(helper_size * 1.5)
                                    .text_color(theme.muted())
                                    .whitespace_normal()
                                    .cursor_text()
                                    .child(selectable::text(
                                        description_id,
                                        desc,
                                    )),
                            )
                        }),
                )
            })
            .child(body);

        if self.top_divider {
            div()
                .w_full()
                .flex()
                .flex_col()
                .child(h_divider(theme))
                .child(section)
        } else {
            section
        }
    }
}

impl std::fmt::Debug for SettingSection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SettingSection")
            .field("title", &self.title)
            .field("description", &self.description)
            .field("top_divider", &self.top_divider)
            .field("divided_rows", &self.divided_rows)
            .field("row_count", &self.rows.len())
            .finish_non_exhaustive()
    }
}

/// Light object card for independent multi-attribute items.
///
/// Uses `12px` radius, `1px` hairline border, `12px` padding, a `36x36`
/// `radius_tile()` icon badge, title + 2-line clamped description, and an
/// optional trailing status/action slot.
#[must_use]
pub struct ObjectCard {
    title_id: ElementId,
    description_id: Option<ElementId>,
    title: SharedString,
    description: Option<SharedString>,
    icon: Option<AnyElement>,
    icon_bg: Option<Rgba>,
    trailing: Option<AnyElement>,
    footer: Option<AnyElement>,
}

impl ObjectCard {
    /// Creates a card. Title selection id defaults to this call site.
    #[track_caller]
    pub fn new(title: impl Into<SharedString>) -> Self {
        let title: SharedString = title.into();
        let caller = ElementId::CodeLocation(*std::panic::Location::caller());
        Self {
            title_id: (caller, title.clone()).into(),
            description_id: None,
            title,
            description: None,
            icon: None,
            icon_bg: None,
            trailing: None,
            footer: None,
        }
    }

    /// Sets the two-line clamped description. Selection id defaults to this
    /// call site plus the description text.
    #[track_caller]
    pub fn description(mut self, value: impl Into<SharedString>) -> Self {
        let value: SharedString = value.into();
        let caller = ElementId::CodeLocation(*std::panic::Location::caller());
        self.description_id = Some((caller, value.clone()).into());
        self.description = (!value.is_empty()).then_some(value);
        self
    }

    pub fn icon(mut self, value: impl IntoElement) -> Self {
        self.icon = Some(value.into_any_element());
        self
    }

    pub const fn icon_bg(mut self, color: Rgba) -> Self {
        self.icon_bg = Some(color);
        self
    }

    pub fn trailing(mut self, value: impl IntoElement) -> Self {
        self.trailing = Some(value.into_any_element());
        self
    }

    pub fn footer(mut self, value: impl IntoElement) -> Self {
        self.footer = Some(value.into_any_element());
        self
    }

    fn build_inner(self, theme: ResolvedTheme) -> Div {
        let helper_size = theme.helper_size();
        let desc_lh = helper_size * 1.5;
        let badge_bg = self.icon_bg.unwrap_or_else(|| theme.soft());
        let description = self.description;
        let description_id =
            self.description_id.unwrap_or_else(|| self.title_id.clone());

        let main_row = div()
            .w_full()
            .flex()
            .items_center()
            .gap(px(12.))
            .when_some(self.icon, |row, icon| {
                row.child(
                    div()
                        .size(px(36.))
                        .flex_none()
                        .rounded(theme.radius_tile())
                        .bg(badge_bg)
                        .text_color(theme.ink())
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .font(ui_font())
                            .text_size(theme.body_size())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.ink())
                            .whitespace_nowrap()
                            .truncate()
                            .cursor_text()
                            .child(selectable::text(self.title_id, self.title)),
                    )
                    .when_some(description, |col, desc| {
                        col.child(
                            div()
                                .font(ui_font())
                                .text_size(helper_size)
                                .line_height(desc_lh)
                                .max_h(desc_lh * 2.)
                                .overflow_hidden()
                                .text_color(theme.muted())
                                .whitespace_normal()
                                .cursor_text()
                                .child(selectable::text(description_id, desc)),
                        )
                    }),
            )
            .when_some(self.trailing, |row, trailing| {
                row.child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(trailing),
                )
            });

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(main_row)
            .when_some(self.footer, ParentElement::child)
    }

    /// Renders a static object card shell (for cards whose trailing slot holds
    /// the interactive actions).
    #[must_use]
    pub fn render(self, theme: &ResolvedTheme) -> Div {
        div()
            .w_full()
            .rounded(theme.radius_card())
            .border_1()
            .border_color(theme.hairline())
            .bg(theme.card())
            .p(px(12.))
            .overflow_hidden()
            .child(self.build_inner(*theme))
    }

    /// Renders a clickable object card surface with focus ring and hover feedback.
    pub fn render_interactive(
        self,
        id: impl Into<ElementId>,
        a11y_label: impl Into<SharedString>,
        theme: &ResolvedTheme,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> InteractiveDiv {
        let hover_border = theme.control_border_hover();
        let hover_bg = theme.soft();
        interactive(id, a11y_label, theme)
            .w_full()
            .rounded(theme.radius_card())
            .border_1()
            .border_color(theme.hairline())
            .bg(theme.card())
            .p(px(12.))
            .overflow_hidden()
            .hover(move |style| style.border_color(hover_border).bg(hover_bg))
            .on_click(on_click)
            .child(self.build_inner(*theme))
    }
}

impl std::fmt::Debug for ObjectCard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ObjectCard")
            .field("title", &self.title)
            .field("description", &self.description)
            .field("has_icon", &self.icon.is_some())
            .field("has_trailing", &self.trailing.is_some())
            .field("has_footer", &self.footer.is_some())
            .finish_non_exhaustive()
    }
}
