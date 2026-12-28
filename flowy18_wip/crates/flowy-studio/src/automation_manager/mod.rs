//! Standalone Automation Manager view entity: list, detail with run history,
//! inline definition editor, single run view, and welcome fallback surface.

mod detail;
mod editor;
mod list;
mod recovery;

use std::collections::HashMap;

use flowy_automation::schedule::TriggerSpec;
use flowy_automation::{Automation, AutomationId, AutomationInput, Run, RunId};
use flowy_i18n::I18n;
use flowy_ui::{
    self as ui, ActiveTheme as _, Clickable as _, ControlVariant,
    Disableable as _,
};
use gpui::{AnyElement, Context, ElementId, EventEmitter, div, prelude::*, px};

use crate::conversation_automations_popover::format_automation_trigger_text;
use editor::DefinitionEditor;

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
    Recovery(Box<Automation>, bool),
    Pause(AutomationId),
    Resume(AutomationId),
    Delete(AutomationId),
    Cancel(RunId),
    /// Opens the conversation that owns the automation and its results.
    OpenConversation(String),
    OpenReview(AutomationId),
    /// Starts a test run now without changing the schedule.
    RunNow(AutomationId),
    /// Retries a confirmed automation once now from a failed/interrupted result
    /// card without touching its schedule or auto-confirming unreviewed edits.
    Retry(AutomationId, RunId),
    /// The user has reviewed the prompt and access and allows the task to run.
    Confirm(AutomationId, Option<flowy_automation::service::ReviewCard>),
    DismissReview(AutomationId),
    StartupSettings,
}

/// One automation as the conversation's task list shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConversationAutomation {
    pub review: Option<flowy_automation::service::ReviewCard>,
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
    pub previous_run: Option<RunId>,
    pub waiting_since: Option<i64>,
    pub busy: bool,
    pub loading: bool,
    pub error: Option<&'static str>,
    pub feedback: Option<&'static str>,
}

/// Standalone GPUI entity owning Automation Manager UI state and rendering.
pub struct AutomationManagerView {
    i18n: I18n,
    page: Option<AutomationPage>,
    session_titles: HashMap<String, String>,
    editor: Option<DefinitionEditor>,
    confirm: Option<AutomationId>,
}

impl std::fmt::Debug for AutomationManagerView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AutomationManagerView")
            .field("has_page", &self.page.is_some())
            .field("view", &self.page.as_ref().map(|page| page.view))
            .field("editing", &self.editor.is_some())
            .field("confirming", &self.confirm)
            .finish_non_exhaustive()
    }
}

impl EventEmitter<AutomationUiAction> for AutomationManagerView {}

impl AutomationManagerView {
    #[must_use]
    pub fn new(i18n: I18n) -> Self {
        Self {
            i18n,
            page: None,
            session_titles: HashMap::new(),
            editor: None,
            confirm: None,
        }
    }

    pub fn sync_i18n(&mut self, i18n: I18n, cx: &mut Context<'_, Self>) {
        self.i18n = i18n;
        cx.notify();
    }

    /// Snapshot delivered to the manager by the host, independent of runtime queries.
    #[cfg(feature = "test-support")]
    #[must_use]
    pub const fn test_page(&self) -> Option<&AutomationPage> {
        self.page.as_ref()
    }

    pub fn set_page(
        &mut self,
        page: Option<AutomationPage>,
        session_titles: HashMap<String, String>,
        cx: &mut Context<'_, Self>,
    ) {
        if page == self.page && session_titles == self.session_titles {
            return;
        }
        if page.as_ref().map(|next| next.view)
            != self.page.as_ref().map(|current| current.view)
        {
            self.editor = None;
            self.confirm = None;
        }
        self.page = page;
        self.session_titles = session_titles;
        cx.notify();
    }

    pub fn close_editor(&mut self, cx: &mut Context<'_, Self>) {
        if self.editor.take().is_some() {
            cx.notify();
        }
    }

    pub fn reset(&mut self, cx: &mut Context<'_, Self>) {
        self.page = None;
        self.editor = None;
        self.confirm = None;
        self.session_titles.clear();
        cx.notify();
    }

    pub fn render_surface(
        &self,
        top_bar: AnyElement,
        notice_banner: Option<AnyElement>,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let Some(page) = &self.page else {
            return crate::automation::AutomationWelcomeView {
                top_bar,
                notice_banner,
                i18n: self.i18n.clone(),
            }
            .into_any_element();
        };
        let theme = cx.theme();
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
                AutomationView::List => self.automation_list(page, theme, cx),
                AutomationView::Detail(id) => page
                    .automations
                    .iter()
                    .find(|item| item.id == id)
                    .map_or_else(unavailable, |item| {
                        self.automation_detail(item, page, theme, cx)
                    }),
                AutomationView::Run(_) => {
                    page.runs.first().map_or_else(unavailable, |run| {
                        self.automation_run_view(run, page, theme, cx)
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
            .child(top_bar)
            .children(notice_banner)
            .child(
                ui::scroll_area("automation-manager-scroll", &theme)
                    .a11y_label(self.t("a11y.scroll_automation_manager"))
                    .debug_selector(|| "automation-manager-scroll".to_owned())
                    .flex_1()
                    .min_h_0()
                    .viewport_style({
                        let pad_x = theme.space(24.);
                        move |s| s.px(pad_x)
                    })
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .max_w(px(760.))
                            .mx_auto()
                            .py(theme.space(24.))
                            .flex()
                            .flex_col()
                            .gap(px(16.))
                            .when_some(page.error, |body, key| {
                                body.child(div().text_color(theme.ink()).child(
                                    crate::selectable::label(self.t(key)),
                                ))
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

    fn t(&self, key: &str) -> String {
        self.i18n.t(key)
    }

    fn trigger_text(&self, trigger: &TriggerSpec) -> String {
        format_automation_trigger_text(&self.i18n, trigger)
    }

    fn automation_button(
        &self,
        id: impl Into<ElementId>,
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
                cx.emit(action.clone());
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
}
