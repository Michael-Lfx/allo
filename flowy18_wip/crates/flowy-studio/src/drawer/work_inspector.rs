//! Single-slot work inspector tab inside the right-hand workbench drawer:
//! session/worker status summary, compact in-place sibling switcher pills,
//! attention reason cards, queued receipt inspection, and turn-grouped steps.

use flowy_agent::{ReceiptState, TurnStatus};
use flowy_ui as theme;
use flowy_ui::status_pill;
use gpui::{
    AnyElement, Context, FontWeight, SharedString, Window, div, prelude::*, px,
};

use crate::drawer::shell::effective_motion_policy;
use crate::panel::StudioPanel;

/// What the single reusable `WorkInspector` slot displays when inspecting a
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

impl StudioPanel {
    pub(in crate::drawer) fn work_inspector_view(
        &self,
        work: &InspectedWork,
        show_open_session: bool,
        window: &mut Window,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        match work {
            InspectedWork::Session { id, title } => self.inspect_session_view(
                id,
                title,
                show_open_session,
                window,
                cx,
            ),
            InspectedWork::Receipt(receipt) => {
                self.inspect_receipt_view(receipt, cx)
            }
        }
    }

    #[cfg(test)]
    pub(crate) const fn session_badge_spec_key(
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

    pub(in crate::drawer) fn inspect_session_view(
        &self,
        id: &str,
        title: &str,
        show_open_session: bool,
        window: &mut Window,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let policy = effective_motion_policy(self.theme.motion_policy(), cx);
        let is_running = self.agent.busy_session_ids().iter().any(|s| s == id);
        let has_pending_cards = self.agent.session_has_pending_cards(id);
        let root_id = self.agent.root_session_id(id);
        let sibling_works = if show_open_session
            && self.agent.session_role(&root_id)
                == flowy_agent::SessionRole::Router
        {
            self.agent.child_works(&root_id)
        } else {
            Vec::new()
        };
        let session_attentions = self.agent.session_all_attention_items(id);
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
        let lines = self.agent.session_lines(id);
        let turn_status = self.agent.session_status(id);
        let work_status = self.agent.session_work_status(id);
        let receipt_state = self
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
                self.board_snapshot
                    .sessions
                    .iter()
                    .find(|group| group.session_id == id)
                    .and_then(|group| group.session_contract.clone())
            });
        let (has_verified_pass, has_override_or_failure) =
            crate::feed::session_verification_summary(&lines);
        let has_deliverables = work_progress
            .as_ref()
            .is_some_and(|p| p.delivered_count > 0)
            || work_status
                .as_ref()
                .is_some_and(|w| !w.delivered_artifact_ids.is_empty());
        let open_id = id.to_owned();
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
            "running" => status_pill(
                self.theme.status_active_bg(),
                self.theme.status_active(),
                self.t(badge_key),
                Some(crate::motion::live_dot(
                    "inspector-running-dot",
                    self.theme.status_active(),
                    policy,
                )),
            ),
            "awaiting_approval" | "retrying" => status_pill(
                self.theme.status_attention_bg(),
                self.theme.status_attention(),
                self.t(badge_key),
                None,
            ),
            "error" => status_pill(
                self.theme.danger_bg(),
                self.theme.danger(),
                self.t(badge_key),
                None,
            ),
            "passed" => status_pill(
                self.theme.status_verified_bg(),
                self.theme.status_verified(),
                self.t(badge_key),
                None,
            ),
            "delivered" => status_pill(
                self.theme.status_active_bg(),
                self.theme.status_active(),
                self.t(badge_key),
                None,
            ),
            _ => status_pill(
                self.theme.soft(),
                self.theme.muted(),
                self.t(badge_key),
                None,
            ),
        };
        let root_for_locate = root_id;

        // Compact in-place sibling switcher reusing the single WorkInspector slot.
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
                pills = pills.child(
                    theme::interactive(
                        ("work-inspector-sibling", ix as u64),
                        SharedString::from(sib_title.clone()),
                        &self.theme,
                    )
                    .px(self.theme.space(8.))
                    .py(px(3.))
                    .rounded(self.theme.radius_pill())
                    .border_1()
                    .border_color(if active {
                        self.theme.control_border_hover()
                    } else {
                        self.theme.hairline()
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
                        self.theme.ink()
                    } else {
                        self.theme.muted()
                    })
                    .cursor_pointer()
                    .hover(|s| s.bg(self.theme.soft()))
                    .child(crate::ports::clip_label(&sib_title, 20))
                    .on_click(cx.listener(
                        move |panel, _, _, cx| {
                            panel.open_work_inspector(
                                InspectedWork::Session {
                                    id: sib_id.clone(),
                                    title: open_title.clone(),
                                },
                                cx,
                            );
                        },
                    )),
                );
            }
            pills
        });

        let steps_col =
            self.structured_steps_view(id, &lines, is_running, window, cx);

        div()
            .w_full()
            .p(self.theme.space(12.))
            .flex()
            .flex_col()
            .gap(self.theme.space(12.))
            .children(sibling_switcher)
            .child(
                div()
                    .w_full()
                    .p(self.theme.space(12.))
                    .rounded(self.theme.radius_card())
                    .border_1()
                    .border_color(self.theme.hairline())
                    .bg(self.theme.canvas())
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
                        card.child(self.contract_progress_checklist(progress))
                    })
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(self.theme.space(8.))
                            .when(is_running, |row| {
                                row.child(
                                    theme::Button::new(
                                        "work-inspector-stop",
                                        self.t("drawer.work_stop"),
                                    )
                                    .variant(theme::ControlVariant::Ghost)
                                    .size(theme::ControlSize::Small)
                                    .render(
                                        &self.theme,
                                        cx.listener(move |panel, _, _, cx| {
                                            panel.stop_session_turn(
                                                &stop_id, cx,
                                            );
                                        }),
                                    ),
                                )
                            })
                            .when(show_open_session, |row| {
                                row.child(
                                    theme::Button::new(
                                        "work-inspector-open",
                                        self.t("drawer.work_open_session"),
                                    )
                                    .variant(theme::ControlVariant::Secondary)
                                    .size(theme::ControlSize::Small)
                                    .trailing_icon(
                                        theme::icons::arrow_up_right()
                                            .size(px(12.)),
                                    )
                                    .render(
                                        &self.theme,
                                        cx.listener(move |panel, _, _, cx| {
                                            let root_id = panel
                                                .agent
                                                .root_session_id(&open_id);
                                            panel.open_session(&root_id, cx);
                                            panel.close_drawer(cx);
                                        }),
                                    ),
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
                                    .render(
                                        &self.theme,
                                        cx.listener(move |panel, _, _, cx| {
                                            let card_id = panel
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
                                            panel.open_attention_target(
                                                crate::work_actions::AttentionNavTarget {
                                                    root_session_id: root_for_locate.clone(),
                                                    owner_session_id: Some(locate_id.clone()),
                                                    card_id,
                                                    receipt_id: None,
                                                    event_key: None,
                                                    fallback_title: None,
                                                },
                                                cx,
                                            );
                                        }),
                                    ),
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
                                .render(
                                    &self.theme,
                                    cx.listener(move |panel, _, _, cx| {
                                        panel.open_session_trace_modal(
                                            trace_id.clone(),
                                            cx,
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
            .child(steps_col)
            .into_any_element()
    }

    pub(crate) fn inspector_attention_detail_card(
        &self,
        id: (&'static str, u64),
        item: &flowy_agent::AttentionItem,
        dismissed: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let is_err = item.severity == flowy_agent::AttentionSeverity::Error;
        let fg = if is_err {
            self.theme.danger()
        } else {
            self.theme.status_attention()
        };
        let reason_text = if item.reason.trim().starts_with("notice.")
            || item.reason.trim().starts_with("chat.")
            || item.reason.trim().starts_with("verify.")
        {
            self.t(item.reason.trim())
        } else {
            crate::ports::redact_trace_text(item.reason.trim())
        };
        let hint_text = match item.kind {
            flowy_agent::AttentionKind::NeedsVerification => {
                Some(self.t("chat.attention_blocked_hint"))
            }
            flowy_agent::AttentionKind::LegacyCardlessWaiting => {
                Some(self.t("notice.legacy_waiting_detail"))
            }
            _ if item.capabilities.retry_blocked_reason
                == Some("notice.retry_deterministic_blocked") =>
            {
                Some(self.t("chat.attention_deterministic_hint"))
            }
            _ => None,
        };
        let dismiss_sid = item.root_session_id.clone();
        let dismiss_key = item.event_key.clone();
        let dismiss_busy = self.dismissing_attentions.contains(&item.event_key);
        let retry_rid = item.receipt_id.clone();
        let retry_deliv_receipt = retry_rid.clone();
        let retry_deliv_sid = item.owner_session_id.clone();
        let retry_submission_id = item.submission_id.clone();
        let revise_root = item.root_session_id.clone();
        let revise_wid = item.owner_session_id.clone();
        let revise_title = crate::ports::redact_trace_text(item.title.trim());

        div()
            .id(id)
            .debug_selector(|| "work-inspector-reason-card".to_owned())
            .w_full()
            .p(self.theme.space(12.))
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(fg.opacity(0.45))
            .bg(self.theme.canvas())
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(fg)
                    .child(crate::selectable::text(
                        ("wi-reason-title", id.1),
                        self.t("drawer.reason_title"),
                    )),
            )
            .when(!reason_text.is_empty(), |card| {
                card.child(
                    div()
                        .text_xs()
                        .text_color(self.theme.ink())
                        .whitespace_normal()
                        .child(crate::selectable::text(
                            ("wi-reason-body", id.1),
                            reason_text,
                        )),
                )
            })
            .when_some(hint_text, |card, hint| {
                card.child(
                    div().text_xs().text_color(fg).whitespace_normal().child(
                        crate::selectable::text(("wi-reason-hint", id.1), hint),
                    ),
                )
            })
            .when(!item.known_results.is_empty(), |card| {
                let text = item
                    .known_results
                    .iter()
                    .map(|s| crate::ports::redact_trace_text(s))
                    .collect::<Vec<_>>()
                    .join(", ");
                card.child(
                    div()
                        .text_xs()
                        .text_color(self.theme.muted())
                        .whitespace_normal()
                        .child(crate::selectable::text(
                            ("wi-reason-known", id.1),
                            format!(
                                "{}: {text}",
                                self.t("chat.attention_known_results")
                            ),
                        )),
                )
            })
            .when(!item.missing_items.is_empty(), |card| {
                let text = item
                    .missing_items
                    .iter()
                    .map(|s| crate::ports::redact_trace_text(s))
                    .collect::<Vec<_>>()
                    .join(", ");
                card.child(
                    div()
                        .text_xs()
                        .text_color(self.theme.muted())
                        .whitespace_normal()
                        .child(crate::selectable::text(
                            ("wi-reason-missing", id.1),
                            format!(
                                "{}: {text}",
                                self.t("chat.attention_missing_items")
                            ),
                        )),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.))
                    .when(!dismissed && item.capabilities.can_dismiss, |row| {
                        row.child(
                            theme::Button::new(
                                ("wi-dismiss", id.1),
                                self.t("chat.attention_dismiss"),
                            )
                            .variant(theme::ControlVariant::Ghost)
                            .size(theme::ControlSize::Small)
                            .disabled(dismiss_busy)
                            .render(
                                &self.theme,
                                cx.listener(move |panel, _, _, cx| {
                                    panel.dismiss_attention(
                                        dismiss_sid.clone(),
                                        dismiss_key.clone(),
                                        cx,
                                    );
                                }),
                            ),
                        )
                    })
                    .when(item.capabilities.can_revise, |row| {
                        row.child(
                            theme::Button::new(
                                ("wi-revise", id.1),
                                self.t("chat.bg_work_revise"),
                            )
                            .variant(theme::ControlVariant::Secondary)
                            .size(theme::ControlSize::Small)
                            .render(
                                &self.theme,
                                cx.listener(move |panel, _, _, cx| {
                                    panel.begin_work_revision(
                                        &revise_root,
                                        &revise_wid,
                                        revise_title.clone(),
                                        cx,
                                    );
                                }),
                            ),
                        )
                    })
                    .when(item.capabilities.can_retry_delivery, |row| {
                        row.child(
                            theme::Button::new(
                                ("wi-retry-deliv", id.1),
                                self.t("chat.attention_retry_delivery"),
                            )
                            .variant(theme::ControlVariant::Primary)
                            .size(theme::ControlSize::Small)
                            .render(
                                &self.theme,
                                cx.listener(move |panel, _, _, cx| {
                                    if let Some(receipt) =
                                        retry_deliv_receipt.as_deref()
                                    {
                                        panel.retry_dead_receipt(receipt, cx);
                                    } else {
                                        panel.retry_delivery_for_session(
                                            &retry_deliv_sid,
                                            retry_submission_id.clone(),
                                            cx,
                                        );
                                    }
                                }),
                            ),
                        )
                    })
                    .when_some(
                        retry_rid
                            .filter(|_| item.capabilities.can_retry_receipt),
                        |row, rid| {
                            let variant =
                                if item.capabilities.can_retry_delivery {
                                    theme::ControlVariant::Secondary
                                } else {
                                    theme::ControlVariant::Primary
                                };
                            row.child(
                                theme::Button::new(
                                    ("wi-retry-rcpt", id.1),
                                    self.t("board.retry_dead_receipt"),
                                )
                                .variant(variant)
                                .size(theme::ControlSize::Small)
                                .render(
                                    &self.theme,
                                    cx.listener(move |panel, _, _, cx| {
                                        panel.retry_dead_receipt(&rid, cx);
                                    }),
                                ),
                            )
                        },
                    ),
            )
            .into_any_element()
    }

    fn inspect_receipt_view(
        &self,
        receipt: &flowy_agent::AcceptedMessage,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let owner = self.receipt_owner(receipt);
        let hint = receipt
            .target_session_id
            .clone()
            .or_else(|| receipt.session_hint.clone());
        let state = self
            .visible_receipts
            .iter()
            .find(|(item, _)| item.id == receipt.id)
            .map_or(ReceiptState::Queued, |(_, state)| *state);
        let (state_fg, state_label, _) = self.receipt_state_visual(state);
        let work_progress = self
            .board_snapshot
            .sessions
            .iter()
            .flat_map(|group| group.branches.iter())
            .find(|branch| {
                matches!(
                    &branch.phase,
                    crate::ports::BranchPhase::Queued { receipt_id, .. }
                        if receipt_id == &receipt.id
                )
            })
            .and_then(|branch| branch.work_progress.clone())
            .or_else(|| {
                self.agent
                    .work_status(&receipt.id)
                    .or_else(|| {
                        hint.as_deref()
                            .and_then(|sid| self.agent.session_work_status(sid))
                    })
                    .as_ref()
                    .and_then(crate::ports::WorkContractProgress::from_status)
            });
        let cancel_id = receipt.id.clone();
        let retry_id = receipt.id.clone();
        let can_cancel = matches!(
            state,
            ReceiptState::Queued
                | ReceiptState::Running
                | ReceiptState::Retrying
                | ReceiptState::Quarantined
        );
        let is_dead = state == ReceiptState::Dead;
        let can_retry_dead = is_dead
            && !receipt.needs_verification
            && receipt.failure_class
                != Some(flowy_agent::FailureClass::Deterministic);
        let retrying = self.retrying_receipts.contains(receipt.id.as_str());
        let (pill_bg, pill_fg, pill_text) = if receipt.needs_verification {
            (
                self.theme.status_attention_bg(),
                self.theme.status_attention(),
                self.t("chat.status_needs_verification"),
            )
        } else {
            (self.theme.soft(), state_fg, state_label)
        };
        div()
            .w_full()
            .p(self.theme.space(12.))
            .flex()
            .flex_col()
            .gap(self.theme.space(12.))
            .child(
                div()
                    .w_full()
                    .p(self.theme.space(12.))
                    .rounded(self.theme.radius_card())
                    .border_1()
                    .border_color(self.theme.hairline())
                    .bg(self.theme.canvas())
                    .flex()
                    .flex_col()
                    .gap(self.theme.space(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(self.theme.space(8.))
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(self.theme.muted())
                                    .child(crate::selectable::label(owner)),
                            )
                            .child(status_pill(
                                pill_bg, pill_fg, pill_text, None,
                            )),
                    )
                    .child(
                        div()
                            .w_full()
                            .p(self.theme.space(10.))
                            .rounded(self.theme.radius_control())
                            .bg(self.theme.soft().opacity(0.45))
                            .text_xs()
                            .text_color(self.theme.ink())
                            .whitespace_normal()
                            .child(crate::selectable::label(
                                crate::ports::redact_trace_text(&receipt.text),
                            )),
                    )
                    .when_some(work_progress.as_ref(), |card, progress| {
                        card.child(self.contract_progress_checklist(progress))
                    })
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(self.theme.space(8.))
                            .when(can_cancel, |row| {
                                row.child(
                                    theme::Button::new(
                                        "receipt-inspector-cancel",
                                        self.t("board.cancel_receipt"),
                                    )
                                    .variant(theme::ControlVariant::Ghost)
                                    .size(theme::ControlSize::Small)
                                    .render(
                                        &self.theme,
                                        cx.listener(move |panel, _, _, cx| {
                                            panel
                                                .cancel_receipt(&cancel_id, cx);
                                        }),
                                    ),
                                )
                            })
                            .when_some(hint, |row, session_id| {
                                row.child(
                                    theme::Button::new(
                                        "receipt-inspector-open",
                                        self.t("drawer.work_open_session"),
                                    )
                                    .variant(theme::ControlVariant::Secondary)
                                    .size(theme::ControlSize::Small)
                                    .trailing_icon(
                                        theme::icons::arrow_up_right()
                                            .size(px(12.)),
                                    )
                                    .render(
                                        &self.theme,
                                        cx.listener(move |panel, _, _, cx| {
                                            panel.open_session(&session_id, cx);
                                            panel.close_drawer(cx);
                                        }),
                                    ),
                                )
                            })
                            .when(can_retry_dead, |row| {
                                row.child(
                                    theme::Button::new(
                                        "receipt-inspector-retry",
                                        self.t("board.retry_dead_receipt"),
                                    )
                                    .variant(theme::ControlVariant::Primary)
                                    .size(theme::ControlSize::Small)
                                    .disabled(retrying)
                                    .render(
                                        &self.theme,
                                        cx.listener(move |panel, _, _, cx| {
                                            panel.retry_dead_receipt(
                                                &retry_id, cx,
                                            );
                                        }),
                                    ),
                                )
                            }),
                    ),
            )
            .into_any_element()
    }
}
