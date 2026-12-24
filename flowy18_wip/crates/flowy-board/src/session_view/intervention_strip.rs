//! Band 1 urgent-only intervention strip mounted when sessions carry
//! `NeedsApproval`, `DeliveryFailed`, or `ReceiptState::Dead` branches.

use flowy_agent::ReceiptState;
use flowy_studio_ports::{
    BranchPhase, ChildWorkDelegation, SessionBoardGroup, WorkBranchSummary,
};
use flowy_ui as theme;
use flowy_ui::prelude::*;
use flowy_ui::selectable;
use gpui::{AnyElement, Context, FontWeight, div, prelude::*, px};

use crate::view::{BoardEvent, BoardView};

impl BoardView {
    /// Returns true when a branch requires explicit human intervention
    /// (approval override/confirmation, delivery retry, or dead receipt retry).
    const fn is_urgent_intervention_branch(branch: &WorkBranchSummary) -> bool {
        matches!(
            branch.phase,
            BranchPhase::NeedsApproval { .. }
                | BranchPhase::DeliveryFailed
                | BranchPhase::Queued {
                    state: ReceiptState::Dead,
                    ..
                }
        )
    }

    /// On-demand bottom intervention strip mounted inside `topo_card` ONLY when
    /// genuine urgent blocking branches (`NeedsApproval` / `DeliveryFailed` /
    /// `ReceiptState::Dead`) exist across the session. Never depends on
    /// `selected_id` and never shows passive deliverable buttons (zero height
    /// jitter when switching nodes).
    pub(super) fn render_actionable_intervention_strip(
        &self,
        group: &SessionBoardGroup,
        works: &[&ChildWorkDelegation],
        cx: &Context<'_, Self>,
    ) -> Option<AnyElement> {
        let router_branches: Vec<&WorkBranchSummary> = group
            .branches
            .iter()
            .filter(|b| {
                let is_router_owned = b.owner_session_id.is_none()
                    || b.owner_session_id.as_deref()
                        == Some(group.session_id.as_str());
                is_router_owned && Self::is_urgent_intervention_branch(b)
            })
            .collect();

        let mut worker_entries: Vec<(
            &ChildWorkDelegation,
            Vec<&WorkBranchSummary>,
        )> = Vec::new();
        for worker in works {
            let matching: Vec<&WorkBranchSummary> = group
                .branches
                .iter()
                .filter(|b| {
                    b.owner_session_id.as_deref()
                        == Some(worker.session_id.as_str())
                        && Self::is_urgent_intervention_branch(b)
                })
                .collect();
            if !matching.is_empty() {
                worker_entries.push((worker, matching));
            }
        }

        if router_branches.is_empty() && worker_entries.is_empty() {
            return None;
        }

        let is_error_branch = |b: &&WorkBranchSummary| {
            matches!(
                b.phase,
                BranchPhase::DeliveryFailed
                    | BranchPhase::Queued {
                        state: ReceiptState::Dead,
                        ..
                    }
            )
        };
        let has_error_action = router_branches.iter().any(is_error_branch)
            || worker_entries
                .iter()
                .any(|(_, bs)| bs.iter().any(is_error_branch));

        let (strip_bg, strip_border, dot_color, text_color, heading) =
            if has_error_action {
                (
                    self.theme.viz_danger_bg(),
                    self.theme.danger().opacity(0.4),
                    self.theme.danger(),
                    self.theme.danger(),
                    self.t("board.state_error"),
                )
            } else {
                (
                    self.theme.viz_warn_bg(),
                    self.theme.viz_warn().opacity(0.45),
                    self.theme.status_attention(),
                    self.theme.viz_warn_ink(),
                    self.t("board.state_needs_approval"),
                )
            };

        let mut actions = div().flex().flex_wrap().items_center().gap(px(6.));
        if !router_branches.is_empty() {
            actions = self.append_branch_actions(
                actions,
                group,
                &router_branches,
                None,
                cx,
            );
        }
        for (worker, branches) in &worker_entries {
            actions = self.append_branch_actions(
                actions,
                group,
                branches,
                Some(worker),
                cx,
            );
        }

        Some(
            div()
                .id("board-intervention-strip")
                .w_full()
                .px(px(10.))
                .py(px(8.))
                .rounded(self.theme.radius_control())
                .border_1()
                .border_color(strip_border)
                .bg(strip_bg)
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(7.))
                        .child(
                            div()
                                .size(px(7.))
                                .flex_none()
                                .rounded(self.theme.radius_pill())
                                .bg(dot_color),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .text_size(self.theme.caption_size())
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(text_color)
                                .child(selectable::label(heading)),
                        ),
                )
                .child(actions)
                .into_any_element(),
        )
    }

    /// Shared wired urgent intervention branch actions (Approve/Override,
    /// Review in chat fallback, Retry Delivery, Retry Dead Receipt).
    fn append_branch_actions(
        &self,
        mut actions: gpui::Div,
        group: &SessionBoardGroup,
        branches: &[&WorkBranchSummary],
        child_worker: Option<&ChildWorkDelegation>,
        cx: &Context<'_, Self>,
    ) -> gpui::Div {
        let id_salt: u64 = child_worker.map_or(1_000, |w| {
            w.session_id.bytes().fold(0_u64, |acc, b| {
                acc.wrapping_mul(131).wrapping_add(u64::from(b))
            })
        });
        let mut has_delivery_retry = false;

        for (b_idx, branch) in branches.iter().enumerate() {
            let key_idx = id_salt.wrapping_add(b_idx as u64);
            let owner_sid = branch
                .owner_session_id
                .as_deref()
                .or_else(|| child_worker.map(|w| w.session_id.as_str()))
                .unwrap_or(group.session_id.as_str())
                .to_owned();

            match &branch.phase {
                BranchPhase::NeedsApproval {
                    report_id,
                    artifact_path,
                    ..
                } if !report_id.trim().is_empty() => {
                    let ack_toggle = format!("{report_id}:{artifact_path}");
                    let acked = self.board_state.override_ack_key.as_deref()
                        == Some(ack_toggle.as_str());
                    let overriding =
                        self.data.overriding_reports.contains(report_id);
                    let rid_confirm = report_id.clone();
                    let apath_confirm = artifact_path.clone();
                    let owner_confirm = owner_sid;

                    actions = actions
                        .child(
                            theme::Button::new(
                                ("board-override-ack", key_idx),
                                if acked {
                                    self.t("board.action_override_armed")
                                } else {
                                    self.t("board.action_override_arm")
                                },
                            )
                            .variant(theme::ControlVariant::Secondary)
                            .size(theme::ControlSize::Small)
                            .on_click(cx.listener(
                                move |board, _, _, cx| {
                                    if board
                                        .board_state
                                        .override_ack_key
                                        .as_deref()
                                        == Some(ack_toggle.as_str())
                                    {
                                        board.board_state.override_ack_key =
                                            None;
                                    } else {
                                        board.board_state.override_ack_key =
                                            Some(ack_toggle.clone());
                                    }
                                    cx.notify();
                                },
                            )),
                        )
                        .child(
                            theme::Button::new(
                                ("board-override-confirm", key_idx),
                                self.t("board.action_approve_release"),
                            )
                            .variant(theme::ControlVariant::Primary)
                            .size(theme::ControlSize::Small)
                            .disabled(!acked)
                            .loading(overriding)
                            .on_click(cx.listener(
                                move |_, _, _, cx| {
                                    cx.emit(
                                        BoardEvent::ConfirmOverrideForSession {
                                            owner_session_id: owner_confirm
                                                .clone(),
                                            report_id: rid_confirm.clone(),
                                            artifact_path: apath_confirm
                                                .clone(),
                                        },
                                    );
                                },
                            )),
                        );
                }
                BranchPhase::NeedsApproval { .. } => {
                    if let Some(worker) = child_worker {
                        let root_chat = group.session_id.clone();
                        let wid_chat = worker.session_id.clone();
                        let title_chat = worker.title.clone();
                        actions = actions.child(
                            theme::Button::new(
                                ("board-open-approval-chat", key_idx),
                                self.t("board.action_confirm_in_chat"),
                            )
                            .variant(theme::ControlVariant::Primary)
                            .size(theme::ControlSize::Small)
                            .on_click(cx.listener(
                                move |_, _, _, cx| {
                                    cx.emit(
                                        BoardEvent::OpenChildWorkInParent {
                                            root_session_id: root_chat.clone(),
                                            work_id: wid_chat.clone(),
                                            title: title_chat.clone(),
                                        },
                                    );
                                },
                            )),
                        );
                    } else if !group.is_synthetic() {
                        let sid_chat = group.session_id.clone();
                        actions = actions.child(
                            theme::Button::new(
                                ("board-open-approval-chat", key_idx),
                                self.t("board.action_confirm_in_chat"),
                            )
                            .variant(theme::ControlVariant::Primary)
                            .size(theme::ControlSize::Small)
                            .on_click(cx.listener(
                                move |_, _, _, cx| {
                                    cx.emit(BoardEvent::OpenSession(
                                        sid_chat.clone(),
                                    ));
                                },
                            )),
                        );
                    }
                }
                BranchPhase::DeliveryFailed if !has_delivery_retry => {
                    has_delivery_retry = true;
                    let retry_sid = owner_sid;
                    let retrying = self.data.retrying_delivery;
                    actions = actions.child(
                        theme::Button::new(
                            ("board-retry-delivery", key_idx),
                            self.t("chat.retry_delivery"),
                        )
                        .variant(theme::ControlVariant::Primary)
                        .size(theme::ControlSize::Small)
                        .loading(retrying)
                        .on_click(cx.listener(
                            move |_, _, _, cx| {
                                cx.emit(BoardEvent::RetryDeliveryForSession {
                                    session_id: retry_sid.clone(),
                                });
                            },
                        )),
                    );
                }
                BranchPhase::Queued {
                    receipt_id,
                    state: ReceiptState::Dead,
                } => {
                    let rid_retry = receipt_id.clone();
                    let retrying =
                        self.data.retrying_receipts.contains(receipt_id);
                    actions = actions.child(
                        theme::Button::new(
                            ("board-retry-receipt", key_idx),
                            self.t("board.retry_dead_receipt"),
                        )
                        .variant(theme::ControlVariant::Primary)
                        .size(theme::ControlSize::Small)
                        .loading(retrying)
                        .on_click(cx.listener(
                            move |_, _, _, cx| {
                                cx.emit(BoardEvent::RetryDeadReceipt(
                                    rid_retry.clone(),
                                ));
                            },
                        )),
                    );
                }
                _ => {}
            }
        }

        actions
    }
}
