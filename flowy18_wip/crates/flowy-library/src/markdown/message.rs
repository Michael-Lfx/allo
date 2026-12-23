//! Chat-only entry. Library and attachment renderers retain their existing limits.
use super::{blocks::Renderer, cache};
use super::{document::Block, groups::Groups};
use flowy_i18n::I18n;
use flowy_ui::ResolvedTheme;
use gpui::{App, IntoElement, RenderOnce, Window, div, prelude::*};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

#[derive(IntoElement)]
pub struct Message {
    chat_list: Option<gpui::ListState>,
    source: String,
    streaming: bool,
    theme: ResolvedTheme,
    labels: super::blocks::Labels,
    adjust: Rc<dyn Fn(gpui::Pixels)>,
}

pub fn render_message(
    source: &str,
    streaming: bool,
    theme: ResolvedTheme,
    i18n: &I18n,
    adjust: impl Fn(gpui::Pixels) + 'static,
) -> Message {
    Message {
        chat_list: None,
        source: source.to_owned(),
        streaming,
        theme,
        labels: super::blocks::Labels::new(i18n),
        adjust: Rc::new(adjust),
    }
}

impl std::fmt::Debug for Message {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Message")
            .field("streaming", &self.streaming)
            .finish_non_exhaustive()
    }
}

impl Message {
    /// Only the primary conversation opts into live text transitions.
    #[must_use]
    pub fn with_chat_list(mut self, list: Option<gpui::ListState>) -> Self {
        self.chat_list = list;
        self
    }
}

#[derive(Default)]
struct Display {
    selected: Rc<Cell<usize>>,
    groups: Rc<Groups>,
    last: RefCell<Option<(Block, Option<String>)>>,
}

impl Display {
    fn frozen(&self) -> bool {
        self.selected.get() > 0 || self.groups.selected()
    }
}

#[derive(Default)]
struct MessageState {
    lease: cache::Lease,
    tail: RefCell<Option<gpui::WeakEntity<Display>>>,
}

impl RenderOnce for Message {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let lease = window.use_keyed_state("markdown-stream", cx, |_, _| {
            MessageState::default()
        });
        // Release only the unselected tail before appending. Otherwise its
        // snapshot forces copy-on-write of every existing table row or code byte.
        let message = lease.read(cx);
        if let Some(tail) = message.tail.take().and_then(|weak| weak.upgrade())
        {
            let display = tail.read(cx);
            if !display.frozen() {
                display.last.take();
            }
        }
        let blocks = cache::load(&message.lease, &self.source, self.streaming);
        let mut body = div()
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .gap(self.theme.space(10.));
        let mut budget = 16 * 1024 * 1024;
        for (index, block) in blocks.iter().enumerate() {
            let state = window.use_keyed_state(
                ("message-selection", block.range.start),
                cx,
                |_, _| Display::default(),
            );
            let display = state.read(cx);
            if self.streaming && index + 1 == blocks.len() {
                lease.read(cx).tail.replace(Some(state.downgrade()));
            }
            let frozen = display.frozen();
            let mut last = display.last.borrow_mut();
            if !frozen {
                *last = if self.streaming
                    && block.bytes + block.range.len() <= budget
                {
                    budget -= block.bytes + block.range.len();
                    Some((
                        block.clone(),
                        (block.nodes.is_empty() || !block.widths.is_empty())
                            .then(|| {
                                self.source[block.range.clone()].to_owned()
                            }),
                    ))
                } else {
                    None
                };
            }
            let previous = last.as_ref().filter(|_| frozen);
            // Previously rendered rows stay attached to their handles. New table
            // rows can appear immediately using the frozen column widths.
            let current = block;
            let block = previous.map_or(current, |(saved, _)| saved);
            let nodes = if !block.widths.is_empty()
                && block.widths.len() == current.widths.len()
                && previous.is_none_or(|(_, raw)| {
                    raw.as_ref().is_some_and(|s| {
                        s.ends_with('\n')
                            && self.source.get(block.range.clone())
                                == Some(s.as_str())
                    })
                })
                && current.range.end >= block.range.end
            {
                &current.nodes
            } else {
                &block.nodes
            };
            let scope = super::runs::Scope {
                chat_list: self.chat_list.clone(),
                fade_tail: self.chat_list.is_some()
                    && self.streaming
                    // Avoid scheduling extra layout frames for long answers.
                    // The Markdown parser and selection still see the full source.
                    && self.source.len() <= super::MAX_STREAMING_BYTES
                    && index + 1 == blocks.len()
                    && matches!(
                        block.nodes.as_ref(),
                        [super::ast::OwnedNode::Element(
                            super::ast::OwnedTag::Paragraph
                                | super::ast::OwnedTag::Heading { .. },
                            _
                        )]
                    )
                    && !frozen
                    && !cx.reduce_motion()
                    && self.theme.motion_policy()
                        != flowy_ui::MotionPolicy::Reduced,
                start: block.range.start,
                theme: self.theme,
                selected: display.selected.clone(),
                groups: display.groups.clone(),
                frozen,
                adjust: self.adjust.clone(),
            };
            let content = if block.nodes.is_empty() {
                let fallback = div()
                    .w_full()
                    .min_w_0()
                    .cursor_text()
                    .text_color(self.theme.message_ink());
                fallback.child(super::runs::Run {
                    scope,
                    id: 0,
                    text: previous
                        .and_then(|(_, raw)| raw.clone())
                        .unwrap_or_else(|| {
                            self.source[block.range.clone()].to_owned()
                        }),
                    styles: Vec::new(),
                })
            } else {
                let mut renderer = Renderer::with_labels(
                    &self.theme,
                    self.labels.clone(),
                    !self.streaming && previous.is_none(),
                );
                renderer.scope = Some(scope);
                renderer.widths = Some(&block.widths);
                renderer.blocks(nodes)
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
