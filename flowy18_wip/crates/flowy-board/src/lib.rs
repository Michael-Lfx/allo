//! Progress Board entity (`BoardView`), Global and Single-Session views,
//! interactive Zero-Global charts, multi-agent context reports, window-root
//! modals, and the shared calls diagnostics timeline.

mod calls_timeline;
mod charts;
pub mod context_report;
mod global_view;
mod modal;
mod session_view;
pub mod state;
pub mod team;
#[cfg(test)]
mod tests;
mod trace_panel;
mod view;

pub use calls_timeline::{
    CallsTimelineAction, CallsTimelineActionHandler, CallsTimelineProps,
    render_calls_timeline,
};
pub use state::{
    BoardGranularity, BoardModal, BoardScope, BoardState, ROUTER_AGENT_ID,
};
pub use team::{
    TeamCanvasEvent, TeamCanvasLabels, TeamCanvasScene, TeamCanvasView,
};
pub use trace_panel::{
    TraceFilter, contract_progress_checklist, receipt_state_visual,
};
pub use view::{BoardDataSnapshot, BoardEvent, BoardView};

#[cfg(any(test, feature = "test-support"))]
pub use charts::debug_donut_displayed_angles;
#[cfg(any(test, feature = "test-support"))]
pub use global_view::MULTI_TASK_DEFAULT_VISIBLE;
#[cfg(any(test, feature = "test-support"))]
pub use session_view::sort_workers_by_urgency;
