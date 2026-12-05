//! Unified Home/Chat composer module facade.

mod add_menu;
mod attachment_tray;
mod banners;
mod completion;
mod editor_events;
mod input;
mod persistence;
mod state;
mod toolbar;
mod view;

use flowy_agent::TurnStatus;

pub use banners::{
    ActiveRevisionTarget, DraftRecoveryBannerSpec, QueuedFollowupBannerItem,
};
pub use completion::{
    DeliverableMentionSeed, KnowledgeMentionSeed, ThreadMentionSeed,
};
pub use persistence::draft_staging::stage_composer_image_bytes;
pub use state::{
    ComposerEvent, ComposerSurfaceMode, ComposerViewState, ContextRingSnapshot,
    SubmitCommitDisposition,
};
pub use view::{ComposerView, SubmitComposer};

impl crate::panel::StudioPanel {
    pub(crate) fn format_duration_secs(&self, secs: u64) -> String {
        self.tf("chat.duration_secs", &[("n", &secs.max(1).to_string())])
    }

    pub(crate) fn working_label(&self, status: &TurnStatus) -> String {
        match status {
            TurnStatus::Error { message } => {
                status_error_label(message, &|key: &str| self.t(key))
            }
            TurnStatus::Running => {
                let duration = self.agent.working_elapsed_secs().map_or_else(
                    || self.format_duration_secs(1),
                    |secs| self.format_duration_secs(secs),
                );
                if let Some(session_id) = self.agent.active_session_id()
                    && let Some(heartbeat) =
                        self.agent.session_heartbeat(&session_id)
                    && let Some(label) =
                        crate::pending_card::localize_heartbeat_action(
                            &heartbeat,
                            &|key: &str| self.t(key),
                        )
                {
                    return format!("{label} \u{00b7} {duration}");
                }
                self.tf("chat.working_for", &[("duration", &duration)])
            }
            other => self.t(other.key()),
        }
    }
}

/// Error status stores an i18n key; older indices may still hold a raw message.
/// Never render either one verbatim: translate keys and mask raw text behind a
/// generic, localized error line.
fn status_error_label(message: &str, t: &dyn Fn(&str) -> String) -> String {
    if message.starts_with("notice.") || message.starts_with("chat.") {
        t(message)
    } else {
        t("chat.status_error")
    }
}

#[cfg(test)]
mod tests;
