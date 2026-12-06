//! Dirty-cached trace rows, diagnostics invocation spans, and active
//! per-agent context reports so `Render::render` never touches kernel journal
//! files or recomputes context estimates per frame.

use std::sync::Arc;

use flowy_agent::{AcceptedMessage, AgentHandle, ReceiptState, TurnStatus};
use flowy_i18n::I18n;

use crate::board::context_report::AgentContextReport;
use crate::board::state::{BoardModal, ROUTER_AGENT_ID};
use crate::drawer::DrawerTabId;
use crate::panel::StudioSurface;
use crate::ports::{InvocationSpan, RedactedTraceEntry, WorkBoardSnapshot};

/// Resolves whichever session (or synthetic unassigned bucket) is currently
/// displaying the window-root Trace modal across Progress Board or Chat.
#[must_use]
pub fn resolve_active_trace_session_id(
    surface: StudioSurface,
    active_modal: Option<&BoardModal>,
) -> Option<String> {
    if matches!(surface, StudioSurface::Board | StudioSurface::Chat)
        && let Some(BoardModal::AgentTrace { session_id, .. }) = active_modal
    {
        return Some(session_id.clone());
    }
    None
}

/// Resolves whichever session is actively displaying either the window-root
/// `BoardModal::AgentTrace` modal or the drawer `DrawerTabId::Diagnostics`
/// tab. Returns `None` when neither is open so `cached_diagnostics` is freed.
#[must_use]
pub fn resolve_active_diagnostics_session_id(
    surface: StudioSurface,
    active_modal: Option<&BoardModal>,
    drawer_open: bool,
    active_tab: &DrawerTabId,
    drawer_session_id: Option<&str>,
    agent: &AgentHandle,
) -> Option<String> {
    if let Some(modal_sid) =
        resolve_active_trace_session_id(surface, active_modal)
    {
        return Some(modal_sid);
    }
    if matches!(surface, StudioSurface::Home | StudioSurface::Chat)
        && drawer_open
        && active_tab == &DrawerTabId::Diagnostics
    {
        return drawer_session_id
            .map(str::to_owned)
            .or_else(|| agent.active_session_id());
    }
    None
}

/// Event-driven dirty cache for open Trace modals, Diagnostics spans, and
/// active-session per-agent context reports.
#[derive(Clone, Debug, Default)]
pub struct DiagnosticsTraceCache {
    /// Dirty-cached redacted traces for the currently open Trace modal so
    /// `Render::render` never touches kernel journal files on disk.
    pub cached_trace: Option<(String, Vec<RedactedTraceEntry>)>,
    /// Dirty-cached structured Diagnostics spans (`None` whenever neither
    /// `DrawerTabId::Diagnostics` nor `BoardModal::AgentTrace` is open).
    pub cached_diagnostics: Option<(String, Arc<Vec<InvocationSpan>>)>,
    /// Dirty-cached per-agent context reports for the active conversation
    /// (refreshed only on snapshot/session updates, zero render allocations).
    pub cached_active_context_reports:
        Option<(String, Arc<Vec<AgentContextReport>>)>,
    /// Last lock-free `AgentHandle::telemetry_revision()` observed when
    /// refreshing `cached_active_context_reports` so the composer context ring
    /// stays fresh mid-turn even while the right drawer is closed.
    pub last_context_telemetry_revision: u64,
}

impl DiagnosticsTraceCache {
    /// Recomputes the dirty-cached redacted Trace rows AND Diagnostics spans
    /// for an explicit session.
    pub fn refresh_trace_for(
        &mut self,
        agent: &AgentHandle,
        session_id: &str,
        visible_receipts: &[(AcceptedMessage, ReceiptState)],
        status: &TurnStatus,
    ) {
        let entries = crate::ports::collect_session_traces(
            agent,
            session_id,
            visible_receipts,
        );
        self.cached_trace = Some((session_id.to_owned(), entries));
        self.refresh_diagnostics_for(
            agent,
            session_id,
            visible_receipts,
            status,
        );
    }

    /// Recomputes the dirty-cached Diagnostics spans for an explicit session.
    pub fn refresh_diagnostics_for(
        &mut self,
        agent: &AgentHandle,
        session_id: &str,
        visible_receipts: &[(AcceptedMessage, ReceiptState)],
        status: &TurnStatus,
    ) {
        let active_status = (agent.active_session_id().as_deref()
            == Some(session_id))
        .then_some(status);
        let spans = crate::ports::collect_session_diagnostics(
            agent,
            session_id,
            visible_receipts,
            active_status,
        );
        self.cached_diagnostics =
            Some((session_id.to_owned(), Arc::new(spans)));
    }

    /// Recomputes the dirty-cached context reports directly for the active
    /// conversation without relying on a potentially stale global
    /// `WorkBoardSnapshot`, so `Render::render` never allocates or recomputes
    /// context estimates.
    pub fn refresh_active_context_reports(
        &mut self,
        agent: &AgentHandle,
        visible_receipts: &[(AcceptedMessage, ReceiptState)],
        context_window_tokens: u64,
        installed_skills_count: usize,
        i18n: &I18n,
    ) {
        use crate::ports::BoardDataSource as _;
        let Some(active_sid) = agent.active_session_id() else {
            self.cached_active_context_reports = None;
            return;
        };
        let root_sid = agent.root_session_id(&active_sid);
        let default_label = i18n.t("studio.space_default_sub");
        let reports = agent
            .build_session_board_group(
                &root_sid,
                visible_receipts,
                &default_label,
                &|key| i18n.t(key),
            )
            .map(|group| {
                crate::board::context_report::build_session_context_reports(
                    &group,
                    context_window_tokens,
                    installed_skills_count,
                    i18n,
                )
            });
        self.cached_active_context_reports =
            reports.map(|list| (active_sid, Arc::new(list)));
    }

    /// Updates `cached_active_context_reports` from a freshly rebuilt
    /// `WorkBoardSnapshot` so board snapshot rebuilds avoid double work.
    pub fn sync_active_context_reports_from_board_snapshot(
        &mut self,
        agent: &AgentHandle,
        board_snapshot: &WorkBoardSnapshot,
        context_window_tokens: u64,
        installed_skills_count: usize,
        i18n: &I18n,
    ) {
        let Some(active_sid) = agent.active_session_id() else {
            self.cached_active_context_reports = None;
            return;
        };
        let root_sid = agent.root_session_id(&active_sid);
        let reports = board_snapshot
            .sessions
            .iter()
            .find(|group| group.session_id == root_sid)
            .map(|group| {
                crate::board::context_report::build_session_context_reports(
                    group,
                    context_window_tokens,
                    installed_skills_count,
                    i18n,
                )
            });
        self.cached_active_context_reports =
            reports.map(|list| (active_sid, Arc::new(list)));
    }

    /// Returns the cached Router (or primary) context report for `active_sid`
    /// without touching `AgentHandle` locks during render.
    #[must_use]
    pub fn active_router_context_report(
        &self,
        active_sid: Option<&str>,
    ) -> Option<&AgentContextReport> {
        let sid = active_sid?;
        self.cached_active_context_reports
            .as_ref()
            .filter(|(cached_sid, _)| cached_sid == sid)
            .and_then(|(_, reports)| {
                reports
                    .iter()
                    .find(|report| report.agent_id == ROUTER_AGENT_ID)
                    .or_else(|| reports.first())
            })
    }

    /// Clears only the cached Trace modal entries.
    pub fn clear_trace(&mut self) {
        self.cached_trace = None;
    }

    /// Clears all cached trace, diagnostics, and context report state.
    pub fn clear_all(&mut self) {
        self.cached_trace = None;
        self.cached_diagnostics = None;
        self.cached_active_context_reports = None;
        self.last_context_telemetry_revision = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ports::AgentPersonaRole;

    #[test]
    fn active_trace_session_resolves_only_on_board_and_chat() {
        let modal = BoardModal::AgentTrace {
            agent_id: ROUTER_AGENT_ID.to_owned(),
            session_id: "s-1".to_owned(),
            agent_title: "Lead".to_owned(),
            role: AgentPersonaRole::Lead,
        };
        assert_eq!(
            resolve_active_trace_session_id(StudioSurface::Board, Some(&modal))
                .as_deref(),
            Some("s-1")
        );
        assert_eq!(
            resolve_active_trace_session_id(StudioSurface::Chat, Some(&modal))
                .as_deref(),
            Some("s-1")
        );
        assert_eq!(
            resolve_active_trace_session_id(StudioSurface::Home, Some(&modal)),
            None
        );
        assert_eq!(
            resolve_active_trace_session_id(
                StudioSurface::Automation,
                Some(&modal)
            ),
            None
        );
    }

    #[test]
    fn clear_trace_preserves_diagnostics_while_clear_all_resets_everything() {
        let mut cache = DiagnosticsTraceCache {
            cached_trace: Some(("s-1".to_owned(), Vec::new())),
            cached_diagnostics: Some(("s-1".to_owned(), Arc::new(Vec::new()))),
            cached_active_context_reports: Some((
                "s-1".to_owned(),
                Arc::new(Vec::new()),
            )),
            last_context_telemetry_revision: 7,
        };
        cache.clear_trace();
        assert!(cache.cached_trace.is_none());
        assert!(cache.cached_diagnostics.is_some());

        cache.clear_all();
        assert!(cache.cached_diagnostics.is_none());
        assert!(cache.cached_active_context_reports.is_none());
        assert_eq!(cache.last_context_telemetry_revision, 0);
    }
}
