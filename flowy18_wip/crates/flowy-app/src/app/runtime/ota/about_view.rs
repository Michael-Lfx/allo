//! Pure `RenderOnce` Settings About / OTA update status view.

use std::fmt;
use std::sync::Arc;

use flowy_ui as theme;
use flowy_ui::prelude::*;
use gpui::{App, IntoElement, RenderOnce, Window, div, prelude::*};

use super::UpdateStatus;
use super::stage2::grouped;
use crate::i18n::I18n;

/// Action emitted when the user activates an OTA button in [`AboutSettingsView`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::app) enum AboutSettingsAction {
    CheckNow,
    Download,
    Install,
}

/// Callback invoked when an OTA button in [`AboutSettingsView`] is clicked.
pub(in crate::app) type AboutSettingsActionHandler =
    Arc<dyn Fn(AboutSettingsAction, &mut Window, &mut App) + 'static>;

/// Pure declarative Settings About page body displaying version, update status,
/// error detail, release notes, and OTA controls.
#[derive(IntoElement)]
pub(in crate::app) struct AboutSettingsView {
    pub(in crate::app) status: UpdateStatus,
    pub(in crate::app) error_detail: Option<String>,
    pub(in crate::app) theme: theme::ResolvedTheme,
    pub(in crate::app) i18n: I18n,
    pub(in crate::app) on_action: AboutSettingsActionHandler,
}

impl fmt::Debug for AboutSettingsView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AboutSettingsView")
            .field("status", &self.status)
            .field("error_detail", &self.error_detail)
            .field("theme", &self.theme)
            .field("locale", &self.i18n.locale())
            .finish_non_exhaustive()
    }
}

impl AboutSettingsView {
    fn update_status_text(&self) -> String {
        match &self.status {
            UpdateStatus::Idle => self.i18n.t("ota.idle"),
            UpdateStatus::Checking => self.i18n.t("ota.checking"),
            UpdateStatus::UpToDate => self.i18n.t("ota.up_to_date"),
            UpdateStatus::Available { version, .. } => {
                self.i18n.tf("ota.available", &[("version", version)])
            }
            UpdateStatus::Downloading {
                version,
                received,
                total,
            } => {
                let progress = match total {
                    Some(total) if *total > 0 => {
                        format!("{} / {}", grouped(*received), grouped(*total))
                    }
                    _ => grouped(*received),
                };
                self.i18n.tf(
                    "ota.downloading",
                    &[("version", version), ("progress", &progress)],
                )
            }
            UpdateStatus::Ready { version } => {
                self.i18n.tf("ota.ready", &[("version", version)])
            }
            UpdateStatus::Installing => self.i18n.t("ota.installing"),
            UpdateStatus::Failed { key } => self.i18n.t(key),
        }
    }

    fn update_actions(&self) -> impl IntoElement + use<> {
        let can_check = matches!(
            self.status,
            UpdateStatus::Idle
                | UpdateStatus::UpToDate
                | UpdateStatus::Failed { .. }
                | UpdateStatus::Available { .. }
                | UpdateStatus::Ready { .. }
        );
        let check_is_primary = matches!(
            self.status,
            UpdateStatus::Idle
                | UpdateStatus::Checking
                | UpdateStatus::UpToDate
                | UpdateStatus::Failed { .. }
        );
        let checking = matches!(self.status, UpdateStatus::Checking);
        let on_check = Arc::clone(&self.on_action);
        let mut row = div().flex().gap_2().flex_wrap().child(
            theme::Button::new("ota-check", self.i18n.t("ota.check"))
                .variant(if check_is_primary {
                    theme::ControlVariant::Primary
                } else {
                    theme::ControlVariant::Secondary
                })
                .disabled(!can_check && !checking)
                .loading(checking)
                .on_click(move |_event, window, cx| {
                    on_check(AboutSettingsAction::CheckNow, window, cx);
                }),
        );
        if matches!(self.status, UpdateStatus::Available { .. }) {
            let on_download = Arc::clone(&self.on_action);
            row = row.child(
                theme::Button::new("ota-download", self.i18n.t("ota.download"))
                    .primary()
                    .on_click(move |_event, window, cx| {
                        on_download(AboutSettingsAction::Download, window, cx);
                    }),
            );
        }
        if matches!(self.status, UpdateStatus::Ready { .. }) {
            let on_install = Arc::clone(&self.on_action);
            row = row.child(
                theme::Button::new("ota-install", self.i18n.t("ota.install"))
                    .primary()
                    .on_click(move |_event, window, cx| {
                        on_install(AboutSettingsAction::Install, window, cx);
                    }),
            );
        }
        row
    }
}

impl RenderOnce for AboutSettingsView {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let version = env!("CARGO_PKG_VERSION");
        let helper_size = self.theme.helper_size();
        let actions = self.update_actions();
        let description = self.update_status_text();
        let mut column = div().w_full().flex().flex_col().gap_3().child(
            theme::SettingSection::new("").child(
                theme::SettingRow::new(
                    self.i18n.tf("ota.current", &[("version", version)]),
                    actions,
                )
                .description(description),
            ),
        );
        if let Some(detail) = self.error_detail {
            column = column.child(
                div()
                    .font(theme::ui_font())
                    .text_size(helper_size)
                    .line_height(helper_size * 1.5)
                    .text_color(self.theme.muted())
                    .whitespace_normal()
                    .child(theme::selectable::label(detail)),
            );
        }
        if let UpdateStatus::Available {
            notes: Some(notes), ..
        } = self.status
        {
            column = column.child(
                div()
                    .font(theme::ui_font())
                    .text_size(self.theme.body_size())
                    .line_height(self.theme.multiline_line_height())
                    .text_color(self.theme.muted())
                    .whitespace_normal()
                    .child(theme::selectable::label(notes)),
            );
        }
        column
    }
}
