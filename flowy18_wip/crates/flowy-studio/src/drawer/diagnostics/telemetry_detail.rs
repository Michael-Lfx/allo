//! Invocation telemetry key-value block and expanded span detail payload box.

use flowy_ui as theme;
use flowy_ui::prelude::*;
use gpui::{AnyElement, Entity, FontWeight, SharedString, div, prelude::*, px};

use crate::board::context_report::{
    cache_hit_pct, format_tokens_with_accuracy,
};
use crate::panel::StudioPanel;
use crate::ports::{
    ContextAccuracy, InvocationSpan, InvocationStatus, InvocationTelemetry,
};

impl StudioPanel {
    fn render_diag_telemetry_block(
        &self,
        tel: &InvocationTelemetry,
        span_id: &str,
        scope_prefix: &'static str,
    ) -> Option<AnyElement> {
        let mut rows: Vec<(&'static str, String, String, bool)> = Vec::new();

        let model_provider = match (
            tel.model_id.as_deref().filter(|s| !s.trim().is_empty()),
            tel.provider.as_deref().filter(|s| !s.trim().is_empty()),
        ) {
            (Some(model), Some(provider)) => {
                Some(format!("{model} ({provider})"))
            }
            (Some(model), None) => Some(model.to_owned()),
            (None, Some(provider)) => Some(provider.to_owned()),
            (None, None) => None,
        };
        if let Some(value) = model_provider {
            rows.push(("model", self.t("diag.tel_model"), value, false));
        }

        let latency = match (tel.duration_ms, tel.ttft_ms) {
            (Some(dur), Some(ttft)) => Some(format!("{dur}ms (TTFT {ttft}ms)")),
            (Some(dur), None) => Some(format!("{dur}ms")),
            (None, Some(ttft)) => Some(format!("TTFT {ttft}ms")),
            (None, None) => None,
        };
        if let Some(value) = latency {
            rows.push(("latency", self.t("diag.tel_latency"), value, false));
        }

        if tel.input_tokens.is_some() || tel.output_tokens.is_some() {
            let inp = format_tokens_with_accuracy(
                tel.input_tokens.unwrap_or(0),
                ContextAccuracy::ProviderReported,
            );
            let out = format_tokens_with_accuracy(
                tel.output_tokens.unwrap_or(0),
                ContextAccuracy::ProviderReported,
            );
            let mut token_str = format!("{inp} in / {out} out");
            if let Some(cached) = tel.cache_read_tokens.filter(|&n| n > 0) {
                let pct = cache_hit_pct(tel.input_tokens.unwrap_or(0), cached);
                let hit_str = self.tf(
                    "diag.ctx_cache_hit",
                    &[
                        ("pct", &pct.to_string()),
                        (
                            "tokens",
                            &format_tokens_with_accuracy(
                                cached,
                                ContextAccuracy::ProviderReported,
                            ),
                        ),
                    ],
                );
                token_str = format!("{token_str} | {hit_str}");
            }
            if let Some(written) = tel.cache_write_tokens.filter(|&n| n > 0) {
                token_str = format!(
                    "{token_str} (+{} cache write)",
                    format_tokens_with_accuracy(
                        written,
                        ContextAccuracy::ProviderReported
                    )
                );
            }
            rows.push(("tokens", self.t("diag.tel_tokens"), token_str, false));
        }

        if let Some(reason) =
            tel.stop_reason.as_deref().filter(|s| !s.trim().is_empty())
        {
            rows.push((
                "stop",
                self.t("diag.tel_stop_reason"),
                reason.to_owned(),
                false,
            ));
        }

        let status_parts: Vec<String> = [
            tel.http_status.map(|code| format!("HTTP {code}")),
            tel.error_code
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(str::to_owned),
        ]
        .into_iter()
        .flatten()
        .collect();
        if !status_parts.is_empty() {
            let is_err_status = tel.http_status.is_some_and(|c| c >= 400)
                || tel.error_code.is_some();
            rows.push((
                "status",
                self.t("diag.tel_status"),
                status_parts.join(" | "),
                is_err_status,
            ));
        }

        if let Some(req_id) =
            tel.request_id.as_deref().filter(|s| !s.trim().is_empty())
        {
            rows.push((
                "req",
                self.t("diag.tel_request_id"),
                req_id.to_owned(),
                false,
            ));
        }

        if rows.is_empty() {
            return None;
        }

        let mut block = div()
            .debug_selector({
                let sel = format!("{scope_prefix}-tel-box-{span_id}");
                move || sel
            })
            .w_full()
            .px(px(10.))
            .py(px(7.))
            .rounded(self.theme.radius_control())
            .bg(self.theme.canvas())
            .flex()
            .flex_col()
            .gap(px(4.));

        for (field_key, label, value, highlight_err) in rows {
            let value_color = if highlight_err {
                self.theme.danger()
            } else {
                self.theme.ink()
            };
            block = block.child(
                div()
                    .w_full()
                    .flex()
                    .items_start()
                    .justify_between()
                    .gap(px(8.))
                    .text_size(px(11.))
                    .child(
                        div()
                            .flex_none()
                            .text_color(self.theme.muted())
                            .child(crate::selectable::text(
                                SharedString::from(format!(
                                    "{scope_prefix}-tel-lbl-{field_key}-{span_id}"
                                )),
                                label,
                            )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_right()
                            .whitespace_normal()
                            .text_color(value_color)
                            .child(crate::selectable::text(
                                SharedString::from(format!(
                                    "{scope_prefix}-tel-val-{field_key}-{span_id}"
                                )),
                                value,
                            )),
                    ),
            );
        }

        Some(block.into_any_element())
    }

    pub(super) fn render_diag_span_detail_box(
        &self,
        span: &InvocationSpan,
        scope_prefix: &'static str,
        copied: bool,
        studio: &Entity<Self>,
    ) -> AnyElement {
        let is_error = matches!(span.status, InvocationStatus::Error);
        let rail_color = if is_error {
            self.theme.danger().opacity(0.5)
        } else {
            self.theme.control_border()
        };

        let mut detail = div()
            .ml(px(20.))
            .mr(px(8.))
            .mb(px(8.))
            .mt(px(2.))
            .pl(px(10.))
            .border_l_1()
            .border_color(rail_color)
            .flex()
            .flex_col()
            .gap(px(8.));

        if let Some(err) = span.error_message.as_deref()
            && !err.trim().is_empty()
        {
            detail = detail.child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.danger())
                            .child(crate::selectable::text(
                                SharedString::from(format!(
                                    "{scope_prefix}-err-lbl-{}",
                                    span.span_id
                                )),
                                self.t("diag.detail_error"),
                            )),
                    )
                    .child(
                        div()
                            .w_full()
                            .px(px(10.))
                            .py(px(7.))
                            .rounded(self.theme.radius_control())
                            .bg(self.theme.danger_bg())
                            .text_size(px(11.))
                            .text_color(self.theme.danger())
                            .whitespace_normal()
                            .child(crate::selectable::text(
                                SharedString::from(format!(
                                    "{scope_prefix}-err-txt-{}",
                                    span.span_id
                                )),
                                err.to_owned(),
                            )),
                    ),
            );
        }

        if let Some(tel) = span.telemetry.as_ref()
            && let Some(tel_block) = self.render_diag_telemetry_block(
                tel,
                &span.span_id,
                scope_prefix,
            )
        {
            detail = detail.child(tel_block);
        }

        if let Some(input) = span.input_payload.as_deref()
            && !input.trim().is_empty()
        {
            detail = detail.child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.muted())
                            .child(crate::selectable::text(
                                SharedString::from(format!(
                                    "{scope_prefix}-in-lbl-{}",
                                    span.span_id
                                )),
                                self.t("diag.detail_input"),
                            )),
                    )
                    .child(
                        div()
                            .w_full()
                            .px(px(10.))
                            .py(px(7.))
                            .rounded(self.theme.radius_control())
                            .bg(self.theme.canvas())
                            .text_size(px(11.))
                            .text_color(self.theme.ink())
                            .whitespace_normal()
                            .child(crate::selectable::text(
                                SharedString::from(format!(
                                    "{scope_prefix}-in-txt-{}",
                                    span.span_id
                                )),
                                input.to_owned(),
                            )),
                    ),
            );
        }

        if let Some(output) = span.output_payload.as_deref()
            && !output.trim().is_empty()
            && span.error_message.as_deref() != Some(output)
        {
            detail = detail.child(
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .text_size(px(11.))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(self.theme.muted())
                            .child(crate::selectable::text(
                                SharedString::from(format!(
                                    "{scope_prefix}-out-lbl-{}",
                                    span.span_id
                                )),
                                self.t("diag.detail_output"),
                            )),
                    )
                    .child(
                        div()
                            .w_full()
                            .px(px(10.))
                            .py(px(7.))
                            .rounded(self.theme.radius_control())
                            .bg(self.theme.canvas())
                            .text_size(px(11.))
                            .text_color(self.theme.ink())
                            .whitespace_normal()
                            .child(crate::selectable::text(
                                SharedString::from(format!(
                                    "{scope_prefix}-out-txt-{}",
                                    span.span_id
                                )),
                                output.to_owned(),
                            )),
                    ),
            );
        }

        let copy_id = span.span_id.clone();
        let weak_copy = studio.downgrade();
        detail = detail.child(
            div().flex().items_center().gap(px(6.)).child(
                theme::Button::new(
                    SharedString::from(format!(
                        "{scope_prefix}-detail-copy-{}",
                        span.span_id
                    )),
                    if copied {
                        self.t("chat.copied")
                    } else {
                        self.t("diag.copy_row")
                    },
                )
                .variant(theme::ControlVariant::Ghost)
                .size(theme::ControlSize::Small)
                .icon(if copied {
                    theme::icons::check().size(px(12.))
                } else {
                    theme::icons::copy().size(px(12.))
                })
                .on_click(move |_, _, cx| {
                    let _ = weak_copy.update(cx, |panel, cx| {
                        panel.copy_diagnostics_span(copy_id.clone(), cx);
                    });
                }),
            ),
        );

        detail.into_any_element()
    }
}
