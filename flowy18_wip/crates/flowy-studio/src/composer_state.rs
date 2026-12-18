//! Pure projection building [`crate::composer::ComposerViewState`] from
//! read-only host snapshots without coupling to `StudioPanel`.

use crate::panel::StudioSurface;
use flowy_agent::{AgentHandle, Model, SessionRole, TurnStatus};
use flowy_i18n::I18n;
use std::path::PathBuf;
use std::sync::Arc;

pub struct ComposerStateInputs<'a> {
    pub surface: StudioSurface,
    pub agent: &'a AgentHandle,
    pub i18n: &'a I18n,
    pub model: Model,
    pub model_label: String,
    pub model_menu_open: bool,
    pub cloud_ready: bool,
    pub submission_pending: bool,
    pub status: &'a TurnStatus,
    pub draft_workspace: Option<&'a PathBuf>,
    pub workspace_menu_open: bool,
    pub add_menu_open: bool,
    pub permission_menu_open: bool,
    pub show_memory_picker_button: bool,
    pub show_send_with_memory: bool,
    pub memory_picker_open: bool,
    pub memory_preview_notice: Option<&'static str>,
    pub installed_skills: &'a [crate::ports::SkillChip],
    pub deliverables: &'a [crate::composer::DeliverableMentionSeed],
    pub threads: &'a [crate::composer::ThreadMentionSeed],
    pub knowledge: &'a Arc<[crate::composer::KnowledgeMentionSeed]>,
    pub opuses: &'a Arc<[crate::composer::OpusMentionSeed]>,
    pub sent_prompt_history: &'a Arc<[String]>,
    pub active_quote: Option<&'a crate::quote::ActiveQuote>,
    pub revision_target: Option<&'a crate::composer::ActiveRevisionTarget>,
    pub queued_followups: &'a Arc<[crate::composer::QueuedFollowupBannerItem]>,
    pub recoverable_home_draft_excerpt: Option<&'a str>,
    pub router_context_report:
        Option<&'a crate::board::context_report::AgentContextReport>,
}

#[must_use]
pub fn build_composer_view_state(
    inputs: ComposerStateInputs<'_>,
) -> crate::composer::ComposerViewState {
    let active_sid = inputs.agent.active_session_id();
    let surface_mode = if inputs.surface == StudioSurface::Chat {
        crate::composer::ComposerSurfaceMode::ActiveChat
    } else {
        crate::composer::ComposerSurfaceMode::HomeDraft
    };
    let show_workspace_picker = inputs.surface == StudioSurface::Home;
    let bound_draft = inputs.draft_workspace.map(PathBuf::as_path);
    let mention_workspace_root = if inputs.surface == StudioSurface::Home {
        inputs.draft_workspace.cloned()
    } else {
        inputs
            .agent
            .active_bound_workspace()
            .or_else(|| inputs.draft_workspace.cloned())
    };
    let workspace_label = bound_draft.map_or_else(
        || inputs.i18n.t("composer.workspace_default"),
        crate::workspaces::folder_basename,
    );
    let workspace_full_path = bound_draft
        .map(|root| gpui::SharedString::from(crate::ports::display_path(root)));
    let workspace_bound = bound_draft.is_some();
    let stop_targets = active_sid
        .as_deref()
        .map_or_default(|sid| inputs.agent.session_stop_targets(sid));
    let all_stopping = !inputs.submission_pending
        && !stop_targets.is_empty()
        && stop_targets.iter().all(|t| t.stopping);
    let legacy_standard_session = active_sid.as_deref().is_some_and(|sid| {
        inputs.agent.session_role(sid) == SessionRole::Standard
    });
    let draft_recovery = inputs.recoverable_home_draft_excerpt.map(|excerpt| {
        let preview_excerpt = if excerpt.is_empty() {
            inputs.i18n.t("composer.home_recovery_prefix")
        } else {
            format!(
                "{}: {excerpt}",
                inputs.i18n.t("composer.home_recovery_prefix")
            )
        };
        crate::composer::DraftRecoveryBannerSpec {
            preview_excerpt,
            restore_label: inputs.i18n.t("composer.restore_home_draft"),
            dismiss_label: inputs.i18n.t("composer.dismiss_home_draft"),
        }
    });
    let context_ring = (inputs.surface == StudioSurface::Chat
        && inputs.agent.has_messages())
    .then(|| {
        inputs
            .router_context_report
            .map(crate::composer::ContextRingSnapshot::from_report)
    })
    .flatten();
    let (persisted_permission, effective_permission) = active_sid
        .as_deref()
        .map(|sid| inputs.agent.session_permission_view(sid))
        .unwrap_or((
            flowy_agent::PermissionMode::Auto,
            flowy_agent::PermissionMode::Auto,
        ));
    let permission_fell_back = persisted_permission.is_full_access()
        && !effective_permission.is_full_access();
    crate::composer::ComposerViewState {
        surface_mode,
        active_session_id: active_sid,
        model: inputs.model,
        model_menu_open: inputs.model_menu_open,
        running: inputs.submission_pending
            || inputs.status.is_busy()
            || !stop_targets.is_empty(),
        stopping: matches!(inputs.status, TurnStatus::Stopping) || all_stopping,
        legacy_standard_session,
        model_label: gpui::SharedString::from(inputs.model_label),
        cloud_ready: inputs.cloud_ready,
        active_model_supports_vision: inputs.model.is_cloud()
            || inputs.agent.active_llm_supports_vision(),
        context_ring,
        show_workspace_picker,
        workspace_menu_open: inputs.workspace_menu_open,
        workspace_label: gpui::SharedString::from(workspace_label),
        workspace_full_path,
        workspace_bound,
        mention_workspace_root,
        installed_skills: inputs.installed_skills.to_vec(),
        deliverables: inputs.deliverables.to_vec(),
        threads: inputs.threads.to_vec(),
        knowledge: Arc::clone(inputs.knowledge),
        opuses: Arc::clone(inputs.opuses),
        sent_prompt_history: Arc::clone(inputs.sent_prompt_history),
        active_quote: inputs.active_quote.cloned(),
        revision_target: inputs.revision_target.cloned(),
        draft_recovery,
        queued_followups: Arc::clone(inputs.queued_followups),
        submission_pending: inputs.submission_pending,
        add_menu_open: inputs.add_menu_open,
        show_memory_picker_button: inputs.show_memory_picker_button,
        show_send_with_memory: inputs.show_send_with_memory,
        memory_picker_open: inputs.memory_picker_open,
        memory_preview_notice: inputs.memory_preview_notice,
        permission_menu_open: inputs.permission_menu_open,
        effective_permission_mode: effective_permission,
        permission_fell_back,
    }
}

/// Computes `(user_message_count, content_fingerprint)` for empty-composer
/// `Up`/`Down` sent prompt recall cache invalidation.
#[must_use]
pub fn sent_prompt_history_fingerprint(
    lines: &[flowy_agent::ChatLine],
) -> (usize, u64) {
    use std::hash::{Hash, Hasher};

    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    let mut user_count = 0usize;
    for line in lines {
        let flowy_agent::ChatLine::User {
            message_id,
            text,
            submission,
        } = line
        else {
            continue;
        };
        user_count += 1;
        message_id.hash(&mut hasher);
        text.hash(&mut hasher);
        if let Some(sub) = submission {
            true.hash(&mut hasher);
            sub.text.hash(&mut hasher);
            let has_non_text = !sub.skills.is_empty()
                || !sub.references.is_empty()
                || !sub.attachments.is_empty()
                || sub.quote.is_some();
            has_non_text.hash(&mut hasher);
        } else {
            false.hash(&mut hasher);
        }
    }
    (user_count, hasher.finish())
}

/// Projects pending Router follow-ups for `session` into banner preview items.
#[must_use]
pub fn build_queued_followups_items(
    agent: &AgentHandle,
    session: Option<&str>,
    i18n: &I18n,
) -> Vec<crate::composer::QueuedFollowupBannerItem> {
    let Some(sid) = session else {
        return Vec::new();
    };
    if agent.session_role(sid) != SessionRole::Router {
        return Vec::new();
    }
    let items = agent.pending_router_followups(sid);
    if items.is_empty() {
        return Vec::new();
    }
    let fallback = i18n.t("chat.queued_message_fallback");
    items
        .into_iter()
        .map(|item| {
            let body = crate::quote::strip_leading_skill_commands(
                &crate::quote::clean_user_message_body(
                    &item.text,
                    item.submission.as_ref(),
                ),
            );
            let raw = if body.trim().is_empty() {
                item.text.trim()
            } else {
                body.trim()
            };
            let safe = crate::ports::redact_trace_text(raw);
            let trimmed = safe.trim();
            let preview = if trimmed.is_empty() {
                fallback.clone()
            } else {
                crate::ports::clip_label(trimmed, 80)
            };
            let scope_notice_key =
                match agent.router_followup_scope_status(&item) {
                    flowy_agent::FollowupScopeStatus::Verified => None,
                    flowy_agent::FollowupScopeStatus::NeedsReconfirmation {
                        reason,
                    } => Some(reason.notice_key()),
                };
            crate::composer::QueuedFollowupBannerItem {
                submission_id: item.submission_id,
                preview,
                scope_notice_key,
            }
        })
        .collect()
}

/// Error status stores an i18n key; older indices may still hold a raw message.
///
/// Never render either one verbatim: translate keys and mask raw text behind a
/// generic, localized error line.
#[must_use]
pub fn status_error_label(message: &str, t: &dyn Fn(&str) -> String) -> String {
    if message.starts_with("notice.") || message.starts_with("chat.") {
        t(message)
    } else {
        t("chat.status_error")
    }
}

/// Formats localized working-indicator text for `status` (including elapsed
/// duration and live heartbeat action on `TurnStatus::Running`).
#[must_use]
pub fn format_working_label(
    agent: &AgentHandle,
    status: &TurnStatus,
    i18n: &I18n,
) -> String {
    match status {
        TurnStatus::Error { message } => {
            status_error_label(message, &|key: &str| i18n.t(key))
        }
        TurnStatus::Running => {
            let secs = agent.working_elapsed_secs().unwrap_or(1).max(1);
            let duration =
                i18n.tf("chat.duration_secs", &[("n", &secs.to_string())]);
            if let Some(session_id) = agent.active_session_id()
                && let Some(heartbeat) = agent.session_heartbeat(&session_id)
                && let Some(label) =
                    crate::pending_card::localize_heartbeat_action(
                        &heartbeat,
                        &|key: &str| i18n.t(key),
                    )
            {
                return format!("{label} \u{00b7} {duration}");
            }
            i18n.tf("chat.working_for", &[("duration", &duration)])
        }
        other => i18n.t(other.key()),
    }
}

/// Formats the localized composer quote or fix-prompt text for a drawer item.
#[must_use]
pub fn format_drawer_quote_text(path: &str, i18n: &I18n) -> String {
    let name = crate::ports::basename(path);
    let display = crate::ports::display_path_str(path);
    i18n.tf(
        "drawer.quote_file_text",
        &[("name", &name), ("path", &display)],
    )
}

#[must_use]
pub fn format_drawer_fix_prompt(
    summary: &str,
    path: Option<&str>,
    i18n: &I18n,
) -> String {
    if let Some(path) = path {
        let name = crate::ports::basename(path);
        i18n.tf("drawer.fix_prompt", &[("name", &name), ("issue", summary)])
    } else {
        i18n.tf("drawer.fix_prompt_generic", &[("issue", summary)])
    }
}
