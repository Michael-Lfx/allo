//! Structural dividers, flat setting rows, and object cards.
use crate::prelude::*;
use crate::{ResolvedTheme, interactive, selectable, ui_font};
use gpui::{
    AnyElement, App, ClickEvent, Div, ElementId, FontWeight, IntoElement,
    ParentElement, Refineable as _, RenderOnce, Rgba, SharedString,
    StyleRefinement, Styled, Window, div, prelude::*, px,
};

type CardClick = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// Single-pixel structural hairline divider (`RenderOnce`).
#[derive(Clone, Copy, Debug, IntoElement)]
#[must_use]
pub struct Divider {
    vertical: bool,
    theme_override: Option<ResolvedTheme>,
}

impl Divider {
    pub const fn theme(mut self, theme: ResolvedTheme) -> Self {
        self.theme_override = Some(theme);
        self
    }
}

impl RenderOnce for Divider {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme_override.unwrap_or_else(|| cx.theme());
        if self.vertical {
            div().w(px(1.)).h_full().flex_none().bg(theme.hairline())
        } else {
            div().w_full().h(px(1.)).flex_none().bg(theme.hairline())
        }
    }
}

/// Single-pixel horizontal structural hairline divider.
pub const fn h_divider() -> Divider {
    Divider {
        vertical: false,
        theme_override: None,
    }
}

/// Single-pixel vertical structural hairline divider.
pub const fn v_divider() -> Divider {
    Divider {
        vertical: true,
        theme_override: None,
    }
}

/// Flat setting row: left title + optional muted helper copy, right vertically
/// centered control slot, with zero nested card chrome.
#[derive(IntoElement)]
#[must_use]
pub struct SettingRow {
    title_id: ElementId,
    description_id: Option<ElementId>,
    title: SharedString,
    description: Option<SharedString>,
    control: AnyElement,
    top_divider: bool,
    theme_override: Option<ResolvedTheme>,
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
            theme_override: None,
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

    pub const fn theme(mut self, theme: ResolvedTheme) -> Self {
        self.theme_override = Some(theme);
        self
    }
}

impl RenderOnce for SettingRow {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme_override.unwrap_or_else(|| cx.theme());
        let helper_size = theme.helper_size();
        let description = self.description;
        let description_id =
            self.description_id.unwrap_or_else(|| self.title_id.clone());
        let row = h_flex()
            .w_full()
            .justify_between()
            .gap(px(24.))
            .py(px(12.))
            .child(
                v_flex()
                    .flex_fill()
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
            .child(h_flex().flex_none().child(self.control));

        if self.top_divider {
            v_flex().w_full().child(h_divider().theme(theme)).child(row)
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
#[derive(IntoElement)]
#[must_use]
pub struct SettingSection {
    title_id: ElementId,
    description_id: Option<ElementId>,
    title: SharedString,
    description: Option<SharedString>,
    top_divider: bool,
    divided_rows: bool,
    rows: Vec<AnyElement>,
    theme_override: Option<ResolvedTheme>,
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
            theme_override: None,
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

    pub const fn theme(mut self, theme: ResolvedTheme) -> Self {
        self.theme_override = Some(theme);
        self
    }
}

impl ParentElement for SettingSection {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.rows.extend(elements);
    }
}

impl RenderOnce for SettingSection {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme_override.unwrap_or_else(|| cx.theme());
        let helper_size = theme.helper_size();
        let mut body = v_flex().w_full();
        for (index, row) in self.rows.into_iter().enumerate() {
            if self.divided_rows && index > 0 {
                body = body.child(h_divider().theme(theme));
            }
            body = body.child(row);
        }

        let title = self.title;
        let title_id = self.title_id;
        let description = self.description;
        let description_id =
            self.description_id.unwrap_or_else(|| title_id.clone());
        let section = v_flex()
            .w_full()
            .py(px(16.))
            .when(!title.is_empty() || description.is_some(), |s| {
                s.child(
                    v_flex()
                        .w_full()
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
            v_flex()
                .w_full()
                .child(h_divider().theme(theme))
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
/// optional trailing status/action slot. Attach [`Clickable::on_click`] (plus
/// [`Self::id`] / [`Self::a11y_label`]) for an interactive clickable card.
#[derive(IntoElement)]
#[must_use]
pub struct ObjectCard {
    id: Option<ElementId>,
    a11y_label: Option<SharedString>,
    aria_description: Option<SharedString>,
    debug_selector: Option<SharedString>,
    title_id: ElementId,
    description_id: Option<ElementId>,
    title: SharedString,
    description: Option<SharedString>,
    icon: Option<AnyElement>,
    icon_bg: Option<Rgba>,
    trailing: Option<AnyElement>,
    footer: Option<AnyElement>,
    style: StyleRefinement,
    theme_override: Option<ResolvedTheme>,
    on_click: Option<CardClick>,
}

impl ObjectCard {
    /// Creates a card. Title selection id defaults to this call site.
    #[track_caller]
    pub fn new(title: impl Into<SharedString>) -> Self {
        let title: SharedString = title.into();
        let caller = ElementId::CodeLocation(*std::panic::Location::caller());
        Self {
            id: None,
            a11y_label: None,
            aria_description: None,
            debug_selector: None,
            title_id: (caller, title.clone()).into(),
            description_id: None,
            title,
            description: None,
            icon: None,
            icon_bg: None,
            trailing: None,
            footer: None,
            style: StyleRefinement::default(),
            theme_override: None,
            on_click: None,
        }
    }

    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = Some(id.into());
        self
    }

    pub fn a11y_label(mut self, label: impl Into<SharedString>) -> Self {
        self.a11y_label = Some(label.into());
        self
    }

    pub fn aria_description(mut self, desc: impl Into<SharedString>) -> Self {
        self.aria_description = Some(desc.into());
        self
    }

    pub fn debug_selector(mut self, key: impl Into<SharedString>) -> Self {
        self.debug_selector = Some(key.into());
        self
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

    pub const fn theme(mut self, theme: ResolvedTheme) -> Self {
        self.theme_override = Some(theme);
        self
    }

    fn build_inner(self, theme: ResolvedTheme) -> Div {
        let helper_size = theme.helper_size();
        let desc_lh = helper_size * 1.5;
        let badge_bg = self.icon_bg.unwrap_or_else(|| theme.soft());
        let description = self.description;
        let description_id =
            self.description_id.unwrap_or_else(|| self.title_id.clone());

        let main_row = h_flex()
            .w_full()
            .gap(px(12.))
            .when_some(self.icon, |row, icon| {
                row.child(
                    h_flex()
                        .size(px(36.))
                        .flex_none()
                        .rounded(theme.radius_tile())
                        .bg(badge_bg)
                        .text_color(theme.ink())
                        .justify_center()
                        .child(icon),
                )
            })
            .child(
                v_flex()
                    .flex_fill()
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
                row.child(h_flex().flex_none().gap(px(8.)).child(trailing))
            });

        v_flex()
            .w_full()
            .gap(px(8.))
            .child(main_row)
            .when_some(self.footer, ParentElement::child)
    }
}

impl Styled for ObjectCard {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl Clickable for ObjectCard {
    fn on_click(
        mut self,
        listener: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Box::new(listener));
        self
    }
}

fn finish_card<
    E: Styled + gpui::InteractiveElement + ParentElement + IntoElement,
>(
    card: E,
    theme: ResolvedTheme,
    inner: Div,
    style: &StyleRefinement,
    debug_selector: Option<SharedString>,
) -> AnyElement {
    let mut card = card
        .w_full()
        .rounded(theme.radius_card())
        .border_1()
        .border_color(theme.hairline())
        .bg(theme.card())
        .p(px(12.))
        .overflow_hidden()
        .child(inner);
    card.style().refine(style);
    if let Some(key) = debug_selector {
        card = card.debug_selector(move || key.to_string());
    }
    card.into_any_element()
}

impl RenderOnce for ObjectCard {
    fn render(
        mut self,
        _window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement {
        let theme = self.theme_override.unwrap_or_else(|| cx.theme());
        let style = std::mem::take(&mut self.style);
        let debug_selector = self.debug_selector.take();
        let aria_description = self.aria_description.take();
        let fallback_id: ElementId = (self.title_id.clone(), "card").into();
        if let Some(on_click) = self.on_click.take() {
            let id = self.id.take().unwrap_or(fallback_id);
            let a11y_label =
                self.a11y_label.take().unwrap_or_else(|| self.title.clone());
            let hover_border = theme.control_border_hover();
            let hover_bg = theme.hover_bg();
            let mut card = interactive(id, a11y_label, &theme)
                .hover(move |s| s.border_color(hover_border).bg(hover_bg))
                .on_click(on_click);
            if let Some(desc) = aria_description {
                card = card.aria_description(desc);
            }
            finish_card(
                card,
                theme,
                self.build_inner(theme),
                &style,
                debug_selector,
            )
        } else if let Some(id) = self
            .id
            .take()
            .or_else(|| aria_description.is_some().then_some(fallback_id))
        {
            let mut card = div().id(id);
            if let Some(desc) = aria_description {
                card = card.aria_description(desc);
            }
            finish_card(
                card,
                theme,
                self.build_inner(theme),
                &style,
                debug_selector,
            )
        } else {
            finish_card(
                div(),
                theme,
                self.build_inner(theme),
                &style,
                debug_selector,
            )
        }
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
