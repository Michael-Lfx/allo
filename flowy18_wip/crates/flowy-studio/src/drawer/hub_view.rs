//! Pinned Tab 0 Workbench Hub: live search filter, calm borderless Quick
//! Launcher (including the sole Progress Board jump entry in the drawer),
//! on-demand failed verification banner, Deliverables list with hover-floating
//! actions and `FileIndexStatus`, published artifacts, and multi-Work list.

use flowy_agent::ChildWorkSummary;
use flowy_ui as theme;
use flowy_ui::status_pill;
use gpui::{
    AnyElement, Context, FontWeight, SharedString, Window, div, prelude::*, px,
};

use crate::drawer::shell::{DrawerCollapsibleReveal, effective_motion_policy};
use crate::drawer::{
    DeliverablesFilterMode, DeliverablesSource, DrawerTabId, InspectedWork,
    format_file_size, short_parent_path,
};
use crate::feed::{
    DeliverableItem, DeliverableVerifyBadge, FailedVerificationItem,
};
use crate::library::{ArtifactAvailability, LibraryItem};
use crate::panel::{StudioEvent, StudioPanel};

const HUB_VISIBLE_FILES: usize = 4;
const HUB_VISIBLE_WORKS: usize = 3;

/// Background-probed local file health for one workspace deliverable row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileIndexStatus {
    Available { len: u64 },
    MissingOrMoved,
}

impl FileIndexStatus {
    #[must_use]
    pub const fn is_missing(self) -> bool {
        matches!(self, Self::MissingOrMoved)
    }

    #[must_use]
    pub const fn len(self) -> Option<u64> {
        match self {
            Self::Available { len } => Some(len),
            Self::MissingOrMoved => None,
        }
    }
}

/// Probes safe local file status in a single `symlink_metadata` pass via the
/// shared [`crate::drawer::probe_file_fingerprint`] helper.
#[must_use]
pub fn probe_file_index_status(path: &str) -> FileIndexStatus {
    match crate::drawer::probe_file_fingerprint(path) {
        Some((_, len)) => FileIndexStatus::Available { len },
        None => FileIndexStatus::MissingOrMoved,
    }
}

#[must_use]
pub(in crate::drawer) fn can_open_deliverable_externally(
    path: &str,
    status: Option<FileIndexStatus>,
) -> bool {
    if status.is_some_and(FileIndexStatus::is_missing) {
        return false;
    }
    flowy_agent::can_open_with_default_app(path)
}

#[must_use]
pub(in crate::drawer) fn deliverable_matches_query(
    path: &str,
    kind_label: &str,
    query_lower: &str,
) -> bool {
    if query_lower.is_empty() {
        return true;
    }
    let name = crate::ports::basename(path).to_lowercase();
    let display = crate::ports::display_path_str(path).to_lowercase();
    let kind = kind_label.to_lowercase();
    name.contains(query_lower)
        || display.contains(query_lower)
        || kind.contains(query_lower)
}

#[must_use]
pub(in crate::drawer) fn work_matches_query(
    title: &str,
    state_label: &str,
    query_lower: &str,
) -> bool {
    if query_lower.is_empty() {
        return true;
    }
    title.to_lowercase().contains(query_lower)
        || state_label.to_lowercase().contains(query_lower)
}

impl StudioPanel {
    /// Pinned Tab 0 Workbench Hub view.
    pub(in crate::drawer) fn workbench_hub_view(
        &self,
        _window: &mut Window,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let workspace_items = self.visible_workspace_deliverables(cx);
        let active_session = self.agent.active_session_id();
        let child_works = self.active_session_child_works();
        let (
            failed_items,
            published_items,
            latest_count,
            all_count,
            trace_attention,
        ) = {
            let feed = self.feed.read(cx);
            (
                feed.failed_verifications().to_vec(),
                feed.session_artifacts().to_vec(),
                feed.latest_deliverable_items().map_or(0, |v| v.len()),
                feed.all_deliverable_items().map_or(0, |v| v.len()),
                feed.has_trace_attention(),
            )
        };
        let is_snapshot = matches!(
            self.deliverables,
            Some(DeliverablesSource::TurnSnapshot(_))
        );

        let query = self.drawer_search_query(cx);
        let query_lower = query.trim().to_lowercase();
        let searching = !query_lower.is_empty();

        let filtered_files: Vec<DeliverableItem> = workspace_items
            .into_iter()
            .filter(|item| {
                let kind_label =
                    self.t(crate::file_kind::kind_label_key(&item.entry.path));
                deliverable_matches_query(
                    &item.entry.path,
                    &kind_label,
                    &query_lower,
                )
            })
            .collect();

        let filtered_published: Vec<LibraryItem> = published_items
            .into_iter()
            .filter(|item| {
                !searching
                    || item.title.to_lowercase().contains(&query_lower)
                    || item.extension.to_lowercase().contains(&query_lower)
            })
            .collect();

        let filtered_works: Vec<ChildWorkSummary> = child_works
            .into_iter()
            .filter(|work| {
                let title = self.clean_public_task_title(
                    &work.title,
                    "chat.bg_task_running",
                );
                let state_label =
                    self.t(crate::router_works::work_row_badge_key(work));
                work_matches_query(&title, &state_label, &query_lower)
            })
            .collect();

        let search_placeholder = self.t("drawer.search_placeholder");
        let search_field = theme::SearchField::new(
            "drawer-hub-search",
            search_placeholder.clone(),
            self.drawer_search.clone(),
        )
        .placeholder(search_placeholder)
        .size(theme::ControlSize::Medium)
        .quiet()
        .clear_button(
            self.t("library.clear_search"),
            cx.listener(|panel, _, window, cx| {
                panel.clear_drawer_search(window, cx);
            }),
        )
        .render(&self.theme, cx)
        .debug_selector(|| "drawer-hub-search".to_owned());

        let mut root = div()
            .id("drawer-hub-root")
            .w_full()
            .p(self.theme.space(12.))
            .flex()
            .flex_col()
            .gap(self.theme.space(14.))
            .child(search_field);

        if !searching {
            root = root.child(self.hub_context_summary_row(cx)).child(
                self.hub_quick_launcher(
                    active_session.as_deref(),
                    trace_attention,
                    cx,
                ),
            );
        }

        if !failed_items.is_empty() && !searching {
            root = root.child(self.failed_verifications_banner(
                &failed_items,
                active_session.as_deref(),
                cx,
            ));
        }

        let show_files = !filtered_files.is_empty()
            || (!searching && (is_snapshot || all_count > 0));
        if show_files {
            root = root.child(self.hub_deliverables_section(
                &filtered_files,
                latest_count,
                all_count,
                is_snapshot,
                searching,
                cx,
            ));
        }

        if !filtered_published.is_empty() {
            root = root.child(
                self.published_artifacts_section(&filtered_published, cx),
            );
        }

        if !filtered_works.is_empty() {
            root = root.child(self.hub_works_section(
                &filtered_works,
                searching,
                cx,
            ));
        }

        if searching
            && filtered_files.is_empty()
            && filtered_published.is_empty()
            && filtered_works.is_empty()
        {
            root = root.child(
                div()
                    .w_full()
                    .px(self.theme.space(12.))
                    .py(self.theme.space(24.))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(self.theme.space(6.))
                    .child(
                        theme::icons::search()
                            .size(px(18.))
                            .text_color(self.theme.muted()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(self.theme.muted())
                            .text_center()
                            .child(crate::selectable::label(
                                self.t("deliverables.empty"),
                            )),
                    ),
            );
        }

        root.into_any_element()
    }

    fn hub_quick_launcher(
        &self,
        active_session: Option<&str>,
        trace_attention: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let open_file_label = self.t("drawer.quick_open_file");
        let steps_label = self.t("drawer.quick_steps");
        let board_label = self.t("drawer.open_board_full");
        let trace_label = self.t("drawer.quick_trace");

        let launcher_row =
            |id: &'static str,
             label: String,
             icon: theme::icons::Icon,
             trailing_arrow: bool,
             attention: bool,
             debug_tag: Option<&'static str>| {
                let mut row =
                    theme::interactive(id, label.clone(), &self.theme)
                        .w_full()
                        .min_w_0()
                        .px(self.theme.space(8.))
                        .py(px(7.))
                        .rounded(self.theme.radius_control())
                        .cursor_pointer()
                        .hover(|style| style.bg(self.theme.soft()))
                        .flex()
                        .items_center()
                        .gap(self.theme.space(8.))
                        .child(
                            icon.size(px(14.))
                                .flex_none()
                                .text_color(self.theme.muted()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(self.theme.ink())
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .child(label),
                        )
                        .when(attention, |r| {
                            r.child(
                                div()
                                    .size(px(6.))
                                    .flex_none()
                                    .rounded_full()
                                    .bg(self.theme.status_attention()),
                            )
                        })
                        .when(trailing_arrow, |r| {
                            r.child(
                                theme::icons::arrow_up_right()
                                    .size(px(12.))
                                    .flex_none()
                                    .text_color(self.theme.muted()),
                            )
                        });
                if let Some(tag) = debug_tag {
                    row = row.debug_selector(move || tag.to_owned());
                }
                row
            };

        let open_file_row = launcher_row(
            "drawer-hub-quick-open-file",
            open_file_label,
            theme::icons::folder_open(),
            false,
            false,
            None,
        )
        .on_click(cx.listener(|panel, _, _, cx| {
            panel.pick_drawer_workspace_file(cx);
        }));

        let steps_row = launcher_row(
            "drawer-hub-quick-steps",
            steps_label,
            theme::icons::list_check(),
            false,
            false,
            None,
        )
        .on_click(cx.listener(|panel, _, _, cx| {
            panel.open_drawer_tab(DrawerTabId::Steps, cx);
        }));

        // THE SOLE Progress Board jump entry in the entire drawer.
        let board_row = launcher_row(
            "drawer-hub-open-board",
            board_label,
            theme::icons::workflow(),
            true,
            false,
            Some("drawer-hub-open-board"),
        )
        .on_click(cx.listener(|panel, _, _, cx| {
            panel.open_board_for_current_session(cx);
        }));

        let trace_row = active_session.map(|sid| {
            let trace_sid = sid.to_owned();
            let initial_filter = if trace_attention {
                crate::ports::TraceFilter::WarnAndError
            } else {
                crate::ports::TraceFilter::All
            };
            launcher_row(
                "drawer-hub-quick-trace",
                trace_label,
                theme::icons::sliders_horizontal(),
                false,
                trace_attention,
                Some("drawer-hub-quick-trace"),
            )
            .on_click(cx.listener(move |panel, _, _, cx| {
                panel.handle_inspect(
                    crate::ports::InspectRequest::Diagnostics {
                        session_id: Some(trace_sid.clone()),
                        sub_view: crate::ports::DiagnosticsSubView::Calls,
                        filter: Some(initial_filter),
                        focus: None,
                    },
                    cx,
                );
            }))
        });

        div()
            .id("drawer-hub-quick-launcher")
            .w_full()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(open_file_row)
            .child(steps_row)
            .child(board_row)
            .children(trace_row)
            .into_any_element()
    }

    fn failed_verifications_banner(
        &self,
        failures: &[FailedVerificationItem],
        active_session: Option<&str>,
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
                            .child(crate::selectable::label(
                                self.t("drawer.section_needs_fix"),
                            )),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(self.theme.muted())
                    .whitespace_normal()
                    .child(crate::selectable::label(
                        self.t("drawer.needs_fix_hint"),
                    )),
            );

        for (index, item) in failures.iter().enumerate() {
            let name = crate::ports::basename(&item.artifact_path);
            let fix_summary = item.summary.clone();
            let fix_path = item.artifact_path.clone();
            let locate_report_id = item.report_id.clone();
            let locate_path = item.artifact_path.clone();
            let trace_sid = active_session.map(str::to_owned);
            let trace_report_id = item.report_id.clone();
            let copy_key = format!("hub-fail-{index}");
            let copy_payload = crate::ports::redact_diagnostic_payload(
                &format!("{name}: {}", item.summary),
            );
            let is_copied = self
                .diagnostics_drawer
                .copied_key
                .as_ref()
                .is_some_and(|(k, _)| k == &copy_key);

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
                            .child(crate::selectable::text(
                                ("drawer-fail-name", index),
                                name,
                            )),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(self.theme.muted())
                            .whitespace_normal()
                            .child(crate::selectable::text(
                                ("drawer-fail-summary", index),
                                item.summary.clone(),
                            )),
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
                                        "deliverables-fail-fix-{index}"
                                    )),
                                    self.t("drawer.fix_in_chat"),
                                )
                                .variant(theme::ControlVariant::Primary)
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
                            )
                            .child(
                                theme::Button::new(
                                    SharedString::from(format!(
                                        "deliverables-fail-locate-{index}"
                                    )),
                                    self.t("drawer.locate_card"),
                                )
                                .variant(theme::ControlVariant::Secondary)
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
                                        "deliverables-fail-copy-{index}"
                                    )),
                                    if is_copied {
                                        self.t("chat.copied")
                                    } else {
                                        self.t("drawer.copy")
                                    },
                                )
                                .variant(theme::ControlVariant::Ghost)
                                .size(theme::ControlSize::Small)
                                .icon(if is_copied {
                                    theme::icons::check().size(px(12.))
                                } else {
                                    theme::icons::copy().size(px(12.))
                                })
                                .render(
                                    &self.theme,
                                    cx.listener(move |panel, _, _, cx| {
                                        panel.copy_diagnostics_text(
                                            copy_key.clone(),
                                            copy_payload.clone(),
                                            cx,
                                        );
                                    }),
                                ),
                            )
                            .when_some(trace_sid, |row, sid| {
                                row.child(
                                    theme::Button::new(
                                        SharedString::from(format!(
                                            "deliverables-fail-trace-{index}"
                                        )),
                                        self.t("drawer.quick_trace"),
                                    )
                                    .variant(theme::ControlVariant::Ghost)
                                    .size(theme::ControlSize::Small)
                                    .render(
                                        &self.theme,
                                        cx.listener(move |panel, _, _, cx| {
                                            panel.handle_inspect(
                                                crate::ports::InspectRequest::Diagnostics {
                                                    session_id: Some(sid.clone()),
                                                    sub_view: crate::ports::DiagnosticsSubView::Calls,
                                                    filter: Some(
                                                        crate::ports::TraceFilter::WarnAndError,
                                                    ),
                                                    focus: Some(
                                                        crate::ports::InspectFocus::VerificationReport(
                                                            trace_report_id.clone(),
                                                        ),
                                                    ),
                                                },
                                                cx,
                                            );
                                        }),
                                    ),
                                )
                            }),
                    ),
            );
        }

        banner.into_any_element()
    }

    fn hub_deliverables_section(
        &self,
        items: &[DeliverableItem],
        latest_count: usize,
        all_count: usize,
        is_snapshot: bool,
        searching: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let policy = effective_motion_policy(self.theme.motion_policy(), cx);
        let show_scope_toggle =
            !searching && (all_count > latest_count || is_snapshot);

        let scope_control = show_scope_toggle.then(|| {
            theme::SegmentedControl::new("drawer-hub-scope-seg", &self.theme)
                .option(
                    theme::SegmentedOption::new(
                        "deliverables-scope-latest",
                        self.t("drawer.scope_latest"),
                    )
                    .selected(
                        !is_snapshot
                            && self.deliverables_view_scope
                                == DeliverablesFilterMode::Latest,
                    )
                    .on_click(cx.listener(
                        |panel, _, _, cx| {
                            panel.set_deliverables_view_scope(
                                DeliverablesFilterMode::Latest,
                                cx,
                            );
                        },
                    )),
                )
                .option(
                    theme::SegmentedOption::new(
                        "deliverables-scope-all",
                        self.tf(
                            "drawer.scope_all",
                            &[("count", &all_count.to_string())],
                        ),
                    )
                    .selected(
                        !is_snapshot
                            && self.deliverables_view_scope
                                == DeliverablesFilterMode::All,
                    )
                    .on_click(cx.listener(
                        |panel, _, _, cx| {
                            panel.set_deliverables_view_scope(
                                DeliverablesFilterMode::All,
                                cx,
                            );
                        },
                    )),
                )
        });

        let mut section = div()
            .id("drawer-hub-deliverables")
            .w_full()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(theme::h_divider(&self.theme))
            .child(
                div()
                    .w_full()
                    .pt(self.theme.space(6.))
                    .pb(px(2.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(self.theme.space(8.))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(self.theme.muted())
                            .child(crate::selectable::label(
                                self.t("drawer.section_deliverables"),
                            )),
                    )
                    .children(scope_control),
            );

        let split_at = if searching {
            items.len()
        } else {
            items.len().min(HUB_VISIBLE_FILES)
        };

        for (index, item) in items[..split_at].iter().enumerate() {
            section =
                section.child(self.render_deliverable_row(index, item, cx));
        }

        if split_at < items.len() {
            let overflow = &items[split_at..];
            let mut overflow_col = div().w_full().flex().flex_col().gap(px(2.));
            for (offset, item) in overflow.iter().enumerate() {
                overflow_col = overflow_col.child(self.render_deliverable_row(
                    split_at + offset,
                    item,
                    cx,
                ));
            }
            let estimated_h = ((overflow.len() as f32) * 44.0).min(240.0);
            section = section.child(DrawerCollapsibleReveal {
                state_key: "drawer-hub-files-overflow-h".into(),
                reveal_id: "drawer-hub-files-overflow".into(),
                expanded: self.drawer_files_expanded,
                estimated_height: estimated_h,
                policy,
                content: overflow_col.into_any_element(),
            });

            let toggle_label = if self.drawer_files_expanded {
                self.t("drawer.collapse")
            } else {
                self.tf(
                    "drawer.view_all",
                    &[("count", &items.len().to_string())],
                )
            };
            section = section.child(
                theme::interactive(
                    "drawer-hub-files-toggle",
                    toggle_label.clone(),
                    &self.theme,
                )
                .w_full()
                .px(self.theme.space(8.))
                .py(px(5.))
                .rounded(self.theme.radius_control())
                .cursor_pointer()
                .hover(|style| style.bg(self.theme.soft()))
                .flex()
                .items_center()
                .gap(px(6.))
                .text_xs()
                .text_color(self.theme.muted())
                .child(crate::motion::rotating_chevron(
                    "drawer-hub-files-chevron",
                    self.drawer_files_expanded,
                    px(12.),
                    policy,
                ))
                .child(toggle_label)
                .on_click(cx.listener(|panel, _, _, cx| {
                    panel.toggle_drawer_files_expanded(cx);
                })),
            );
        }

        section.into_any_element()
    }

    fn render_deliverable_row(
        &self,
        index: usize,
        item: &DeliverableItem,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let file = &item.entry;
        let name = crate::ports::basename(&file.path);
        let parent = short_parent_path(&file.path);
        let status = self
            .deliverable_statuses
            .get(&crate::ports::canonical_path_key(&file.path))
            .copied();
        let is_missing = status.is_some_and(FileIndexStatus::is_missing);

        let file_kind = crate::file_kind::from_path(&file.path);
        let icon = file_kind.map_or_else(
            || {
                theme::icons::file_text()
                    .size(px(16.))
                    .text_color(self.theme.muted())
                    .into_any_element()
            },
            |kind| kind.icon().size(px(18.)).into_any_element(),
        );
        let kind_label = self.t(crate::file_kind::kind_label_key(&file.path));
        let size_label =
            status.and_then(FileIndexStatus::len).map(format_file_size);
        let meta_line = match (size_label, parent.is_empty()) {
            (Some(size), false) => format!("{kind_label} | {size} | {parent}"),
            (Some(size), true) => format!("{kind_label} | {size}"),
            (None, false) => format!("{kind_label} | {parent}"),
            (None, true) => kind_label,
        };

        let badge_elem = if is_missing {
            Some(status_pill(
                self.theme.soft(),
                self.theme.muted(),
                self.t("drawer.file_missing_badge"),
                None,
            ))
        } else {
            item.badge.map(|badge| match badge {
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
            })
        };

        let path_preview = file.path.clone();
        let path_reveal = file.path.clone();
        let path_ext = file.path.clone();
        let path_quote = file.path.clone();
        let allow_ext = can_open_deliverable_externally(&path_ext, status);

        let quote_btn = theme::IconButton::new(
            ("deliverable-quote", index as u64),
            format!("{} | {name}", self.t("drawer.quote_file")),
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

        let reveal_btn = theme::IconButton::new(
            ("deliverable-reveal", index as u64),
            format!("{} | {name}", self.t("board.reveal_folder")),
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
        )
        .debug_selector(move || format!("deliverable-reveal-{index}"));

        let ext_btn = allow_ext.then(|| {
            theme::IconButton::new(
                ("deliverable-external", index as u64),
                format!("{} | {name}", self.t("deliverables.open_external")),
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
            .debug_selector(move || format!("deliverable-external-{index}"))
        });

        let row_group = SharedString::from(format!("drawer-deliv-row-{index}"));
        let hover_actions = div()
            .absolute()
            .right(px(4.))
            .top_0()
            .bottom_0()
            .pl(px(10.))
            .pr(px(2.))
            .rounded(self.theme.radius_control())
            .bg(self.theme.soft())
            .flex()
            .items_center()
            .gap(px(2.))
            .opacity(0.0)
            .group_hover(row_group.clone(), |style| style.opacity(1.0))
            .child(quote_btn)
            .child(reveal_btn)
            .children(ext_btn);

        theme::interactive(
            ("deliverable", index as u64),
            SharedString::from(name.clone()),
            &self.theme,
        )
        .relative()
        .group(row_group)
        .w_full()
        .min_w_0()
        .px(self.theme.space(8.))
        .py(px(6.))
        .rounded(self.theme.radius_control())
        .cursor_pointer()
        .hover(|style| style.bg(self.theme.soft()))
        .flex()
        .items_center()
        .gap(self.theme.space(8.))
        .child(
            div()
                .flex_none()
                .size(px(22.))
                .when(is_missing, |el| el.opacity(0.55))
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
                .gap(px(1.))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_xs()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if is_missing {
                                    self.theme.muted()
                                } else {
                                    self.theme.ink()
                                })
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .child(name),
                        )
                        .children(badge_elem),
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
        )
        .child(hover_actions)
        .on_click(cx.listener(move |panel, _, _, cx| {
            panel.set_preview_file(Some(path_preview.clone()), cx);
        }))
        .into_any_element()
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
            .gap(px(4.))
            .child(theme::h_divider(&self.theme))
            .child(
                div()
                    .pt(self.theme.space(6.))
                    .pb(px(2.))
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(self.theme.muted())
                    .child(crate::selectable::label(
                        self.t("drawer.section_published"),
                    )),
            );

        for (index, item) in items.iter().enumerate() {
            let id_preview = item.id.clone();
            let id_save = item.id.clone();
            let icon = crate::library::artifact_file_icon(item).map_or_else(
                || {
                    theme::icons::library()
                        .size(px(16.))
                        .text_color(self.theme.muted())
                        .into_any_element()
                },
                |ico| ico.size(px(18.)).into_any_element(),
            );
            let ext = item.extension.to_ascii_uppercase();
            let meta = match (ext.is_empty(), item.size_bytes) {
                (false, Some(bytes)) => {
                    format!("{ext} | {}", format_file_size(bytes))
                }
                (false, None) => ext,
                (true, Some(bytes)) => format_file_size(bytes),
                (true, None) => item.delivered_date.clone(),
            };
            let unavailable =
                item.availability != ArtifactAvailability::Available;

            let row_group =
                SharedString::from(format!("drawer-art-row-{index}"));
            let save_overlay = (!unavailable).then(|| {
                let save_btn = theme::IconButton::new(
                    ("drawer-artifact-save", index as u64),
                    format!("{} | {}", self.t("library.save_as"), item.title),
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
                );
                div()
                    .absolute()
                    .right(px(4.))
                    .top_0()
                    .bottom_0()
                    .pl(px(10.))
                    .pr(px(2.))
                    .rounded(self.theme.radius_control())
                    .bg(self.theme.soft())
                    .flex()
                    .items_center()
                    .opacity(0.0)
                    .group_hover(row_group.clone(), |style| style.opacity(1.0))
                    .child(save_btn)
            });

            section = section.child(
                theme::interactive(
                    ("drawer-artifact", index as u64),
                    SharedString::from(item.title.clone()),
                    &self.theme,
                )
                .relative()
                .group(row_group)
                .w_full()
                .min_w_0()
                .px(self.theme.space(8.))
                .py(px(6.))
                .rounded(self.theme.radius_control())
                .cursor_pointer()
                .hover(|style| style.bg(self.theme.soft()))
                .flex()
                .items_center()
                .gap(self.theme.space(8.))
                .child(
                    div()
                        .flex_none()
                        .size(px(22.))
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
                        .gap(px(1.))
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
                .children(save_overlay)
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(StudioEvent::PreviewArtifact(id_preview.clone()));
                })),
            );
        }

        section.into_any_element()
    }

    fn hub_works_section(
        &self,
        works: &[ChildWorkSummary],
        searching: bool,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let policy = effective_motion_policy(self.theme.motion_policy(), cx);

        let mut section = div()
            .id("drawer-hub-works")
            .w_full()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(theme::h_divider(&self.theme))
            .child(
                div()
                    .w_full()
                    .pt(self.theme.space(6.))
                    .pb(px(2.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(self.theme.space(8.))
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(self.theme.muted())
                            .child(crate::selectable::label(
                                self.t("drawer.section_works"),
                            )),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(self.theme.muted())
                            .child(works.len().to_string()),
                    ),
            );

        let split_at = if searching {
            works.len()
        } else {
            works.len().min(HUB_VISIBLE_WORKS)
        };

        for (index, work) in works[..split_at].iter().enumerate() {
            section = section.child(self.render_hub_work_row(index, work, cx));
        }

        if split_at < works.len() {
            let overflow = &works[split_at..];
            let mut overflow_col = div().w_full().flex().flex_col().gap(px(2.));
            for (offset, work) in overflow.iter().enumerate() {
                overflow_col = overflow_col.child(self.render_hub_work_row(
                    split_at + offset,
                    work,
                    cx,
                ));
            }
            let estimated_h = ((overflow.len() as f32) * 44.0).min(200.0);
            section = section.child(DrawerCollapsibleReveal {
                state_key: "drawer-hub-works-overflow-h".into(),
                reveal_id: "drawer-hub-works-overflow".into(),
                expanded: self.drawer_works_expanded,
                estimated_height: estimated_h,
                policy,
                content: overflow_col.into_any_element(),
            });

            let toggle_label = if self.drawer_works_expanded {
                self.t("drawer.collapse")
            } else {
                self.tf(
                    "drawer.view_all",
                    &[("count", &works.len().to_string())],
                )
            };
            section = section.child(
                theme::interactive(
                    "drawer-hub-works-toggle",
                    toggle_label.clone(),
                    &self.theme,
                )
                .w_full()
                .px(self.theme.space(8.))
                .py(px(5.))
                .rounded(self.theme.radius_control())
                .cursor_pointer()
                .hover(|style| style.bg(self.theme.soft()))
                .flex()
                .items_center()
                .gap(px(6.))
                .text_xs()
                .text_color(self.theme.muted())
                .child(crate::motion::rotating_chevron(
                    "drawer-hub-works-chevron",
                    self.drawer_works_expanded,
                    px(12.),
                    policy,
                ))
                .child(toggle_label)
                .on_click(cx.listener(|panel, _, _, cx| {
                    panel.toggle_drawer_works_expanded(cx);
                })),
            );
        }

        section.into_any_element()
    }

    fn render_hub_work_row(
        &self,
        index: usize,
        work: &ChildWorkSummary,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let policy = effective_motion_policy(self.theme.motion_policy(), cx);
        let title =
            self.clean_public_task_title(&work.title, "chat.bg_task_running");
        let badge_key = crate::router_works::work_row_badge_key(work);
        let state_label = self.t(badge_key);
        let heartbeat = work.heartbeat.as_ref().and_then(|hb| {
            crate::pending_card::format_heartbeat_line_localized(hb, &|key| {
                self.t(key)
            })
        });
        let is_running = work.state == flowy_agent::ChildWorkState::Running;
        let (pill_bg, pill_fg) = if badge_key == "verify.card.passed" {
            (
                self.theme.status_verified_bg(),
                self.theme.status_verified(),
            )
        } else {
            match work.state {
                flowy_agent::ChildWorkState::AwaitingApproval
                | flowy_agent::ChildWorkState::NeedsVerification
                | flowy_agent::ChildWorkState::Retrying => (
                    self.theme.status_attention_bg(),
                    self.theme.status_attention(),
                ),
                flowy_agent::ChildWorkState::Failed
                | flowy_agent::ChildWorkState::Partial => {
                    (self.theme.danger_bg(), self.theme.danger())
                }
                flowy_agent::ChildWorkState::Stopped
                | flowy_agent::ChildWorkState::Queued
                | flowy_agent::ChildWorkState::Stopping => {
                    (self.theme.soft(), self.theme.muted())
                }
                flowy_agent::ChildWorkState::Running
                | flowy_agent::ChildWorkState::Verifying
                | flowy_agent::ChildWorkState::Delivered
                | flowy_agent::ChildWorkState::Completed
                | flowy_agent::ChildWorkState::Idle => {
                    (self.theme.status_active_bg(), self.theme.status_active())
                }
            }
        };
        let pill_dot = is_running.then(|| {
            crate::motion::live_dot(
                ("hub-work-live", index as u64),
                self.theme.status_active(),
                policy,
            )
        });
        let wid = work.work_id.clone();
        let inspect_title = title.clone();

        theme::interactive(
            ("drawer-hub-work", index as u64),
            SharedString::from(format!("{title} | {state_label}")),
            &self.theme,
        )
        .w_full()
        .min_w_0()
        .px(self.theme.space(8.))
        .py(px(6.))
        .rounded(self.theme.radius_control())
        .cursor_pointer()
        .hover(|style| style.bg(self.theme.soft()))
        .flex()
        .items_center()
        .gap(self.theme.space(8.))
        .child(
            theme::icons::workflow()
                .flex_none()
                .size(px(14.))
                .text_color(self.theme.muted()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(1.))
                .child(
                    div()
                        .text_xs()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(self.theme.ink())
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .truncate()
                        .child(title),
                )
                .when_some(heartbeat, |col, hb| {
                    col.child(
                        div()
                            .text_xs()
                            .text_color(self.theme.muted())
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .child(hb),
                    )
                }),
        )
        .child(status_pill(pill_bg, pill_fg, state_label, pill_dot))
        .on_click(cx.listener(move |panel, _, _, cx| {
            panel.open_work_inspector(
                InspectedWork::Session {
                    id: wid.clone(),
                    title: inspect_title.clone(),
                },
                cx,
            );
        }))
        .into_any_element()
    }
}
