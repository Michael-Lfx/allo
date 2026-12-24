//! Standard titled dashboard / panel card container (`RenderOnce`).

use crate::prelude::*;
use crate::{ResolvedTheme, selectable};
use gpui::{
    AnyElement, App, ElementId, FontWeight, IntoElement, ParentElement,
    Refineable as _, RenderOnce, SharedString, StyleRefinement, Styled, Window,
    div, prelude::*, px,
};

/// Flat titled panel card container shared across dashboard and board bands.
///
/// Renders a `1px` hairline-bordered `theme.card()` surface with `14px` scaled
/// padding, an optional header row (selectable `13.5px` semibold title + inline
/// muted subtitle or custom `header_leading`, plus right-aligned `trailing`
/// slot), and arbitrary body children via [`ParentElement`].
#[derive(IntoElement)]
#[must_use]
pub struct PanelCard {
    id: Option<ElementId>,
    debug_selector: Option<SharedString>,
    title_id: ElementId,
    title: SharedString,
    subtitle_id: Option<ElementId>,
    subtitle: Option<SharedString>,
    header_leading: Option<AnyElement>,
    trailing: Option<AnyElement>,
    children: Vec<AnyElement>,
    style: StyleRefinement,
    theme_override: Option<ResolvedTheme>,
}

impl PanelCard {
    /// Creates a panel card with a titled header. Pass `""` when supplying a
    /// custom [`Self::header_leading`] or body-only card.
    #[track_caller]
    pub fn new(title: impl Into<SharedString>) -> Self {
        let title: SharedString = title.into();
        let caller = ElementId::CodeLocation(*std::panic::Location::caller());
        Self {
            id: None,
            debug_selector: None,
            title_id: (caller, title.clone()).into(),
            title,
            subtitle_id: None,
            subtitle: None,
            header_leading: None,
            trailing: None,
            children: Vec::new(),
            style: StyleRefinement::default(),
            theme_override: None,
        }
    }

    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = Some(id.into());
        self
    }

    pub fn debug_selector(mut self, key: impl Into<SharedString>) -> Self {
        self.debug_selector = Some(key.into());
        self
    }

    /// Sets an inline muted subtitle next to the title. Empty strings are omitted.
    #[track_caller]
    pub fn subtitle(mut self, value: impl Into<SharedString>) -> Self {
        let value: SharedString = value.into();
        let caller = ElementId::CodeLocation(*std::panic::Location::caller());
        self.subtitle_id = Some((caller, value.clone()).into());
        self.subtitle = (!value.is_empty()).then_some(value);
        self
    }

    /// Replaces the left header slot (title + subtitle) with custom header content.
    pub fn header_leading(mut self, element: impl IntoElement) -> Self {
        self.header_leading = Some(element.into_any_element());
        self
    }

    /// Sets the right-aligned header slot (controls, segmented switches, or tags).
    pub fn trailing(mut self, element: impl IntoElement) -> Self {
        self.trailing = Some(element.into_any_element());
        self
    }

    pub const fn theme(mut self, theme: ResolvedTheme) -> Self {
        self.theme_override = Some(theme);
        self
    }
}

impl Styled for PanelCard {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl ParentElement for PanelCard {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for PanelCard {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme_override.unwrap_or_else(|| cx.theme());
        let has_default_title = !self.title.is_empty();
        let (title_id, subtitle_id) = if let Some(id) = &self.id {
            (
                (id.clone(), "title").into(),
                (id.clone(), "subtitle").into(),
            )
        } else {
            (
                self.title_id.clone(),
                self.subtitle_id.unwrap_or(self.title_id),
            )
        };
        let leading_slot = if let Some(custom) = self.header_leading {
            Some(custom)
        } else if has_default_title || self.subtitle.is_some() {
            Some(
                h_flex()
                    .min_w_0()
                    .flex_wrap()
                    .gap(px(8.))
                    .when(has_default_title, |row| {
                        row.child(
                            div()
                                .text_size(theme.body_size())
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.ink())
                                .child(selectable::text(title_id, self.title)),
                        )
                    })
                    .when_some(self.subtitle, |row, subtitle| {
                        row.child(
                            div()
                                .text_size(theme.caption_size())
                                .text_color(theme.muted())
                                .child(selectable::text(subtitle_id, subtitle)),
                        )
                    })
                    .into_any_element(),
            )
        } else {
            None
        };

        let header = if leading_slot.is_some() || self.trailing.is_some() {
            Some(
                h_flex()
                    .w_full()
                    .flex_wrap()
                    .justify_between()
                    .gap(px(8.))
                    .children(leading_slot)
                    .children(self.trailing),
            )
        } else {
            None
        };

        let mut card = v_flex()
            .w_full()
            .p(theme.space(14.))
            .rounded(theme.radius_card())
            .border_1()
            .border_color(theme.hairline())
            .bg(theme.card())
            .gap(theme.space(10.))
            .children(header)
            .children(self.children);
        card.style().refine(&self.style);

        if let Some(id) = self.id {
            let mut stateful = card.id(id);
            if let Some(key) = self.debug_selector {
                stateful = stateful.debug_selector(move || key.to_string());
            }
            stateful.into_any_element()
        } else {
            if let Some(key) = self.debug_selector {
                card = card.debug_selector(move || key.to_string());
            }
            card.into_any_element()
        }
    }
}

impl std::fmt::Debug for PanelCard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PanelCard")
            .field("title", &self.title)
            .field("subtitle", &self.subtitle)
            .field("has_trailing", &self.trailing.is_some())
            .field("child_count", &self.children.len())
            .finish_non_exhaustive()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Context, Render, TestAppContext};

    #[gpui::test]
    fn panel_card_paints_header_trailing_and_body_children(
        cx: &mut TestAppContext,
    ) {
        struct PanelHarness;
        impl Render for PanelHarness {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<'_, Self>,
            ) -> impl IntoElement {
                div().w(px(520.)).h(px(260.)).child(
                    PanelCard::new("Overview")
                        .id("overview-card")
                        .debug_selector("panel-card-root")
                        .subtitle("Last 7 days")
                        .trailing(
                            div()
                                .debug_selector(|| "panel-trailing".to_owned())
                                .child("Tag"),
                        )
                        .child(
                            div()
                                .debug_selector(|| "panel-body".to_owned())
                                .child("Chart body"),
                        ),
                )
            }
        }

        let (_view, vcx) = cx.add_window_view(|_, _| PanelHarness);
        vcx.update(|window, cx| window.draw(cx).clear(cx));

        let card = vcx
            .debug_bounds("panel-card-root")
            .expect("panel card paints");
        let trailing = vcx
            .debug_bounds("panel-trailing")
            .expect("panel trailing paints");
        let body = vcx.debug_bounds("panel-body").expect("panel body paints");
        assert!(trailing.top() < body.top());
        assert!(body.bottom() <= card.bottom());
    }
}
