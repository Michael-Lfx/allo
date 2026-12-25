//! Per-`(root_session_id, work_id)` Work revision lifecycle state machine,
//! idempotent `req_id` ledger, late-callback generation fencing, and live
//! receipt reconciliation. Zero timers or simulated states: every transition
//! is driven strictly by `DispatchWorkResult` and live kernel receipts/works.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use flowy_agent::{
    AcceptedMessage, AgentHandle, ChildWorkState, DispatchWorkResult,
    ReceiptState,
};

/// Real host-driven lifecycle phase of a Work revision request.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum WorkRevisionPhase {
    #[default]
    Idle,
    Submitting {
        req_id: String,
    },
    Accepted {
        req_id: String,
        receipt_id: String,
    },
    Running {
        req_id: String,
        receipt_id: String,
    },
    Failed {
        req_id: String,
        reason_key: &'static str,
    },
    Unknown {
        req_id: String,
        reason_key: &'static str,
    },
}

/// Canonical snapshot of unsent attachments associated with a Work revision
/// draft (valid tray/inline-token attachments plus whether any invalid tray
/// item exists). Text-only revisions always dispatch with an empty signature.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DraftAttachmentSignature {
    pub has_invalid: bool,
    pub valid: Vec<(std::path::PathBuf, u64, String, bool)>,
}

impl DraftAttachmentSignature {
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        !self.has_invalid && self.valid.is_empty()
    }
}

/// Live untrimmed revision draft state scoped to `(root_session_id, work_id)`,
/// kept strictly separate from immutable dispatched request snapshots so edits
/// in any phase (including `Submitting` / `Unknown`, `A -> B -> A`,
/// whitespace-only edits, or adding/removing unsent attachments) advance
/// `draft_rev` without blocking settlement.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorkDraftState {
    pub raw_text: String,
    pub attachments: DraftAttachmentSignature,
    pub draft_rev: u64,
}

/// Owned immutable request snapshot for the latest revision dispatch scoped
/// strictly to `(root_session_id, work_id)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkRevisionEntry {
    pub req_id: String,
    /// Compiled revision brief actually sent to `AgentHandle::revise_work`.
    pub text: String,
    /// Verbatim untrimmed editor text at dispatch time (may differ from `text`
    /// when whitespace collapses or `/skill` tokens are compiled out).
    pub raw_text: String,
    pub edit_rev: u64,
    pub generation: u64,
    pub phase: WorkRevisionPhase,
}

/// Preflight gate returned before calling `AgentHandle::revise_work`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RevisionSubmitGate {
    /// A request for this `(root, work)` is already in flight; duplicate Enter
    /// or clicks must dispatch zero additional requests.
    AlreadyInFlight { req_id: String },
    /// Previous request ended in an uncertain state; caller must inspect live
    /// receipts instead of auto-resending.
    BlockedUnknownPendingCheck {
        req_id: String,
        reason_key: &'static str,
    },
    /// Safe to dispatch `agent.revise_work` with the returned `req_id` and
    /// fencing `generation`.
    Dispatch {
        req_id: String,
        edit_rev: u64,
        generation: u64,
    },
}

/// Settlement disposition computed when an async `revise_work` job returns.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RevisionSettleDecision {
    /// Stale or stopped generation — must not clobber drafts, steal focus, or
    /// revive a stopped worker.
    StaleIgnored,
    /// Host accepted the revision and minted a real receipt.
    Accepted {
        receipt_id: String,
        submitted_draft_rev: u64,
    },
    /// Explicit failure: draft, revision target, and `req_id` stay intact so an
    /// unedited retry reuses the identical `req_id`.
    Failed { reason_key: &'static str },
    /// Uncertain outcome: enters `PendingCheck` (`Unknown`) and forbids
    /// automatic resend until live receipts are checked.
    Unknown { reason_key: &'static str },
}

fn mint_revision_req_id() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    let seq = NEXT.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("ui-rev-{nanos:032x}-{seq:08x}")
}

/// Classifies error keys whose backend commit outcome is uncertain and must
/// enter `Unknown` / `PendingCheck` instead of auto-retrying.
#[must_use]
pub fn is_uncertain_revision_error(code: &str) -> bool {
    matches!(
        code,
        "notice.receipt_quarantined"
            | "notice.work_revision_unknown"
            | "work_stage.revision_unknown"
            | "UNKNOWN"
            | "TIMEOUT"
            | "WORK_REVISION_UNCERTAIN"
    )
}

/// Per-`(root_session_id, work_id)` revision ledger hosted on `WorkStageState`.
#[derive(Clone, Debug, Default)]
pub struct WorkRevisionLedger {
    entries: HashMap<(String, String), WorkRevisionEntry>,
    drafts: HashMap<(String, String), WorkDraftState>,
}

impl WorkRevisionLedger {
    #[must_use]
    pub fn entry(
        &self,
        root_session_id: &str,
        work_id: &str,
    ) -> Option<&WorkRevisionEntry> {
        self.entries
            .get(&(root_session_id.to_owned(), work_id.to_owned()))
    }

    #[must_use]
    pub fn draft_raw_text(
        &self,
        root_session_id: &str,
        work_id: &str,
    ) -> Option<&str> {
        self.drafts
            .get(&(root_session_id.to_owned(), work_id.to_owned()))
            .map(|d| d.raw_text.as_str())
    }

    /// Seeds a persisted draft after restart without bumping an already tracked
    /// in-memory `draft_rev`.
    pub fn hydrate_draft_if_absent(
        &mut self,
        root_session_id: &str,
        work_id: &str,
        raw_text: &str,
        attachments: &DraftAttachmentSignature,
    ) {
        if raw_text.is_empty() && attachments.is_empty() {
            return;
        }
        let key = (root_session_id.to_owned(), work_id.to_owned());
        self.drafts.entry(key).or_insert_with(|| WorkDraftState {
            raw_text: raw_text.to_owned(),
            attachments: attachments.clone(),
            draft_rev: 1,
        });
    }

    /// Clears the tracked draft for `(root_session_id, work_id)` once its
    /// matching request has been accepted.
    pub fn clear_draft(&mut self, root_session_id: &str, work_id: &str) {
        self.drafts
            .remove(&(root_session_id.to_owned(), work_id.to_owned()));
    }

    #[must_use]
    pub fn phase(
        &self,
        root_session_id: &str,
        work_id: &str,
    ) -> Option<WorkRevisionPhase> {
        self.entry(root_session_id, work_id)
            .map(|e| e.phase.clone())
    }

    /// Returns `(req_id, edit_rev)` for the failed revision banner's retry
    /// button strictly when the latest request is `Failed` and the live draft
    /// has not been edited since that exact request was dispatched.
    #[must_use]
    pub fn retry_target(
        &self,
        root_session_id: &str,
        work_id: &str,
    ) -> Option<(String, u64)> {
        let key = (root_session_id.to_owned(), work_id.to_owned());
        let entry = self.entries.get(&key)?;
        if !matches!(entry.phase, WorkRevisionPhase::Failed { .. })
            || entry.req_id.is_empty()
        {
            return None;
        }
        let draft = self.drafts.get(&key)?;
        let same_rev = draft.draft_rev == entry.edit_rev;
        let same_raw = draft.raw_text == entry.raw_text;
        let no_attachments = draft.attachments.is_empty();
        (same_rev && same_raw && no_attachments)
            .then(|| (entry.req_id.clone(), entry.edit_rev))
    }

    /// Validates a `RetryRevision` click against its captured `(req_id, edit_rev)`
    /// snapshot, returning the preserved `(raw_text, compiled_brief)` pair only
    /// when the draft is completely unedited.
    #[must_use]
    pub fn retryable_submission(
        &self,
        root_session_id: &str,
        work_id: &str,
        req_id: &str,
        edit_rev: u64,
    ) -> Option<(String, String)> {
        let (live_req, live_rev) =
            self.retry_target(root_session_id, work_id)?;
        if live_req != req_id || live_rev != edit_rev {
            return None;
        }
        let entry = self.entry(root_session_id, work_id)?;
        Some((entry.raw_text.clone(), entry.text.clone()))
    }

    /// Returns `true` strictly when `(root, work)`'s current draft matches the
    /// exact immutable request snapshot `(req_id, submitted_draft_rev)` with no
    /// unsent attachments (and matches `active_draft` when currently mounted).
    #[must_use]
    pub fn draft_matches_request(
        &self,
        root_session_id: &str,
        work_id: &str,
        req_id: &str,
        submitted_draft_rev: u64,
        active_draft: Option<(&str, &DraftAttachmentSignature)>,
    ) -> bool {
        let key = (root_session_id.to_owned(), work_id.to_owned());
        let Some(entry) = self.entries.get(&key) else {
            return false;
        };
        let Some(draft) = self.drafts.get(&key) else {
            return false;
        };
        if entry.req_id != req_id
            || entry.edit_rev != submitted_draft_rev
            || draft.draft_rev != submitted_draft_rev
            || draft.raw_text != entry.raw_text
            || !draft.attachments.is_empty()
        {
            return false;
        }
        active_draft.is_none_or(|(raw, attachments)| {
            raw == draft.raw_text && attachments.is_empty()
        })
    }

    /// Evaluates whether `(root_session_id, work_id)` may dispatch a revision
    /// for `(raw_text, compiled_brief)`, reusing the exact `req_id` only on
    /// unedited-epoch retries after explicit failure, minting a new `req_id`
    /// whenever the raw draft epoch changed (including `A -> B -> A` or
    /// whitespace-only edits), deduplicating double-Enter while `Submitting`,
    /// and refusing resend while `Unknown`.
    pub fn prepare_submit(
        &mut self,
        root_session_id: &str,
        work_id: &str,
        raw_text: &str,
        compiled_brief: &str,
    ) -> RevisionSubmitGate {
        let key = (root_session_id.to_owned(), work_id.to_owned());
        let compiled = compiled_brief.trim();
        let draft = self.drafts.entry(key.clone()).or_default();
        if draft.draft_rev == 0
            || draft.raw_text != raw_text
            || !draft.attachments.is_empty()
        {
            raw_text.clone_into(&mut draft.raw_text);
            draft.attachments = DraftAttachmentSignature::default();
            draft.draft_rev = draft.draft_rev.saturating_add(1);
        }
        let current_draft_rev = draft.draft_rev;
        if let Some(existing) = self.entries.get_mut(&key) {
            match &existing.phase {
                WorkRevisionPhase::Submitting { req_id } => {
                    return RevisionSubmitGate::AlreadyInFlight {
                        req_id: req_id.clone(),
                    };
                }
                WorkRevisionPhase::Unknown { req_id, reason_key } => {
                    return RevisionSubmitGate::BlockedUnknownPendingCheck {
                        req_id: req_id.clone(),
                        reason_key,
                    };
                }
                WorkRevisionPhase::Failed { .. }
                    if !existing.req_id.is_empty()
                        && existing.edit_rev == current_draft_rev
                        && existing.raw_text == raw_text
                        && existing.text == compiled =>
                {
                    let req_id = existing.req_id.clone();
                    let edit_rev = existing.edit_rev;
                    let generation = existing.generation;
                    existing.phase = WorkRevisionPhase::Submitting {
                        req_id: req_id.clone(),
                    };
                    return RevisionSubmitGate::Dispatch {
                        req_id,
                        edit_rev,
                        generation,
                    };
                }
                _ => {
                    let generation = existing.generation.saturating_add(1);
                    let req_id = mint_revision_req_id();
                    *existing = WorkRevisionEntry {
                        req_id: req_id.clone(),
                        text: compiled.to_owned(),
                        raw_text: raw_text.to_owned(),
                        edit_rev: current_draft_rev,
                        generation,
                        phase: WorkRevisionPhase::Submitting {
                            req_id: req_id.clone(),
                        },
                    };
                    return RevisionSubmitGate::Dispatch {
                        req_id,
                        edit_rev: current_draft_rev,
                        generation,
                    };
                }
            }
        }
        let req_id = mint_revision_req_id();
        let entry = WorkRevisionEntry {
            req_id: req_id.clone(),
            text: compiled.to_owned(),
            raw_text: raw_text.to_owned(),
            edit_rev: current_draft_rev,
            generation: 1,
            phase: WorkRevisionPhase::Submitting {
                req_id: req_id.clone(),
            },
        };
        self.entries.insert(key, entry);
        RevisionSubmitGate::Dispatch {
            req_id,
            edit_rev: current_draft_rev,
            generation: 1,
        }
    }

    /// Records a real untrimmed draft text or attachment change in ANY phase
    /// (including `Submitting` and `Unknown`) without mutating any immutable
    /// request snapshot or bumping its fencing `generation`. Returns `true`
    /// when the draft changed.
    pub fn note_draft_edited(
        &mut self,
        root_session_id: &str,
        work_id: &str,
        next_raw_text: &str,
        next_attachments: &DraftAttachmentSignature,
    ) -> bool {
        let key = (root_session_id.to_owned(), work_id.to_owned());
        if next_raw_text.is_empty()
            && next_attachments.is_empty()
            && !self.drafts.contains_key(&key)
        {
            return false;
        }
        let draft = self.drafts.entry(key.clone()).or_default();
        if draft.raw_text == next_raw_text
            && draft.attachments == *next_attachments
        {
            return false;
        }
        next_raw_text.clone_into(&mut draft.raw_text);
        draft.attachments.clone_from(next_attachments);
        draft.draft_rev = draft.draft_rev.saturating_add(1);
        if let Some(entry) = self.entries.get_mut(&key)
            && matches!(entry.phase, WorkRevisionPhase::Failed { .. })
        {
            entry.phase = WorkRevisionPhase::Idle;
        }
        true
    }

    /// Bumps generation and resets phase when the user stops/cancels a worker,
    /// ensuring late `revise_work` callbacks can never revive stopped work and
    /// clearing `req_id` so subsequent revisions mint a fresh request ID.
    pub fn mark_stopped(&mut self, root_session_id: &str, work_id: &str) {
        let key = (root_session_id.to_owned(), work_id.to_owned());
        if let Some(entry) = self.entries.get_mut(&key) {
            entry.generation = entry.generation.saturating_add(1);
            entry.req_id.clear();
            entry.phase = WorkRevisionPhase::Idle;
        } else {
            self.entries.insert(
                key,
                WorkRevisionEntry {
                    req_id: String::new(),
                    text: String::new(),
                    raw_text: String::new(),
                    edit_rev: 0,
                    generation: 1,
                    phase: WorkRevisionPhase::Idle,
                },
            );
        }
    }

    /// Settles an async `revise_work` completion against its fencing
    /// `(generation, req_id)`.
    pub fn settle_dispatch(
        &mut self,
        root_session_id: &str,
        work_id: &str,
        generation: u64,
        req_id: &str,
        outcome: Result<DispatchWorkResult, &'static str>,
    ) -> RevisionSettleDecision {
        let key = (root_session_id.to_owned(), work_id.to_owned());
        let Some(entry) = self.entries.get_mut(&key) else {
            return RevisionSettleDecision::StaleIgnored;
        };
        if entry.generation != generation
            || entry.req_id != req_id
            || !matches!(entry.phase, WorkRevisionPhase::Submitting { .. })
        {
            return RevisionSettleDecision::StaleIgnored;
        }
        match outcome {
            Ok(res) => {
                let is_running =
                    matches!(res.status.as_str(), "running" | "verifying");
                entry.phase = if res.deduplicated
                    && !matches!(
                        res.status.as_str(),
                        "running" | "verifying" | "queued" | "retrying"
                    ) {
                    // Replaying a terminal or superseded receipt cannot
                    // confirm that the current run has stopped writing.
                    WorkRevisionPhase::Idle
                } else if is_running {
                    WorkRevisionPhase::Running {
                        req_id: req_id.to_owned(),
                        receipt_id: res.receipt_id.clone(),
                    }
                } else {
                    WorkRevisionPhase::Accepted {
                        req_id: req_id.to_owned(),
                        receipt_id: res.receipt_id.clone(),
                    }
                };
                RevisionSettleDecision::Accepted {
                    receipt_id: res.receipt_id,
                    submitted_draft_rev: entry.edit_rev,
                }
            }
            Err(code) if is_uncertain_revision_error(code) => {
                entry.phase = WorkRevisionPhase::Unknown {
                    req_id: req_id.to_owned(),
                    reason_key: code,
                };
                RevisionSettleDecision::Unknown { reason_key: code }
            }
            Err(code) => {
                let code = match code {
                    "ASSIGNMENT_CONFLICT" => {
                        "work_stage.revision_assignment_conflict"
                    }
                    "WORK_QUEUE_FULL" => "work_stage.revision_queue_full",
                    _ => code,
                };
                entry.phase = WorkRevisionPhase::Failed {
                    req_id: req_id.to_owned(),
                    reason_key: code,
                };
                RevisionSettleDecision::Failed { reason_key: code }
            }
        }
    }

    /// Reconciles tracked revision phases strictly from real live kernel
    /// receipts and `ChildWorkSummary` snapshots (zero synthetic timers).
    /// Cross-verifies visible receipts by `(root_id, work_id, req_id)` and
    /// optional `receipt_id`, delegates terminal/off-list lookups to
    /// `AgentHandle`'s bounded query, and preserves a recoverable `Unknown`
    /// phase whenever storage reads fail so duplicate dispatch stays blocked.
    pub fn reconcile_from_live(
        &mut self,
        agent: &AgentHandle,
        _store_root: &std::path::Path,
        visible_receipts: &[(AcceptedMessage, ReceiptState)],
    ) -> bool {
        let mut changed = false;
        let keys: Vec<(String, String)> =
            self.entries.keys().cloned().collect();
        for key in keys {
            let (root_id, work_id) = &key;
            let work_summary = agent
                .child_works(root_id)
                .into_iter()
                .find(|w| w.work_id == *work_id);
            let Some(entry) = self.entries.get_mut(&key) else {
                continue;
            };
            if work_summary
                .as_ref()
                .is_some_and(|w| w.state == ChildWorkState::Stopped)
                // A stopped previous attempt can still be visible while a
                // revision is being submitted. Only an explicit user stop
                // invalidates the in-flight callback via mark_stopped.
                && matches!(entry.phase, WorkRevisionPhase::Running { .. })
            {
                entry.generation = entry.generation.saturating_add(1);
                entry.req_id.clear();
                entry.phase = WorkRevisionPhase::Idle;
                changed = true;
                continue;
            }
            if work_summary
                .as_ref()
                .is_some_and(|w| w.state == ChildWorkState::NeedsVerification)
                && matches!(entry.phase, WorkRevisionPhase::Failed { .. })
            {
                entry.generation = entry.generation.saturating_add(1);
                entry.req_id.clear();
                entry.phase = WorkRevisionPhase::Idle;
                changed = true;
                continue;
            }
            match entry.phase.clone() {
                WorkRevisionPhase::Accepted { req_id, receipt_id }
                | WorkRevisionPhase::Running { req_id, receipt_id } => {
                    if let Some((_, r_state)) =
                        visible_receipts.iter().rev().find(|(r, _)| {
                            agent.matches_work_revision_receipt(
                                r,
                                root_id,
                                work_id,
                                &req_id,
                                Some(&receipt_id),
                            )
                        })
                    {
                        changed |= apply_receipt_state(
                            entry, req_id, receipt_id, *r_state, false,
                        );
                    } else {
                        match agent.work_revision_receipt_state(
                            root_id,
                            work_id,
                            &req_id,
                            Some(&receipt_id),
                        ) {
                            Ok(Some((matched_id, r_state))) => {
                                changed |= apply_receipt_state(
                                    entry, req_id, matched_id, r_state, false,
                                );
                            }
                            Err(_) => {
                                // Storage read failed: preserve `req_id` and
                                // move into recoverable `Unknown` instead of
                                // falling through to `work_summary` and risking
                                // duplicate dispatch.
                                let next = WorkRevisionPhase::Unknown {
                                    req_id,
                                    reason_key: "work_stage.revision_unknown",
                                };
                                if next != entry.phase {
                                    entry.phase = next;
                                    changed = true;
                                }
                            }
                            Ok(None) => {
                                if let Some(summary) = work_summary.as_ref() {
                                    let already_running = matches!(
                                        entry.phase,
                                        WorkRevisionPhase::Running { .. }
                                    );
                                    let next = match summary.state {
                                        ChildWorkState::Running
                                        | ChildWorkState::Verifying => {
                                            WorkRevisionPhase::Running {
                                                req_id,
                                                receipt_id,
                                            }
                                        }
                                        ChildWorkState::NeedsVerification => {
                                            WorkRevisionPhase::Unknown {
                                                req_id,
                                                reason_key: "notice.retry_needs_verification",
                                            }
                                        }
                                        ChildWorkState::Completed
                                        | ChildWorkState::Delivered
                                        | ChildWorkState::Idle
                                            if already_running =>
                                        {
                                            entry.req_id.clear();
                                            WorkRevisionPhase::Idle
                                        }
                                        _ => entry.phase.clone(),
                                    };
                                    if next != entry.phase {
                                        entry.phase = next;
                                        changed = true;
                                    }
                                }
                            }
                        }
                    }
                }
                WorkRevisionPhase::Unknown { req_id, .. } => {
                    let visible_match = visible_receipts
                        .iter()
                        .rev()
                        .find(|(r, _)| {
                            agent.matches_work_revision_receipt(
                                r, root_id, work_id, &req_id, None,
                            )
                        })
                        .map(|(rcpt, r_state)| (rcpt.id.clone(), *r_state));
                    if let Some((rcpt_id, r_state)) = visible_match {
                        changed |= apply_receipt_state(
                            entry, req_id, rcpt_id, r_state, true,
                        );
                    } else if let Ok(Some((rcpt_id, r_state))) = agent
                        .work_revision_receipt_state(
                            root_id, work_id, &req_id, None,
                        )
                    {
                        changed |= apply_receipt_state(
                            entry, req_id, rcpt_id, r_state, true,
                        );
                    }
                    // On `Ok(None)` or `Err(_)`, keep the recoverable `Unknown`
                    // phase and `req_id` untouched so duplicate dispatch stays
                    // blocked until a subsequent live read succeeds.
                }
                WorkRevisionPhase::Idle
                | WorkRevisionPhase::Submitting { .. }
                | WorkRevisionPhase::Failed { .. } => {}
            }
        }
        changed
    }
}

fn apply_receipt_state(
    entry: &mut WorkRevisionEntry,
    req_id: String,
    receipt_id: String,
    r_state: ReceiptState,
    preserve_unknown_reason: bool,
) -> bool {
    let next = match r_state {
        ReceiptState::Running => {
            WorkRevisionPhase::Running { req_id, receipt_id }
        }
        ReceiptState::Queued | ReceiptState::Retrying => {
            WorkRevisionPhase::Accepted { req_id, receipt_id }
        }
        ReceiptState::Dead => WorkRevisionPhase::Failed {
            req_id,
            reason_key: "notice.receipt_gave_up",
        },
        ReceiptState::Quarantined if preserve_unknown_reason => {
            entry.phase.clone()
        }
        ReceiptState::Quarantined => WorkRevisionPhase::Unknown {
            req_id,
            reason_key: "notice.receipt_quarantined",
        },
        ReceiptState::Completed | ReceiptState::Cancelled => {
            entry.req_id.clear();
            WorkRevisionPhase::Idle
        }
    };
    if next == entry.phase {
        false
    } else {
        entry.phase = next;
        true
    }
}

/// Renders the live Work revision lifecycle banner (Submitting / Accepted /
/// Running / Failed + Retry / Unknown + Check Receipts) without timers or mocks.
#[must_use]
pub fn render_revision_status_banner(
    revision_phase: Option<&WorkRevisionPhase>,
    retry_target: Option<&(String, u64)>,
    root_session_id: &str,
    work_id: &str,
    i18n: &flowy_i18n::I18n,
    theme: flowy_ui::ResolvedTheme,
    on_action: &super::WorkStageActionHandler,
) -> Option<gpui::AnyElement> {
    use flowy_ui as theme_ui;
    use flowy_ui::prelude::*;
    use gpui::{IntoElement, div, prelude::*};
    use std::sync::Arc;

    let phase = revision_phase?;
    match phase {
        WorkRevisionPhase::Idle => None,
        WorkRevisionPhase::Submitting { .. } => Some(
            div()
                .id("work-revision-status-banner")
                .debug_selector(|| "work-revision-status-banner".to_owned())
                .w_full()
                .px(theme.space(12.))
                .py(theme.space(8.))
                .rounded(theme.radius_control())
                .border_1()
                .border_color(theme.hairline())
                .bg(theme.soft())
                .text_size(theme.caption_size())
                .text_color(theme.ink())
                .child(i18n.t("work_stage.revision_submitting"))
                .into_any_element(),
        ),
        WorkRevisionPhase::Accepted { .. } => Some(
            div()
                .id("work-revision-status-banner")
                .debug_selector(|| "work-revision-status-banner".to_owned())
                .w_full()
                .px(theme.space(12.))
                .py(theme.space(8.))
                .rounded(theme.radius_control())
                .border_1()
                .border_color(theme.status_active().opacity(0.45))
                .bg(theme.card())
                .text_size(theme.caption_size())
                .text_color(theme.status_active())
                .child(i18n.t("work_stage.revision_accepted"))
                .into_any_element(),
        ),
        WorkRevisionPhase::Running { .. } => Some(
            div()
                .id("work-revision-status-banner")
                .debug_selector(|| "work-revision-status-banner".to_owned())
                .w_full()
                .px(theme.space(12.))
                .py(theme.space(8.))
                .rounded(theme.radius_control())
                .border_1()
                .border_color(theme.status_active().opacity(0.45))
                .bg(theme.card())
                .text_size(theme.caption_size())
                .text_color(theme.status_active())
                .child(i18n.t("work_stage.revision_running"))
                .into_any_element(),
        ),
        WorkRevisionPhase::Failed { reason_key, .. } => {
            let root_retry = root_session_id.to_owned();
            let wid_retry = work_id.to_owned();
            let on_retry = Arc::clone(on_action);
            let retry_snapshot = retry_target.cloned();
            let detail = format!(
                "{} · {}",
                i18n.t("work_stage.revision_failed"),
                i18n.t(reason_key)
            );
            Some(
                div()
                    .id("work-revision-status-banner")
                    .debug_selector(|| "work-revision-status-banner".to_owned())
                    .w_full()
                    .px(theme.space(12.))
                    .py(theme.space(8.))
                    .rounded(theme.radius_control())
                    .border_1()
                    .border_color(theme.danger().opacity(0.45))
                    .bg(theme.danger().opacity(0.08))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(theme.space(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(theme.caption_size())
                            .text_color(theme.danger())
                            .whitespace_normal()
                            .child(crate::selectable::label(detail)),
                    )
                    .when_some(retry_snapshot, |row, (req_id, edit_rev)| {
                        row.child(
                            theme_ui::Button::new(
                                "work-revision-retry",
                                i18n.t("work_stage.revision_retry"),
                            )
                            .variant(theme_ui::ControlVariant::Secondary)
                            .size(theme_ui::ControlSize::Small)
                            .on_click(
                                move |_, window, cx| {
                                    on_retry(
                                        super::WorkStageAction::RetryRevision {
                                            root_session_id: root_retry.clone(),
                                            work_id: wid_retry.clone(),
                                            req_id: req_id.clone(),
                                            edit_rev,
                                        },
                                        window,
                                        cx,
                                    );
                                },
                            ),
                        )
                    })
                    .into_any_element(),
            )
        }
        WorkRevisionPhase::Unknown { .. } => {
            let root_chk = root_session_id.to_owned();
            let wid_chk = work_id.to_owned();
            let on_chk = Arc::clone(on_action);
            Some(
                div()
                    .id("work-revision-status-banner")
                    .debug_selector(|| "work-revision-status-banner".to_owned())
                    .w_full()
                    .px(theme.space(12.))
                    .py(theme.space(8.))
                    .rounded(theme.radius_control())
                    .border_1()
                    .border_color(theme.status_attention().opacity(0.45))
                    .bg(theme.status_attention_bg())
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(theme.space(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(theme.caption_size())
                            .text_color(theme.status_attention())
                            .whitespace_normal()
                            .child(crate::selectable::label(
                                i18n.t("work_stage.revision_unknown"),
                            )),
                    )
                    .child(
                        theme_ui::Button::new(
                            "work-revision-check-receipts",
                            i18n.t("work_stage.revision_check_receipts"),
                        )
                        .variant(theme_ui::ControlVariant::Secondary)
                        .size(theme_ui::ControlSize::Small)
                        .on_click(
                            move |_, window, cx| {
                                on_chk(
                                super::WorkStageAction::CheckRevisionReceipts {
                                    root_session_id: root_chk.clone(),
                                    work_id: wid_chk.clone(),
                                },
                                window,
                                cx,
                            );
                            },
                        ),
                    )
                    .into_any_element(),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flowy_agent::{
        AcceptanceQueue, DispatchOrigin, LlmConfig, WorkAccessMode,
    };

    fn seed_two_roots_with_workers(root: &std::path::Path) {
        let sessions = root.join("sessions");
        std::fs::create_dir_all(&sessions).expect("create sessions dir");
        std::fs::write(
            sessions.join("history.json"),
            serde_json::json!({
                "active": "r-alpha",
                "sessions": [
                    {
                        "id": "r-alpha",
                        "title": "Alpha Router",
                        "titled": true,
                        "updated_at": 500,
                        "role": "router",
                        "status": {"kind": "idle"},
                        "messages": []
                    },
                    {
                        "id": "w-a1",
                        "title": "Alpha Worker 1",
                        "titled": true,
                        "updated_at": 510,
                        "role": "worker",
                        "root_session_id": "r-alpha",
                        "access_mode": "read_only",
                        "status": {"kind": "completed"},
                        "messages": []
                    },
                    {
                        "id": "w-a2",
                        "title": "Alpha Worker 2",
                        "titled": true,
                        "updated_at": 520,
                        "role": "worker",
                        "root_session_id": "r-alpha",
                        "access_mode": "read_only",
                        "status": {"kind": "completed"},
                        "messages": []
                    },
                    {
                        "id": "r-beta",
                        "title": "Beta Router",
                        "titled": true,
                        "updated_at": 530,
                        "role": "router",
                        "status": {"kind": "idle"},
                        "messages": []
                    },
                    {
                        "id": "w-b1",
                        "title": "Beta Worker 1",
                        "titled": true,
                        "updated_at": 540,
                        "role": "worker",
                        "root_session_id": "r-beta",
                        "access_mode": "read_only",
                        "status": {"kind": "completed"},
                        "messages": []
                    }
                ]
            })
            .to_string(),
        )
        .expect("write history.json");
    }

    fn dispatch_and_expect(
        ledger: &mut WorkRevisionLedger,
        root_id: &str,
        work_id: &str,
        brief: &str,
    ) -> (String, u64) {
        let RevisionSubmitGate::Dispatch {
            req_id, generation, ..
        } = ledger.prepare_submit(root_id, work_id, brief, brief)
        else {
            panic!("expected Dispatch gate for ({root_id}, {work_id})");
        };
        (req_id, generation)
    }

    #[test]
    fn reconcile_from_live_rejects_cross_root_and_cross_worker_visible_receipts()
     {
        let root = crate::test_support::temp_test_path("rev-visible-isolation");
        let fixture_root =
            crate::test_support::temp_test_path("rev-visible-fixtures");
        seed_two_roots_with_workers(&root);
        let agent = AgentHandle::with_config(
            root.clone(),
            LlmConfig {
                api_key: None,
                ..LlmConfig::default()
            },
        );
        let mut ledger = WorkRevisionLedger::default();
        let (req_unknown, gen_unknown) =
            dispatch_and_expect(&mut ledger, "r-alpha", "w-a1", "check a1");
        assert_eq!(
            ledger.settle_dispatch(
                "r-alpha",
                "w-a1",
                gen_unknown,
                &req_unknown,
                Err("notice.receipt_quarantined"),
            ),
            RevisionSettleDecision::Unknown {
                reason_key: "notice.receipt_quarantined",
            }
        );

        let (req_accepted, gen_accepted) =
            dispatch_and_expect(&mut ledger, "r-alpha", "w-a2", "check a2");
        assert!(matches!(
            ledger.settle_dispatch(
                "r-alpha",
                "w-a2",
                gen_accepted,
                &req_accepted,
                Ok(DispatchWorkResult {
                    work_id: "w-a2".into(),
                    receipt_id: "rcpt-a2".into(),
                    status: "queued".into(),
                    access_mode: WorkAccessMode::ReadOnly,
                    deduplicated: false,
                }),
            ),
            RevisionSettleDecision::Accepted { .. }
        ));

        // Build forged/cross-scoped visible receipts in a separate fixture queue
        // so `agent`'s own receipt store stays empty.
        let fixture_queue = AcceptanceQueue::new(fixture_root.clone());
        let now = 1_760_000_300_000_u64;
        let sibling_same_req = fixture_queue
            .accept_strict_with_origin(
                "w-a2",
                "sibling same req",
                Some(&req_unknown),
                DispatchOrigin {
                    router_session_id: Some("r-alpha".into()),
                    dispatch_identity: Some(format!("req:{req_unknown}")),
                    ..DispatchOrigin::default()
                },
                now,
            )
            .expect("sibling fixture");
        let foreign_root_same_worker_and_req = fixture_queue
            .accept_strict_with_origin(
                "w-a1",
                "foreign root same worker",
                Some(&req_unknown),
                DispatchOrigin {
                    router_session_id: Some("r-beta".into()),
                    dispatch_identity: Some(format!("req:{req_unknown}")),
                    ..DispatchOrigin::default()
                },
                now + 1,
            )
            .expect("foreign root fixture");
        let mut foreign_same_receipt_id = fixture_queue
            .accept_strict_with_origin(
                "w-b1",
                "foreign same receipt id",
                Some(&req_accepted),
                DispatchOrigin {
                    router_session_id: Some("r-beta".into()),
                    dispatch_identity: Some(format!("req:{req_accepted}")),
                    ..DispatchOrigin::default()
                },
                now + 2,
            )
            .expect("foreign receipt id fixture");
        "rcpt-a2".clone_into(&mut foreign_same_receipt_id.id);

        let mut same_owner_wrong_req = fixture_queue
            .accept_strict_with_origin(
                "w-a2",
                "same owner wrong req",
                Some("req-other"),
                DispatchOrigin {
                    router_session_id: Some("r-alpha".into()),
                    dispatch_identity: Some("req:req-other".into()),
                    ..DispatchOrigin::default()
                },
                now + 3,
            )
            .expect("wrong req fixture");
        "rcpt-a2".clone_into(&mut same_owner_wrong_req.id);

        let mismatched_visible = vec![
            (sibling_same_req, ReceiptState::Running),
            (foreign_root_same_worker_and_req, ReceiptState::Running),
            (foreign_same_receipt_id, ReceiptState::Completed),
            (same_owner_wrong_req, ReceiptState::Completed),
        ];
        assert!(
            !ledger.reconcile_from_live(&agent, &root, &mismatched_visible),
            "cross-root, cross-worker, and mismatched-req visible receipts must be ignored"
        );
        assert_eq!(
            ledger.phase("r-alpha", "w-a1"),
            Some(WorkRevisionPhase::Unknown {
                req_id: req_unknown.clone(),
                reason_key: "notice.receipt_quarantined",
            })
        );
        assert_eq!(
            ledger.phase("r-alpha", "w-a2"),
            Some(WorkRevisionPhase::Accepted {
                req_id: req_accepted.clone(),
                receipt_id: "rcpt-a2".into(),
            })
        );

        // Matching `(r-alpha, w-a1, req_unknown)` visible receipt transitions
        // only `w-a1`, leaving `w-a2` untouched.
        let matching_a1 = fixture_queue
            .accept_strict_with_origin(
                "w-a1",
                "matching a1",
                Some(&req_unknown),
                DispatchOrigin {
                    router_session_id: Some("r-alpha".into()),
                    dispatch_identity: Some(format!("req:{req_unknown}")),
                    ..DispatchOrigin::default()
                },
                now + 4,
            )
            .expect("matching a1 fixture");
        let matched_id = matching_a1.id.clone();
        assert!(ledger.reconcile_from_live(
            &agent,
            &root,
            &[(matching_a1, ReceiptState::Running)],
        ));
        assert_eq!(
            ledger.phase("r-alpha", "w-a1"),
            Some(WorkRevisionPhase::Running {
                req_id: req_unknown,
                receipt_id: matched_id,
            })
        );
        assert_eq!(
            ledger.phase("r-alpha", "w-a2"),
            Some(WorkRevisionPhase::Accepted {
                req_id: req_accepted,
                receipt_id: "rcpt-a2".into(),
            })
        );

        drop(agent);
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(fixture_root);
    }

    #[test]
    fn reconcile_from_live_preserves_recoverable_unknown_on_storage_error_and_blocks_duplicate_dispatch()
     {
        let root =
            crate::test_support::temp_test_path("rev-storage-err-unknown");
        seed_two_roots_with_workers(&root);
        let agent = AgentHandle::with_config(
            root.clone(),
            LlmConfig {
                api_key: None,
                ..LlmConfig::default()
            },
        );
        let mut ledger = WorkRevisionLedger::default();

        // Entry 1: already `Unknown`.
        let (req_unknown, gen_unknown) =
            dispatch_and_expect(&mut ledger, "r-alpha", "w-a1", "rev a1");
        assert_eq!(
            ledger.settle_dispatch(
                "r-alpha",
                "w-a1",
                gen_unknown,
                &req_unknown,
                Err("notice.receipt_quarantined"),
            ),
            RevisionSettleDecision::Unknown {
                reason_key: "notice.receipt_quarantined",
            }
        );

        // Entry 2: `Running` while worker's prior history status is `completed`.
        let (req_running, gen_running) =
            dispatch_and_expect(&mut ledger, "r-alpha", "w-a2", "rev a2");
        assert!(matches!(
            ledger.settle_dispatch(
                "r-alpha",
                "w-a2",
                gen_running,
                &req_running,
                Ok(DispatchWorkResult {
                    work_id: "w-a2".into(),
                    receipt_id: "rcpt-running-a2".into(),
                    status: "running".into(),
                    access_mode: WorkAccessMode::ReadOnly,
                    deduplicated: false,
                }),
            ),
            RevisionSettleDecision::Accepted { .. }
        ));

        // Corrupt `runtime.sqlite` so bounded `AgentHandle` lookup returns `Err`.
        std::fs::write(root.join("runtime.sqlite"), b"corrupt-sqlite-payload")
            .expect("corrupt runtime.sqlite");

        assert!(
            ledger.reconcile_from_live(&agent, &root, &[]),
            "Running entry must transition to recoverable Unknown on storage read failure"
        );
        assert_eq!(
            ledger.phase("r-alpha", "w-a1"),
            Some(WorkRevisionPhase::Unknown {
                req_id: req_unknown.clone(),
                reason_key: "notice.receipt_quarantined",
            })
        );
        assert_eq!(
            ledger.phase("r-alpha", "w-a2"),
            Some(WorkRevisionPhase::Unknown {
                req_id: req_running.clone(),
                reason_key: "work_stage.revision_unknown",
            }),
            "storage read error must not silently fall through to Idle via work_summary"
        );
        assert_eq!(
            ledger.prepare_submit("r-alpha", "w-a1", "rev a1", "rev a1"),
            RevisionSubmitGate::BlockedUnknownPendingCheck {
                req_id: req_unknown.clone(),
                reason_key: "notice.receipt_quarantined",
            }
        );
        assert_eq!(
            ledger.prepare_submit("r-alpha", "w-a2", "rev a2", "rev a2"),
            RevisionSubmitGate::BlockedUnknownPendingCheck {
                req_id: req_running.clone(),
                reason_key: "work_stage.revision_unknown",
            }
        );

        // Restore healthy storage with real completed receipts for both entries.
        std::fs::remove_file(root.join("runtime.sqlite"))
            .expect("remove corrupt runtime.sqlite");
        let queue = AcceptanceQueue::new(root.clone());
        let now = 1_760_000_400_000_u64;
        for (wid, req_id, attempt_id) in [
            ("w-a1", req_unknown.as_str(), "att-rec-a1"),
            ("w-a2", req_running.as_str(), "att-rec-a2"),
        ] {
            let rcpt = queue
                .accept_strict_with_origin(
                    wid,
                    "recovered",
                    Some(req_id),
                    DispatchOrigin {
                        router_session_id: Some("r-alpha".into()),
                        dispatch_identity: Some(format!("req:{req_id}")),
                        ..DispatchOrigin::default()
                    },
                    now,
                )
                .expect("accept recovered receipt");
            queue
                .take(&rcpt.id, attempt_id, now, 60_000)
                .expect("take recovered")
                .expect("claimed recovered");
            queue
                .complete(&rcpt.id, attempt_id, now + 1)
                .expect("complete recovered");
        }

        assert!(ledger.reconcile_from_live(&agent, &root, &[]));
        assert_eq!(
            ledger.phase("r-alpha", "w-a1"),
            Some(WorkRevisionPhase::Idle)
        );
        assert_eq!(
            ledger.phase("r-alpha", "w-a2"),
            Some(WorkRevisionPhase::Idle)
        );
        assert!(matches!(
            ledger.prepare_submit("r-alpha", "w-a1", "next rev", "next rev"),
            RevisionSubmitGate::Dispatch { .. }
        ));

        drop(agent);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn reconcile_from_live_bounded_lookup_resolves_terminal_receipt_and_ignores_foreign_db_rows()
     {
        let root = crate::test_support::temp_test_path("rev-bounded-db-scope");
        seed_two_roots_with_workers(&root);
        let agent = AgentHandle::with_config(
            root.clone(),
            LlmConfig {
                api_key: None,
                ..LlmConfig::default()
            },
        );
        let mut ledger = WorkRevisionLedger::default();
        let (req_u, gen_u) =
            dispatch_and_expect(&mut ledger, "r-alpha", "w-a1", "scoped rev");
        assert_eq!(
            ledger.settle_dispatch(
                "r-alpha",
                "w-a1",
                gen_u,
                &req_u,
                Err("work_stage.revision_unknown"),
            ),
            RevisionSettleDecision::Unknown {
                reason_key: "work_stage.revision_unknown",
            }
        );

        let queue = AcceptanceQueue::new(root.clone());
        let now = 1_760_000_500_000_u64;

        // Completed receipts with the identical `req_u` on foreign root `r-beta`
        // and sibling worker `w-a2` must NOT reconcile `(r-alpha, w-a1)`.
        for (router_id, wid, attempt_id) in [
            ("r-beta", "w-b1", "att-foreign"),
            ("r-alpha", "w-a2", "att-sibling"),
        ] {
            let rcpt = queue
                .accept_strict_with_origin(
                    wid,
                    "decoy",
                    Some(&req_u),
                    DispatchOrigin {
                        router_session_id: Some(router_id.into()),
                        dispatch_identity: Some(format!("req:{req_u}")),
                        ..DispatchOrigin::default()
                    },
                    now,
                )
                .expect("accept decoy");
            queue
                .take(&rcpt.id, attempt_id, now, 60_000)
                .expect("take decoy")
                .expect("claimed decoy");
            queue
                .complete(&rcpt.id, attempt_id, now + 1)
                .expect("complete decoy");
        }

        assert!(
            !ledger.reconcile_from_live(&agent, &root, &[]),
            "foreign-root and sibling-worker DB rows must not resolve Unknown"
        );
        assert_eq!(
            ledger.phase("r-alpha", "w-a1"),
            Some(WorkRevisionPhase::Unknown {
                req_id: req_u.clone(),
                reason_key: "work_stage.revision_unknown",
            })
        );

        // Now complete the real receipt for `(r-alpha, w-a1)` and verify
        // bounded lookup clears `Unknown` to `Idle`.
        let real = queue
            .accept_strict_with_origin(
                "w-a1",
                "scoped rev",
                Some(&req_u),
                DispatchOrigin {
                    router_session_id: Some("r-alpha".into()),
                    dispatch_identity: Some(format!("req:{req_u}")),
                    ..DispatchOrigin::default()
                },
                now + 10,
            )
            .expect("accept real");
        queue
            .take(&real.id, "att-real", now + 10, 60_000)
            .expect("take real")
            .expect("claimed real");
        queue
            .complete(&real.id, "att-real", now + 11)
            .expect("complete real");

        assert!(ledger.reconcile_from_live(&agent, &root, &[]));
        assert_eq!(
            ledger.phase("r-alpha", "w-a1"),
            Some(WorkRevisionPhase::Idle)
        );

        drop(agent);
        let _ = std::fs::remove_dir_all(root);
    }
}
