//! Decoupled, UI-free inspect intent contracts connecting Chat history,
//! `WorkingIndicator`, Hub rows, and the right-hand workbench drawer.

use std::path::PathBuf;

use crate::ports::TraceFilter;

/// Active sub-view inside the single-slot Diagnostics drawer tab.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DiagnosticsSubView {
    #[default]
    Calls,
    Context,
}

/// Specific span, turn, tool call, verification report, or turn error to
/// expand and highlight when opening Diagnostics.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InspectFocus {
    SpanId(String),
    Turn(usize),
    ToolCallId(String),
    VerificationReport(String),
    TurnError,
}

/// Decoupled intent emitted by Chat feed rows, `WorkingIndicator`, or Hub rows
/// and handled centrally by `StudioPanel::handle_inspect`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InspectRequest {
    Diagnostics {
        session_id: Option<String>,
        sub_view: DiagnosticsSubView,
        filter: Option<TraceFilter>,
        focus: Option<InspectFocus>,
    },
    FilePreview {
        path: PathBuf,
    },
    Work {
        work_id: String,
    },
}
