//! Read-only scoped team and task scenes.
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use flowy_agent::{
    ChildWorkState, ChildWorkSummary, SessionOrigin, TurnScope,
    turn_context_scope_key,
};
use flowy_board::team::{
    ResultAvailability, TaskKey, TeamCanvasLabels, TeamCanvasScene,
    TeamCanvasView, TeamMemberNode, TeamResultItem, TeamResultKind,
    TeamTaskSummary, TeamVisibilityScope, WorkKey, is_executing_state,
};
use flowy_i18n::Locale;
use flowy_studio_ports::task_projection::TaskBoard;
use flowy_ui::{Button, Clickable as _, ControlSize};
use gpui::{AnyElement, Context, Entity, Task, div, prelude::*};

use super::{DrawerTabId, WorkbenchDrawer};
use crate::drawer::tab_bar_view::TeamTarget;

#[derive(Default)]
pub(in crate::drawer) struct LiveTeam {
    root: Option<String>,
    board: Option<Arc<TaskBoard>>,
    epoch: u64,
    // The shell selects ordinary folders without a project ID. A submit
    // clears the draft, but the binding lasts until the next selection.
    folder: Option<(u64, PathBuf)>,
    revision: u64,
    pending: Option<Task<()>>,
    canvases: HashMap<DrawerTabId, Entity<TeamCanvasView>>,
    published: std::collections::HashSet<DrawerTabId>,
    numbers: HashMap<WorkKey, usize>,
}

impl LiveTeam {
    // Host ordering changes on every heartbeat. Retain numbers for the
    // lifetime of this open view, even if a member briefly disappears.
    fn member_title(&mut self, key: &WorkKey) -> String {
        let next = self.numbers.len() + 1;
        let number = self.numbers.entry(key.clone()).or_insert(next);
        format!("Work Agent {number}")
    }

    fn invalidate(&mut self) {
        self.numbers.clear();
        self.revision = self.revision.wrapping_add(1);
        self.pending = None;
        self.canvases.clear();
        self.published.clear();
    }

    pub(super) fn remove(&mut self, tab: &DrawerTabId) {
        self.canvases.remove(tab);
        self.published.remove(tab);
    }

    pub(super) fn close(&mut self) {
        self.invalidate();
    }
}

fn member_scope(work: &ChildWorkSummary) -> Option<String> {
    let scope = match &work.origin {
        SessionOrigin::Unknown => return None,
        SessionOrigin::Home => TurnScope::home(),
        SessionOrigin::Project { project_id } => {
            let root =
                work.workspace_root.as_ref().filter(|p| p.is_absolute())?;
            TurnScope::project(project_id.clone(), root.clone())
        }
    };
    turn_context_scope_key(&scope)
}

fn visible_members(
    works: &[ChildWorkSummary],
    root: &str,
    space: &str,
) -> Vec<usize> {
    let mut counts = HashMap::new();
    for work in works {
        *counts.entry(&work.work_id).or_insert(0_usize) += 1;
    }
    works
        .iter()
        .enumerate()
        .filter(|(_, work)| {
            !root.trim().is_empty()
                && work.root_session_id == root
                && !work.work_id.trim().is_empty()
                && counts[&work.work_id] == 1
                && member_scope(work).as_deref() == Some(space)
        })
        .map(|(i, _)| i)
        .collect()
}

// Read the immutable snapshot, never a workspace path with the same name.
fn task_file_available(
    agent: &flowy_agent::AgentHandle,
    id: &str,
    work: &str,
    submission: &str,
) -> bool {
    agent.source_available(work)
        && agent.read_artifact(id).is_ok()
        && agent.artifact(id).ok().flatten().is_some_and(|record| {
            let receipt = &record.manifest.receipt;
            record.available
                && !record.corrupt
                && !record.manifest.superseded
                && record.preference.trashed_at_ms.is_none()
                && record.manifest.publication_state
                    == flowy_agent::PublicationState::Committed
                && receipt.session_id == work
                && receipt.submission_id == submission
                && receipt.artifact_id == id
        })
}

impl WorkbenchDrawer {
    #[cfg(test)]
    pub(in crate::drawer) fn active_team_canvas(
        &self,
    ) -> Entity<TeamCanvasView> {
        self.team.canvases[self.drawer_deck.active()].clone()
    }

    pub(crate) fn sync_task_board(&mut self, board: Option<Arc<TaskBoard>>) {
        if self.team.board != board {
            self.team.revision = self.team.revision.wrapping_add(1);
            self.team.pending = None;
            self.team.published.clear();
            self.team.canvases.retain(|tab, _| match tab {
                DrawerTabId::TeamTask(target) => {
                    board.as_ref().is_some_and(|b| target.resolve(b).is_some())
                }
                _ => true,
            });
        }
        self.team.board = board;
    }
    pub(crate) fn task_board(&self) -> Option<&TaskBoard> {
        let board = self.team.board.as_deref()?;
        let epoch = self.agent.context_generation();
        if self.team.root.as_ref() != Some(&board.root_session_id)
            || epoch != board.access_epoch
            || board.task_revision != self.agent.router_task_revision()
        {
            return None;
        }
        if let Some((generation, path)) = &self.team.folder
            && *generation == epoch
            && board.turn_scope != TurnScope::project(None, path.clone())
        {
            return None;
        }
        Some(board)
    }
    pub(crate) fn focus_team_task(
        &mut self,
        task_id: String,
        cx: &mut Context<'_, Self>,
    ) {
        let Some(board) = self.task_board() else {
            return;
        };
        let Some(task) = board.tasks.iter().find(|t| t.task_id == task_id)
        else {
            return;
        };
        self.focus_team_target(TeamTarget::new(board, task, None), cx);
    }

    pub(crate) fn focus_team_target(
        &mut self,
        target: Arc<TeamTarget>,
        cx: &mut Context<'_, Self>,
    ) {
        if self
            .task_board()
            .and_then(|board| target.resolve(board))
            .is_some()
        {
            self.open_drawer_tab(DrawerTabId::TeamTask(target), cx);
        }
    }

    pub(crate) fn bind_team_folder(
        &mut self,
        folder: Option<PathBuf>,
        cx: &mut Context<'_, Self>,
    ) {
        let epoch = self.agent.context_generation();
        let binding = folder.map(|path| (epoch, path));
        if self.team.folder == binding {
            return;
        }
        self.invalidate_content(cx);
        self.team.board = None;
        self.team.folder = binding;
        self.team.invalidate();
        self.sync_team_root(self.team.root.clone(), cx);
    }

    pub(crate) fn sync_team_root(
        &mut self,
        root: Option<String>,
        cx: &mut Context<'_, Self>,
    ) {
        let epoch = self.agent.context_generation();
        if self.team.root != root || self.team.epoch != epoch {
            self.team.invalidate();
            if self.team.root.is_some() || self.team.epoch != epoch {
                self.invalidate_content(cx);
            }
        }
        if self.team.board.as_ref().is_some_and(|board| {
            board.access_epoch != epoch
                || Some(&board.root_session_id) != root.as_ref()
        }) {
            self.team.board = None;
        }
        self.team.root = root;
        self.team.epoch = epoch;
        let board = self.task_board();
        let stale = self
            .drawer_deck
            .tabs()
            .iter()
            .filter(|tab| match tab {
                DrawerTabId::TeamTask(target) => {
                    board.and_then(|b| target.resolve(b)).is_none()
                }
                _ => false,
            })
            .cloned()
            .collect::<Vec<_>>();
        for tab in stale {
            self.team.remove(&tab);
            self.drawer_deck.close(&tab);
            cx.notify();
        }
        if self.drawer_deck.active().is_team() {
            self.refresh_team(cx);
            cx.notify();
        }
    }

    pub(crate) fn reconcile_team_context(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if self.team.epoch != self.agent.context_generation() {
            self.sync_team_root(self.team.root.clone(), cx);
        }
    }

    // Context lookup takes host locks and may normalize paths. Do it off the
    // render thread, then reject results after a newer snapshot, A-B-A or close.
    pub(super) fn refresh_team(&mut self, cx: &Context<'_, Self>) {
        self.team.pending = None;
        self.team.revision = self.team.revision.wrapping_add(1);
        let revision = self.team.revision;
        let epoch = self.agent.context_generation();
        if self.team.epoch != epoch {
            self.team.invalidate();
            return;
        }
        let (Some(root), Some(input)) =
            (self.team.root.clone(), self.synced_read_context.as_ref())
        else {
            self.team.remove(self.drawer_deck.active());
            return;
        };
        let tab = self.drawer_deck.active().clone();
        let board = self.task_board().and_then(|_| self.team.board.clone());
        if self.team.board.is_some() && board.is_none() {
            self.team.remove(&tab);
            return;
        }
        let target = match &tab {
            DrawerTabId::TeamTask(target) => Some(target.clone()),
            DrawerTabId::Team => None,
            _ => return,
        };
        if input.active_session_id.as_ref() != Some(&root)
            || (input.child_works.is_empty()
                && board.as_ref().is_none_or(|b| b.tasks.is_empty()))
        {
            self.team.remove(self.drawer_deck.active());
            return;
        }
        let works = input.child_works.clone();
        let folder = self
            .team
            .folder
            .as_ref()
            .filter(|(selection, _)| *selection == epoch)
            .map(|(_, path)| path.clone());
        let agent = self.agent.clone();
        self.team.pending = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    if agent.active_session_id().as_ref() != Some(&root) {
                        return None;
                    }
                    let local_space = match folder {
                        Some(path) => {
                            if !path.is_absolute()
                                || agent.session_origin(&root)?
                                    == SessionOrigin::Unknown
                            {
                                return None;
                            }
                            turn_context_scope_key(&TurnScope::project(
                                None, path,
                            ))?
                        }
                        None => agent.active_context_scope_key()?,
                    };
                    let mut visible =
                        visible_members(&works, &root, &local_space);
                    let board = board.filter(|b| b.scope_key == local_space);
                    if let Some(target) = &target {
                        let task = target.resolve(board.as_deref()?)?;
                        visible.retain(|&i| {
                            task.assignments.iter().any(|a| {
                                target.includes(a)
                                    && a.member.work_id == works[i].work_id
                            })
                        });
                    }
                    if visible.is_empty()
                        && board.as_ref().is_none_or(|b| b.tasks.is_empty())
                    {
                        return None;
                    }
                    let visibility = TeamVisibilityScope {
                        local_space,
                        root_id: root,
                        access_epoch: epoch,
                    };
                    Some((visibility, works, visible, board, target))
                })
                .await;
            let _ = this.update(cx, |drawer, cx| {
                if drawer.drawer_deck.active() != &tab
                    || drawer.team.revision != revision
                {
                    return;
                }
                drawer.team.pending = None;
                if epoch != drawer.agent.context_generation() {
                    drawer.reconcile_team_context(cx);
                    return;
                }
                if let Some((scope, works, visible, board, target)) = result
                    && board.as_deref() == drawer.task_board()
                    && (drawer.team.board.is_none() || board.is_some())
                {
                    let (summary, members) = drawer.task_scene(
                        &scope,
                        &works,
                        visible,
                        board.as_deref(),
                        target.as_deref(),
                    );
                    drawer.show_team(scope, members, summary, cx);
                } else {
                    drawer.team.remove(&tab);
                }
                cx.notify();
            });
        }));
    }

    fn task_scene(
        &mut self,
        scope: &TeamVisibilityScope,
        works: &[ChildWorkSummary],
        visible: Vec<usize>,
        board: Option<&TaskBoard>,
        target: Option<&TeamTarget>,
    ) -> (TeamTaskSummary, Vec<TeamMemberNode>) {
        let task_id = target.map(|key| key.task_id.as_str());
        let mut summary = TeamTaskSummary {
            title: self.t("drawer.team"),
            ..Default::default()
        };
        if let Some(board) = board {
            if let Some(task) = board
                .tasks
                .iter()
                .find(|t| Some(t.task_id.as_str()) == task_id)
            {
                summary.title = task
                    .title
                    .clone()
                    .unwrap_or_else(|| self.t("chat.bg_task_fallback"));
                summary.task_key = Some(TaskKey::new(
                    scope.root_id.clone(),
                    task.task_id.clone(),
                ));
                summary.unassigned_task = !task.has_assignment;
                summary.results = task
                    .assignments
                    .iter()
                    .filter(|a| target.is_none_or(|key| key.includes(a)))
                    .filter_map(|a| {
                        Some(TeamResultItem {
                            kind: TeamResultKind::Conclusion {
                                result_key: format!("receipt:{}", a.receipt_id),
                                summary: Some(a.conclusion.clone()?),
                                as_of: None,
                            },
                            availability: ResultAvailability::Available,
                        })
                    })
                    .collect();
                if task.unavailable > 0 || !task.preparing.is_empty() {
                    summary.title.push_str(" · ");
                    summary.title.push_str(&self.t(if task.unavailable > 0 {
                        "drawer.task_unavailable"
                    } else {
                        "drawer.task_preparing"
                    }));
                }
            } else if !board.tasks.is_empty() {
                summary.title =
                    format!("{} · {}", summary.title, board.tasks.len());
                summary.unassigned_task =
                    board.tasks.iter().all(|t| !t.has_assignment);
            }
        }
        let selected = board.and_then(|b| {
            b.tasks
                .iter()
                .find(|task| Some(task.task_id.as_str()) == task_id)
        });
        let members = visible
            .into_iter()
            .map(|index| {
                let work = &works[index];
                let mut member = self.team_member(work);
                if let Some(task) = selected {
                    // Worker activity governs folding. Show each selected
                    // receipt separately, including older completed roles.
                    let states = task
                        .assignments
                        .iter()
                        .filter(|a| {
                            a.member.work_id == work.work_id
                                && target.is_none_or(|key| key.includes(a))
                        })
                        .map(|a| {
                            self.t(crate::router_works::work_state_badge_key(
                                a.member.state,
                            ))
                        })
                        .collect::<Vec<_>>();
                    member.activity_hint = Some(states.join(" · "));
                }
                member
            })
            .collect();
        (summary, members)
    }

    fn team_member(&mut self, work: &ChildWorkSummary) -> TeamMemberNode {
        let key = WorkKey::new(&work.root_session_id, &work.work_id);
        let status = match work.state {
            ChildWorkState::Idle => "board.action_idle",
            ChildWorkState::Verifying => "chat.status_verifying",
            ChildWorkState::Partial => "chat.status_partial",
            other => crate::router_works::work_state_badge_key(other),
        };
        let missing = !work.missing_items.is_empty();
        let mut hint =
            self.clean_public_task_title(&work.title, "chat.bg_task_fallback");
        if missing {
            let count = work.missing_items.len().to_string();
            hint = format!(
                "{} · {hint}",
                self.tf("board.contract_missing", &[("items", &count)])
            );
        }
        TeamMemberNode {
            display_title: self.team.member_title(&key),
            key,
            state: work.state,
            has_unresolved_blocker: missing || !work.pending_cards.is_empty(),
            short_status: self.t(status),
            activity_hint: Some(hint),
            blocker_reason: None,
            evidence_badge: None,
            step_count: 0,
            background_jobs: vec![],
            ephemeral_assists: vec![],
            detail_available: true,
            unassigned_reason: None,
        }
    }

    fn show_team(
        &mut self,
        visibility: TeamVisibilityScope,
        members: Vec<TeamMemberNode>,
        task: TeamTaskSummary,
        cx: &mut Context<'_, Self>,
    ) {
        let mut labels = if self.i18n.locale() == Locale::ZhCn {
            TeamCanvasLabels::zh_cn()
        } else {
            TeamCanvasLabels::en_us()
        };
        labels.state_open = if members.iter().all(|m| {
            matches!(
                m.state,
                ChildWorkState::Delivered
                    | ChildWorkState::Completed
                    | ChildWorkState::Stopped
            )
        }) {
            labels.state_history.clone()
        } else {
            labels.state_idle.clone()
        };
        let running = members
            .iter()
            .filter(|m| is_executing_state(m.state))
            .count();
        let scene = TeamCanvasScene {
            visibility,
            generation: self.team.revision,
            view_key: match self.drawer_deck.active() {
                DrawerTabId::TeamTask(target) => target.task_id.clone(),
                _ => "session-members".into(),
            },
            root_label: "Main Agent".into(),
            root_status: format!(
                "{} {} / {}",
                labels.state_active,
                running,
                members.len()
            ),
            task,
            members,
            hidden: false,
        };
        let active = self.drawer_deck.active().clone();
        self.team.published.insert(active.clone());
        let canvas = self.team.canvases.entry(active).or_insert_with(|| {
            cx.new(|cx| {
                TeamCanvasView::for_session(self.ui.clone(), labels.clone(), cx)
            })
        });
        canvas.update(cx, |view, cx| {
            view.set_labels(labels, cx);
            let _ = view.sync_scene(scene, cx);
        });
    }

    pub(in crate::drawer) fn team_entry(
        &self,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        div()
            .debug_selector(|| "drawer-team-open".to_owned())
            .capture_any_mouse_down(|_, window, _| window.prevent_default())
            .child(Button::new("drawer-team", self.t("drawer.team")).on_click(
                cx.listener(|drawer, _, _, cx| {
                    let only =
                        drawer.task_board().and_then(|board| {
                            match board.tasks.as_slice() {
                                [task] if board.ungrouped.is_empty() => {
                                    Some(task.task_id.clone())
                                }
                                _ => None,
                            }
                        });
                    if let Some(id) = only {
                        drawer.focus_team_task(id, cx);
                    } else {
                        drawer.open_drawer_tab(DrawerTabId::Team, cx);
                    }
                }),
            ))
            .into_any_element()
    }

    fn task_outcomes(&self, cx: &Context<'_, Self>) -> Option<AnyElement> {
        let DrawerTabId::TeamTask(target) = self.drawer_deck.active() else {
            return None;
        };
        let board = self.task_board()?;
        let task = target.resolve(board)?;
        let feed = self.feed.read(cx);
        let mut items = Vec::new();
        for a in task.assignments.iter().filter(|a| target.includes(a)) {
            if let Some(answer) = &a.conclusion {
                items.push(
                    div()
                        .debug_selector(|| "team-public-answer".into())
                        .text_size(self.theme.body_size())
                        .text_color(self.theme.ink())
                        .child(answer.clone())
                        .into_any_element(),
                );
            }
            for id in &a.artifacts {
                let work = &a.member.work_id;
                if !feed.preview_artifact_available(id, work) {
                    continue;
                }
                let Some(title) = feed.artifact_title(id) else {
                    continue;
                };
                let id = id.clone();
                let key = TeamTarget::new(board, task, Some(a));
                let generation = self.team.revision;
                let index = items.len();
                items.push(
                    div()
                        .debug_selector(move || format!("team-result-{index}"))
                        .child(
                            Button::new(("team-result", items.len()), title)
                                .size(ControlSize::Small)
                                .on_click(cx.listener(
                                    move |drawer, _, _, cx| {
                                        if drawer.team.revision == generation {
                                            drawer.preview_task_result(
                                                key.clone(),
                                                id.clone(),
                                                cx,
                                            );
                                        }
                                    },
                                )),
                        )
                        .into_any_element(),
                );
            }
        }
        if items.is_empty() {
            return None;
        }
        let height = if items.len() == 1 { 82. } else { 128. };
        Some(
            flowy_ui::scroll_area("team-results", &self.theme)
                .a11y_label(self.t("a11y.scroll_deliverables_drawer"))
                .h(self.theme.space(height))
                .w_full()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(self.theme.space(4.))
                        .px(self.theme.space(8.))
                        .children(items),
                )
                .into_any_element(),
        )
    }

    fn preview_task_result(
        &self,
        key: Arc<TeamTarget>,
        id: String,
        cx: &Context<'_, Self>,
    ) {
        let Some(board) = self.task_board() else {
            return;
        };
        let Some(a) = key.resolve(board).and_then(|task| {
            task.assignments
                .iter()
                .find(|a| key.includes(a) && a.artifacts.contains(&id))
        }) else {
            return;
        };
        let Some(submission) = a.submission_id.clone() else {
            return;
        };
        let work = a.member.work_id.clone();
        let agent = self.agent.clone();
        let revision = self.team.revision;
        let active = self.drawer_deck.active().clone();
        let request = id.clone();
        let source = work.clone();
        cx.spawn(async move |weak, cx| {
            let valid = cx
                .background_executor()
                .spawn(async move {
                    task_file_available(&agent, &request, &source, &submission)
                })
                .await;
            let _ = weak.update(cx, |drawer, cx| {
                if drawer.team.revision != revision
                    || !drawer.drawer_open
                    || drawer.drawer_deck.active() != &active
                {
                    return;
                }
                let current = drawer
                    .task_board()
                    .and_then(|board| key.resolve(board))
                    .is_some_and(|task| {
                        task.assignments.iter().any(|a| {
                            key.includes(a) && a.artifacts.contains(&id)
                        })
                    });
                if valid
                    && current
                    && drawer
                        .feed
                        .read(cx)
                        .preview_artifact_available(&id, &work)
                {
                    cx.emit(super::DrawerEvent::PreviewTaskArtifact(id));
                } else {
                    cx.emit(super::DrawerEvent::Notice(Some(
                        "library.source.unavailable",
                    )));
                }
            });
        })
        .detach();
    }

    pub(in crate::drawer) fn team_view(
        &self,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let active = self.drawer_deck.active();
        let content = if self.team.epoch == self.agent.context_generation()
            && (self.team.board.is_none() || self.task_board().is_some())
            && self.team.published.contains(active)
            && let Some(canvas) = self.team.canvases.get(active)
        {
            canvas.clone().into_any_element()
        } else {
            div()
                .debug_selector(|| "drawer-team-empty".to_owned())
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .p(self.theme.space(16.))
                .text_color(self.theme.muted())
                .text_size(self.theme.body_size())
                .child(if self.team.pending.is_some() {
                    "…".to_owned()
                } else {
                    self.t("drawer.team_empty")
                })
                .into_any_element()
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .capture_any_mouse_down(|_, window, _| window.prevent_default())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(self.theme.space(8.))
                    .p(self.theme.space(8.))
                    .child(
                        div()
                            .debug_selector(|| "drawer-team-back".to_owned())
                            .child(
                                Button::new(
                                    "team-back",
                                    format!("‹ {}", self.t("drawer.tab_hub")),
                                )
                                .ghost()
                                .size(ControlSize::Small)
                                .on_click(
                                    cx.listener(|drawer, _, _, cx| {
                                        drawer.close_drawer_tab(
                                            &drawer
                                                .drawer_deck
                                                .active()
                                                .clone(),
                                            cx,
                                        );
                                    }),
                                ),
                            ),
                    )
                    .flex_wrap()
                    .child(
                        Button::new(
                            "drawer-team-steps",
                            self.t("drawer.tab_steps"),
                        )
                        .size(ControlSize::Small)
                        .ghost()
                        .on_click(cx.listener(
                            |drawer, _, _, cx| {
                                drawer.open_drawer_tab(DrawerTabId::Steps, cx);
                            },
                        )),
                    )
                    .child(
                        Button::new(
                            "drawer-team-diagnostics",
                            if self.feed.read(cx).has_trace_attention() {
                                self.t("drawer.trace_attention_label")
                            } else {
                                self.t("drawer.tab_diagnostics")
                            },
                        )
                        .size(ControlSize::Small)
                        .ghost()
                        .on_click(cx.listener(
                            |drawer, _, _, cx| {
                                drawer.open_drawer_tab(
                                    DrawerTabId::Diagnostics,
                                    cx,
                                );
                            },
                        )),
                    ),
            )
            .children(self.task_outcomes(cx))
            .child(div().flex_1().min_h_0().overflow_hidden().child(content))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn team_live_member_number_survives_reverse_update_order() {
        let mut team = LiveTeam::default();
        let a = WorkKey::new("root", "private-a");
        let b = WorkKey::new("root", "private-b");
        assert_eq!(team.member_title(&a), "Work Agent 1");
        assert_eq!(team.member_title(&b), "Work Agent 2");
        assert_eq!(team.member_title(&b), "Work Agent 2");
        assert_eq!(team.member_title(&a), "Work Agent 1");
        team.close();
        assert_eq!(team.member_title(&b), "Work Agent 1");
    }
}
