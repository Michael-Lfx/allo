use flowy_automation::{Access, Automation};
use flowy_ui::{ControlVariant, ResolvedTheme};
use gpui::{AnyElement, Context, div, prelude::*, px};

use super::{AutomationManagerView, AutomationPage, AutomationUiAction};

impl AutomationManagerView {
    pub(super) fn recovery_card(
        &self,
        item: &Automation,
        page: &AutomationPage,
        theme: ResolvedTheme,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let recovering = item.recovery_timezone().is_some();
        let Some(due) = item.next_run_at_ms else {
            return div().into_any_element();
        };
        if !item.enabled || item.access != Access::Read || item.grant.is_none()
        {
            return div().into_any_element();
        }
        let Some(label) = item.trigger.local_time_label(due) else {
            return div().into_any_element();
        };
        let key = if recovering {
            "auto.recovery_disable"
        } else {
            "auto.recovery_enable"
        };
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .child(div().text_color(theme.muted()).child(label))
            .child(self.automation_button(
                key,
                key,
                AutomationUiAction::Recovery(
                    Box::new(item.clone()),
                    !recovering,
                ),
                page.busy || (!recovering && due <= flowy_automation::now_ms()),
                ControlVariant::Secondary,
                cx,
            ))
            .into_any_element()
    }
}
