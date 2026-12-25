//! Per-worker timeline. Only the visible window retains activity snapshots.
use super::ChatFeed;
use crate::{
    history::progress::{Action, Group, Progress, State},
    motion,
};
use flowy_agent::{
    ChildActivitySnapshot, QuestionTurnPhase as Phase, QuestionTurnStatus,
};
use flowy_ui::icons;
use gpui::{AnimationExt, Context, SharedString, div, prelude::*, px};
use std::{
    collections::HashMap,
    sync::Arc,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

// Center the rail on the header icon (6px inset + half of 16px).
const RAIL_X: f32 = 14.;
const BRANCH_WIDTH: f32 = 14.;
const STEP_INSET: f32 = BRANCH_WIDTH + 6.;

pub(super) struct ChildActivity {
    snapshot: ChildActivitySnapshot,
    progress: Progress,
    phase: Phase,
    live: bool,
    expanded: Option<bool>,
    measured: gpui::Entity<f32>,
    changed_at: Instant,
    clock: Option<(Instant, u64)>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

impl ChildActivity {
    fn elapsed(&self) -> Option<u64> {
        let (at, base) = self.clock?;
        Some(
            if self.phase == Phase::Running || self.phase == Phase::Retrying {
                base.saturating_add(
                    u64::try_from(at.elapsed().as_millis()).unwrap_or(0),
                )
            } else {
                base
            },
        )
    }
    fn settling(&self) -> bool {
        self.phase == Phase::Completed
            && self.expanded.is_none()
            && self.changed_at.elapsed() < motion::SLOW + motion::MODERATE
    }
}

impl ChatFeed {
    pub(crate) fn tick_child_clocks(&mut self, cx: &mut Context<'_, Self>) {
        let mut active = false;
        for (id, item) in &mut self.child_activity {
            active |= matches!(item.phase, Phase::Running | Phase::Retrying)
                && item.clock.is_some();
            if item.phase == Phase::Completed && item.expanded.is_none() {
                if item.settling() {
                    active = true;
                } else {
                    item.expanded = Some(false);
                    active = true;
                    for (&row, &turn) in &self.user_turn_ordinals {
                        if self.turn_question_statuses.get(&turn).is_some_and(
                            |v| {
                                v.iter().any(|q| q.work_id.as_ref() == Some(id))
                            },
                        ) {
                            self.list.remeasure_items(row..row + 1);
                        }
                    }
                }
            }
        }
        if active {
            cx.notify();
        }
    }

    pub(super) fn sync_child_activity(
        &mut self,
        statuses: &[QuestionTurnStatus],
        mut rows: HashMap<String, ChildActivitySnapshot>,
        cx: &mut Context<'_, Self>,
    ) -> Vec<usize> {
        let mut previous = std::mem::take(&mut self.child_activity);
        let mut changed = Vec::new();
        for status in statuses {
            let Some(id) = &status.work_id else { continue };
            let mut old = previous.remove(id);
            let Some(snapshot) = rows.remove(id) else {
                if old.is_some() {
                    changed.push(status.turn_index);
                }
                continue;
            };
            let phase = status.phase;
            if old
                .as_ref()
                .is_some_and(|o| o.snapshot.started_ms != snapshot.started_ms)
            {
                old = None;
            }
            if let Some(ref o) = old
                && o.phase == phase
                && o.snapshot.ended_ms == snapshot.ended_ms
                && o.snapshot.conclusion == snapshot.conclusion
                && Arc::ptr_eq(&o.snapshot.rows, &snapshot.rows)
            {
                if let Some(item) = old {
                    self.child_activity.insert(id.clone(), item);
                }
                continue;
            }
            let live = matches!(
                phase,
                Phase::Running
                    | Phase::Retrying
                    | Phase::WaitingForUser
                    | Phase::Queued
            );
            let progress = Progress::project(&snapshot.rows, live);
            let expanded = if phase == Phase::Completed
                && old
                    .as_ref()
                    .is_none_or(|o| !o.live && o.phase != Phase::Completed)
            {
                Some(false)
            } else {
                old.as_ref().and_then(|o| o.expanded)
            };
            let measured = old
                .as_ref()
                .map_or_else(|| cx.new(|_| 0.), |o| o.measured.clone());
            let now = Instant::now();
            let changed_at = old
                .as_ref()
                .filter(|o| o.phase == phase)
                .map_or(now, |o| o.changed_at);
            let clock = if matches!(phase, Phase::Running | Phase::Retrying) {
                old.as_ref().and_then(|o| o.clock).or_else(|| {
                    snapshot
                        .started_ms
                        .and_then(|start| now_ms().checked_sub(start))
                        .map(|ms| (now, ms))
                })
            } else {
                snapshot
                    .ended_ms
                    .zip(snapshot.started_ms)
                    .and_then(|(end, start)| end.checked_sub(start))
                    .or_else(|| old.as_ref().and_then(ChildActivity::elapsed))
                    .map(|ms| (now, ms))
            };
            changed.push(status.turn_index);
            self.child_activity.insert(
                id.clone(),
                ChildActivity {
                    snapshot,
                    progress,
                    phase,
                    live,
                    expanded,
                    measured,
                    changed_at,
                    clock,
                },
            );
        }
        changed
    }

    pub(super) fn child_time(&self, id: &str) -> Option<gpui::Div> {
        let ms = self.child_activity.get(id)?.elapsed()?;
        let secs = ms / 1000;
        let value = format!("{secs}.{}", ms % 1000 / 100);
        let text = self.tf("chat.duration_secs", &[("n", &value)]);
        Some(
            div()
                .font(flowy_ui::mono_font())
                .text_size(self.theme.caption_size())
                .text_color(self.theme.muted())
                .child(text),
        )
    }

    fn activity_step(
        &self,
        group: &Group,
        key: &str,
        n: usize,
        color: gpui::Rgba,
        cx: &Context<'_, Self>,
    ) -> gpui::AnyElement {
        let title = self.activity_label(group);
        let show_count = group.calls > 1
            && matches!(group.action, Action::Search | Action::Fetch);
        let (icon, ink) = match group.state {
            State::Failed => (icons::circle_alert(), self.theme.danger()),
            State::Done => (icons::check(), self.theme.muted()),
            State::Waiting => (icons::clock(), self.theme.status_attention()),
            _ => (
                match group.action {
                    Action::Search | Action::Find => icons::search(),
                    Action::Fetch | Action::Read => icons::file_text(),
                    Action::Update => icons::file_plus(),
                    Action::Check => icons::shield_check(),
                    Action::Dispatch => icons::workflow(),
                    Action::Other => icons::sparkles(),
                },
                if group.state == State::Active {
                    self.theme.status_active()
                } else {
                    self.theme.muted()
                },
            ),
        };
        let policy = self.effective_motion_policy(cx);
        let content = div()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(icon.size(px(14.)).flex_none().text_color(ink))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(self.theme.caption_size())
                    .text_color(if group.state == State::Done {
                        self.theme.muted()
                    } else {
                        self.theme.ink()
                    })
                    .when(group.state == State::Active, |s| {
                        s.font_weight(gpui::FontWeight::MEDIUM)
                    })
                    .child(title),
            )
            .when(show_count, |row| {
                row.child(
                    div()
                        .flex_none()
                        .font(flowy_ui::mono_font())
                        .text_size(self.theme.caption_size())
                        .text_color(self.theme.muted())
                        .child(format!("×{}", group.calls)),
                )
            });
        let line = div()
            .flex_none()
            .w(px(BRANCH_WIDTH))
            .h(px(14.))
            .mt(px(-14.))
            .border_l_1()
            .border_b_1()
            .rounded_bl(px(7.))
            .border_color(color);
        let row = div()
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(28.));
        if motion::travel_scale(policy) == 0. {
            return row.child(line).child(content).into_any_element();
        }
        let delay = motion::stagger(n.min(3) as u64, 36, motion::SLOW);
        let branch = line.with_animation(
            SharedString::from(format!("{key}-line")),
            gpui::Animation::new(motion::SLOW)
                .with_easing(motion::delayed(delay, motion::entrance())),
            |el, t| el.w(px(BRANCH_WIDTH * t)).opacity(t),
        );
        let text = content.with_animation(
            SharedString::from(format!(
                "{key}-{:?}-{}",
                group.state, group.calls
            )),
            gpui::Animation::new(motion::SLOW).with_easing(motion::delayed(
                delay + 0.12,
                motion::out_quint(),
            )),
            |el, t| el.opacity(t).relative().top(px(5. * (1. - t))),
        );
        row.child(branch).child(text).into_any_element()
    }
    pub(super) fn child_timeline(
        &self,
        index: usize,
        row: u64,
        id: &str,
        compact: bool,
        cx: &Context<'_, Self>,
    ) -> Option<(gpui::AnyElement, gpui::AnyElement)> {
        let activity = self.child_activity.get(id)?;
        let Progress { groups, sources } = &activity.progress;
        if groups.is_empty() {
            return None;
        }
        let steps = groups.iter().map(|g| g.calls).sum::<usize>();
        let mut label = self
            .tf("chat.steps_live_summary", &[("count", &steps.to_string())]);
        if !sources.is_empty() {
            label = format!(
                "{label} · {}",
                self.tf(
                    "chat.activity_sources",
                    &[("n", &sources.len().to_string())]
                )
            );
        }
        let key = format!("child-{row}-{id}");
        let expanded = activity.expanded.unwrap_or(
            !compact
                && activity.live
                && groups.len() <= 3
                && sources.len() <= 1,
        );
        let preview = !compact
            && ((activity.live && activity.expanded.is_none() && !expanded)
                || (activity.settling()
                    && motion::travel_scale(self.effective_motion_policy(cx))
                        > 0.));
        let work = id.to_owned();
        let hint = self.t(if expanded {
            "history.hide_work"
        } else {
            "history.show_work"
        });
        let toggle = flowy_ui::interactive(
            SharedString::from(format!("{key}-toggle")),
            format!("{label} · {hint}"),
            &self.theme,
        )
        .debug_selector(|| "chat-child-toggle".to_owned())
        .flex()
        .items_center()
        .gap(px(6.))
        .py(px(4.))
        .cursor_pointer()
        .px(self.theme.space(6.))
        .rounded(self.theme.radius_control())
        .hover(|s| s.bg(self.theme.hover_bg()).text_color(self.theme.ink()))
        .text_size(self.theme.caption_size())
        .text_color(self.theme.muted())
        .child(icons::list_check().size(px(14.)))
        .child(steps.to_string())
        .child(motion::rotating_chevron(
            SharedString::from(format!("{key}-arrow")),
            expanded,
            px(12.),
            self.effective_motion_policy(cx),
        ))
        .on_click(cx.listener(move |feed, _, _, cx| {
            if let Some(item) = feed.child_activity.get_mut(&work)
                && feed.row_ids.get(index) == Some(&row)
            {
                item.expanded = Some(!expanded);
                feed.list.remeasure_items(index..index + 1);
                cx.notify();
            }
        }));
        let branch = self.theme.line();
        let mut body = div().w_full().min_w_0().flex().flex_col().items_start();
        let start = if expanded {
            0
        } else {
            groups.len().saturating_sub(3)
        };
        for (n, group) in groups.iter().enumerate().skip(start) {
            let slot = div().relative().w_full().min_w_0().when(
                n + 1 < groups.len(),
                |d| {
                    d.child(
                        div()
                            .absolute()
                            .top_0()
                            .bottom_0()
                            .left_0()
                            .w(px(1.))
                            .bg(branch),
                    )
                },
            );
            body = body.child(slot.child(self.activity_step(
                group,
                &format!("{key}-{n}-{:?}", group.action),
                n - start,
                branch,
                cx,
            )));
        }
        let show_inline =
            activity.live && (expanded || preview) && !sources.is_empty();
        let mixed = sources.iter().any(|s| s.opened)
            && sources.iter().any(|s| !s.opened);
        let footer = if show_inline {
            let list = div()
                .w_full()
                .min_w_0()
                .pl(px(RAIL_X + STEP_INSET))
                .flex()
                .items_start();
            Some(
                self.source_links(
                    list,
                    &format!("{key}-first"),
                    &sources[..1],
                    false,
                    cx,
                )
                .into_any_element(),
            )
        } else if activity.phase == Phase::Running && !expanded && !preview {
            groups
                .iter()
                .rev()
                .find(|g| g.state == State::Active)
                .or_else(|| groups.last())
                .map(|group| {
                    div()
                        .w_full()
                        .min_w_0()
                        .pl(px(RAIL_X + STEP_INSET))
                        .truncate()
                        .child(self.activity_label(group))
                        .into_any_element()
                })
        } else {
            self.child_conclusion(id, cx)
        };
        if expanded && sources.len() > usize::from(show_inline) {
            let list = div()
                .w_full()
                .min_w_0()
                .pl(px(STEP_INSET))
                .flex()
                .flex_col()
                .items_start();
            let links = if show_inline {
                &sources[1..]
            } else {
                sources.as_slice()
            };
            body = body.child(self.source_links(list, &key, links, mixed, cx));
        }
        let policy = self.effective_motion_policy(cx);
        let details = motion::collapsible_reveal(
            SharedString::from(format!("{key}-details")),
            expanded || preview,
            activity.measured.clone(),
            128.,
            policy,
            body,
        );
        Some((
            toggle.into_any_element(),
            div()
                .w_full()
                .min_w_0()
                .flex()
                .flex_col()
                .items_start()
                .text_size(self.theme.caption_size())
                .text_color(self.theme.muted())
                .child(div().w_full().pl(px(RAIL_X)).child(details))
                .children(footer)
                .into_any_element(),
        ))
    }

    pub(super) fn child_conclusion_without_steps(
        &self,
        id: &str,
        cx: &Context<'_, Self>,
    ) -> Option<gpui::AnyElement> {
        if !self.child_activity.get(id)?.progress.groups.is_empty() {
            return None;
        }
        self.child_conclusion(id, cx)
    }

    fn child_conclusion(
        &self,
        id: &str,
        cx: &Context<'_, Self>,
    ) -> Option<gpui::AnyElement> {
        let item = self.child_activity.get(id)?;
        if item.phase != Phase::Completed {
            return None;
        }
        let conclusion = item.snapshot.conclusion.as_deref()?.trim();
        if conclusion.is_empty() {
            return None;
        }
        let summary = div()
            .w_full()
            .min_w_0()
            .pl(px(RAIL_X + STEP_INSET))
            .py(self.theme.space(3.))
            .truncate()
            .text_color(self.theme.muted())
            .text_size(self.theme.caption_size())
            .child(crate::ports::redact_trace_text(conclusion));
        Some(motion::settled_collapse_reveal(
            SharedString::from(format!("outcome-{id}")),
            self.effective_motion_policy(cx),
            summary,
        ))
    }
}
