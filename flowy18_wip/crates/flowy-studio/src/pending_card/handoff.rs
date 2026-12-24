//! Honest stop-handoff summary slot and rollback hint localization.

use flowy_agent::StopHandoffManifest;
use flowy_i18n::I18n;
use flowy_ui::prelude::*;
use gpui::{App, FontWeight, IntoElement, Window, div, prelude::*, px};

/// Quiet, honest stop-handoff summary shown when a stopped turn left
/// modified files, verified effects, pending checks, or rollback advice.
#[derive(Clone, Debug, IntoElement)]
pub struct StopHandoffView {
    pub manifest: StopHandoffManifest,
    pub i18n: I18n,
}

impl StopHandoffView {
    #[must_use]
    pub const fn new(manifest: StopHandoffManifest, i18n: I18n) -> Self {
        Self { manifest, i18n }
    }
}

impl RenderOnce for StopHandoffView {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        if !stop_handoff_has_details(&self.manifest) {
            return div().into_any_element();
        }
        let theme = cx.theme();
        let title = self.i18n.t("card.stop_handoff_title");
        let modified_line =
            (!self.manifest.modified_files.is_empty()).then(|| {
                let names: Vec<String> = self
                    .manifest
                    .modified_files
                    .iter()
                    .map(|p| {
                        crate::ports::redact_trace_text(
                            &crate::ports::basename(p),
                        )
                    })
                    .collect();
                self.i18n.tf(
                    "card.stop_handoff_modified",
                    &[("files", &names.join(", "))],
                )
            });
        let verified_line =
            (!self.manifest.verified_effects.is_empty()).then(|| {
                let items: Vec<String> = self
                    .manifest
                    .verified_effects
                    .iter()
                    .map(|item| crate::ports::redact_trace_text(item))
                    .collect();
                self.i18n.tf(
                    "card.stop_handoff_verified",
                    &[("items", &items.join(", "))],
                )
            });
        let pending_line =
            (!self.manifest.pending_checks.is_empty()).then(|| {
                let items: Vec<String> = self
                    .manifest
                    .pending_checks
                    .iter()
                    .map(|item| crate::ports::redact_trace_text(item))
                    .collect();
                self.i18n.tf(
                    "card.stop_handoff_pending",
                    &[("items", &items.join(", "))],
                )
            });
        let rollback =
            localize_rollback_hint(&self.manifest.rollback_hint, &|k| {
                self.i18n.t(k)
            });

        div()
            .w_full()
            .flex()
            .justify_center()
            .child(
                div()
                    .id("stop-handoff-card")
                    .debug_selector(|| "stop-handoff-card".to_owned())
                    .role(gpui::Role::Status)
                    .aria_label(title.clone())
                    .flex_1()
                    .min_w_0()
                    .max_w(px(crate::STAGE_MAX_W))
                    .mx(theme.space(32.))
                    .mb(theme.space(6.))
                    .px(theme.space(12.))
                    .py(theme.space(8.))
                    .rounded(theme.radius_card())
                    .border_1()
                    .border_color(theme.hairline())
                    .bg(theme.soft().opacity(0.55))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_size(theme.caption_size())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.ink())
                            .child(crate::selectable::label(title)),
                    )
                    .when_some(modified_line, |col, text| {
                        col.child(
                            div()
                                .text_size(theme.caption_size())
                                .text_color(theme.muted())
                                .whitespace_normal()
                                .child(crate::selectable::label(text)),
                        )
                    })
                    .when_some(verified_line, |col, text| {
                        col.child(
                            div()
                                .text_size(theme.caption_size())
                                .text_color(theme.muted())
                                .whitespace_normal()
                                .child(crate::selectable::label(text)),
                        )
                    })
                    .when_some(pending_line, |col, text| {
                        col.child(
                            div()
                                .text_size(theme.caption_size())
                                .text_color(theme.muted())
                                .whitespace_normal()
                                .child(crate::selectable::label(text)),
                        )
                    })
                    .when(!rollback.is_empty(), |col| {
                        col.child(
                            div()
                                .text_size(theme.caption_size())
                                .text_color(theme.muted())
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
