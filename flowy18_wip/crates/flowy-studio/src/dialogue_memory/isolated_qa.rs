//! Ephemeral in-memory confirmation modal, execution task, and in-view
//! temporary answer card for PR-6 isolated one-shot memory Q&A.
//!
//! None of the state types implement `Serialize` or `Deserialize`, and none of
//! their contents are ever written into chat history, drafts, `PromptSubmission`,
//! auto-title, `AcceptanceQueue`, or tracing logs.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};

use flowy_agent::{
    DEFAULT_ISOLATED_QA_TIMEOUT, IsolatedMemoryQaRequest,
    IsolatedQaDestination, IsolatedQaError, MAX_ISOLATED_QA_MEMORY_CHARS,
    check_isolated_qa_destination_budget, compose_isolated_qa_prompts,
    count_isolated_qa_memory_chars, render_isolated_qa_memory_block,
};
use flowy_composer::{MemoryPreviewEntry, MemoryPreviewToken};
use flowy_i18n::I18n;
use flowy_memory::{
    ConfirmedMemoryRef, DialogueScope, MemoryItem, PreviewItemStatus,
    PreviewSelectionRef, ScopedReadOutcome,
};
use flowy_ui::{
    self as ui, Clickable as _, Disableable as _, ResolvedTheme, UiContext,
};
use gpui::{AnyElement, App, Context, Entity, FontWeight, div, prelude::*, px};

use super::async_ops::await_memory_op;
use super::controller::DialogueMemoryController;
use super::matter_selector_view::focusable_secondary_button;
use super::state::DialogueMemoryEvent;

/// Overlay scope identifier for the PR-6 isolated Q&A confirmation modal.
pub const ISOLATED_QA_CONFIRM_SCOPE: &str = "isolated-memory-qa-confirm";

#[derive(Clone, PartialEq, Eq)]
pub(super) struct IsolatedQaConfirmDraft {
    pub(super) operation_id: String,
    pub(super) session_id: String,
    pub(super) matter_id: Option<String>,
    pub(super) scope: DialogueScope,
    pub(super) service_epoch: u64,
    pub(super) route_revision: u64,
    pub(super) opened_mutation_epoch: u64,
    pub(super) destination: IsolatedQaDestination,
    pub(super) question: String,
    pub(super) items: Vec<MemoryItem>,
    pub(super) scope_labels: Vec<(String, bool)>,
    pub(super) tokens: Vec<MemoryPreviewToken>,
    pub(super) rendered_chars: usize,
    pub(super) budget_error: Option<&'static str>,
}

impl fmt::Debug for IsolatedQaConfirmDraft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IsolatedQaConfirmDraft")
            .field("operation_id", &self.operation_id)
            .field("session_id", &self.session_id)
            .field("item_count", &self.items.len())
            .field("rendered_chars", &self.rendered_chars)
            .field("budget_error", &self.budget_error)
            .finish_non_exhaustive()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum IsolatedQaBannerState {
    Loading {
        operation_id: String,
        destination_label: String,
        item_count: usize,
    },
    Answered {
        answer: String,
        destination_label: String,
    },
    Error {
        notice_key: &'static str,
        status: Option<u16>,
    },
}

impl fmt::Debug for IsolatedQaBannerState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Loading {
                operation_id,
                item_count,
                ..
            } => f
                .debug_struct("Loading")
                .field("operation_id", operation_id)
                .field("item_count", item_count)
                .finish(),
            Self::Answered { answer, .. } => f
                .debug_struct("Answered")
                .field("answer_len", &answer.len())
                .finish(),
            Self::Error { notice_key, status } => f
                .debug_struct("Error")
                .field("notice_key", notice_key)
                .field("status", status)
                .finish(),
        }
    }
}

fn evaluate_budget(
    question: &str,
    items: &[MemoryItem],
    destination: &IsolatedQaDestination,
) -> (usize, Option<&'static str>) {
    let rendered_chars = count_isolated_qa_memory_chars(items);
    let block = match render_isolated_qa_memory_block(items) {
        Ok(block) => block,
        Err(err) => return (rendered_chars, Some(err.notice_key())),
    };
    let (sys_prompt, user_prompt) =
        compose_isolated_qa_prompts(question, &block);
    match check_isolated_qa_destination_budget(
        sys_prompt,
        &user_prompt,
        destination,
    ) {
        Ok(_) => (rendered_chars, None),
        Err(err) => (rendered_chars, Some(err.notice_key())),
    }
}

impl DialogueMemoryController {
    #[must_use]
    pub(crate) const fn has_isolated_qa_confirm(&self) -> bool {
        self.isolated_qa_confirm.is_some()
    }

    pub(crate) fn clear_isolated_qa_public(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let cleared = self.clear_isolated_qa_state();
        if cleared {
            cx.notify();
        }
        cleared
    }

    pub(super) fn clear_isolated_qa_state(&mut self) -> bool {
        let had = self.isolated_qa_confirm.is_some()
            || self.isolated_qa_banner.is_some()
            || self.isolated_qa_task.is_some()
            || self.isolated_qa_abort.is_some();
        if self.isolated_qa_task.is_some()
            || self.isolated_qa_abort.is_some()
            || matches!(
                self.isolated_qa_banner,
                Some(IsolatedQaBannerState::Loading { .. })
            )
        {
            let _ = self.agent.cancel_isolated_memory_qa();
        }
        if let Some(abort) = self.isolated_qa_abort.take() {
            abort();
        }
        self.isolated_qa_confirm = None;
        self.isolated_qa_banner = None;
        self.isolated_qa_task = None;
        had
    }

    pub(crate) fn cancel_isolated_qa_confirm(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        if self.isolated_qa_confirm.take().is_none() {
            return false;
        }
        cx.notify();
        true
    }

    pub(crate) fn dismiss_isolated_qa_banner(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) -> bool {
        let had = self.isolated_qa_banner.is_some()
            || self.isolated_qa_task.is_some();
        if !had {
            return false;
        }
        if matches!(
            self.isolated_qa_banner,
            Some(IsolatedQaBannerState::Loading { .. })
        ) {
            // Keep the task alive so its truthful CancelledBeforeGate vs
            // CancelledAfterDispatch notice replaces the loading banner without
            // silently vanishing or claiming retraction.
            if self.agent.cancel_isolated_memory_qa() {
                cx.notify();
                return true;
            }
        }
        self.isolated_qa_abort = None;
        self.isolated_qa_task = None;
        self.isolated_qa_banner = None;
        cx.notify();
        true
    }

    /// Resolves full verified `MemoryItem` records matching `entries` (order,
    /// revision, title, and body) and opens the confirmation modal on success.
    pub(crate) fn open_isolated_qa_confirm(
        &mut self,
        session_id: String,
        question: String,
        entries: Vec<MemoryPreviewEntry>,
        cx: &mut Context<'_, Self>,
    ) {
        if matches!(
            self.isolated_qa_banner,
            Some(IsolatedQaBannerState::Loading { .. })
        ) {
            self.preview_notice = Some("memory.qa_already_running");
            cx.notify();
            return;
        }
        let Some(service) = self.service.clone() else {
            self.preview_notice = Some("memory.service_unavailable");
            cx.notify();
            return;
        };
        if self.fence.session_id.as_deref() != Some(session_id.as_str()) {
            self.preview_notice = Some("memory.qa_context_changed");
            cx.notify();
            return;
        }
        let expected_fence = self.fence.clone();
        let scope = self.effective_dialogue_scope();
        let destination = self.agent.isolated_qa_destination();
        let service_gen = service.current_query_generation();
        let opened_mutation_epoch = service.current_mutation_epoch();
        let refs: Vec<PreviewSelectionRef> = entries
            .iter()
            .map(|e| PreviewSelectionRef {
                item_id: e.item_id.clone(),
                expected_rev: e.row_rev,
            })
            .collect();
        self.isolated_qa_confirm = None;
        self.isolated_qa_task = Some(cx.spawn(async move |weak, cx| {
            let res = await_memory_op(
                cx,
                service.resolve_dialogue_preview(
                    scope.clone(),
                    refs,
                    service_gen,
                ),
            )
            .await;
            let _ = weak.update(cx, |ctrl, cx| {
                ctrl.isolated_qa_task = None;
                if ctrl.fence != expected_fence {
                    return;
                }
                let Ok(ScopedReadOutcome::Fresh { value, .. }) = res else {
                    ctrl.preview_notice = Some("memory.qa_selection_changed");
                    cx.emit(DialogueMemoryEvent::RequestRevalidate);
                    cx.notify();
                    return;
                };
                if value.truncated_over_limit
                    || value.items.len() != entries.len()
                {
                    ctrl.preview_notice = Some("memory.qa_selection_changed");
                    cx.emit(DialogueMemoryEvent::RequestRevalidate);
                    cx.notify();
                    return;
                }
                let mut verified_items = Vec::with_capacity(entries.len());
                let mut scope_labels = Vec::with_capacity(entries.len());
                let mut tokens = Vec::with_capacity(entries.len());
                for (entry, status) in entries.into_iter().zip(value.items) {
                    match status {
                        PreviewItemStatus::Valid(item)
                            if (
                                &item.id,
                                item.row_rev,
                                &item.title,
                                &item.body,
                            ) == (
                                &entry.item_id,
                                entry.row_rev,
                                &entry.title,
                                &entry.body,
                            ) =>
                        {
                            scope_labels.push((
                                entry.scope_label,
                                entry.is_matter_scoped,
                            ));
                            tokens.push(MemoryPreviewToken {
                                item_id: entry.item_id,
                                instance_token: entry.instance_token,
                            });
                            verified_items.push(item);
                        }
                        _ => {
                            ctrl.preview_notice =
                                Some("memory.qa_selection_changed");
                            cx.emit(DialogueMemoryEvent::RequestRevalidate);
                            cx.notify();
                            return;
                        }
                    }
                }
                static NEXT_ISOLATED_QA_OP_SEQ: AtomicU64 = AtomicU64::new(1);
                let op_seq =
                    NEXT_ISOLATED_QA_OP_SEQ.fetch_add(1, Ordering::Relaxed);
                let operation_id =
                    format!("isoqa-{}-{op_seq}", std::process::id());
                let (rendered_chars, budget_error) =
                    evaluate_budget(&question, &verified_items, &destination);
                ctrl.isolated_qa_confirm = Some(IsolatedQaConfirmDraft {
                    operation_id,
                    session_id,
                    matter_id: expected_fence.matter_id,
                    scope,
                    service_epoch: expected_fence.service_epoch,
                    route_revision: expected_fence.route_revision,
                    opened_mutation_epoch,
                    destination,
                    question,
                    items: verified_items,
                    scope_labels,
                    tokens,
                    rendered_chars,
                    budget_error,
                });
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(crate) fn confirm_isolated_qa_send(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(draft) = self.isolated_qa_confirm.take() else {
            return;
        };
        if draft.budget_error.is_some() {
            self.isolated_qa_confirm = Some(draft);
            return;
        }
        let Some(service) = self.service.clone() else {
            self.preview_notice = Some("memory.service_unavailable");
            cx.notify();
            return;
        };
        let expected_fence = self.fence.clone();
        let expected_mut_epoch = draft.opened_mutation_epoch;
        if service.current_mutation_epoch() != expected_mut_epoch {
            self.preview_notice = Some("memory.qa_selection_changed");
            cx.emit(DialogueMemoryEvent::RequestRevalidate);
            cx.notify();
            return;
        }
        self.last_seen_mutation_epoch = expected_mut_epoch;
        let destination_label = draft.destination.display_summary();
        let item_count = draft.items.len();
        let operation_id = draft.operation_id.clone();
        let tokens = draft.tokens;
        let confirmed_refs: Vec<ConfirmedMemoryRef> = draft
            .items
            .into_iter()
            .map(|item| ConfirmedMemoryRef {
                item_id: item.id,
                expected_rev: item.row_rev,
                expected_title: item.title,
                expected_body: item.body,
            })
            .collect();
        let req = IsolatedMemoryQaRequest {
            operation_id: draft.operation_id,
            session_id: draft.session_id,
            expected_matter_id: draft.matter_id,
            scope: draft.scope,
            expected_service_epoch: draft.service_epoch,
            expected_route_revision: draft.route_revision,
            expected_destination: draft.destination,
            question: draft.question,
            items: confirmed_refs,
            timeout: DEFAULT_ISOLATED_QA_TIMEOUT,
        };

        // Arm synchronously BEFORE `rt.spawn` so cancelling or leaving Studio
        // before the first Tokio poll always hits the active permit (0 POST).
        let permit = match self
            .agent
            .arm_isolated_memory_qa(&req.operation_id, &req.session_id)
        {
            Ok(permit) => permit,
            Err(err) => {
                self.isolated_qa_banner = Some(IsolatedQaBannerState::Error {
                    notice_key: err.notice_key(),
                    status: None,
                });
                cx.notify();
                return;
            }
        };

        self.isolated_qa_banner = Some(IsolatedQaBannerState::Loading {
            operation_id: operation_id.clone(),
            destination_label: destination_label.clone(),
            item_count,
        });
        let agent = self.agent.clone();
        let rt = agent.runtime_handle();
        let service_for_check = service.clone();
        // Run the HTTP call on AgentHandle's Tokio runtime so `reqwest` has a reactor,
        // and poll the JoinHandle safely on GPUI's foreground executor.
        let join = rt.spawn(async move {
            agent
                .run_isolated_memory_qa_armed(permit, &service, req)
                .await
        });
        let abort_handle = join.abort_handle();
        self.isolated_qa_abort = Some(Box::new(move || abort_handle.abort()));
        self.isolated_qa_task = Some(cx.spawn(async move |weak, cx| {
            let joined = await_memory_op(cx, join).await;
            let _ = weak.update(cx, |ctrl, cx| {
                let still_loading_same = matches!(
                    &ctrl.isolated_qa_banner,
                    Some(IsolatedQaBannerState::Loading { operation_id: op, .. })
                        if *op == operation_id
                );
                ctrl.isolated_qa_abort = None;
                ctrl.isolated_qa_task = None;
                if ctrl.fence != expected_fence
                    || !still_loading_same
                    || service_for_check.current_mutation_epoch()
                        != expected_mut_epoch
                {
                    ctrl.isolated_qa_banner = None;
                    cx.notify();
                    return;
                }
                match joined {
                    Ok(Ok(outcome)) => {
                        ctrl.isolated_qa_banner =
                            Some(IsolatedQaBannerState::Answered {
                                answer: outcome.answer,
                                destination_label,
                            });
                        // Remove ONLY the exact confirmed `(item_id, instance_token)`
                        // snapshots so any newly added or re-selected S1 survives.
                        cx.emit(DialogueMemoryEvent::ConsumeIsolatedQaTokens(
                            tokens,
                        ));
                    }
                    Ok(Err(err)) => {
                        let status = match &err {
                            IsolatedQaError::ProviderRejected {
                                status, ..
                            } => Some(*status),
                            _ => None,
                        };
                        let notice_key = err.notice_key();
                        if matches!(err, IsolatedQaError::SelectionChanged) {
                            cx.emit(DialogueMemoryEvent::RequestRevalidate);
                        }
                        // On any failure, keep the composer draft & selections intact.
                        ctrl.isolated_qa_banner =
                            Some(IsolatedQaBannerState::Error {
                                notice_key,
                                status,
                            });
                    }
                    Err(_) => {
                        ctrl.isolated_qa_banner =
                            Some(IsolatedQaBannerState::Error {
                                notice_key: "memory.qa_delivery_unknown",
                                status: None,
                            });
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(crate) fn render_isolated_qa_confirm_modal(
        controller: &Entity<Self>,
        i18n: &I18n,
        theme: ResolvedTheme,
        ui_ctx: &UiContext,
        cx: &App,
    ) -> Option<AnyElement> {
        let ctrl = controller.read(cx);
        let draft = ctrl.isolated_qa_confirm.as_ref()?;
        let cancel_focus = ctrl.isolated_qa_cancel_focus.clone();

        let title = i18n.t("memory.qa_confirm_title");
        let count_str = draft.items.len().to_string();
        let used_str = draft.rendered_chars.to_string();
        let limit_str = MAX_ISOLATED_QA_MEMORY_CHARS.to_string();
        let over_budget = draft.budget_error.is_some();

        let mut items_list =
            ui::scroll_area("isolated-qa-confirm-items-scroll", &theme)
                .a11y_label(i18n.t("a11y.scroll_isolated_qa_confirm_items"))
                .max_h_viewport(px(220.))
                .contain_scroll()
                .viewport_style(move |vp| vp.flex().flex_col().gap(px(6.)));

        for (idx, item) in draft.items.iter().enumerate() {
            let (scope_label, is_matter) =
                draft.scope_labels.get(idx).cloned().unwrap_or_default();
            let item_title = if item.title.is_empty() {
                i18n.t("memory.untitled_item")
            } else {
                item.title.clone()
            };
            items_list = items_list.child(
                div()
                    .w_full()
                    .min_w_0()
                    .rounded(theme.radius_control())
                    .border_1()
                    .border_color(theme.control_border())
                    .bg(theme.card())
                    .px(px(10.))
                    .py(px(8.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .flex_none()
                                    .px(px(6.))
                                    .py(px(1.))
                                    .rounded(px(4.))
                                    .bg(if is_matter {
                                        theme.status_active_bg()
                                    } else {
                                        theme.soft()
                                    })
                                    .font(ui::ui_font())
                                    .text_size(theme.caption_size())
                                    .text_color(if is_matter {
                                        theme.status_active()
                                    } else {
                                        theme.muted()
                                    })
                                    .child(scope_label),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .truncate()
                                    .font(ui::ui_font())
                                    .text_size(theme.helper_size())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.ink())
                                    .child(item_title),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .font(ui::ui_font())
                            .text_size(theme.helper_size())
                            .line_height(theme.multiline_line_height())
                            .text_color(theme.ink())
                            .whitespace_normal()
                            .child(item.body.clone()),
                    ),
            );
        }

        let mut body = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .font(ui::ui_font())
                    .text_size(theme.helper_size())
                    .line_height(theme.multiline_line_height())
                    .text_color(theme.muted())
                    .whitespace_normal()
                    .child(i18n.t("memory.qa_confirm_subtitle")),
            )
            .child(
                div()
                    .w_full()
                    .rounded(theme.radius_control())
                    .bg(theme.soft())
                    .px(px(10.))
                    .py(px(6.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .font(ui::ui_font())
                            .text_size(theme.caption_size())
                            .text_color(theme.muted())
                            .child(i18n.t("memory.qa_confirm_destination")),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .font(ui::ui_font())
                            .text_size(theme.caption_size())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.ink())
                            .child(draft.destination.display_summary()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .font(ui::ui_font())
                            .text_size(theme.caption_size())
                            .text_color(theme.muted())
                            .child(i18n.t("memory.qa_confirm_question")),
                    )
                    .child(
                        ui::scroll_area(
                            "isolated-qa-confirm-question-scroll",
                            &theme,
                        )
                        .a11y_label(i18n.t("a11y.scroll_isolated_qa_question"))
                        .max_h_viewport(px(140.))
                        .contain_scroll()
                        .child(
                            div()
                                .w_full()
                                .rounded(theme.radius_control())
                                .border_1()
                                .border_color(theme.control_border())
                                .bg(theme.card())
                                .px(px(10.))
                                .py(px(8.))
                                .font(ui::ui_font())
                                .text_size(theme.helper_size())
                                .line_height(theme.multiline_line_height())
                                .text_color(theme.ink())
                                .whitespace_normal()
                                .child(draft.question.clone()),
                        ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .font(ui::ui_font())
                                    .text_size(theme.caption_size())
                                    .text_color(theme.muted())
                                    .child(i18n.tf(
                                        "memory.qa_confirm_items",
                                        &[("count", count_str.as_str())],
                                    )),
                            )
                            .child(
                                div()
                                    .font(ui::ui_font())
                                    .text_size(theme.caption_size())
                                    .text_color(if over_budget {
                                        theme.status_attention()
                                    } else {
                                        theme.muted()
                                    })
                                    .child(i18n.tf(
                                        "memory.qa_confirm_budget",
                                        &[
                                            ("used", used_str.as_str()),
                                            ("limit", limit_str.as_str()),
                                        ],
                                    )),
                            ),
                    )
                    .child(items_list),
            );

        if let Some(err_key) = draft.budget_error {
            body = body.child(
                ui::Notice::new("isolated-qa-confirm-error", i18n.t(err_key))
                    .error()
                    .bordered()
                    .aria_label(i18n.t(err_key)),
            );
        }

        let cancel_target = controller.clone();
        let confirm_target = controller.clone();
        let shell =
            ui::ModalShell::new("isolated-qa-confirm-dialog", title.clone())
                .layer_id("isolated-qa-confirm-layer")
                .size(ui::ModalSize::Medium)
                .scrollable(false)
                .title(title)
                .body(body)
                .footer_leading(focusable_secondary_button(
                    "cancel-isolated-qa",
                    i18n.t("more.cancel"),
                    &cancel_focus,
                    false,
                    theme,
                    move |_, _, cx| {
                        cx.stop_propagation();
                        cancel_target.update(cx, |c, cx| {
                            let _ = c.cancel_isolated_qa_confirm(cx);
                        });
                    },
                ))
                .footer(
                    ui::Button::new(
                        "confirm-isolated-qa",
                        i18n.t("memory.qa_confirm_action"),
                    )
                    .variant(ui::ControlVariant::Primary)
                    .disabled(over_budget)
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        confirm_target
                            .update(cx, Self::confirm_isolated_qa_send);
                    }),
                )
                .debug_selector("isolated-qa-confirm-bounds");

        Some(shell.render(&theme, ui_ctx, cx))
    }

    pub(crate) fn render_isolated_qa_banner(
        controller: &Entity<Self>,
        i18n: &I18n,
        theme: ResolvedTheme,
        cx: &App,
    ) -> Option<AnyElement> {
        let state = controller.read(cx).isolated_qa_banner.as_ref()?.clone();
        let dismiss_target = controller.clone();
        let inner = match state {
            IsolatedQaBannerState::Loading {
                destination_label,
                item_count,
                ..
            } => {
                let count_str = item_count.to_string();
                let text = i18n.tf(
                    "memory.qa_loading",
                    &[
                        ("destination", destination_label.as_str()),
                        ("count", count_str.as_str()),
                    ],
                );
                div()
                    .w_full()
                    .rounded(theme.radius_control())
                    .border_1()
                    .border_color(theme.control_border())
                    .bg(theme.card())
                    .px(px(12.))
                    .py(px(8.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .font(ui::ui_font())
                            .text_size(theme.helper_size())
                            .text_color(theme.ink())
                            .child(text),
                    )
                    .child(
                        ui::Button::new(
                            "isolated-qa-cancel-loading",
                            i18n.t("more.cancel"),
                        )
                        .variant(ui::ControlVariant::Secondary)
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            dismiss_target.update(cx, |c, cx| {
                                let _ = c.dismiss_isolated_qa_banner(cx);
                            });
                        }),
                    )
                    .into_any_element()
            }
            IsolatedQaBannerState::Answered {
                answer,
                destination_label,
            } => {
                let dismiss_label = i18n.t("memory.qa_dismiss");
                div()
                    .id("isolated-qa-answer-card")
                    .debug_selector(|| "isolated-qa-answer-card".to_owned())
                    .w_full()
                    .rounded(theme.radius_control())
                    .border_1()
                    .border_color(theme.control_border())
                    .bg(theme.card())
                    .px(px(12.))
                    .py(px(10.))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.))
                                    .font(ui::ui_font())
                                    .text_size(theme.caption_size())
                                    .text_color(theme.muted())
                                    .child(ui::icons::eye_off().size(px(12.)))
                                    .child(format!(
                                        "{} · {}",
                                        i18n.t("memory.qa_banner_badge"),
                                        destination_label
                                    )),
                            )
                            .child(
                                ui::interactive(
                                    "isolated-qa-dismiss",
                                    dismiss_label,
                                    &theme,
                                )
                                .size(px(22.))
                                .rounded(theme.radius_pill())
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_color(theme.muted())
                                .cursor_pointer()
                                .hover(move |s| {
                                    s.bg(theme.dock_hover())
                                        .text_color(theme.ink())
                                })
                                .child(ui::icons::x().size(px(12.)))
                                .on_click(
                                    move |_, _, cx| {
                                        cx.stop_propagation();
                                        dismiss_target.update(cx, |c, cx| {
                                            let _ = c
                                                .dismiss_isolated_qa_banner(cx);
                                        });
                                    },
                                ),
                            ),
                    )
                    .child(
                        ui::scroll_area("isolated-qa-answer-scroll", &theme)
                            .a11y_label(
                                i18n.t("a11y.scroll_isolated_qa_answer"),
                            )
                            .max_h_viewport(px(220.))
                            .contain_scroll()
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .font(ui::ui_font())
                                    .text_size(theme.body_size())
                                    .line_height(theme.multiline_line_height())
                                    .text_color(theme.ink())
                                    .whitespace_normal()
                                    .child(answer),
                            ),
                    )
                    .into_any_element()
            }
            IsolatedQaBannerState::Error { notice_key, status } => {
                let message = if let Some(code) = status {
                    let code_str = code.to_string();
                    i18n.tf(notice_key, &[("status", code_str.as_str())])
                } else {
                    i18n.t(notice_key)
                };
                ui::Notice::new("isolated-qa-error-notice", message.clone())
                    .error()
                    .bordered()
                    .aria_label(message)
                    .icon(ui::icons::info().size(px(13.)))
                    .trailing(
                        ui::interactive(
                            "isolated-qa-error-dismiss",
                            i18n.t("ui.close"),
                            &theme,
                        )
                        .size(px(20.))
                        .rounded(theme.radius_pill())
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_color(theme.muted())
                        .cursor_pointer()
                        .hover(move |s| {
                            s.bg(theme.dock_hover()).text_color(theme.ink())
                        })
                        .child(ui::icons::x().size(px(11.)))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            dismiss_target.update(cx, |c, cx| {
                                let _ = c.dismiss_isolated_qa_banner(cx);
                            });
                        }),
                    )
                    .theme(theme)
                    .into_any_element()
            }
        };

        Some(
            div()
                .w_full()
                .flex()
                .justify_center()
                .px(theme.space(32.))
                .pb(theme.space(6.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .max_w(px(crate::STAGE_MAX_W))
                        .child(inner),
                )
                .into_any_element(),
        )
    }
}
