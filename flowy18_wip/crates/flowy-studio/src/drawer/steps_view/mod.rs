//! Structured, turn-grouped execution step timeline for the right-hand Steps
//! drawer tab and Work Inspector hosted on [`WorkbenchDrawer`].
//!
//! Uses 2-level nested bidirectional `collapsible_reveal` + `rotating_chevron`
//! on both turn cards and nested tool/thinking steps so first-open glides
//! smoothly and collapsed-settled bodies unmount completely (zero hidden UIA
//! or focus nodes).

mod step_row;
mod turn_group;

use flowy_ui as theme;
use flowy_ui::prelude::*;
use gpui::{
    AnyElement, Context, FontWeight, SharedString, Window, div, prelude::*, px,
};

use crate::drawer::InspectedWork;
use crate::drawer::shell_view::DrawerCollapsibleReveal;
use crate::drawer::workbench::WorkbenchDrawer;
pub use crate::ports::execution_steps::{
    StepItem, StepKind, StepTurnGroup, collect_step_turns,
};

const STEP_SNIPPET_CHARS: usize = 56;
const STEP_DETAIL_MAX_CHARS: usize = 1600;
/// Upper bound on child-work rows mounted inside the Steps tab so 10k-work
/// workspaces never render unbounded DOM rows on a single frame.
const STEPS_TAB_MAX_CHILD_WORKS: usize = 50;

enum StepDetailSlot {
    /// Step has no expandable detail body.
    Static,
    /// Step is expandable, currently collapsed and settled (O(1): skips
    /// redacting/building the detail box).
    ExpandableCollapsed,
    /// Step is expanded or actively playing its collapse animation.
    Mounted(String),
}

struct ExpandableStepRow {
    item_id: String,
    icon: theme::icons::Icon,
    accent_color: gpui::Rgba,
    title: String,
    subtitle: String,
    detail: StepDetailSlot,
    fix_prompt: Option<(String, Option<String>)>,
    expanded: bool,
    copied: bool,
    policy: theme::MotionPolicy,
}

fn bounded_redacted_text(raw: &str, max_chars: usize) -> String {
    let redacted = crate::ports::redact_trace_text(raw);
    let mut chars = redacted.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}\u{2026}")
    } else {
        head
    }
}

impl WorkbenchDrawer {
    pub fn localize_step_text_with(
        raw: &str,
        t: &dyn Fn(&str) -> String,
    ) -> String {
        let trimmed = raw.trim();
        if trimmed.starts_with("USER_CHOICE_REQUIRED:") {
            t("chat.status_waiting_for_user")
        } else if trimmed.starts_with("TOOL_APPROVAL_REQUIRED:") {
            t("board.state_needs_approval")
        } else if trimmed.starts_with("chat.")
            || trimmed.starts_with("notice.")
            || trimmed.starts_with("board.")
        {
            t(trimmed)
        } else {
            crate::ports::redact_trace_text(raw)
        }
    }

    /// Dynamic `Steps` tab view: compact progress summary bar (no duplicate
    /// Progress Board jump button), optional multi-Work links reusing the single
    /// `WorkInspector` slot, and 2-level collapsible step timeline.
    pub fn steps_tab_view(
        &self,
        active_session: Option<&str>,
        window: &mut Window,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let Some(sid) = active_session else {
            return div()
                .p(self.theme.space(12.))
                .text_xs()
                .text_color(self.theme.muted())
                .child(self.t("drawer.work_no_steps"))
                .into_any_element();
        };

        let child_works = self.active_session_child_works_shared();
        let title = self.agent.session_title();
        let inspector = self.work_inspector_view(
            &InspectedWork::Session {
                id: sid.to_owned(),
                title,
            },
            false,
            window,
            cx,
        );

        if child_works.is_empty() {
            return inspector;
        }

        let section_heading = if child_works.len() > STEPS_TAB_MAX_CHILD_WORKS {
            format!(
                "{} ({STEPS_TAB_MAX_CHILD_WORKS}/{})",
                self.t("drawer.section_works"),
                child_works.len()
            )
        } else {
            self.t("drawer.section_works")
        };
        let mut works_card = div()
            .w_full()
            .px(self.theme.space(12.))
            .pt(self.theme.space(12.))
            .flex()
            .flex_col()
            .gap(self.theme.space(6.))
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(self.theme.muted())
                    .child(section_heading),
            );
        for (ix, work) in child_works
            .iter()
            .take(STEPS_TAB_MAX_CHILD_WORKS)
            .enumerate()
        {
            works_card = works_card.child(self.render_child_work_row(
                ("drawer-child-work", ix as u64),
                work,
                None,
                None,
                cx,
            ));
        }

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(self.theme.space(4.))
            .child(works_card)
            .child(inspector)
            .into_any_element()
    }

    pub fn should_mount_step_turn_body(
        &self,
        session_id: &str,
        turn_ix: usize,
        expanded: bool,
        policy: theme::MotionPolicy,
    ) -> bool {
        expanded
            || (crate::motion::travel_scale(policy) > 0.0
                && self.steps_drawer.closing_turn.as_ref().is_some_and(
                    |(sid, ix)| sid == session_id && *ix == turn_ix,
                ))
    }

    pub fn should_mount_step_item_detail(
        &self,
        item_id: &str,
        expanded: bool,
        policy: theme::MotionPolicy,
    ) -> bool {
        expanded
            || (crate::motion::travel_scale(policy) > 0.0
                && self.steps_drawer.closing_item.as_deref() == Some(item_id))
    }

    fn render_expandable_step_shell(
        &self,
        row: ExpandableStepRow,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let ExpandableStepRow {
            item_id,
            icon,
            accent_color,
            title,
            subtitle,
            detail,
            fix_prompt,
            expanded,
            copied,
            policy,
        } = row;
        let can_expand = !matches!(detail, StepDetailSlot::Static);
        let a11y_title = can_expand.then(|| SharedString::from(title.clone()));
        let header_body = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(accent_color)
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .truncate()
                    .child(crate::selectable::label(title)),
            )
            .when(!subtitle.is_empty() && (!can_expand || !expanded), |col| {
                col.child(
                    div()
                        .text_xs()
                        .text_color(self.theme.muted())
                        .when(can_expand, |el| {
                            el.overflow_hidden().whitespace_nowrap().truncate()
                        })
                        .when(!can_expand, gpui::Styled::whitespace_normal)
                        .child(crate::selectable::label(subtitle)),
                )
            });

        let header: AnyElement = if let Some(a11y_label) = a11y_title {
            let toggle_id = item_id.clone();
            theme::interactive(
                SharedString::from(format!("step-toggle-{item_id}")),
                a11y_label,
                &self.theme,
            )
            .w_full()
            .px(self.theme.space(8.))
            .py(px(6.))
            .rounded(self.theme.radius_control())
            .cursor_pointer()
            .hover(|style| style.bg(self.theme.soft().opacity(0.6)))
            .flex()
            .items_start()
            .gap(self.theme.space(6.))
            .child(icon.flex_none().mt(px(2.)).text_color(accent_color))
            .child(header_body)
            .child(
                div()
                    .flex_none()
                    .mt(px(2.))
                    .text_color(self.theme.muted())
                    .child(crate::motion::rotating_chevron(
                        SharedString::from(format!("step-chevron-{item_id}")),
                        expanded,
                        px(12.),
                        policy,
                    )),
            )
            .on_click(cx.listener(move |drawer, _, _, cx| {
                drawer.toggle_step_item(toggle_id.clone(), cx);
            }))
            .into_any_element()
        } else {
            div()
                .w_full()
                .px(self.theme.space(8.))
                .py(px(6.))
                .flex()
                .items_start()
                .gap(self.theme.space(6.))
                .child(icon.flex_none().mt(px(2.)).text_color(accent_color))
                .child(header_body)
                .into_any_element()
        };

        let mut card = div()
            .id(SharedString::from(format!("step-{item_id}")))
            .w_full()
            .rounded(self.theme.radius_control())
            .bg(self.theme.soft().opacity(0.45))
            .flex()
            .flex_col()
            .child(header);

        // Always mount `DrawerCollapsibleReveal` on expandable step items so
        // GPUI retains spring and measured height state at `0.0` across lazy
        // collapses (preserving smooth `0 -> 1` expand glide) while skipping
        // redaction and detail-box allocation when collapsed and settled.
        if can_expand {
            let reveal_content = match detail {
                StepDetailSlot::Mounted(detail_text) => {
                    let copy_id = item_id.clone();
                    let copy_payload = detail_text.clone();
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .child(theme::h_divider())
                        .child(
                            div()
                                .w_full()
                                .px(self.theme.space(8.))
                                .pb(self.theme.space(8.))
                                .pt(self.theme.space(6.))
                                .flex()
                                .flex_col()
                                .gap(self.theme.space(6.))
                                .child(
                                    div()
                                        .w_full()
                                        .text_xs()
                                        .text_color(self.theme.ink())
                                        .whitespace_normal()
                                        .child(crate::selectable::text(
                                            SharedString::from(format!(
                                                "step-detail-txt-{item_id}"
                                            )),
                                            detail_text,
                                        )),
                                )
                                .child({
                                    let mut bar = div()
                                        .flex()
                                        .flex_wrap()
                                        .items_center()
                                        .gap(self.theme.space(6.))
                                        .child(
                                            div()
                                                .debug_selector({
                                                    let id_str = format!(
                                                        "step-copy-{item_id}"
                                                    );
                                                    move || id_str
                                                })
                                                .child(
                                                    theme::Button::new(
                                                        SharedString::from(
                                                            format!(
                                                                "step-copy-{item_id}"
                                                            ),
                                                        ),
                                                        if copied {
                                                            self.t(
                                                                "chat.copied",
                                                            )
                                                        } else {
                                                            self.t(
                                                                "drawer.copy",
                                                            )
                                                        },
                                                    )
                                                    .variant(
                                                        theme::ControlVariant::Ghost,
                                                    )
                                                    .size(
                                                        theme::ControlSize::Small,
                                                    )
                                                    .icon(if copied {
                                                        theme::icons::check()
                                                    } else {
                                                        theme::icons::copy()
                                                    })
                                                    .on_click(cx.listener(
                                                        move |drawer, _, _, cx| {
                                                            drawer
                                                                .copy_drawer_step_text(
                                                                    copy_id
                                                                        .clone(),
                                                                    copy_payload
                                                                        .clone(),
                                                                    cx,
                                                                );
                                                        },
                                                    )),
                                                ),
                                        );
                                    if let Some((fix_summary, fix_path)) =
                                        fix_prompt
                                    {
                                        bar = bar.child(
                                            theme::Button::new(
                                                SharedString::from(format!(
                                                    "step-fix-{item_id}"
                                                )),
                                                self.t("drawer.fix_in_chat"),
                                            )
                                            .variant(
                                                theme::ControlVariant::Secondary,
                                            )
                                            .size(theme::ControlSize::Small)
                                            .on_click(cx.listener(
                                                move |_drawer, _, _, cx| {
                                                    cx.emit(
                                                        crate::drawer::DrawerEvent::RequestFixInChat {
                                                            summary: fix_summary
                                                                .clone(),
                                                            path: fix_path
                                                                .clone(),
                                                        },
                                                    );
                                                },
                                            )),
                                        );
                                    }
                                    bar
                                }),
                        )
                        .into_any_element()
                }
                StepDetailSlot::ExpandableCollapsed
                | StepDetailSlot::Static => div().into_any_element(),
            };

            card = card.child(
                div()
                    .w_full()
                    .debug_selector({
                        let id = format!("step-detail-reveal-{item_id}");
                        move || id
                    })
                    .child(DrawerCollapsibleReveal {
                        state_key: SharedString::from(format!(
                            "step-detail-h-{item_id}"
                        ))
                        .into(),
                        reveal_id: SharedString::from(format!(
                            "step-detail-{item_id}"
                        ))
                        .into(),
                        expanded,
                        estimated_height: 88.0,
                        policy,
                        content: reveal_content,
                    }),
            );
        }

        card.into_any_element()
    }
}
