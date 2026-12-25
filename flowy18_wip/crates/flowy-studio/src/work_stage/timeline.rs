//! Main-stage Work reading canvas displaying Router ↔ Work communication,
//! folded internal substeps (goal, conclusion, error), capability-gated header
//! actions, and read-only receipt inspection.

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

#[cfg(test)]
use flowy_agent::{AcceptedMessage, ReceiptState};
use flowy_agent::{AttentionItem, AttentionKind, ChatLine, WorkStageSnapshot};
use flowy_i18n::I18n;
use flowy_ui as theme;
use flowy_ui::prelude::*;
use gpui::{
    Animation, AnimationExt as _, AnyElement, App, FontWeight, IntoElement,
    ScrollHandle, Window, div, prelude::*, px,
};

use super::{
    ActiveWorkView, WorkCapabilities, WorkRevisionPhase, WorkStageAction,
    WorkStageActionHandler, WorkStageAnchorTarget, WorkStageMessageFocus,
    resolve_work_stage_anchor, work_line_display_body,
};
use crate::ports::execution_steps::{StepTurnGroup, collect_step_turns};

/// Declarative main-stage Work reading canvas.
#[derive(IntoElement)]
pub struct WorkStageCanvasView {
    pub active_view: ActiveWorkView,
    pub snapshot: Option<WorkStageSnapshot>,
    pub capabilities: WorkCapabilities,
    pub revision_phase: Option<WorkRevisionPhase>,
    pub revision_retry_target: Option<(String, u64)>,
    #[cfg(test)]
    pub receipt_state: Option<ReceiptState>,
    #[cfg(test)]
    pub receipt_owner: String,
    pub work_progress: Option<crate::ports::WorkContractProgress>,
    pub expanded_substeps: HashSet<String>,
    pub scroll: ScrollHandle,
    pub highlighted_message: Option<WorkStageMessageFocus>,
    pub pending_scroll_focus: Option<WorkStageMessageFocus>,
    pub rendered_focus_child: Rc<Cell<Option<(u64, usize)>>>,
    pub i18n: I18n,
    pub on_action: WorkStageActionHandler,
}

impl RenderOnce for WorkStageCanvasView {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let reduce_motion = cx.reduce_motion()
            || theme.motion_policy() == theme::MotionPolicy::Reduced;
        let children: Vec<AnyElement> = match &self.active_view {
            #[cfg(test)]
            ActiveWorkView::ReadOnlyReceipt {
                root_session_id,
                receipt,
            } => {
                self.rendered_focus_child.set(None);
                vec![centered_stage_row(self.render_readonly_receipt(
                    root_session_id.as_deref(),
                    receipt,
                    theme,
                ))]
            }
            ActiveWorkView::WorkSession {
                root_session_id,
                work_id,
                title,
            } => self.render_work_session_children(
                root_session_id,
                work_id,
                title,
                theme,
                reduce_motion,
            ),
            ActiveWorkView::Router => {
                self.rendered_focus_child.set(None);
                Vec::new()
            }
        };

        let pad_x = theme.space(32.);
        let pad_y = theme.space(16.);
        let gap_y = theme.space(10.);

        div()
            .id("work-stage-canvas")
            .debug_selector(|| "work-stage-canvas".to_owned())
            .flex_1()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .child(
                theme::scroll_area("work-stage-scroll", &theme)
                    .debug_selector(|| "work-stage-scroll".to_owned())
                    .track_scroll(&self.scroll)
                    .a11y_label(self.i18n.t("work_stage.scroll_a11y"))
                    .flex_1()
                    .min_h_0()
                    .viewport_style(move |v| {
                        v.flex()
                            .flex_col()
                            .items_center()
                            .px(pad_x)
                            .py(pad_y)
                            .gap(gap_y)
                    })
                    .children(children),
            )
    }
}

fn centered_stage_row(child: AnyElement) -> AnyElement {
    div()
        .w_full()
        .max_w(px(crate::STAGE_MAX_W))
        .min_w_0()
        .child(child)
        .into_any_element()
}

fn wrap_work_message_highlight(
    card: AnyElement,
    epoch: u64,
    theme: theme::ResolvedTheme,
    reduce_motion: bool,
) -> AnyElement {
    let focus_ring = theme.focus_ring();
    let ring = div()
        .debug_selector(|| "work-stage-message-highlight-target".to_owned())
        .w_full()
        .min_w_0()
        .p(px(2.))
        .rounded(theme.modal_radius())
        .border_2()
        .border_color(focus_ring)
        .child(card);
    if reduce_motion {
        return ring.into_any_element();
    }
    ring.with_animation(
        ("work-stage-msg-highlight", epoch),
        Animation::new(crate::motion::COPY_FEEDBACK),
        move |el, delta| {
            let alpha = f32::mul_add(delta, -0.65, 1.0).clamp(0.35, 1.0);
            el.border_color(focus_ring.opacity(alpha))
        },
    )
    .into_any_element()
}

impl WorkStageCanvasView {
    #[cfg(test)]
    fn render_readonly_receipt(
        &self,
        root_session_id: Option<&str>,
        receipt: &AcceptedMessage,
        theme: theme::ResolvedTheme,
    ) -> AnyElement {
        let state = self.receipt_state.unwrap_or(ReceiptState::Queued);
        let (state_fg, state_label, _) =
            flowy_board::receipt_state_visual(theme, &self.i18n, state);
        let parent_id = root_session_id
            .map(str::to_owned)
            .or_else(|| receipt.target_session_id.clone())
            .or_else(|| receipt.session_hint.clone());
        let on_parent = Arc::clone(&self.on_action);

        div()
            .id("work-stage-receipt-readonly")
            .debug_selector(|| "work-stage-receipt-readonly".to_owned())
            .w_full()
            .p(theme.space(16.))
            .rounded(theme.radius_card())
            .border_1()
            .border_color(theme.hairline())
            .bg(theme.card())
            .flex()
            .flex_col()
            .gap(theme.space(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(theme.space(8.))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.ink())
                            .child(crate::selectable::label(
                                self.receipt_owner.clone(),
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                theme::StatusPill::new(
                                    self.i18n
                                        .t("work_stage.receipt_readonly_badge"),
                                )
                                .warning(),
                            )
                            .child(
                                theme::StatusPill::new(state_label)
                                    .colors(theme.output_soft(), state_fg),
                            ),
                    ),
            )
            .child(
                div()
                    .text_size(theme.caption_size())
                    .text_color(theme.muted())
                    .whitespace_normal()
                    .child(crate::selectable::label(
                        self.i18n.t("work_stage.receipt_readonly_hint"),
                    )),
            )
            .child(
                div()
                    .w_full()
                    .p(theme.space(12.))
                    .rounded(theme.radius_control())
                    .bg(theme.output_soft().opacity(0.55))
                    .text_sm()
                    .text_color(theme.ink())
                    .whitespace_normal()
                    .child(crate::selectable::label(
                        crate::ports::redact_trace_text(&receipt.text),
                    )),
            )
            .when_some(self.work_progress.as_ref(), |card, progress| {
                card.child(flowy_board::contract_progress_checklist(
                    theme, &self.i18n, progress,
                ))
            })
            .when_some(parent_id, |card, sid| {
                card.child(
                    div().flex().items_center().child(
                        theme::Button::new(
                            "work-receipt-open-parent",
                            self.i18n.t("work_stage.open_parent_chat"),
                        )
                        .variant(theme::ControlVariant::Secondary)
                        .size(theme::ControlSize::Small)
                        .on_click(
                            move |_, window, cx| {
                                on_parent(
                                    WorkStageAction::OpenParentChat(
                                        sid.clone(),
                                    ),
                                    window,
                                    cx,
                                );
                            },
                        ),
                    ),
                )
            })
            .into_any_element()
    }

    fn render_work_session_children(
        &self,
        root_session_id: &str,
        work_id: &str,
        title: &str,
        theme: theme::ResolvedTheme,
        reduce_motion: bool,
    ) -> Vec<AnyElement> {
        let caps = self.capabilities;
        let clean_title = crate::router_works::clean_public_task_title(
            &self.i18n,
            title,
            "chat.bg_task_fallback",
        );
        let snap = self.snapshot.as_ref();
        let lines: &[ChatLine] = snap.map_or(&[], |s| s.lines.as_slice());
        let turn_status = snap
            .map_or(flowy_agent::TurnStatus::Idle, |s| s.turn_status.clone());
        let session_attns: Vec<&AttentionItem> = snap.map_or_default(|s| {
            s.session_all_attentions
                .iter()
                .filter(|(item, dismissed)| {
                    !*dismissed && item.owner_session_id == work_id
                })
                .map(|(item, _)| item)
                .collect()
        });

        let status_pill = if caps.is_needs_verification {
            theme::StatusPill::new(
                self.i18n.t("chat.status_needs_verification"),
            )
            .warning()
        } else if caps.is_running {
            theme::StatusPill::new(self.i18n.t("chat.bg_task_running")).active()
        } else if caps.can_resolve_card {
            theme::StatusPill::new(self.i18n.t("board.state_needs_approval"))
                .warning()
        } else if caps.is_stopped {
            theme::StatusPill::new(self.i18n.t("chat.status_stopped"))
        } else if matches!(turn_status, flowy_agent::TurnStatus::Error { .. }) {
            theme::StatusPill::new(self.i18n.t("chat.status_error")).danger()
        } else {
            theme::StatusPill::new(self.i18n.t("chat.status_completed"))
                .success()
        };

        let mut actions =
            div().flex().flex_wrap().items_center().gap(theme.space(8.));

        if caps.can_revise {
            let root_rev = root_session_id.to_owned();
            let wid_rev = work_id.to_owned();
            let title_rev = clean_title.clone();
            let on_rev = Arc::clone(&self.on_action);
            actions = actions.child(
                theme::Button::new(
                    "work-stage-revise",
                    self.i18n.t("work_stage.submit_revision"),
                )
                .variant(theme::ControlVariant::Primary)
                .size(theme::ControlSize::Small)
                .on_click(move |_, window, cx| {
                    on_rev(
                        WorkStageAction::BeginRevision {
                            root_session_id: root_rev.clone(),
                            work_id: wid_rev.clone(),
                            title: title_rev.clone(),
                        },
                        window,
                        cx,
                    );
                }),
            );
        }

        if caps.can_stop {
            let root_stop = root_session_id.to_owned();
            let wid_stop = work_id.to_owned();
            let on_stop = Arc::clone(&self.on_action);
            actions = actions.child(
                theme::Button::new(
                    "work-stage-stop",
                    self.i18n.t("drawer.work_stop"),
                )
                .variant(theme::ControlVariant::Secondary)
                .size(theme::ControlSize::Small)
                .on_click(move |_, window, cx| {
                    on_stop(
                        WorkStageAction::StopWork {
                            root_session_id: root_stop.clone(),
                            work_id: wid_stop.clone(),
                        },
                        window,
                        cx,
                    );
                }),
            );
        }

        {
            let trace_id = work_id.to_owned();
            let on_trace = Arc::clone(&self.on_action);
            actions = actions.child(
                theme::Button::new(
                    "work-stage-trace",
                    self.i18n.t("drawer.quick_trace"),
                )
                .variant(theme::ControlVariant::Ghost)
                .size(theme::ControlSize::Small)
                .icon(theme::icons::sliders_horizontal())
                .on_click(move |_, window, cx| {
                    on_trace(
                        WorkStageAction::OpenTrace(trace_id.clone()),
                        window,
                        cx,
                    );
                }),
            );
        }

        let header = div()
            .id("work-stage-header")
            .debug_selector(|| "work-stage-header".to_owned())
            .w_full()
            .p(theme.space(14.))
            .rounded(theme.radius_card())
            .border_1()
            .border_color(theme.hairline())
            .bg(theme.card())
            .flex()
            .flex_col()
            .gap(theme.space(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(theme.space(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.ink())
                            .child(crate::selectable::label(clean_title)),
                    )
                    .child(status_pill),
            )
            .when(caps.is_needs_verification, |card| {
                card.child(
                    div()
                        .id("work-stage-nv-banner")
                        .debug_selector(|| "work-stage-nv-banner".to_owned())
                        .w_full()
                        .p(theme.space(8.))
                        .rounded(theme.radius_control())
                        .bg(theme.status_attention_bg())
                        .text_size(theme.caption_size())
                        .text_color(theme.status_attention())
                        .whitespace_normal()
                        .child(crate::selectable::label(
                            self.i18n
                                .t("work_stage.needs_verification_readonly"),
                        )),
                )
            })
            .when(caps.is_running && caps.can_revise, |card| {
                card.child(
                    div()
                        .id("work-stage-revision-hint")
                        .debug_selector(|| {
                            "work-stage-revision-hint".to_owned()
                        })
                        .w_full()
                        .px(theme.space(8.))
                        .py(px(6.))
                        .rounded(theme.radius_control())
                        .bg(theme.output_soft())
                        .text_size(theme.caption_size())
                        .text_color(theme.muted())
                        .whitespace_normal()
                        .child(crate::selectable::label(
                            self.i18n.t("work_stage.submit_revision_hint"),
                        )),
                )
            })
            .when_some(self.work_progress.as_ref(), |card, progress| {
                card.child(flowy_board::contract_progress_checklist(
                    theme, &self.i18n, progress,
                ))
            })
            .child(actions);

        let mut children: Vec<AnyElement> =
            vec![centered_stage_row(header.into_any_element())];

        if !caps.is_needs_verification
            && let Some(banner) =
                super::revision_controller::render_revision_status_banner(
                    self.revision_phase.as_ref(),
                    self.revision_retry_target.as_ref(),
                    root_session_id,
                    work_id,
                    &self.i18n,
                    theme,
                    &self.on_action,
                )
        {
            children.push(centered_stage_row(banner));
        }

        for (ix, item) in session_attns.iter().enumerate() {
            children.push(centered_stage_row(
                self.render_attention_card(ix, item, theme),
            ));
        }

        let highlight_target = self
            .highlighted_message
            .as_ref()
            .filter(|focus| {
                focus.root_session_id == root_session_id
                    && focus.work_id == work_id
            })
            .and_then(|focus| {
                resolve_work_stage_anchor(
                    lines,
                    &turn_status,
                    &focus.anchor,
                    &self.i18n,
                )
                .map(|resolved| (resolved.target, focus.epoch))
            });
        let scroll_target = self
            .pending_scroll_focus
            .as_ref()
            .filter(|focus| {
                focus.root_session_id == root_session_id
                    && focus.work_id == work_id
            })
            .and_then(|focus| {
                resolve_work_stage_anchor(
                    lines,
                    &turn_status,
                    &focus.anchor,
                    &self.i18n,
                )
                .map(|resolved| (resolved.target, focus.epoch))
            });

        self.rendered_focus_child.set(None);
        let turns = collect_step_turns(lines, &turn_status);
        self.push_communication_message_children(
            lines,
            &turns,
            highlight_target,
            scroll_target,
            theme,
            reduce_motion,
            &mut children,
        );

        children
    }

    fn render_attention_card(
        &self,
        index: usize,
        item: &AttentionItem,
        theme: theme::ResolvedTheme,
    ) -> AnyElement {
        let mut actions =
            div().flex().flex_wrap().items_center().gap(theme.space(6.));

        if !self.capabilities.is_needs_verification
            && item.kind == AttentionKind::PendingCard
            && item.capabilities.can_resolve_card
        {
            let target = crate::AttentionNavTarget::from_item(item);
            let on_open = Arc::clone(&self.on_action);
            actions = actions.child(
                theme::Button::new(
                    ("work-attn-locate", index as u64),
                    self.i18n.t("drawer.locate_card"),
                )
                .variant(theme::ControlVariant::Primary)
                .size(theme::ControlSize::Small)
                .on_click(move |_, window, cx| {
                    on_open(
                        WorkStageAction::OpenAttentionTarget(target.clone()),
                        window,
                        cx,
                    );
                }),
            );
        }

        if !self.capabilities.is_needs_verification
            && item.capabilities.can_retry_delivery
        {
            let sid = item.owner_session_id.clone();
            let sub = item.submission_id.clone();
            let rid = item.receipt_id.clone();
            let on_retry = Arc::clone(&self.on_action);
            actions = actions.child(
                theme::Button::new(
                    ("work-attn-retry-deliv", index as u64),
                    self.i18n.t("chat.attention_retry_delivery"),
                )
                .variant(theme::ControlVariant::Primary)
                .size(theme::ControlSize::Small)
                .on_click(move |_, window, cx| {
                    if let Some(receipt_id) = rid.as_deref() {
                        on_retry(
                            WorkStageAction::RetryDeadReceipt(
                                receipt_id.to_owned(),
                            ),
                            window,
                            cx,
                        );
                    } else {
                        on_retry(
                            WorkStageAction::RetryDelivery {
                                session_id: sid.clone(),
                                submission_id: sub.clone(),
                            },
                            window,
                            cx,
                        );
                    }
                }),
            );
        }

        if !self.capabilities.is_needs_verification
            && item.capabilities.can_retry_receipt
            && let Some(rid) = item.receipt_id.clone()
        {
            let on_retry = Arc::clone(&self.on_action);
            actions = actions.child(
                theme::Button::new(
                    ("work-attn-retry-rcpt", index as u64),
                    self.i18n.t("board.retry_dead_receipt"),
                )
                .variant(theme::ControlVariant::Secondary)
                .size(theme::ControlSize::Small)
                .on_click(move |_, window, cx| {
                    on_retry(
                        WorkStageAction::RetryDeadReceipt(rid.clone()),
                        window,
                        cx,
                    );
                }),
            );
        }

        let reason_text = if item.reason.trim().starts_with("notice.")
            || item.reason.trim().starts_with("chat.")
            || item.reason.trim().starts_with("verify.")
        {
            self.i18n.t(item.reason.trim())
        } else {
            crate::ports::redact_trace_text(item.reason.trim())
        };

        div()
            .id(("work-stage-attn", index as u64))
            .w_full()
            .p(theme.space(12.))
            .rounded(theme.radius_card())
            .border_1()
            .border_color(theme.status_attention().opacity(0.45))
            .bg(theme.card())
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .text_size(theme.caption_size())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.status_attention())
                    .child(crate::selectable::label(
                        self.i18n.t("drawer.reason_title"),
                    )),
            )
            .when(!reason_text.is_empty(), |card| {
                card.child(
                    div()
                        .text_size(theme.caption_size())
                        .text_color(theme.ink())
                        .whitespace_normal()
                        .child(crate::selectable::label(reason_text)),
                )
            })
            .child(actions)
            .into_any_element()
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "renders message cards directly into the scroll viewport child list"
    )]
    fn push_communication_message_children(
        &self,
        lines: &[ChatLine],
        turns: &[StepTurnGroup],
        highlight_target: Option<(WorkStageAnchorTarget, u64)>,
        scroll_target: Option<(WorkStageAnchorTarget, u64)>,
        theme: theme::ResolvedTheme,
        reduce_motion: bool,
        children: &mut Vec<AnyElement>,
    ) {
        let mut push_item = |target: Option<WorkStageAnchorTarget>,
                             card: AnyElement| {
            let child_idx = children.len();
            if let (Some(item_target), Some((wanted, epoch))) =
                (target, scroll_target)
                && item_target == wanted
            {
                self.rendered_focus_child.set(Some((epoch, child_idx)));
            }
            let node = if let (Some(item_target), Some((wanted, epoch))) =
                (target, highlight_target)
                && item_target == wanted
            {
                wrap_work_message_highlight(card, epoch, theme, reduce_motion)
            } else {
                card
            };
            children.push(centered_stage_row(node));
        };

        let mut visible_count = 0usize;
        let mut turn_idx = if !lines.is_empty()
            && !matches!(lines.first(), Some(ChatLine::User { .. }))
        {
            if let Some(turn_group) = turns.first()
                && !turn_group.steps.is_empty()
            {
                visible_count += 1;
                push_item(
                    Some(WorkStageAnchorTarget::SubstepGroup(0)),
                    super::substeps::render_folded_substeps(
                        0,
                        turn_group,
                        &self.expanded_substeps,
                        &self.i18n,
                        theme,
                        &self.on_action,
                    ),
                );
            }
            1usize
        } else {
            0usize
        };

        for (ix, line) in lines.iter().enumerate() {
            match line {
                ChatLine::User { .. }
                | ChatLine::Assistant { .. }
                | ChatLine::ArtifactText { .. }
                | ChatLine::AutomationResult { .. } => {
                    let Some(card) = Self::render_message_card(
                        ix,
                        line,
                        self.snapshot.as_ref().and_then(|s| s.streaming_row),
                        &self.scroll,
                        &self.i18n,
                        theme,
                    ) else {
                        continue;
                    };
                    visible_count += 1;
                    let scoped = div()
                        .id(gpui::ElementId::NamedInteger(
                            format!(
                                "work-message-{:?}",
                                (
                                    self.active_view.root_session_id(),
                                    self.active_view.work_id()
                                )
                            )
                            .into(),
                            ix as u64,
                        ))
                        .w_full()
                        .min_w_0()
                        .child(card);
                    push_item(
                        Some(WorkStageAnchorTarget::LineIndex(ix)),
                        scoped.into_any_element(),
                    );
                    if !matches!(line, ChatLine::User { .. }) {
                        continue;
                    }
                    if let Some(turn_group) = turns.get(turn_idx)
                        && !turn_group.steps.is_empty()
                    {
                        push_item(
                            Some(WorkStageAnchorTarget::SubstepGroup(turn_idx)),
                            super::substeps::render_folded_substeps(
                                turn_idx,
                                turn_group,
                                &self.expanded_substeps,
                                &self.i18n,
                                theme,
                                &self.on_action,
                            ),
                        );
                    }
                    turn_idx += 1;
                }
                ChatLine::Status { text } => {
                    visible_count += 1;
                    let label = if text.starts_with("chat.")
                        || text.starts_with("notice.")
                    {
                        self.i18n.t(text)
                    } else {
                        crate::ports::redact_trace_text(text)
                    };
                    push_item(
                        None,
                        div()
                            .id(("work-msg-status", ix as u64))
                            .text_size(theme.caption_size())
                            .text_color(theme.muted())
                            .child(crate::selectable::text(
                                ("work-status-body", ix),
                                label,
                            ))
                            .into_any_element(),
                    );
                }
                _ => {}
            }
        }

        if visible_count == 0 {
            push_item(
                None,
                div()
                    .p(theme.space(16.))
                    .rounded(theme.radius_card())
                    .border_1()
                    .border_color(theme.hairline())
                    .text_size(theme.caption_size())
                    .text_color(theme.muted())
                    .child(self.i18n.t("work_stage.empty_messages"))
                    .into_any_element(),
            );
        }
    }

    pub(crate) fn render_message_card(
        ix: usize,
        line: &ChatLine,
        streaming_row: Option<usize>,
        scroll: &ScrollHandle,
        i18n: &I18n,
        theme: theme::ResolvedTheme,
    ) -> Option<AnyElement> {
        let display = work_line_display_body(line, i18n)?;
        let from_router = matches!(line, ChatLine::User { .. });
        let (id, role_label, bg) = if from_router {
            (
                ("work-msg-user", ix),
                i18n.t("work_stage.router_role_label"),
                if theme.dark {
                    theme.output_soft().opacity(0.65)
                } else {
                    theme.card()
                },
            )
        } else {
            (
                ("work-msg-assistant", ix),
                i18n.t("work_stage.work_role_label"),
                theme.card(),
            )
        };
        let body = match line {
            ChatLine::Assistant { .. } | ChatLine::ArtifactText { .. } => {
                let scroll = scroll.clone();
                crate::feed::assistant_body(
                    ("work-body", ix),
                    &display,
                    streaming_row == Some(ix)
                        && matches!(line, ChatLine::Assistant { .. }),
                    None,
                    theme,
                    i18n,
                    move |delta| {
                        let mut offset = scroll.offset();
                        offset.y -= delta;
                        scroll.set_offset(offset);
                    },
                )
                .into_any_element()
            }
            _ => crate::selectable::text(("work-plain-body", ix), display)
                .into_any_element(),
        };
        Some(
            div()
                .id(id)
                .min_w_0()
                .w_full()
                .px(theme.space(16.))
                .py(theme.space(12.))
                .rounded(theme.radius_card())
                .border_1()
                .border_color(theme.hairline())
                .bg(bg)
                .flex()
                .flex_col()
                .gap(theme.space(8.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .text_size(theme.caption_size())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.muted())
                        .child(
                            if from_router {
                                theme::icons::workflow()
                            } else {
                                theme::icons::sparkles()
                            }
                            .size(px(14.))
                            .flex_none(),
                        )
                        .child(role_label),
                )
                .child(
                    div()
                        .w_full()
                        .min_w_0()
                        .text_size(theme.body_size())
                        .line_height(theme.multiline_line_height())
                        .text_color(theme.message_ink())
                        .whitespace_normal()
                        .child(body),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests;
