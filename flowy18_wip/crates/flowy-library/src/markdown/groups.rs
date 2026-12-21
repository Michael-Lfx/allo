//! Keep measured spacers for offscreen table groups. The owning message
//! stays a single child in the host list, including during live appends.
use gpui::{Div, Pixels, div, prelude::*, px};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

pub(super) const ROWS: usize = 16;
#[derive(Default)]
pub(super) struct Groups(
    RefCell<Vec<Rc<Group>>>,
    Cell<Option<(usize, Pixels)>>,
);
struct Group {
    mounted: Cell<bool>,
    height: Cell<Pixels>,
    selected: Rc<Cell<usize>>,
}
impl Groups {
    pub fn track(
        &self,
        base: usize,
        rows: &[gpui::Bounds<Pixels>],
        scope: &super::runs::Scope,
        window: &gpui::Window,
    ) {
        let top = window.content_mask().bounds.top();
        if scope.frozen {
            if let Some((i, row)) = rows
                .iter()
                .enumerate()
                .find(|(_, row)| row.top() <= top && row.bottom() > top)
            {
                self.1.set(Some((base + i, row.top())));
            }
        } else if let Some((ix, prior)) = self.1.get()
            && let Some(i) = ix.checked_sub(base)
            && let Some(row) = rows.get(i)
        {
            self.1.set(None);
            let delta = row.top() - prior;
            if delta.abs() > px(0.5) {
                let adjust = scope.adjust.clone();
                let view = window.current_view();
                window.on_next_frame(move |_, cx| {
                    adjust(delta);
                    cx.notify(view);
                });
            }
        }
    }
    pub fn selected(&self) -> bool {
        self.0.borrow().iter().any(|g| g.selected.get() > 0)
    }
    pub fn wrap(
        &self,
        index: usize,
        len: usize,
        build: impl FnOnce(Rc<Cell<usize>>) -> Div,
    ) -> gpui::AnyElement {
        let mut groups = self.0.borrow_mut();
        if index == groups.len() {
            groups.push(Rc::new(Group {
                mounted: Cell::new(index < 3),
                height: Cell::new(px(30. * len as f32)),
                selected: Rc::default(),
            }));
        }
        let state = groups[index].clone();
        let mounted = state.mounted.get() || state.selected.get() > 0;
        let content = if mounted {
            build(state.selected.clone())
        } else {
            div().h(state.height.get())
        };
        div()
            .flex_none()
            .child(content)
            .on_children_prepainted(move |bounds, window, cx| {
                let Some(bounds) = bounds.first() else { return };
                if mounted {
                    state.height.set(bounds.size.height);
                }
                let visible = window.content_mask().bounds;
                let overscan = px(640.);
                let near = bounds.bottom() >= visible.top() - overscan
                    && bounds.top() <= visible.bottom() + overscan;
                let next = near || state.selected.get() > 0;
                if state.mounted.replace(next) != next {
                    cx.notify(window.current_view());
                }
            })
            .id(("markdown-row-group", index))
            .into_any_element()
    }
}
