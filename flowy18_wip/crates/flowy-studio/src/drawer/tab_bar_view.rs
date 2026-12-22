//! Content tabs and the workbench tab strip.

use flowy_studio_ports::task_projection::{TaskAssignment, TaskBoard, TaskRow};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use flowy_ui as theme;
use flowy_ui::prelude::*;
use gpui::{
    AnyElement, Context, ElementId, IntoElement, SharedString, Window, div,
    prelude::*, px,
};

use crate::drawer::InspectedWork;
use crate::drawer::workbench::WorkbenchDrawer;
/// Maximum width when the drawer is toggled into expanded mode on wide windows.
pub const DRAWER_EXPANDED_MAX_W: f32 = 840.0;

/// A plan and a concrete assignment are separate destinations, even if
/// the same worker is dispatched twice. A retry must not inherit its predecessor.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct AssignmentKey {
    assignment_id: String,
    receipt_id: String,
    work_id: String,
    attempt_id: Option<String>,
    submission_id: Option<String>,
    origin_message_id: Option<String>,
    contract_revision: Option<u32>,
}

impl From<&TaskAssignment> for AssignmentKey {
    fn from(a: &TaskAssignment) -> Self {
        Self {
            assignment_id: a.assignment_id.clone(),
            receipt_id: a.receipt_id.clone(),
            work_id: a.member.work_id.clone(),
            attempt_id: a.attempt_id.clone(),
            submission_id: a.submission_id.clone(),
            origin_message_id: a.origin_message_id.clone(),
            contract_revision: a.contract_revision,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TeamTarget {
    root: String,
    scope: String,
    epoch: u64,
    pub(super) task_id: String,
    goal_rev: u64,
    assignment: Option<AssignmentKey>,
}

impl TeamTarget {
    pub(crate) fn new(
        board: &TaskBoard,
        task: &TaskRow,
        assignment: Option<&TaskAssignment>,
    ) -> Arc<Self> {
        Arc::new(Self {
            root: board.root_session_id.clone(),
            scope: board.scope_key.clone(),
            epoch: board.access_epoch,
            task_id: task.task_id.clone(),
            goal_rev: task.goal_rev,
            assignment: assignment.map(AssignmentKey::from),
        })
    }

    pub(super) fn includes(&self, assignment: &TaskAssignment) -> bool {
        self.assignment
            .as_ref()
            .is_none_or(|key| *key == AssignmentKey::from(assignment))
    }

    pub(crate) fn resolve<'a>(
        &self,
        board: &'a TaskBoard,
    ) -> Option<&'a TaskRow> {
        if self.root != board.root_session_id
            || self.scope != board.scope_key
            || self.epoch != board.access_epoch
        {
            return None;
        }
        board.tasks.iter().find(|task| {
            task.task_id == self.task_id
                && task.goal_rev == self.goal_rev
                && (self.assignment.is_none()
                    || task.assignments.iter().any(|a| self.includes(a)))
        })
    }
}

/// Identity of a tab hosted inside the right-hand workbench drawer.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum DrawerTabId {
    Blank,
    Team,
    TeamTask(Arc<TeamTarget>),
    Deliverables,
    Steps,
    Diagnostics,
    FilePreview(PathBuf),
    WorkInspector(String),
}

impl DrawerTabId {
    pub(super) const fn is_team(&self) -> bool {
        matches!(self, Self::Team | Self::TeamTask(_))
    }
}

/// Sources are stable keys. Resolve one hop only, even after A → B → A.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DrawerTabDeck {
    tabs: Vec<DrawerTabId>,
    active_ix: usize,
    sources: HashMap<DrawerTabId, DrawerTabId>,
    recent: Vec<DrawerTabId>,
}

impl Default for DrawerTabDeck {
    fn default() -> Self {
        Self::new()
    }
}

impl DrawerTabDeck {
    #[must_use]
    pub fn new() -> Self {
        Self {
            tabs: vec![DrawerTabId::Blank],
            active_ix: 0,
            sources: HashMap::new(),
            recent: Vec::new(),
        }
    }

    fn index(&self, id: &DrawerTabId) -> Option<usize> {
        self.tabs.iter().position(|tab| tab == id)
    }

    fn activate(&mut self, ix: usize) {
        self.active_ix = ix;
        let active = self.active().clone();
        self.recent.retain(|key| key != &active);
        self.recent.push(active);
    }

    fn forget(&mut self, id: &DrawerTabId) {
        self.sources.retain(|key, value| key != id && value != id);
        self.recent.retain(|key| key != id);
    }

    pub fn open_or_focus(&mut self, id: DrawerTabId) {
        if self.active() == &id {
            return;
        }
        let source = if self.active() == &DrawerTabId::Blank {
            let source = self.sources.get(&DrawerTabId::Blank).cloned();
            self.tabs.remove(self.active_ix);
            self.forget(&DrawerTabId::Blank);
            source
        } else {
            Some(self.active().clone())
        };
        if let Some(source) = source.filter(|source| source != &id) {
            self.sources.insert(id.clone(), source);
        }
        let ix = self.index(&id).unwrap_or_else(|| {
            self.tabs.push(id);
            self.tabs.len() - 1
        });
        self.activate(ix);
    }

    pub fn close(&mut self, id: &DrawerTabId) -> bool {
        let Some(pos) = self.index(id) else {
            return false;
        };
        let source = self.sources.get(id).cloned();
        self.tabs.remove(pos);
        self.forget(id);
        if self.tabs.is_empty() {
            *self = Self::new();
        } else if self.active_ix == pos {
            let next = source
                .as_ref()
                .and_then(|key| self.index(key))
                .or_else(|| self.recent.last().and_then(|key| self.index(key)))
                .unwrap_or_else(|| pos.saturating_sub(1));
            self.activate(next);
        } else if self.active_ix > pos {
            self.active_ix -= 1;
        }
        true
    }

    pub fn set_active(&mut self, id: &DrawerTabId) -> bool {
        let Some(pos) = self.index(id) else {
            return false;
        };
        self.activate(pos);
        true
    }

    #[must_use]
    pub fn active(&self) -> &DrawerTabId {
        self.tabs.get(self.active_ix).unwrap_or(&DrawerTabId::Blank)
    }

    #[must_use]
    pub const fn active_index(&self) -> usize {
        self.active_ix
    }

    #[must_use]
    pub fn tabs(&self) -> &[DrawerTabId] {
        &self.tabs
    }

    #[cfg(test)]
    #[must_use]
    pub fn contains(&self, id: &DrawerTabId) -> bool {
        self.tabs.iter().any(|tab| tab == id)
    }

    pub fn on_session_changed(&mut self) {
        *self = Self::new();
    }
}

fn stable_path_hash(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

fn truncate_tab_label(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    let head: String =
        trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{head}\u{2026}")
}

impl WorkbenchDrawer {
    pub fn drawer_tab_label(&self, tab: &DrawerTabId) -> String {
        match tab {
            DrawerTabId::Blank => self.t("drawer.new_tab"),
            DrawerTabId::Team => self.t("drawer.team"),
            DrawerTabId::TeamTask(key) => self
                .task_board()
                .and_then(|board| key.resolve(board))
                .map_or_else(
                    || self.t("drawer.team"),
                    |task| {
                        let title = task
                            .title
                            .clone()
                            .unwrap_or_else(|| self.t("chat.bg_task_fallback"));
                        if key.assignment.is_some()
                            && let Some(i) = task
                                .assignments
                                .iter()
                                .position(|a| key.includes(a))
                        {
                            return format!(
                                "{} · {}",
                                truncate_tab_label(&title, 20),
                                i + 1
                            );
                        }
                        truncate_tab_label(&title, 24)
                    },
                ),
            DrawerTabId::Deliverables => self.t("drawer.section_deliverables"),
            DrawerTabId::Steps => self.t("drawer.tab_steps"),
            DrawerTabId::Diagnostics => self.t("drawer.tab_diagnostics"),
            DrawerTabId::FilePreview(path) => {
                let raw = path.to_string_lossy();
                let name = crate::ports::basename(raw.as_ref());
                if name.trim().is_empty() {
                    self.t("drawer.tab_hub")
                } else {
                    name
                }
            }
            DrawerTabId::WorkInspector(work_id) => {
                match self.inspected_work_cache.get(work_id) {
                    Some(InspectedWork::Session { title, .. })
                        if !title.trim().is_empty() =>
                    {
                        truncate_tab_label(title, 24)
                    }
                    Some(InspectedWork::Receipt(receipt))
                        if !receipt.text.trim().is_empty() =>
                    {
                        truncate_tab_label(&receipt.text, 24)
                    }
                    _ => self.t("drawer.tab_steps"),
                }
            }
        }
    }

    pub fn drawer_tab_element_id(tab: &DrawerTabId) -> ElementId {
        match tab {
            DrawerTabId::Blank => "drawer-tab-blank".into(),
            DrawerTabId::Team => "drawer-tab-team".into(),
            DrawerTabId::TeamTask(key) => {
                use std::hash::{Hash, Hasher};
                let mut hash = std::hash::DefaultHasher::new();
                key.hash(&mut hash);
                SharedString::from(format!(
                    "drawer-tab-task-{:016x}",
                    hash.finish()
                ))
                .into()
            }
            DrawerTabId::Deliverables => "drawer-tab-deliverables".into(),
            DrawerTabId::Steps => "drawer-tab-steps".into(),
            DrawerTabId::Diagnostics => "drawer-tab-diagnostics".into(),
            DrawerTabId::FilePreview(path) => SharedString::from(format!(
                "drawer-tab-file-{:016x}",
                stable_path_hash(&path.to_string_lossy())
            ))
            .into(),
            DrawerTabId::WorkInspector(work_id) => SharedString::from(format!(
                "drawer-tab-work-{:016x}",
                stable_path_hash(work_id)
            ))
            .into(),
        }
    }

    /// Co-planar 44px drawer top bar composed strictly from `flowy-ui::TopBar`,
    /// `TopBarTabStrip`, and `TopBarTab`. Keeps trailing actions minimal
    /// (expand/restore + collapse) with zero duplicate Progress Board jump buttons.
    pub fn drawer_top_bar(
        &self,
        _drawer_w: f32,
        deliverable_badge_count: usize,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let active_tab = self.drawer_deck.active();
        let close_label = self.t("ui.close");
        let rtl = self.i18n.locale().is_rtl();

        let tabs: Vec<theme::TopBarTab> = self
            .drawer_deck
            .tabs()
            .iter()
            .map(|tab_id| {
                let active = active_tab == tab_id;
                let label = self.drawer_tab_label(tab_id);
                let icon = match tab_id {
                    DrawerTabId::Blank => theme::icons::plus(),
                    DrawerTabId::Team | DrawerTabId::TeamTask(_) => {
                        theme::icons::workflow()
                    }
                    DrawerTabId::Deliverables => theme::icons::folder(),
                    DrawerTabId::Steps => theme::icons::list_check(),
                    DrawerTabId::Diagnostics => {
                        theme::icons::sliders_horizontal()
                    }
                    DrawerTabId::FilePreview(_) => theme::icons::file_text(),
                    DrawerTabId::WorkInspector(_) => theme::icons::workflow(),
                };
                let select_id = tab_id.clone();
                let mut tab = theme::TopBarTab::new(
                    Self::drawer_tab_element_id(tab_id),
                    label,
                )
                .icon(icon)
                .active(active)
                .on_select(cx.listener(
                    move |drawer, _, _, cx| {
                        cx.emit(crate::drawer::DrawerEvent::CloseAllPopovers);
                        drawer.select_drawer_tab(&select_id, cx);
                    },
                ));
                if matches!(tab_id, DrawerTabId::Deliverables)
                    && deliverable_badge_count > 0
                {
                    tab = tab.badge(deliverable_badge_count.to_string());
                }
                let close_id = tab_id.clone();
                tab = tab.on_close(
                    close_label.clone(),
                    cx.listener(move |drawer, _, _, cx| {
                        cx.emit(crate::drawer::DrawerEvent::CloseAllPopovers);
                        drawer.close_drawer_tab(&close_id, cx);
                    }),
                );
                tab
            })
            .collect();

        let strip = theme::TopBarTabStrip::new(
            "drawer-tab-strip",
            self.t("drawer.tab_hub"),
        )
        .scroll_a11y_label(self.t("a11y.scroll_deliverables_drawer"))
        .track_scroll(&self.drawer_tab_scroll)
        .tabs(tabs)
        .on_add(
            "drawer-add-tab",
            self.t("drawer.new_tab"),
            cx.listener(|drawer, _, _, cx| {
                cx.emit(crate::drawer::DrawerEvent::CloseAllPopovers);
                drawer.open_drawer_tab(DrawerTabId::Blank, cx);
            }),
        )
        .on_add_anchor("drawer-add-tab-trigger", &self.ui);

        let extent = theme::top_bar_control_height(&self.theme);
        let expand_label = if self.drawer_expanded {
            self.t("titlebar.restore")
        } else {
            self.t("titlebar.maximize")
        };
        let expand_icon = if self.drawer_expanded {
            theme::icons::copy().size(px(14.))
        } else {
            theme::icons::maximize().size(px(14.))
        };
        let expand_trigger = theme::IconButton::new(
            "drawer-expand-toggle",
            expand_label.clone(),
            expand_icon,
        )
        .variant(if self.drawer_expanded {
            theme::ControlVariant::Secondary
        } else {
            theme::ControlVariant::Ghost
        })
        .extent(extent)
        .on_click(cx.listener(|drawer, _, _, cx| {
            drawer.toggle_drawer_expanded(cx);
        }))
        .tooltip(
            "drawer-expand-toggle-tip",
            expand_label,
            &self.ui,
            rtl,
        );

        let collapse_label =
            self.tf("dock.collapse", &[("name", &self.t("drawer.tab_hub"))]);
        let collapse_btn = theme::interactive(
            "deliverables",
            collapse_label.clone(),
            &self.theme,
        )
        .size(extent)
        .rounded(self.theme.radius_control())
        .border_1()
        .border_color(self.theme.hairline())
        .bg(self.theme.tab_selected_bg())
        .text_color(self.theme.ink())
        .flex()
        .items_center()
        .justify_center()
        .cursor_pointer()
        .hover(|style| style.bg(self.theme.dock_hover()))
        .child(theme::icons::panel_right().size(px(15.)))
        .on_click(cx.listener(|drawer, _, _, cx| {
            drawer.close_drawer(cx);
        }));
        let collapse_trigger = theme::tooltip_trigger(
            "deliverables-collapse-tip",
            collapse_btn,
            collapse_label,
            &self.ui,
            window,
            cx,
            rtl,
        );

        let trailing = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(4.))
            .occlude()
            .child(expand_trigger)
            .child(collapse_trigger);

        let bar = theme::TopBar::new("drawer-top-bar")
            .surface(theme::TopBarSurface::Card)
            .leading(strip)
            .trailing(trailing)
            .debug_selector("drawer-top-bar");
        #[cfg(target_os = "macos")]
        let bar = bar.draggable(true);
        bar.into_any_element()
    }
}
