//! Read-only zero-member summary stage, results strip, unassigned works strip,
//! and member detail strip for [`super::TeamCanvasView`].

use flowy_ui as theme;
use flowy_ui::Clickable as _;
use gpui::{AnyElement, Context, FontWeight, div, prelude::*, px};

use super::canvas_view::TeamCanvasView;
use super::scene::{
    ProjectedScene, ResultAvailability, TeamCanvasScene, TeamMemberNode,
    TeamResultItem, TeamResultKind, TeamStageKind,
};

impl TeamCanvasView {
    pub(in crate::team) fn render_zero_member_stage(
        &self,
        scene: &TeamCanvasScene,
        projected: &ProjectedScene,
    ) -> AnyElement {
        let t = self.theme;
        let mut col = div()
            .debug_selector(|| "team-canvas-summary-stage".to_owned())
            .flex_1()
            .min_w_0()
            .w_full()
            .p(px(16.))
            .bg(t.canvas())
            .flex()
            .flex_col()
            .gap(px(10.));

        if scene.task.unassigned_task {
            col = col.child(
                div()
                    .debug_selector(|| "team-canvas-unassigned-task".to_owned())
                    .p(px(12.))
                    .rounded(t.radius_card())
                    .border_1()
                    .border_color(t.hairline())
                    .bg(t.card())
                    .text_size(t.body_size())
                    .text_color(t.muted())
                    .child(self.labels.unassigned_task_body.clone()),
            );
        } else if projected.stage == TeamStageKind::Unavailable {
            col = col.child(
                div()
                    .debug_selector(|| {
                        "team-canvas-conclusion-unavailable".to_owned()
                    })
                    .p(px(12.))
                    .rounded(t.radius_card())
                    .border_1()
                    .border_color(t.hairline())
                    .bg(t.card())
                    .text_size(t.body_size())
                    .text_color(t.muted())
                    .child(self.labels.conclusion_unavailable_body.clone()),
            );
        }

        if !scene.task.results.is_empty() {
            col = col.child(self.render_results_strip(&scene.task.results));
        }

        if !scene.task.unassigned_works.is_empty() {
            col =
                col.child(self.render_unassigned_works_strip(
                    &scene.task.unassigned_works,
                ));
        }

        col.into_any_element()
    }

    pub(in crate::team) fn render_results_strip(
        &self,
        results: &[TeamResultItem],
    ) -> AnyElement {
        let t = self.theme;
        let mut strip = div()
            .debug_selector(|| "team-canvas-results-strip".to_owned())
            .w_full()
            .px(px(12.))
            .py(px(8.))
            .bg(t.card())
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .text_size(t.helper_size())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.muted())
                    .child(self.labels.results_heading.clone()),
            );

        for item in results {
            let (kind_label, body_text) = match &item.kind {
                TeamResultKind::Conclusion { summary, as_of, .. } => {
                    let base = summary
                        .as_deref()
                        .unwrap_or(&self.labels.conclusion_unavailable_body);
                    let text = match as_of.as_deref() {
                        Some(date) if !date.is_empty() => {
                            format!("{base} · {date}")
                        }
                        _ => base.to_owned(),
                    };
                    (&self.labels.result_kind_conclusion, text)
                }
                TeamResultKind::Receipt { status_text, .. } => {
                    (&self.labels.result_kind_receipt, status_text.clone())
                }
                TeamResultKind::Artifact {
                    display_name,
                    proven_version,
                    ..
                } => (
                    &self.labels.result_kind_artifact,
                    format!("{display_name} ({proven_version})"),
                ),
            };
            let mut row = div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    theme::StatusPill::new(kind_label.clone())
                        .compact()
                        .colors(t.soft(), t.ink()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .text_size(t.helper_size())
                        .text_color(t.ink())
                        .child(body_text),
                );
            match item.availability {
                ResultAvailability::Available => {}
                ResultAvailability::Missing => {
                    row = row.child(
                        theme::StatusPill::new(
                            self.labels.result_missing_badge.clone(),
                        )
                        .compact()
                        .colors(t.viz_warn_bg(), t.viz_warn_ink()),
                    );
                }
                ResultAvailability::Unverified => {
                    row = row.child(
                        theme::StatusPill::new(
                            self.labels.result_unverified_badge.clone(),
                        )
                        .compact()
                        .colors(t.soft(), t.muted()),
                    );
                }
            }
            strip = strip.child(row);
        }

        strip.into_any_element()
    }

    pub(in crate::team) fn render_unassigned_works_strip(
        &self,
        works: &[TeamMemberNode],
    ) -> AnyElement {
        let t = self.theme;
        let mut strip = div()
            .debug_selector(|| "team-canvas-unassigned-works".to_owned())
            .w_full()
            .px(px(12.))
            .py(px(8.))
            .bg(t.card())
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .text_size(t.helper_size())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(t.muted())
                    .child(format!(
                        "{} ({})",
                        self.labels.unassigned_works_heading,
                        works.len()
                    )),
            );
        for work in works {
            let reason = work.unassigned_reason.as_deref().unwrap_or("");
            let line = if reason.is_empty() {
                format!("{} · {}", work.display_title, work.short_status)
            } else {
                format!(
                    "{} · {} ({reason})",
                    work.display_title, work.short_status
                )
            };
            strip = strip.child(
                div()
                    .text_size(t.helper_size())
                    .text_color(t.muted())
                    .child(line),
            );
        }
        strip.into_any_element()
    }

    pub(in crate::team) fn render_detail_strip(
        &self,
        member: &TeamMemberNode,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let t = self.theme;
        let assists = member.sorted_assists();
        let mut panel = div()
            .debug_selector(|| "team-canvas-detail-panel".to_owned())
            .w_full()
            .px(px(12.))
            .py(px(10.))
            .bg(t.card())
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .font(theme::ui_font())
                            .text_size(t.body_size())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(t.ink())
                            .child(format!(
                                "{} · {}",
                                self.labels.detail_heading,
                                member.display_title
                            )),
                    )
                    .child(
                        theme::Button::new(
                            "team-canvas-detail-back",
                            self.labels.detail_back_label.clone(),
                        )
                        .variant(theme::ControlVariant::Secondary)
                        .size(theme::ControlSize::Small)
                        .on_click(cx.listener(
                            |view, _, _, cx| {
                                view.close_detail(cx);
                            },
                        )),
                    ),
            )
            .child(
                div()
                    .text_size(t.helper_size())
                    .text_color(t.muted())
                    .child(if self.session_members {
                        format!(
                            "{} · {}",
                            member.short_status,
                            member.activity_hint.as_deref().unwrap_or_default()
                        )
                    } else {
                        format!(
                            "{} · {} {} · {} {}",
                            member.short_status,
                            member.step_count,
                            self.labels.steps_unit,
                            member.background_jobs.len(),
                            self.labels.jobs_unit,
                        )
                    }),
            );

        if let Some(reason) = &member.blocker_reason {
            panel = panel.child(
                div()
                    .text_size(t.helper_size())
                    .text_color(t.viz_warn_ink())
                    .child(reason.clone()),
            );
        }

        if !member.background_jobs.is_empty() {
            let summary = member
                .background_jobs
                .iter()
                .map(|job| format!("{} ({})", job.job_id, job.state_text))
                .collect::<Vec<_>>()
                .join(" · ");
            panel = panel.child(
                div()
                    .text_size(t.helper_size())
                    .text_color(t.muted())
                    .child(format!(
                        "{}: {summary}",
                        self.labels.detail_jobs_heading
                    )),
            );
        }

        if !assists.is_empty() {
            let summary = assists
                .iter()
                .map(|a| {
                    format!("#{} {} ({})", a.ordinal, a.label, a.phase_text)
                })
                .collect::<Vec<_>>()
                .join(" · ");
            panel = panel.child(
                div()
                    .debug_selector(|| "team-canvas-detail-assists".to_owned())
                    .text_size(t.helper_size())
                    .text_color(t.muted())
                    .child(format!(
                        "{}: {summary}",
                        self.labels.detail_assists_heading
                    )),
            );
        }

        panel.into_any_element()
    }
}
