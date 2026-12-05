//! Honest stop-handoff summary slot and rollback hint localization.

use flowy_agent::{StopHandoffManifest, TurnStatus};
use gpui::{AnyElement, Context, FontWeight, div, prelude::*, px};

use crate::panel::StudioPanel;

impl StudioPanel {
    /// Quiet, honest stop-handoff summary shown when a stopped turn left
    /// modified files, verified effects, pending checks, or rollback advice.
    pub(crate) fn stop_handoff_slot(
        &self,
        _cx: &Context<'_, Self>,
    ) -> AnyElement {
        if !matches!(self.status, TurnStatus::Stopped) {
            return div().into_any_element();
        }
        let Some(session_id) = self.agent.active_session_id() else {
            return div().into_any_element();
        };
        let Some(manifest) = self.agent.session_stop_handoff(&session_id)
        else {
            return div().into_any_element();
        };
        if !stop_handoff_has_details(&manifest) {
            return div().into_any_element();
        }
        let title = self.t("card.stop_handoff_title");
        let modified_line = (!manifest.modified_files.is_empty()).then(|| {
            let names: Vec<String> = manifest
                .modified_files
                .iter()
                .map(|p| {
                    crate::ports::redact_trace_text(&crate::ports::basename(p))
                })
                .collect();
            self.tf(
                "card.stop_handoff_modified",
                &[("files", &names.join(", "))],
            )
        });
        let verified_line =
            (!manifest.verified_effects.is_empty()).then(|| {
                let items: Vec<String> = manifest
                    .verified_effects
                    .iter()
                    .map(|item| crate::ports::redact_trace_text(item))
                    .collect();
                self.tf(
                    "card.stop_handoff_verified",
                    &[("items", &items.join(", "))],
                )
            });
        let pending_line = (!manifest.pending_checks.is_empty()).then(|| {
            let items: Vec<String> = manifest
                .pending_checks
                .iter()
                .map(|item| crate::ports::redact_trace_text(item))
                .collect();
            self.tf(
                "card.stop_handoff_pending",
                &[("items", &items.join(", "))],
            )
        });
        let rollback =
            localize_rollback_hint(&manifest.rollback_hint, &|k| self.t(k));

        div()
            .w_full()
            .flex()
            .justify_center()
            .child(
                div()
                    .id("stop-handoff-card")
                    .role(gpui::Role::Status)
                    .aria_label(title.clone())
                    .flex_1()
                    .min_w_0()
                    .max_w(px(crate::STAGE_MAX_W))
                    .mx(self.theme.space(32.))
                    .mb(self.theme.space(6.))
                    .px(self.theme.space(12.))
                    .py(self.theme.space(8.))
                    .rounded(self.theme.radius_card())
                    .border_1()
                    .border_color(self.theme.hairline())
                    .bg(self.theme.soft().opacity(0.55))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.ink())
                            .child(crate::selectable::label(title)),
                    )
                    .when_some(modified_line, |col, text| {
                        col.child(
                            div()
                                .text_xs()
                                .text_color(self.theme.muted())
                                .whitespace_normal()
                                .child(crate::selectable::label(text)),
                        )
                    })
                    .when_some(verified_line, |col, text| {
                        col.child(
                            div()
                                .text_xs()
                                .text_color(self.theme.muted())
                                .whitespace_normal()
                                .child(crate::selectable::label(text)),
                        )
                    })
                    .when_some(pending_line, |col, text| {
                        col.child(
                            div()
                                .text_xs()
                                .text_color(self.theme.muted())
                                .whitespace_normal()
                                .child(crate::selectable::label(text)),
                        )
                    })
                    .when(!rollback.is_empty(), |col| {
                        col.child(
                            div()
                                .text_xs()
                                .text_color(self.theme.muted())
                                .whitespace_normal()
                                .child(crate::selectable::label(rollback)),
                        )
                    }),
            )
            .into_any_element()
    }
}

pub(super) fn localize_rollback_hint(
    raw: &str,
    t: &dyn Fn(&str) -> String,
) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if trimmed.starts_with("card.stop_rollback_") {
        t(trimmed)
    } else {
        crate::ports::redact_trace_text(trimmed)
    }
}

pub fn stop_handoff_has_details(manifest: &StopHandoffManifest) -> bool {
    !manifest.modified_files.is_empty()
        || !manifest.verified_effects.is_empty()
        || !manifest.pending_checks.is_empty()
        || !manifest.rollback_hint.trim().is_empty()
}
