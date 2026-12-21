//! Read-only projection of the active Router's scoped members. No task binding.
use std::collections::HashMap;
use std::path::PathBuf;

use flowy_agent::{
    ChildWorkState, ChildWorkSummary, SessionOrigin, TurnScope,
    turn_context_scope_key,
};
use flowy_board::team::{
    TeamCanvasLabels, TeamCanvasScene, TeamCanvasView, TeamMemberNode,
    TeamTaskSummary, TeamVisibilityScope, WorkKey, is_executing_state,
};
use flowy_i18n::Locale;
use flowy_ui::{Button, Clickable as _, ControlSize};
use gpui::{AnyElement, Context, Entity, Task, div, prelude::*};

use super::WorkbenchDrawer;

#[derive(Default)]
pub(in crate::drawer) struct LiveTeam {
    pub(in crate::drawer) open: bool,
    root: Option<String>,
    epoch: u64,
    // The shell selects ordinary folders without a project ID. A submit
    // clears the draft, but the binding lasts until the next selection.
    folder: Option<(u64, PathBuf)>,
    revision: u64,
    pending: Option<Task<()>>,
    canvas: Option<Entity<TeamCanvasView>>,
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
        self.canvas = None;
    }

    pub(super) fn close(&mut self) {
        self.open = false;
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

impl WorkbenchDrawer {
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
        self.team.folder = binding;
        if self.team.open {
            self.team.invalidate();
            self.sync_team_root(self.team.root.clone(), cx);
        }
    }

    pub(crate) fn sync_team_root(
        &mut self,
        root: Option<String>,
        cx: &mut Context<'_, Self>,
    ) {
        let epoch = self.agent.context_generation();
        if self.team.root != root || self.team.epoch != epoch {
            self.team.invalidate();
        }
        self.team.root = root;
        self.team.epoch = epoch;
        if self.team.open {
            self.refresh_team(cx);
            cx.notify();
        }
    }

    pub(crate) fn reconcile_team_context(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if self.team.open && self.team.epoch != self.agent.context_generation()
        {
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
            self.team.epoch = epoch;
            self.team.numbers.clear();
            self.team.canvas = None;
        }
        let (Some(root), Some(input)) =
            (self.team.root.clone(), self.synced_read_context.as_ref())
        else {
            self.team.canvas = None;
            return;
        };
        if input.active_session_id.as_ref() != Some(&root)
            || input.child_works.is_empty()
        {
            self.team.canvas = None;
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
                    let visible = visible_members(&works, &root, &local_space);
                    let visibility = TeamVisibilityScope {
                        local_space,
                        root_id: root,
                        access_epoch: epoch,
                    };
                    Some((visibility, works, visible))
                })
                .await;
            let _ = this.update(cx, |drawer, cx| {
                if !drawer.team.open || drawer.team.revision != revision {
                    return;
                }
                drawer.team.pending = None;
                if epoch != drawer.agent.context_generation() {
                    drawer.reconcile_team_context(cx);
                    return;
                }
                if let Some((scope, works, visible)) =
                    result.filter(|(_, _, indices)| !indices.is_empty())
                {
                    let members = visible
                        .into_iter()
                        .map(|index| drawer.team_member(&works[index]))
                        .collect();
                    drawer.show_team(scope, members, cx);
                } else {
                    drawer.team.canvas = None;
                }
                cx.notify();
            });
        }));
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
            view_key: "session-members".into(),
            root_label: "Main Agent".into(),
            root_status: format!(
                "{} {} / {}",
                labels.state_active,
                running,
                members.len()
            ),
            task: TeamTaskSummary::default(),
            members,
            hidden: false,
        };
        let canvas = self.team.canvas.get_or_insert_with(|| {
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
                    drawer.team.open = true;
                    drawer.refresh_team(cx);
                    cx.notify();
                }),
            ))
            .into_any_element()
    }

    pub(in crate::drawer) fn team_view(
        &self,
        cx: &Context<'_, Self>,
    ) -> AnyElement {
        let content = if let Some(canvas) = &self.team.canvas {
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
                                        drawer.team.close();
                                        cx.notify();
                                    }),
                                ),
                            ),
                    )
                    .child(self.t("drawer.team")),
            )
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
