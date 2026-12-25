//! Active conversation canvas combining the feed, pending cards, stop handoff,
//! background-task pill dock, working indicator, and composer.

use std::sync::Arc;

use flowy_ui::{self as theme, ActiveTheme as _};
use gpui::{
    Animation, AnimationExt, AnyElement, App, Entity, FontWeight, IntoElement,
    Window, div, prelude::*, px,
};

/// Callback invoked when the user clicks the background-tasks pill trigger.
pub type ToggleBgTasksHandler = Arc<dyn Fn(&mut Window, &mut App) + 'static>;

/// Pure declarative chat surface layout.
#[derive(IntoElement)]
pub struct ChatCanvasView {
    pub feed: Entity<crate::feed::ChatFeed>,
    pub work_member_bar: Option<AnyElement>,
    pub work_stage_body: Option<AnyElement>,
    pub show_composer: bool,
    pub composer: Entity<crate::composer::ComposerView>,
    pub working: Entity<crate::feed::WorkingIndicator>,
    pub pending_cards_slot: AnyElement,
    pub stop_handoff_slot: AnyElement,
    pub isolated_qa_slot: Option<AnyElement>,
    pub bg_pill: Option<crate::router_works::BgPillSummary>,
    pub bg_tasks_open: bool,
    pub ui: flowy_ui::UiContext,
    pub on_toggle_bg_tasks: ToggleBgTasksHandler,
}

// The feed has a definite flex slot. GPUI can replay it on sibling edits
// while still invalidating on feed notifications, scrolling or a resized editor.
pub fn chat_feed(feed: Entity<crate::feed::ChatFeed>) -> AnyElement {
    feed.cached(
        gpui::StyleRefinement::default()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .size_full(),
    )
    .into_any_element()
}

impl RenderOnce for ChatCanvasView {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let dock_slot = bg_tasks_dock_slot(
            self.bg_pill,
            self.bg_tasks_open,
            self.working,
            &self.ui,
            theme,
            self.on_toggle_bg_tasks,
        );
        let in_work_stage = self.work_stage_body.is_some();
        let primary_body =
            self.work_stage_body.unwrap_or_else(|| chat_feed(self.feed));
        div()
            .id("chat")
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .children(self.work_member_bar)
            .child(primary_body)
            .child(self.pending_cards_slot)
            .when(!in_work_stage, |el| {
                el.child(self.stop_handoff_slot)
                    .children(self.isolated_qa_slot)
                    .child(dock_slot)
            })
            .when(self.show_composer, |el| el.child(self.composer))
    }
}

fn bg_tasks_pill_trigger(
    summary: crate::router_works::BgPillSummary,
    scale: f32,
    bg_tasks_open: bool,
    ui: &flowy_ui::UiContext,
    theme: theme::ResolvedTheme,
    on_toggle_bg_tasks: ToggleBgTasksHandler,
) -> impl IntoElement + use<> {
    let is_attention =
        summary.tone == crate::router_works::BgPillTone::Attention;
    let dot_color = if is_attention {
        theme.status_attention()
    } else {
        theme.status_active()
    };
    let border_color = if is_attention {
        theme.status_attention().opacity(0.45)
    } else {
        theme.control_border()
    };
    let hover_border = if is_attention {
        border_color
    } else {
        theme.control_border_hover()
    };
    let label = summary.label;
    let count = summary.count;
    let dot_el = crate::motion::live_dot(
        "bg-pill-dot",
        dot_color,
        theme.motion_policy(),
    );
    let text_el = div()
        .min_w_0()
        .truncate()
        .font(theme::ui_font())
        .text_size(theme.helper_size())
        .font_weight(FontWeight::MEDIUM)
        .text_color(if is_attention {
            theme.status_attention()
        } else {
            theme.ink()
        })
        .child(label.clone());
    let label_el = if scale > 0.0 {
        text_el
            .with_animation(
                ("bg-pill-count", count as u64),
                Animation::new(crate::motion::COUNTER_ROLL)
                    .with_easing(crate::motion::out_quint()),
                move |el, delta| {
                    el.opacity(delta.clamp(0.0, 1.0))
                        .relative()
                        .top(px(6. * scale * (1.0 - delta)))
                },
            )
            .into_any_element()
    } else {
        text_el.into_any_element()
    };
    let trigger = theme::interactive("bg-tasks-pill", label, &theme)
        // Omit `.aria_expanded(...)`: gpui-pre 0.3.14 drops AccessKit
        // `Action::Expand`, so keeping a plain button stays clickable via Windows UIA.
        .rounded(theme.radius_pill())
        .border_1()
        .border_color(border_color)
        .bg(theme.pill_surface())
        .max_w_full()
        .min_w_0()
        .px(theme.space(12.))
        .py(px(3.))
        .flex()
        .items_center()
        .gap(theme.space(8.))
        .cursor_pointer()
        .hover(move |style| {
            style.bg(theme.hover_bg()).border_color(hover_border)
        })
        .child(dot_el)
        .child(label_el)
        .when_some(summary.detail, |el, detail| {
            el.child(
                div()
                    .max_w(px(180.))
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .truncate()
                    .font(theme::ui_font())
                    .text_size(theme.helper_size())
                    .text_color(theme.muted())
                    .child(crate::selectable::label(format!(
                        "\u{00b7} {detail}"
                    ))),
            )
        })
        .child(div().flex_none().text_color(theme.muted()).child(
            if bg_tasks_open {
                theme::icons::chevron_up().size(px(12.))
            } else {
                theme::icons::chevron_down().size(px(12.))
            },
        ))
        .on_click(move |_, window, cx| {
            on_toggle_bg_tasks(window, cx);
        });
    theme::anchor_trigger(trigger, "bg-tasks-trigger", ui)
}

fn bg_tasks_dock_slot(
    pill: Option<crate::router_works::BgPillSummary>,
    bg_tasks_open: bool,
    working: Entity<crate::feed::WorkingIndicator>,
    ui: &flowy_ui::UiContext,
    theme: theme::ResolvedTheme,
    on_toggle_bg_tasks: ToggleBgTasksHandler,
) -> impl IntoElement + use<> {
    let scale = crate::motion::travel_scale(theme.motion_policy());
    let has_pill = pill.is_some();
    let left = div()
        .max_w_full()
        .flex()
        .items_center()
        .gap(theme.space(6.))
        .min_w_0()
        .when_some(pill, |slot, summary| {
            slot.child(bg_tasks_pill_trigger(
                summary,
                scale,
                bg_tasks_open,
                ui,
                theme,
                on_toggle_bg_tasks,
            ))
        });
    let row = div()
        .flex_1()
        .min_w_0()
        .max_w(px(crate::STAGE_MAX_W))
        .when(has_pill, |row| row.min_h(px(28.)))
        .px(theme.space(32.))
        .flex()
        .items_center()
        .flex_wrap()
        .justify_between()
        .gap(theme.space(8.))
        .child(working)
        .when(has_pill, |row| row.child(left));
    div()
        .id("bg-tasks-slot")
        .bg(theme.canvas())
        .w_full()
        .flex()
        .justify_center()
        .child(row)
}
