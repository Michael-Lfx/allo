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
    pub installed_skills: &'a [crate::ports::SkillChip],
    pub deliverables: &'a [crate::composer::DeliverableMentionSeed],
    pub threads: &'a [crate::composer::ThreadMentionSeed],
    pub knowledge: &'a Arc<[crate::composer::KnowledgeMentionSeed]>,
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
        active_model_supports_vision: inputs.model != Model::Flex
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
        sent_prompt_history: Arc::clone(inputs.sent_prompt_history),
        active_quote: inputs.active_quote.cloned(),
        revision_target: inputs.revision_target.cloned(),
        draft_recovery,
        queued_followups: Arc::clone(inputs.queued_followups),
        submission_pending: inputs.submission_pending,
        add_menu_open: inputs.add_menu_open,
    }
}
