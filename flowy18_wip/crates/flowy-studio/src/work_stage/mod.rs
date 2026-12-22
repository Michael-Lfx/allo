//! Main-stage Swarm Work reading view state, strict `(root_session_id, work_id)`
//! ownership validation, and unified live capability gating.

pub mod member_bar;
pub mod revision_controller;
pub mod substeps;
pub mod timeline;

pub use revision_controller::{
    DraftAttachmentSignature, RevisionSettleDecision, RevisionSubmitGate,
    WorkRevisionLedger, WorkRevisionPhase,
};

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use flowy_agent::{
    AcceptedMessage, AgentHandle, AttentionKind, ChatHistoryAnchor,
    ChatHistoryRowKind, ChatLine, ChildWorkState, ReceiptState, TurnStatus,
};
use gpui::{AnyElement, App, IntoElement, ScrollHandle, Task, Window};

/// Active main-stage view inside a Router conversation.
///
/// Switching between `Router` and `WorkSession` / `ReadOnlyReceipt` keeps the
/// Router conversation pinned as `AgentHandle::active_session_id()` so the
/// Router's `ChatFeed` scroll anchor, unread turn counter, quote return anchor,
/// and unsent composer draft stay strictly intact.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ActiveWorkView {
    #[default]
    Router,
    WorkSession {
        root_session_id: String,
        work_id: String,
        title: String,
    },
    #[cfg(test)]
    ReadOnlyReceipt {
        root_session_id: Option<String>,
        receipt: Box<AcceptedMessage>,
    },
}

impl ActiveWorkView {
    #[must_use]
    pub const fn is_router(&self) -> bool {
        matches!(self, Self::Router)
    }

    #[must_use]
    pub const fn work_id(&self) -> Option<&str> {
        match self {
            Self::WorkSession { work_id, .. } => Some(work_id.as_str()),
            Self::Router => None,
            #[cfg(test)]
            Self::ReadOnlyReceipt { .. } => None,
        }
    }

    #[must_use]
    pub const fn root_session_id(&self) -> Option<&str> {
        match self {
            Self::WorkSession {
                root_session_id, ..
            } => Some(root_session_id.as_str()),
            #[cfg(test)]
            Self::ReadOnlyReceipt {
                root_session_id, ..
            } => match root_session_id {
                Some(id) => Some(id.as_str()),
                None => None,
            },
            Self::Router => None,
        }
    }
}

/// Unified live capability snapshot shared across buttons, Enter/shortcuts,
/// confirmation callbacks, and final preflight checks for a Work view.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WorkCapabilities {
    pub can_revise: bool,
    pub can_stop: bool,
    pub can_resolve_card: bool,
    pub can_inspect_reason: bool,
    pub can_retry_delivery: bool,
    pub can_retry_receipt: bool,
    pub is_needs_verification: bool,
    pub is_readonly_receipt: bool,
    pub is_running: bool,
    pub is_stopped: bool,
    pub blocked_reason: Option<&'static str>,
}

impl WorkCapabilities {
    #[must_use]
    #[cfg(test)]
    pub const fn readonly_receipt() -> Self {
        Self {
            can_revise: false,
            can_stop: false,
            can_resolve_card: false,
            can_inspect_reason: true,
            can_retry_delivery: false,
            can_retry_receipt: false,
            is_needs_verification: false,
            is_readonly_receipt: true,
            is_running: false,
            is_stopped: false,
            blocked_reason: Some("notice.work_action_blocked"),
        }
    }
}

/// Evaluates live capabilities for `(root_session_id, work_id)` directly from
/// `AgentHandle` and visible receipts, failing closed when ownership or state
/// disallows revision/stop (including `NeedsVerification`).
#[must_use]
pub fn evaluate_work_capabilities(
    agent: &AgentHandle,
    root_session_id: &str,
    work_id: &str,
    visible_receipts: &[(AcceptedMessage, ReceiptState)],
) -> WorkCapabilities {
    let children = agent.child_works(root_session_id);
    let Some(summary) = children.iter().find(|w| w.work_id == work_id) else {
        return WorkCapabilities {
            blocked_reason: Some("notice.work_cross_root_blocked"),
            ..WorkCapabilities::default()
        };
    };

    let all_attentions: Vec<_> = agent
        .session_all_attention_items(root_session_id)
        .into_iter()
        .filter(|(item, _)| item.owner_session_id == work_id)
        .collect();
    let attentions: Vec<_> = all_attentions
        .iter()
        .filter(|(_, dismissed)| !*dismissed)
        .map(|(item, _)| item.clone())
        .collect();

    let has_nv_receipt = visible_receipts.iter().any(|(receipt, _)| {
        receipt.needs_verification
            && !receipt.cancelled
            && (receipt.target_session_id.as_deref() == Some(work_id)
                || receipt.session_hint.as_deref() == Some(work_id))
    });
    let is_needs_verification = has_nv_receipt
        || summary.state == ChildWorkState::NeedsVerification
        || all_attentions
            .iter()
            .any(|(item, _)| item.kind == AttentionKind::NeedsVerification);

    let is_running = matches!(
        summary.state,
        ChildWorkState::Running
            | ChildWorkState::Verifying
            | ChildWorkState::Queued
            | ChildWorkState::Retrying
    );
    let is_stopped = summary.state == ChildWorkState::Stopped;
    let has_pending_card = !summary.pending_cards.is_empty()
        || summary.state == ChildWorkState::AwaitingApproval;

    if is_needs_verification {
        return WorkCapabilities {
            can_revise: false,
            can_stop: false,
            can_resolve_card: false,
            can_inspect_reason: true,
            can_retry_delivery: false,
            can_retry_receipt: false,
            is_needs_verification: true,
            is_readonly_receipt: false,
            is_running: false,
            is_stopped,
            blocked_reason: Some("notice.retry_needs_verification"),
        };
    }

    let can_retry_delivery = attentions
        .iter()
        .any(|item| item.capabilities.can_retry_delivery);
    let can_retry_receipt = attentions
        .iter()
        .any(|item| item.capabilities.can_retry_receipt);
    let deterministic_blocked = attentions.iter().any(|item| {
        item.capabilities.retry_blocked_reason
            == Some("notice.retry_deterministic_blocked")
    });

    let can_revise = if let Some(blocking) =
        attentions.iter().find(|item| !item.capabilities.can_revise)
    {
        let _ = blocking;
        false
    } else {
        work_id != root_session_id
            && !deterministic_blocked
            && !matches!(
                summary.state,
                ChildWorkState::Stopping
                    | ChildWorkState::Stopped
                    | ChildWorkState::NeedsVerification
                    | ChildWorkState::AwaitingApproval
            )
    };

    let can_stop = is_running
        && !matches!(
            summary.state,
            ChildWorkState::Stopping | ChildWorkState::Stopped
        );

    let blocked_reason = if can_revise {
        None
    } else if deterministic_blocked {
        Some("notice.retry_deterministic_blocked")
    } else {
        Some("notice.work_action_blocked")
    };

    WorkCapabilities {
        can_revise,
        can_stop,
        can_resolve_card: has_pending_card,
        can_inspect_reason: true,
        can_retry_delivery,
        can_retry_receipt,
        is_needs_verification: false,
        is_readonly_receipt: false,
        is_running,
        is_stopped,
        blocked_reason,
    }
}

/// Interactive actions emitted by the main-stage Work view and member bar.
#[derive(Clone, Debug)]
pub enum WorkStageAction {
    ReturnToRouter,
    SelectWork {
        root_session_id: String,
        work_id: String,
        title: String,
    },
    ToggleSubstep(String),
    BeginRevision {
        root_session_id: String,
        work_id: String,
        title: String,
    },
    StopWork {
        root_session_id: String,
        work_id: String,
    },
    OpenTrace(String),
    OpenAttentionTarget(crate::AttentionNavTarget),
    RetryDeadReceipt(String),
    RetryDelivery {
        session_id: String,
        submission_id: Option<String>,
    },
    RetryRevision {
        root_session_id: String,
        work_id: String,
        req_id: String,
        edit_rev: u64,
    },
    CheckRevisionReceipts {
        root_session_id: String,
        work_id: String,
    },
    #[cfg(test)]
    OpenParentChat(String),
}

/// Callback dispatched by [`member_bar::WorkMemberBarView`] and
/// [`timeline::WorkStageCanvasView`].
pub type WorkStageActionHandler =
    Arc<dyn Fn(WorkStageAction, &mut Window, &mut App) + 'static>;

/// Isolated draft key used while viewing a read-only receipt so empty editor
/// state never overwrites the Router conversation's or Home's persisted draft.
#[cfg(test)]
pub const READONLY_RECEIPT_DRAFT_KEY: &str = "__readonly_receipt__";

/// Collision-free composer draft key scoped to `(root_session_id, work_id)`.
#[must_use]
pub fn work_draft_key(root_session_id: &str, work_id: &str) -> String {
    format!(
        "__work__:{}:{root_session_id}:{work_id}",
        root_session_id.len()
    )
}

/// Anchored target inside a main-stage Worker timeline used for exact
/// jump-to-message scrolling and transient focus-ring highlighting.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkStageMessageFocus {
    pub root_session_id: String,
    pub work_id: String,
    pub anchor: ChatHistoryAnchor,
    pub epoch: u64,
}

/// Concrete rendered timeline item matched by a [`ChatHistoryAnchor`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkStageAnchorTarget {
    /// Index into `WorkStageSnapshot::lines` rendered as a message card.
    LineIndex(usize),
    /// Index into `collect_step_turns` rendered as a folded substep group.
    SubstepGroup(usize),
}

/// Deterministic Worker-stage anchor resolution output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkStageResolvedAnchor {
    pub target: WorkStageAnchorTarget,
    pub expand_substep_key: Option<String>,
}

/// Canonical visibility check shared by [`resolve_work_stage_anchor`] and
/// [`timeline::WorkStageCanvasView`] so an accepted anchor always maps to a
/// rendered message card.
pub fn work_line_display_body(
    line: &ChatLine,
    i18n: &flowy_i18n::I18n,
) -> Option<String> {
    match line {
        ChatLine::User {
            text, submission, ..
        } => {
            let body = crate::quote::clean_user_message_body(
                text,
                submission.as_deref(),
            );
            Some(crate::ports::redact_trace_text(body.trim()))
        }
        ChatLine::Assistant { text, .. }
        | ChatLine::ArtifactText { text }
        | ChatLine::AutomationResult { text, .. } => {
            let clean =
                crate::feed::sanitize_user_facing_bubble(text, &|k| i18n.t(k));
            (!clean.trim().is_empty()).then_some(clean)
        }
        _ => None,
    }
}

/// Resolves `anchor` strictly by stable message ID, turn index, artifact ID,
/// or verification report inside a Worker's timeline (never guessing by title
/// or raw line index).
pub fn resolve_work_stage_anchor(
    lines: &[ChatLine],
    turn_status: &TurnStatus,
    anchor: &ChatHistoryAnchor,
    i18n: &flowy_i18n::I18n,
) -> Option<WorkStageResolvedAnchor> {
    match anchor {
        ChatHistoryAnchor::Message { kind, id } => {
            let target_id = id.trim();
            if target_id.is_empty() {
                return None;
            }
            for (ix, line) in lines.iter().enumerate() {
                let matched = match line {
                    ChatLine::User {
                        message_id: Some(mid),
                        ..
                    } => {
                        mid.trim() == target_id
                            && kind
                                .is_none_or(|k| k == ChatHistoryRowKind::User)
                            && work_line_display_body(line, i18n).is_some()
                    }
                    ChatLine::Assistant {
                        message_id: Some(mid),
                        ..
                    } => {
                        mid.trim() == target_id
                            && kind.is_none_or(|k| {
                                k == ChatHistoryRowKind::Assistant
                            })
                            && work_line_display_body(line, i18n).is_some()
                    }
                    _ => false,
                };
                if matched {
                    return Some(WorkStageResolvedAnchor {
                        target: WorkStageAnchorTarget::LineIndex(ix),
                        expand_substep_key: None,
                    });
                }
            }
        }
        ChatHistoryAnchor::TurnIndex(target_turn) => {
            let mut next_turn = 0_usize;
            let mut current_turn: Option<usize> = None;
            for (ix, line) in lines.iter().enumerate() {
                if matches!(line, ChatLine::User { .. }) {
                    let turn = next_turn;
                    next_turn = next_turn.saturating_add(1);
                    current_turn = Some(turn);
                }
                if current_turn.unwrap_or(0) == *target_turn
                    && work_line_display_body(line, i18n).is_some()
                {
                    return Some(WorkStageResolvedAnchor {
                        target: WorkStageAnchorTarget::LineIndex(ix),
                        expand_substep_key: None,
                    });
                }
            }
            let turns = crate::ports::execution_steps::collect_step_turns(
                lines,
                turn_status,
            );
            if turns
                .get(*target_turn)
                .is_some_and(|group| !group.steps.is_empty())
            {
                return Some(WorkStageResolvedAnchor {
                    target: WorkStageAnchorTarget::SubstepGroup(*target_turn),
                    expand_substep_key: Some(format!("turn-{target_turn}")),
                });
            }
        }
        ChatHistoryAnchor::Artifact(artifact_id) => {
            let wanted = artifact_id.trim();
            if wanted.is_empty() {
                return None;
            }
            let turns = crate::ports::execution_steps::collect_step_turns(
                lines,
                turn_status,
            );
            for (turn_ix, group) in turns.iter().enumerate() {
                let found = group.steps.iter().any(|step| {
                    matches!(
                        &step.kind,
                        crate::ports::execution_steps::StepKind::Artifact {
                            artifact_id: id
                        } if id.trim() == wanted
                    )
                });
                if found {
                    return Some(WorkStageResolvedAnchor {
                        target: WorkStageAnchorTarget::SubstepGroup(turn_ix),
                        expand_substep_key: Some(format!("turn-{turn_ix}")),
                    });
                }
            }
        }
        ChatHistoryAnchor::Verification {
            report_id,
            artifact_path,
        } => {
            let wanted_report = report_id.trim();
            let wanted_path = artifact_path.trim().replace('\\', "/");
            if wanted_report.is_empty() && wanted_path.is_empty() {
                return None;
            }
            let turns = crate::ports::execution_steps::collect_step_turns(
                lines,
                turn_status,
            );
            for (turn_ix, group) in turns.iter().enumerate() {
                let found = group.steps.iter().any(|step| {
                    matches!(
                        &step.kind,
                        crate::ports::execution_steps::StepKind::Verification {
                            report_id: rid,
                            artifact_path: ap,
                            ..
                        } if (!wanted_report.is_empty()
                            && rid.trim() == wanted_report)
                            || (wanted_report.is_empty()
                                && !wanted_path.is_empty()
                                && ap.trim().replace('\\', "/") == wanted_path)
                    )
                });
                if found {
                    return Some(WorkStageResolvedAnchor {
                        target: WorkStageAnchorTarget::SubstepGroup(turn_ix),
                        expand_substep_key: Some(format!("turn-{turn_ix}")),
                    });
                }
            }
        }
    }
    None
}

/// Owned main-stage Work reading state hosted on `StudioPanel`.
#[derive(Default)]
pub struct WorkStageState {
    pub active_view: ActiveWorkView,
    pub expanded_substeps: HashSet<String>,
    pub scroll: ScrollHandle,
    pub revisions: WorkRevisionLedger,
    pub pending_scroll_focus: Option<WorkStageMessageFocus>,
    pub pending_scroll_retries: u8,
    pub highlighted_message: Option<WorkStageMessageFocus>,
    pub(crate) highlight_task: Option<Task<()>>,
    pub(crate) rendered_focus_child: Rc<Cell<Option<(u64, usize)>>>,
}

impl std::fmt::Debug for WorkStageState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkStageState")
            .field("active_view", &self.active_view)
            .field("expanded_substeps", &self.expanded_substeps.len())
            .field("highlighted_message", &self.highlighted_message)
            .finish_non_exhaustive()
    }
}

impl WorkStageState {
    #[must_use]
    pub const fn is_active(&self) -> bool {
        !self.active_view.is_router()
    }

    pub fn clear_message_focus(&mut self) {
        self.pending_scroll_focus = None;
        self.pending_scroll_retries = 0;
        self.highlighted_message = None;
        self.highlight_task = None;
        self.rendered_focus_child.set(None);
    }

    pub fn reset_to_router(&mut self) {
        self.active_view = ActiveWorkView::Router;
        self.expanded_substeps.clear();
        self.clear_message_focus();
    }

    pub fn toggle_substep(&mut self, key: String) {
        if !self.expanded_substeps.remove(&key) {
            self.expanded_substeps.insert(key);
        }
    }
}

/// Builds the main-stage Work header, skipping the `agent.child_works` scan and
/// sibling pills when `include_siblings` is false (A2 `host_owns_shell_top_bar`
/// keeps a single floating work entry and stays `O(1)` at 10k works).
#[must_use]
pub fn build_member_bar_element_with_siblings(
    agent: &AgentHandle,
    state: &WorkStageState,
    include_siblings: bool,
    i18n: &flowy_i18n::I18n,
    on_action: WorkStageActionHandler,
) -> Option<AnyElement> {
    if state.active_view.is_router() {
        return None;
    }
    let root_session_id = state
        .active_view
        .root_session_id()
        .map(str::to_owned)
        .or_else(|| agent.active_session_id())
        .unwrap_or_default();
    let sibling_works = if !include_siblings || root_session_id.is_empty() {
        Vec::new()
    } else {
        agent.child_works(&root_session_id)
    };
    Some(
        member_bar::WorkMemberBarView {
            active_view: state.active_view.clone(),
            root_session_id,
            sibling_works,
            include_siblings,
            i18n: i18n.clone(),
            on_action,
        }
        .into_any_element(),
    )
}

/// Builds the main-stage Work/Receipt reading canvas; returns `None` on Router.
#[must_use]
pub fn build_stage_canvas_element(
    agent: &AgentHandle,
    state: &WorkStageState,
    visible_receipts: &[(AcceptedMessage, ReceiptState)],
    work_progress_index: &crate::board_projection::BoardWorkProgressIndex,
    i18n: &flowy_i18n::I18n,
    on_action: WorkStageActionHandler,
) -> Option<AnyElement> {
    if state.active_view.is_router() {
        return None;
    }
    let capabilities = match &state.active_view {
        ActiveWorkView::Router => return None,
        #[cfg(test)]
        ActiveWorkView::ReadOnlyReceipt { .. } => {
            WorkCapabilities::readonly_receipt()
        }
        ActiveWorkView::WorkSession {
            root_session_id,
            work_id,
            ..
        } => evaluate_work_capabilities(
            agent,
            root_session_id,
            work_id,
            visible_receipts,
        ),
    };
    let (snapshot, work_progress) = match &state.active_view {
        ActiveWorkView::Router => return None,
        ActiveWorkView::WorkSession { work_id, .. } => {
            let snap = agent.work_stage_snapshot(work_id);
            let progress = work_progress_index.by_session.get(work_id).cloned();
            (Some(snap), progress)
        }
        #[cfg(test)]
        ActiveWorkView::ReadOnlyReceipt { receipt, .. } => (
            None,
            work_progress_index.by_receipt.get(&receipt.id).cloned(),
        ),
    };
    #[cfg(test)]
    let (receipt_state, receipt_owner) = match &state.active_view {
        ActiveWorkView::ReadOnlyReceipt { receipt, .. } => {
            let r_state = visible_receipts
                .iter()
                .find(|(r, _)| r.id == receipt.id)
                .map(|(_, s)| *s);
            let owner = crate::popover_layout::resolve_receipt_owner(
                agent, receipt, i18n,
            );
            (r_state, owner)
        }
        _ => (None, String::new()),
    };
    let (revision_phase, revision_retry_target) = match &state.active_view {
        ActiveWorkView::WorkSession {
            root_session_id,
            work_id,
            ..
        } => (
            state.revisions.phase(root_session_id, work_id),
            state.revisions.retry_target(root_session_id, work_id),
        ),
        ActiveWorkView::Router => (None, None),
        #[cfg(test)]
        ActiveWorkView::ReadOnlyReceipt { .. } => (None, None),
    };
    Some(
        timeline::WorkStageCanvasView {
            active_view: state.active_view.clone(),
            snapshot,
            capabilities,
            revision_phase,
            revision_retry_target,
            #[cfg(test)]
            receipt_state,
            #[cfg(test)]
            receipt_owner,
            work_progress,
            expanded_substeps: state.expanded_substeps.clone(),
            scroll: state.scroll.clone(),
            highlighted_message: state.highlighted_message.clone(),
            pending_scroll_focus: state.pending_scroll_focus.clone(),
            rendered_focus_child: Rc::clone(&state.rendered_focus_child),
            i18n: i18n.clone(),
            on_action,
        }
        .into_any_element(),
    )
}
