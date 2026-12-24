//! The fold and its detail rows share the same public, localized facts.
use super::ChatFeed;
use crate::history::{
    FoldMeta,
    progress::{Action, Group, State},
};
use flowy_ui as theme;
use gpui::{Context, div, prelude::*, px};

impl ChatFeed {
    pub(in crate::feed) fn activity_label(&self, group: &Group) -> String {
        let key = match group.state {
            State::Active => match group.action {
                Action::Dispatch => "chat.bg_task_running",
                Action::Read => "chat.reading_file",
                Action::Update => "chat.progress_updating_files",
                Action::Search | Action::Fetch => "chat.progress_fetching_web",
                Action::Find => "chat.progress_searching_workspace",
                Action::Check => "chat.progress_checking_deliverables",
                Action::Other => "chat.question_processing",
            },
            State::Done => match group.action {
                Action::Dispatch => "chat.question_scheduled",
                Action::Read => "chat.activity_read",
                Action::Update => "chat.activity_updated",
                Action::Search => "chat.activity_searched",
                Action::Fetch => "chat.activity_opened",
                Action::Find => "chat.activity_found",
                Action::Check => "chat.activity_checked",
                Action::Other => "studio.status_completed",
            },
            State::Waiting => "chat.status_waiting_for_user",
            State::Failed => "chat.status_error",
            State::Unknown => "chat.activity_unknown",
        };
        let mut label = self.t(key);
        match group.files.as_slice() {
            [] if group.action == Action::Other
                || (group.state == State::Done
                    && matches!(
                        group.action,
                        Action::Read | Action::Update
                    )) =>
            {
                if group.state == State::Done {
                    return self.tf(
                        "chat.steps_done_summary",
                        &[("count", &group.calls.to_string())],
                    );
                }
                label = format!("{} · {label}", self.t("chat.activity_other"));
            }
            [] => {}
            [file] => label = format!("{label} {file}"),
            files => {
                label = format!(
                    "{label} {}",
                    self.tf(
                        "chat.file_changes",
                        &[("count", &files.len().to_string())]
                    )
                );
            }
        }
        label
    }

    pub(super) fn progress_summary(&self, meta: &FoldMeta) -> (String, State) {
        let groups = &meta.progress.groups;
        let active = groups.iter().find(|g| g.state == State::Active);
        let waiting = groups.iter().find(|g| g.state == State::Waiting);
        let failed = groups.iter().find(|g| g.state == State::Failed);
        let primary = waiting
            .or(active)
            .or(failed)
            .or_else(|| groups.iter().find(|g| g.state == State::Unknown))
            .or_else(|| groups.last());
        let Some(group) = primary else {
            return (
                self.tf(
                    "chat.steps_live_summary",
                    &[("count", &meta.step_count.to_string())],
                ),
                State::Unknown,
            );
        };
        let mut label = self.activity_label(group);
        if group.state == State::Active {
            let count = groups
                .iter()
                .filter(|g| g.state == State::Active)
                .map(|g| g.calls)
                .sum::<usize>();
            if count > 1 {
                label = format!(
                    "{label} · {}",
                    self.tf(
                        "chat.activity_parallel",
                        &[("n", &(count - 1).to_string())]
                    )
                );
            }
        } else if group.state == State::Failed
            && groups.iter().any(|g| g.state == State::Done)
        {
            label = self.t("chat.status_partial");
        } else if group.state == State::Done && groups.len() > 1 {
            let calls = groups.iter().map(|g| g.calls).sum::<usize>();
            label = self.tf(
                "chat.steps_done_summary",
                &[("count", &calls.to_string())],
            );
            if group.action != Action::Other {
                label = format!("{label} · {}", self.activity_label(group));
            }
        }
        if !meta.progress.sources.is_empty() {
            label = format!(
                "{label} · {}",
                self.tf(
                    "chat.activity_sources",
                    &[("n", &meta.progress.sources.len().to_string())]
                )
            );
        }
        (label, group.state)
    }

    pub(in crate::feed) fn source_links(
        &self,
        mut body: gpui::Div,
        row: &str,
        sources: &[crate::history::progress::Source],
        multiple: bool,
        cx: &Context<'_, Self>,
    ) -> gpui::Div {
        for (i, source) in sources.iter().enumerate() {
            let url = source.url.clone();
            let title = source.title.as_ref().map_or_else(
                || source.host.clone(),
                |title| format!("{} · {title}", source.host),
            );
            let kind = self.t(if source.opened {
                "chat.activity_opened"
            } else {
                "chat.activity_searched"
            });
            let label = if multiple {
                format!("{title} · {kind}")
            } else {
                title
            };
            body = body.child(
                theme::interactive(
                    gpui::SharedString::from(format!(
                        "progress-source-{row}-{i}"
                    )),
                    label.clone(),
                    &self.theme,
                )
                .debug_selector(|| "chat-progress-source".to_owned())
                .max_w_full()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(6.))
                .py(px(4.))
                .px(px(3.))
                .rounded(self.theme.radius_control())
                .cursor_pointer()
                .hover(|s| s.bg(self.theme.hover_bg()))
                .child(theme::icons::external_link().size(px(12.)))
                .child(div().min_w_0().truncate().child(label))
                .on_click(cx.listener(move |_, _, _, cx| cx.open_url(&url))),
            );
        }
        body
    }

    pub(super) fn progress_details(
        &self,
        index: usize,
        meta: &FoldMeta,
        cx: &Context<'_, Self>,
    ) -> gpui::Div {
        let row = self.row_ids[index];
        let mut body = div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .items_start()
            .pl(self.theme.space(12.))
            .border_l_1()
            .border_color(self.theme.hairline())
            .gap(self.theme.space(4.))
            .text_size(self.theme.caption_size())
            .text_color(self.theme.muted());
        let multiple = meta.progress.groups.len() > 1;
        for group in &meta.progress.groups {
            if multiple {
                body =
                    body.child(self.progress_title(
                        self.activity_label(group),
                        group.state,
                    ));
            }
            if !multiple || group.files.len() > 1 {
                for file in &group.files {
                    body = body.child(
                        div()
                            .max_w_full()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .pl(px(if multiple { 20. } else { 3. }))
                            .py(px(4.))
                            .gap(px(6.))
                            .child(theme::icons::file_text().size(px(12.)))
                            .child(
                                div().min_w_0().truncate().child(file.clone()),
                            ),
                    );
                }
            }
        }
        body = self.source_links(
            body,
            &row.to_string(),
            &meta.progress.sources,
            multiple,
            cx,
        );
        let turn = self.turn_index_for_row(index);
        let inspect = self.t("chat.inspect_call_detail");
        body.child(
            theme::interactive(
                ("progress-inspect", row),
                inspect.clone(),
                &self.theme,
            )
            .cursor_pointer()
            .py(px(4.))
            .hover(|s| s.text_color(self.theme.ink()))
            .child(inspect)
            .on_click(cx.listener(move |_, _, _, cx| {
                cx.emit(crate::ports::InspectRequest::Diagnostics {
                    session_id: None,
                    sub_view: crate::ports::DiagnosticsSubView::Calls,
                    filter: None,
                    focus: Some(crate::ports::InspectFocus::Turn(turn)),
                });
            })),
        )
    }
}
