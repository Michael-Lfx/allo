//! Automation list view grouped by owning conversation.

use flowy_automation::Automation;
use flowy_ui::{self as ui, ControlVariant, ResolvedTheme};
use gpui::{
    AnyElement, Context, FontWeight, SharedString, div, prelude::*, px,
};

use super::{
    AutomationManagerView, AutomationPage, AutomationUiAction, AutomationView,
};
use crate::conversation_automations_popover::state_key;

impl AutomationManagerView {
    pub(super) fn automation_list(
        &self,
        page: &AutomationPage,
        theme: ResolvedTheme,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        // Grouped by the conversation that owns them, in first-seen order.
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
                |body| {
                    body.child(crate::selectable::label(
                        self.t("auto.definitions_empty"),
                    ))
                },
            )
            .children(groups.into_iter().map(|(conversation, items)| {
                let title = self
                    .session_titles
                    .get(&conversation)
                    .map(String::as_str)
                    .map(crate::ports::redact_trace_text)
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
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(crate::selectable::label(title)),
                            )
                            .child(self.automation_button(
                                SharedString::from(format!(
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
                            let meta = format!(
                                "{} · {}",
                                self.t(state_key(item)),
                                self.trigger_text(&item.trigger),
                            );
                            let meta_row = div()
                                .text_color(theme.muted())
                                .child(crate::selectable::label(meta));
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
                                                .child(
                                                    crate::selectable::label(
                                                        item.title.clone(),
                                                    ),
                                                )
                                                .child(meta_row),
                                        )
                                        .child(self.automation_button(
                                            SharedString::from(format!(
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
}
