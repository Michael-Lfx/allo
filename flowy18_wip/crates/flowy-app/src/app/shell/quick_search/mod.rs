//! Zero-dependency global Quick Search state, search engine, and stateless modal
//! presentation (`Ctrl+K` / `Ctrl+Shift+F`).
//!
//! Owns [`QuickSearchState`], [`QuickSearchAction`], and re-exports pure search
//! and modal primitives without host entity coupling.

mod engine;
mod modal;
mod row_projection;

use std::rc::Rc;
#[cfg(test)]
use std::sync::Arc;

use gpui::{App, Entity, ScrollHandle, Task, Window};
use gpui_kit::base::input::InputState;

use crate::i18n::Locale;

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

/// Single-entry cache identity key combining query, scope, locale, service
/// boundary epoch, and data revisions across agent, library, and skills.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct QuickSearchCacheKey {
    pub(in crate::app) query: String,
    pub(in crate::app) scope: SearchScope,
    pub(in crate::app) locale: Locale,
    pub(in crate::app) service_epoch: u64,
    pub(in crate::app) agent_service_epoch: u64,
    pub(in crate::app) agent_revision: u64,
    pub(in crate::app) library_revision: u64,
    pub(in crate::app) skills_revision: u64,
}

impl QuickSearchCacheKey {
    /// True when both keys identify the same hard search boundary: query,
    /// scope, locale, app service epoch, and agent service epoch. Data
    /// revisions (`agent_revision` / `library_revision` / `skills_revision`)
    /// are intentionally excluded so in-flight results can commit while a
    /// coalesced refresh runs behind them.
    pub(in crate::app) fn same_boundary(&self, other: &Self) -> bool {
        self.query == other.query
            && self.scope == other.scope
            && self.locale == other.locale
            && self.service_epoch == other.service_epoch
            && self.agent_service_epoch == other.agent_service_epoch
    }
}

#[cfg(test)]
pub(in crate::app) type AsyncSearchBarrier =
    Arc<dyn Fn(&str, SearchScope) + Send + Sync>;

/// Owned UI cursor, active scope, bounded single-entry result cache, async
/// request fence, input entity, and scroll handle for Quick Search.
pub(in crate::app) struct QuickSearchState {
    pub(in crate::app) query: Entity<InputState>,
    pub(in crate::app) scope: SearchScope,
    pub(in crate::app) selected: usize,
    pub(in crate::app) scroll: ScrollHandle,
    pub(in crate::app) cached_key: Option<QuickSearchCacheKey>,
    pub(in crate::app) cached_rows: Vec<QuickSearchRow>,
    pub(in crate::app) pending_key: Option<QuickSearchCacheKey>,
    pub(in crate::app) request_seq: u64,
    pub(in crate::app) pending_task: Option<Task<()>>,
    pub(in crate::app) refresh_throttle_pending: bool,
    pub(in crate::app) refresh_throttle_token: u64,
    pub(in crate::app) library_revision: u64,
    pub(in crate::app) skills_revision: u64,
    #[cfg(test)]
    pub(in crate::app) async_search_barrier: Option<AsyncSearchBarrier>,
}

impl QuickSearchState {
    pub(in crate::app) fn new(query: Entity<InputState>) -> Self {
        Self {
            query,
            scope: SearchScope::All,
            selected: 0,
            scroll: ScrollHandle::new(),
            cached_key: None,
            cached_rows: Vec::new(),
            pending_key: None,
            request_seq: 0,
            pending_task: None,
            refresh_throttle_pending: false,
            refresh_throttle_token: 0,
            library_revision: 1,
            skills_revision: 1,
            #[cfg(test)]
            async_search_barrier: None,
        }
    }

    /// Resets scope, cursor, scroll position, cached rows, and cancels any
    /// in-flight background search when opening, closing, or clearing Quick
    /// Search.
    pub(in crate::app) fn reset(&mut self) {
        self.scope = SearchScope::All;
        self.reset_cursor();
        self.cached_key = None;
        self.cached_rows.clear();
        self.cancel_in_flight();
    }

    /// Full boundary reset executed on sign-out or account/service switch:
    /// drops any in-flight search, clears cached rows, and bumps local source
    /// revisions so zero stale-identity rows can ever appear or commit late.
    pub(in crate::app) fn clear_for_boundary(&mut self) {
        self.reset();
        self.library_revision = self.library_revision.wrapping_add(1);
        self.skills_revision = self.skills_revision.wrapping_add(1);
    }

    pub(in crate::app) fn cancel_in_flight(&mut self) {
        self.request_seq = self.request_seq.wrapping_add(1);
        self.pending_key = None;
        self.pending_task = None;
        self.refresh_throttle_pending = false;
        self.refresh_throttle_token =
            self.refresh_throttle_token.wrapping_add(1);
    }

    pub(in crate::app) const fn note_library_changed(&mut self) {
        self.library_revision = self.library_revision.wrapping_add(1);
    }

    pub(in crate::app) const fn note_skills_changed(&mut self) {
        self.skills_revision = self.skills_revision.wrapping_add(1);
    }

    /// Switches the active search scope, resetting cursor, scroll position,
    /// and cache key when the scope changed. Returns `true` when changed.
    pub(in crate::app) fn set_scope(&mut self, scope: SearchScope) -> bool {
        if self.scope == scope {
            return false;
        }
        self.scope = scope;
        self.reset_cursor();
        self.cached_key = None;
        self.cancel_in_flight();
        true
    }

    /// Moves the highlighted row index over cached rows with zero search calls.
    pub(in crate::app) fn move_selection_cached(&mut self, delta: isize) {
        let count = self.cached_rows.len();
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
            .scroll_to_item(engine::scroll_child_index_for_row(
                &self.cached_rows,
                next,
            ));
    }

    /// Returns the currently highlighted target from cached rows without
    /// re-running search.
    pub(in crate::app) fn selected_target_cached(
        &self,
    ) -> Option<SearchTarget> {
        if self.cached_rows.is_empty() {
            return None;
        }
        let idx = self.selected.min(self.cached_rows.len() - 1);
        Some(self.cached_rows[idx].target.clone())
    }

    /// Commits background search results if and only if `seq` still matches the
    /// latest issued request.
    pub(in crate::app) fn commit_results(
        &mut self,
        seq: u64,
        key: QuickSearchCacheKey,
        rows: Vec<QuickSearchRow>,
    ) -> bool {
        if self.request_seq != seq {
            return false;
        }
        self.cached_key = Some(key);
        self.cached_rows = rows;
        self.pending_key = None;
        self.pending_task = None;
        self.selected = if self.cached_rows.is_empty() {
            0
        } else {
            self.selected.min(self.cached_rows.len() - 1)
        };
        true
    }

    fn reset_cursor(&mut self) {
        self.selected = 0;
        self.scroll.scroll_to_item(0);
    }
}

#[cfg(test)]
mod tests;
