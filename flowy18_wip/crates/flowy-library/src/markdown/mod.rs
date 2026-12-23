//! Bounded Markdown display for settled and streaming assistant text. The
//! source stays in the conversation record; rendering has no file or network
//! side effects.

mod ast;
mod document;
mod message;
mod runs;
mod syntax;
mod tail;
pub use message::render_message;
mod blocks;
mod cache;
mod groups;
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

fn fallback(source: &str) -> Div {
    div().w_full().min_w_0().whitespace_normal().child(
        flowy_ui::selectable::text("markdown-fallback", source.to_owned()),
    )
}

fn container(body: Div) -> Div {
    div()
        .flex()
        .flex_col()
        .w_full()
        .min_w_0()
        .text_sm()
        .child(body)
}

pub fn render(source: &str, theme: ResolvedTheme, i18n: &I18n) -> Div {
    let body = parse_cached(source).map_or_else(
        || fallback(source),
        |nodes| Renderer::new(&theme, i18n, true).blocks(&nodes),
    );
    container(body)
}

/// Keep interactive controls off until the turn settles. Temporary fence
/// completion must never leak into the selectable fallback.
pub fn render_streaming(
    source: &str,
    theme: ResolvedTheme,
    i18n: &I18n,
) -> Div {
    if source.len() > MAX_STREAMING_BYTES {
        return container(fallback(source));
    }
    let body = parse(&close_unclosed_fence(source)).map_or_else(
        || fallback(source),
        |nodes| Renderer::new(&theme, i18n, false).blocks(&nodes),
    );
    container(body)
}
