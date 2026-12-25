//! Single-pass child Worker summary projection and verification pass/fail synthesis.

use std::collections::{BTreeMap, HashSet};

use flowy_agent_core::{
    AcceptanceQueue, AcceptedMessage, BranchHeartbeat, CorrectionStatus,
    ObjectVerifyState, QuestionResultRecord, ReceiptState, SessionRecord,
    SubmissionOutcome, TurnState,
};

use super::{ChildWorkState, ChildWorkSummary};
use crate::handle::{
    AgentRuntime, ChatLine, ContentBlock, MessageSource, TurnStatus, lock,
    now_ms,
};

impl AgentRuntime {
    pub(in crate::handle) fn child_works(
        &self,
        root_session_id: &str,
    ) -> Vec<ChildWorkSummary> {
        let Some(engine) = lock(&self.engine).clone() else {
            return Vec::new();
        };
        let children = engine.child_sessions(root_session_id);
        if children.is_empty() {
            return Vec::new();
        }
        let gaps = engine
            .with_session(root_session_id, |router| {
                router
                    .question_results
                    .iter()
                    .filter(|r| !r.missing_items.is_empty())
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let mut owner_roots = Vec::with_capacity(1 + children.len());
        owner_roots.push(root_session_id);
        owner_roots.extend(children.iter().map(|rec| rec.id.as_str()));
        let resume_receipt_ids: Vec<&str> = if gaps.is_empty() {
            Vec::new()
        } else {
            children
                .iter()
                .filter_map(|rec| {
                    let sub =
                        crate::handle::work::latest_session_submission_id(rec)?;
                    let attr = rec.submission_attributions.get(&sub)?;
                    attr.attempt_id
                        .is_none()
                        .then_some(attr.receipt_id.as_deref())
                        .flatten()
                })
                .collect()
        };
        let child_receipts = AcceptanceQueue::new(self.state.root.clone())
            .child_work_receipts(&owner_roots, &resume_receipt_ids)
            .unwrap_or_default();
        let store = self.state.artifact_store.get();
        let active_ids: HashSet<String> =
            engine.active_session_ids().into_iter().collect();
        #[derive(Clone)]
        struct ChildLiveSnapshot {
            status: TurnStatus,
            heartbeat: Option<BranchHeartbeat>,
            title: String,
            updated_at: u64,
            verified_passed: Option<bool>,
        }
        let live_snapshot: BTreeMap<String, ChildLiveSnapshot> = {
            let live = lock(&self.state.live);
            children
                .iter()
                .filter_map(|rec| {
                    live.get(&rec.id).map(|l| {
                        (
                            rec.id.clone(),
                            ChildLiveSnapshot {
                                status: l.status.clone(),
                                heartbeat: l.heartbeat.clone(),
                                title: l.title.clone(),
                                updated_at: l.updated_at,
                                verified_passed: live_lines_verification_passed(
                                    &l.projection.lines,
                                ),
                            },
                        )
                    })
                })
                .collect()
        };
        let overrides = crate::delivery::DeliveryStore::new(
            self.state.root.join("delivery"),
        )
        .override_index()
        .ok();
        let receipts_by_owner =
            crate::handle::index_receipts_by_owner(&child_receipts);
        let child_refs: Vec<&SessionRecord> = children.iter().collect();
        build_child_works_from_records(
            (root_session_id, &gaps),
            &child_refs,
            &receipts_by_owner,
            store.map(crate::handle::ArtifactLookup::Live),
            overrides.as_ref(),
            &active_ids,
            |wid| {
                live_snapshot.get(wid).map(|snap| ChildLiveView {
                    status: &snap.status,
                    heartbeat: snap.heartbeat.as_ref(),
                    title: &snap.title,
                    updated_at: snap.updated_at,
                    verified_passed: snap.verified_passed,
                })
            },
        )
    }
}

#[derive(Clone, Copy)]
pub(in crate::handle) struct ChildLiveView<'a> {
    pub(in crate::handle) status: &'a TurnStatus,
    pub(in crate::handle) heartbeat: Option<&'a BranchHeartbeat>,
    pub(in crate::handle) title: &'a str,
    pub(in crate::handle) updated_at: u64,
    pub(in crate::handle) verified_passed: Option<bool>,
}

/// Pure single-pass projection of a Router's owned child Workers from borrowed
/// `Engine` records and live views (zero mutex acquisitions, zero disk I/O when
/// backed by [`ArtifactLookup::Snapshot`]).
pub(in crate::handle) fn build_child_works_from_records<'a>(
    (root_session_id, results): (&str, &[QuestionResultRecord]),
    children: &[&SessionRecord],
    receipts_by_owner: &std::collections::HashMap<&str, Vec<&AcceptedMessage>>,
    artifacts: Option<crate::handle::ArtifactLookup<'_>>,
    overrides: Option<&crate::delivery::OverrideIndex>,
    active_ids: &HashSet<String>,
    live_for: impl Fn(&str) -> Option<ChildLiveView<'a>>,
) -> Vec<ChildWorkSummary> {
    if children.is_empty() {
        return Vec::new();
    }
    let now = now_ms();
    let mut out = Vec::with_capacity(children.len());
    for &rec in children {
        let live = live_for(&rec.id);
        let live_status = live.map_or_else(
            || crate::handle::observer::live_status(rec.status.clone()),
            |snap| snap.status.clone(),
        );
        let heartbeat = live.and_then(|snap| snap.heartbeat.cloned());
        let live_title = live.map_or(rec.title.as_str(), |snap| snap.title);
        let live_updated = live.map_or(rec.updated_at, |snap| snap.updated_at);
        let live_verified = live.and_then(|snap| snap.verified_passed);
        let latest_sub = crate::handle::work::latest_session_submission_id(rec);
        let latest_revision = latest_sub
            .as_deref()
            .and_then(|sub| rec.submission_revisions.get(sub).copied());
        let contract_revision = [
            rec.active_task_version,
            latest_revision,
            rec.work_contract.as_ref().map(|c| c.revision),
        ]
        .into_iter()
        .flatten()
        .max();
        let owner_receipts = receipts_by_owner
            .get(rec.id.as_str())
            .map_or(&[][..], Vec::as_slice);
        let (
            mut has_retrying_receipt,
            mut has_queued_receipt,
            mut has_needs_verification_receipt,
            mut has_dead_receipt,
        ) = (false, false, false, false);
        for receipt in owner_receipts {
            match receipt.state_at(now) {
                ReceiptState::Retrying => has_retrying_receipt = true,
                ReceiptState::Queued => has_queued_receipt = true,
                _ => {}
            }
            if receipt.dead && receipt.completed_at_ms.is_none() {
                if receipt.needs_verification {
                    if !receipt.cancelled {
                        has_needs_verification_receipt = true;
                    }
                } else if contract_revision.is_none_or(|rev| {
                    receipt.expected_task_version.is_none_or(|v| v == rev)
                }) {
                    has_dead_receipt = true;
                }
            }
        }
        let scope_to_active_version = !rec.revision_ledger.is_empty()
            || contract_revision.is_some_and(|v| v > 1);
        // A new revision can be active before its first user message arrives.
        // The last message and terminal outcome still belong to the prior one.
        let current =
            !scope_to_active_version || latest_revision == contract_revision;
        let latest_outcome = latest_sub
            .as_deref()
            .filter(|_| current)
            .and_then(|sub| rec.submission_outcomes.get(sub));
        let verified_delivery =
            crate::handle::work_events::verify_submission_deliverables_with_lookup(
                rec,
                artifacts,
                None,
                contract_revision,
                scope_to_active_version,
                false,
            );
        let delivered_artifact_ids = verified_delivery.delivered_artifact_ids;
        let mut missing_items = match latest_outcome {
            Some(SubmissionOutcome::Partial { missing }) => missing.clone(),
            _ => Vec::new(),
        };
        let waived_by_override = rec.work_contract.as_ref().is_some_and(|wc| {
            wc.objects.iter().any(|o| {
                matches!(o.verify_state, ObjectVerifyState::Overridden { .. })
            })
        });
        if !waived_by_override {
            for missing_item in verified_delivery.missing_items {
                if !missing_items.contains(&missing_item) {
                    missing_items.push(missing_item);
                }
            }
        }
        let has_corrupt_loss =
            !verified_delivery.corrupt_or_unreadable_ids.is_empty()
                && delivered_artifact_ids.is_empty();
        let has_registered_correction = rec
            .revision_ledger
            .iter()
            .any(|c| matches!(c.status, CorrectionStatus::Registered));
        let state = if !rec.pending_cards.is_empty() {
            ChildWorkState::AwaitingApproval
        } else if matches!(live_status, TurnStatus::Stopping)
            || rec.status == TurnState::Stopping
        {
            ChildWorkState::Stopping
        } else if matches!(live_status, TurnStatus::SavingFiles) {
            ChildWorkState::Verifying
        } else if matches!(live_status, TurnStatus::Running)
            || active_ids.contains(&rec.id)
        {
            ChildWorkState::Running
        } else if has_needs_verification_receipt {
            ChildWorkState::NeedsVerification
        } else if has_retrying_receipt {
            ChildWorkState::Retrying
        } else if has_queued_receipt || has_registered_correction {
            ChildWorkState::Queued
        } else if matches!(live_status, TurnStatus::Stopped)
            || matches!(latest_outcome, Some(SubmissionOutcome::Aborted))
        {
            ChildWorkState::Stopped
        } else if matches!(
            live_status,
            TurnStatus::Error { .. } | TurnStatus::DeliveryFailed
        ) || matches!(
            latest_outcome,
            Some(SubmissionOutcome::Failed { .. })
        ) || (has_dead_receipt
            && !matches!(latest_outcome, Some(SubmissionOutcome::Completed)))
            || (has_corrupt_loss && missing_items.is_empty())
        {
            ChildWorkState::Failed
        } else if matches!(
            latest_outcome,
            Some(SubmissionOutcome::Partial { .. })
        ) || !missing_items.is_empty()
        {
            ChildWorkState::Partial
        } else if !delivered_artifact_ids.is_empty() {
            ChildWorkState::Delivered
        } else if (current && matches!(live_status, TurnStatus::Completed))
            || (!scope_to_active_version
                && matches!(latest_outcome, Some(SubmissionOutcome::Completed)))
            || (scope_to_active_version
                && contract_revision.is_some_and(|rev| {
                    rec.submission_revisions.iter().any(|(sub, r)| {
                        *r == rev
                            && matches!(
                                rec.submission_outcomes.get(sub),
                                Some(SubmissionOutcome::Completed)
                            )
                    })
                }))
        {
            ChildWorkState::Completed
        } else {
            ChildWorkState::Idle
        };
        // Preserve the formal delivery verdict. A report can still name a
        // data gap even after every requested file has been delivered.
        if current
            && matches!(
                state,
                ChildWorkState::Delivered | ChildWorkState::Partial
            )
            && let Some(sub) = latest_sub.as_deref()
            && let Some(attr) = rec.submission_attributions.get(sub)
            && let Some(receipt) = attr.receipt_id.as_deref()
            && (attr.attempt_id.is_some()
                || owner_receipts.iter().any(|r| {
                    r.id == receipt
                        && crate::handle::work::confirmed_card_resume(
                            rec, sub, r,
                        )
                }))
            && let Some(result) = results.iter().find(|r| {
                !r.is_error
                    && !r.legacy_fallback
                    && r.delivered_to_chat
                    && r.worker_id == rec.id
                    && Some(r.contract_revision) == contract_revision
                    && r.submission_id.as_deref() == Some(sub)
                    && r.receipt_id.as_deref() == Some(receipt)
                    && r.attempt_id == attr.attempt_id
                    && r.origin_message_id == attr.origin_message_id
            })
        {
            for item in &result.missing_items {
                let formal = rec.work_contract.as_ref().is_some_and(|c| {
                    c.required_items.iter().any(|d| {
                        d.label().eq_ignore_ascii_case(
                            item.trim_end_matches(['.', '。']),
                        )
                    })
                });
                if !formal && !missing_items.contains(item) {
                    missing_items.push(item.clone());
                }
            }
        }
        let title = if live_title.is_empty() {
            rec.title.clone()
        } else {
            live_title.to_owned()
        };
        let verified_passed = worker_verification_passed(
            rec,
            live_verified,
            overrides,
            state,
            contract_revision,
        );
        let objects = rec
            .work_contract
            .as_ref()
            .map_or_default(|wc| wc.objects.clone());
        out.push(ChildWorkSummary {
            work_id: rec.id.clone(),
            root_session_id: root_session_id.to_owned(),
            title,
            access_mode: rec.access_mode,
            origin: rec.origin.clone(),
            workspace_root: rec.workspace.as_ref().map(|ws| ws.root.clone()),
            state,
            turn_status: live_status,
            contract_revision,
            heartbeat,
            pending_cards: rec.pending_cards.clone(),
            delivered_artifact_ids,
            verified_passed,
            missing_items,
            objects,
            last_stop_handoff: rec.last_stop_handoff.clone(),
            updated_at: live_updated.max(rec.updated_at),
        });
    }
    out.sort_by_key(|w| std::cmp::Reverse(w.updated_at));
    out
}

pub(in crate::handle) fn live_lines_verification_passed(
    lines: &[ChatLine],
) -> Option<bool> {
    let mut latest_by_path: BTreeMap<String, (bool, bool)> = BTreeMap::new();
    for line in lines {
        if let ChatLine::Verification {
            artifact_path,
            ok,
            override_used,
            ..
        } = line
        {
            let key = artifact_path.trim().to_ascii_lowercase();
            if !key.is_empty() {
                latest_by_path.insert(key, (*ok, *override_used));
            }
        }
    }
    (!latest_by_path.is_empty()).then(|| {
        latest_by_path
            .values()
            .all(|&(ok, override_used)| ok && !override_used)
    })
}

fn worker_verification_passed(
    rec: &SessionRecord,
    live_verdict: Option<bool>,
    overrides: Option<&crate::delivery::OverrideIndex>,
    state: ChildWorkState,
    contract_revision: Option<u32>,
) -> bool {
    if !matches!(state, ChildWorkState::Delivered | ChildWorkState::Completed) {
        return false;
    }
    let scope_to_rev = (!rec.revision_ledger.is_empty()
        || contract_revision.is_some_and(|v| v > 1))
        && !rec.submission_revisions.is_empty();
    if !scope_to_rev && let Some(passed) = live_verdict {
        return passed;
    }
    let start_idx = if scope_to_rev && let Some(rev) = contract_revision {
        let Some(pos) = rec.messages.iter().position(|m| {
            m.role == flowy_agent_core::types::Role::User
                && rec.submission_revisions.get(&m.id).copied() == Some(rev)
        }) else {
            return false;
        };
        pos
    } else {
        0
    };
    let mut latest_by_path: BTreeMap<String, (bool, bool)> = BTreeMap::new();
    for message in &rec.messages[start_idx..] {
        let is_verify_tool = matches!(
            &message.source,
            MessageSource::Tool { tool }
                if matches!(tool.as_str(), "verify_deck" | "verify_artifact")
        );
        if !is_verify_tool {
            continue;
        }
        for block in &message.content {
            let ContentBlock::ToolResult {
                content, is_error, ..
            } = block
            else {
                continue;
            };
            if is_error.unwrap_or(false) {
                continue;
            }
            let text = content
                .iter()
                .filter_map(ContentBlock::as_text)
                .collect::<Vec<_>>()
                .join("\n");
            if let Some(ChatLine::Verification {
                artifact_path,
                ok,
                override_used,
                ..
            }) = crate::handle::observer::parse_verification_line_with_index(
                &text, overrides,
            ) {
                let key = artifact_path.trim().to_ascii_lowercase();
                if !key.is_empty() {
                    latest_by_path.insert(key, (ok, override_used));
                }
            }
        }
    }
    if !latest_by_path.is_empty() {
        return latest_by_path
            .values()
            .all(|&(ok, override_used)| ok && !override_used);
    }
    let Some(contract) = rec.work_contract.as_ref() else {
        return false;
    };
    let deliverables = contract.writable_deliverables();
    !deliverables.is_empty()
        && deliverables.iter().all(|obj| {
            matches!(obj.verify_state, ObjectVerifyState::Passed { .. })
        })
}

#[cfg(test)]
mod gap_tests;
