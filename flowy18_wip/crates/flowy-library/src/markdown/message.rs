//! Chat-only entry. Library and attachment renderers retain their existing limits.
use super::{blocks::Renderer, cache};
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
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let lease = window.use_keyed_state("markdown-stream", cx, |_, _| {
            cache::Lease::default()
        });
        let blocks = cache::load(lease.read(cx), &self.source, self.streaming);
        let mut body = div()
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .gap(self.theme.space(10.));
        for block in blocks.iter() {
            let state = window.use_keyed_state(
                ("message-selection", block.range.start),
                cx,
                |_, _| {
                    (
                        std::rc::Rc::new(std::cell::Cell::new(0usize)),
                        std::rc::Rc::new(super::groups::Groups::default()),
                    )
                },
            );
            let scope = super::runs::Scope {
                start: block.range.start,
                theme: self.theme,
                selected: state.read(cx).0.clone(),
                groups: state.read(cx).1.clone(),
            };
            let content = if block.nodes.is_empty() {
                div().w_full().min_w_0().child(super::runs::Run {
                    scope,
                    id: 0,
                    text: self.source[block.range.clone()].to_owned(),
                    styles: Vec::new(),
                })
            } else {
                let mut renderer =
                    Renderer::new(&self.theme, &self.i18n, !self.streaming);
                renderer.scope = Some(scope);
                renderer.widths = Some(&block.widths);
                renderer.blocks(&block.nodes)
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
