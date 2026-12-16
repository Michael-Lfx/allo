//! Real-source aggregator for the Updates ("动态") stream.
//!
//! Aggregates strictly from live [`flowy_studio::StudioReadSnapshot`],
//! [`flowy_library::LibraryItem`], and [`NotificationCenter`] records — never
//! fabricates synthetic or demo entries.

use std::collections::HashMap;

use flowy_agent::{AttentionSeverity, ChildWorkState};
use flowy_automation::RunId;
use flowy_library::{ArtifactAvailability, LibraryItem};
use flowy_studio::{
    AttentionNavTarget, StudioReadSnapshot, sanitize_user_facing_summary,
    work_row_badge_key,
};

use super::{UpdatesFilter, UpdatesItem, UpdatesKind, UpdatesTarget};
use crate::app::notifications::NotificationCenter;
use crate::i18n::I18n;
use crate::notifications::{NotificationAction, NotificationTab};

#[must_use]
pub(in crate::app) fn collect_updates_items(
    read_snap: &StudioReadSnapshot,
    library_items: &[LibraryItem],
    notifications: &NotificationCenter,
    i18n: &I18n,
) -> Vec<UpdatesItem> {
    let mut items = Vec::new();
    let root_titles: HashMap<&str, &str> = read_snap
        .sessions
        .iter()
        .map(|s| (s.summary.id.as_str(), s.summary.title.as_str()))
        .collect();
    let archived_roots: HashMap<&str, bool> = read_snap
        .sessions
        .iter()
        .map(|s| (s.summary.id.as_str(), s.summary.archived))
        .collect();

    // 1. Live Attention / pending decision items across all active roots.
    for (root_id, attentions) in &read_snap.session_attentions {
        if archived_roots
            .get(root_id.as_str())
            .copied()
            .unwrap_or(false)
        {
            continue;
        }
        let root_title = root_titles
            .get(root_id.as_str())
            .copied()
            .filter(|t| !t.trim().is_empty())
            .map_or_else(|| i18n.t("dock.new_task"), ToOwned::to_owned);
        for attn in attentions {
            let reason =
                sanitize_user_facing_summary(&attn.reason, &|k| i18n.t(k));
            let subtitle = if reason.trim().is_empty() {
                root_title.clone()
            } else {
                format!("{root_title} · {reason}")
            };
            let title = if attn.title.trim().is_empty() {
                root_title.clone()
            } else {
                attn.title.clone()
            };
            let nav_target = AttentionNavTarget {
                root_session_id: attn.root_session_id.clone(),
                owner_session_id: Some(attn.owner_session_id.clone()),
                event_key: Some(attn.event_key.clone()),
                card_id: attn.card_id.clone(),
                receipt_id: attn.receipt_id.clone(),
                fallback_title: Some(title.clone()),
            };
            items.push(UpdatesItem {
                id: format!("attn:{}", attn.event_key),
                kind: UpdatesKind::Attention,
                title,
                subtitle,
                badge: Some(i18n.t("updates.filter_attention")),
                urgent: attn.severity == AttentionSeverity::Error,
                root_session_id: Some(attn.root_session_id.clone()),
                updated_at: attn.updated_at,
                target: UpdatesTarget::Attention(nav_target),
            });
        }
    }

    // 2. Child Works owned by active roots, strictly keyed by (root_session_id, work_id).
    for session in &read_snap.sessions {
        if session.summary.archived {
            continue;
        }
        let root_title = if session.summary.title.trim().is_empty() {
            i18n.t("dock.new_task")
        } else {
            session.summary.title.clone()
        };
        for work in &session.child_works {
            let title = if work.title.trim().is_empty() {
                i18n.t("chat.bg_task_fallback")
            } else {
                work.title.clone()
            };
            let badge_key = work_row_badge_key(work);
            let urgent = matches!(
                work.state,
                ChildWorkState::NeedsVerification
                    | ChildWorkState::AwaitingApproval
                    | ChildWorkState::Failed
            );
            items.push(UpdatesItem {
                id: format!("work:{}:{}", work.root_session_id, work.work_id),
                kind: UpdatesKind::Work,
                title: title.clone(),
                subtitle: root_title.clone(),
                badge: Some(i18n.t(badge_key)),
                urgent,
                root_session_id: Some(work.root_session_id.clone()),
                updated_at: work.updated_at,
                target: UpdatesTarget::Work {
                    root_session_id: work.root_session_id.clone(),
                    work_id: work.work_id.clone(),
                    title,
                },
            });
        }
    }

    // 3. Real deliverables indexed in Library, strictly keyed by stable artifact_id.
    for artifact in library_items {
        let available =
            artifact.availability == ArtifactAvailability::Available;
        let subtitle = if artifact.source_title.trim().is_empty() {
            artifact.original_name.clone()
        } else {
            artifact.source_title.clone()
        };
        let badge = if available {
            Some(i18n.t("updates.filter_deliveries"))
        } else {
            Some(i18n.t("library.error.missing"))
        };
        items.push(UpdatesItem {
            id: format!("deliv:{}", artifact.id),
            kind: UpdatesKind::Delivery,
            title: artifact.title.clone(),
            subtitle,
            badge,
            urgent: !available,
            root_session_id: (!artifact.source_session_id.is_empty())
                .then(|| artifact.source_session_id.clone()),
            updated_at: artifact.delivered_at_ms,
            target: UpdatesTarget::Delivery {
                artifact_id: artifact.id.clone(),
                session_id: artifact.source_session_id.clone(),
                available,
            },
        });
    }

    // 4. Real Automation runs surfaced in the notification inbox.
    for note in notifications.items(NotificationTab::All) {
        if let NotificationAction::AutomationRun {
            run_id,
            conversation_id,
        } = &note.action
        {
            items.push(UpdatesItem {
                id: format!("auto:{}", note.event_key),
                kind: UpdatesKind::Automation,
                title: note.title.clone(),
                subtitle: note.summary.clone(),
                badge: Some(i18n.t("updates.filter_automations")),
                urgent: !note.read,
                root_session_id: conversation_id.clone(),
                updated_at: note.created_at_ms,
                target: UpdatesTarget::Automation {
                    run_id: RunId::parse(run_id).ok(),
                    conversation_id: conversation_id.clone(),
                    event_key: note.event_key.clone(),
                },
            });
        }
    }

    items.sort_by(|a, b| {
        b.urgent
            .cmp(&a.urgent)
            .then_with(|| b.updated_at.cmp(&a.updated_at))
            .then_with(|| a.id.cmp(&b.id))
    });
    items
}

#[must_use]
pub(in crate::app) fn filter_updates_items(
    items: &[UpdatesItem],
    filter: UpdatesFilter,
) -> Vec<&UpdatesItem> {
    items
        .iter()
        .filter(|item| match filter {
            UpdatesFilter::All => true,
            UpdatesFilter::Attention => item.kind == UpdatesKind::Attention,
            UpdatesFilter::Works => item.kind == UpdatesKind::Work,
            UpdatesFilter::Deliveries => item.kind == UpdatesKind::Delivery,
            UpdatesFilter::Automations => item.kind == UpdatesKind::Automation,
        })
        .collect()
}
