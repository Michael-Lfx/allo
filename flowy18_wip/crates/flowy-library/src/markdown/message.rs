//! Chat-only entry. Library and attachment renderers retain their existing limits.
use super::{blocks::Renderer, document};
use flowy_i18n::I18n;
use flowy_ui::ResolvedTheme;
use gpui::{App, IntoElement, RenderOnce, Window, div, prelude::*};

#[derive(IntoElement)]
struct Message {
    source: String,
    streaming: bool,
    theme: ResolvedTheme,
    i18n: I18n,
}

pub fn render_message(
    source: &str,
    streaming: bool,
    theme: ResolvedTheme,
    i18n: &I18n,
) -> impl IntoElement {
    Message {
        source: source.to_owned(),
        streaming,
        theme,
        i18n: i18n.clone(),
    }
}

impl RenderOnce for Message {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let mut blocks = Vec::new();
        document::parse_suffix(&self.source, 0, &mut blocks);
        let mut body = div()
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .gap(self.theme.space(10.));
        for block in blocks {
            let content = if block.nodes.is_empty() {
                super::fallback(&self.source[block.range.clone()])
            } else {
                Renderer::new(&self.theme, &self.i18n, !self.streaming)
                    .blocks(&block.nodes)
            };
            body = body.child(
                div()
                    .id(("message-block", block.range.start))
                    .w_full()
                    .min_w_0()
                    .child(content),
            );
        }
        super::container(body)
    }
}
