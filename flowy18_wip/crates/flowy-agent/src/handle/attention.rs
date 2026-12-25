//! Unified per-event user attention projection, target resolution, and
//! persistent per-event dismissal (`不再提醒`) for conversations and child Workers.
//!
//! All UI surfaces (original chat turn indicator, background queue popover,
//! sidebar dock badges, and Progress Board) read from this single host model.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;

use flowy_agent_core::{
    AcceptanceQueue, AcceptedMessage, ExternalEffectVerifier, FailureClass,
    PendingCard, ReceiptState, RetrySafetyDecision, SessionRecord, SessionRole,
    SubmissionOutcome, TurnState, classify_failure, evaluate_retry_safety,
};

use crate::artifact_store::PublicationState;
use crate::projection::{ChatLine, TurnStatus};

use super::work::latest_session_submission_id;
use super::{AgentHandle, AgentUpdate, lock};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttentionKind {
    PendingCard,
    NeedsVerification,
    DeliveryFailed,
    Failed,
    Partial,
    VerificationFailed,
    LegacyCardlessWaiting,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttentionSeverity {
    Warning,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttentionCapabilities {
    pub can_resolve_card: bool,
    pub can_inspect_reason: bool,
    pub can_dismiss: bool,
    pub can_retry_delivery: bool,
    pub can_retry_receipt: bool,
    pub can_revise: bool,
    pub can_stop: bool,
    pub retry_blocked_reason: Option<&'static str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttentionItem {
    pub event_key: String,
    pub kind: AttentionKind,
    pub severity: AttentionSeverity,
    pub root_session_id: String,
    pub owner_session_id: String,
    pub owner_role: SessionRole,
    pub title: String,
    pub card_id: Option<String>,
    pub receipt_id: Option<String>,
    pub report_id: Option<String>,
    pub origin_message_id: Option<String>,
    pub submission_id: Option<String>,
    pub task_version: u32,
    pub reason: String,
    pub known_results: Vec<String>,
    pub missing_items: Vec<String>,
    pub capabilities: AttentionCapabilities,
    pub updated_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AttentionTargetResolution {
    Active(Box<AttentionItem>),
    AlreadyResolved {
        detail_key: &'static str,
        detail: String,
        owner_session_id: Option<String>,
        owner_title: Option<String>,
    },
    SessionMissing,
}

fn short_fingerprint(text: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

#[derive(Clone, Copy)]
pub(super) struct LiveAttnView<'a> {
    pub(super) status: &'a TurnStatus,
    pub(super) lines: &'a [ChatLine],
    pub(super) title: &'a str,
    pub(super) updated_at: u64,
}

fn latest_turn_lines_tail(lines: &[ChatLine]) -> Vec<ChatLine> {
    let start = lines
        .iter()
        .rposition(|line| matches!(line, ChatLine::User { .. }))
        .map_or(0, |index| index + 1);
    lines[start..].to_vec()
}

#[derive(Clone)]
struct LiveAttnSnapshot {
    status: TurnStatus,
    lines: Vec<ChatLine>,
    title: String,
    updated_at: u64,
}

impl LiveAttnSnapshot {
    fn as_view(&self) -> LiveAttnView<'_> {
        LiveAttnView {
            status: &self.status,
            lines: &self.lines,
            title: &self.title,
            updated_at: self.updated_at,
        }
    }
}

fn known_delivered_outputs(
    rec: &SessionRecord,
    task_ver: u32,
    artifacts: Option<super::ArtifactLookup<'_>>,
) -> Vec<String> {
    let scope_to_active = !rec.revision_ledger.is_empty() || task_ver > 1;
    let mut out = Vec::new();
    for commit in &rec.delivery_commits {
        if !commit.completed_successfully {
            continue;
        }
        if scope_to_active
            && task_ver > 0
            && rec.submission_revisions.get(&commit.submission_id).copied()
                != Some(task_ver)
            && !(task_ver == 1 && rec.submission_revisions.is_empty())
        {
            continue;
        }
        for aid in &commit.artifact_ids {
            let Some(item) = artifacts.and_then(|lookup| lookup.get(aid))
            else {
                if !out.contains(aid) {
                    out.push(aid.clone());
                }
                continue;
            };
            if matches!(
                item.manifest.publication_state,
                PublicationState::Deleted | PublicationState::DeletePending
            ) {
                continue;
            }
            let title = item.manifest.original_basename.trim();
            let label = if title.is_empty() {
                Path::new(&item.manifest.source_relative_path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .filter(|s| !s.is_empty())
                    .map_or_else(|| aid.clone(), str::to_owned)
            } else {
                title.to_owned()
            };
            if !out.contains(&label) {
                out.push(label);
            }
        }
    }
    out
}

pub(super) struct OriginTurnIndex {
    pub(super) origin_to_turn: HashMap<String, usize>,
    pub(super) turn_message_ids: Vec<String>,
}

pub(super) fn build_origin_turn_index(rec: &SessionRecord) -> OriginTurnIndex {
    let mut origin_to_turn = HashMap::new();
    let mut turn_message_ids = Vec::new();
    for msg in rec
        .messages
        .iter()
        .filter(|m| super::work_events::is_visible_user_prompt(m))
    {
        let turn_idx = turn_message_ids.len();
        origin_to_turn.entry(msg.id.clone()).or_insert(turn_idx);
        if let Some(origin) = rec
            .submission_attributions
            .get(&msg.id)
            .and_then(|a| a.origin_message_id.as_ref())
        {
            origin_to_turn.entry(origin.clone()).or_insert(turn_idx);
        }
        turn_message_ids.push(msg.id.clone());
    }
    OriginTurnIndex {
        origin_to_turn,
        turn_message_ids,
    }
}

pub(super) fn default_origin_message_id(rec: &SessionRecord) -> Option<String> {
    latest_session_submission_id(rec)
        .and_then(|sub| {
            rec.submission_attributions
                .get(&sub)
                .and_then(|a| a.origin_message_id.clone())
        })
        .or_else(|| {
            rec.receipt_attributions
                .values()
                .rfind(|a| a.origin_message_id.is_some())
                .and_then(|a| a.origin_message_id.clone())
        })
        .or_else(|| {
            rec.revision_ledger
                .iter()
                .rev()
                .find_map(|c| c.origin_message_id.clone())
        })
}

// Preserve receipt fingerprints and retry decisions. Only localize the display copy.
fn failure_copy(
    rec: &SessionRecord,
    submission: Option<&str>,
    reason: String,
) -> String {
    let key = if reason.trim() == "chat.status_error" {
        super::work_events::failure_reason_key(
            &super::work_events::raw_failure_text(rec, submission),
        )
    } else {
        super::work_events::failure_reason_key(&reason)
    };
    key.map_or(reason, str::to_owned)
}

fn clean_session_title(
    rec: &SessionRecord,
    live: Option<LiveAttnView<'_>>,
) -> String {
    let raw = live
        .map(|l| l.title.trim())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| rec.title.trim());
    super::sanitize_user_facing_text(raw).trim().to_owned()
}

pub(super) fn clip_attention_summary(raw: &str, max_chars: usize) -> String {
    let cleaned = super::sanitize_user_facing_text(raw.trim());
    let collapsed = cleaned
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let mut chars = collapsed.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}\u{2026}")
    } else {
        head
    }
}

fn pending_card_option_hint(card: &PendingCard) -> String {
    match card {
        PendingCard::Disambiguation { options, .. } => {
            let names: Vec<&str> = options
                .iter()
                .filter_map(|opt| {
                    Path::new(opt.label.trim())
                        .file_name()
                        .and_then(|n| n.to_str())
                        .filter(|s| !s.is_empty())
                })
                .collect();
            if !names.is_empty() && names.windows(2).all(|w| w[0] == w[1]) {
                return clip_attention_summary(names[0], 24);
            }
            let joined = options
                .iter()
                .take(2)
                .map(|o| o.label.trim())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(" / ");
            clip_attention_summary(&joined, 24)
        }
        PendingCard::ToolApproval {
            tool_name,
            command_preview,
            ..
        } => {
            let cmd = clip_attention_summary(command_preview, 18);
            let tool = tool_name.trim();
            if cmd.is_empty() {
                tool.to_owned()
            } else {
                format!("{tool}: {cmd}")
            }
        }
        PendingCard::ScopeConfirm {
            tool_name, targets, ..
        } => {
            let joined = targets
                .iter()
                .take(2)
                .map(|t| t.relative_path.trim())
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(", ");
            if joined.is_empty() {
                tool_name.trim().to_owned()
            } else {
                clip_attention_summary(&joined, 24)
            }
        }
    }
}

/// Concise, user-facing summary label identifying a single [`PendingCard`].
#[must_use]
pub fn pending_card_summary_title(card: &PendingCard) -> String {
    let base = match card {
        PendingCard::Disambiguation {
            prompt,
            impact_boundary,
            ..
        } => {
            let p = clip_attention_summary(prompt, 28);
            if p.is_empty() {
                clip_attention_summary(impact_boundary, 28)
            } else {
                p
            }
        }
        PendingCard::ToolApproval {
            tool_name,
            target_summary,
            risk_reason,
            ..
        } => {
            let t = clip_attention_summary(target_summary, 28);
            if t.is_empty() {
                let r = clip_attention_summary(risk_reason, 28);
                if r.is_empty() {
                    tool_name.trim().to_owned()
                } else {
                    r
                }
            } else {
                t
            }
        }
        PendingCard::ScopeConfirm {
            tool_name,
            summary,
            targets,
            ..
        } => {
            let s = clip_attention_summary(summary, 28);
            if !s.is_empty() {
                s
            } else if let Some(first) = targets.first() {
                clip_attention_summary(&first.relative_path, 28)
            } else {
                tool_name.trim().to_owned()
            }
        }
    };
    if !base.is_empty() {
        return base;
    }
    pending_card_option_hint(card)
}

fn session_origin_prompt_summary(rec: &SessionRecord, card_id: &str) -> String {
    let Some(origin_id) = rec.card_origins.get(card_id) else {
        return String::new();
    };
    let Some(msg) = rec.messages.iter().find(|m| m.id == *origin_id) else {
        return String::new();
    };
    clip_attention_summary(&msg.text(), 24)
}

fn disambiguated_card_titles(rec: &SessionRecord) -> HashMap<String, String> {
    let mut base_entries: Vec<(String, String, &PendingCard)> =
        Vec::with_capacity(rec.pending_cards.len());
    let mut base_counts: HashMap<String, usize> = HashMap::new();
    for card in &rec.pending_cards {
        let cid = card.card_id().to_owned();
        let base = pending_card_summary_title(card);
        if !base.is_empty() {
            *base_counts.entry(base.clone()).or_insert(0) += 1;
        }
        base_entries.push((cid, base, card));
    }

    let mut candidate_entries: Vec<(String, String)> =
        Vec::with_capacity(base_entries.len());
    let mut candidate_counts: HashMap<String, usize> = HashMap::new();
    for (cid, base, card) in &base_entries {
        let needs_extra =
            base.is_empty() || base_counts.get(base).copied().unwrap_or(0) > 1;
        let candidate = if needs_extra {
            let hint = pending_card_option_hint(card);
            let fallback = if hint.is_empty() {
                session_origin_prompt_summary(rec, cid)
            } else {
                hint
            };
            match (base.is_empty(), fallback.is_empty()) {
                (true, true) => String::new(),
                (true, false) => fallback,
                (false, true) => base.clone(),
                (false, false) => format!("{base} · {fallback}"),
            }
        } else {
            base.clone()
        };
        if !candidate.is_empty() {
            *candidate_counts.entry(candidate.clone()).or_insert(0) += 1;
        }
        candidate_entries.push((cid.clone(), candidate));
    }

    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut out = HashMap::with_capacity(candidate_entries.len());
    for (ix, (cid, candidate)) in candidate_entries.into_iter().enumerate() {
        let label = if candidate.is_empty() {
            format!("#{}", ix + 1)
        } else if candidate_counts.get(&candidate).copied().unwrap_or(0) > 1 {
            let seq = seen.entry(candidate.clone()).or_insert(0);
            *seq += 1;
            format!("{candidate} ({seq})")
        } else {
            candidate
        };
        out.insert(cid, label);
    }
    out
}

fn collect_session_record_attentions(
    rec: &SessionRecord,
    root_rec: Option<&SessionRecord>,
    live: Option<LiveAttnView<'_>>,
    receipts: &[&AcceptedMessage],
    artifacts: Option<super::ArtifactLookup<'_>>,
    verifier: Option<&ExternalEffectVerifier>,
) -> Vec<(AttentionItem, bool)> {
    let mut items = Vec::new();
    let root_id = rec
        .root_session_id
        .clone()
        .unwrap_or_else(|| rec.id.clone());
    let is_worker = rec.role == SessionRole::Worker;
    let live_status = live.map_or_else(
        || super::observer::live_status(rec.status.clone()),
        |l| l.status.clone(),
    );
    let task_ver = rec.current_task_version();
    let updated_at =
        live.map_or(rec.updated_at, |l| l.updated_at.max(rec.updated_at));
    let title = clean_session_title(rec, live);
    let known_results = known_delivered_outputs(rec, task_ver, artifacts);
    let latest_sub = latest_session_submission_id(rec);
    let latest_outcome = latest_sub
        .as_deref()
        .and_then(|sub| rec.submission_outcomes.get(sub));
    let partial_missing = match latest_outcome {
        Some(SubmissionOutcome::Partial { missing }) => missing.clone(),
        _ => Vec::new(),
    };
    let origin_default = default_origin_message_id(rec);
    let has_nv_receipt = receipts.iter().any(|r| {
        r.dead
            && r.needs_verification
            && r.completed_at_ms.is_none()
            && !r.cancelled
    });

    let is_dismissed = |key: &str| {
        rec.dismissed_attentions.contains(key)
            || root_rec
                .is_some_and(|root| root.dismissed_attentions.contains(key))
    };

    // 1. Persisted interactive PendingCards (never dismissible).
    let use_card_summary = rec.role == SessionRole::Router
        || rec.pending_cards.len() > 1
        || title.is_empty();
    let card_titles = use_card_summary.then(|| disambiguated_card_titles(rec));
    for card in &rec.pending_cards {
        let card_id = card.card_id().to_owned();
        let origin_message_id = rec
            .card_origins
            .get(&card_id)
            .cloned()
            .or_else(|| {
                root_rec
                    .and_then(|root| root.card_origins.get(&card_id).cloned())
            })
            .or_else(|| origin_default.clone());
        let (reason, missing_items) = match card {
            PendingCard::Disambiguation {
                prompt,
                impact_boundary,
                options,
                ..
            } => {
                let r = if prompt.trim().is_empty() {
                    impact_boundary.trim().to_owned()
                } else {
                    prompt.trim().to_owned()
                };
                let opts = options.iter().map(|o| o.label.clone()).collect();
                (r, opts)
            }
            PendingCard::ToolApproval {
                tool_name,
                target_summary,
                risk_reason,
                ..
            } => {
                let r = if risk_reason.trim().is_empty() {
                    target_summary.trim().to_owned()
                } else {
                    risk_reason.trim().to_owned()
                };
                (r, vec![format!("{tool_name}: {target_summary}")])
            }
            PendingCard::ScopeConfirm {
                summary, targets, ..
            } => {
                let paths =
                    targets.iter().map(|t| t.relative_path.clone()).collect();
                (summary.trim().to_owned(), paths)
            }
        };
        let card_ts = card.created_at_ms();
        let card_title = card_titles
            .as_ref()
            .and_then(|map| map.get(&card_id).cloned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| title.clone());
        let card_title = super::sanitize_user_facing_text(card_title.trim())
            .trim()
            .to_owned();
        items.push((
            AttentionItem {
                event_key: format!("card:{}:{card_id}", rec.id),
                kind: AttentionKind::PendingCard,
                severity: AttentionSeverity::Warning,
                root_session_id: root_id.clone(),
                owner_session_id: rec.id.clone(),
                owner_role: rec.role,
                title: card_title,
                card_id: Some(card_id),
                receipt_id: None,
                report_id: None,
                origin_message_id,
                submission_id: latest_sub.clone(),
                task_version: task_ver,
                reason,
                known_results: known_results.clone(),
                missing_items,
                capabilities: AttentionCapabilities {
                    can_resolve_card: true,
                    can_inspect_reason: true,
                    can_dismiss: false,
                    can_retry_delivery: false,
                    can_retry_receipt: false,
                    can_revise: false,
                    can_stop: is_worker || live_status.is_busy(),
                    retry_blocked_reason: None,
                },
                updated_at: updated_at.max(card_ts),
            },
            false,
        ));
    }

    // 2. Unsettled Dead / NeedsVerification / Quarantined receipts.
    let mut covered_subs: BTreeSet<String> = BTreeSet::new();
    let mut covered_latest_receipt_failure = false;
    for &r in receipts {
        if r.completed_at_ms.is_some() || r.cancelled {
            continue;
        }
        let version_matches = task_ver == 0
            || r.expected_task_version.is_none_or(|v| v == task_ver);
        if !(r.dead && r.needs_verification)
            && !((r.dead || r.quarantined) && version_matches)
        {
            continue;
        }
        let effective_error = r
            .last_error
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| match &live_status {
                TurnStatus::Error { message } => Some(message.clone()),
                _ => match &rec.status {
                    TurnState::Error { message } => Some(message.clone()),
                    _ => None,
                },
            });
        let delivery_target = r
            .submission_id
            .as_deref()
            .filter(|sub| {
                rec.delivery_commits.iter().any(|c| &c.submission_id == sub)
            })
            .map(|sub| (rec.id.clone(), Some(sub.to_owned())));
        let decision = evaluate_retry_safety(
            effective_error.as_deref(),
            delivery_target,
            &r.pending_effects,
            verifier,
        );

        let origin_message_id = r
            .origin_message_id
            .clone()
            .or_else(|| {
                rec.receipt_attributions
                    .get(&r.id)
                    .and_then(|a| a.origin_message_id.clone())
            })
            .or_else(|| origin_default.clone());
        let effect_items: Vec<String> = r
            .pending_effects
            .iter()
            .filter(|effect| effect.outcome_unobserved())
            .map(|e| format!("{}: {}", e.tool_name, e.target_summary))
            .collect();

        let (item_kind, severity, capabilities, reason, event_key, missing) =
            if r.needs_verification
                || matches!(
                    decision,
                    RetrySafetyDecision::NeedsVerification { .. }
                )
            {
                let reason_text = match decision {
                    RetrySafetyDecision::NeedsVerification {
                        reason, ..
                    } if !reason.trim().is_empty() => reason,
                    _ => effective_error.unwrap_or_else(|| {
                        "notice.retry_needs_verification".to_owned()
                    }),
                };
                let mut missing = partial_missing.clone();
                for ef in effect_items {
                    if !missing.contains(&ef) {
                        missing.push(ef);
                    }
                }
                let key = format!(
                    "nv:{}:{}:v{}:a{}:{}",
                    r.id,
                    r.last_attempt_id.as_deref().unwrap_or(""),
                    task_ver,
                    r.attempts,
                    short_fingerprint(&reason_text),
                );
                (
                    AttentionKind::NeedsVerification,
                    AttentionSeverity::Warning,
                    AttentionCapabilities {
                        can_resolve_card: false,
                        can_inspect_reason: true,
                        can_dismiss: true,
                        can_retry_delivery: false,
                        can_retry_receipt: false,
                        can_revise: false,
                        can_stop: false,
                        retry_blocked_reason: Some(
                            "notice.retry_needs_verification",
                        ),
                    },
                    reason_text,
                    key,
                    missing,
                )
            } else if matches!(
                decision,
                RetrySafetyDecision::UseDeliveryRetry { .. }
            ) {
                let reason_text = effective_error.unwrap_or_else(|| {
                    "chat.status_delivery_failed".to_owned()
                });
                let key = format!(
                    "delivery:{}:v{}:{}:{}",
                    rec.id, task_ver, r.id, r.attempts
                );
                (
                    AttentionKind::DeliveryFailed,
                    AttentionSeverity::Warning,
                    AttentionCapabilities {
                        can_resolve_card: false,
                        can_inspect_reason: true,
                        can_dismiss: true,
                        can_retry_delivery: r.dead && !r.quarantined,
                        can_retry_receipt: false,
                        can_revise: is_worker && !has_nv_receipt,
                        can_stop: false,
                        retry_blocked_reason: None,
                    },
                    reason_text,
                    key,
                    partial_missing.clone(),
                )
            } else if matches!(
                decision,
                RetrySafetyDecision::AlreadyAppliedSettled { .. }
            ) {
                continue;
            } else {
                let deterministic = matches!(
                    decision,
                    RetrySafetyDecision::DeterministicBlocked { .. }
                ) || r.failure_class
                    == Some(FailureClass::Deterministic)
                    || r.quarantined;
                let reason_text = effective_error.unwrap_or_else(|| {
                    if deterministic {
                        "notice.retry_deterministic_blocked".to_owned()
                    } else {
                        "chat.status_error".to_owned()
                    }
                });
                let key = format!(
                    "rcpt-fail:{}:{}:v{}:a{}:{}",
                    r.id,
                    r.last_attempt_id.as_deref().unwrap_or(""),
                    task_ver,
                    r.attempts,
                    short_fingerprint(&reason_text),
                );
                (
                    AttentionKind::Failed,
                    AttentionSeverity::Error,
                    AttentionCapabilities {
                        can_resolve_card: false,
                        can_inspect_reason: true,
                        can_dismiss: true,
                        can_retry_delivery: false,
                        can_retry_receipt: r.dead && !deterministic,
                        can_revise: is_worker
                            && !has_nv_receipt
                            && !deterministic,
                        can_stop: false,
                        retry_blocked_reason: deterministic_retry_hint(
                            deterministic,
                            &reason_text,
                        ),
                    },
                    reason_text,
                    key,
                    partial_missing.clone(),
                )
            };

        if let Some(sub) = r.submission_id.as_ref() {
            covered_subs.insert(sub.clone());
        }
        covered_latest_receipt_failure = true;
        let dismissed = is_dismissed(&event_key);
        items.push((
            AttentionItem {
                event_key,
                kind: item_kind,
                severity,
                root_session_id: root_id.clone(),
                owner_session_id: rec.id.clone(),
                owner_role: rec.role,
                title: title.clone(),
                card_id: None,
                receipt_id: Some(r.id.clone()),
                report_id: None,
                origin_message_id,
                submission_id: r.submission_id.clone(),
                task_version: task_ver,
                reason: if item_kind == AttentionKind::Failed {
                    failure_copy(rec, r.submission_id.as_deref(), reason)
                } else {
                    reason
                },
                known_results: known_results.clone(),
                missing_items: missing,
                capabilities,
                updated_at: updated_at.max(r.created_at_ms),
            },
            dismissed,
        ));
    }

    // 3. Turn-level DeliveryFailed not represented by a dead receipt.
    if matches!(live_status, TurnStatus::DeliveryFailed)
        && !items
            .iter()
            .any(|(it, _)| it.kind == AttentionKind::DeliveryFailed)
    {
        let delivery_submission = latest_sub.as_ref().filter(|id| {
            rec.delivery_commits.iter().any(|commit| {
                commit.completed_successfully && commit.submission_id == **id
            })
        });
        let key = format!(
            "delivery:{}:v{}:{}",
            rec.id,
            task_ver,
            latest_sub.as_deref().unwrap_or("")
        );
        let dismissed = is_dismissed(&key);
        items.push((
            AttentionItem {
                event_key: key,
                kind: AttentionKind::DeliveryFailed,
                severity: AttentionSeverity::Warning,
                root_session_id: root_id.clone(),
                owner_session_id: rec.id.clone(),
                owner_role: rec.role,
                title: title.clone(),
                card_id: None,
                receipt_id: None,
                report_id: None,
                origin_message_id: origin_default.clone(),
                submission_id: delivery_submission.cloned(),
                task_version: task_ver,
                reason: "chat.status_delivery_failed".to_owned(),
                known_results: known_results.clone(),
                missing_items: partial_missing.clone(),
                capabilities: AttentionCapabilities {
                    can_resolve_card: false,
                    can_inspect_reason: true,
                    can_dismiss: true,
                    can_retry_delivery: delivery_submission.is_some(),
                    can_retry_receipt: false,
                    can_revise: is_worker && !has_nv_receipt,
                    can_stop: false,
                    retry_blocked_reason: None,
                },
                updated_at,
            },
            dismissed,
        ));
        covered_latest_receipt_failure = true;
    }

    // 4. Live/persisted Turn error or SubmissionOutcome::Failed without a dead receipt.
    let turn_settled_ok = matches!(live_status, TurnStatus::Completed)
        || matches!(latest_outcome, Some(SubmissionOutcome::Completed));
    let sub_covered = latest_sub
        .as_deref()
        .is_some_and(|s| covered_subs.contains(s));
    if !live_status.is_busy()
        && rec.status != TurnState::Running
        && !turn_settled_ok
        && !sub_covered
        && !covered_latest_receipt_failure
    {
        let error_msg = match &live_status {
            TurnStatus::Error { message } => Some(message.clone()),
            _ => match latest_outcome {
                Some(SubmissionOutcome::Failed { message }) => {
                    Some(message.clone())
                }
                _ => match &rec.status {
                    TurnState::Error { message } => Some(message.clone()),
                    _ => None,
                },
            },
        };
        if let Some(msg) = error_msg {
            let deterministic =
                classify_failure(&msg) == FailureClass::Deterministic;
            let retry_blocked_reason =
                deterministic_retry_hint(deterministic, &msg);
            let key = format!(
                "fail:{}:v{}:{}:{}",
                rec.id,
                task_ver,
                latest_sub.as_deref().unwrap_or(""),
                short_fingerprint(&msg)
            );
            let dismissed = is_dismissed(&key);
            items.push((
                AttentionItem {
                    event_key: key,
                    kind: AttentionKind::Failed,
                    severity: AttentionSeverity::Error,
                    root_session_id: root_id.clone(),
                    owner_session_id: rec.id.clone(),
                    owner_role: rec.role,
                    title: title.clone(),
                    card_id: None,
                    receipt_id: None,
                    report_id: None,
                    origin_message_id: origin_default.clone(),
                    submission_id: latest_sub.clone(),
                    task_version: task_ver,
                    reason: failure_copy(rec, latest_sub.as_deref(), msg),
                    known_results: known_results.clone(),
                    missing_items: partial_missing.clone(),
                    capabilities: AttentionCapabilities {
                        can_resolve_card: false,
                        can_inspect_reason: true,
                        can_dismiss: true,
                        can_retry_delivery: false,
                        can_retry_receipt: false,
                        can_revise: is_worker
                            && !has_nv_receipt
                            && !deterministic,
                        can_stop: false,
                        retry_blocked_reason,
                    },
                    updated_at,
                },
                dismissed,
            ));
            covered_latest_receipt_failure = true;
        }
    }

    // 5. Partial completion (`SubmissionOutcome::Partial { missing }`).
    if !partial_missing.is_empty()
        && !covered_latest_receipt_failure
        && rec.pending_cards.is_empty()
    {
        let key = format!(
            "partial:{}:v{}:{}:{}",
            rec.id,
            task_ver,
            latest_sub.as_deref().unwrap_or(""),
            short_fingerprint(&partial_missing.join("|"))
        );
        let dismissed = is_dismissed(&key);
        items.push((
            AttentionItem {
                event_key: key,
                kind: AttentionKind::Partial,
                severity: AttentionSeverity::Warning,
                root_session_id: root_id.clone(),
                owner_session_id: rec.id.clone(),
                owner_role: rec.role,
                title: title.clone(),
                card_id: None,
                receipt_id: None,
                report_id: None,
                origin_message_id: origin_default.clone(),
                submission_id: latest_sub.clone(),
                task_version: task_ver,
                reason: "chat.status_partial".to_owned(),
                known_results: known_results.clone(),
                missing_items: partial_missing.clone(),
                capabilities: AttentionCapabilities {
                    can_resolve_card: false,
                    can_inspect_reason: true,
                    can_dismiss: true,
                    can_retry_delivery: false,
                    can_retry_receipt: false,
                    can_revise: is_worker && !has_nv_receipt,
                    can_stop: false,
                    retry_blocked_reason: None,
                },
                updated_at,
            },
            dismissed,
        ));
    }

    // 6. Unsettled failed verification gate in latest turn.
    if let Some(live_snap) = live {
        let latest_turn_start = live_snap
            .lines
            .iter()
            .rposition(|line| matches!(line, ChatLine::User { .. }))
            .map_or(0, |index| index + 1);
        for line in &live_snap.lines[latest_turn_start..] {
            if let ChatLine::Verification {
                report_id,
                artifact_path,
                artifact_hash,
                ok: false,
                issues,
                override_used: false,
                ..
            } = line
                && !covered_latest_receipt_failure
                && rec.pending_cards.is_empty()
            {
                let key = format!(
                    "verify:{}:v{}:{report_id}:{artifact_hash}",
                    rec.id, task_ver
                );
                let dismissed = is_dismissed(&key);
                let base_name = Path::new(artifact_path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map_or_else(|| artifact_path.clone(), str::to_owned);
                let issue_labels = issues
                    .iter()
                    .map(|issue| {
                        if issue.field.trim().is_empty() {
                            crate::verify::ui_key(&issue.code).to_owned()
                        } else {
                            format!("{}: {}", issue.code, issue.field)
                        }
                    })
                    .collect();
                items.push((
                    AttentionItem {
                        event_key: key,
                        kind: AttentionKind::VerificationFailed,
                        severity: AttentionSeverity::Error,
                        root_session_id: root_id.clone(),
                        owner_session_id: rec.id.clone(),
                        owner_role: rec.role,
                        title: title.clone(),
                        card_id: None,
                        receipt_id: None,
                        report_id: Some(report_id.clone()),
                        origin_message_id: origin_default.clone(),
                        submission_id: latest_sub.clone(),
                        task_version: task_ver,
                        reason: format!("verify.card.failed: {base_name}"),
                        known_results: known_results.clone(),
                        missing_items: issue_labels,
                        capabilities: AttentionCapabilities {
                            can_resolve_card: false,
                            can_inspect_reason: true,
                            can_dismiss: true,
                            can_retry_delivery: false,
                            can_retry_receipt: false,
                            can_revise: is_worker && !has_nv_receipt,
                            can_stop: false,
                            retry_blocked_reason: None,
                        },
                        updated_at,
                    },
                    dismissed,
                ));
            }
        }
    }

    // 7. Legacy record waiting without any persisted PendingCard.
    if rec.pending_cards.is_empty()
        && !has_nv_receipt
        && (matches!(live_status, TurnStatus::WaitingForUser)
            || rec.status == TurnState::WaitingForUser)
    {
        let key = format!(
            "legacy-wait:{}:v{}:{}",
            rec.id,
            task_ver,
            latest_sub.as_deref().unwrap_or("legacy")
        );
        let dismissed = is_dismissed(&key);
        items.push((
            AttentionItem {
                event_key: key,
                kind: AttentionKind::LegacyCardlessWaiting,
                severity: AttentionSeverity::Warning,
                root_session_id: root_id,
                owner_session_id: rec.id.clone(),
                owner_role: rec.role,
                title,
                card_id: None,
                receipt_id: None,
                report_id: None,
                origin_message_id: origin_default,
                submission_id: latest_sub,
                task_version: task_ver,
                reason: "notice.legacy_waiting_no_card".to_owned(),
                known_results,
                missing_items: partial_missing,
                capabilities: AttentionCapabilities {
                    can_resolve_card: false,
                    can_inspect_reason: true,
                    can_dismiss: true,
                    can_retry_delivery: false,
                    can_retry_receipt: false,
                    can_revise: false,
                    can_stop: false,
                    retry_blocked_reason: None,
                },
                updated_at,
            },
            dismissed,
        ));
    }

    items
}

fn collect_orphan_receipt_attentions(
    root_rec: &SessionRecord,
    known_ids: &BTreeSet<&str>,
    all_receipts: &[AcceptedMessage],
    verifier: Option<&ExternalEffectVerifier>,
) -> Vec<(AttentionItem, bool)> {
    let mut out = Vec::new();
    for r in all_receipts {
        if r.completed_at_ms.is_some()
            || r.cancelled
            || !(r.dead || r.quarantined)
        {
            continue;
        }
        let target_sid =
            r.target_session_id.as_deref().or(r.session_hint.as_deref());
        if target_sid.is_some_and(|sid| known_ids.contains(sid)) {
            continue;
        }
        let belongs = r.router_session_id.as_deref()
            == Some(root_rec.id.as_str())
            || r.session_hint.as_deref() == Some(root_rec.id.as_str())
            || r.target_session_id.as_deref() == Some(root_rec.id.as_str());
        if !belongs {
            continue;
        }
        let decision = evaluate_retry_safety(
            r.last_error.as_deref(),
            None,
            &r.pending_effects,
            verifier,
        );
        let is_nv = r.needs_verification
            || matches!(
                decision,
                RetrySafetyDecision::NeedsVerification { .. }
            );
        let is_deterministic = matches!(
            decision,
            RetrySafetyDecision::DeterministicBlocked { .. }
        ) || r.failure_class
            == Some(FailureClass::Deterministic)
            || r.quarantined;
        let reason = r
            .last_error
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                if is_nv {
                    "notice.retry_needs_verification".to_owned()
                } else if is_deterministic {
                    "notice.retry_deterministic_blocked".to_owned()
                } else {
                    "chat.status_error".to_owned()
                }
            });
        let prefix = if is_nv { "nv" } else { "rcpt-fail" };
        let event_key = format!(
            "{prefix}:{}:{}:a{}:{}",
            r.id,
            r.last_attempt_id.as_deref().unwrap_or(""),
            r.attempts,
            short_fingerprint(&reason),
        );
        let dismissed = root_rec.dismissed_attentions.contains(&event_key);
        let title = super::sanitize_user_facing_text(r.text.trim())
            .trim()
            .to_owned();
        let owner_sid = target_sid.unwrap_or(root_rec.id.as_str()).to_owned();
        let retry_blocked_reason = if is_nv {
            Some("notice.retry_needs_verification")
        } else {
            deterministic_retry_hint(is_deterministic, &reason)
        };
        out.push((
            AttentionItem {
                event_key,
                kind: if is_nv {
                    AttentionKind::NeedsVerification
                } else {
                    AttentionKind::Failed
                },
                severity: if is_nv {
                    AttentionSeverity::Warning
                } else {
                    AttentionSeverity::Error
                },
                root_session_id: root_rec.id.clone(),
                owner_session_id: owner_sid,
                owner_role: root_rec.role,
                title,
                card_id: None,
                receipt_id: Some(r.id.clone()),
                report_id: None,
                origin_message_id: r.origin_message_id.clone(),
                submission_id: r.submission_id.clone(),
                task_version: r.expected_task_version.unwrap_or(0),
                reason,
                known_results: Vec::new(),
                missing_items: if is_nv {
                    r.pending_effects
                        .iter()
                        .filter(|effect| effect.outcome_unobserved())
                        .map(|e| {
                            format!("{}: {}", e.tool_name, e.target_summary)
                        })
                        .collect()
                } else {
                    Vec::new()
                },
                capabilities: AttentionCapabilities {
                    can_resolve_card: false,
                    can_inspect_reason: true,
                    can_dismiss: true,
                    can_retry_delivery: false,
                    can_retry_receipt: r.dead && !is_nv && !is_deterministic,
                    can_revise: false,
                    can_stop: false,
                    retry_blocked_reason,
                },
                updated_at: r.created_at_ms,
            },
            dismissed,
        ));
    }
    out
}

fn deterministic_retry_hint(
    deterministic: bool,
    reason: &str,
) -> Option<&'static str> {
    if deterministic
        && !reason.to_ascii_lowercase().contains("cycle_guard_tripped")
    {
        Some("notice.retry_deterministic_blocked")
    } else {
        None
    }
}

fn sort_attention_items(items: &mut [AttentionItem]) {
    items.sort_by_key(|item| {
        let rank = match item.kind {
            AttentionKind::PendingCard => 0_u8,
            AttentionKind::NeedsVerification => 1,
            AttentionKind::DeliveryFailed => 2,
            AttentionKind::Failed => 3,
            AttentionKind::VerificationFailed => 4,
            AttentionKind::Partial => 5,
            AttentionKind::LegacyCardlessWaiting => 6,
        };
        (rank, std::cmp::Reverse(item.updated_at))
    });
}

/// Ensure active pending-card attention items across ALL owners (Router + child
/// Workers) of one conversation never expose colliding UIA titles.
fn disambiguate_root_attention_titles(items: &mut [(AttentionItem, bool)]) {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for (item, dismissed) in items.iter() {
        if !*dismissed && item.kind == AttentionKind::PendingCard {
            let key = item.title.trim().to_owned();
            if !key.is_empty() {
                *counts.entry(key).or_insert(0) += 1;
            }
        }
    }
    if counts.values().all(|&c| c <= 1) {
        return;
    }
    let mut order: Vec<usize> = items
        .iter()
        .enumerate()
        .filter_map(|(ix, (item, dismissed))| {
            (!*dismissed
                && item.kind == AttentionKind::PendingCard
                && counts.get(item.title.trim()).copied().unwrap_or(0) > 1)
                .then_some(ix)
        })
        .collect();
    order.sort_by_key(|&ix| {
        let item = &items[ix].0;
        (
            item.updated_at,
            item.owner_session_id.clone(),
            item.card_id.clone().unwrap_or_default(),
        )
    });
    let mut seen: HashMap<String, usize> = HashMap::new();
    for ix in order {
        let base = items[ix].0.title.trim().to_owned();
        let seq = seen.entry(base.clone()).or_insert(0);
        *seq += 1;
        items[ix].0.title = format!("{base} ({seq})");
    }
}

/// Pre-indexed read-only inputs shared across attention collection passes.
pub(super) struct AttentionBatchContext<'a> {
    pub(super) records: &'a [SessionRecord],
    pub(super) record_by_id: &'a HashMap<&'a str, &'a SessionRecord>,
    pub(super) known_ids: Option<&'a BTreeSet<&'a str>>,
    pub(super) all_receipts: &'a [AcceptedMessage],
    pub(super) receipts_by_owner:
        &'a HashMap<&'a str, Vec<&'a AcceptedMessage>>,
    pub(super) artifacts: Option<super::ArtifactLookup<'a>>,
    pub(super) verifier: Option<&'a ExternalEffectVerifier>,
}

/// Pure batch collector computing all `(AttentionItem, dismissed)` pairs from
/// pre-indexed durable records and live views (zero mutex acquisitions, zero
/// disk I/O when backed by [`ArtifactLookup::Snapshot`]).
pub(super) fn collect_all_attentions_from_records<'a>(
    ctx: &AttentionBatchContext<'_>,
    only_root_id: Option<&str>,
    live_for: impl Fn(&str) -> Option<LiveAttnView<'a>>,
) -> HashMap<String, Vec<(AttentionItem, bool)>> {
    let owned_known_ids: BTreeSet<&str>;
    let known_ids: &BTreeSet<&str> = if let Some(ids) = ctx.known_ids {
        ids
    } else {
        owned_known_ids = ctx.record_by_id.keys().copied().collect();
        &owned_known_ids
    };

    let mut per_root: HashMap<String, Vec<(AttentionItem, bool)>> =
        HashMap::new();
    for rec in ctx.records {
        if let Some(target_root) = only_root_id
            && rec.id != target_root
            && rec.root_session_id.as_deref() != Some(target_root)
        {
            continue;
        }
        let root_rec = rec
            .root_session_id
            .as_deref()
            .and_then(|rid| ctx.record_by_id.get(rid).copied());
        let owner_receipts = ctx
            .receipts_by_owner
            .get(rec.id.as_str())
            .map_or(&[][..], Vec::as_slice);
        let live = live_for(&rec.id);
        let mut collected = collect_session_record_attentions(
            rec,
            root_rec,
            live,
            owner_receipts,
            ctx.artifacts,
            ctx.verifier,
        );
        if rec.role != SessionRole::Worker {
            collected.extend(collect_orphan_receipt_attentions(
                rec,
                known_ids,
                ctx.all_receipts,
                ctx.verifier,
            ));
        }
        if collected.is_empty() {
            continue;
        }
        let root_key = rec
            .root_session_id
            .clone()
            .unwrap_or_else(|| rec.id.clone());
        per_root.entry(root_key).or_default().extend(collected);
    }
    for list in per_root.values_mut() {
        list.sort_by_key(|(item, dismissed)| {
            let rank = match item.kind {
                AttentionKind::PendingCard => 0_u8,
                AttentionKind::NeedsVerification => 1,
                AttentionKind::DeliveryFailed => 2,
                AttentionKind::Failed => 3,
                AttentionKind::VerificationFailed => 4,
                AttentionKind::Partial => 5,
                AttentionKind::LegacyCardlessWaiting => 6,
            };
            (*dismissed, rank, std::cmp::Reverse(item.updated_at))
        });
        disambiguate_root_attention_titles(list);
    }
    per_root
}

/// Derives active (undismissed) per-root attentions and dismissed receipt IDs
/// from one collected attention map.
pub(super) fn split_active_attentions_and_dismissed_receipts(
    all: HashMap<String, Vec<(AttentionItem, bool)>>,
) -> (HashMap<String, Vec<AttentionItem>>, HashSet<String>) {
    let mut active_attentions: HashMap<String, Vec<AttentionItem>> =
        HashMap::new();
    let mut active_receipts = HashSet::new();
    let mut dismissed_receipts = HashSet::new();
    for (root_id, list) in all {
        let mut active_items = Vec::new();
        for (item, dismissed) in list {
            if let Some(rid) = item.receipt_id.as_deref() {
                if dismissed {
                    dismissed_receipts.insert(rid.to_owned());
                } else {
                    active_receipts.insert(rid.to_owned());
                }
            }
            if !dismissed {
                active_items.push(item);
            }
        }
        if !active_items.is_empty() {
            active_attentions.insert(root_id, active_items);
        }
    }
    let dismissed_ids = dismissed_receipts
        .into_iter()
        .filter(|rid| !active_receipts.contains(rid))
        .collect();
    (active_attentions, dismissed_ids)
}

impl AgentHandle {
    fn collect_all_attentions_internal(
        &self,
        include_dismissed: bool,
    ) -> HashMap<String, Vec<(AttentionItem, bool)>> {
        let Some(engine) = lock(&self.inner.engine).clone() else {
            return HashMap::new();
        };
        let live_map: HashMap<String, LiveAttnSnapshot> = {
            let live = lock(&self.inner.state.live);
            live.iter()
                .map(|(id, sess)| {
                    (
                        id.clone(),
                        LiveAttnSnapshot {
                            status: sess.status.clone(),
                            lines: latest_turn_lines_tail(
                                &sess.projection.lines,
                            ),
                            title: sess.title.clone(),
                            updated_at: sess.updated_at,
                        },
                    )
                })
                .collect()
        };
        let active_receipts =
            AcceptanceQueue::new(self.inner.state.root.clone())
                .active()
                .unwrap_or_default();
        let receipts_by_owner =
            super::index_receipts_by_owner(&active_receipts);
        let artifact_snapshot =
            self.inner.state.artifact_store.get().map(|store| {
                store
                    .snapshot_committed_records_for(None)
                    .map_or_default(|(_, records)| records)
            });
        let verifier = lock(&self.inner.state.external_effect_verifier).clone();

        let mut per_root = engine.with_sessions(|records| {
            let record_by_id: HashMap<&str, &SessionRecord> =
                records.iter().map(|r| (r.id.as_str(), r)).collect();
            let ctx = AttentionBatchContext {
                records,
                record_by_id: &record_by_id,
                known_ids: None,
                all_receipts: &active_receipts,
                receipts_by_owner: &receipts_by_owner,
                artifacts: artifact_snapshot
                    .as_ref()
                    .map(super::ArtifactLookup::Snapshot),
                verifier: verifier.as_ref(),
            };
            collect_all_attentions_from_records(&ctx, None, |sid| {
                live_map.get(sid).map(LiveAttnSnapshot::as_view)
            })
        });
        if !include_dismissed {
            per_root.retain(|_, list| {
                list.retain(|(_, dismissed)| !*dismissed);
                !list.is_empty()
            });
        }
        per_root
    }

    /// Unified active (undismissed) attention items keyed by top-level root session ID.
    #[must_use]
    pub fn session_attention_map(&self) -> HashMap<String, Vec<AttentionItem>> {
        self.collect_all_attentions_internal(false)
            .into_iter()
            .map(|(root_id, list)| {
                let items: Vec<AttentionItem> =
                    list.into_iter().map(|(item, _)| item).collect();
                (root_id, items)
            })
            .collect()
    }

    /// Receipt IDs whose current unsettled alert was explicitly dismissed via
    /// `不再提醒` (`dismiss_attention`) and has no active un-dismissed alert.
    #[must_use]
    pub fn dismissed_receipt_ids(&self) -> HashSet<String> {
        split_active_attentions_and_dismissed_receipts(
            self.collect_all_attentions_internal(true),
        )
        .1
    }

    /// Active (undismissed) attention items for `session_id` (plus owned
    /// Workers when `session_id` is a `Router`, or the single Worker's own
    /// attention items when called with a Worker ID).
    #[must_use]
    pub fn session_attention_items(
        &self,
        session_id: &str,
    ) -> Vec<AttentionItem> {
        let mut items: Vec<AttentionItem> = self
            .session_all_attention_items(session_id)
            .into_iter()
            .filter_map(|(item, dismissed)| (!dismissed).then_some(item))
            .collect();
        sort_attention_items(&mut items);
        items
    }

    /// All attention items (both active and already dismissed, marked with `bool`)
    /// so inspect/reason views still render history and status honestly.
    #[must_use]
    pub fn session_all_attention_items(
        &self,
        session_id: &str,
    ) -> Vec<(AttentionItem, bool)> {
        let Some(engine) = lock(&self.inner.engine).clone() else {
            return Vec::new();
        };
        let (target_role, scope_ids, root_id_opt, needed_artifact_ids) = engine
            .with_sessions(|records| {
                let target = records.iter().find(|r| r.id == session_id)?;
                let mut scope = vec![target.id.clone()];
                let root_opt = if target.role == SessionRole::Worker {
                    target.root_session_id.clone()
                } else {
                    if target.role == SessionRole::Router {
                        for rec in records {
                            if rec.root_session_id.as_deref()
                                == Some(target.id.as_str())
                            {
                                scope.push(rec.id.clone());
                            }
                        }
                    }
                    None
                };
                let mut aids = BTreeSet::new();
                for sid in &scope {
                    if let Some(rec) = records.iter().find(|r| r.id == *sid) {
                        for commit in &rec.delivery_commits {
                            if commit.completed_successfully {
                                for aid in &commit.artifact_ids {
                                    aids.insert(aid.clone());
                                }
                            }
                        }
                    }
                }
                Some((target.role, scope, root_opt, aids))
            })
            .unwrap_or_else(|| {
                (SessionRole::Standard, Vec::new(), None, BTreeSet::new())
            });
        if scope_ids.is_empty() {
            return Vec::new();
        }
        let active_receipts =
            AcceptanceQueue::new(self.inner.state.root.clone())
                .active()
                .unwrap_or_default();
        let receipts_by_owner =
            super::index_receipts_by_owner(&active_receipts);
        let artifact_map = self.inner.state.artifact_store.get().map(|store| {
            let mut map = HashMap::with_capacity(needed_artifact_ids.len());
            for aid in &needed_artifact_ids {
                if let Ok(Some(item)) = store.get(aid) {
                    map.insert(aid.clone(), item);
                }
            }
            map
        });
        let verifier = lock(&self.inner.state.external_effect_verifier).clone();
        let live_map: HashMap<String, LiveAttnSnapshot> = {
            let live = lock(&self.inner.state.live);
            scope_ids
                .iter()
                .filter_map(|sid| {
                    live.get(sid).map(|sess| {
                        (
                            sid.clone(),
                            LiveAttnSnapshot {
                                status: sess.status.clone(),
                                lines: latest_turn_lines_tail(
                                    &sess.projection.lines,
                                ),
                                title: sess.title.clone(),
                                updated_at: sess.updated_at,
                            },
                        )
                    })
                })
                .collect()
        };
        let known_ids: BTreeSet<&str> =
            scope_ids.iter().map(String::as_str).collect();
        let artifact_lookup =
            artifact_map.as_ref().map(super::ArtifactLookup::Snapshot);
        let mut out = engine.with_sessions(|records| {
            let by_id: HashMap<&str, &SessionRecord> =
                records.iter().map(|r| (r.id.as_str(), r)).collect();
            let Some(&target_rec) = by_id.get(session_id) else {
                return Vec::new();
            };
            let root_rec = root_id_opt
                .as_deref()
                .and_then(|rid| by_id.get(rid).copied());
            let mut items = Vec::new();
            for sid in &scope_ids {
                let Some(&rec) = by_id.get(sid.as_str()) else {
                    continue;
                };
                let owner_receipts = receipts_by_owner
                    .get(rec.id.as_str())
                    .map_or(&[][..], Vec::as_slice);
                let root_ref = if rec.role == SessionRole::Worker {
                    root_rec.or(Some(target_rec))
                } else {
                    None
                };
                items.extend(collect_session_record_attentions(
                    rec,
                    root_ref,
                    live_map.get(&rec.id).map(LiveAttnSnapshot::as_view),
                    owner_receipts,
                    artifact_lookup,
                    verifier.as_ref(),
                ));
            }
            if target_role != SessionRole::Worker {
                items.extend(collect_orphan_receipt_attentions(
                    target_rec,
                    &known_ids,
                    &active_receipts,
                    verifier.as_ref(),
                ));
            }
            items
        });
        disambiguate_root_attention_titles(&mut out);
        out
    }

    #[must_use]
    pub fn session_attention_severity(
        &self,
        session_id: &str,
    ) -> Option<AttentionSeverity> {
        let items = self.session_attention_items(session_id);
        if items.iter().any(|i| i.severity == AttentionSeverity::Error) {
            Some(AttentionSeverity::Error)
        } else if !items.is_empty() {
            Some(AttentionSeverity::Warning)
        } else {
            None
        }
    }

    /// Persist per-event `不再提醒` (`dismiss_attention`) without triggering
    /// execution, changing task state, or hiding sibling items / active approvals.
    pub fn dismiss_attention(
        &self,
        session_id: &str,
        event_key: &str,
    ) -> Result<bool, &'static str> {
        let key = event_key.trim();
        if key.is_empty() {
            return Err("INVALID_ARGS");
        }
        if key.starts_with("card:") {
            return Err("notice.card_pending");
        }
        let engine = lock(&self.inner.engine)
            .clone()
            .ok_or("notice.agent_failed")?;
        if engine.session(session_id).is_none() {
            return Err("WORK_NOT_FOUND");
        }
        let item = self
            .session_all_attention_items(session_id)
            .into_iter()
            .find_map(|(item, _)| (item.event_key == key).then_some(item))
            .ok_or("notice.target_card_unavailable")?;
        if !item.capabilities.can_dismiss {
            return Err("notice.card_pending");
        }
        let target_sid = if engine.session(&item.owner_session_id).is_some() {
            item.owner_session_id
        } else {
            item.root_session_id
        };
        let changed =
            engine.dismiss_attention(&target_sid, key).map_err(|_| {
                self.inner.state.report_storage_error();
                "notice.session_storage_failed"
            })?;
        if changed {
            let root_id = self.root_session_id(&target_sid);
            self.inner
                .state
                .push_update(AgentUpdate::Session { id: root_id });
            self.inner.state.push_update(AgentUpdate::Sessions);
        }
        Ok(changed)
    }

    /// Resolve a specific attention navigation request by card, receipt, worker,
    /// or event key without falling back to unrelated pending cards when stale.
    #[must_use]
    pub fn lookup_attention_target(
        &self,
        root_session_id: &str,
        owner_session_id: Option<&str>,
        card_id: Option<&str>,
        receipt_id: Option<&str>,
        event_key: Option<&str>,
    ) -> AttentionTargetResolution {
        let Some(engine) = lock(&self.inner.engine).clone() else {
            return AttentionTargetResolution::SessionMissing;
        };
        let Some(root_rec) = engine.session(root_session_id) else {
            return AttentionTargetResolution::SessionMissing;
        };
        if root_rec.archived {
            return AttentionTargetResolution::AlreadyResolved {
                detail_key: "notice.target_archived",
                detail: clean_session_title(&root_rec, None),
                owner_session_id: owner_session_id.map(str::to_owned),
                owner_title: None,
            };
        }

        let all_items = self.session_all_attention_items(root_session_id);
        let active_items: Vec<&AttentionItem> = all_items
            .iter()
            .filter_map(|(item, dismissed)| (!*dismissed).then_some(item))
            .collect();

        if let Some(cid) = card_id {
            if let Some(found) = active_items.iter().find(|item| {
                item.card_id.as_deref() == Some(cid)
                    && owner_session_id
                        .is_none_or(|id| item.owner_session_id == id)
                    && event_key.is_none_or(|key| item.event_key == key)
            }) {
                return AttentionTargetResolution::Active(Box::new(
                    (*found).clone(),
                ));
            }
            let owner_title = owner_session_id
                .and_then(|oid| engine.session(oid))
                .map(|r| clean_session_title(&r, None));
            return AttentionTargetResolution::AlreadyResolved {
                detail_key: "notice.target_card_unavailable",
                detail: owner_title.clone().unwrap_or_default(),
                owner_session_id: owner_session_id.map(str::to_owned),
                owner_title,
            };
        }

        if let Some(ek) = event_key {
            if let Some(found) = active_items.iter().find(|item| {
                item.event_key == ek
                    && owner_session_id
                        .is_none_or(|id| item.owner_session_id == id)
                    && receipt_id
                        .is_none_or(|id| item.receipt_id.as_deref() == Some(id))
            }) {
                return AttentionTargetResolution::Active(Box::new(
                    (*found).clone(),
                ));
            }
            let owner_title = owner_session_id
                .and_then(|id| engine.session(id))
                .map(|rec| clean_session_title(&rec, None));
            return AttentionTargetResolution::AlreadyResolved {
                detail_key: "notice.target_card_unavailable",
                detail: owner_title.clone().unwrap_or_default(),
                owner_session_id: owner_session_id.map(str::to_owned),
                owner_title,
            };
        }

        if let Some(rid) = receipt_id {
            if let Some(found) = active_items
                .iter()
                .find(|item| item.receipt_id.as_deref() == Some(rid))
            {
                return AttentionTargetResolution::Active(Box::new(
                    (*found).clone(),
                ));
            }
            let rstate = self.receipt_state(rid);
            let owner_title = owner_session_id
                .and_then(|oid| engine.session(oid))
                .map(|r| clean_session_title(&r, None));
            let detail_key = match rstate {
                Some(ReceiptState::Completed) => "chat.status_completed",
                Some(ReceiptState::Cancelled) => "chat.status_stopped",
                _ => "notice.target_card_unavailable",
            };
            return AttentionTargetResolution::AlreadyResolved {
                detail_key,
                detail: owner_title.clone().unwrap_or_default(),
                owner_session_id: owner_session_id.map(str::to_owned),
                owner_title,
            };
        }

        if let Some(oid) = owner_session_id {
            if let Some(found) = active_items
                .iter()
                .find(|item| item.owner_session_id == oid)
            {
                return AttentionTargetResolution::Active(Box::new(
                    (*found).clone(),
                ));
            }
            if let Some((hist_item, true)) = all_items
                .iter()
                .find(|(item, _)| item.owner_session_id == oid)
            {
                return AttentionTargetResolution::Active(Box::new(
                    hist_item.clone(),
                ));
            }
            let owner_title =
                engine.session(oid).map(|r| clean_session_title(&r, None));
            return AttentionTargetResolution::AlreadyResolved {
                detail_key: "notice.target_card_unavailable",
                detail: owner_title.clone().unwrap_or_default(),
                owner_session_id: Some(oid.to_owned()),
                owner_title,
            };
        }

        if let Some(first) = active_items.first() {
            return AttentionTargetResolution::Active(Box::new(
                (*first).clone(),
            ));
        }
        AttentionTargetResolution::AlreadyResolved {
            detail_key: "notice.target_card_unavailable",
            detail: String::new(),
            owner_session_id: None,
            owner_title: None,
        }
    }

    /// Map each active (undismissed) [`AttentionItem`] for `session_id` to
    /// its visible `ChatLine::User` turn index (`0`-based) so original question
    /// bubbles can link directly to their cards, cardless verifications, or errors.
    #[must_use]
    pub fn session_turn_attentions(
        &self,
        session_id: &str,
        items: &[AttentionItem],
    ) -> Vec<(usize, AttentionItem)> {
        if items.is_empty() {
            return Vec::new();
        }
        let Some(engine) = lock(&self.inner.engine).clone() else {
            return Vec::new();
        };
        self.resolve_origin_turns_cached(session_id, &engine, items)
    }
}

#[cfg(test)]
mod tests {
    use super::deterministic_retry_hint;

    #[test]
    fn stalled_receipt_uses_its_own_failure_detail() {
        let mut rec = super::SessionRecord::default();
        rec.submission_outcomes.insert("a".into(), super::SubmissionOutcome::Failed {
            message: "CYCLE_GUARD_TRIPPED: zero-commit stall watchdog tripped after 10/10 steps at committed_wal_seq=0".into(),
        });
        let reason = |id| {
            super::failure_copy(&rec, Some(id), "chat.status_error".into())
        };
        assert_eq!(reason("a"), "chat.error_stalled");
        assert_eq!(reason("b"), "chat.status_error");
        assert_eq!(
            super::failure_copy(
                &rec,
                None,
                "CYCLE_GUARD_TRIPPED: identical calls".into()
            ),
            "chat.error_cycle"
        );
    }

    #[test]
    fn a_cycle_guard_stop_can_continue_from_the_book() {
        assert_eq!(
            deterministic_retry_hint(
                true,
                "CYCLE_GUARD_TRIPPED: consecutive all-error turns reached 4/4",
            ),
            None
        );
        assert_eq!(
            deterministic_retry_hint(true, "invalid_api_key"),
            Some("notice.retry_deterministic_blocked")
        );
    }
}
