//! Zero-GPUI Studio read models, extensible adapter ports, dirty-cached board
//! snapshots, local environment checks, path safety guards, diagnostics, and
//! shared data types.
//!
//! Boundary invariant: this crate never depends on `gpui`, `gpui_kit`,
//! `flowy_ui`, or `flowy_i18n`. It reads through `flowy_agent::AgentHandle`
//! public APIs and `crate::workspaces::RecentWorkspace`. The opus shelf type
//! is re-exported from the text kernel so the library does not take an agent
//! dependency.

mod board;
pub mod context_report;
pub mod credits;
mod diagnostics;
pub mod execution_steps;
pub mod file_kind;
mod inspect;
mod local_env;
mod local_path;
pub mod quote;
mod router_projection;
pub mod sanitize;
pub mod scope_confirm;
#[cfg(test)]
pub(crate) mod test_support;
mod trace;
mod types;
pub mod verify_summary;
pub mod workspaces;

pub use flowy_creation::{
    OpusAvailability, OpusLibraryEntry, project_opus_library,
};

pub use board::{
    AgentActionKind, AgentContextStats, AgentLiveActivity, AgentPersonaRole,
    AgentStageTrack, BoardDataSource, BoardKpiSummary, BranchPhase,
    ChildWorkDelegation, DailyActivityBucket, DeliverableFormat,
    LocalActivityDay, LocalActivityPeriod, LocalDateKey, SessionBoardGroup,
    SkillChip, SkillLabel, ToolActivityGroup, UNASSIGNED_QUEUE_SESSION_ID,
    WorkBoardSnapshot, WorkBranchSummary, WorkContractProgress,
    civil_month_day_in_tz, compute_daily_7d_in_tz, is_older_than_7d_in_tz,
    local_days_ago, local_tz_offset_secs, matches_day_filter,
    normalize_epoch_ms, now_epoch_ms, project_board_snapshot,
    project_session_board_group_from_inputs, task_projection,
};
pub use diagnostics::{
    ContextAccuracy, DIAGNOSTIC_TRUNCATION_MARKER, InvocationKind,
    InvocationSpan, InvocationStatus, InvocationTelemetry,
    MAX_DIAGNOSTIC_CLIPBOARD_BYTES, MAX_DIAGNOSTIC_PAYLOAD_BYTES,
    collect_session_diagnostics, format_diagnostic_summary,
    format_diagnostics_jsonl, format_span_copy_text, project_diagnostic_spans,
    redact_diagnostic_payload,
};
pub use inspect::{DiagnosticsSubView, InspectFocus, InspectRequest};
pub use local_env::{
    EnvSeverity, LocalEnvCheck, LocalEnvDetail, LocalEnvSnapshot,
    probe_local_env,
};
pub use local_path::{
    BoundedReadError, canonical_path_key, display_path, display_path_str,
    has_unc_or_device_prefix, is_link_or_unsafe_reparse,
    open_safe_local_regular_file, read_bounded_file,
    read_safe_local_regular_file_bounded, resolve_safe_local_dir,
    resolve_safe_local_file, resolve_safe_parent_dir,
};
pub use router_projection::project_router_children;
pub use scope_confirm::{
    ScopeConfirmProjection, ScopeConfirmTarget, ScopeReversibilityBadge,
};
pub use trace::{
    RedactedTraceEntry, TraceFilter, TraceLevel, collect_session_traces,
    format_traces_jsonl, redact_trace_text,
};
pub use types::{
    AttentionNavTarget, LocalFilePreviewRequest, StaleAttentionNotice,
};
pub use verify_summary::{
    UndoTargetSummary, VerifyCheckState, VerifyCheckSummary,
    VerifyReportFreshness, VerifySummaryProjection,
};

/// Last few characters of an id, by **character** (never by byte) so
/// human-edited UTF-8 journal ids cannot panic the UI.
#[must_use]
pub fn short_id(id: &str) -> String {
    let count = id.chars().count();
    id.chars().skip(count.saturating_sub(8)).collect()
}

#[must_use]
pub fn basename(path: &str) -> String {
    path.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .filter(|part| !part.is_empty())
        .unwrap_or(path)
        .to_owned()
}

#[must_use]
pub fn clip_label(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let mut head = String::new();
    let mut count = 0usize;
    let mut truncated = false;
    for word in text.split_whitespace() {
        if count > 0 {
            if count == max_chars {
                truncated = true;
                break;
            }
            head.push(' ');
            count += 1;
        }
        for ch in word.chars() {
            if count == max_chars {
                truncated = true;
                break;
            }
            head.push(ch);
            count += 1;
        }
        if truncated {
            break;
        }
    }
    if truncated {
        head.push('\u{2026}');
    }
    head
}

#[cfg(test)]
mod tests {
    use super::short_id;

    #[test]
    fn short_id_never_splits_a_character() {
        assert_eq!(short_id("accepted-1a208c0bc80-0"), "c0bc80-0");
        assert_eq!(short_id("short"), "short");
        assert_eq!(short_id(""), "");
        assert_eq!(short_id("中文中文"), "中文中文");
        assert_eq!(short_id("排队中排队中中文测试"), "中排队中中文测试");
        assert_eq!(short_id("短"), "短");
    }
}
