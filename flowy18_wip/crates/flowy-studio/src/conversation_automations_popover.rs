//! Declarative chat top-bar trigger (`⏰ N`) and anchored popover for the
//! open conversation's scheduled automations, plus shared automation display
//! formatting helpers.

use std::sync::Arc;

use flowy_automation::schedule::{CalendarFrequency, TriggerSpec};
use flowy_automation::{Access, Action, Automation, RunStatus};
use flowy_i18n::I18n;
use flowy_ui::prelude::*;
use flowy_ui::{self as ui, ControlVariant};
use gpui::{
    AnyElement, App, ElementId, FontWeight, IntoElement, SharedString, Window,
    div, prelude::*, px,
};

use crate::{AutomationUiAction, ConversationAutomation};

/// Callback invoked when the user clicks the `⏰ N` top-bar trigger.
pub type ConversationAutomationsToggleHandler =
    Arc<dyn Fn(&mut Window, &mut App) + 'static>;

/// Callback invoked when the user activates an automation action button inside
/// [`ConversationAutomationsPopover`].
pub type ConversationAutomationsActionHandler =
    Arc<dyn Fn(AutomationUiAction, &mut Window, &mut App) + 'static>;

/// The `⏰ N` entry in the chat top bar. Renders nothing when `items` is empty
/// (callers in flex rows with gaps should omit it when `items.is_empty()`).
#[derive(IntoElement)]
pub struct ConversationAutomationsTrigger {
    pub items: Vec<ConversationAutomation>,
    pub open: bool,
    pub ui: ui::UiContext,
    pub i18n: I18n,
    pub on_toggle: ConversationAutomationsToggleHandler,
}

impl ConversationAutomationsTrigger {
    #[must_use]
    pub const fn new(
        items: Vec<ConversationAutomation>,
        open: bool,
        ui: ui::UiContext,
        i18n: I18n,
        on_toggle: ConversationAutomationsToggleHandler,
    ) -> Self {
        Self {
            items,
            open,
            ui,
            i18n,
            on_toggle,
        }
    }
}

impl RenderOnce for ConversationAutomationsTrigger {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let count = self.items.len();
        if count == 0 {
            return div().into_any_element();
        }
        let theme = cx.theme();
        let open = self.open;
        let dot_color =
            conversation_automations_indicator_color(&self.items, theme);
        let soft_bg = theme.hover_bg();
        let ink = theme.ink();
        let on_toggle = self.on_toggle;
        ui::anchor_trigger(
            ui::interactive(
                "conversation-automations-trigger",
                self.i18n.t("auto.conv_title"),
                &theme,
            )
            .debug_selector(|| "conversation-automations-trigger".to_owned())
            .h(ui::top_bar_control_height(&theme))
            .px(theme.space(8.))
            .rounded(theme.radius_control())
            .border_1()
            .border_color(if open {
                theme.control_border_hover()
            } else {
                theme.canvas()
            })
            .bg(if open {
                theme.selected_bg()
            } else {
                theme.canvas()
            })
            .flex()
            .items_center()
            .gap(theme.space(5.))
            .font(ui::ui_font())
            .text_size(theme.caption_size())
            .text_color(if open { theme.ink() } else { theme.muted() })
            .cursor_pointer()
            .hover(move |style| style.bg(soft_bg).text_color(ink))
            .on_click(move |_, window, cx| {
                on_toggle(window, cx);
            })
            .child(format!("\u{23f0} {count}"))
            .when_some(dot_color, |row, color| {
                row.child(
                    div()
                        .debug_selector(|| {
                            "conversation-automations-status-dot".to_owned()
                        })
                        .size(px(6.))
                        .flex_none()
                        .rounded_full()
                        .bg(color),
                )
            }),
            "conversation-automations-trigger",
            &self.ui,
        )
        .into_any_element()
    }
}

/// The open conversation's scheduled tasks popover. A run in progress shows
/// only here; its result reaches the conversation once it has ended.
#[derive(IntoElement)]
pub struct ConversationAutomationsPopover {
    pub items: Vec<ConversationAutomation>,
    pub i18n: I18n,
    pub on_action: ConversationAutomationsActionHandler,
}

impl ConversationAutomationsPopover {
    #[must_use]
    pub const fn new(
        items: Vec<ConversationAutomation>,
        i18n: I18n,
        on_action: ConversationAutomationsActionHandler,
    ) -> Self {
        Self {
            items,
            i18n,
            on_action,
        }
    }
}

impl RenderOnce for ConversationAutomationsPopover {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        // Keep cancellation in reach even when another task has a long review.
        let mut items = self.items;
        items.sort_by_key(|item| {
            !item
                .last_run
                .as_ref()
                .is_some_and(|run| run.status == RunStatus::Running)
        });
        let rows: Vec<_> = items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                let automation = &item.automation;
                let id = automation.id;
                let running_run_id = item
                    .last_run
                    .as_ref()
                    .filter(|run| run.status == RunStatus::Running)
                    .map(|run| run.id);
                let running = running_run_id.is_some();
                let status = item
                    .last_run
                    .as_ref()
                    .map(|run| self.i18n.t(status_key(run)));
                let unconfirmed = automation.paused_reason
                    == Some(flowy_automation::PausedReason::Unconfirmed);
                let trial = unconfirmed
                    && matches!(automation.action, Action::AgentTask { .. });
                let (toggle_label, toggle_action) = if unconfirmed {
                    (
                        if trial {
                            self.i18n.t("auto.approve_trial")
                        } else {
                            self.i18n.t("auto.confirm")
                        },
                        AutomationUiAction::Confirm(id,item.review),
                    )
                } else if automation.enabled {
                    (self.i18n.t("auto.pause"), AutomationUiAction::Pause(id))
                } else {
                    (
                        self.i18n.t("auto.resume"),
                        AutomationUiAction::Resume(id),
                    )
                };
                let row = div()
                    .py(px(10.))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(automation.title.clone()),
                            )
                            .when_some(status, |row, text| {
                                row.child(
                                    div()
                                        .text_size(theme.caption_size())
                                        .text_color(if running {
                                            theme.ink()
                                        } else {
                                            theme.muted()
                                        })
                                        .child(crate::selectable::label(text)),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(theme.space(8.))
                            .text_size(theme.caption_size())
                            .text_color(theme.muted())
                            .child(crate::selectable::label(
                                self.i18n.t(state_key(automation)),
                            ))
                            .child(crate::selectable::label(
                                format_automation_trigger_text(
                                    &self.i18n,
                                    &automation.trigger,
                                ),
                            )),
                    )
                    .when_some(automation.next_run_at_ms, |col, time| {
                        col.child(
                            div()
                                .text_size(theme.caption_size())
                                .text_color(theme.muted())
                                .child(crate::selectable::label(self.i18n.tf(
                                    "auto.next_run",
                                    &[("time", &automation_time(time))],
                                ))),
                        )
                    })
                    .when(unconfirmed, |col| {
                        let scope = automation.context_scope_json.as_deref()
                            .and_then(|json| serde_json::from_str::<flowy_agent::TurnScope>(json).ok())
                            .and_then(|scope| scope.workspace)
                            .map_or_else(
                                || self.i18n.t("dock.home"),
                                |workspace| workspace.root.display().to_string(),
                            );
                        let col = col.child(
                            div().text_size(theme.caption_size()).whitespace_normal().child(scope),
                        ).when(trial && automation.access == Access::Write, |col| {
                            col.child(
                                div()
                                    .text_color(theme.danger())
                                    .text_size(theme.caption_size())
                                    .whitespace_normal()
                                    .child(self.i18n.t("auto.trial_write")),
                            )
                        });
                        col.child(
                            div().text_size(theme.caption_size()).text_color(theme.ink()).child(
                                crate::selectable::label(
                                    if automation.access == Access::Read {
                                        format!("{}  {} → {}", self.i18n.t("auto.review_conditions"), self.i18n.t("auto.details"), self.i18n.t("auto.recovery_enable"))
                                    } else {
                                        self.i18n.t("auto.review_conditions")
                                    },
                                ),
                            ),
                        )
                        .child(
                            div()
                                .p(px(8.))
                                .rounded(theme.radius_control())
                                .bg(theme.soft())
                                .text_size(theme.caption_size())
                                .whitespace_normal()
                                .child(
                                    action_text(&automation.action).to_owned(),
                                ),
                        )
                        .child(
                            div()
                                .text_size(theme.caption_size())
                                .text_color(theme.muted())
                                .child(crate::selectable::label(
                                    self.i18n.t(access_key(automation.access)),
                                )),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(popover_action_button(
                                SharedString::from(format!(
                                    "conversation-automation-toggle-{id}"
                                )),
                                toggle_label,
                                toggle_action,
                                unconfirmed && (running || item.review.is_none()),
                                ControlVariant::Secondary,
                                &self.on_action,
                            ))
                            .when(unconfirmed, |row| {
                                row.when(!running, |row| {
                                    row.child(popover_action_button(
                                        SharedString::from(format!("dismiss-review-{id}")),
                                        self.i18n.t("more.cancel"),
                                        AutomationUiAction::DismissReview(id),
                                        false,
                                        ControlVariant::Secondary,
                                        &self.on_action,
                                    ))
                                })
                                .child(popover_action_button(
                                    SharedString::from(format!("startup-settings-{id}")),
                                    self.i18n.t("settings.general"),
                                    AutomationUiAction::StartupSettings,
                                    false,
                                    ControlVariant::Secondary,
                                    &self.on_action,
                                ))
                            })
                            .when(automation.enabled, |row| row.child(popover_action_button(
                                SharedString::from(format!(
                                    "conversation-automation-run-{id}"
                                )),
                                self.i18n.t("auto.run_now"),
                                AutomationUiAction::RunNow(id),
                                running,
                                ControlVariant::Secondary,
                                &self.on_action,
                            )))
                            .when_some(running_run_id, |row, run_id| {
                                row.child(
                                    div()
                                        .debug_selector(|| {
                                            "conversation-automation-cancel"
                                                .to_owned()
                                        })
                                        .child(popover_action_button(
                                            SharedString::from(format!(
                                                "conversation-automation-cancel-{run_id}"
                                            )),
                                            self.i18n.t("auto.cancel_run"),
                                            AutomationUiAction::Cancel(run_id),
                                            false,
                                            ControlVariant::Secondary,
                                            &self.on_action,
                                        )),
                                )
                            }),
                    );
                div()
                    .id(SharedString::from(format!(
                        "conversation-automation-row-{id}"
                    )))
                    .debug_selector(move || {
                        format!("conversation-automation-row-{index}")
                    })
                    .flex()
                    .flex_col()
                    .when(index > 0, |col| col.child(ui::h_divider()))
                    .child(row)
            })
            .collect();
        div()
            .id("conversation-automations-popover")
            .debug_selector(|| "conversation-automations-popover".to_owned())
            .occlude()
            .w(px(360.))
            .p(theme.space(16.))
            .rounded(theme.radius_card())
            .bg(theme.card())
            .border_1()
            .border_color(theme.modal_border())
            .shadow_md()
            .flex()
            .flex_col()
            .child(
                div()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .pb(px(4.))
                    .child(crate::selectable::label(
                        self.i18n.t("auto.conv_title"),
                    )),
            )
            .child(
                ui::scroll_area("conversation-automations-scroll", &theme)
                    .a11y_label(self.i18n.t("a11y.scroll_automation_manager"))
                    .debug_selector(|| {
                        "conversation-automations-scroll".to_owned()
                    })
                    .w_full()
                    .max_h_viewport(px(420.))
                    .scrollbar_inset(px(6.))
                    .viewport_style(|s| s.flex().flex_col())
                    .children(rows),
            )
    }
}

fn popover_action_button(
    id: impl Into<ElementId>,
    label: String,
    action: AutomationUiAction,
    busy: bool,
    variant: ControlVariant,
    on_action: &ConversationAutomationsActionHandler,
) -> AnyElement {
    let on_action = Arc::clone(on_action);
    ui::Button::new(id, label)
        .variant(variant)
        .disabled(busy)
        .on_click(move |_, window, cx| {
            on_action(action.clone(), window, cx);
        })
        .into_any_element()
}

fn conversation_automations_indicator_color(
    items: &[ConversationAutomation],
    theme: ui::ResolvedTheme,
) -> Option<gpui::Rgba> {
    if items.iter().any(|item| {
        item.last_run
            .as_ref()
            .is_some_and(|run| run.status == RunStatus::Running)
    }) {
        return Some(theme.status_active());
    }
    if items.iter().any(|item| {
        item.automation.paused_reason
            == Some(flowy_automation::PausedReason::Unconfirmed)
    }) {
        return Some(theme.status_attention());
    }
    if items.iter().any(|item| {
        item.last_run.as_ref().is_some_and(|run| {
            matches!(run.status, RunStatus::Failed | RunStatus::Interrupted)
        })
    }) {
        return Some(theme.danger());
    }
    None
}

/// Formats an automation trigger schedule (`Once` / `Daily` / `Weekly`) for
/// display in both the conversation popover and the Automation Manager page.
pub fn format_automation_trigger_text(
    i18n: &I18n,
    trigger: &TriggerSpec,
) -> String {
    match trigger {
        TriggerSpec::Once { scheduled_at_ms } => {
            automation_time(*scheduled_at_ms)
        }
        TriggerSpec::Calendar(rule) => {
            let time = format!(
                "{} {}",
                rule.local_time.format("%H:%M"),
                rule.time_zone
            );
            match rule.frequency {
                CalendarFrequency::Daily => {
                    i18n.tf("auto.daily", &[("time", &time)])
                }
                CalendarFrequency::Weekly { weekday } => {
                    let day = i18n.t(weekday_key(weekday));
                    i18n.tf(
                        "auto.weekly",
                        &[("day", day.as_str()), ("time", &time)],
                    )
                }
            }
        }
    }
}

pub fn action_text(action: &Action) -> &str {
    match action {
        Action::AgentTask { prompt } => prompt,
        Action::Reminder { text } => text,
    }
}

pub fn state_key(item: &Automation) -> &'static str {
    if flowy_agent::automation_context_scope_key(item).is_none() {
        "auto.recreate"
    } else if item.paused_reason
        == Some(flowy_automation::PausedReason::Unconfirmed)
    {
        "auto.pending_review"
    } else if item.enabled {
        "auto.state_enabled"
    } else {
        "auto.state_paused"
    }
}

pub const fn access_key(access: Access) -> &'static str {
    match access {
        Access::Read => "auto.access_read",
        Access::Write => "auto.access_write",
    }
}

pub fn status_key(run: &flowy_automation::Run) -> &'static str {
    match run.status {
        RunStatus::Failed if run.error.as_deref() == Some("partial") => {
            "chat.status_partial"
        }
        RunStatus::Running => "auto.running",
        RunStatus::Succeeded => "auto.succeeded",
        RunStatus::Failed => "auto.failed",
        RunStatus::Interrupted => "auto.interrupted",
        RunStatus::Cancelled => "auto.cancelled",
        RunStatus::Skipped => "auto.skipped",
        RunStatus::Missed => "auto.missed",
    }
}

const fn weekday_key(weekday: chrono::Weekday) -> &'static str {
    match weekday {
        chrono::Weekday::Mon => "auto.weekday_mon",
        chrono::Weekday::Tue => "auto.weekday_tue",
        chrono::Weekday::Wed => "auto.weekday_wed",
        chrono::Weekday::Thu => "auto.weekday_thu",
        chrono::Weekday::Fri => "auto.weekday_fri",
        chrono::Weekday::Sat => "auto.weekday_sat",
        chrono::Weekday::Sun => "auto.weekday_sun",
    }
}

pub fn automation_time(timestamp_ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(timestamp_ms).map_or_default(
        |time| {
            time.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M %Z")
                .to_string()
        },
    )
}
