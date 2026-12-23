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
    pub hosted_chat: bool,
    pub draft_workspace: Option<&'a PathBuf>,
    pub add_menu_open: bool,
    pub permission_menu_open: bool,
    pub show_memory_picker_button: bool,
    pub show_send_with_memory: bool,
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
    let show_workspace_picker =
        inputs.hosted_chat || inputs.surface == StudioSurface::Home;
    let mention_workspace_root = if inputs.surface == StudioSurface::Home {
        inputs.draft_workspace.cloned()
    } else {
        inputs
            .agent
            .active_bound_workspace()
            .or_else(|| inputs.draft_workspace.cloned())
    };
    let bound_draft = if inputs.hosted_chat {
        mention_workspace_root.as_deref()
    } else {
        inputs.draft_workspace.map(PathBuf::as_path)
    };
    let workspace_label = bound_draft.map_or_else(
        || inputs.i18n.t("composer.workspace_default"),
        crate::workspaces::folder_basename,
    );
    let workspace_full_path = bound_draft
        .map(|root| gpui::SharedString::from(crate::ports::display_path(root)));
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
    let (_, effective_permission) = active_sid
        .as_deref()
        .map_or_default(|sid| inputs.agent.session_permission_view(sid));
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
        workspace_label: gpui::SharedString::from(workspace_label),
        workspace_full_path,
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
        memory_preview_notice: inputs.memory_preview_notice,
        permission_menu_open: inputs.permission_menu_open,
        effective_permission_mode: effective_permission,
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

/// Only translate known events. A heartbeat may contain paths, command
/// arguments or provider diagnostics after the tool name.
#[must_use]
pub fn wait_action(action: &str) -> Option<&'static str> {
    let name = action.split(':').next()?.trim();
    match name {
        "thinking" | "reasoning" => Some("chat.thinking"),
        "writing" => Some("chat.reply_writing"),
        "saving_files" => Some("chat.status_saving_files"),
        "waiting_for_user" => Some("chat.status_waiting_for_user"),
        "stopping" => Some("chat.status_stopping"),
        "read_file" => Some("chat.reading_file"),
        "evaluating tool evidence" => Some("chat.question_processing"),
        _ if name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') => {
            crate::pending_card::public_tool_stage_key(name)
        }
        _ => None,
    }
}

#[must_use]
pub fn wait_duration(elapsed: Option<u64>, i18n: &I18n) -> Option<String> {
    elapsed
        .filter(|&s| s >= 10)
        .map(|s| i18n.tf("chat.duration_secs", &[("n", &s.to_string())]))
}

#[must_use]
pub fn format_working_label(status: &TurnStatus, i18n: &I18n) -> String {
    match status {
        TurnStatus::Error { message } => {
            status_error_label(message, &|key: &str| i18n.t(key))
        }
        other => i18n.t(other.key()),
    }
}

#[cfg(test)]
mod wait_tests {
    use super::*;
    use flowy_i18n::Locale;

    #[test]
    fn wait_labels_use_only_known_actions_and_real_elapsed_time() {
        let mut labels = I18n::embedded("Flowy");
        for (locale, sending, read, web, duration) in [
            (
                Locale::ZhCn,
                "正在发送",
                "正在阅读文件",
                "正在检索网页",
                "10 秒",
            ),
            (
                Locale::En,
                "Sending",
                "Reading file",
                "Searching the web",
                "10s",
            ),
        ] {
            labels.set_locale(locale);
            assert_eq!(labels.t("chat.sending"), sending);
            assert_eq!(
                labels.t(wait_action("read_file: /private/user.txt").unwrap()),
                read
            );
            assert_eq!(
                labels.t(wait_action("web_search: secret").unwrap()),
                web
            );
            assert_eq!(wait_duration(None, &labels), None);
            assert_eq!(wait_duration(Some(9), &labels), None);
            assert_eq!(
                wait_duration(Some(10), &labels).as_deref(),
                Some(duration)
            );
        }
        for raw in [
            "",
            "timeout: hidden",
            "unknown: https://example.org",
            "run --token x",
            "http://private",
        ] {
            assert_eq!(wait_action(raw), None);
        }
    }
}
