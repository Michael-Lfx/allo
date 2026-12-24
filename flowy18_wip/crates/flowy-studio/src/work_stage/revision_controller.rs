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
    /// Queries terminal `Completed`/`Cancelled` receipts when an `Accepted`,
    /// `Running`, or `Unknown` entry is no longer present in `visible_receipts`.
    pub fn reconcile_from_live(
        &mut self,
        agent: &AgentHandle,
        store_root: &std::path::Path,
        visible_receipts: &[(AcceptedMessage, ReceiptState)],
    ) -> bool {
        let mut changed = false;
        let mut all_receipts: Option<Vec<AcceptedMessage>> = None;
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
                    if let Some((_, r_state)) = visible_receipts
                        .iter()
                        .find(|(r, _)| r.id == receipt_id)
                    {
                        let next = match r_state {
                            ReceiptState::Running => {
                                WorkRevisionPhase::Running {
                                    req_id,
                                    receipt_id,
                                }
                            }
                            ReceiptState::Queued | ReceiptState::Retrying => {
                                WorkRevisionPhase::Accepted {
                                    req_id,
                                    receipt_id,
                                }
                            }
                            ReceiptState::Dead => WorkRevisionPhase::Failed {
                                req_id,
                                reason_key: "notice.receipt_gave_up",
                            },
                            ReceiptState::Quarantined => {
                                WorkRevisionPhase::Unknown {
                                    req_id,
                                    reason_key: "notice.receipt_quarantined",
                                }
                            }
                            ReceiptState::Completed
                            | ReceiptState::Cancelled => {
                                entry.req_id.clear();
                                WorkRevisionPhase::Idle
                            }
                        };
                        if next != entry.phase {
                            entry.phase = next;
                            changed = true;
                        }
                    } else if let Some(r_state) =
                        agent.receipt_state(&receipt_id)
                    {
                        let next = match r_state {
                            ReceiptState::Running => {
                                WorkRevisionPhase::Running {
                                    req_id,
                                    receipt_id,
                                }
                            }
                            ReceiptState::Queued | ReceiptState::Retrying => {
                                WorkRevisionPhase::Accepted {
                                    req_id,
                                    receipt_id,
                                }
                            }
                            ReceiptState::Dead => WorkRevisionPhase::Failed {
                                req_id,
                                reason_key: "notice.receipt_gave_up",
                            },
                            ReceiptState::Quarantined => {
                                WorkRevisionPhase::Unknown {
                                    req_id,
                                    reason_key: "notice.receipt_quarantined",
                                }
                            }
                            ReceiptState::Completed
                            | ReceiptState::Cancelled => {
                                entry.req_id.clear();
                                WorkRevisionPhase::Idle
                            }
                        };
                        if next != entry.phase {
                            entry.phase = next;
                            changed = true;
                        }
                    } else if let Some(summary) = work_summary.as_ref() {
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
                WorkRevisionPhase::Unknown { req_id, .. } => {
                    let matched_receipt = visible_receipts
                        .iter()
                        .find(|(r, _)| {
                            r.dispatch_request_id.as_deref()
                                == Some(req_id.as_str())
                                && (r.target_session_id.as_deref()
                                    == Some(work_id.as_str())
                                    || r.session_hint.as_deref()
                                        == Some(work_id.as_str()))
                        })
                        .map(|(rcpt, r_state)| (rcpt.id.clone(), *r_state))
                        .or_else(|| {
                            let all = all_receipts.get_or_insert_with(|| {
                                flowy_agent::AcceptanceQueue::new(
                                    store_root.to_path_buf(),
                                )
                                .all()
                                .unwrap_or_default()
                            });
                            let now_ms = std::time::SystemTime::now()
                                .duration_since(std::time::UNIX_EPOCH)
                                .unwrap_or_default()
                                .as_millis();
                            let now_ms =
                                u64::try_from(now_ms).unwrap_or(u64::MAX);
                            all.iter()
                                .rev()
                                .find(|r| {
                                    r.dispatch_request_id.as_deref()
                                        == Some(req_id.as_str())
                                        && (r.target_session_id.as_deref()
                                            == Some(work_id.as_str())
                                            || r.session_hint.as_deref()
                                                == Some(work_id.as_str()))
                                })
                                .map(|rcpt| {
                                    (rcpt.id.clone(), rcpt.state_at(now_ms))
                                })
                        });
                    if let Some((rcpt_id, r_state)) = matched_receipt {
                        let next = match r_state {
                            ReceiptState::Running => {
                                WorkRevisionPhase::Running {
                                    req_id,
                                    receipt_id: rcpt_id,
                                }
                            }
                            ReceiptState::Queued | ReceiptState::Retrying => {
                                WorkRevisionPhase::Accepted {
                                    req_id,
                                    receipt_id: rcpt_id,
                                }
                            }
                            ReceiptState::Completed
                            | ReceiptState::Cancelled => {
                                entry.req_id.clear();
                                WorkRevisionPhase::Idle
                            }
                            ReceiptState::Dead => WorkRevisionPhase::Failed {
                                req_id,
                                reason_key: "notice.receipt_gave_up",
                            },
                            ReceiptState::Quarantined => entry.phase.clone(),
                        };
                        if next != entry.phase {
                            entry.phase = next;
                            changed = true;
                        }
                    }
                }
                WorkRevisionPhase::Idle
                | WorkRevisionPhase::Submitting { .. }
                | WorkRevisionPhase::Failed { .. } => {}
            }
        }
        changed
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
