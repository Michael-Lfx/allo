//! Pure Quick Search hit redaction, internal-event filtering, duplicate-title
//! disambiguation, and [`QuickSearchRow`] projection.
//!
//! Performs no search-backend queries or GPUI rendering.

use std::cmp::Reverse;
use std::collections::HashMap;

use flowy_agent::{
    ChatHistoryRowKind, ChildWorkState, InstalledSkill, MessageSearchHit,
    SessionSearchHit, WorkSearchHit,
};
use flowy_library::LibraryItem;

use super::engine::{QuickSearchRow, SearchTarget, score_fields};
use crate::i18n::I18n;

pub(super) const SECTION_WORKS: &str = "dock.tasks";
pub(super) const SECTION_MESSAGES: &str = "notifications.tab_messages";
pub(super) const SECTION_LIBRARY: &str = "search.group_library";
pub(super) const SECTION_SKILLS: &str = "search.group_skills";
pub(super) const SECTION_SESSIONS: &str = "search.group_sessions";
const SECTION_ACTIONS: &str = "search.group_actions";

/// Exhaustive list of [`ChildWorkState`] variants passed to
/// `AgentHandle::search_precise` with localized labels so users can search by
/// status words (for example `"运行中 青禾"` or `"running"`).
pub(super) const ALL_WORK_STATES: [ChildWorkState; 13] = [
    ChildWorkState::Running,
    ChildWorkState::Verifying,
    ChildWorkState::Stopping,
    ChildWorkState::AwaitingApproval,
    ChildWorkState::NeedsVerification,
    ChildWorkState::Retrying,
    ChildWorkState::Queued,
    ChildWorkState::Failed,
    ChildWorkState::Stopped,
    ChildWorkState::Partial,
    ChildWorkState::Delivered,
    ChildWorkState::Completed,
    ChildWorkState::Idle,
];

/// Defense-in-depth mirror of `flowy_agent`'s internal control prompt prefixes
/// (`observer::verification_cards::is_internal_control_line_text` plus the A2
/// `search_precise` contract). `search_precise` performs primary filtering; this
/// prevents accidental leakage if an internal payload is ever supplied directly.
const INTERNAL_CONTROL_PREFIXES: [&str; 12] = [
    "[WorkEventBatch]",
    "[CardChoiceConfirmed]",
    "[ToolApproved]",
    "[ToolDenied]",
    "[UserApproved]",
    "[UserDenied]",
    "[ScopeApproved]",
    "[ScopeApprovalInvalidated]",
    "[ApprovalInvalidated]",
    "[GoalContinuation]",
    "[Scheduled automation result",
    "[已确认修改目标：",
];

/// Exhaustive mapping from [`ChildWorkState`] to existing localized i18n keys.
///
/// Mirrors `flowy_studio::router_works::work_state_badge_key` (not re-exported)
/// while keeping `Running`, `Verifying`, `Partial`, `Completed`, and `Idle`
/// distinct so status-word queries match accurately.
const fn work_state_label_key(state: ChildWorkState) -> &'static str {
    match state {
        ChildWorkState::Running => "board.state_running",
        ChildWorkState::Verifying => "chat.status_verifying",
        ChildWorkState::Stopping => "chat.status_stopping",
        ChildWorkState::AwaitingApproval => "board.state_needs_approval",
        ChildWorkState::NeedsVerification => "chat.status_needs_verification",
        ChildWorkState::Retrying => "board.receipt_retrying",
        ChildWorkState::Queued => "chat.bg_work_queued",
        ChildWorkState::Failed => "chat.status_error",
        ChildWorkState::Stopped => "chat.status_stopped",
        ChildWorkState::Partial => "chat.status_partial",
        ChildWorkState::Delivered => "chat.status_delivered",
        ChildWorkState::Completed => "board.state_done",
        ChildWorkState::Idle => "board.state_idle",
    }
}

pub(super) fn localized_work_state_labels(
    i18n: &I18n,
) -> Vec<(ChildWorkState, String)> {
    ALL_WORK_STATES
        .into_iter()
        .map(|state| (state, i18n.t(work_state_label_key(state))))
        .collect()
}

const fn is_searchable_message_kind(kind: ChatHistoryRowKind) -> bool {
    matches!(
        kind,
        ChatHistoryRowKind::User
            | ChatHistoryRowKind::Assistant
            | ChatHistoryRowKind::AutomationResult
    )
}

pub(super) fn is_hidden_internal_text(text: &str) -> bool {
    let trimmed = text.trim();
    INTERNAL_CONTROL_PREFIXES
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
}

fn redacted_trimmed(raw: &str) -> String {
    flowy_studio::ports::redact_trace_text(raw)
        .trim()
        .to_owned()
}

fn count_label_occurrences<'a>(
    labels: impl Iterator<Item = &'a str>,
) -> HashMap<&'a str, usize> {
    let mut counts = HashMap::new();
    for label in labels {
        *counts.entry(label).or_insert(0) += 1;
    }
    counts
}

fn with_short_id(
    label: &str,
    id: &str,
    fallback_suffix: Option<&str>,
) -> String {
    let short = flowy_studio::ports::short_id(id);
    if !short.is_empty() {
        return format!("{label} · {short}");
    }
    match fallback_suffix {
        Some(suffix) if !suffix.is_empty() => format!("{label} · {suffix}"),
        _ => label.to_owned(),
    }
}

fn join_non_empty(parts: &[Option<&str>]) -> Option<String> {
    let mut out = String::new();
    for part in parts.iter().flatten() {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push_str(" · ");
        }
        out.push_str(trimmed);
    }
    (!out.is_empty()).then_some(out)
}

fn format_a11y_label(
    title: &str,
    badge: Option<&str>,
    subtitle: Option<&str>,
) -> String {
    join_non_empty(&[Some(title), badge, subtitle])
        .unwrap_or_else(|| title.to_owned())
}

pub(super) fn quick_action_row(
    title: String,
    target: SearchTarget,
    score: u32,
) -> QuickSearchRow {
    let a11y_label = title.clone();
    QuickSearchRow {
        section_key: SECTION_ACTIONS,
        title,
        subtitle: None,
        badge: None,
        a11y_label,
        target,
        score,
    }
}

pub(super) fn build_work_rows(
    works: Vec<WorkSearchHit>,
    cap: usize,
    i18n: &I18n,
) -> Vec<QuickSearchRow> {
    let fallback_title = i18n.t(SECTION_WORKS);
    let kept: Vec<(WorkSearchHit, String)> = works
        .into_iter()
        .filter(|hit| !is_hidden_internal_text(&hit.title))
        .take(cap)
        .map(|hit| {
            let clean = redacted_trimmed(&hit.title);
            let title = if clean.is_empty() {
                fallback_title.clone()
            } else {
                clean
            };
            (hit, title)
        })
        .collect();
    let title_counts =
        count_label_occurrences(kept.iter().map(|(_, title)| title.as_str()));

    kept.iter()
        .map(|(hit, target_title)| {
            let duplicated = title_counts
                .get(target_title.as_str())
                .copied()
                .unwrap_or(0)
                >= 2;
            let display_title = if duplicated {
                with_short_id(target_title, &hit.work_id, None)
            } else {
                target_title.clone()
            };
            let workspace = hit
                .workspace_root
                .as_deref()
                .map(|root| {
                    let compact =
                        flowy_studio::workspaces::compact_workspace_path(root);
                    redacted_trimmed(&compact)
                })
                .filter(|path| !path.is_empty());
            let snippet = hit
                .snippet
                .as_deref()
                .filter(|text| !is_hidden_internal_text(text))
                .map(redacted_trimmed)
                .filter(|text| !text.is_empty() && text != target_title);
            let subtitle =
                join_non_empty(&[workspace.as_deref(), snippet.as_deref()]);
            let badge = Some(i18n.t(work_state_label_key(hit.state)));
            let a11y_label = format_a11y_label(
                &display_title,
                badge.as_deref(),
                subtitle.as_deref(),
            );
            QuickSearchRow {
                section_key: SECTION_WORKS,
                title: display_title,
                subtitle,
                badge,
                a11y_label,
                target: SearchTarget::Work {
                    root_session_id: hit.root_session_id.clone(),
                    work_id: hit.work_id.clone(),
                    title: target_title.clone(),
                },
                score: hit.score,
            }
        })
        .collect()
}

pub(super) fn build_message_rows(
    messages: Vec<MessageSearchHit>,
    cap: usize,
    i18n: &I18n,
) -> Vec<QuickSearchRow> {
    let fallback_session = i18n.t(SECTION_MESSAGES);
    let kept: Vec<(MessageSearchHit, String)> = messages
        .into_iter()
        .filter(|hit| {
            is_searchable_message_kind(hit.row_kind)
                && !is_hidden_internal_text(&hit.snippet)
        })
        .filter_map(|hit| {
            let snippet = redacted_trimmed(&hit.snippet);
            (!snippet.is_empty()).then_some((hit, snippet))
        })
        .take(cap)
        .collect();
    let snippet_counts = count_label_occurrences(
        kept.iter().map(|(_, snippet)| snippet.as_str()),
    );

    kept.iter()
        .map(|(hit, clean_snippet)| {
            let duplicated = snippet_counts
                .get(clean_snippet.as_str())
                .copied()
                .unwrap_or(0)
                >= 2;
            let turn_fallback = format!("#{}", hit.turn_index + 1);
            let display_title = if duplicated {
                with_short_id(
                    clean_snippet,
                    &hit.message_id,
                    Some(&turn_fallback),
                )
            } else {
                clean_snippet.clone()
            };
            let session_title = redacted_trimmed(&hit.session_title);
            let target_title = if session_title.is_empty() {
                fallback_session.clone()
            } else {
                session_title.clone()
            };
            let turn_detail = duplicated.then_some(turn_fallback.as_str());
            let subtitle = join_non_empty(&[
                (!session_title.is_empty()).then_some(session_title.as_str()),
                turn_detail,
            ]);
            let badge = if hit.in_folded_section {
                Some(i18n.t("search.badge_folded"))
            } else if hit.work_id.is_some() {
                Some(i18n.t(SECTION_WORKS))
            } else {
                None
            };
            let a11y_label = format_a11y_label(
                &display_title,
                badge.as_deref(),
                subtitle.as_deref(),
            );
            QuickSearchRow {
                section_key: SECTION_MESSAGES,
                title: display_title,
                subtitle,
                badge,
                a11y_label,
                target: SearchTarget::Message {
                    session_id: hit.session_id.clone(),
                    root_session_id: hit.root_session_id.clone(),
                    work_id: hit.work_id.clone(),
                    anchor: hit.anchor.clone(),
                    fold_boundary_id: hit.fold_boundary_id.clone(),
                    title: target_title,
                },
                score: hit.score,
            }
        })
        .collect()
}

pub(super) fn build_library_rows(
    query: &str,
    library_items: &[LibraryItem],
    cap: usize,
    i18n: &I18n,
) -> Vec<QuickSearchRow> {
    let mut scored: Vec<(&LibraryItem, u32)> = library_items
        .iter()
        .filter_map(|item| {
            let title = redacted_trimmed(&item.title);
            let orig = redacted_trimmed(&item.original_name);
            let source = redacted_trimmed(&item.source_title);
            let ext = item.extension.trim_start_matches('.');
            let category_label = i18n.t(item.category.key());
            let media_type = item.media_type.as_deref().unwrap_or_default();
            let score = score_fields(
                query,
                &[
                    title.as_str(),
                    orig.as_str(),
                    source.as_str(),
                    ext,
                    category_label.as_str(),
                    media_type,
                ],
            );
            (score > 0).then_some((item, score))
        })
        .collect();
    scored.sort_by(|a, b| {
        Reverse(a.1)
            .cmp(&Reverse(b.1))
            .then_with(|| a.0.id.cmp(&b.0.id))
    });
    scored.truncate(cap);
    render_library_rows(&scored, i18n)
}

struct PreparedLibraryItem<'a> {
    item: &'a LibraryItem,
    score: u32,
    base_title: String,
    clean_orig: String,
    clean_source: String,
}

pub(super) fn render_library_rows(
    scored: &[(&LibraryItem, u32)],
    i18n: &I18n,
) -> Vec<QuickSearchRow> {
    let prepared: Vec<PreparedLibraryItem<'_>> = scored
        .iter()
        .map(|(item, score)| {
            let clean_title = redacted_trimmed(&item.title);
            let clean_orig = redacted_trimmed(&item.original_name);
            let clean_source = redacted_trimmed(&item.source_title);
            let base_title = if !clean_title.is_empty() {
                clean_title
            } else if !clean_orig.is_empty() {
                clean_orig.clone()
            } else {
                item.id.clone()
            };
            PreparedLibraryItem {
                item,
                score: *score,
                base_title,
                clean_orig,
                clean_source,
            }
        })
        .collect();
    let title_counts = count_label_occurrences(
        prepared.iter().map(|entry| entry.base_title.as_str()),
    );

    prepared
        .iter()
        .map(|entry| {
            let duplicated = title_counts
                .get(entry.base_title.as_str())
                .copied()
                .unwrap_or(0)
                >= 2;
            let display_title = if duplicated {
                with_short_id(&entry.base_title, &entry.item.id, None)
            } else {
                entry.base_title.clone()
            };
            let distinct_orig = (!entry.clean_orig.is_empty()
                && entry.clean_orig != entry.base_title)
                .then_some(entry.clean_orig.as_str());
            let source = (!entry.clean_source.is_empty())
                .then_some(entry.clean_source.as_str());
            let subtitle = join_non_empty(&[distinct_orig, source]);
            let ext = entry.item.extension.trim_start_matches('.');
            let badge = if ext.is_empty() {
                Some(i18n.t(entry.item.category.key()))
            } else {
                Some(ext.to_ascii_uppercase())
            };
            let a11y_label = format_a11y_label(
                &display_title,
                badge.as_deref(),
                subtitle.as_deref(),
            );
            QuickSearchRow {
                section_key: SECTION_LIBRARY,
                title: display_title,
                subtitle,
                badge,
                a11y_label,
                target: SearchTarget::Artifact(entry.item.id.clone()),
                score: entry.score,
            }
        })
        .collect()
}

fn skill_text_fields(skill: &InstalledSkill) -> (String, String, String) {
    let id_str = format!("{}/{}", skill.id.owner_handle, skill.id.slug);
    let raw_title = if skill.name.trim().is_empty() {
        skill.id.slug.as_str()
    } else {
        skill.name.as_str()
    };
    (
        id_str,
        redacted_trimmed(raw_title),
        redacted_trimmed(&skill.description),
    )
}

fn skill_row_from_fields(
    id_str: &str,
    title: String,
    desc: String,
    score: u32,
) -> QuickSearchRow {
    let subtitle = (!desc.is_empty()).then_some(desc);
    let badge = Some(format!("/skill:{id_str}"));
    let a11y_label =
        format_a11y_label(&title, badge.as_deref(), subtitle.as_deref());
    QuickSearchRow {
        section_key: SECTION_SKILLS,
        title,
        subtitle,
        badge,
        a11y_label,
        target: SearchTarget::Skill,
        score,
    }
}

pub(super) fn build_skill_rows(
    query: &str,
    installed_skills: &[InstalledSkill],
    cap: usize,
) -> Vec<QuickSearchRow> {
    let mut skill_hits: Vec<QuickSearchRow> =
        crate::app::skills::visible_installed(installed_skills)
            .filter_map(|skill| {
                let (id_str, title, desc) = skill_text_fields(skill);
                let score = score_fields(
                    query,
                    &[title.as_str(), &id_str, desc.as_str()],
                );
                (score > 0)
                    .then(|| skill_row_from_fields(&id_str, title, desc, score))
            })
            .collect();
    skill_hits.sort_by_key(|row| Reverse(row.score));
    skill_hits.truncate(cap);
    skill_hits
}

pub(super) fn skill_hit_row(
    skill: &InstalledSkill,
    score: u32,
) -> QuickSearchRow {
    let (id_str, title, desc) = skill_text_fields(skill);
    skill_row_from_fields(&id_str, title, desc, score)
}

pub(super) fn session_hit_row(
    hit: SessionSearchHit,
    i18n: &I18n,
) -> QuickSearchRow {
    let title = if hit.title.trim().is_empty() {
        i18n.t("dock.chat")
    } else {
        flowy_studio::ports::redact_trace_text(&hit.title)
    };
    let workspace_name = hit
        .workspace_root
        .as_deref()
        .map(flowy_studio::workspaces::folder_basename);
    let subtitle = hit
        .snippet
        .as_deref()
        .filter(|text| !is_hidden_internal_text(text))
        .map(flowy_studio::ports::redact_trace_text)
        .or_else(|| {
            hit.workspace_root.as_deref().map(|root| {
                let compact =
                    flowy_studio::workspaces::compact_workspace_path(root);
                flowy_studio::ports::redact_trace_text(&compact)
            })
        });
    let badge = if hit.archived {
        Some(i18n.t("chat.archived_badge"))
    } else if hit.pinned {
        Some(i18n.t("chat.pinned_badge"))
    } else {
        workspace_name
    };
    let a11y_label =
        format_a11y_label(&title, badge.as_deref(), subtitle.as_deref());
    QuickSearchRow {
        section_key: SECTION_SESSIONS,
        title,
        subtitle,
        badge,
        a11y_label,
        target: SearchTarget::Session(hit.session_id),
        score: hit.score,
    }
}
