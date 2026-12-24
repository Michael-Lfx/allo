//! Write-before-execution scope confirmation card (`RenderOnce`).
//!
//! Displays the pinned workspace root directory, reversibility action tier
//! badge, target file inventory, and explicit Confirm / Cancel buttons above
//! the composer. Pure presentation over [`ScopeConfirmProjection`] — owns no
//! `Entity` state and never touches kernel storage directly.

use std::rc::Rc;

use flowy_i18n::I18n;
use flowy_studio_ports::{ScopeConfirmProjection, ScopeReversibilityBadge};
use flowy_ui as theme;
use flowy_ui::prelude::*;
use gpui::{
    App, FontWeight, IntoElement, RenderOnce, Window, div, prelude::*, px,
};

use super::{pending_card_shell_with_header, stable_card_hash};

const MAX_VISIBLE_TARGETS: usize = 6;

/// Callback fired when the user clicks Confirm or Cancel on [`ScopeConfirmCard`].
pub type ScopeConfirmCallback =
    Rc<dyn Fn(&str, &str, &mut Window, &mut App) + 'static>;

/// Pure `RenderOnce` card presenting a pending write-scope confirmation ticket.
#[derive(IntoElement)]
#[must_use]
pub struct ScopeConfirmCard {
    projection: ScopeConfirmProjection,
    i18n: I18n,
    disabled: bool,
    focused: bool,
    source_label: Option<String>,
    on_confirm: Option<ScopeConfirmCallback>,
    on_cancel: Option<ScopeConfirmCallback>,
    theme_override: Option<theme::ResolvedTheme>,
}

impl ScopeConfirmCard {
    pub const fn new(projection: ScopeConfirmProjection, i18n: I18n) -> Self {
        Self {
            projection,
            i18n,
            disabled: false,
            focused: false,
            source_label: None,
            on_confirm: None,
            on_cancel: None,
            theme_override: None,
        }
    }

    pub const fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub const fn focused(mut self, focused: bool) -> Self {
        self.focused = focused;
        self
    }

    pub fn source_label(mut self, label: impl Into<String>) -> Self {
        let label = label.into();
        if !label.trim().is_empty() {
            self.source_label = Some(label);
        }
        self
    }

    pub fn on_confirm(mut self, handler: ScopeConfirmCallback) -> Self {
        self.on_confirm = Some(handler);
        self
    }

    pub fn on_cancel(mut self, handler: ScopeConfirmCallback) -> Self {
        self.on_cancel = Some(handler);
        self
    }

    pub const fn theme(mut self, theme: theme::ResolvedTheme) -> Self {
        self.theme_override = Some(theme);
        self
    }
}

impl std::fmt::Debug for ScopeConfirmCard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScopeConfirmCard")
            .field("projection", &self.projection)
            .field("disabled", &self.disabled)
            .field("has_on_confirm", &self.on_confirm.is_some())
            .field("has_on_cancel", &self.on_cancel.is_some())
            .finish_non_exhaustive()
    }
}

const fn tier_pill_tone(badge: ScopeReversibilityBadge) -> theme::PillTone {
    match badge {
        ScopeReversibilityBadge::ReadOnly => theme::PillTone::Neutral,
        ScopeReversibilityBadge::ManagedWrite => theme::PillTone::Active,
        ScopeReversibilityBadge::ReversibleLocalWrite => {
            theme::PillTone::Warning
        }
        ScopeReversibilityBadge::IrreversibleLocal
        | ScopeReversibilityBadge::ExternalSideEffect => {
            theme::PillTone::Danger
        }
    }
}

impl RenderOnce for ScopeConfirmCard {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = self.theme_override.unwrap_or_else(|| cx.theme());
        let hash = stable_card_hash(&[
            &self.projection.ticket_id,
            &self.projection.task_id,
        ]);
        let tier_label = self.i18n.t(self.projection.reversibility.label_key());
        let tier_pill = theme::StatusPill::new(tier_label)
            .tone(tier_pill_tone(self.projection.reversibility))
            .compact()
            .debug_selector("scope-confirm-tier-pill")
            .theme(theme);

        let root_label = self.i18n.t("card.scope_confirm_root");
        let root_dir = self.projection.root_dir.clone();
        let summary =
            crate::ports::redact_trace_text(self.projection.summary.trim());
        let target_count = self.projection.target_count();
        let targets_heading = self.i18n.tf(
            "card.scope_confirm_targets",
            &[("count", &target_count.to_string())],
        );

        let visible_targets = self
            .projection
            .targets
            .iter()
            .take(MAX_VISIBLE_TARGETS)
            .cloned()
            .collect::<Vec<_>>();
        let overflow_count = target_count.saturating_sub(MAX_VISIBLE_TARGETS);

        let disabled = self.disabled;
        let cancel_ticket = self.projection.ticket_id.clone();
        let cancel_task = self.projection.task_id.clone();
        let cancel_cb = self.on_cancel;
        let confirm_ticket = self.projection.ticket_id;
        let confirm_task = self.projection.task_id;
        let confirm_cb = self.on_confirm;

        let cancel_btn = theme::Button::new(
            ("scope-confirm-cancel-btn", hash),
            self.i18n.t("card.scope_confirm_cancel"),
        )
        .variant(theme::ControlVariant::Secondary)
        .size(theme::ControlSize::Small)
        .min_width(px(72.))
        .disabled(disabled)
        .on_click(move |_, window, cx| {
            if disabled {
                return;
            }
            if let Some(cb) = &cancel_cb {
                cb(&cancel_ticket, &cancel_task, window, cx);
            }
        });

        let confirm_btn = theme::Button::new(
            ("scope-confirm-approve-btn", hash),
            self.i18n.t("card.scope_confirm_approve"),
        )
        .variant(theme::ControlVariant::Primary)
        .size(theme::ControlSize::Small)
        .min_width(px(88.))
        .disabled(disabled)
        .on_click(move |_, window, cx| {
            if disabled {
                return;
            }
            if let Some(cb) = &confirm_cb {
                cb(&confirm_ticket, &confirm_task, window, cx);
            }
        });

        let title = self.i18n.t("card.scope_confirm_title");
        let icon = theme::icons::shield_check()
            .size(px(14.))
            .text_color(if self.projection.reversibility.is_high_risk() {
                theme.danger()
            } else {
                theme.accent()
            })
            .into_any_element();
        let trailing = match self.source_label {
            Some(tag) => h_flex()
                .items_center()
                .gap(theme.space(6.))
                .child(
                    div()
                        .px(px(6.))
                        .py(px(1.))
                        .rounded(theme.radius_control())
                        .bg(theme.soft())
                        .text_size(theme.caption_size())
                        .text_color(theme.muted())
                        .child(crate::selectable::label(tag)),
                )
                .child(tier_pill)
                .into_any_element(),
            None => tier_pill.into_any_element(),
        };
        let mut card = pending_card_shell_with_header(
            theme,
            ("scope-confirm-card", hash),
            "chat-scope-confirm-card",
            icon,
            title,
            None,
            Some(trailing),
            self.focused,
        )
        .max_w(px(crate::STAGE_MAX_W));

        if !summary.is_empty() {
            card = card.child(
                div()
                    .text_size(theme.caption_size())
                    .text_color(theme.ink())
                    .whitespace_normal()
                    .child(crate::selectable::label(summary)),
            );
        }

        card = card.child(
            div()
                .w_full()
                .px(theme.space(10.))
                .py(theme.space(6.))
                .rounded(theme.radius_control())
                .bg(theme.soft())
                .flex()
                .items_center()
                .gap(theme.space(6.))
                .child(
                    theme::icons::folder()
                        .size(px(14.))
                        .text_color(theme.muted()),
                )
                .child(
                    div()
                        .flex_none()
                        .text_size(theme.caption_size())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.muted())
                        .child(crate::selectable::label(root_label)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(theme.caption_size())
                        .text_color(theme.ink())
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .child(crate::selectable::label(root_dir)),
                ),
        );

        let scope_hint = if self.projection.is_frozen_inventory {
            self.i18n.t("card.scope_confirm_frozen_hint")
        } else {
            self.i18n.t("card.scope_confirm_folder_hint")
        };
        card = card.child(
            div()
                .text_size(theme.caption_size())
                .text_color(theme.muted())
                .child(crate::selectable::label(scope_hint)),
        );

        if !visible_targets.is_empty() {
            let mut list = v_flex().w_full().gap(px(4.)).child(
                div()
                    .text_size(theme.caption_size())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.muted())
                    .child(crate::selectable::label(targets_heading)),
            );
            for target in visible_targets {
                list = list.child(
                    h_flex()
                        .w_full()
                        .min_w_0()
                        .items_center()
                        .gap(theme.space(6.))
                        .px(theme.space(8.))
                        .py(px(3.))
                        .rounded(theme.radius_control())
                        .border_1()
                        .border_color(theme.hairline())
                        .child(
                            theme::icons::file_text()
                                .size(px(12.))
                                .text_color(theme.muted()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(theme.caption_size())
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.ink())
                                .child(crate::selectable::label(
                                    target.display_name,
                                )),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_size(theme.caption_size())
                                .text_color(theme.muted())
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .child(crate::selectable::label(
                                    target.relative_path,
                                )),
                        ),
                );
            }
            if overflow_count > 0 {
                let more_label = self.i18n.tf(
                    "card.scope_confirm_more_targets",
                    &[("count", &overflow_count.to_string())],
                );
                list = list.child(
                    div()
                        .text_size(theme.caption_size())
                        .text_color(theme.muted())
                        .child(crate::selectable::label(more_label)),
                );
            }
            card = card.child(list);
        }

        card.child(theme::h_divider()).child(
            h_flex()
                .w_full()
                .items_center()
                .justify_end()
                .gap(theme.space(8.))
                .child(crate::library::test_control(
                    "scope-confirm-cancel",
                    cancel_btn,
                ))
                .child(crate::library::test_control(
                    "scope-confirm-approve",
                    confirm_btn,
                )),
        )
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;
    use std::sync::{Arc, Mutex};

    use flowy_i18n::{I18n, Locale};
    use flowy_studio_ports::{
        ScopeConfirmProjection, ScopeConfirmTarget, ScopeReversibilityBadge,
    };
    use flowy_ui::{GlobalTheme, ThemeMode, ThemeOptions, UiContext};
    use gpui::{Context, Render, TestAppContext, Window, div, prelude::*, px};

    use super::ScopeConfirmCard;

    fn sample_projection(
        tier: ScopeReversibilityBadge,
    ) -> ScopeConfirmProjection {
        ScopeConfirmProjection::new(
            "ticket-99",
            "task-99",
            r"D:\Workspace\Q3",
            "Update Q3 workbook and summary",
            tier,
            vec![
                ScopeConfirmTarget::new("reports/q3.xlsx", Some(8192), true),
                ScopeConfirmTarget::new("reports/summary.docx", None, false),
            ],
            true,
        )
    }

    type RecordedScopeEvent = (&'static str, String, String);

    #[gpui::test]
    fn scope_confirm_card_renders_light_dark_and_dispatches_callbacks(
        cx: &mut TestAppContext,
    ) {
        let events: Arc<Mutex<Vec<RecordedScopeEvent>>> =
            Arc::new(Mutex::new(Vec::new()));

        struct CardHost {
            projection: ScopeConfirmProjection,
            i18n: I18n,
            disabled: bool,
            events: Arc<Mutex<Vec<RecordedScopeEvent>>>,
        }

        impl Render for CardHost {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<'_, Self>,
            ) -> impl IntoElement {
                let on_confirm_log = Arc::clone(&self.events);
                let on_cancel_log = Arc::clone(&self.events);
                div().w(px(640.)).p_4().child(
                    ScopeConfirmCard::new(
                        self.projection.clone(),
                        self.i18n.clone(),
                    )
                    .disabled(self.disabled)
                    .on_confirm(Rc::new(move |ticket, task, _, _| {
                        on_confirm_log.lock().expect("lock").push((
                            "confirm",
                            ticket.to_owned(),
                            task.to_owned(),
                        ));
                    }))
                    .on_cancel(Rc::new(
                        move |ticket, task, _, _| {
                            on_cancel_log.lock().expect("lock").push((
                                "cancel",
                                ticket.to_owned(),
                                task.to_owned(),
                            ));
                        },
                    )),
                )
            }
        }

        // Light theme + zh-CN
        let (view, vcx) = cx.add_window_view(|_, cx| {
            let _ui = UiContext::new(ThemeOptions::default(), false, cx);
            CardHost {
                projection: sample_projection(
                    ScopeReversibilityBadge::ReversibleLocalWrite,
                ),
                i18n: I18n::embedded("Flowy"),
                disabled: false,
                events: Arc::clone(&events),
            }
        });
        vcx.update(|window, cx| window.draw(cx).clear(cx));

        assert!(vcx.debug_bounds("chat-scope-confirm-card").is_some());
        assert!(vcx.debug_bounds("scope-confirm-tier-pill").is_some());
        let approve = vcx
            .debug_bounds("scope-confirm-approve")
            .expect("confirm button painted");
        let cancel = vcx
            .debug_bounds("scope-confirm-cancel")
            .expect("cancel button painted");

        vcx.simulate_click(approve.center(), gpui::Modifiers::none());
        vcx.simulate_click(cancel.center(), gpui::Modifiers::none());
        vcx.run_until_parked();

        assert_eq!(
            events.lock().expect("lock").as_slice(),
            &[
                ("confirm", "ticket-99".to_owned(), "task-99".to_owned()),
                ("cancel", "ticket-99".to_owned(), "task-99".to_owned()),
            ]
        );

        // Dark theme + en + high-risk tier + disabled guard
        events.lock().expect("lock").clear();
        vcx.update(|window, cx| {
            let dark = flowy_ui::ResolvedTheme::resolve(
                ThemeOptions {
                    mode: ThemeMode::Dark,
                    ..ThemeOptions::default()
                },
                true,
            );
            GlobalTheme::set_static(dark, cx);
            view.update(cx, |host, cx| {
                host.projection = sample_projection(
                    ScopeReversibilityBadge::IrreversibleLocal,
                );
                let mut en = I18n::embedded("Flowy");
                en.set_locale(Locale::En);
                host.i18n = en;
                host.disabled = true;
                cx.notify();
            });
            window.draw(cx).clear(cx);
        });
        let approve_disabled = vcx
            .debug_bounds("scope-confirm-approve")
            .expect("disabled confirm painted");
        vcx.simulate_click(approve_disabled.center(), gpui::Modifiers::none());
        vcx.run_until_parked();
        assert!(
            events.lock().expect("lock").is_empty(),
            "disabled card must ignore clicks"
        );
    }
}
