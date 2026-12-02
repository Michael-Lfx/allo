//! Unified right-hand workbench drawer: Deliverables (verification failure
//! banner, workspace files with inline actions/preview, published artifacts),
//! Steps (turn-grouped timeline & per-item checklist), and quiet Trace log.

use std::path::Path;

use flowy_agent::{FileEntry, ReceiptState, TurnStatus};
use flowy_ui as theme;
use gpui::{
    AnimationExt, AnyElement, Context, FontWeight, IntoElement, SharedString,
    SpringAnimation, Window, div, prelude::*, px,
};

use crate::drawer_preview::format_file_size;
use crate::feed::{
    DeliverableItem, DeliverableVerifyBadge, FailedVerificationItem,
};
use crate::library::{ArtifactAvailability, LibraryItem};
use crate::panel::{StudioEvent, StudioPanel};
use flowy_ui::status_pill;

const COMPACT_DRAWER_W: f32 = 360.0;
const WIDE_MIN_W: f32 = 480.0;
const WIDE_MAX_W: f32 = 620.0;
const MIN_CHAT_W: f32 = 420.0;
const MIN_DRAWER_W: f32 = 280.0;

/// Active tab inside the unified right-hand sheet drawer.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RightDrawerTab {
    #[default]
    Deliverables,
    Steps,
    Trace,
}

/// Active view scope inside the Workspace Files section of Deliverables.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DeliverablesViewScope {
    #[default]
    Latest,
    All,
}

/// Source scope for the files listed inside the Deliverables drawer so
/// background refreshes update live latest results without overwriting a user's
/// pinned historical turn snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeliverableScope {
    Latest(Vec<FileEntry>),
    TurnSnapshot(Vec<FileEntry>),
}

#[cfg(test)]
impl DeliverableScope {
    #[must_use]
    pub const fn files(&self) -> &[FileEntry] {
        match self {
            Self::Latest(files) | Self::TurnSnapshot(files) => files.as_slice(),
        }
    }
}

/// Computes adaptive right-drawer width `(width_px, can_toggle_wide)` clamped
/// against the measured persistent workspace container width so the chat canvas
/// stays at least `MIN_CHAT_W` (`420px`) wide.
#[must_use]
pub fn compute_drawer_width(workspace_w: f32, wide: bool) -> (f32, bool) {
    if workspace_w <= 0.0 {
        // Conservative fallback before the first workspace prepaint: stay
        // compact and hide the wide toggle so narrow windows never flash wide
        // mode on frame 1.
        return (COMPACT_DRAWER_W, false);
    }
    let available = (workspace_w - MIN_CHAT_W).max(MIN_DRAWER_W);
    let can_toggle_wide = available >= WIDE_MIN_W;
    let target = if wide && can_toggle_wide {
        (workspace_w * 0.54)
            .clamp(WIDE_MIN_W, WIDE_MAX_W)
            .min(available)
    } else {
        COMPACT_DRAWER_W.min(available)
    };
    (target, can_toggle_wide)
}

/// Truncated parent directory path, keeping the tail legible in a narrow drawer.
#[must_use]
pub fn short_parent_path(path: &str) -> String {
    let cleaned = crate::ports::display_path_str(path);
    let parent = Path::new(&cleaned)
        .parent()
        .and_then(Path::to_str)
        .unwrap_or_default();
    const MAX: usize = 42;
    let count = parent.chars().count();
    if count <= MAX {
        return parent.to_owned();
    }
    let tail: String = parent.chars().skip(count - (MAX - 1)).collect();
    format!("\u{2026}{tail}")
}

/// What the right-hand inspector sheet shows when opened from the background
/// works popover (Plan §3.2 #2: single-work step trace without interrupting the
/// active main conversation).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InspectedWork {
    Session { id: String, title: String },
    Receipt(Box<flowy_agent::AcceptedMessage>),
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
    #[expect(
        clippy::too_many_arguments,
        reason = "shared tooltip-wrapped icon button used across drawer and modal toolbars"
    )]
    pub(crate) fn icon_tooltip_button(
        &self,
        id: impl Into<gpui::ElementId>,
        tip_id: impl Into<gpui::SharedString>,
        label: String,
        icon: theme::icons::Icon,
        variant: theme::ControlVariant,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<'_, Self>) + 'static,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let rtl = self.i18n.locale().is_rtl();
        let handler = cx.listener(move |panel, _event, window, cx| {
            on_click(panel, window, cx);
        });
        let button = theme::IconButton::new(id, label.clone(), icon)
            .variant(variant)
            .size(theme::ControlSize::Small)
            .render_interactive(&self.theme, handler);
        theme::tooltip_trigger(tip_id, button, label, &self.ui, window, cx, rtl)
            .into_any_element()
    }

    fn switch_to_deliverables_tab(&mut self, cx: &Context<'_, Self>) {
        self.drawer_tab = RightDrawerTab::Deliverables;
        self.inspected_work = None;
        if self.deliverables.is_none() {
            self.deliverables = self
                .feed
                .read(cx)
                .latest_deliverables()
                .map(DeliverableScope::Latest);
        }
        self.refresh_drawer_metadata(cx);
    }

    /// Unified right-hand workbench drawer: Deliverables, structured Steps, and
    /// quiet Trace debug toggle.
    pub(crate) fn right_sheet_drawer(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        // Workspace width is sampled continuously on the persistent `workspace`
        // container (`StudioPanel::workspace`), so opening the drawer already
        // knows the real container width on frame 1 with zero wide-toggle flash.
        let (drawer_w, can_toggle_wide) =
            compute_drawer_width(self.workspace_width_px, self.drawer_wide);
        let active_session = self.agent.active_session_id();
        let deliverable_badge_count = self.deliverable_count(cx);

        let body = if let Some(work) = &self.inspected_work {
            match self.drawer_tab {
                RightDrawerTab::Trace => match work {
                    InspectedWork::Session { id, .. } => div()
                        .p(self.theme.space(12.))
                        .child(self.modal_trace_panel(id, cx))
                        .into_any_element(),
                    InspectedWork::Receipt(r) => {
                        let sid = r
                            .target_session_id
                            .as_deref()
                            .or(r.session_hint.as_deref())
                            .unwrap_or(
                                crate::ports::UNASSIGNED_QUEUE_SESSION_ID,
                            );
                        div()
                            .p(self.theme.space(12.))
                            .child(self.modal_trace_panel(sid, cx))
                            .into_any_element()
                    }
                },
                _ => self.work_inspector_view(work, true, window, cx),
            }
        } else {
            match self.drawer_tab {
                RightDrawerTab::Deliverables => {
                    match (&self.drawer_preview.file, &self.drawer_preview.body)
                    {
                        (Some(path), Some(preview)) => {
                            self.drawer_preview_view(path, preview, window, cx)
                        }
                        _ => self.deliverables_list_view(window, cx),
                    }
                }
                RightDrawerTab::Steps => {
                    if let Some(sid) = &active_session {
                        let child_works = if self.agent.session_role(sid)
                            == flowy_agent::SessionRole::Router
                        {
                            self.agent.child_works(sid)
                        } else {
                            Vec::new()
                        };
                        let title = self.agent.session_title();
                        let inspector = self.work_inspector_view(
                            &InspectedWork::Session {
                                id: sid.clone(),
                                title,
                            },
                            false,
                            window,
                            cx,
                        );
                        if child_works.is_empty() {
                            inspector
                        } else {
                            let mut col = div()
                                .w_full()
                                .flex()
                                .flex_col()
                                .gap(self.theme.space(8.));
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
                                        .child(
                                            self.t("chat.bg_tasks_this_chat"),
                                        ),
                                );
                            for (ix, work) in child_works.iter().enumerate() {
                                works_card = works_card.child(
                                    self.render_child_work_row(
                                        ("drawer-child-work", ix as u64),
                                        work,
                                        None,
                                        None,
                                        cx,
                                    ),
                                );
                            }
                            col = col.child(works_card).child(inspector);
                            col.into_any_element()
                        }
                    } else {
                        div()
                            .p(self.theme.space(12.))
                            .text_xs()
                            .text_color(self.theme.muted())
                            .child(self.t("drawer.work_no_steps"))
                            .into_any_element()
                    }
                }
                RightDrawerTab::Trace => {
                    if let Some(sid) = &active_session {
                        div()
                            .p(self.theme.space(12.))
                            .child(self.modal_trace_panel(sid, cx))
                            .into_any_element()
                    } else {
                        div()
                            .p(self.theme.space(12.))
                            .text_xs()
                            .text_color(self.theme.muted())
                            .child(self.t("trace.empty"))
                            .into_any_element()
                    }
                }
            }
        };

        let width_toggle = can_toggle_wide.then(|| {
            let label = if self.drawer_wide {
                self.t("drawer.width_compact")
            } else {
                self.t("drawer.width_wide")
            };
            div()
                .debug_selector(|| "drawer-width-toggle".to_owned())
                .child(self.icon_tooltip_button(
                    "drawer-width-toggle",
                    "drawer-width-toggle-tip",
                    label,
                    theme::icons::panel_right().size(px(14.)),
                    if self.drawer_wide {
                        theme::ControlVariant::Secondary
                    } else {
                        theme::ControlVariant::Ghost
                    },
                    |panel, _, cx| {
                        panel.toggle_drawer_width(cx);
                    },
                    window,
                    cx,
                ))
        });

        let trace_active = self.drawer_tab == RightDrawerTab::Trace;
        let trace_attention =
            !trace_active && self.feed.read(cx).has_trace_attention();
        let trace_label = if trace_attention {
            self.t("drawer.trace_attention_label")
        } else {
            self.t("drawer.toggle_trace")
        };
        let trace_button = self.icon_tooltip_button(
            "drawer-tab-trace",
            "drawer-tab-trace-tip",
            trace_label,
            theme::icons::sliders_horizontal().size(px(14.)),
            if trace_active {
                theme::ControlVariant::Secondary
            } else {
                theme::ControlVariant::Ghost
            },
            |panel, _, cx| {
                if panel.drawer_tab == RightDrawerTab::Trace {
                    panel.switch_to_deliverables_tab(cx);
                } else {
                    panel.drawer_tab = RightDrawerTab::Trace;
                }
                panel.refresh_trace_cache();
                cx.notify();
            },
            window,
            cx,
        );
        let trace_toggle = div()
            .flex()
            .items_center()
            .gap(px(2.))
            .child(trace_button)
            .when(trace_attention, |wrap| {
                wrap.child(
                    div()
                        .id("drawer-trace-attention-dot")
                        .flex_none()
                        .size(px(6.))
                        .rounded_full()
                        .bg(self.theme.status_attention()),
                )
            });

        let close_button = self.icon_tooltip_button(
            "deliverables-close",
            "deliverables-close-tip",
            self.t("chat.close"),
            theme::icons::x().size(px(14.)),
            theme::ControlVariant::Ghost,
            |panel, _, cx| {
                panel.close_right_sheet(cx);
            },
            window,
            cx,
        );

        let tab_pill = |tab: RightDrawerTab,
                        key: &'static str,
                        id: &'static str,
                        badge: Option<usize>| {
            let label = self.t(key);
            let aria = match badge.filter(|c| *c > 0) {
                Some(count) => format!("{label} ({count})"),
                None => label.clone(),
            };
            let selected = self.drawer_tab == tab;
            theme::interactive(id, SharedString::from(aria), &self.theme)
                .px(self.theme.space(8.))
                .py(px(3.))
                .rounded(self.theme.radius_control())
                .cursor_pointer()
                .text_xs()
                .flex()
                .items_center()
                .gap(px(4.))
                .bg(if selected {
                    self.theme.card()
                } else {
                    self.theme.soft()
                })
                .text_color(if selected {
                    self.theme.ink()
                } else {
                    self.theme.muted()
                })
                .child(label)
                .when_some(badge.filter(|c| *c > 0), |el, count| {
                    el.child(
                        div()
                            .px(px(4.))
                            .rounded_full()
                            .bg(self.theme.soft())
                            .text_color(self.theme.muted())
                            .child(count.to_string()),
                    )
                })
                .on_click(cx.listener(move |panel, _, _, cx| {
                    if matches!(tab, RightDrawerTab::Deliverables) {
                        panel.switch_to_deliverables_tab(cx);
                    } else {
                        panel.drawer_tab = tab;
                    }
                    panel.refresh_trace_cache();
                    cx.notify();
                }))
        };

        let sheet = div()
            .id("deliverables-drawer")
            .debug_selector(|| "deliverables-drawer".to_owned())
            .w(px(drawer_w))
            .h_full()
            .flex()
            .flex_row()
            .bg(self.theme.card())
            .child(theme::v_divider(&self.theme))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(self.theme.space(8.))
                            .px(self.theme.space(12.))
                            .py(self.theme.space(10.))
                            .child(
                                div()
                                    .p(px(2.))
                                    .rounded(self.theme.radius_tile())
                                    .bg(self.theme.soft())
                                    .flex()
                                    .items_center()
                                    .gap(px(2.))
                                    .child(tab_pill(
                                        RightDrawerTab::Deliverables,
                                        "chat.deliverables",
                                        "drawer-tab-deliverables",
                                        Some(deliverable_badge_count),
                                    ))
                                    .child(tab_pill(
                                        RightDrawerTab::Steps,
                                        "drawer.tab_steps",
                                        "drawer-tab-steps",
                                        None,
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .children(width_toggle)
                                    .child(trace_toggle)
                                    .child(close_button),
                            ),
                    )
                    .child(theme::h_divider(&self.theme))
                    .child(
                        theme::scroll_area("deliverables-scroll", &self.theme)
                            .a11y_label(
                                self.t("a11y.scroll_deliverables_drawer"),
                            )
                            .flex_1()
                            .min_h_0()
                            .child(body),
                    ),
            );

        let scale = crate::motion::travel_scale(self.theme.motion_policy());
        let animated = if scale <= 0.0 {
            sheet.into_any_element()
        } else {
            sheet
                .with_spring(
                    "deliverables-drawer",
                    SpringAnimation::new(crate::motion::spring_sheet())
                        .to(1.0_f32)
                        .from(0.0_f32),
                    move |drawer, phase| {
                        drawer
                            .opacity(phase.clamp(0.0, 1.0))
                            .relative()
                            .left(px(32.0 * scale * (1.0 - phase)))
                    },
                )
                .into_any_element()
        };

        div()
            .id("deliverables-drawer-host")
            .h_full()
            .flex_none()
            .child(animated)
            .into_any_element()
    }

    fn work_inspector_view(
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

    fn inspect_session_view(
        &self,
        id: &str,
        title: &str,
        show_open_session: bool,
        window: &mut Window,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let is_running = self.agent.busy_session_ids().iter().any(|s| s == id);
        let has_pending_cards = self.agent.session_has_pending_cards(id);
        let root_id = self.agent.root_session_id(id);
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
        let work_progress = self
            .board_snapshot
            .sessions
            .iter()
            .find(|group| group.session_id == id)
            .and_then(|group| group.session_contract.as_ref());
        let (has_verified_pass, has_override_or_failure) =
            crate::feed::session_verification_summary(&lines);
        let has_deliverables = work_progress
            .is_some_and(|p| p.delivered_count > 0)
            || work_status
                .as_ref()
                .is_some_and(|w| !w.delivered_artifact_ids.is_empty());
        let open_id = id.to_owned();
        let locate_id = id.to_owned();
        let stop_id = id.to_owned();

        let (badge_kind, badge_key) =
            if !is_running && !has_pending_cards && active_nv {
                let nv_key = session_attns
                    .iter()
                    .find(|(_, dismissed)| !*dismissed)
                    .map_or("chat.status_needs_verification", |(item, _)| {
                        match item
                    .kind
                {
                    flowy_agent::AttentionKind::LegacyCardlessWaiting => {
                        "notice.legacy_waiting_no_card"
                    }
                    flowy_agent::AttentionKind::Partial => {
                        "chat.status_partial"
                    }
                    _ => "chat.status_needs_verification",
                }
                    });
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
                    self.theme.motion_policy(),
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

        let steps_col =
            self.structured_steps_view(id, &lines, is_running, window, cx);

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
                                    .child(crate::ports::redact_trace_text(
                                        title,
                                    )),
                            )
                            .child(status_badge),
                    )
                    .when_some(work_progress, |card, progress| {
                        card.child(self.contract_progress_checklist(progress))
                    })
                    .when(
                        show_open_session || is_running || has_pending_cards,
                        |card| {
                            card.child(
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
                                                cx.listener(
                                                    move |panel, _, _, cx| {
                                                        panel.stop_session_turn(
                                                            &stop_id, cx,
                                                        );
                                                    },
                                                ),
                                            ),
                                        )
                                    })
                                    .when(show_open_session, |row| {
                                        row.child(
                                            theme::Button::new(
                                                "work-inspector-open",
                                                self.t("drawer.work_open_session"),
                                            )
                                            .variant(
                                                theme::ControlVariant::Secondary,
                                            )
                                            .size(theme::ControlSize::Small)
                                            .trailing_icon(
                                                theme::icons::arrow_up_right()
                                                    .size(px(12.)),
                                            )
                                            .render(
                                                &self.theme,
                                                cx.listener(
                                                    move |panel, _, _, cx| {
                                                        let root_id = panel
                                                            .agent
                                                            .root_session_id(
                                                                &open_id,
                                                            );
                                                        panel.open_session(
                                                            &root_id, cx,
                                                        );
                                                        panel.close_right_sheet(cx);
                                                    },
                                                ),
                                            ),
                                        )
                                    })
                                    .when(
                                        has_pending_cards && !is_running,
                                        |row| {
                                            row.child(
                                                theme::Button::new(
                                                    "work-inspector-locate-card",
                                                    self.t("drawer.locate_card"),
                                                )
                                                .variant(
                                                    theme::ControlVariant::Primary,
                                                )
                                                .size(theme::ControlSize::Small)
                                                .render(
                                                    &self.theme,
                                                    cx.listener(
                                                        move |panel, _, _, cx| {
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
                                                                    r.card
                                                                        .card_id()
                                                                        .to_owned()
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
                                                        },
                                                    ),
                                                ),
                                            )
                                        },
                                    ),
                            )
                        },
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
                    .child(self.t("drawer.reason_title")),
            )
            .when(!reason_text.is_empty(), |card| {
                card.child(
                    div()
                        .text_xs()
                        .text_color(self.theme.ink())
                        .whitespace_normal()
                        .child(reason_text),
                )
            })
            .when_some(hint_text, |card, hint| {
                card.child(
                    div()
                        .text_xs()
                        .text_color(fg)
                        .whitespace_normal()
                        .child(hint),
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
                        .child(format!(
                            "{}: {text}",
                            self.t("chat.attention_known_results")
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
                        .child(format!(
                            "{}: {text}",
                            self.t("chat.attention_missing_items")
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
            .and_then(|branch| branch.work_progress.as_ref());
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
                                    .child(owner),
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
                            .child(crate::ports::redact_trace_text(
                                &receipt.text,
                            )),
                    )
                    .when_some(work_progress, |card, progress| {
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
                                            panel.close_right_sheet(cx);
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

    fn deliverables_list_view(
        &self,
        _window: &mut Window,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let workspace_items = self.visible_workspace_deliverables(cx);
        let feed = self.feed.read(cx);
        let failed_items: Vec<FailedVerificationItem> =
            feed.failed_verifications().to_vec();
        let published_items: Vec<LibraryItem> =
            feed.session_artifacts().to_vec();
        let latest_count =
            feed.latest_deliverable_items().map_or(0, |v| v.len());
        let all_count = feed.all_deliverable_items().map_or(0, |v| v.len());
        let is_snapshot = matches!(
            self.deliverables,
            Some(DeliverableScope::TurnSnapshot(_))
        );

        if workspace_items.is_empty()
            && failed_items.is_empty()
            && published_items.is_empty()
        {
            return div()
                .w_full()
                .px(self.theme.space(16.))
                .py(self.theme.space(32.))
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(self.theme.space(8.))
                .child(
                    theme::icons::file_text()
                        .size(px(24.))
                        .text_color(self.theme.muted()),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(self.theme.muted())
                        .text_center()
                        .child(self.t("deliverables.empty")),
                )
                .into_any_element();
        }

        let mut root = div()
            .w_full()
            .p(self.theme.space(10.))
            .flex()
            .flex_col()
            .gap(self.theme.space(12.));

        if !failed_items.is_empty() {
            root =
                root.child(self.failed_verifications_banner(&failed_items, cx));
        }

        if !workspace_items.is_empty() || is_snapshot || all_count > 0 {
            root = root.child(self.workspace_files_section(
                &workspace_items,
                latest_count,
                all_count,
                is_snapshot,
                cx,
            ));
        }

        if !published_items.is_empty() {
            root = root
                .child(self.published_artifacts_section(&published_items, cx));
        }

        root.into_any_element()
    }

    fn failed_verifications_banner(
        &self,
        failures: &[FailedVerificationItem],
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let mut banner = div()
            .id("deliverables-failed-banner")
            .w_full()
            .p(self.theme.space(10.))
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(self.theme.danger().opacity(0.45))
            .bg(self.theme.danger().opacity(0.08))
            .flex()
            .flex_col()
            .gap(self.theme.space(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(self.theme.space(6.))
                    .child(
                        theme::icons::circle_alert()
                            .flex_none()
                            .size(px(14.))
                            .text_color(self.theme.danger()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(self.theme.danger())
                            .child(self.t("drawer.section_needs_fix")),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(self.theme.muted())
                    .whitespace_normal()
                    .child(self.t("drawer.needs_fix_hint")),
            );

        for (index, item) in failures.iter().enumerate() {
            let name = crate::ports::basename(&item.artifact_path);
            let fix_summary = item.summary.clone();
            let fix_path = item.artifact_path.clone();
            let locate_report_id = item.report_id.clone();
            let locate_path = item.artifact_path.clone();

            banner = banner.child(
                div()
                    .id(("deliverables-failed-item", index as u64))
                    .w_full()
                    .p(self.theme.space(8.))
                    .rounded(self.theme.radius_tile())
                    .border_1()
                    .border_color(self.theme.hairline())
                    .bg(self.theme.canvas())
                    .flex()
                    .flex_col()
                    .gap(self.theme.space(6.))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.ink())
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .child(name),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(self.theme.muted())
                            .whitespace_normal()
                            .child(item.summary.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(self.theme.space(6.))
                            .child(
                                theme::Button::new(
                                    SharedString::from(format!(
                                        "deliverables-fail-locate-{index}"
                                    )),
                                    self.t("drawer.locate_card"),
                                )
                                .variant(theme::ControlVariant::Ghost)
                                .size(theme::ControlSize::Small)
                                .render(
                                    &self.theme,
                                    cx.listener(move |panel, _, window, cx| {
                                        panel.locate_verification_card(
                                            &locate_report_id,
                                            &locate_path,
                                            Some(window),
                                            cx,
                                        );
                                    }),
                                ),
                            )
                            .child(
                                theme::Button::new(
                                    SharedString::from(format!(
                                        "deliverables-fail-fix-{index}"
                                    )),
                                    self.t("drawer.fix_in_chat"),
                                )
                                .variant(theme::ControlVariant::Secondary)
                                .size(theme::ControlSize::Small)
                                .render(
                                    &self.theme,
                                    cx.listener(move |panel, _, window, cx| {
                                        panel.request_fix_in_chat(
                                            fix_summary.clone(),
                                            Some(fix_path.clone()),
                                            Some(window),
                                            cx,
                                        );
                                    }),
                                ),
                            ),
                    ),
            );
        }

        banner.into_any_element()
    }

    fn workspace_files_section(
        &self,
        items: &[DeliverableItem],
        latest_count: usize,
        all_count: usize,
        is_snapshot: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let show_scope_toggle = all_count > latest_count || is_snapshot;
        let scope_pill = |scope: DeliverablesViewScope,
                          label: String,
                          id: &'static str| {
            let active = !is_snapshot && self.deliverables_view_scope == scope;
            theme::interactive(
                id,
                SharedString::from(label.clone()),
                &self.theme,
            )
            .px(self.theme.space(6.))
            .py(px(2.))
            .rounded(self.theme.radius_control())
            .cursor_pointer()
            .text_xs()
            .bg(if active {
                self.theme.card()
            } else {
                self.theme.soft()
            })
            .text_color(if active {
                self.theme.ink()
            } else {
                self.theme.muted()
            })
            .child(label)
            .on_click(cx.listener(move |panel, _, _, cx| {
                panel.set_deliverables_view_scope(scope, cx);
            }))
        };

        let mut section = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(self.theme.space(6.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(self.theme.space(8.))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(self.theme.muted())
                            .child(self.t("drawer.section_workspace")),
                    )
                    .when(show_scope_toggle, |row| {
                        row.child(
                            div()
                                .p(px(2.))
                                .rounded(self.theme.radius_tile())
                                .bg(self.theme.soft())
                                .flex()
                                .items_center()
                                .gap(px(2.))
                                .child(scope_pill(
                                    DeliverablesViewScope::Latest,
                                    self.t("drawer.scope_latest"),
                                    "deliverables-scope-latest",
                                ))
                                .child(scope_pill(
                                    DeliverablesViewScope::All,
                                    self.tf(
                                        "drawer.scope_all",
                                        &[("count", &all_count.to_string())],
                                    ),
                                    "deliverables-scope-all",
                                )),
                        )
                    }),
            );

        for (index, item) in items.iter().enumerate() {
            let file = &item.entry;
            let name = crate::ports::basename(&file.path);
            let parent = short_parent_path(&file.path);
            let file_kind = crate::file_kind::from_path(&file.path);
            let icon = file_kind.map_or_else(
                || {
                    theme::icons::file_text()
                        .size(px(18.))
                        .text_color(self.theme.muted())
                        .into_any_element()
                },
                |kind| kind.icon().size(px(20.)).into_any_element(),
            );
            let kind_label =
                self.t(crate::file_kind::kind_label_key(&file.path));
            let size_label = self
                .deliverable_sizes
                .get(&crate::ports::canonical_path_key(&file.path))
                .and_then(|opt| *opt)
                .map(format_file_size);
            let meta_line = match (size_label, parent.is_empty()) {
                (Some(size), false) => {
                    format!("{kind_label} · {size} · {parent}")
                }
                (Some(size), true) => format!("{kind_label} · {size}"),
                (None, false) => format!("{kind_label} · {parent}"),
                (None, true) => kind_label,
            };
            let badge_elem = item.badge.map(|badge| match badge {
                DeliverableVerifyBadge::Verified => status_pill(
                    self.theme.status_verified_bg(),
                    self.theme.status_verified(),
                    self.t("verify.card.passed"),
                    None,
                ),
                DeliverableVerifyBadge::Overridden => status_pill(
                    self.theme.status_attention_bg(),
                    self.theme.status_attention(),
                    self.t("verify.override.badge"),
                    None,
                ),
            });

            let path_preview = file.path.clone();
            let path_reveal = file.path.clone();
            let path_ext = file.path.clone();
            let path_quote = file.path.clone();
            let allow_ext = flowy_agent::can_open_with_default_app(&path_ext);

            let reveal_btn = theme::IconButton::new(
                ("deliverable-reveal", index as u64),
                format!("{} · {name}", self.t("board.reveal_folder")),
                theme::icons::folder_open(),
            )
            .variant(theme::ControlVariant::Ghost)
            .size(theme::ControlSize::Small)
            .render_interactive(
                &self.theme,
                cx.listener(move |panel, _, _, cx| {
                    cx.stop_propagation();
                    panel.reveal_file(&path_reveal, cx);
                }),
            );

            let quote_btn = theme::IconButton::new(
                ("deliverable-quote", index as u64),
                format!("{} · {name}", self.t("drawer.quote_file")),
                theme::icons::quote(),
            )
            .variant(theme::ControlVariant::Ghost)
            .size(theme::ControlSize::Small)
            .render_interactive(
                &self.theme,
                cx.listener(move |panel, _, window, cx| {
                    cx.stop_propagation();
                    panel.quote_file_to_composer(&path_quote, Some(window), cx);
                }),
            );

            let ext_btn = allow_ext.then(|| {
                theme::IconButton::new(
                    ("deliverable-external", index as u64),
                    format!(
                        "{} · {name}",
                        self.t("deliverables.open_external")
                    ),
                    theme::icons::external_link(),
                )
                .variant(theme::ControlVariant::Ghost)
                .size(theme::ControlSize::Small)
                .render_interactive(
                    &self.theme,
                    cx.listener(move |panel, _, _, cx| {
                        cx.stop_propagation();
                        panel.open_file_externally(&path_ext, cx);
                    }),
                )
            });

            section = section.child(
                theme::interactive(
                    ("deliverable", index as u64),
                    SharedString::from(name.clone()),
                    &self.theme,
                )
                .w_full()
                .min_w_0()
                .px(self.theme.space(10.))
                .py(self.theme.space(8.))
                .rounded(self.theme.radius_card())
                .border_1()
                .border_color(self.theme.hairline())
                .bg(self.theme.canvas())
                .cursor_pointer()
                .hover(|style| style.bg(self.theme.soft()))
                .flex()
                .flex_col()
                .gap(self.theme.space(6.))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(self.theme.space(8.))
                        .child(
                            div()
                                .flex_none()
                                .size(px(24.))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(icon),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .text_xs()
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(self.theme.ink())
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .truncate()
                                        .child(name),
                                )
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(self.theme.muted())
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .truncate()
                                        .child(meta_line),
                                ),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(self.theme.space(6.))
                        .child(div().flex().items_center().children(badge_elem))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(2.))
                                .child(quote_btn)
                                .child(reveal_btn)
                                .children(ext_btn),
                        ),
                )
                .on_click(cx.listener(
                    move |panel, _, _, cx| {
                        panel.set_preview_file(Some(path_preview.clone()), cx);
                    },
                )),
            );
        }

        section.into_any_element()
    }

    fn published_artifacts_section(
        &self,
        items: &[LibraryItem],
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let mut section = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(self.theme.space(6.))
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(self.theme.muted())
                    .child(self.t("drawer.section_published")),
            );

        for (index, item) in items.iter().enumerate() {
            let id_preview = item.id.clone();
            let id_save = item.id.clone();
            let icon = crate::library::artifact_file_icon(item).map_or_else(
                || {
                    theme::icons::library()
                        .size(px(18.))
                        .text_color(self.theme.muted())
                        .into_any_element()
                },
                |ico| ico.size(px(20.)).into_any_element(),
            );
            let ext = item.extension.to_ascii_uppercase();
            let meta = match (ext.is_empty(), item.size_bytes) {
                (false, Some(bytes)) => {
                    format!("{ext} · {}", format_file_size(bytes))
                }
                (false, None) => ext,
                (true, Some(bytes)) => format_file_size(bytes),
                (true, None) => item.delivered_date.clone(),
            };
            let unavailable =
                item.availability != ArtifactAvailability::Available;

            let save_btn = (!unavailable).then(|| {
                theme::IconButton::new(
                    ("drawer-artifact-save", index as u64),
                    format!("{} · {}", self.t("library.save_as"), item.title),
                    theme::icons::download(),
                )
                .variant(theme::ControlVariant::Ghost)
                .size(theme::ControlSize::Small)
                .render_interactive(
                    &self.theme,
                    cx.listener(move |_, _, _, cx| {
                        cx.stop_propagation();
                        cx.emit(StudioEvent::SaveArtifact(id_save.clone()));
                    }),
                )
            });

            section = section.child(
                theme::interactive(
                    ("drawer-artifact", index as u64),
                    SharedString::from(item.title.clone()),
                    &self.theme,
                )
                .w_full()
                .min_w_0()
                .px(self.theme.space(10.))
                .py(self.theme.space(8.))
                .rounded(self.theme.radius_card())
                .border_1()
                .border_color(self.theme.hairline())
                .bg(self.theme.canvas())
                .cursor_pointer()
                .hover(|style| style.bg(self.theme.soft()))
                .flex()
                .items_center()
                .gap(self.theme.space(8.))
                .child(
                    div()
                        .flex_none()
                        .size(px(24.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(icon),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(self.theme.ink())
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .child(item.title.clone()),
                        )
                        .when(!meta.is_empty(), |col| {
                            col.child(
                                div()
                                    .text_xs()
                                    .text_color(self.theme.muted())
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .truncate()
                                    .child(meta),
                            )
                        }),
                )
                .children(save_btn)
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(StudioEvent::PreviewArtifact(id_preview.clone()));
                })),
            );
        }

        section.into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::compute_drawer_width;
    use crate::panel::{StudioPanel, StudioSurface};
    use gpui::prelude::*;

    fn scratch(name: &str) -> std::path::PathBuf {
        std::env::temp_dir()
            .join(format!("flowy-deliverables-{}-{name}", std::process::id()))
    }

    struct DockAndStudioHarness {
        dock_visible: bool,
        panel: gpui::Entity<StudioPanel>,
    }

    impl gpui::Render for DockAndStudioHarness {
        fn render(
            &mut self,
            _window: &mut gpui::Window,
            _cx: &mut gpui::Context<'_, Self>,
        ) -> impl gpui::IntoElement {
            gpui::div()
                .size_full()
                .flex()
                .flex_row()
                .when(self.dock_visible, |row| {
                    row.child(
                        gpui::div()
                            .w(gpui::px(crate::deliverables::theme::DOCK_WIDTH))
                            .h_full()
                            .flex_none(),
                    )
                })
                .child(self.panel.clone())
        }
    }

    fn build_harness<'a>(
        cx: &'a mut gpui::TestAppContext,
        tag: &str,
        dock_visible: bool,
    ) -> (
        gpui::Entity<StudioPanel>,
        std::path::PathBuf,
        &'a mut gpui::VisualTestContext,
    ) {
        let root = std::env::temp_dir().join(format!(
            "flowy-deliverables-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos(),
        ));
        let store_root = root.clone();
        let (harness, cx) = cx.add_window_view(move |window, cx| {
            let ui = crate::deliverables::theme::UiContext::new(
                crate::deliverables::theme::ThemeOptions::default(),
                false,
                cx,
            );
            let panel = cx.new(|cx| {
                StudioPanel::new(
                    crate::panel::StudioConfig {
                        product: "Flowy",
                        i18n: flowy_i18n::I18n::embedded("Flowy"),
                        model: flowy_agent::Model::Lite,
                        plan: flowy_agent::Plan::Free,
                        model_info_version: String::new(),
                        model_info_open: false,
                        store_root,
                        llm: flowy_agent::LlmConfig {
                            api_key: None,
                            ..flowy_agent::LlmConfig::default()
                        },
                    },
                    ui,
                    window,
                    cx,
                )
            });
            DockAndStudioHarness {
                dock_visible,
                panel,
            }
        });
        let panel = cx.read_entity(&harness, |h, _| h.panel.clone());
        (panel, root, cx)
    }

    fn draw_settled(cx: &mut gpui::VisualTestContext) {
        for step in 0..24 {
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(48));
            cx.run_until_parked();
            let callbacks = cx.update(|window, cx| {
                let pending = window.simulate_next_frame(cx);
                window.draw(cx).clear(cx);
                pending
            });
            if step >= 4 && callbacks == 0 {
                break;
            }
        }
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear(cx));
    }

    #[test]
    fn drawer_width_clamps_responsively_across_viewports_and_dock() {
        // 1280px window with 248px dock -> workspace_w = 1032px, available = 612px
        assert_eq!(compute_drawer_width(1032.0, false), (360.0, true));
        let (wide_1280, can_wide_1280) = compute_drawer_width(1032.0, true);
        assert!(can_wide_1280);
        assert!((wide_1280 - 557.28).abs() < 0.01);

        // 960px window with 248px dock -> workspace_w = 712px, available = 292px
        let (narrow_open, can_wide_narrow) = compute_drawer_width(712.0, true);
        assert!(!can_wide_narrow);
        assert!((narrow_open - 292.0).abs() < 0.01);

        // 900px window with 248px dock -> workspace_w = 652px, available clamps to 280px
        let (narrow_900, can_wide_900) = compute_drawer_width(652.0, true);
        assert!(!can_wide_900);
        assert!((narrow_900 - 280.0).abs() < 0.01);

        // 960px window with dock hidden -> workspace_w = 960px, available = 540px -> wide unlocked
        let (narrow_dock_hidden, can_wide_hidden) =
            compute_drawer_width(960.0, true);
        assert!(can_wide_hidden);
        assert!((narrow_dock_hidden - 518.4).abs() < 0.01);

        // Unmeasured fallback (`0.0`) stays compact with wide toggle hidden
        // so narrow windows never flash wide mode before workspace prepaint.
        assert_eq!(compute_drawer_width(0.0, false), (360.0, false));
        assert_eq!(compute_drawer_width(0.0, true), (360.0, false));
    }

    #[test]
    fn external_open_gate_blocks_executables_and_missing_files() {
        let safe = scratch("report.pdf");
        let script = scratch("payload.ps1");
        std::fs::write(&safe, b"%PDF-1.4").expect("write safe");
        std::fs::write(&script, b"Write-Host boom").expect("write script");

        assert!(StudioPanel::can_open_file_externally(
            safe.to_str().expect("utf8")
        ));
        assert!(!StudioPanel::can_open_file_externally(
            script.to_str().expect("utf8")
        ));
        assert!(!StudioPanel::can_open_file_externally(
            "flowy-nonexistent-doc.pdf"
        ));

        let _ = std::fs::remove_file(safe);
        let _ = std::fs::remove_file(script);
    }

    #[gpui::test]
    fn deliverables_drawer_resizes_via_prepaint_bounds(
        cx: &mut gpui::TestAppContext,
    ) {
        let (panel, root, cx) = build_harness(cx, "resize", true);
        panel.update(cx, |panel, cx| {
            panel.right_drawer_open = true;
            panel.dock_visible = true;
            panel.drawer_wide = true;
            cx.notify();
        });

        cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(720.)));
        draw_settled(cx);
        let wide_bounds = cx
            .debug_bounds("deliverables-drawer")
            .expect("deliverables-drawer bounds at 1280");
        assert!(
            (f32::from(wide_bounds.size.width) - 557.28).abs() < 2.0,
            "expected wide drawer ~557.3px at 1280px with dock, got {:?}",
            wide_bounds.size.width
        );
        assert!(cx.debug_bounds("drawer-width-toggle").is_some());

        cx.simulate_resize(gpui::size(gpui::px(960.), gpui::px(720.)));
        draw_settled(cx);
        let narrow_bounds = cx
            .debug_bounds("deliverables-drawer")
            .expect("deliverables-drawer bounds at 960");
        assert!(
            (f32::from(narrow_bounds.size.width) - 292.0).abs() < 2.0,
            "expected clamped drawer ~292px at 960px with dock, got {:?}",
            narrow_bounds.size.width
        );
        assert!(cx.debug_bounds("drawer-width-toggle").is_none());

        cx.simulate_resize(gpui::size(gpui::px(1280.), gpui::px(720.)));
        draw_settled(cx);
        let restored_bounds = cx
            .debug_bounds("deliverables-drawer")
            .expect("deliverables-drawer bounds restored to 1280");
        assert!(
            (f32::from(restored_bounds.size.width) - 557.28).abs() < 2.0,
            "expected drawer to restore ~557.3px at 1280px with dock, got {:?}",
            restored_bounds.size.width
        );

        drop(panel);
        let _ = std::fs::remove_dir_all(root);
    }

    #[gpui::test]
    fn narrow_900x640_drawer_opens_compact_on_frame_one_without_flash_or_inflation(
        cx: &mut gpui::TestAppContext,
    ) {
        let (panel, root, cx) = build_harness(cx, "narrow-900", true);
        panel.update(cx, |panel, cx| {
            panel.surface = StudioSurface::Chat;
            panel.dock_visible = true;
            panel.drawer_wide = true;
            panel.right_drawer_open = false;
            panel.feed.update(cx, |feed, cx| {
                feed.sync_history(
                    Some("narrow-900".to_owned()),
                    flowy_agent::ChatHistory {
                        rows: vec![flowy_agent::ChatLine::Assistant {
                            text: format!(
                                "```\n{}\n```",
                                "wide_unbroken_token_".repeat(48)
                            ),
                        }],
                        roles: vec![flowy_agent::ChatLineRole::PublicReply],
                        status: flowy_agent::TurnStatus::Completed,
                        ..flowy_agent::ChatHistory::default()
                    },
                    cx,
                );
            });
            cx.notify();
        });

        cx.simulate_resize(gpui::size(gpui::px(900.), gpui::px(640.)));
        draw_settled(cx);
        let measured_before =
            cx.read_entity(&panel, |panel, _| panel.workspace_width_px);
        assert!(
            (measured_before - 652.0).abs() < 2.0,
            "persistent workspace PrepaintBounds must measure ~652px before drawer opens, got {measured_before}"
        );

        // Open the drawer while `drawer_wide == true` and inspect frame 1
        // immediately: it must clamp to ~280px with no wide-toggle flash.
        panel.update(cx, |panel, cx| {
            panel.right_drawer_open = true;
            cx.notify();
        });
        cx.update(|window, cx| window.draw(cx).clear(cx));
        let frame1_bounds = cx
            .debug_bounds("deliverables-drawer")
            .expect("deliverables-drawer bounds on frame 1");
        assert!(
            (f32::from(frame1_bounds.size.width) - 280.0).abs() < 2.0,
            "frame 1 at 900x640 must open at compact ~280px (no 520px flash), got {:?}",
            frame1_bounds.size.width
        );
        assert!(
            cx.debug_bounds("drawer-width-toggle").is_none(),
            "frame 1 at 900x640 must not flash drawer-width-toggle"
        );

        // Additional frames with wide chat content must never inflate width,
        // and once the 32px slide-in spring settles the drawer stays strictly
        // inside the 900px viewport.
        draw_settled(cx);
        let settled_bounds = cx
            .debug_bounds("deliverables-drawer")
            .expect("deliverables-drawer settled bounds at 900x640");
        assert!(
            (f32::from(settled_bounds.size.width) - 280.0).abs() < 2.0,
            "drawer width must remain stably ~280px without feedback inflation, got {:?}",
            settled_bounds.size.width
        );
        assert!(
            settled_bounds.right() <= gpui::px(901.0),
            "settled drawer must stay inside 900px viewport: {settled_bounds:?}"
        );
        let measured_after =
            cx.read_entity(&panel, |panel, _| panel.workspace_width_px);
        assert!(
            (measured_after - 652.0).abs() < 2.0,
            "workspace width must not inflate past ~652px, got {measured_after}"
        );

        drop(panel);
        let _ = std::fs::remove_dir_all(root);
    }
}
