//! One selection participant per logical text run, even when the shaper
//! sees several bounded pieces. GPUI joins independent participants with LF.
use super::document::BLOCK_BYTES;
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
use std::{cell::Cell, ops::Range, rc::Rc};

const MAX_CHARS: usize = 4096;

pub(super) fn pieces(mut text: &str) -> Vec<&str> {
    let mut result = Vec::new();
    while text.len() > MAX_CHARS {
        let Some((end, _)) = text.char_indices().nth(MAX_CHARS) else {
            break;
        };
        let prefix = &text[..end.min(BLOCK_BYTES)];
        // Prefer whole lines. Keep combining marks and joined emoji together at a soft cut.
        let end = prefix
            .rfind('\n')
            .filter(|i| *i > MAX_CHARS / 2)
            .map_or_else(
                || {
                    let mut boundary = end;
                    while boundary > 0 {
                        let next = text[boundary..].chars().next();
                        let Some((i, prev)) =
                            text[..boundary].char_indices().next_back()
                        else {
                            break;
                        };
                        if prev != '\u{200d}'
                            && !matches!(
                                next,
                                Some(
                                    '\u{0300}'..='\u{036f}'
                                    | '\u{fe00}'..='\u{fe0f}'
                                    | '\u{200d}'
                                    | '\u{1f3fb}'..='\u{1f3ff}',
                                )
                            )
                        {
                            break;
                        }
                        boundary = i;
                    }
                    if boundary == 0 { end } else { boundary }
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

struct Participant {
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
impl RenderOnce for Run {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let order = ((self.scope.start as u64) << 32) + self.id as u64;
        let selected = self.scope.selected;
        let state = window.use_keyed_state(
            ("message-run", self.id),
            cx,
            |window, cx| {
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
                    handle,
                    _subscription: subscription,
                    active,
                    selected,
                }
            },
        );
        let handle = state.read(cx).handle.clone();
        let spans = pieces(&self.text);
        if spans.len() == 1 {
            return SelectableText::with_handle(
                ("message-text", self.id),
                handle,
                self.text,
            )
            .document_order(order)
            .highlights(self.styles)
            .into_any_element();
        }
        let mut offset = 0;
        let mut runs = Vec::new();
        let mut body = div().relative().flex().flex_col().w_full().min_w_0();
        for span in spans {
            let end = offset + span.len();
            let text = SharedString::from(span.to_owned());
            let styled = StyledText::new(text.clone()).with_highlights(
                self.styles.iter().filter_map(|(range, style)| {
                    let a = range.start.max(offset);
                    let b = range.end.min(end);
                    (a < b).then(|| (a - offset..b - offset, *style))
                }),
            );
            runs.push((text, styled.layout().clone()));
            body = body.child(styled);
            offset = end;
        }
        let paint = handle.clone();
        let color = self.scope.theme.accent().opacity(0.25);
        body.child(
            canvas(
                move |bounds, w, c| {
                    let hit = w.insert_hitbox(bounds, HitboxBehavior::Normal);
                    let registration =
                        TextSelectionRegistration::new(hit, bounds)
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
