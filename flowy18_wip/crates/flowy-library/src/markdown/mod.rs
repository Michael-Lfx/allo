//! Bounded Markdown display for settled and streaming assistant text. The
//! source stays in the conversation record; rendering has no file or network
//! side effects.

mod ast;
mod blocks;
mod inline;
#[cfg(test)]
mod tests;

use ast::{parse, parse_cached};
use blocks::Renderer;
use flowy_i18n::I18n;
use flowy_ui::ResolvedTheme;
use gpui::{Div, div, prelude::*};
use inline::close_unclosed_fence;

const MAX_STREAMING_BYTES: usize = 16 * 1024;

pub fn render(source: &str, theme: ResolvedTheme, i18n: &I18n) -> Div {
    let renderer = Renderer::new(&theme, i18n, true);
    let body = if let Some(nodes) = parse_cached(source) {
        renderer.blocks(&nodes)
    } else {
        div()
            .w_full()
            .min_w_0()
            .whitespace_normal()
            .child(source.to_owned())
    };
    div()
        .flex()
        .flex_col()
        .w_full()
        .min_w_0()
        .text_sm()
        .child(body)
}

/// Lightweight streaming Markdown renderer.
///
/// Avoids raw `**` / backtick leakage during live tokens while keeping
/// interactive/a11y nodes off until the turn settles, closing partial code
/// fences, and falling back cleanly past 16 KiB.
pub fn render_streaming(
    source: &str,
    theme: ResolvedTheme,
    i18n: &I18n,
) -> Div {
    if source.len() > MAX_STREAMING_BYTES {
        return div()
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .text_sm()
            .whitespace_normal()
            .child(source.to_owned());
    }
    let normalized = close_unclosed_fence(source);
    let renderer = Renderer::new(&theme, i18n, false);
    let body = if let Some(nodes) = parse(&normalized) {
        renderer.blocks(&nodes)
    } else {
        div()
            .w_full()
            .min_w_0()
            .whitespace_normal()
            .child(source.to_owned())
    };
    div()
        .flex()
        .flex_col()
        .w_full()
        .min_w_0()
        .text_sm()
        .child(body)
}
