//! Structured, turn-grouped execution step timeline for the right-hand Steps
//! drawer tab and Work Inspector.
//!
//! Uses 2-level nested bidirectional `collapsible_reveal` + `rotating_chevron`
//! on both turn cards and nested tool/thinking steps so first-open glides
//! smoothly and collapsed-settled bodies unmount completely (zero hidden UIA
//! or focus nodes).

use flowy_agent::{ChatLine, FileEntry, TurnStatus, VerificationIssue};
use flowy_ui as theme;
use gpui::{
    AnyElement, Context, FontWeight, SharedString, Window, div, prelude::*, px,
};

use crate::drawer::InspectedWork;
use crate::drawer::shell::{DrawerCollapsibleReveal, effective_motion_policy};
use crate::panel::{StudioEvent, StudioPanel};

const STEP_SNIPPET_CHARS: usize = 56;
const STEP_DETAIL_MAX_CHARS: usize = 1600;

enum StepDetailSlot {
    /// Step has no expandable detail body.
    Static,
    /// Step is expandable, currently collapsed & settled (O(1): skips redacting/building detail box).
    ExpandableCollapsed,
    /// Step is expanded or actively playing its collapse animation.
    Mounted(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StepKind {
    Thinking {
        duration_secs: u64,
        live: bool,
        text: String,
    },
    ToolCall {
        name: String,
        target: String,
        call_id: String,
        running: bool,
        result: Option<(bool, String)>,
    },
    ToolResult {
        text: String,
        is_error: bool,
    },
    LegacyTool {
        text: String,
    },
    Status {
        text: String,
    },
    FileChanges {
        files: Vec<FileEntry>,
    },
    Verification {
        report_id: String,
        artifact_path: String,
        ok: bool,
        override_used: bool,
        issues: Vec<VerificationIssue>,
    },
    Artifact {
        artifact_id: String,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepItem {
    pub id: String,
    pub kind: StepKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StepTurnGroup {
    pub turn_ix: usize,
    pub turn_number: usize,
    pub user_prompt: String,
    pub steps: Vec<StepItem>,
    pub has_error: bool,
    pub running: bool,
    pub file_count: usize,
}

impl StudioPanel {
    pub(crate) fn localize_step_text_with(
        raw: &str,
        t: &dyn Fn(&str) -> String,
    ) -> String {
        let trimmed = raw.trim();
        if trimmed.starts_with("USER_CHOICE_REQUIRED:") {
            t("chat.status_waiting_for_user")
        } else if trimmed.starts_with("TOOL_APPROVAL_REQUIRED:") {
            t("board.state_needs_approval")
        } else if trimmed.starts_with("chat.")
            || trimmed.starts_with("notice.")
            || trimmed.starts_with("board.")
        {
            t(trimmed)
        } else {
            crate::ports::redact_trace_text(raw)
        }
    }
}

fn bounded_redacted_text(raw: &str, max_chars: usize) -> String {
    let redacted = crate::ports::redact_trace_text(raw);
    let mut chars = redacted.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{head}\u{2026}")
    } else {
        head
    }
}

/// Projects chat history lines into turn-grouped structured steps, folding each
/// `ToolCall` with its immediately following `ToolResult` inside the same turn.
#[must_use]
pub fn collect_step_turns(
    lines: &[ChatLine],
    status: &TurnStatus,
) -> Vec<StepTurnGroup> {
    if lines.is_empty() {
        return Vec::new();
    }
    let mut turn_starts: Vec<usize> = lines
        .iter()
        .enumerate()
        .filter_map(|(ix, line)| {
            matches!(line, ChatLine::User { .. }).then_some(ix)
        })
        .collect();
    if turn_starts.first().copied() != Some(0) {
        turn_starts.insert(0, 0);
    }
    turn_starts.push(lines.len());

    let last_slice_ix = turn_starts.len().saturating_sub(2);
    let mut groups = Vec::new();
    for (turn_ix, bounds) in turn_starts.windows(2).enumerate() {
        let mut user_prompt = String::new();
        let mut steps: Vec<StepItem> = Vec::new();
        let mut has_error = false;
        let mut file_count = 0usize;
        let mut last_status: Option<String> = None;

        for line in &lines[bounds[0]..bounds[1]] {
            match line {
                ChatLine::User { text } => {
                    if user_prompt.is_empty() {
                        user_prompt = crate::composer::truncate_quote_excerpt(
                            &crate::ports::redact_trace_text(text),
                            72,
                        );
                    }
                }
                ChatLine::Assistant { .. }
                | ChatLine::AutomationResult { .. }
                | ChatLine::ArtifactText { .. }
                | ChatLine::Reminder { .. }
                | ChatLine::TaskReceipt { .. } => {}
                ChatLine::Reasoning {
                    text,
                    duration_secs,
                    live,
                } => {
                    if text.trim().is_empty() && !*live {
                        continue;
                    }
                    last_status = None;
                    let id = format!("t{turn_ix}-s{}", steps.len());
                    steps.push(StepItem {
                        id,
                        kind: StepKind::Thinking {
                            duration_secs: *duration_secs,
                            live: *live,
                            text: text.clone(),
                        },
                    });
                }
                ChatLine::ToolCall {
                    name,
                    target,
                    call_id,
                    running,
                } => {
                    last_status = None;
                    let id = format!("t{turn_ix}-s{}", steps.len());
                    steps.push(StepItem {
                        id,
                        kind: StepKind::ToolCall {
                            name: name.clone(),
                            target: target.clone(),
                            call_id: call_id.clone(),
                            running: *running,
                            result: None,
                        },
                    });
                }
                ChatLine::ToolResult { text, is_error } => {
                    last_status = None;
                    if *is_error {
                        has_error = true;
                    }
                    if let Some(StepItem {
                        kind:
                            StepKind::ToolCall {
                                running,
                                result: slot @ None,
                                ..
                            },
                        ..
                    }) = steps.last_mut()
                    {
                        *running = false;
                        *slot = Some((*is_error, text.clone()));
                    } else {
                        let id = format!("t{turn_ix}-s{}", steps.len());
                        steps.push(StepItem {
                            id,
                            kind: StepKind::ToolResult {
                                text: text.clone(),
                                is_error: *is_error,
                            },
                        });
                    }
                }
                ChatLine::Tool { text } => {
                    if text.trim().is_empty() {
                        continue;
                    }
                    last_status = None;
                    let id = format!("t{turn_ix}-s{}", steps.len());
                    steps.push(StepItem {
                        id,
                        kind: StepKind::LegacyTool { text: text.clone() },
                    });
                }
                ChatLine::Status { text } => {
                    let trimmed = text.trim();
                    if trimmed.is_empty()
                        || last_status.as_deref() == Some(trimmed)
                    {
                        continue;
                    }
                    last_status = Some(trimmed.to_owned());
                    let id = format!("t{turn_ix}-s{}", steps.len());
                    steps.push(StepItem {
                        id,
                        kind: StepKind::Status { text: text.clone() },
                    });
                }
                ChatLine::FileChange {
                    path,
                    change,
                    added,
                    removed,
                    binary,
                } => {
                    last_status = None;
                    file_count += 1;
                    let id = format!("t{turn_ix}-s{}", steps.len());
                    steps.push(StepItem {
                        id,
                        kind: StepKind::FileChanges {
                            files: vec![FileEntry {
                                path: path.clone(),
                                change: *change,
                                added: *added,
                                removed: *removed,
                                binary: *binary,
                            }],
                        },
                    });
                }
                ChatLine::FileChanges { files } => {
                    if files.is_empty() {
                        continue;
                    }
                    last_status = None;
                    file_count += files.len();
                    let id = format!("t{turn_ix}-s{}", steps.len());
                    steps.push(StepItem {
                        id,
                        kind: StepKind::FileChanges {
                            files: files.clone(),
                        },
                    });
                }
                ChatLine::Verification {
                    report_id,
                    artifact_path,
                    ok,
                    issues,
                    override_used,
                    ..
                } => {
                    last_status = None;
                    if !*ok && !*override_used {
                        has_error = true;
                    }
                    let id = format!("t{turn_ix}-s{}", steps.len());
                    steps.push(StepItem {
                        id,
                        kind: StepKind::Verification {
                            report_id: report_id.clone(),
                            artifact_path: artifact_path.clone(),
                            ok: *ok,
                            override_used: *override_used,
                            issues: issues.clone(),
                        },
                    });
                }
                ChatLine::Artifact { artifact_id } => {
                    last_status = None;
                    let id = format!("t{turn_ix}-s{}", steps.len());
                    steps.push(StepItem {
                        id,
                        kind: StepKind::Artifact {
                            artifact_id: artifact_id.clone(),
                        },
                    });
                }
            }
        }

        let is_active_tail = turn_ix == last_slice_ix && status.is_busy();
        if steps.is_empty() && !is_active_tail {
            continue;
        }
        let turn_number = groups.len() + 1;
        groups.push(StepTurnGroup {
            turn_ix,
            turn_number,
            user_prompt,
            steps,
            has_error,
            running: is_active_tail,
            file_count,
        });
    }
    groups
}

impl StudioPanel {
    /// Dynamic `Steps` tab view: compact progress summary bar (no duplicate
    /// Progress Board jump button), optional multi-Work links reusing the single
    /// `WorkInspector` slot, and 2-level collapsible step timeline.
    pub(in crate::drawer) fn steps_tab_view(
        &self,
        active_session: Option<&str>,
        window: &mut Window,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let Some(sid) = active_session else {
            return div()
                .p(self.theme.space(12.))
                .text_xs()
                .text_color(self.theme.muted())
                .child(self.t("drawer.work_no_steps"))
                .into_any_element();
        };

        let child_works = self.active_session_child_works();
        let title = self.agent.session_title();
        let inspector = self.work_inspector_view(
            &InspectedWork::Session {
                id: sid.to_owned(),
                title,
            },
            false,
            window,
            cx,
        );

        if child_works.is_empty() {
            return inspector;
        }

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
                    .child(self.t("drawer.section_works")),
            );
        for (ix, work) in child_works.iter().enumerate() {
            works_card = works_card.child(self.render_child_work_row(
                ("drawer-child-work", ix as u64),
                work,
                None,
                None,
                cx,
            ));
        }

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(self.theme.space(4.))
            .child(works_card)
            .child(inspector)
            .into_any_element()
    }

    pub fn structured_steps_view(
        &self,
        session_id: &str,
        lines: &[ChatLine],
        is_running: bool,
        window: &mut Window,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let status = if is_running {
            TurnStatus::Running
        } else {
            TurnStatus::Completed
        };
        let turns = collect_step_turns(lines, &status);
        if turns.is_empty() {
            return div()
                .w_full()
                .px(self.theme.space(10.))
                .py(self.theme.space(12.))
                .rounded(self.theme.radius_card())
                .bg(self.theme.soft().opacity(0.45))
                .font(theme::ui_font())
                .text_size(self.theme.helper_size())
                .text_color(self.theme.muted())
                .whitespace_normal()
                .child(crate::selectable::label(self.t("drawer.work_no_steps")))
                .into_any_element();
        }

        let total_steps: usize = turns.iter().map(|t| t.steps.len()).sum();
        let summary_bar = div()
            .id("drawer-steps-summary")
            .w_full()
            .px(self.theme.space(8.))
            .py(px(4.))
            .flex()
            .items_center()
            .justify_between()
            .gap(self.theme.space(8.))
            .child(
                div()
                    .text_xs()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(self.theme.muted())
                    .child(self.t("drawer.steps_summary_title")),
            )
            .child(div().text_xs().text_color(self.theme.muted()).child(
                self.tf(
                    "drawer.step_count",
                    &[("count", &total_steps.to_string())],
                ),
            ));

        let latest_turn_ix = turns.last().map(|t| t.turn_ix);
        let toggled = self.step_turn_toggled.get(session_id);
        let mut root = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(self.theme.space(8.))
            .child(summary_bar);

        for turn in turns.into_iter().rev() {
            let default_open = Some(turn.turn_ix) == latest_turn_ix;
            let flipped =
                toggled.is_some_and(|set| set.contains(&turn.turn_ix));
            let expanded = default_open ^ flipped;
            root =
                root.child(self.render_step_turn_card(
                    session_id, turn, expanded, window, cx,
                ));
        }
        root.into_any_element()
    }

    pub(in crate::drawer) fn should_mount_step_turn_body(
        &self,
        session_id: &str,
        turn_ix: usize,
        expanded: bool,
        policy: theme::MotionPolicy,
    ) -> bool {
        expanded
            || (crate::motion::travel_scale(policy) > 0.0
                && self.closing_step_turn.as_ref().is_some_and(|(sid, ix)| {
                    sid == session_id && *ix == turn_ix
                }))
    }

    pub(in crate::drawer) fn should_mount_step_item_detail(
        &self,
        item_id: &str,
        expanded: bool,
        policy: theme::MotionPolicy,
    ) -> bool {
        expanded
            || (crate::motion::travel_scale(policy) > 0.0
                && self.closing_step_item.as_deref() == Some(item_id))
    }

    fn render_step_turn_card(
        &self,
        session_id: &str,
        turn: StepTurnGroup,
        expanded: bool,
        window: &mut Window,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let policy = effective_motion_policy(self.theme.motion_policy(), cx);
        let sid = session_id.to_owned();
        let turn_ix = turn.turn_ix;
        let turn_tag = self.tf(
            "drawer.step_turn_badge",
            &[("n", &turn.turn_number.to_string())],
        );
        let steps_count = self.tf(
            "drawer.step_count",
            &[("count", &turn.steps.len().to_string())],
        );
        let summary_label = if turn.user_prompt.is_empty() {
            format!("{turn_tag} | {steps_count}")
        } else {
            format!("{turn_tag} | {} | {steps_count}", turn.user_prompt)
        };

        let header = theme::interactive(
            ("drawer-step-turn", turn.turn_ix as u64),
            SharedString::from(summary_label),
            &self.theme,
        )
        .w_full()
        .px(self.theme.space(10.))
        .py(self.theme.space(8.))
        .rounded(self.theme.radius_control())
        .cursor_pointer()
        .hover(|style| style.bg(self.theme.soft().opacity(0.6)))
        .flex()
        .items_center()
        .gap(self.theme.space(8.))
        .child(
            div()
                .flex_none()
                .px(px(6.))
                .py(px(1.))
                .rounded(self.theme.radius_control())
                .bg(self.theme.soft())
                .font(theme::ui_font())
                .text_size(self.theme.caption_size())
                .font_weight(FontWeight::MEDIUM)
                .text_color(self.theme.ink())
                .child(turn_tag),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_xs()
                .text_color(if turn.user_prompt.is_empty() {
                    self.theme.muted()
                } else {
                    self.theme.ink()
                })
                .overflow_hidden()
                .whitespace_nowrap()
                .truncate()
                .child(if turn.user_prompt.is_empty() {
                    steps_count.clone()
                } else {
                    turn.user_prompt.clone()
                }),
        )
        .when(turn.running, |row| {
            row.child(crate::motion::live_dot(
                ("step-turn-live", turn.turn_ix as u64),
                self.theme.status_active(),
                policy,
            ))
        })
        .when(!turn.running && turn.has_error, |row| {
            row.child(
                theme::icons::circle_alert()
                    .flex_none()
                    .size(px(12.))
                    .text_color(self.theme.status_attention()),
            )
        })
        .when(turn.file_count > 0, |row| {
            row.child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(self.theme.muted())
                    .child(crate::selectable::label(format!(
                        "{} {}",
                        turn.file_count,
                        self.t("chat.deliverables")
                    ))),
            )
        })
        .child(
            div()
                .flex_none()
                .text_xs()
                .text_color(self.theme.muted())
                .child(if turn.user_prompt.is_empty() {
                    String::new()
                } else {
                    steps_count
                }),
        )
        .child(div().flex_none().text_color(self.theme.muted()).child(
            crate::motion::rotating_chevron(
                ("step-turn-chevron", turn.turn_ix as u64),
                expanded,
                px(12.),
                policy,
            ),
        ))
        .on_click(cx.listener(move |panel, _, _, cx| {
            panel.toggle_step_turn(&sid, turn_ix, expanded, cx);
        }));

        let mut card = div()
            .w_full()
            .rounded(self.theme.radius_card())
            .border_1()
            .border_color(self.theme.hairline())
            .bg(self.theme.canvas())
            .flex()
            .flex_col()
            .child(header);

        // Always mount the lightweight `DrawerCollapsibleReveal` shell so GPUI
        // keeps each turn's spring and measured height state alive at `0.0`
        // across collapses (preserving smooth `0 -> 1` expand glide), while
        // keeping collapsed historical turns strictly O(1) by passing an empty
        // `div()` whenever `should_mount_step_turn_body` is false.
        let step_count = turn.steps.len();
        let reveal_content = if self
            .should_mount_step_turn_body(session_id, turn_ix, expanded, policy)
        {
            let mut body_items = div()
                .w_full()
                .px(self.theme.space(8.))
                .pb(self.theme.space(8.))
                .pt(self.theme.space(6.))
                .flex()
                .flex_col()
                .gap(self.theme.space(6.));
            if turn.steps.is_empty() && turn.running {
                body_items = body_items.child(
                    div()
                        .px(self.theme.space(8.))
                        .py(self.theme.space(6.))
                        .font(theme::ui_font())
                        .text_size(self.theme.helper_size())
                        .text_color(self.theme.muted())
                        .child(crate::selectable::label(
                            self.t("chat.status_running"),
                        )),
                );
            } else {
                for step in turn.steps {
                    body_items = body_items
                        .child(self.render_step_item(step, window, cx));
                }
            }

            // Top divider lives inside `content` so collapsed height stays `0px`.
            div()
                .w_full()
                .flex()
                .flex_col()
                .child(theme::h_divider(&self.theme))
                .child(body_items)
                .into_any_element()
        } else {
            div().into_any_element()
        };

        let estimated_h = ((step_count.max(1) as f32) * 44.0).min(280.0);
        let turn_key = format!("step-turn-{session_id}-{turn_ix}");
        card = card.child(
            div()
                .w_full()
                .debug_selector({
                    let id = format!("step-turn-reveal-{turn_ix}");
                    move || id
                })
                .child(DrawerCollapsibleReveal {
                    state_key: SharedString::from(format!("{turn_key}-h"))
                        .into(),
                    reveal_id: SharedString::from(format!("{turn_key}-body"))
                        .into(),
                    expanded,
                    estimated_height: estimated_h,
                    policy,
                    content: reveal_content,
                }),
        );

        card.into_any_element()
    }

    fn render_step_item(
        &self,
        step: StepItem,
        _window: &mut Window,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let policy = effective_motion_policy(self.theme.motion_policy(), cx);
        let item_id = step.id;
        let expanded = self.expanded_step_items.contains(&item_id);
        let mount_detail =
            self.should_mount_step_item_detail(&item_id, expanded, policy);
        let copied = self
            .drawer_step_copied
            .as_ref()
            .is_some_and(|(id, _)| id == &item_id);

        match step.kind {
            StepKind::Thinking {
                duration_secs,
                live,
                text,
            } => {
                let heading = if duration_secs > 0 {
                    format!(
                        "{} | {}s",
                        self.t("drawer.step_thinking"),
                        duration_secs
                    )
                } else {
                    self.t("drawer.step_thinking")
                };
                let can_expand = !text.trim().is_empty();
                let snippet = if can_expand && !expanded {
                    crate::composer::truncate_quote_excerpt(
                        &crate::ports::redact_trace_text(&text),
                        STEP_SNIPPET_CHARS,
                    )
                } else {
                    String::new()
                };
                let detail = if !can_expand {
                    StepDetailSlot::Static
                } else if mount_detail {
                    StepDetailSlot::Mounted(bounded_redacted_text(
                        &text,
                        STEP_DETAIL_MAX_CHARS,
                    ))
                } else {
                    StepDetailSlot::ExpandableCollapsed
                };
                self.render_expandable_step_shell(
                    &item_id,
                    theme::icons::sparkles().size(px(13.)),
                    if live {
                        self.theme.status_active()
                    } else {
                        self.theme.muted()
                    },
                    heading,
                    snippet,
                    detail,
                    None,
                    expanded,
                    copied,
                    policy,
                    cx,
                )
            }
            StepKind::ToolCall {
                name,
                target,
                call_id: _,
                running,
                result,
            } => {
                let redacted_name = crate::ports::redact_trace_text(&name);
                let redacted_target = crate::ports::redact_trace_text(&target);
                let is_error = result.as_ref().is_some_and(|(err, _)| *err);
                let (icon, color) = if running {
                    (
                        theme::icons::loader_circle()
                            .size(px(13.))
                            .spinning(policy),
                        self.theme.status_active(),
                    )
                } else if is_error {
                    (
                        theme::icons::circle_alert().size(px(13.)),
                        self.theme.danger(),
                    )
                } else {
                    (theme::icons::workflow().size(px(13.)), self.theme.ink())
                };
                let title = if redacted_target.is_empty() {
                    redacted_name.clone()
                } else {
                    format!(
                        "{redacted_name} | {}",
                        crate::ports::clip_label(&redacted_target, 32)
                    )
                };
                let has_output = result
                    .as_ref()
                    .is_some_and(|(_, output)| !output.trim().is_empty());
                let can_expand = has_output || !redacted_target.is_empty();
                let subtitle = if can_expand && expanded {
                    String::new()
                } else {
                    match &result {
                        Some((true, output)) => {
                            let text =
                                Self::localize_step_text_with(output, &|key| {
                                    self.t(key)
                                });
                            let snippet =
                                crate::composer::truncate_quote_excerpt(
                                    &text,
                                    STEP_SNIPPET_CHARS,
                                );
                            if snippet.is_empty() {
                                self.t("chat.status_error")
                            } else {
                                snippet
                            }
                        }
                        Some((false, output)) => {
                            let text =
                                Self::localize_step_text_with(output, &|key| {
                                    self.t(key)
                                });
                            crate::composer::truncate_quote_excerpt(
                                &text,
                                STEP_SNIPPET_CHARS,
                            )
                        }
                        None if running => self.t("chat.status_running"),
                        None => String::new(),
                    }
                };
                let detail = if !can_expand {
                    StepDetailSlot::Static
                } else if mount_detail {
                    let raw_detail = result
                        .as_ref()
                        .map(|(_, output)| output.as_str())
                        .filter(|s| !s.trim().is_empty())
                        .map_or_else(
                            || redacted_target.clone(),
                            |s| {
                                Self::localize_step_text_with(s, &|k| self.t(k))
                            },
                        );
                    StepDetailSlot::Mounted(bounded_redacted_text(
                        &raw_detail,
                        STEP_DETAIL_MAX_CHARS,
                    ))
                } else {
                    StepDetailSlot::ExpandableCollapsed
                };
                let fix_summary = (mount_detail && can_expand && is_error)
                    .then(|| {
                        let msg =
                            result.as_ref().map_or("", |(_, out)| out.as_str());
                        let localized_msg =
                            Self::localize_step_text_with(msg, &|key| {
                                self.t(key)
                            });
                        bounded_redacted_text(
                            &format!("{redacted_name}: {localized_msg}"),
                            240,
                        )
                    });
                self.render_expandable_step_shell(
                    &item_id,
                    icon,
                    color,
                    title,
                    subtitle,
                    detail,
                    fix_summary.map(|s| (s, None)),
                    expanded,
                    copied,
                    policy,
                    cx,
                )
            }
            StepKind::ToolResult { text, is_error } => {
                let can_expand = !text.trim().is_empty();
                let title = if is_error {
                    self.t("chat.status_error")
                } else {
                    self.t("drawer.step_tool_output")
                };
                let localized = (can_expand && (mount_detail || !expanded))
                    .then(|| {
                        Self::localize_step_text_with(&text, &|key| self.t(key))
                    });
                let snippet = if expanded {
                    String::new()
                } else {
                    localized.as_deref().map_or_else(String::new, |s| {
                        crate::composer::truncate_quote_excerpt(
                            s,
                            STEP_SNIPPET_CHARS,
                        )
                    })
                };
                let detail = if !can_expand {
                    StepDetailSlot::Static
                } else if mount_detail {
                    let body = localized.as_deref().unwrap_or("");
                    StepDetailSlot::Mounted(bounded_redacted_text(
                        body,
                        STEP_DETAIL_MAX_CHARS,
                    ))
                } else {
                    StepDetailSlot::ExpandableCollapsed
                };
                let fix = (mount_detail && can_expand && is_error).then(|| {
                    let body = localized.as_deref().unwrap_or("");
                    (bounded_redacted_text(body, 240), None)
                });
                self.render_expandable_step_shell(
                    &item_id,
                    if is_error {
                        theme::icons::circle_alert().size(px(13.))
                    } else {
                        theme::icons::check().size(px(13.))
                    },
                    if is_error {
                        self.theme.danger()
                    } else {
                        self.theme.status_verified()
                    },
                    title,
                    snippet,
                    detail,
                    fix,
                    expanded,
                    copied,
                    policy,
                    cx,
                )
            }
            StepKind::LegacyTool { text } => {
                let redacted = crate::ports::redact_trace_text(&text);
                let title = crate::ports::clip_label(&redacted, 48);
                let can_expand = redacted.chars().count() > 48;
                let detail = if !can_expand {
                    StepDetailSlot::Static
                } else if mount_detail {
                    StepDetailSlot::Mounted(bounded_redacted_text(
                        &text,
                        STEP_DETAIL_MAX_CHARS,
                    ))
                } else {
                    StepDetailSlot::ExpandableCollapsed
                };
                self.render_expandable_step_shell(
                    &item_id,
                    theme::icons::workflow().size(px(13.)),
                    self.theme.muted(),
                    title,
                    String::new(),
                    detail,
                    None,
                    expanded,
                    copied,
                    policy,
                    cx,
                )
            }
            StepKind::Status { text } => {
                let title =
                    Self::localize_step_text_with(&text, &|key| self.t(key));
                div()
                    .id(SharedString::from(format!("step-{item_id}")))
                    .w_full()
                    .px(self.theme.space(8.))
                    .py(px(5.))
                    .rounded(self.theme.radius_control())
                    .bg(self.theme.soft().opacity(0.45))
                    .flex()
                    .items_center()
                    .gap(self.theme.space(6.))
                    .child(
                        theme::icons::info()
                            .flex_none()
                            .size(px(12.))
                            .text_color(self.theme.muted()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_xs()
                            .text_color(self.theme.muted())
                            .whitespace_normal()
                            .child(crate::selectable::label(title)),
                    )
                    .into_any_element()
            }
            StepKind::FileChanges { files } => {
                let label = self.tf(
                    "chat.file_changes",
                    &[("count", &files.len().to_string())],
                );
                let mut chips = div().w_full().flex().flex_wrap().gap(px(4.));
                for (ix, file) in files.iter().enumerate() {
                    let name = crate::ports::basename(&file.path);
                    let target_path = file.path.clone();
                    let failed = self.feed.read(cx).is_path_failed(&file.path);
                    chips = chips.child(
                        theme::interactive(
                            SharedString::from(format!(
                                "step-file-{item_id}-{ix}"
                            )),
                            SharedString::from(format!(
                                "{} | {name}",
                                self.t("chat.deliverables")
                            )),
                            &self.theme,
                        )
                        .px(px(6.))
                        .py(px(2.))
                        .rounded(self.theme.radius_control())
                        .border_1()
                        .border_color(if failed {
                            self.theme.status_attention()
                        } else {
                            self.theme.hairline()
                        })
                        .bg(self.theme.card())
                        .cursor_pointer()
                        .hover(|style| style.bg(self.theme.soft()))
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .text_xs()
                        .text_color(if failed {
                            self.theme.status_attention()
                        } else {
                            self.theme.ink()
                        })
                        .child(
                            theme::icons::file_text()
                                .size(px(11.))
                                .text_color(self.theme.muted()),
                        )
                        .child(name)
                        .on_click(cx.listener(
                            move |panel, _, _, cx| {
                                panel.open_step_file_in_deliverables(
                                    &target_path,
                                    cx,
                                );
                            },
                        )),
                    );
                }
                div()
                    .id(SharedString::from(format!("step-{item_id}")))
                    .w_full()
                    .p(self.theme.space(8.))
                    .rounded(self.theme.radius_control())
                    .bg(self.theme.soft().opacity(0.45))
                    .flex()
                    .flex_col()
                    .gap(self.theme.space(6.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(self.theme.space(6.))
                            .child(
                                theme::icons::file_text()
                                    .flex_none()
                                    .size(px(13.))
                                    .text_color(self.theme.ink()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(self.theme.ink())
                                    .child(crate::selectable::label(label)),
                            ),
                    )
                    .child(chips)
                    .into_any_element()
            }
            StepKind::Verification {
                report_id,
                artifact_path,
                ok,
                override_used,
                issues,
            } => {
                let name = crate::ports::basename(&artifact_path);
                let (icon, color, badge) = if ok {
                    (
                        theme::icons::check().size(px(13.)),
                        self.theme.status_verified(),
                        self.t("verify.card.passed"),
                    )
                } else if override_used {
                    (
                        theme::icons::circle_alert().size(px(13.)),
                        self.theme.status_attention(),
                        self.t("verify.override.badge"),
                    )
                } else {
                    (
                        theme::icons::circle_alert().size(px(13.)),
                        self.theme.danger(),
                        self.t("verify.card.failed"),
                    )
                };
                let title = format!("{badge} | {name}");
                let issues_text = issues
                    .iter()
                    .map(|issue| {
                        format!(
                            "- {} | {}",
                            self.t(flowy_agent::verify_ui_key(&issue.code)),
                            crate::ports::redact_trace_text(&issue.field)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                let failed_unsettled = !ok && !override_used;
                let locate_id = report_id;
                let locate_path = artifact_path.clone();
                let fix_summary = format!("{badge}: {name}");
                let open_path = artifact_path.clone();

                let mut card = div()
                    .id(SharedString::from(format!("step-{item_id}")))
                    .w_full()
                    .p(self.theme.space(8.))
                    .rounded(self.theme.radius_control())
                    .border_1()
                    .border_color(if failed_unsettled {
                        self.theme.danger().opacity(0.45)
                    } else {
                        self.theme.hairline()
                    })
                    .bg(if failed_unsettled {
                        self.theme.danger().opacity(0.06)
                    } else {
                        self.theme.soft().opacity(0.45)
                    })
                    .flex()
                    .flex_col()
                    .gap(self.theme.space(6.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(self.theme.space(6.))
                            .child(icon.flex_none().text_color(color))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(color)
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .truncate()
                                    .child(crate::selectable::label(title)),
                            ),
                    );
                if !issues_text.is_empty() {
                    card = card.child(
                        div()
                            .text_xs()
                            .text_color(self.theme.muted())
                            .whitespace_normal()
                            .child(bounded_redacted_text(
                                &issues_text,
                                STEP_DETAIL_MAX_CHARS,
                            )),
                    );
                }
                let mut actions = div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(self.theme.space(6.));
                if failed_unsettled {
                    let fix_path = Some(artifact_path);
                    actions = actions
                        .child(
                            theme::Button::new(
                                SharedString::from(format!(
                                    "step-verify-fix-{item_id}"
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
                                        fix_path.clone(),
                                        Some(window),
                                        cx,
                                    );
                                }),
                            ),
                        )
                        .child(
                            theme::Button::new(
                                SharedString::from(format!(
                                    "step-verify-locate-{item_id}"
                                )),
                                self.t("drawer.locate_card"),
                            )
                            .variant(theme::ControlVariant::Ghost)
                            .size(theme::ControlSize::Small)
                            .render(
                                &self.theme,
                                cx.listener(move |panel, _, window, cx| {
                                    panel.locate_verification_card(
                                        &locate_id,
                                        &locate_path,
                                        Some(window),
                                        cx,
                                    );
                                }),
                            ),
                        );
                } else if !open_path.trim().is_empty() {
                    actions = actions.child(
                        theme::Button::new(
                            SharedString::from(format!(
                                "step-verify-open-{item_id}"
                            )),
                            self.t("library.preview"),
                        )
                        .variant(theme::ControlVariant::Ghost)
                        .size(theme::ControlSize::Small)
                        .render(
                            &self.theme,
                            cx.listener(move |panel, _, _, cx| {
                                panel.open_step_file_in_deliverables(
                                    &open_path, cx,
                                );
                            }),
                        ),
                    );
                }
                card.child(actions).into_any_element()
            }
            StepKind::Artifact { artifact_id } => {
                let title = self
                    .feed
                    .read(cx)
                    .artifact_title(&artifact_id)
                    .unwrap_or_else(|| crate::ports::short_id(&artifact_id));
                let aid = artifact_id;
                theme::interactive(
                    SharedString::from(format!("step-art-{item_id}")),
                    SharedString::from(title.clone()),
                    &self.theme,
                )
                .w_full()
                .px(self.theme.space(8.))
                .py(px(6.))
                .rounded(self.theme.radius_control())
                .bg(self.theme.soft().opacity(0.45))
                .cursor_pointer()
                .hover(|style| style.bg(self.theme.soft()))
                .flex()
                .items_center()
                .gap(self.theme.space(6.))
                .child(
                    theme::icons::library()
                        .flex_none()
                        .size(px(13.))
                        .text_color(self.theme.ink()),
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
                        .child(crate::selectable::label(title)),
                )
                .child(
                    theme::icons::arrow_up_right()
                        .flex_none()
                        .size(px(12.))
                        .text_color(self.theme.muted()),
                )
                .on_click(cx.listener(move |_, _, _, cx| {
                    cx.emit(StudioEvent::PreviewArtifact(aid.clone()));
                }))
                .into_any_element()
            }
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "shared layout shell for collapsible tool/thinking step rows"
    )]
    fn render_expandable_step_shell(
        &self,
        item_id: &str,
        icon: theme::icons::Icon,
        accent_color: gpui::Rgba,
        title: String,
        subtitle: String,
        detail: StepDetailSlot,
        fix_prompt: Option<(String, Option<String>)>,
        expanded: bool,
        copied: bool,
        policy: theme::MotionPolicy,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let can_expand = !matches!(detail, StepDetailSlot::Static);
        let toggle_id = item_id.to_owned();
        let header: AnyElement = if can_expand {
            theme::interactive(
                SharedString::from(format!("step-toggle-{item_id}")),
                SharedString::from(title.clone()),
                &self.theme,
            )
            .w_full()
            .px(self.theme.space(8.))
            .py(px(6.))
            .rounded(self.theme.radius_control())
            .cursor_pointer()
            .hover(|style| style.bg(self.theme.soft().opacity(0.6)))
            .flex()
            .items_start()
            .gap(self.theme.space(6.))
            .child(icon.flex_none().mt(px(2.)).text_color(accent_color))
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
                            .text_color(accent_color)
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .truncate()
                            .child(crate::selectable::label(title)),
                    )
                    .when(!subtitle.is_empty() && !expanded, |col| {
                        col.child(
                            div()
                                .text_xs()
                                .text_color(self.theme.muted())
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .child(crate::selectable::label(subtitle)),
                        )
                    }),
            )
            .child(
                div()
                    .flex_none()
                    .mt(px(2.))
                    .text_color(self.theme.muted())
                    .child(crate::motion::rotating_chevron(
                        SharedString::from(format!("step-chevron-{item_id}")),
                        expanded,
                        px(12.),
                        policy,
                    )),
            )
            .on_click(cx.listener(move |panel, _, _, cx| {
                panel.toggle_step_item(toggle_id.clone(), cx);
            }))
            .into_any_element()
        } else {
            div()
                .w_full()
                .px(self.theme.space(8.))
                .py(px(6.))
                .flex()
                .items_start()
                .gap(self.theme.space(6.))
                .child(icon.flex_none().mt(px(2.)).text_color(accent_color))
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
                                .text_color(accent_color)
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .child(crate::selectable::label(title)),
                        )
                        .when(!subtitle.is_empty(), |col| {
                            col.child(
                                div()
                                    .text_xs()
                                    .text_color(self.theme.muted())
                                    .whitespace_normal()
                                    .child(crate::selectable::label(subtitle)),
                            )
                        }),
                )
                .into_any_element()
        };

        let mut card = div()
            .id(SharedString::from(format!("step-{item_id}")))
            .w_full()
            .rounded(self.theme.radius_control())
            .bg(self.theme.soft().opacity(0.45))
            .flex()
            .flex_col()
            .child(header);

        // Always mount `DrawerCollapsibleReveal` on expandable step items so
        // GPUI retains spring and measured height state at `0.0` across lazy
        // collapses (preserving smooth `0 -> 1` expand glide) while skipping
        // redaction and detail-box allocation when collapsed and settled.
        if can_expand {
            let reveal_content = match detail {
                StepDetailSlot::Mounted(detail_text) => {
                    let copy_id = item_id.to_owned();
                    let copy_payload = detail_text.clone();
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .child(theme::h_divider(&self.theme))
                        .child(
                            div()
                                .w_full()
                                .px(self.theme.space(8.))
                                .pb(self.theme.space(8.))
                                .pt(self.theme.space(6.))
                                .flex()
                                .flex_col()
                                .gap(self.theme.space(6.))
                                .child(
                                    div()
                                        .w_full()
                                        .text_xs()
                                        .text_color(self.theme.ink())
                                        .whitespace_normal()
                                        .child(crate::selectable::text(
                                            SharedString::from(format!(
                                                "step-detail-txt-{item_id}"
                                            )),
                                            detail_text,
                                        )),
                                )
                                .child({
                                    let mut bar = div()
                                        .flex()
                                        .flex_wrap()
                                        .items_center()
                                        .gap(self.theme.space(6.))
                                        .child(
                                            div()
                                                .debug_selector({
                                                    let id_str = format!(
                                                        "step-copy-{item_id}"
                                                    );
                                                    move || id_str
                                                })
                                                .child(
                                                    theme::Button::new(
                                                        SharedString::from(
                                                            format!(
                                                                "step-copy-{item_id}"
                                                            ),
                                                        ),
                                                        if copied {
                                                            self.t(
                                                                "chat.copied",
                                                            )
                                                        } else {
                                                            self.t(
                                                                "drawer.copy",
                                                            )
                                                        },
                                                    )
                                                    .variant(
                                                        theme::ControlVariant::Ghost,
                                                    )
                                                    .size(
                                                        theme::ControlSize::Small,
                                                    )
                                                    .icon(if copied {
                                                        theme::icons::check()
                                                    } else {
                                                        theme::icons::copy()
                                                    })
                                                    .render(
                                                        &self.theme,
                                                        cx.listener(
                                                            move |panel,
                                                                  _,
                                                                  _,
                                                                  cx| {
                                                                panel
                                                                    .copy_drawer_step_text(
                                                                        copy_id
                                                                            .clone(),
                                                                        copy_payload
                                                                            .clone(),
                                                                        cx,
                                                                    );
                                                            },
                                                        ),
                                                    ),
                                                ),
                                        );
                                    if let Some((fix_summary, fix_path)) =
                                        fix_prompt
                                    {
                                        bar = bar.child(
                                            theme::Button::new(
                                                SharedString::from(format!(
                                                    "step-fix-{item_id}"
                                                )),
                                                self.t("drawer.fix_in_chat"),
                                            )
                                            .variant(
                                                theme::ControlVariant::Secondary,
                                            )
                                            .size(theme::ControlSize::Small)
                                            .render(
                                                &self.theme,
                                                cx.listener(
                                                    move |panel,
                                                          _,
                                                          window,
                                                          cx| {
                                                        panel
                                                            .request_fix_in_chat(
                                                                fix_summary
                                                                    .clone(),
                                                                fix_path
                                                                    .clone(),
                                                                Some(window),
                                                                cx,
                                                            );
                                                    },
                                                ),
                                            ),
                                        );
                                    }
                                    bar
                                }),
                        )
                        .into_any_element()
                }
                StepDetailSlot::ExpandableCollapsed
                | StepDetailSlot::Static => div().into_any_element(),
            };

            card = card.child(
                div()
                    .w_full()
                    .debug_selector({
                        let id = format!("step-detail-reveal-{item_id}");
                        move || id
                    })
                    .child(DrawerCollapsibleReveal {
                        state_key: SharedString::from(format!(
                            "step-detail-h-{item_id}"
                        ))
                        .into(),
                        reveal_id: SharedString::from(format!(
                            "step-detail-{item_id}"
                        ))
                        .into(),
                        expanded,
                        estimated_height: 88.0,
                        policy,
                        content: reveal_content,
                    }),
            );
        }

        card.into_any_element()
    }
}
