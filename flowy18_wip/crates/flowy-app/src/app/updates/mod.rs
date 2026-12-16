//! Cross-root Updates ("动态") stream state, real-source aggregation, exact
//! stable-ID jump targets, and round-trip return snapshot restoration.

mod aggregator;
mod page_view;

use std::collections::HashMap;
use std::rc::Rc;

use flowy_automation::RunId;
use flowy_studio::AttentionNavTarget;
use gpui::{App, FocusHandle, Pixels, Point, ScrollHandle, Window, point, px};

pub(in crate::app) use aggregator::{
    collect_updates_items, filter_updates_items,
};
pub(in crate::app) use page_view::{
    UpdatesPageProps, render_updates_page, render_updates_return_bar,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::app) enum UpdatesFilter {
    #[default]
    All,
    Attention,
    Works,
    Deliveries,
    Automations,
}

impl UpdatesFilter {
    pub(in crate::app) const ALL: [Self; 5] = [
        Self::All,
        Self::Attention,
        Self::Works,
        Self::Deliveries,
        Self::Automations,
    ];

    #[must_use]
    pub(in crate::app) const fn id(self) -> &'static str {
        match self {
            Self::All => "updates-filter-all",
            Self::Attention => "updates-filter-attention",
            Self::Works => "updates-filter-works",
            Self::Deliveries => "updates-filter-deliveries",
            Self::Automations => "updates-filter-automations",
        }
    }

    #[must_use]
    pub(in crate::app) const fn label_key(self) -> &'static str {
        match self {
            Self::All => "updates.filter_all",
            Self::Attention => "updates.filter_attention",
            Self::Works => "updates.filter_works",
            Self::Deliveries => "updates.filter_deliveries",
            Self::Automations => "updates.filter_automations",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app) enum UpdatesKind {
    Attention,
    Work,
    Delivery,
    Automation,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) enum UpdatesTarget {
    Attention(AttentionNavTarget),
    Work {
        root_session_id: String,
        work_id: String,
        title: String,
    },
    Delivery {
        artifact_id: String,
        session_id: String,
        available: bool,
    },
    Automation {
        run_id: Option<RunId>,
        conversation_id: Option<String>,
        event_key: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct UpdatesItem {
    pub(in crate::app) id: String,
    pub(in crate::app) kind: UpdatesKind,
    pub(in crate::app) title: String,
    pub(in crate::app) subtitle: String,
    pub(in crate::app) badge: Option<String>,
    pub(in crate::app) urgent: bool,
    pub(in crate::app) root_session_id: Option<String>,
    pub(in crate::app) updated_at: u64,
    pub(in crate::app) target: UpdatesTarget,
}

#[derive(Clone, Debug, PartialEq)]
pub(in crate::app) struct UpdatesReturnSnapshot {
    pub(in crate::app) filter: UpdatesFilter,
    pub(in crate::app) selected_item_id: Option<String>,
    pub(in crate::app) scroll_offset: Point<Pixels>,
}

pub(in crate::app) enum UpdatesAction {
    SetFilter(UpdatesFilter),
    OpenItem {
        item_id: String,
        target: UpdatesTarget,
    },
    OpenBoard,
    ReturnToUpdates,
}

pub(in crate::app) type UpdatesActionHandler =
    Rc<dyn Fn(UpdatesAction, &mut Window, &mut App) + 'static>;

#[derive(Debug, Default)]
pub(in crate::app) struct UpdatesState {
    pub(in crate::app) filter: UpdatesFilter,
    pub(in crate::app) selected_item_id: Option<String>,
    pub(in crate::app) scroll: ScrollHandle,
    pub(in crate::app) return_snapshot: Option<UpdatesReturnSnapshot>,
    pub(in crate::app) pending_restore_focus: bool,
    pub(in crate::app) item_focus_handles: HashMap<String, FocusHandle>,
}

impl UpdatesState {
    pub(in crate::app) fn set_filter(&mut self, filter: UpdatesFilter) -> bool {
        if self.filter == filter {
            return false;
        }
        self.filter = filter;
        self.scroll.set_offset(point(px(0.), px(0.)));
        true
    }

    pub(in crate::app) fn capture_return_snapshot(&mut self, item_id: String) {
        self.selected_item_id = Some(item_id.clone());
        self.return_snapshot = Some(UpdatesReturnSnapshot {
            filter: self.filter,
            selected_item_id: Some(item_id),
            scroll_offset: self.scroll.offset(),
        });
    }

    pub(in crate::app) fn restore_from_snapshot(&mut self) -> bool {
        let Some(snapshot) = self.return_snapshot.take() else {
            return false;
        };
        self.filter = snapshot.filter;
        self.selected_item_id = snapshot.selected_item_id;
        self.scroll.set_offset(snapshot.scroll_offset);
        self.pending_restore_focus = true;
        true
    }

    pub(in crate::app) fn focus_handle_for(
        &mut self,
        item_id: &str,
        cx: &App,
    ) -> FocusHandle {
        self.item_focus_handles
            .entry(item_id.to_owned())
            .or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone()
    }

    pub(in crate::app) fn reset(&mut self) {
        self.filter = UpdatesFilter::All;
        self.selected_item_id = None;
        self.scroll.set_offset(point(px(0.), px(0.)));
        self.return_snapshot = None;
        self.pending_restore_focus = false;
        self.item_focus_handles.clear();
    }
}
