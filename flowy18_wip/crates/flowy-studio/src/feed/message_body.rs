//! Shared AI body. Hosts own sanitization, empty rows and message actions.

use flowy_i18n::I18n;
use flowy_ui::ResolvedTheme;
use gpui::{ElementId, div, prelude::*};

use crate::markdown;

pub fn assistant_body(
    id: impl Into<ElementId>,
    display_text: &str,
    streaming: bool,
    theme: ResolvedTheme,
    i18n: &I18n,
) -> impl IntoElement {
    // Scope Markdown's local block and control IDs to this message.
    div()
        .id(id)
        .w_full()
        .min_w_0()
        .text_sm()
        .whitespace_normal()
        .child(if streaming {
            markdown::render_streaming(display_text, theme, i18n)
        } else {
            markdown::render(display_text, theme, i18n)
        })
}
