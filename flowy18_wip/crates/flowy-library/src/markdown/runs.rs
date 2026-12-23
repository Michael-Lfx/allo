//! One selection participant per logical text run, even when the shaper
//! sees several bounded pieces. GPUI joins independent participants with LF.
use flowy_ui::ResolvedTheme;
use gpui::{
    App, Bounds, HighlightStyle, HitboxBehavior, IntoElement, Pixels,
    RenderOnce, SharedString, StyledText, Window, canvas, div, fill, point,
    prelude::*,
};
use gpui_kit::base::{
    SelectableText, TextSelectionHandle, TextSelectionRegistration,
    TextSelectionRun,
};
use std::{
    cell::{Cell, RefCell},
    ops::Range,
    rc::Rc,
};
use unicode_segmentation::GraphemeCursor;

const MAX_CHARS: usize = 4096;

pub(super) fn pieces(mut text: &str) -> Vec<&str> {
    let mut result = Vec::new();
    while text.len() > MAX_CHARS {
        let Some((cut, _)) = text.char_indices().nth(MAX_CHARS) else {
            break;
        };
        // Retain the scalar cap even for an adversarially long cluster.
        // Only inspect the cut, not every glyph in the document.
        let cut = cut.min(super::document::BLOCK_BYTES);
        let end = text[..cut]
            .rfind('\n')
            .filter(|i| *i > MAX_CHARS / 2)
            .map_or_else(
                || {
                    let mut cursor = GraphemeCursor::new(cut, text.len(), true);
                    if cursor.is_boundary(text, 0) == Ok(true) {
                        cut
                    } else {
                        cursor
                            .prev_boundary(text, 0)
                            .ok()
                            .flatten()
                            .filter(|&i| i > 0)
                            .unwrap_or(cut)
                    }
                },
                |i| i + 1,
            );
        result.push(&text[..end]);
        text = &text[end..];
    }
    result.push(text);
    result
}

#[derive(Clone)]
pub(super) struct Scope {
    pub fade_tail: bool,
    pub chat_list: Option<gpui::ListState>,
    pub start: usize,
    pub theme: ResolvedTheme,
    pub selected: Rc<Cell<usize>>,
    pub groups: Rc<super::groups::Groups>,
    pub frozen: bool,
    pub adjust: Rc<dyn Fn(Pixels)>,
}
#[derive(IntoElement)]
pub(super) struct Run {
    pub scope: Scope,
    pub id: usize,
    pub text: String,
    pub styles: Vec<(Range<usize>, HighlightStyle)>,
}

type Styles = Vec<(Range<usize>, HighlightStyle)>;
// GPUI remeasures a StyledText when its wrap width changes. Always prepaint
// even clipped pieces so offscreen text remains part of native drag selection.
struct CachedPiece(Rc<RefCell<StyledText>>);

impl gpui::Element for CachedPiece {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<gpui::ElementId> {
        None
    }
    fn source_location(
        &self,
    ) -> Option<&'static std::panic::Location<'static>> {
        None
    }
    fn request_layout(
        &mut self,
        id: Option<&gpui::GlobalElementId>,
        inspector: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (gpui::LayoutId, ()) {
        self.0
            .borrow_mut()
            .request_layout(id, inspector, window, cx)
    }
    fn prepaint(
        &mut self,
        id: Option<&gpui::GlobalElementId>,
        inspector: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.0
            .borrow_mut()
            .prepaint(id, inspector, bounds, layout, window, cx);
    }
    fn paint(
        &mut self,
        id: Option<&gpui::GlobalElementId>,
        inspector: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        layout: &mut (),
        state: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if bounds.intersects(&window.content_mask().bounds) {
            self.0
                .borrow_mut()
                .paint(id, inspector, bounds, layout, state, window, cx);
        }
    }
}

#[derive(Default)]
struct Pieces {
    style: Option<(gpui::TextStyle, Pixels, u32)>,
    items: Vec<(SharedString, Rc<RefCell<StyledText>>, Styles)>,
}

impl Pieces {
    fn prepare(&mut self, window: &Window, count: usize) {
        let key = (
            window.text_style(),
            window.rem_size(),
            window.scale_factor().to_bits(),
        );
        if self.style.as_ref() != Some(&key) {
            self.items.clear();
            self.style = Some(key);
        }
        self.items.truncate(count);
    }
    fn get(
        &mut self,
        index: usize,
        span: &str,
        styles: Styles,
    ) -> (SharedString, CachedPiece) {
        if let Some((text, styled, previous)) = self.items.get(index)
            && text.as_ref() == span
            && *previous == styles
        {
            // GPUI consumes highlights at request_layout. Re-arm the same
            // TextLayout so a later width change still shapes colored runs.
            if !styles.is_empty() {
                let mut slot = styled.borrow_mut();
                let old = std::mem::replace(
                    &mut *slot,
                    StyledText::new(text.clone()),
                );
                *slot = old.with_highlights(styles);
            }
            return (text.clone(), CachedPiece(styled.clone()));
        }
        let text = SharedString::from(span.to_owned());
        let mut element = StyledText::new(text.clone());
        if !styles.is_empty() {
            element = element.with_highlights(styles.iter().cloned());
        }
        let styled = Rc::new(RefCell::new(element));
        // Bound retained layouts to the first 64 chunks of each mounted run.
        if index < 64 {
            self.items.truncate(index);
            self.items.push((text.clone(), styled.clone(), styles));
        }
        (text, CachedPiece(styled))
    }
}

struct Participant {
    tail: RefCell<Option<Box<super::tail::Tail>>>,
    pieces: RefCell<Option<Box<Pieces>>>,
    handle: TextSelectionHandle,
    _subscription: gpui::Subscription,
    active: Rc<Cell<bool>>,
    selected: Rc<Cell<usize>>,
}
impl Drop for Participant {
    fn drop(&mut self) {
        if self.active.get() {
            self.selected.set(self.selected.get().saturating_sub(1));
        }
    }
}
fn participant(
    id: usize,
    chat_list: Option<gpui::ListState>,
    selected: Rc<Cell<usize>>,
    window: &mut Window,
    cx: &mut App,
) -> gpui::Entity<Participant> {
    window.use_keyed_state(("message-run", id), cx, |window, cx| {
        let handle = TextSelectionHandle::new("", cx);
        let view = window.current_view();
        let active = Rc::new(Cell::new(false));
        let flag = active.clone();
        let count = selected.clone();
        let subscription = handle.subscribe(
            move |event, cx| {
                use gpui_kit::base::TextSelectionEvent;
                let on = match event {
                    TextSelectionEvent::SelectionChanged(snapshot) => {
                        snapshot.is_some()
                    }
                    TextSelectionEvent::Cleared => false,
                    _ => return,
                };
                if flag.replace(on) != on {
                    // Bottom-aligned lists represent the end by a sentinel just
                    // past the final item. Convert it to the actual visible top
                    // before more rows arrive, without scrolling a detached reader.
                    if on
                        && let Some(list) = &chat_list
                        && list.logical_scroll_top().item_ix
                            == list.item_count()
                        && list.max_offset_for_scrollbar().y > gpui::px(0.)
                    {
                        list.scroll_by(-list.viewport_bounds().size.height);
                    }
                    count.set(if on {
                        count.get() + 1
                    } else {
                        count.get().saturating_sub(1)
                    });
                }
                cx.notify(view);
            },
            cx,
        );
        Participant {
            tail: RefCell::default(),
            pieces: RefCell::default(),
            handle,
            _subscription: subscription,
            active,
            selected,
        }
    })
}

impl RenderOnce for Run {
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let order = ((self.scope.start as u64) << 32) + self.id as u64;
        let selected = self.scope.selected;
        let state =
            participant(self.id, self.scope.chat_list, selected, window, cx);
        let handle = state.read(cx).handle.clone();
        let mut tail = state.read(cx).tail.borrow_mut();
        if self.scope.fade_tail {
            let fade = tail
                .get_or_insert_with(|| {
                    Box::new(super::tail::Tail::mounted(&self.text))
                })
                .update(&self.text, std::time::Instant::now());
            if !fade.is_empty() {
                self.styles =
                    gpui::combine_highlights(self.styles, fade).collect();
                window.request_animation_frame();
            }
        } else {
            *tail = None;
        }
        let spans = pieces(&self.text);
        let mut cache = state.read(cx).pieces.borrow_mut();
        if spans.len() == 1 {
            *cache = None;
            return SelectableText::with_handle(
                ("message-text", self.id),
                handle,
                self.text,
            )
            .document_order(order)
            .highlights(self.styles)
            .into_any_element();
        }
        let cache = cache.get_or_insert_with(Box::default);
        cache.prepare(window, spans.len());
        let mut offset = 0;
        let mut runs = Vec::new();
        let mut body =
            div().relative().flex().flex_col().w_full().min_w_0().when(
                !self.styles.is_empty(),
                |body| {
                    body.debug_selector(|| "markdown-styled-pieces".to_owned())
                },
            );
        let mut remaining = self.styles.as_slice();
        for (index, span) in spans.into_iter().enumerate() {
            let end = offset + span.len();
            let styles = remaining
                .iter()
                .take_while(|(range, _)| range.start < end)
                .map(|(range, style)| {
                    (
                        range.start.saturating_sub(offset)
                            ..range.end.min(end) - offset,
                        *style,
                    )
                })
                .collect();
            remaining = &remaining
                [remaining.partition_point(|(range, _)| range.end <= end)..];
            let (text, piece) = cache.get(index, span, styles);
            runs.push((text, piece.0.borrow().layout().clone()));
            body = body.child(piece);
            offset = end;
        }
        selectable_flow(body, runs, handle, order, self.scope.theme)
    }
}

/// Keep the padded code labels and adjacent prose in one selection participant.
/// Padding is layout only, so copying across labels doesn't add spaces or LFs.
#[derive(IntoElement)]
pub(super) struct InlineFlow {
    pub id: usize,
    pub scope: Option<Scope>,
    pub theme: ResolvedTheme,
    pub text: String,
    pub runs: Vec<gpui::TextRun>,
}

impl RenderOnce for InlineFlow {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let start = self.scope.as_ref().map_or(0, |scope| scope.start);
        let list = self
            .scope
            .as_ref()
            .and_then(|scope| scope.chat_list.clone());
        let selected = self.scope.map_or_default(|scope| scope.selected);
        let state = participant(self.id, list, selected, window, cx);
        let handle = state.read(cx).handle.clone();
        let mut body = div()
            .relative()
            .flex()
            .flex_wrap()
            .items_start()
            .min_w_0()
            .max_w_full();
        let mut layouts = Vec::new();
        let mut offset = 0;
        let mut runs = self.runs.into_iter().peekable();
        while let Some(mut first) = runs.next() {
            let background = first.background_color.take();
            let mut end = offset + first.len;
            let mut group = vec![first];
            if background.is_none() {
                while let Some(next) =
                    runs.next_if(|run| run.background_color.is_none())
                {
                    end += next.len;
                    group.push(next);
                }
            }
            let text = SharedString::from(self.text[offset..end].to_owned());
            offset = end;
            let styled = StyledText::new(text.clone()).with_runs(group);
            layouts.push((text, styled.layout().clone()));
            let piece =
                div()
                    .min_w_0()
                    .max_w_full()
                    .when_some(background, |el, bg| {
                        el.debug_selector(|| "markdown-inline-code".to_owned())
                            .relative()
                            .px(self.theme.space(6.))
                            .mx(self.theme.space(2.))
                            .child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .right_0()
                                    .top(gpui::px(1.))
                                    .bottom(gpui::px(1.))
                                    .rounded(self.theme.radius_control())
                                    .bg(bg),
                            )
                    });
            body = body.child(piece.child(styled));
        }
        selectable_flow(
            body,
            layouts,
            handle,
            ((start as u64) << 32) + self.id as u64,
            self.theme,
        )
    }
}

fn selectable_flow(
    body: gpui::Div,
    runs: Vec<(SharedString, gpui::TextLayout)>,
    handle: TextSelectionHandle,
    order: u64,
    theme: ResolvedTheme,
) -> gpui::AnyElement {
    let paint = handle.clone();
    let color = theme.accent().opacity(0.25);
    body.child(
        canvas(
            move |bounds, w, c| {
                let hit = w.insert_hitbox(bounds, HitboxBehavior::Normal);
                let registration = TextSelectionRegistration::new(hit, bounds)
                    .with_document_order(order)
                    .with_text_bounds(vec![bounds])
                    .with_rendered_element(&handle, w, c);
                handle.register(registration, w, c);
            },
            move |_, (), w, c| {
                let runs: Vec<_> = runs
                    .into_iter()
                    .map(|(text, layout)| {
                        let bounds = layout.bounds();
                        TextSelectionRun::new(text, layout, bounds)
                    })
                    .collect();
                let projection = paint.update_runs(&runs, c);
                for (run, range) in runs.iter().zip(projection.ranges()) {
                    if let Some(range) = range {
                        for rect in rectangles(run.layout(), range) {
                            w.paint_quad(fill(rect, color));
                        }
                    }
                }
            },
        )
        .absolute()
        .inset_0(),
    )
    .into_any_element()
}

fn rectangles(
    layout: &gpui::TextLayout,
    range: &Range<usize>,
) -> Vec<Bounds<Pixels>> {
    let (Some(a), Some(b)) = (
        layout.position_for_index(range.start),
        layout.position_for_index(range.end),
    ) else {
        return Vec::new();
    };
    let h = layout.line_height();
    if a.y == b.y {
        return vec![Bounds::from_corners(a, point(b.x, b.y + h))];
    }
    let bounds = layout.bounds();
    let mut rects = vec![
        Bounds::from_corners(a, point(bounds.right(), a.y + h)),
        Bounds::from_corners(point(bounds.left(), b.y), point(b.x, b.y + h)),
    ];
    if b.y > a.y + h {
        rects.push(Bounds::from_corners(
            point(bounds.left(), a.y + h),
            point(bounds.right(), b.y),
        ));
    }
    rects
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn styled_layout_survives_append_but_not_recolor() {
        let mut cache = Pieces::default();
        let styles = vec![(0..2, HighlightStyle::default())];
        let (_, first) = cache.get(0, "fn main", styles.clone());
        cache.get(1, "tail", vec![]);
        let (_, again) = cache.get(0, "fn main", styles);
        assert!(Rc::ptr_eq(&first.0, &again.0));
        let (_, changed) = cache.get(0, "fn main", vec![]);
        assert!(!Rc::ptr_eq(&first.0, &changed.0));
    }

    #[test]
    fn stable_plain_pieces_reuse_layout_and_rewrites_invalidate_the_tail() {
        let mut cache = Pieces::default();
        let (_, first) = cache.get(0, "stable", vec![]);
        let (_, old) = cache.get(1, "changing", vec![]);
        let (_, same) = cache.get(0, "stable", vec![]);
        let (_, new) = cache.get(1, "changing tail", vec![]);
        assert!(Rc::ptr_eq(&first.0, &same.0));
        assert!(!Rc::ptr_eq(&old.0, &new.0));
        for i in 2..100 {
            cache.get(i, "other", vec![]);
        }
        assert_eq!(cache.items.len(), 64);
        cache.get(0, "rewritten", vec![]);
        assert_eq!(cache.items.len(), 1);
    }
}
