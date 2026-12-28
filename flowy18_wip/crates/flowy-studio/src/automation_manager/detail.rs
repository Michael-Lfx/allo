//! Automation detail, delete confirmation, and run-history views.

use flowy_automation::{Automation, AutomationId, Run};
use flowy_ui::{
    self as ui, Clickable as _, ControlVariant, Disableable as _, ResolvedTheme,
};
use gpui::{AnyElement, Context, SharedString, div, prelude::*, px};

use super::{
    AutomationManagerView, AutomationPage, AutomationUiAction, AutomationView,
};
use crate::conversation_automations_popover::{
    access_key, action_text, automation_time, state_key, status_key,
};

impl AutomationManagerView {
    pub(super) fn automation_detail(
        &self,
        item: &Automation,
        page: &AutomationPage,
        theme: ResolvedTheme,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let id = item.id;
        let button = |label, action, variant| {
            self.automation_button(label, label, action, page.busy, variant, cx)
        };
        let scoped = flowy_agent::automation_context_scope_key(item).is_some();
        let pending = item.paused_reason
            == Some(flowy_automation::PausedReason::Unconfirmed);
        let toggle = if item.enabled {
            button(
                "auto.pause",
                AutomationUiAction::Pause(id),
                ControlVariant::Secondary,
            )
        } else {
            button(
                "auto.resume",
                AutomationUiAction::Resume(id),
                ControlVariant::Secondary,
            )
        };
        let edit = item.clone();
        let confirming = self.confirm == Some(id);
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(self.automation_back(AutomationView::List, cx))
            .child(
                div()
                    .text_size(theme.page_title_size())
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(crate::selectable::label(item.title.clone())),
            )
            .child(div().text_color(theme.muted()).child(
                crate::selectable::label(format!(
                    "{} · {} · {}",
                    self.t(state_key(item)),
                    self.trigger_text(&item.trigger),
                    self.t(access_key(item.access))
                )),
            ))
            .child(self.recovery_card(item, page, theme, cx))
            .when_some(page.waiting_since, |body, time| {
                body.child(format!(
                    "{} · {}",
                    self.t("auto.waiting"),
                    automation_time(time)
                ))
            })
            .when_some(
                item.next_run_at_ms.filter(|_| page.waiting_since.is_none()),
                |body, time| {
                    body.child(self.i18n.tf(
                        "auto.next_run",
                        &[("time", &automation_time(time))],
                    ))
                },
            )
            .when(scoped && pending, |body| {
                let location = item
                    .context_scope_json
                    .as_deref()
                    .and_then(|json| {
                        serde_json::from_str::<flowy_agent::TurnScope>(json)
                            .ok()
                    })
                    .and_then(|scope| scope.workspace)
                    .map_or_else(
                        || self.t("dock.home"),
                        |ws| ws.root.display().to_string(),
                    );
                body.child(crate::selectable::label(format!(
                    "{location} · {}",
                    self.t("auto.not_verified")
                )))
            })
            .child(div().child(action_text(&item.action).to_owned()))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .when(scoped && !pending, |row| row.child(toggle))
                    .child(
                        ui::Button::new("auto-edit", self.t("auto.edit"))
                            .disabled(page.busy)
                            .on_click(cx.listener(
                                move |view, _, window, cx| {
                                    view.open_automation_editor(
                                        edit.clone(),
                                        window,
                                        cx,
                                    );
                                },
                            )),
                    )
                    .when(!confirming, |row| {
                        row.child(
                            ui::Button::new(
                                "auto-delete",
                                self.t("auto.delete"),
                            )
                            .variant(ControlVariant::Ghost)
                            .disabled(page.busy)
                            .on_click(cx.listener(
                                move |view, _, _, cx| {
                                    view.confirm = Some(id);
                                    cx.notify();
                                },
                            )),
                        )
                    })
                    .child(button(
                        "auto.open_conversation",
                        if scoped && pending {
                            AutomationUiAction::OpenReview(item.id)
                        } else {
                            AutomationUiAction::OpenConversation(
                                item.conversation_id.clone(),
                            )
                        },
                        ControlVariant::Primary,
                    )),
            )
            .when(confirming, |body| {
                body.child(self.automation_delete_confirm(id, page.busy, cx))
            })
            .when_some(self.editor.as_ref(), |body, editor| {
                body.child(
                    self.automation_edit_form(editor, page.busy, theme, cx),
                )
            })
            .child(
                div()
                    .mt(px(12.))
                    .text_size(theme.section_title_size())
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(crate::selectable::label(self.t("auto.history"))),
            )
            .child(
                self.automation_runs(&page.runs, false, page.busy, theme, cx),
            )
            .into_any_element()
    }

    fn automation_delete_confirm(
        &self,
        id: AutomationId,
        busy: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        div()
            .flex()
            .flex_wrap()
            .gap(px(8.))
            .child(
                div().w_full().child(crate::selectable::label(
                    self.t("auto.delete_confirm"),
                )),
            )
            .child(
                ui::Button::new("auto-delete-cancel", self.t("auto.back"))
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.confirm = None;
                        cx.notify();
                    })),
            )
            .child(
                ui::Button::new("auto-delete-confirm", self.t("auto.delete"))
                    .variant(ControlVariant::Danger)
                    .disabled(busy)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        view.confirm = None;
                        cx.emit(AutomationUiAction::Delete(id));
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    pub(super) fn automation_run_view(
        &self,
        run: &Run,
        page: &AutomationPage,
        theme: ResolvedTheme,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let owner = page
            .automations
            .iter()
            .find(|item| item.id == run.automation_id);
        let title = owner.map(|item| item.title.clone());
        let conversation = owner.map(|item| item.conversation_id.clone());
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                self.automation_back(
                    AutomationView::Detail(run.automation_id),
                    cx,
                ),
            )
            .when_some(title, |body, title| {
                body.child(
                    div()
                        .text_size(theme.page_title_size())
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .child(crate::selectable::label(title)),
                )
            })
            .when_some(owner, |body, task| {
                let stamp = |ms| {
                    run.scheduled_trigger
                        .unwrap_or(task.trigger)
                        .local_time_label(ms)
                        .unwrap_or_else(|| automation_time(ms))
                };
                body.when_some(run.scheduled_at_ms, |body, first| {
                    let range = match run.last_scheduled_at_ms {
                        Some(last) if last != first => format!(
                            "{} – {} (×{})",
                            stamp(first),
                            stamp(last),
                            run.occurrence_count
                        ),
                        _ => stamp(first),
                    };
                    body.child(format!(
                        "{} · {range}",
                        self.t("auto.scheduled")
                    ))
                    .when_some(
                        run.started_at_ms,
                        |body, started| {
                            let delay = started.saturating_sub(first);
                            body.child(format!(
                                "{} · {}",
                                self.t("auto.actual"),
                                stamp(started)
                            ))
                            .when(
                                delay > 60_000,
                                |body| {
                                    // No inference about sleep, login or executor state.
                                    let secs = format!(
                                        "{}.{:03}",
                                        delay / 1_000,
                                        delay % 1_000
                                    );
                                    body.child(format!(
                                        "{} · {} · {}",
                                        self.t("auto.delay"),
                                        self.i18n.tf(
                                            "auto.duration_secs",
                                            &[("secs", &secs)]
                                        ),
                                        self.t("auto.not_on_time"),
                                    ))
                                },
                            )
                        },
                    )
                })
            })
            .when_some(page.previous_run, |body, previous| {
                body.child(self.automation_button(
                    "auto-previous-run",
                    "auto.previous_run",
                    AutomationUiAction::Navigate(AutomationView::Run(previous)),
                    page.busy,
                    ControlVariant::Secondary,
                    cx,
                ))
            })
            .child(self.automation_runs(
                std::slice::from_ref(run),
                true,
                page.busy,
                theme,
                cx,
            ))
            .when_some(conversation, |body, conversation| {
                body.child(div().child(self.automation_button(
                    "auto-open-conversation",
                    if matches!(
                        run.status,
                        flowy_automation::RunStatus::Missed
                            | flowy_automation::RunStatus::Interrupted
                    ) {
                        "auto.review_in_chat"
                    } else {
                        "auto.open_conversation"
                    },
                    AutomationUiAction::OpenConversation(conversation),
                    page.busy,
                    ControlVariant::Primary,
                    cx,
                )))
            })
            .into_any_element()
    }

    fn automation_runs(
        &self,
        runs: &[Run],
        detail: bool,
        busy: bool,
        theme: ResolvedTheme,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .when(runs.is_empty(), |body| {
                body.child(crate::selectable::label(self.t("auto.runs_empty")))
            })
            .children(runs.iter().enumerate().map(|(index, run)| {
                let row = div()
                    .py(px(10.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .min_w_0()
                    .when(!detail || run.scheduled_at_ms.is_none(), |row| {
                        row.child(automation_time(
                            run.scheduled_at_ms
                                .or(run.started_at_ms)
                                .unwrap_or(run.created_at_ms),
                        ))
                    })
                    .child(div().text_color(theme.muted()).child(
                        crate::selectable::label(self.t(
                            if run.status
                                == flowy_automation::RunStatus::Running
                                && run.scheduled_at_ms.is_some()
                                && run.started_at_ms.is_none()
                            {
                                "auto.waiting"
                            } else {
                                status_key(run)
                            },
                        )),
                    ));
                let inner = if detail {
                    let reason = match run.status {
                        flowy_automation::RunStatus::Skipped => {
                            Some(self.t("auto.overlap"))
                        }
                        flowy_automation::RunStatus::Missed => {
                            Some(match run.error.as_deref() {
                                Some("auto.missed_write") => {
                                    self.t("auto.missed_write")
                                }
                                Some("auto.missed_legacy") => {
                                    self.t("auto.missed_legacy")
                                }
                                Some("auto.missed_expired") => {
                                    self.t("auto.missed_expired")
                                }
                                _ => self.t("auto.not_on_time"),
                            })
                        }
                        _ => run.error.clone().filter(|e| e != "partial"),
                    };
                    row.when_some(reason, |row, error| {
                        row.child(crate::selectable::label(error))
                    })
                    .child(self.automation_run_actions(run, busy, cx))
                } else {
                    row.child(div().child(self.automation_button(
                        SharedString::from(format!("auto-run-{}", run.id)),
                        "auto.view_run",
                        AutomationUiAction::Navigate(AutomationView::Run(
                            run.id,
                        )),
                        false,
                        ControlVariant::Secondary,
                        cx,
                    )))
                };
                div()
                    .flex()
                    .flex_col()
                    .when(index > 0, |col| col.child(ui::h_divider()))
                    .child(inner)
            }))
            .into_any_element()
    }

    fn automation_run_actions(
        &self,
        run: &Run,
        busy: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        div()
            .flex()
            .flex_wrap()
            .gap(px(8.))
            .when(!run.status.is_final(), |row| {
                row.child(self.automation_button(
                    "auto-cancel-run",
                    "auto.cancel_run",
                    AutomationUiAction::Cancel(run.id),
                    busy,
                    ControlVariant::Secondary,
                    cx,
                ))
            })
            .into_any_element()
    }
}
