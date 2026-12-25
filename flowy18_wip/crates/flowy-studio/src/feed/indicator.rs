//! Bottom elapsed-time working indicator, delivery retry prompt, and
//! error copy / diagnostics inspect actions.

use flowy_ui::prelude::*;
use flowy_ui::{self as theme, ResolvedTheme, UiContext};
use gpui::{Context, Render, Subscription, Window, div, prelude::*, px};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorkingIndicatorEvent {
    RetryDelivery,
    CopyError,
    InspectError,
}

impl gpui::EventEmitter<WorkingIndicatorEvent> for WorkingIndicator {}

pub struct WorkingIndicator {
    pub(super) label: String,
    elapsed: Option<String>,
    waiting: bool,
    pub(super) visible: bool,
    pub(super) error: bool,
    pub(super) retry: bool,
    pub(super) retry_label: String,
    pub(super) copy_error_label: String,
    pub(super) copied_label: String,
    pub(super) inspect_error_label: String,
    error_copied: bool,
    copy_epoch: u64,
    theme: ResolvedTheme,
    _theme_sub: Subscription,
}

impl WorkingIndicator {
    pub(crate) fn new(ui: UiContext, cx: &mut Context<'_, Self>) -> Self {
        let theme = ui.theme.read(cx).resolved();
        let theme_sub = cx.observe(&ui.theme, |indicator, entity, cx| {
            indicator.theme = entity.read(cx).resolved();
            cx.notify();
        });
        Self {
            label: String::new(),
            elapsed: None,
            waiting: false,
            visible: false,
            error: false,
            retry: false,
            retry_label: String::new(),
            copy_error_label: String::new(),
            copied_label: String::new(),
            inspect_error_label: String::new(),
            error_copied: false,
            copy_epoch: 0,
            theme,
            _theme_sub: theme_sub,
        }
    }

    #[cfg(test)]
    pub(crate) const fn is_visible(&self) -> bool {
        self.visible
    }

    #[cfg(test)]
    pub(crate) const fn is_error(&self) -> bool {
        self.error
    }

    #[cfg(test)]
    pub(crate) fn label(&self) -> &str {
        &self.label
    }

    pub(crate) fn set_label(
        &mut self,
        label: String,
        visible: bool,
        error: bool,
        cx: &mut Context<'_, Self>,
    ) {
        if self.label != label || self.visible != visible || self.error != error
        {
            self.label = label;
            self.visible = visible;
            self.error = error;
            if !error {
                self.error_copied = false;
            }
            cx.notify();
        }
    }

    pub(crate) fn set_progress(
        &mut self,
        elapsed: Option<String>,
        waiting: bool,
        cx: &mut Context<'_, Self>,
    ) {
        if self.elapsed != elapsed || self.waiting != waiting {
            self.waiting = waiting;
            self.elapsed = elapsed;
            cx.notify();
        }
    }

    pub(crate) fn set_retry(
        &mut self,
        retry: bool,
        retry_label: String,
        cx: &mut Context<'_, Self>,
    ) {
        if self.retry != retry || self.retry_label != retry_label {
            self.retry = retry;
            self.retry_label = retry_label;
            cx.notify();
        }
    }

    pub(crate) fn set_error_actions(
        &mut self,
        copy_error_label: String,
        copied_label: String,
        inspect_error_label: String,
        cx: &mut Context<'_, Self>,
    ) {
        if self.copy_error_label != copy_error_label
            || self.copied_label != copied_label
            || self.inspect_error_label != inspect_error_label
        {
            self.copy_error_label = copy_error_label;
            self.copied_label = copied_label;
            self.inspect_error_label = inspect_error_label;
            cx.notify();
        }
    }

    pub(crate) fn mark_error_copied(&mut self, cx: &mut Context<'_, Self>) {
        self.copy_epoch = self.copy_epoch.wrapping_add(1);
        let epoch = self.copy_epoch;
        self.error_copied = true;
        cx.notify();
        cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(crate::motion::COPY_FEEDBACK)
                .await;
            let _ = weak.update(cx, |indicator, cx| {
                if indicator.copy_epoch == epoch {
                    indicator.error_copied = false;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    #[cfg(test)]
    pub(crate) fn label_for_test(&self) -> &str {
        &self.label
    }

    #[cfg(test)]
    pub(crate) const fn retry_enabled(&self) -> bool {
        self.retry
    }
}

impl Render for WorkingIndicator {
    fn render(
        &mut self,
        _: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> impl IntoElement {
        let retry = self.retry;
        let retry_label = self.retry_label.clone();
        let show_error_actions = self.error
            && !self.copy_error_label.is_empty()
            && !self.inspect_error_label.is_empty();
        let copied = self.error_copied;
        let copy_label = if copied && !self.copied_label.is_empty() {
            self.copied_label.clone()
        } else {
            self.copy_error_label.clone()
        };
        let inspect_label = self.inspect_error_label.clone();
        let t = self.theme;
        let root = div().id("chat-working").min_w_0().max_w_full();
        if !self.visible {
            return root;
        }
        let icon = if self.error {
            theme::icons::circle_alert().text_color(t.danger())
        } else if self.waiting {
            theme::icons::clock().text_color(t.status_attention())
        } else {
            theme::icons::loader_circle()
                .spinning(t.motion_policy())
                .text_color(t.status_active())
        };
        let label = div()
            .id("chat-working-label")
            .role(gpui::Role::Status)
            .aria_label(self.label.clone())
            .min_w_0()
            .truncate()
            .child(crate::selectable::label(self.label.clone()));
        // Keep the clock outside the status node for screen readers.
        let status = div()
            .min_w_0()
            .max_w_full()
            .flex()
            .items_center()
            .gap(t.space(8.))
            .text_size(t.helper_size())
            .text_color(if self.error { t.danger() } else { t.muted() })
            .child(icon.flex_none().size(px(14.)))
            .child(label)
            .when_some(self.elapsed.clone(), |row, elapsed| {
                row.child(
                    div()
                        .flex_none()
                        .font(theme::mono_font())
                        .text_size(t.caption_size())
                        .text_color(t.muted())
                        .child(elapsed),
                )
            });
        root.debug_selector(|| "chat-working".to_owned())
            .font(theme::ui_font())
            .flex()
            .flex_col()
            .justify_center()
            .min_h(t.space(32.))
            .gap(t.space(6.))
            .when(self.error, |el| {
                el.w_full()
                    .mb(t.space(8.))
                    .bg(t.card())
                    .border_1()
                    .border_color(t.hairline())
                    .rounded(t.radius_card())
                    .px(t.space(12.))
                    .py(t.space(10.))
            })
            .child(status)
            .when(show_error_actions || retry, |el| {
                el.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(t.space(6.))
                        .when(show_error_actions, |row| {
                            row.child(
                                div()
                                    .flex_none()
                                    .debug_selector(|| {
                                        "chat-working-copy-error".to_owned()
                                    })
                                    .child(
                                        theme::Button::new(
                                            "chat-working-copy-error",
                                            copy_label,
                                        )
                                        .size(theme::ControlSize::Small)
                                        .variant(
                                            theme::ControlVariant::Secondary,
                                        )
                                        .icon(if copied {
                                            theme::icons::check().size(px(12.))
                                        } else {
                                            theme::icons::copy().size(px(12.))
                                        })
                                        .on_click(cx.listener(|_, _, _, cx| {
                                            cx.emit(
                                            WorkingIndicatorEvent::CopyError,
                                        );
                                        })),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .debug_selector(|| {
                                        "chat-working-inspect-error".to_owned()
                                    })
                                    .child(
                                        theme::Button::new(
                                            "chat-working-inspect-error",
                                            inspect_label,
                                        )
                                        .size(theme::ControlSize::Small)
                                        .variant(theme::ControlVariant::Ghost)
                                        .on_click(cx.listener(|_, _, _, cx| {
                                            cx.emit(
                                            WorkingIndicatorEvent::InspectError,
                                        );
                                        })),
                                    ),
                            )
                        })
                        .when(retry, |row| {
                            row.child(
                                theme::Button::new(
                                    "chat-retry-delivery",
                                    retry_label,
                                )
                                .size(theme::ControlSize::Small)
                                .variant(theme::ControlVariant::Secondary)
                                .on_click(
                                    cx.listener(|_, _, _, cx| {
                                        cx.emit(
                                        WorkingIndicatorEvent::RetryDelivery,
                                    );
                                    }),
                                ),
                            )
                        }),
                )
            })
    }
}
