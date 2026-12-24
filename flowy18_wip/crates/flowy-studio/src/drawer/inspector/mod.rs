//! Read-only work inspector tab inside the right-hand workbench drawer:
//! session/worker status summary, compact in-place sibling switcher pills,
//! attention reason cards, queued receipt inspection, and turn-grouped steps.

mod sections;

use flowy_agent::{ReceiptState, TurnStatus};
use flowy_ui as theme;
use flowy_ui::prelude::*;
use gpui::{
    AnyElement, Context, FontWeight, SharedString, Window, div, prelude::*, px,
};

use crate::drawer::shell_view::effective_motion_policy;
use crate::drawer::workbench::WorkbenchDrawer;

/// What a `WorkInspector` slot displays when inspecting a
/// delegated work session or queued receipt without leaving the active chat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InspectedWork {
    Session { id: String, title: String },
    Receipt(Box<flowy_agent::AcceptedMessage>),
}

impl InspectedWork {
    #[must_use]
    pub fn tab_id(&self) -> String {
        match self {
            Self::Session { id, .. } => id.clone(),
            Self::Receipt(receipt) => receipt.id.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct InspectorBadgeInput<'a> {
    pub is_running: bool,
    pub has_pending_cards: bool,
    pub needs_attention: bool,
    pub receipt_state: Option<ReceiptState>,
    pub turn_status: &'a TurnStatus,
    pub has_verified_pass: bool,
    pub has_deliverables: bool,
}

impl WorkbenchDrawer {
    pub fn work_inspector_view(
        &self,
        work: &InspectedWork,
        show_siblings: bool,
        window: &mut Window,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        match work {
            InspectedWork::Session { id, title } => {
                self.inspect_session_view(id, title, show_siblings, window, cx)
            }
            InspectedWork::Receipt(receipt) => {
                self.inspect_receipt_view(receipt, cx)
            }
        }
    }

    #[cfg(test)]
    pub const fn session_badge_spec_key(
        is_running: bool,
        has_pending_cards: bool,
        needs_attention: bool,
    ) -> (&'static str, &'static str) {
        if is_running {
            ("running", "chat.bg_task_running")
        } else if has_pending_cards {
            ("awaiting_approval", "board.state_needs_approval")
        } else if needs_attention {
            ("error", "chat.status_error")
        } else {
            ("completed", "chat.status_completed")
        }
    }

    pub const fn session_inspector_badge_spec_key(
        input: InspectorBadgeInput<'_>,
    ) -> (&'static str, &'static str) {
        if input.is_running {
            ("running", "chat.bg_task_running")
        } else if input.has_pending_cards {
            ("awaiting_approval", "board.state_needs_approval")
        } else if input.needs_attention {
            ("error", "chat.status_error")
        } else if matches!(input.receipt_state, Some(ReceiptState::Retrying)) {
            ("retrying", "board.receipt_retrying")
        } else if matches!(input.receipt_state, Some(ReceiptState::Queued)) {
            ("queued", "chat.bg_work_queued")
        } else if matches!(input.turn_status, TurnStatus::Stopped) {
            ("stopped", "chat.status_stopped")
        } else if input.has_verified_pass {
            ("passed", "verify.card.passed")
        } else if input.has_deliverables {
            ("delivered", "chat.status_delivered")
        } else if matches!(input.turn_status, TurnStatus::Completed) {
            ("completed", "chat.status_completed")
        } else {
            ("idle", "chat.status_idle")
        }
    }

    pub fn inspect_session_view(
        &self,
        id: &str,
        title: &str,
        show_siblings: bool,
        window: &mut Window,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let policy = effective_motion_policy(self.theme.motion_policy(), cx);
        let (snap, pending, streaming) = self
            .agent
            .session_inspector_snapshot_with_tail(id, show_siblings);
        if snap.role == flowy_agent::SessionRole::Worker
            && self.agent.active_session_id().as_deref()
                != Some(&snap.root_session_id)
        {
            return div()
                .child(self.t("notice.work_cross_root_blocked"))
                .into_any_element();
        }
        let is_running = snap.is_running;
        let has_pending_cards = snap.has_pending_cards;
        let root_id = snap.root_session_id;
        let sibling_works = snap.sibling_works;
        let session_attentions = snap.session_all_attentions;
        let needs_attention =
            session_attentions.iter().any(|(_, dismissed)| !dismissed);
        let session_attns: Vec<(flowy_agent::AttentionItem, bool)> =
            session_attentions
                .into_iter()
                .filter(|(item, _)| item.owner_session_id == id)
                .collect();
        let active_nv = session_attns.iter().any(|(item, dismissed)| {
            !*dismissed
                && matches!(
                    item.kind,
                    flowy_agent::AttentionKind::NeedsVerification
                        | flowy_agent::AttentionKind::LegacyCardlessWaiting
                        | flowy_agent::AttentionKind::Partial
                )
        });
        let lines = snap.lines;
        let turn_status = snap.turn_status;
        let work_status = snap.work_status;
        let receipt_state = self
            .host
            .visible_receipts
            .iter()
            .filter(|(receipt, _)| {
                receipt.target_session_id.as_deref() == Some(id)
                    || receipt.session_hint.as_deref() == Some(id)
            })
            .map(|(_, st)| *st)
            .max_by_key(|st| match st {
                ReceiptState::Dead => 5,
                ReceiptState::Quarantined => 4,
                ReceiptState::Retrying => 3,
                ReceiptState::Running => 2,
                ReceiptState::Queued => 1,
                ReceiptState::Completed | ReceiptState::Cancelled => 0,
            })
            .or_else(|| work_status.as_ref().and_then(|s| s.receipt_state));
        let work_progress = work_status
            .as_ref()
            .and_then(crate::ports::WorkContractProgress::from_status)
            .or_else(|| {
                self.host.board_work_progress.by_session.get(id).cloned()
            });
        let (has_verified_pass, has_override_or_failure) =
            crate::feed::session_verification_summary(&lines);
        let has_deliverables = work_progress
            .as_ref()
            .is_some_and(|p| p.delivered_count > 0)
            || work_status
                .as_ref()
                .is_some_and(|w| !w.delivered_artifact_ids.is_empty());
        let locate_id = id.to_owned();
        let stop_id = id.to_owned();
        let trace_id = id.to_owned();

        let show_nv_badge = !is_running && !has_pending_cards && active_nv;
        let (badge_kind, badge_key) = if show_nv_badge {
            let active_item =
                session_attns.iter().find(|(_, dismissed)| !*dismissed);
            let nv_key = match active_item.map(|(item, _)| item.kind) {
                Some(flowy_agent::AttentionKind::LegacyCardlessWaiting) => {
                    "notice.legacy_waiting_no_card"
                }
                Some(flowy_agent::AttentionKind::Partial) => {
                    "chat.status_partial"
                }
                _ => "chat.status_needs_verification",
            };
            ("retrying", nv_key)
        } else {
            Self::session_inspector_badge_spec_key(InspectorBadgeInput {
                is_running,
                has_pending_cards,
                needs_attention: needs_attention || has_override_or_failure,
                receipt_state,
                turn_status: &turn_status,
                has_verified_pass: has_verified_pass
                    && !has_override_or_failure,
                has_deliverables,
            })
        };
        let status_badge = match badge_kind {
            "running" => theme::StatusPill::new(self.t(badge_key))
                .active()
                .leading(crate::motion::live_dot(
                    "inspector-running-dot",
                    self.theme.status_active(),
                    policy,
                )),
            "awaiting_approval" | "retrying" => {
                theme::StatusPill::new(self.t(badge_key)).warning()
            }
            "error" => theme::StatusPill::new(self.t(badge_key)).danger(),
            "completed" => theme::StatusPill::new(self.t(badge_key))
                .colors(self.theme.canvas().opacity(0.), self.theme.muted())
                .px(px(0.))
                .font_weight(FontWeight::NORMAL)
                .leading(
                    theme::icons::check()
                        .size(px(11.))
                        .text_color(self.theme.status_verified()),
                ),
            "passed" => theme::StatusPill::new(self.t(badge_key)).success(),
            "delivered" => theme::StatusPill::new(self.t(badge_key)).active(),
            _ => theme::StatusPill::new(self.t(badge_key)),
        };
        let is_member = id != root_id;
        let root_for_locate = root_id;

        // Compact in-place sibling switcher reusing the work inspector.
        let sibling_switcher = (sibling_works.len() > 1).then(|| {
            let mut pills = div()
                .id("work-inspector-siblings")
                .w_full()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(4.));
            for (ix, sibling) in sibling_works.iter().enumerate() {
                let active = sibling.work_id == id;
                let sib_title = self.clean_public_task_title(
                    &sibling.title,
                    "chat.bg_task_running",
                );
                let sib_id = sibling.work_id.clone();
                let open_title = sib_title.clone();
                pills = pills.child(theme::motion::navigation_hover(
                    ("sibling-ink", ix as u64),
                    theme::interactive(
                        ("work-inspector-sibling", ix as u64),
                        SharedString::from(sib_title.clone()),
                        &self.theme,
                    )
                    .px(self.theme.space(8.))
                    .py(px(3.))
                    .relative()
                    .border_1()
                    .border_color(self.theme.hairline().opacity(0.))
                    .when(active, |row| {
                        row.child(
                            div()
                                .absolute()
                                .bottom_0()
                                .left(px(8.))
                                .right(px(8.))
                                .h(px(1.))
                                .bg(self.theme.ink().opacity(0.7)),
                        )
                    })
                    .bg(if active {
                        self.theme.soft()
                    } else {
                        self.theme.canvas()
                    })
                    .text_xs()
                    .font_weight(if active {
                        FontWeight::MEDIUM
                    } else {
                        FontWeight::NORMAL
                    })
                    .text_color(if active {
                        self.theme.selected_ink()
                    } else {
                        self.theme.muted()
                    })
                    .cursor_pointer()
                    .child(crate::ports::clip_label(&sib_title, 20))
                    .on_click(cx.listener(
                        move |drawer, _, _, cx| {
                            drawer.open_work_inspector(
                                InspectedWork::Session {
                                    id: sib_id.clone(),
                                    title: open_title.clone(),
                                },
                                cx,
                            );
                        },
                    )),
                    self.theme,
                    active,
                    policy,
                ));
            }
            pills
        });

        let focus = self
            .inspector_anchor
            .as_ref()
            .filter(|(session, _)| session == id)
            .and_then(|(_, anchor)| {
                crate::work_stage::resolve_work_stage_anchor(
                    &lines,
                    &turn_status,
                    anchor,
                    &self.i18n,
                )
            });
        let mut messages = Vec::new();
        let mut focused_message = None;
        if is_member {
            for (index, line) in lines.iter().chain(&pending).enumerate() {
                if let Some(card) = crate::work_stage::timeline::WorkStageCanvasView::render_message_card(
                    index, line, streaming, &self.inspector_scroll, &self.i18n, self.theme
                ) {
                    if focus.as_ref().is_some_and(|f| f.target == crate::work_stage::WorkStageAnchorTarget::LineIndex(index)) {
                        focused_message = Some(
                            div()
                                .id("inspector-message-anchor")
                                .debug_selector(|| "inspector-message-anchor".to_owned())
                                .border_1()
                                .border_color(self.theme.focus_ring())
                                .child(card)
                        );
                    } else {
                        messages.push(card);
                    }
                }
            }
        }
        let steps_col =
            self.structured_steps_view(id, &lines, is_running, window, cx);

        div()
            .w_full()
            .p(self.theme.space(12.))
            .flex()
            .flex_col()
            .gap(self.theme.space(12.))
            .children(focused_message)
            .when(is_member, |col| {
                col.child(
                    div()
                        .text_xs()
                        .text_color(self.theme.muted())
                        .child(self.t("drawer.work_read_only")),
                )
            })
            .children(sibling_switcher)
            .child(
                div()
                    .w_full()
                    .p(self.theme.space(12.))
                    .relative()
                    .border_1()
                    .border_color(self.theme.hairline().opacity(0.))
                    .child(div().absolute().bottom_0().left_0().right_0().h(px(1.)).bg(self.theme.hairline()))
                    .flex()
                    .flex_col()
                    .gap(self.theme.space(8.))
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(self.theme.space(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(self.theme.ink())
                                    .whitespace_normal()
                                    .child(crate::selectable::label(
                                        crate::ports::redact_trace_text(title),
                                    )),
                            )
                            .child(status_badge),
                    )
                    .when_some(work_progress.as_ref(), |card, progress| {
                        card.child(flowy_board::contract_progress_checklist(
                            self.theme, &self.i18n, progress,
                        ))
                    })
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(self.theme.space(8.))
                            .when(is_running && !active_nv, |row| {
                                row.child(
                                    theme::Button::new(
                                        "work-inspector-stop",
                                        self.t("drawer.work_stop"),
                                    )
                                    .variant(theme::ControlVariant::Ghost)
                                    .size(theme::ControlSize::Small)
                                    .on_click(cx.listener(
                                        move |_drawer, _, _, cx| {
                                            cx.emit(
                                                crate::drawer::DrawerEvent::StopSessionTurn {
                                                    session_id: stop_id.clone(),
                                                },
                                            );
                                        },
                                    )),
                                )
                            })
                            .when(has_pending_cards && !is_running, |row| {
                                row.child(
                                    theme::Button::new(
                                        "work-inspector-locate-card",
                                        self.t("drawer.locate_card"),
                                    )
                                    .variant(theme::ControlVariant::Primary)
                                    .size(theme::ControlSize::Small)
                                    .on_click(cx.listener(
                                        move |drawer, _, _, cx| {
                                            let card_id = drawer
                                                .agent
                                                .root_pending_cards(
                                                    &root_for_locate,
                                                )
                                                .into_iter()
                                                .find(|r| {
                                                    r.owner_session_id
                                                        == locate_id
                                                })
                                                .map(|r| {
                                                    r.card.card_id().to_owned()
                                                });
                                            cx.emit(
                                                crate::drawer::DrawerEvent::OpenAttentionTarget(
                                                    crate::AttentionNavTarget {
                                                        root_session_id:
                                                            root_for_locate
                                                                .clone(),
                                                        owner_session_id: Some(
                                                            locate_id.clone(),
                                                        ),
                                                        card_id,
                                                        receipt_id: None,
                                                        event_key: None,
                                                        fallback_title: None,
                                                    },
                                                ),
                                            );
                                        },
                                    )),
                                )
                            })
                            .child(
                                theme::Button::new(
                                    "work-inspector-trace",
                                    self.t("drawer.quick_trace"),
                                )
                                .variant(theme::ControlVariant::Ghost)
                                .size(theme::ControlSize::Small)
                                .icon(theme::icons::sliders_horizontal())
                                .on_click(
                                    cx.listener(move |_drawer, _, _, cx| {
                                        cx.emit(
                                            crate::drawer::DrawerEvent::PopoutTraceModal(
                                                trace_id.clone(),
                                            ),
                                        );
                                    }),
                                ),
                            ),
                    ),
            )
            .children(
                session_attns
                    .into_iter()
                    .filter(|(item, _)| {
                        item.kind != flowy_agent::AttentionKind::PendingCard
                    })
                    .enumerate()
                    .map(|(idx, (item, dismissed))| {
                        self.inspector_attention_detail_card(
                            ("work-inspector-attn", idx as u64),
                            &item,
                            dismissed,
                            cx,
                        )
                    }),
            )
            .children(steps_col)
            .children(messages)
            .into_any_element()
    }
}
