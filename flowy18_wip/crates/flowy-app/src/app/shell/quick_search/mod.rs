//! Zero-dependency global Quick Search state, search engine, and stateless modal
//! presentation (`Ctrl+K` / `Ctrl+Shift+F`).
//!
//! Owns [`QuickSearchState`], [`QuickSearchAction`], and re-exports pure search
//! and modal primitives without host entity coupling.

mod engine;
mod modal;
mod row_projection;

use std::rc::Rc;

use gpui::{App, Entity, ScrollHandle, Window};
use gpui_kit::base::input::InputState;

pub(in crate::app) use engine::{
    QuickSearchRow, QuickSearchSources, SearchScope, SearchTarget,
    build_search_results,
};
pub(in crate::app) use modal::{
    QuickSearchModalProps, render_quick_search_layer,
};

/// User interaction emitted by the Quick Search modal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) enum QuickSearchAction {
    SetScope(SearchScope),
    Confirm,
    Activate(SearchTarget),
}

/// Callback invoked when the user interacts with the Quick Search modal.
pub(in crate::app) type QuickSearchActionHandler =
    Rc<dyn Fn(QuickSearchAction, &mut Window, &mut App) + 'static>;

/// Owned UI cursor, active scope, input entity, and scroll handle for Quick
/// Search.
pub(in crate::app) struct QuickSearchState {
    pub(in crate::app) query: Entity<InputState>,
    pub(in crate::app) scope: SearchScope,
    pub(in crate::app) selected: usize,
    pub(in crate::app) scroll: ScrollHandle,
}

impl QuickSearchState {
    pub(in crate::app) fn new(query: Entity<InputState>) -> Self {
        Self {
            query,
            scope: SearchScope::All,
            selected: 0,
            scroll: ScrollHandle::new(),
        }
    }

    /// Resets scope, selection, and scroll position when opening Quick Search.
    pub(in crate::app) fn reset(&mut self) {
        self.scope = SearchScope::All;
        self.reset_cursor();
    }

    /// Switches the active search scope, resetting cursor and scroll position
    /// when the scope changed. Returns `true` when the scope changed.
    pub(in crate::app) fn set_scope(&mut self, scope: SearchScope) -> bool {
        if self.scope == scope {
            return false;
        }
        self.scope = scope;
        self.reset_cursor();
        true
    }

    /// Moves the highlighted row index by `delta` with wrap-around and keeps
    /// the target row scrolled into view across section headers.
    pub(in crate::app) fn move_selection(
        &mut self,
        rows: &[QuickSearchRow],
        delta: isize,
    ) {
        let count = rows.len();
        if count == 0 {
            self.selected = 0;
            return;
        }
        let current = self.selected.min(count - 1);
        let next = if delta < 0 {
            if current == 0 { count - 1 } else { current - 1 }
        } else {
            (current + 1) % count
        };
        self.selected = next;
        self.scroll
            .scroll_to_item(engine::scroll_child_index_for_row(rows, next));
    }

    /// Returns the currently highlighted target clamped to `rows`, if any.
    pub(in crate::app) fn selected_target(
        &self,
        rows: &[QuickSearchRow],
    ) -> Option<SearchTarget> {
        if rows.is_empty() {
            return None;
        }
        let idx = self.selected.min(rows.len() - 1);
        Some(rows[idx].target.clone())
    }

    fn reset_cursor(&mut self) {
        self.selected = 0;
        self.scroll.scroll_to_item(0);
    }
}

#[cfg(test)]
mod tests;
