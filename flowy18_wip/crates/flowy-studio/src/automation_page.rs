//! Automation manager: list, detail with run history, and a single run.

use crate::conversation_automations_popover::{
    access_key, action_text, automation_time, format_automation_trigger_text,
    state_key, status_key,
};
use crate::{StudioEvent, StudioPanel};
use flowy_automation::schedule::TriggerSpec;
use flowy_automation::{
    Access, Action, Automation, AutomationId, AutomationInput, Run, RunId,
};
use flowy_ui::prelude::*;
use flowy_ui::{self as ui, ControlVariant};
use gpui::prelude::*;
use gpui::{AnyElement, Context, Entity, Window, div, px};
use gpui_kit::base::input::{InputState, TextareaState};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AutomationView {
    #[default]
    List,
    Detail(AutomationId),
    Run(RunId),
}

#[derive(Clone, Debug)]
pub enum AutomationUiAction {
    Navigate(AutomationView),
    /// Edits an automation. Only the agent creates them, in a conversation.
    Save(AutomationId, AutomationInput),
    Pause(AutomationId),
    Resume(AutomationId),
    Delete(AutomationId),
    Cancel(RunId),
    /// Opens the conversation that owns the automation and its results.
    OpenConversation(String),
    /// Starts a test run now without changing the schedule.
    RunNow(AutomationId),
    /// Retries a confirmed automation once now from a failed/interrupted result
    /// card without touching its schedule or auto-confirming unreviewed edits.
    Retry(AutomationId),
    /// The user has reviewed the prompt and access and allows the task to run.
    Confirm(AutomationId),
}

/// One automation as the conversation's task list shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConversationAutomation {
    pub automation: Automation,
    /// Most recent run. A `Running` status means the task is running now,
    /// and its result is only written to the conversation once it ends.
    pub last_run: Option<Run>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AutomationPage {
    pub view: AutomationView,
    pub automations: Vec<Automation>,
    /// History of the automation in `Detail`, or the single run in `Run`.
    pub runs: Vec<Run>,
    pub busy: bool,
    pub loading: bool,
    pub error: Option<&'static str>,
    pub feedback: Option<&'static str>,
}

pub struct DefinitionEditor {
    original: Automation,
    title: Entity<InputState>,
    text: Entity<TextareaState>,
    access: Access,
}

impl StudioPanel {
    pub fn set_automation_page(
        &mut self,
        page: Option<AutomationPage>,
        cx: &mut Context<'_, Self>,
    ) {
        if page == self.automation_page {
            return;
        }
        if page.as_ref().map(|page| page.view)
            != self.automation_page.as_ref().map(|page| page.view)
        {
            self.automation_editor = None;
            self.automation_confirm = None;
        }
        self.automation_page = page;
        cx.notify();
    }

    pub fn close_automation_editor(&mut self, cx: &mut Context<'_, Self>) {
        if self.automation_editor.take().is_some() {
            cx.notify();
        }
    }

    fn automation_button(
        &self,
        id: impl Into<gpui::ElementId>,
        label: &'static str,
        action: AutomationUiAction,
        busy: bool,
        variant: ControlVariant,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        ui::Button::new(id, self.t(label))
            .variant(variant)
            .disabled(busy)
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(StudioEvent::Automation(Box::new(action.clone())));
            }))
            .into_any_element()
    }

    fn automation_back(
        &self,
        view: AutomationView,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        div()
            .child(self.automation_button(
                "auto-back",
                "auto.back",
                AutomationUiAction::Navigate(view),
                false,
                ControlVariant::Secondary,
                cx,
            ))
            .into_any_element()
    }

    pub(crate) fn automation_page_view(
        &self,
        page: &AutomationPage,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let unavailable = || {
            div()
                .child(crate::selectable::label(self.t("auto.unavailable")))
                .into_any_element()
        };
        let content = if page.loading {
            div()
                .child(crate::selectable::label(self.t("library.loading")))
                .into_any_element()
        } else {
            match page.view {
                AutomationView::List => self.automation_list(page, cx),
                AutomationView::Detail(id) => page
                    .automations
                    .iter()
                    .find(|item| item.id == id)
                    .map_or_else(unavailable, |item| {
                        self.automation_detail(item, page, cx)
                    }),
                AutomationView::Run(_) => {
                    page.runs.first().map_or_else(unavailable, |run| {
                        self.automation_run_view(run, page, cx)
                    })
                }
            }
        };
        div()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(self.automation_top_bar(cx))
            .children(self.render_notice_banner())
            .child(
                ui::scroll_area("automation-manager-scroll", &self.theme)
                    .a11y_label(self.t("a11y.scroll_automation_manager"))
                    .debug_selector(|| "automation-manager-scroll".to_owned())
                    .flex_1()
                    .min_h_0()
                    .viewport_style({
                        let pad_x = self.theme.space(24.);
                        move |s| s.px(pad_x)
                    })
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .max_w(px(760.))
                            .mx_auto()
                            .py(self.theme.space(24.))
                            .flex()
                            .flex_col()
                            .gap(px(16.))
                            .when_some(page.error, |body, key| {
                                body.child(
                                    div().text_color(self.theme.ink()).child(
                                        crate::selectable::label(self.t(key)),
                                    ),
                                )
                            })
                            .when_some(page.feedback, |body, key| {
                                body.child(crate::selectable::label(
                                    self.t(key),
                                ))
                            })
                            .child(content),
                    ),
            )
            .into_any_element()
    }

    fn automation_list(
        &self,
        page: &AutomationPage,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        // Grouped by the conversation that owns them, in first-seen order.
        let sessions = self.agent.list_sessions();
        let mut groups: Vec<(String, Vec<&Automation>)> = Vec::new();
        for item in &page.automations {
            match groups
                .iter_mut()
                .find(|(conversation, _)| *conversation == item.conversation_id)
            {
                Some((_, items)) => items.push(item),
                None => groups.push((item.conversation_id.clone(), vec![item])),
            }
        }
        div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .when(
                page.automations.is_empty() && page.error.is_none(),
                |body| body.child(crate::selectable::label(self.t("auto.definitions_empty"))),
            )
            .children(groups.into_iter().map(|(conversation, items)| {
                let title = sessions
                    .iter()
                    .find(|session| session.id == conversation)
                    .map(|session| {
                        crate::ports::redact_trace_text(&session.title)
                    })
                    .filter(|title| !title.trim().is_empty())
                    .unwrap_or_else(|| self.t("dock.new_task"));
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .pb(px(4.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                    .child(crate::selectable::label(title)),
                            )
                            .child(self.automation_button(
                                gpui::SharedString::from(format!(
                                    "auto-group-open-{conversation}"
                                )),
                                "auto.open_conversation",
                                AutomationUiAction::OpenConversation(
                                    conversation,
                                ),
                                false,
                                ControlVariant::Secondary,
                                cx,
                            )),
                    )
                    .children(items.into_iter().enumerate().map(
                        |(index, item)| {
                            div()
                                .flex()
                                .flex_col()
                                .when(index > 0, |col| {
                                    col.child(ui::h_divider())
                                })
                                .child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .gap(px(8.))
                                        .items_center()
                                        .py(px(10.))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .child(crate::selectable::label(item.title.clone()))
                                                .child(
                                                    div()
                                                        .text_color(
                                                            self.theme.muted(),
                                                        )
                                                        .child(crate::selectable::label(format!(
                                                            "{} · {}",
                                                            self.t(state_key(
                                                                item
                                                            )),
                                                            self.trigger_text(
                                                                &item.trigger
                                                            )
                                                        ))),
                                                ),
                                        )
                                        .child(self.automation_button(
                                            gpui::SharedString::from(format!(
                                                "auto-definition-{}",
                                                item.id
                                            )),
                                            "auto.details",
                                            AutomationUiAction::Navigate(
                                                AutomationView::Detail(item.id),
                                            ),
                                            false,
                                            ControlVariant::Secondary,
                                            cx,
                                        )),
                                )
                        },
                    ))
            }))
            .into_any_element()
    }

    fn automation_detail(
        &self,
        item: &Automation,
        page: &AutomationPage,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let id = item.id;
        let button = |label, action, variant| {
            self.automation_button(label, label, action, page.busy, variant, cx)
        };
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
        let confirming = self.automation_confirm == Some(id);
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(self.automation_back(AutomationView::List, cx))
            .child(
                div()
                    .text_size(px(20.))
                    .child(crate::selectable::label(item.title.clone())),
            )
            .child(div().text_color(self.theme.muted()).child(
                crate::selectable::label(format!(
                    "{} · {} · {}",
                    self.t(state_key(item)),
                    self.trigger_text(&item.trigger),
                    self.t(access_key(item.access))
                )),
            ))
            .when_some(item.next_run_at_ms, |body, time| {
                body.child(
                    self.i18n.tf(
                        "auto.next_run",
                        &[("time", &automation_time(time))],
                    ),
                )
            })
            .child(div().child(action_text(&item.action).to_owned()))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(toggle)
                    .child(
                        ui::Button::new("auto-edit", self.t("auto.edit"))
                            .disabled(page.busy)
                            .on_click(cx.listener(
                                move |panel, _, window, cx| {
                                    panel.open_automation_editor(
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
                                move |panel, _, _, cx| {
                                    panel.automation_confirm = Some(id);
                                    cx.notify();
                                },
                            )),
                        )
                    })
                    .child(button(
                        "auto.open_conversation",
                        AutomationUiAction::OpenConversation(
                            item.conversation_id.clone(),
                        ),
                        ControlVariant::Primary,
                    )),
            )
            .when(confirming, |body| {
                body.child(self.automation_delete_confirm(id, page.busy, cx))
            })
            .when_some(self.automation_editor.as_ref(), |body, editor| {
                body.child(self.automation_edit_form(editor, page.busy, cx))
            })
            .child(
                div()
                    .mt(px(12.))
                    .text_size(px(16.))
                    .child(crate::selectable::label(self.t("auto.history"))),
            )
            .child(self.automation_runs(&page.runs, false, page.busy, cx))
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
                    .on_click(cx.listener(|panel, _, _, cx| {
                        panel.automation_confirm = None;
                        cx.notify();
                    })),
            )
            .child(
                ui::Button::new("auto-delete-confirm", self.t("auto.delete"))
                    .variant(ControlVariant::Danger)
                    .disabled(busy)
                    .on_click(cx.listener(move |panel, _, _, cx| {
                        panel.automation_confirm = None;
                        cx.emit(StudioEvent::Automation(Box::new(
                            AutomationUiAction::Delete(id),
                        )));
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    fn open_automation_editor(
        &mut self,
        original: Automation,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) {
        let title = cx.new(|cx| {
            let mut state = InputState::new(window, cx);
            state.set_value(&original.title, window, cx);
            state
        });
        let text = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx);
            state.set_value(action_text(&original.action), window, cx);
            state
        });
        self.automation_editor = Some(DefinitionEditor {
            access: original.access,
            original,
            title,
            text,
        });
        cx.notify();
    }

    fn automation_edit_form(
        &self,
        editor: &DefinitionEditor,
        busy: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let title = editor.title.clone();
        let text = editor.text.clone();
        let original = editor.original.clone();
        let access = editor.access;
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(self.theme.hairline())
            .bg(self.theme.card())
            .p(px(12.))
            .child(ui::TextField::new(
                "auto-edit-title",
                self.t("auto.title"),
                editor.title.clone(),
            ))
            .child(
                ui::TextAreaField::new(
                    "auto-edit-text",
                    self.t("auto.instructions"),
                    editor.text.clone(),
                )
                .height(px(112.)),
            )
            .child(
                div()
                    .flex()
                    .gap(px(8.))
                    .child(
                        ui::Button::new(
                            "auto-edit-access",
                            self.t(access_key(access)),
                        )
                        .on_click(cx.listener(
                            |panel, _, _, cx| {
                                if let Some(editor) =
                                    panel.automation_editor.as_mut()
                                {
                                    editor.access = match editor.access {
                                        Access::Read => Access::Write,
                                        Access::Write => Access::Read,
                                    };
                                    cx.notify();
                                }
                            },
                        )),
                    )
                    .child(
                        ui::Button::new("auto-edit-close", self.t("auto.back"))
                            .variant(ControlVariant::Ghost)
                            .on_click(cx.listener(|panel, _, _, cx| {
                                panel.automation_editor = None;
                                cx.notify();
                            })),
                    )
                    .child(
                        ui::Button::new("auto-edit-save", self.t("auto.save"))
                            .variant(ControlVariant::Primary)
                            .loading(busy)
                            .on_click(cx.listener(move |_, _, _, cx| {
                                let content =
                                    text.read(cx).value().trim().to_owned();
                                let action = match original.action {
                                    Action::AgentTask { .. } => {
                                        Action::AgentTask { prompt: content }
                                    }
                                    Action::Reminder { .. } => {
                                        Action::Reminder { text: content }
                                    }
                                };
                                let input = AutomationInput {
                                    title: title
                                        .read(cx)
                                        .value()
                                        .trim()
                                        .to_owned(),
                                    action,
                                    access,
                                    ..original.input()
                                };
                                cx.emit(StudioEvent::Automation(Box::new(
                                    AutomationUiAction::Save(
                                        original.id,
                                        input,
                                    ),
                                )));
                            })),
                    ),
            )
            .into_any_element()
    }

    fn automation_run_view(
        &self,
        run: &Run,
        page: &AutomationPage,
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
                        .text_size(px(20.))
                        .child(crate::selectable::label(title)),
                )
            })
            .child(self.automation_runs(
                std::slice::from_ref(run),
                true,
                page.busy,
                cx,
            ))
            .when_some(conversation, |body, conversation| {
                body.child(div().child(self.automation_button(
                    "auto-open-conversation",
                    "auto.open_conversation",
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
                    .child(automation_time(
                        run.started_at_ms.unwrap_or(run.created_at_ms),
                    ))
                    .child(div().text_color(self.theme.muted()).child(
                        crate::selectable::label(
                            self.t(status_key(run.status)),
                        ),
                    ));
                let inner = if detail {
                    row.when_some(run.error.clone(), |row, error| {
                        row.child(crate::selectable::label(error))
                    })
                    .child(self.automation_run_actions(run, busy, cx))
                } else {
                    row.child(div().child(self.automation_button(
                        gpui::SharedString::from(format!(
                            "auto-run-{}",
                            run.id
                        )),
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

    fn trigger_text(&self, trigger: &TriggerSpec) -> String {
        format_automation_trigger_text(&self.i18n, trigger)
    }
}
