//! Persistent full-access marker: icon plus text, never color alone.

use flowy_ui as theme;
use gpui::{
    AnyElement, ElementId, IntoElement, SharedString, div, prelude::*, px,
};

/// Compact attention chip used on the chat header, task rows, and background
/// work cards while the effective mode is full access.
pub fn full_access_chip(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    theme: theme::ResolvedTheme,
) -> AnyElement {
    let element_id: ElementId = id.into();
    div()
        .id(element_id)
        .flex_none()
        .flex()
        .items_center()
        .gap(px(4.))
        .px(theme.space(6.))
        .h(theme.control_height(theme::ControlSize::Small))
        .rounded(theme.radius_pill())
        .bg(theme.status_attention_bg())
        .text_color(theme.status_attention())
        .text_size(theme.caption_size())
        .child(theme::icons::shield_check().size(px(12.)))
        .child(label.into())
        .into_any_element()
}
