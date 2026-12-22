//! Pure projection, height-tier sizing, deduplication, and bounded paging for
//! the floating A2 task drawer.
//!
//! All projection functions read exclusively from [`StudioReadSnapshot`] or a
//! caller-supplied [`ChildWorkSummary`] iterator with zero `AgentHandle` lock
//! scans.

use crate::drawer::tab_bar_view::TeamTarget;
use std::cell::RefCell;
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

use flowy_agent::{ChildWorkState, ChildWorkSummary, SessionRole};
use flowy_i18n::{I18n, Locale};
use flowy_studio_ports::task_projection::{TaskBoard, TaskRow};
use gpui::{App, Window};

use super::snapshot::clean_public_task_title;
use super::{
    work_row_badge_key, work_row_progress_subtitle, work_state_badge_key,
};
use crate::board_projection::StudioReadSnapshot;

/// Preferred logical width of the floating task drawer in logical pixels.
pub const TASK_DRAWER_WIDTH_PX: f32 = 304.0;
/// Minimum logical width when clamping the drawer inside narrow viewports.
pub const TASK_DRAWER_MIN_WIDTH_PX: f32 = 220.0;
/// Horizontal viewport clearance reserved around the floating task drawer.
pub const TASK_DRAWER_VIEWPORT_MARGIN_PX: f32 = 32.0;
/// Default bounded slice rendered in expanded "All tasks" mode so 10k-row
/// workspaces never mount 10k GPUI elements simultaneously.
pub const TASK_DRAWER_DEFAULT_PAGE_SIZE: usize = 50;

/// Discrete collapsed-height tier for the floating task drawer, decoupled from
/// the legacy `720` / `860` drawer height thresholds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TaskDrawerHeightTier {
    /// `H < 740` (or non-finite / unmeasured): `4` rows.
    Compact,
    /// `740 <= H < 880`: `5` rows.
    Medium,
    /// `H >= 880`: `6` rows.
    Tall,
}

impl TaskDrawerHeightTier {
    #[must_use]
    pub const fn from_viewport_height(viewport_height_px: f32) -> Self {
        if !viewport_height_px.is_finite() || viewport_height_px < 740.0 {
            Self::Compact
        } else if viewport_height_px < 880.0 {
            Self::Medium
        } else {
            Self::Tall
        }
    }

    #[must_use]
    pub const fn visible_limit(self) -> usize {
        match self {
            Self::Compact => 4,
            Self::Medium => 5,
            Self::Tall => 6,
        }
    }

    const fn representative_height_px(self) -> f32 {
        match self {
            Self::Compact => 700.0,
            Self::Medium => 800.0,
            Self::Tall => 900.0,
        }
    }
}

/// Returns the collapsed row cap `k` for the floating task drawer.
///
/// Decoupled from the legacy 720/860 drawer height thresholds:
/// - `H < 740` (or non-finite / unmeasured): `4`
/// - `740 <= H < 880`: `5`
/// - `H >= 880`: `6`
#[must_use]
pub const fn task_drawer_visible_limit(viewport_height_px: f32) -> usize {
    TaskDrawerHeightTier::from_viewport_height(viewport_height_px)
        .visible_limit()
}

/// Clamps the floating task drawer width (`304px` preferred) to fit inside the
/// measured viewport width without calling `window.viewport_size()`.
#[must_use]
pub const fn task_drawer_clamped_width(viewport_width_px: f32) -> f32 {
    if !viewport_width_px.is_finite() || viewport_width_px <= 0.0 {
        return TASK_DRAWER_WIDTH_PX;
    }
    let available = viewport_width_px - TASK_DRAWER_VIEWPORT_MARGIN_PX;
    let min_w = if viewport_width_px < TASK_DRAWER_MIN_WIDTH_PX {
        viewport_width_px
    } else {
        TASK_DRAWER_MIN_WIDTH_PX
    };
    available.clamp(min_w, TASK_DRAWER_WIDTH_PX)
}

/// Stable FNV-1a 64-bit hash used to key floating task drawer rows by `work_id`
/// instead of list index so live reorders never misbind clicks.
#[must_use]
pub(super) fn stable_work_id_hash(work_id: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in work_id.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// Visual section grouping inside the floating task drawer (ordered top-down).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum TaskDrawerGroup {
    Waiting,
    Running,
    Queued,
    Recent,
}

impl TaskDrawerGroup {
    pub(super) const ALL: [Self; 4] =
        [Self::Waiting, Self::Running, Self::Queued, Self::Recent];
}

/// One deduplicated, display-ready task row in the floating task drawer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskDrawerRow {
    pub task: Option<Arc<TeamTarget>>,
    pub work_id: String,
    pub root_session_id: String,
    pub title: String,
    pub subtitle: Option<String>,
    pub state: ChildWorkState,
    pub group: TaskDrawerGroup,
    pub badge_key: &'static str,
    /// `true` strictly for `Running` / `Verifying`, independent of selection.
    pub is_spinning: bool,
    /// `true` when this row matches the currently open main-stage `work_id`.
    pub is_selected: bool,
    /// Substantive last-update timestamp (never overwritten by heartbeats).
    pub updated_at: u64,
}

/// Aggregate counts computed over deduplicated rows **before** truncation to `k`.
///
/// A work that is simultaneously running and awaiting approval is promoted into
/// `waiting_count` and counted **once** across `waiting_count`, `running_count`,
/// and `active_total`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TaskDrawerCounts {
    pub running_count: usize,
    pub waiting_count: usize,
    pub active_total: usize,
    pub total_count: usize,
    pub overflow_active: usize,
}

/// Complete sorted projection for the floating task drawer (`Arc`-backed so
/// cache hits return in `O(1)` without cloning 10k rows per frame).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskDrawerProjection {
    pub visible_limit: usize,
    pub counts: TaskDrawerCounts,
    pub rows: Arc<[TaskDrawerRow]>,
}

/// Bounded viewport slice returned by [`TaskDrawerProjection::window`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TaskDrawerWindow<'a> {
    pub rows: &'a [TaskDrawerRow],
    pub has_more: bool,
    pub remaining: usize,
}

impl TaskDrawerProjection {
    /// Returns the bounded slice to mount for the current `show_all` and
    /// `page_limit` state. Collapsed mode truncates strictly to `visible_limit`;
    /// expanded mode caps at `page_limit` (defaulting to
    /// [`TASK_DRAWER_DEFAULT_PAGE_SIZE`] when `0`).
    #[must_use]
    pub fn window(
        &self,
        show_all: bool,
        page_limit: usize,
    ) -> TaskDrawerWindow<'_> {
        let total = self.rows.len();
        let limit = if show_all {
            let requested = if page_limit == 0 {
                TASK_DRAWER_DEFAULT_PAGE_SIZE
            } else {
                page_limit
            };
            requested.min(total)
        } else {
            self.visible_limit.min(total)
        };
        let remaining = total.saturating_sub(limit);
        TaskDrawerWindow {
            rows: &self.rows[..limit],
            has_more: remaining > 0,
            remaining,
        }
    }
}

/// Localized copy injected into [`super::TaskDrawerView`] so brand-new A2
/// strings can be supplied by the host without hardcoding copy or referencing
/// unlanded `flowy-i18n` keys.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskDrawerLabels {
    pub title: String,
    pub all_title: String,
    pub group_waiting: String,
    pub group_running: String,
    pub group_queued: String,
    pub group_recent: String,
    /// Template containing `{count}` for the footer expand row.
    pub all_tasks_template: String,
    pub back_to_recent: String,
    /// Template containing `{count}` shown when collapsed with `overflow_active > 0`.
    pub overflow_active_template: String,
    /// Template containing `{count}` shown on the pagination button in "All tasks" mode.
    pub load_more_template: String,
    pub close_a11y: String,
    pub action_confirm: String,
    pub state_verifying: String,
    pub empty: String,
    pub scroll_a11y: String,
}

fn format_count_template(template: &str, count: usize) -> String {
    use std::fmt::Write as _;

    let mut remaining = template;
    let mut out = String::with_capacity(template.len());
    while let Some((before, after)) = remaining.split_once('{') {
        out.push_str(before);
        if let Some(rest) = after.strip_prefix("count}") {
            let _ = write!(out, "{count}");
            remaining = rest;
        } else {
            out.push('{');
            remaining = after;
        }
    }
    out.push_str(remaining);
    out
}

impl TaskDrawerLabels {
    /// Populates fallback labels using strictly existing `flowy-i18n` keys.
    #[must_use]
    pub fn from_i18n(i18n: &I18n) -> Self {
        let count_var = &[("count", "{count}")];
        Self {
            title: i18n.t("task_drawer.title"),
            all_title: i18n.t("task_drawer.all_title"),
            group_waiting: i18n.t("task_drawer.group_waiting"),
            group_running: i18n.t("task_drawer.group_running"),
            group_queued: i18n.t("task_drawer.group_queued"),
            group_recent: i18n.t("task_drawer.group_recent"),
            all_tasks_template: i18n
                .tf("task_drawer.all_tasks_count", count_var),
            back_to_recent: i18n.t("task_drawer.back_to_recent"),
            overflow_active_template: i18n
                .tf("task_drawer.overflow_active", count_var),
            load_more_template: i18n.tf("task_drawer.load_more", count_var),
            close_a11y: i18n.t("task_drawer.close_a11y"),
            action_confirm: i18n.t("task_drawer.action_confirm"),
            state_verifying: i18n.t("task_drawer.state_verifying"),
            empty: i18n.t("task_drawer.empty"),
            scroll_a11y: i18n.t("a11y.scroll_task_drawer"),
        }
    }

    #[must_use]
    pub(super) const fn group_label(&self, group: TaskDrawerGroup) -> &str {
        match group {
            TaskDrawerGroup::Waiting => self.group_waiting.as_str(),
            TaskDrawerGroup::Running => self.group_running.as_str(),
            TaskDrawerGroup::Queued => self.group_queued.as_str(),
            TaskDrawerGroup::Recent => self.group_recent.as_str(),
        }
    }

    #[must_use]
    pub(super) fn format_all_tasks(&self, count: usize) -> String {
        format_count_template(&self.all_tasks_template, count)
    }

    #[must_use]
    pub(super) fn format_overflow_active(&self, count: usize) -> String {
        format_count_template(&self.overflow_active_template, count)
    }

    #[must_use]
    pub(super) fn format_load_more(&self, count: usize) -> String {
        format_count_template(&self.load_more_template, count)
    }
}

/// Action emitted when the user interacts with [`super::TaskDrawerView`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TaskDrawerAction {
    OpenTask(Arc<TeamTarget>),
    OpenWorkDetail {
        root_session_id: String,
        work_id: String,
        title: String,
    },
    ToggleShowAll,
    LoadMore,
    Close,
}

/// Main-thread GPUI callback with window + app context.
pub type UiWindowCallback = Rc<dyn Fn(&mut Window, &mut App) + 'static>;

/// Main-thread GPUI callback invoked when closing the floating task drawer.
pub type TaskDrawerCloseCallback =
    Rc<dyn Fn(bool, &mut Window, &mut App) + 'static>;

/// Callback invoked for actions emitted by [`super::TaskDrawerView`].
pub type TaskDrawerActionHandler =
    Rc<dyn Fn(TaskDrawerAction, &mut Window, &mut App) + 'static>;

const fn is_non_waiting_active(state: ChildWorkState) -> bool {
    matches!(
        state,
        ChildWorkState::Running
            | ChildWorkState::Verifying
            | ChildWorkState::Retrying
            | ChildWorkState::Stopping
            | ChildWorkState::Queued
    )
}

const fn is_spinning_state(state: ChildWorkState) -> bool {
    matches!(state, ChildWorkState::Running | ChildWorkState::Verifying)
}

const fn effective_state(work: &ChildWorkSummary) -> ChildWorkState {
    if !work.pending_cards.is_empty() && is_non_waiting_active(work.state) {
        ChildWorkState::AwaitingApproval
    } else {
        work.state
    }
}

const fn task_drawer_state_rank(state: ChildWorkState) -> u8 {
    match state {
        ChildWorkState::AwaitingApproval => 0,
        ChildWorkState::NeedsVerification
        | ChildWorkState::Failed
        | ChildWorkState::Partial => 1,
        ChildWorkState::Running | ChildWorkState::Verifying => 2,
        ChildWorkState::Retrying => 3,
        ChildWorkState::Stopping => 4,
        ChildWorkState::Queued => 5,
        ChildWorkState::Delivered
        | ChildWorkState::Completed
        | ChildWorkState::Stopped
        | ChildWorkState::Idle => 6,
    }
}

const fn task_drawer_group(state: ChildWorkState) -> TaskDrawerGroup {
    match state {
        ChildWorkState::AwaitingApproval
        | ChildWorkState::NeedsVerification
        | ChildWorkState::Failed
        | ChildWorkState::Partial => TaskDrawerGroup::Waiting,
        ChildWorkState::Running | ChildWorkState::Verifying => {
            TaskDrawerGroup::Running
        }
        ChildWorkState::Retrying
        | ChildWorkState::Stopping
        | ChildWorkState::Queued => TaskDrawerGroup::Queued,
        ChildWorkState::Delivered
        | ChildWorkState::Completed
        | ChildWorkState::Stopped
        | ChildWorkState::Idle => TaskDrawerGroup::Recent,
    }
}

fn resolved_badge_key(
    primary: &ChildWorkSummary,
    state: ChildWorkState,
    verified_passed: bool,
) -> &'static str {
    if primary.state == state && primary.verified_passed == verified_passed {
        return work_row_badge_key(primary);
    }
    if verified_passed
        && matches!(
            state,
            ChildWorkState::Delivered | ChildWorkState::Completed
        )
    {
        "verify.card.passed"
    } else {
        work_state_badge_key(state)
    }
}

struct MergedWork<'a> {
    primary: &'a ChildWorkSummary,
    title_raw: &'a str,
    state: ChildWorkState,
    has_pending_card: bool,
    verified_passed: bool,
    updated_at: u64,
}

fn dedup_works_with_capacity<'a>(
    works: impl IntoIterator<Item = &'a ChildWorkSummary>,
    capacity_hint: usize,
    is_visible: impl Fn(&ChildWorkSummary) -> bool,
) -> Vec<MergedWork<'a>> {
    let iter = works.into_iter();
    let (lower, _) = iter.size_hint();
    let initial_cap = capacity_hint.max(lower);
    let mut index_by_id: HashMap<&'a str, usize> =
        HashMap::with_capacity(initial_cap);
    let mut merged: Vec<MergedWork<'a>> = Vec::with_capacity(initial_cap);

    for work in iter {
        if work.work_id.trim().is_empty()
            || work.root_session_id.trim().is_empty()
            || !is_visible(work)
        {
            continue;
        }
        let incoming_state = effective_state(work);
        let incoming_has_card = !work.pending_cards.is_empty();
        if let Some(&slot) = index_by_id.get(work.work_id.as_str()) {
            let entry = &mut merged[slot];
            let incoming_rank = task_drawer_state_rank(incoming_state);
            let current_rank = task_drawer_state_rank(entry.state);
            if incoming_rank < current_rank
                || (incoming_rank == current_rank
                    && work.updated_at > entry.primary.updated_at)
            {
                entry.primary = work;
                entry.state = incoming_state;
                if !work.title.trim().is_empty() {
                    entry.title_raw = work.title.as_str();
                }
            } else if entry.title_raw.trim().is_empty()
                && !work.title.trim().is_empty()
            {
                entry.title_raw = work.title.as_str();
            }
            entry.has_pending_card |= incoming_has_card;
            if entry.has_pending_card && is_non_waiting_active(entry.state) {
                entry.state = ChildWorkState::AwaitingApproval;
            }
            entry.verified_passed |= work.verified_passed;
            entry.updated_at = entry.updated_at.max(work.updated_at);
        } else {
            let slot = merged.len();
            index_by_id.insert(work.work_id.as_str(), slot);
            merged.push(MergedWork {
                primary: work,
                title_raw: work.title.as_str(),
                state: incoming_state,
                has_pending_card: incoming_has_card,
                verified_passed: work.verified_passed,
                updated_at: work.updated_at,
            });
        }
    }

    merged
}

fn summarize_counts(
    states: impl Iterator<Item = ChildWorkState>,
    visible_limit: usize,
) -> TaskDrawerCounts {
    let mut running_count = 0_usize;
    let mut waiting_count = 0_usize;
    let mut active_total = 0_usize;

    let mut total_count = 0;
    for state in states {
        total_count += 1;
        match task_drawer_group(state) {
            TaskDrawerGroup::Waiting => {
                waiting_count += 1;
                active_total += 1;
            }
            TaskDrawerGroup::Running => {
                running_count += 1;
                active_total += 1;
            }
            TaskDrawerGroup::Queued => {
                active_total += 1;
            }
            TaskDrawerGroup::Recent => {}
        }
    }

    TaskDrawerCounts {
        running_count,
        waiting_count,
        active_total,
        total_count,
        overflow_active: active_total.saturating_sub(visible_limit),
    }
}

fn visible_snapshot_works(
    snapshot: &StudioReadSnapshot,
) -> impl Iterator<Item = &ChildWorkSummary> {
    snapshot
        .sessions
        .iter()
        .filter(|session| {
            snapshot.active_session_id.as_ref() == Some(&session.summary.id)
                && !session.summary.archived
                && session.role == SessionRole::Router
        })
        .flat_map(|session| {
            let root_id = session.summary.id.as_str();
            session
                .child_works
                .iter()
                .filter(move |work| work.root_session_id == root_id)
        })
}

fn snapshot_works_capacity_hint(snapshot: &StudioReadSnapshot) -> usize {
    snapshot
        .sessions
        .iter()
        .filter(|session| {
            snapshot.active_session_id.as_ref() == Some(&session.summary.id)
                && !session.summary.archived
                && session.role == SessionRole::Router
        })
        .map(|session| session.child_works.len())
        .sum()
}

/// Projects any [`ChildWorkSummary`] iterator into a deduplicated, sorted
/// [`TaskDrawerProjection`], applying `is_visible` to hide internal sub-steps,
/// deleted rows, or unauthorized works.
#[cfg(test)]
#[must_use]
pub fn project_task_drawer_filtered<'a>(
    works: impl IntoIterator<Item = &'a ChildWorkSummary>,
    active_work_id: Option<&str>,
    viewport_height_px: f32,
    i18n: &I18n,
    is_visible: impl Fn(&ChildWorkSummary) -> bool,
) -> TaskDrawerProjection {
    project_task_drawer_filtered_with_capacity(
        works,
        0,
        active_work_id,
        viewport_height_px,
        i18n,
        is_visible,
    )
}

fn project_task_drawer_filtered_with_capacity<'a>(
    works: impl IntoIterator<Item = &'a ChildWorkSummary>,
    capacity_hint: usize,
    active_work_id: Option<&str>,
    viewport_height_px: f32,
    i18n: &I18n,
    is_visible: impl Fn(&ChildWorkSummary) -> bool,
) -> TaskDrawerProjection {
    let visible_limit = task_drawer_visible_limit(viewport_height_px);
    let merged = dedup_works_with_capacity(works, capacity_hint, is_visible);
    let counts =
        summarize_counts(merged.iter().map(|w| w.state), visible_limit);

    let mut rows: Vec<TaskDrawerRow> = merged
        .into_iter()
        .map(|entry| {
            let state = entry.state;
            let group = task_drawer_group(state);
            let title = clean_public_task_title(
                i18n,
                entry.title_raw,
                "chat.bg_task_fallback",
            );
            let subtitle = work_row_progress_subtitle(entry.primary, i18n);
            let badge_key =
                resolved_badge_key(entry.primary, state, entry.verified_passed);
            let is_selected = active_work_id
                .is_some_and(|active| active == entry.primary.work_id);
            TaskDrawerRow {
                task: None,
                work_id: entry.primary.work_id.clone(),
                root_session_id: entry.primary.root_session_id.clone(),
                title,
                subtitle,
                state,
                group,
                badge_key,
                is_spinning: is_spinning_state(state),
                is_selected,
                updated_at: entry.updated_at,
            }
        })
        .collect();

    rows.sort_by(|a, b| {
        (
            task_drawer_state_rank(a.state),
            Reverse(a.updated_at),
            a.work_id.as_str(),
        )
            .cmp(&(
                task_drawer_state_rank(b.state),
                Reverse(b.updated_at),
                b.work_id.as_str(),
            ))
    });

    TaskDrawerProjection {
        visible_limit,
        counts,
        rows: Arc::from(rows),
    }
}

/// Projects the cached [`StudioReadSnapshot`] into a [`TaskDrawerProjection`]
/// with zero `AgentHandle` lock scans.
#[must_use]
pub fn project_task_drawer_from_read_snapshot(
    snapshot: &StudioReadSnapshot,
    active_work_id: Option<&str>,
    viewport_height_px: f32,
    i18n: &I18n,
) -> TaskDrawerProjection {
    let mut projection = project_task_drawer_filtered_with_capacity(
        visible_snapshot_works(snapshot),
        snapshot_works_capacity_hint(snapshot),
        active_work_id,
        viewport_height_px,
        i18n,
        |_| true,
    );
    if let Some(board) = current_task_board(snapshot) {
        let (plans, assigned) = planned_tasks(board);
        let mut rows: Vec<_> = projection
            .rows
            .iter()
            .filter(|row| {
                row.root_session_id != board.root_session_id
                    || !assigned.contains(row.work_id.as_str())
            })
            .cloned()
            .collect();
        rows.extend(plans.into_iter().map(|(task, state)| {
            let title = clean_public_task_title(
                i18n,
                task.title.as_deref().unwrap_or_default(),
                "chat.bg_task_fallback",
            );
            TaskDrawerRow {
                task: Some(TeamTarget::new(board, task, None)),
                work_id: task.task_id.clone(),
                root_session_id: board.root_session_id.clone(),
                title,
                subtitle: None,
                state,
                group: task_drawer_group(state),
                badge_key: if task.assignments.is_empty() {
                    if task.unavailable > 0 {
                        "drawer.task_unavailable"
                    } else {
                        "drawer.task_preparing"
                    }
                } else {
                    work_state_badge_key(state)
                },
                is_spinning: is_spinning_state(state),
                is_selected: false,
                updated_at: 0,
            }
        }));
        rows.sort_by_key(|row| {
            (task_drawer_state_rank(row.state), row.task.is_none())
        });
        projection.counts = summarize_counts(
            rows.iter().map(|row| row.state),
            projection.visible_limit,
        );
        projection.rows = rows.into();
    }
    projection
}

fn current_task_board(snapshot: &StudioReadSnapshot) -> Option<&TaskBoard> {
    snapshot.task_board.as_deref().filter(|board| {
        snapshot.active_session_id.as_ref() == Some(&board.root_session_id)
            && snapshot.sessions.iter().any(|session| {
                session.summary.id == board.root_session_id
                    && session.role == SessionRole::Router
                    && !session.summary.archived
            })
    })
}

fn planned_tasks(
    board: &TaskBoard,
) -> (Vec<(&TaskRow, ChildWorkState)>, HashSet<&str>) {
    let mut seen = HashSet::new();
    let mut assigned = HashSet::new();
    let mut plans = Vec::new();
    for task in &board.tasks {
        if !seen.insert((task.task_id.as_str(), task.goal_rev)) {
            continue;
        }
        let state = task
            .assignments
            .iter()
            .map(|a| {
                assigned.insert(a.member.work_id.as_str());
                a.member.state
            })
            .min_by_key(|state| task_drawer_state_rank(*state))
            .unwrap_or(ChildWorkState::Idle);
        plans.push((task, state));
    }
    (plans, assigned)
}

/// Computes deduplicated badge counts from [`StudioReadSnapshot`] without
/// allocating display titles or sorting, suitable for top-bar badge reads.
#[must_use]
pub fn project_task_drawer_counts_from_read_snapshot(
    snapshot: &StudioReadSnapshot,
    viewport_height_px: f32,
) -> TaskDrawerCounts {
    let visible_limit = task_drawer_visible_limit(viewport_height_px);
    let merged = dedup_works_with_capacity(
        visible_snapshot_works(snapshot),
        snapshot_works_capacity_hint(snapshot),
        |_| true,
    );
    if let Some(board) = current_task_board(snapshot) {
        let (plans, assigned) = planned_tasks(board);
        let states = merged
            .iter()
            .filter(|w| {
                w.primary.root_session_id != board.root_session_id
                    || !assigned.contains(w.primary.work_id.as_str())
            })
            .map(|w| w.state)
            .chain(plans.into_iter().map(|(_, state)| state));
        return summarize_counts(states, visible_limit);
    }
    summarize_counts(merged.iter().map(|w| w.state), visible_limit)
}

#[derive(Debug)]
struct CachedBadgeCounts {
    snapshot_rev: u64,
    counts: (usize, usize, usize),
}

#[derive(Debug)]
struct CachedProjection {
    snapshot_rev: u64,
    active_work_id: Option<String>,
    height_tier: TaskDrawerHeightTier,
    locale: Locale,
    projection: TaskDrawerProjection,
}

#[derive(Debug, Default)]
struct TaskDrawerCacheInner {
    badge: Option<CachedBadgeCounts>,
    projection: Option<CachedProjection>,
    #[cfg(test)]
    badge_recomputes: usize,
    #[cfg(test)]
    projection_recomputes: usize,
}

/// Snapshot-revision-keyed cache preventing repeated 10k-row `HashMap`/`Vec`
/// scans on idle top-bar badge reads (`A2-N2`) and repeated title cleaning /
/// sorting while the floating task drawer is open (`A2-N3`).
///
/// Backed by [`RefCell`] so `&self` host render callers stay `O(1)` without
/// altering single-threaded GPUI view signatures; no callback is ever invoked
/// while a borrow is active.
#[derive(Debug, Default)]
pub struct TaskDrawerCache {
    inner: RefCell<TaskDrawerCacheInner>,
}

impl TaskDrawerCache {
    pub(crate) fn validate(
        &self,
        snapshot: &StudioReadSnapshot,
        versions: (u64, u64),
    ) -> bool {
        if snapshot.task_versions == Some(versions)
            && snapshot.task_board.as_ref().is_none_or(|board| {
                (board.access_epoch, board.task_revision) == versions
                    && Some(&board.root_session_id)
                        == snapshot.active_session_id.as_ref()
            })
        {
            return true;
        }
        let mut inner = self.inner.borrow_mut();
        inner.badge = None;
        inner.projection = None;
        false
    }

    /// Returns cached `(running_count, waiting_count, active_total)` for
    /// `snapshot_rev`, recomputing only when `snapshot_rev` changes.
    #[must_use]
    pub fn badge_counts(
        &self,
        snapshot_rev: u64,
        snapshot: &StudioReadSnapshot,
        versions: (u64, u64),
    ) -> (usize, usize, usize) {
        if !self.validate(snapshot, versions) {
            return (0, 0, 0);
        }
        if let Some(cached) = self.inner.borrow().badge.as_ref()
            && cached.snapshot_rev == snapshot_rev
        {
            return cached.counts;
        }
        let counts =
            project_task_drawer_counts_from_read_snapshot(snapshot, 0.0);
        let tuple = (
            counts.running_count,
            counts.waiting_count,
            counts.active_total,
        );
        let mut inner = self.inner.borrow_mut();
        #[cfg(test)]
        {
            inner.badge_recomputes += 1;
        }
        inner.badge = Some(CachedBadgeCounts {
            snapshot_rev,
            counts: tuple,
        });
        tuple
    }

    /// Returns a cached [`TaskDrawerProjection`] (`O(1)` [`Arc`]-backed clone)
    /// keyed by `(snapshot_rev, active_work_id, height_tier, locale)`.
    #[must_use]
    pub fn projection(
        &self,
        snapshot_rev: u64,
        snapshot: &StudioReadSnapshot,
        versions: (u64, u64),
        active_work_id: Option<&str>,
        height_tier: TaskDrawerHeightTier,
        i18n: &I18n,
    ) -> TaskDrawerProjection {
        if !self.validate(snapshot, versions) {
            return TaskDrawerProjection::default();
        }
        let locale = i18n.locale();
        if let Some(cached) = self.inner.borrow().projection.as_ref()
            && cached.snapshot_rev == snapshot_rev
            && cached.active_work_id.as_deref() == active_work_id
            && cached.height_tier == height_tier
            && cached.locale == locale
        {
            return cached.projection.clone();
        }
        let projection = project_task_drawer_from_read_snapshot(
            snapshot,
            active_work_id,
            height_tier.representative_height_px(),
            i18n,
        );
        let mut inner = self.inner.borrow_mut();
        #[cfg(test)]
        {
            inner.projection_recomputes += 1;
        }
        inner.projection = Some(CachedProjection {
            snapshot_rev,
            active_work_id: active_work_id.map(str::to_owned),
            height_tier,
            locale,
            projection: projection.clone(),
        });
        projection
    }

    #[cfg(test)]
    #[must_use]
    pub(crate) fn recompute_counts(&self) -> (usize, usize) {
        let inner = self.inner.borrow();
        (inner.badge_recomputes, inner.projection_recomputes)
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use flowy_agent::{
        BranchHeartbeat, ChildWorkState, ChildWorkSummary, PendingCard,
        SessionOrigin, SessionRole, SessionSummary, TurnStatus, WorkAccessMode,
    };
    use flowy_i18n::I18n;

    use super::*;
    use crate::board_projection::{StudioReadSnapshot, StudioSessionSnapshot};

    fn make_work(
        work_id: &str,
        state: ChildWorkState,
        updated_at: u64,
    ) -> ChildWorkSummary {
        ChildWorkSummary {
            work_id: work_id.to_owned(),
            root_session_id: "r-main".to_owned(),
            title: format!("Task {work_id}"),
            access_mode: WorkAccessMode::ReadWrite,
            origin: SessionOrigin::Home,
            workspace_root: None,
            state,
            turn_status: TurnStatus::Idle,
            contract_revision: Some(1),
            heartbeat: None,
            pending_cards: Vec::new(),
            delivered_artifact_ids: Vec::new(),
            verified_passed: false,
            missing_items: Vec::new(),
            objects: Vec::new(),
            last_stop_handoff: None,
            updated_at,
        }
    }

    fn approval_card(card_id: &str) -> PendingCard {
        PendingCard::ToolApproval {
            card_id: card_id.to_owned(),
            tool_name: "shell".to_owned(),
            command_preview: "echo hi".to_owned(),
            args_hash: format!("hash-{card_id}"),
            risk_reason: "needs approval".to_owned(),
            target_summary: "stdout".to_owned(),
            created_at_ms: 1_000,
        }
    }

    #[test]
    fn height_tiers_and_width_clamp_cover_exact_boundaries() {
        for height in [-100.0_f32, 0.0, f32::NAN, f32::INFINITY, 739.0, 739.9] {
            assert_eq!(
                task_drawer_visible_limit(height),
                4,
                "height={height} must yield 4"
            );
        }
        for height in [740.0_f32, 800.0, 879.0, 879.9] {
            assert_eq!(
                task_drawer_visible_limit(height),
                5,
                "height={height} must yield 5"
            );
        }
        for height in [880.0_f32, 1080.0, 1440.0] {
            assert_eq!(
                task_drawer_visible_limit(height),
                6,
                "height={height} must yield 6"
            );
        }

        let i18n = I18n::embedded("Flowy");
        for (height, expected_k) in
            [(739.0_f32, 4), (740.0, 5), (879.0, 5), (880.0, 6)]
        {
            for total in [0_usize, 2, 5, 8] {
                let works: Vec<ChildWorkSummary> = (0..total)
                    .map(|idx| {
                        make_work(
                            &format!("w-{idx:02}"),
                            ChildWorkState::Running,
                            100 + idx as u64,
                        )
                    })
                    .collect();
                let proj = project_task_drawer_filtered(
                    works.iter(),
                    None,
                    height,
                    &i18n,
                    |_| true,
                );
                let win = proj.window(false, TASK_DRAWER_DEFAULT_PAGE_SIZE);
                assert_eq!(proj.visible_limit, expected_k);
                assert_eq!(win.rows.len(), total.min(expected_k));
                assert_eq!(proj.counts.total_count, total);
                assert_eq!(proj.counts.running_count, total);
                assert_eq!(proj.counts.active_total, total);
                assert_eq!(
                    proj.counts.overflow_active,
                    total.saturating_sub(expected_k)
                );
                assert_eq!(win.has_more, total > expected_k);
                assert_eq!(win.remaining, total.saturating_sub(expected_k));
            }
        }

        assert!(
            (task_drawer_clamped_width(0.0) - TASK_DRAWER_WIDTH_PX).abs()
                < f32::EPSILON
        );
        assert!(
            (task_drawer_clamped_width(f32::NAN) - TASK_DRAWER_WIDTH_PX).abs()
                < f32::EPSILON
        );
        assert!(
            (task_drawer_clamped_width(1280.0) - TASK_DRAWER_WIDTH_PX).abs()
                < f32::EPSILON
        );
        assert!(
            (task_drawer_clamped_width(320.0) - 288.0).abs() < f32::EPSILON
        );
        assert!(
            (task_drawer_clamped_width(240.0) - TASK_DRAWER_MIN_WIDTH_PX).abs()
                < f32::EPSILON
        );
        assert!(
            (task_drawer_clamped_width(180.0) - 180.0).abs() < f32::EPSILON
        );
    }

    #[test]
    fn empty_and_single_item_projections_stay_clean() {
        let i18n = I18n::embedded("Flowy");
        let empty = project_task_drawer_from_read_snapshot(
            &StudioReadSnapshot::default(),
            None,
            900.0,
            &i18n,
        );
        assert!(empty.rows.is_empty());
        assert_eq!(empty.counts, TaskDrawerCounts::default());
        assert!(!empty.window(false, 50).has_more);

        let one = [make_work("w-only", ChildWorkState::Completed, 42)];
        let proj = project_task_drawer_filtered(
            one.iter(),
            Some("w-only"),
            739.0,
            &i18n,
            |_| true,
        );
        assert_eq!(proj.rows.len(), 1);
        assert!(proj.rows[0].is_selected);
        assert!(!proj.rows[0].is_spinning);
        assert_eq!(proj.counts.active_total, 0);
        assert_eq!(proj.counts.overflow_active, 0);
        assert_eq!(proj.counts.total_count, 1);
    }

    #[test]
    fn dedup_counts_approval_plus_running_once_and_filters_hidden_rows() {
        let i18n = I18n::embedded("Flowy");
        let mut running_with_card =
            make_work("w-combo", ChildWorkState::Running, 300);
        running_with_card.pending_cards = vec![approval_card("c-1")];
        let mut dup_running = make_work("w-dup", ChildWorkState::Running, 200);
        dup_running.title.clear();
        let dup_approval =
            make_work("w-dup", ChildWorkState::AwaitingApproval, 150);
        let internal = make_work("w-internal", ChildWorkState::Running, 500);
        let mut blank_id = make_work("  ", ChildWorkState::Running, 900);
        blank_id.title = "Blank".to_owned();

        let hidden = HashSet::from(["w-internal"]);
        let works = [
            running_with_card,
            dup_running,
            dup_approval,
            internal,
            blank_id,
        ];
        let proj = project_task_drawer_filtered(
            works.iter(),
            None,
            880.0,
            &i18n,
            |w| !hidden.contains(w.work_id.as_str()),
        );
        assert_eq!(proj.counts.total_count, 2);
        assert_eq!(proj.counts.waiting_count, 2);
        assert_eq!(proj.counts.running_count, 0);
        assert_eq!(proj.counts.active_total, 2);
        assert_eq!(proj.rows[0].work_id, "w-combo");
        assert_eq!(proj.rows[0].state, ChildWorkState::AwaitingApproval);
        assert!(!proj.rows[0].is_spinning);
        assert_eq!(proj.rows[1].work_id, "w-dup");
        assert_eq!(proj.rows[1].updated_at, 200);
        assert_eq!(proj.rows[1].state, ChildWorkState::AwaitingApproval);
        assert!(proj.rows[1].title.contains("w-dup"));
    }

    #[test]
    fn ordering_tie_break_heartbeat_stability_and_spin_selection_independence()
    {
        let i18n = I18n::embedded("Flowy");
        let mut run_older_with_newer_hb =
            make_work("w-run-b", ChildWorkState::Running, 100);
        run_older_with_newer_hb.heartbeat = Some(BranchHeartbeat {
            current_action: "read: huge.csv".to_owned(),
            last_completed_at_ms: Some(9_999_999),
            ..BranchHeartbeat::default()
        });
        let run_tie_a = make_work("w-run-a", ChildWorkState::Running, 100);
        let run_newer = make_work("w-run-c", ChildWorkState::Verifying, 200);
        let wait_approval =
            make_work("w-wait-1", ChildWorkState::AwaitingApproval, 10);
        let wait_failed = make_work("w-fail-1", ChildWorkState::Failed, 500);
        let wait_verify =
            make_work("w-nv-1", ChildWorkState::NeedsVerification, 500);
        let retrying = make_work("w-retry", ChildWorkState::Retrying, 900);
        let stopping = make_work("w-stop", ChildWorkState::Stopping, 950);
        let queued = make_work("w-queue", ChildWorkState::Queued, 999);
        let done_new = make_work("w-done-1", ChildWorkState::Delivered, 800);
        let stopped_old = make_work("w-done-2", ChildWorkState::Stopped, 400);

        let works = [
            stopped_old,
            queued,
            run_older_with_newer_hb,
            done_new,
            wait_failed,
            run_newer,
            stopping,
            wait_approval,
            retrying,
            run_tie_a,
            wait_verify,
        ];

        let proj_none = project_task_drawer_filtered(
            works.iter(),
            None,
            880.0,
            &i18n,
            |_| true,
        );
        let proj_selected = project_task_drawer_filtered(
            works.iter(),
            Some("w-done-2"),
            880.0,
            &i18n,
            |_| true,
        );
        let ids: Vec<&str> =
            proj_none.rows.iter().map(|r| r.work_id.as_str()).collect();
        let ids_selected: Vec<&str> = proj_selected
            .rows
            .iter()
            .map(|r| r.work_id.as_str())
            .collect();
        assert_eq!(
            ids,
            vec![
                "w-wait-1", "w-fail-1", "w-nv-1", "w-run-c", "w-run-a",
                "w-run-b", "w-retry", "w-stop", "w-queue", "w-done-1",
                "w-done-2",
            ]
        );
        assert_eq!(ids, ids_selected, "selection must never reorder rows");

        assert_eq!(proj_selected.counts.waiting_count, 3);
        assert_eq!(proj_selected.counts.running_count, 3);
        assert_eq!(proj_selected.counts.active_total, 9);
        assert_eq!(proj_selected.counts.overflow_active, 3);

        for row in proj_selected.rows.iter() {
            let expected_spin = matches!(
                row.state,
                ChildWorkState::Running | ChildWorkState::Verifying
            );
            assert_eq!(row.is_spinning, expected_spin);
            assert_eq!(row.is_selected, row.work_id == "w-done-2");
        }
    }

    #[test]
    fn read_snapshot_skips_archived_roots_and_foreign_root_rows() {
        let i18n = I18n::embedded("Flowy");
        let mut foreign = make_work("w-foreign", ChildWorkState::Running, 500);
        foreign.root_session_id = "r-other".to_owned();
        let archived_work = ChildWorkSummary {
            root_session_id: "r-archived".to_owned(),
            ..make_work("w-arch", ChildWorkState::Running, 600)
        };
        let snapshot = StudioReadSnapshot {
            active_session_id: Some("r-main".to_owned()),
            sessions: vec![
                StudioSessionSnapshot {
                    summary: SessionSummary {
                        id: "r-main".to_owned(),
                        title: "Main".to_owned(),
                        updated_at: 100,
                        project_id: None,
                        workspace_root: None,
                        pinned: false,
                        archived: false,
                        permission_mode: flowy_agent::PermissionMode::Auto,
                        effective_permission_mode:
                            flowy_agent::PermissionMode::Auto,
                    },
                    role: SessionRole::Router,
                    status: TurnStatus::Idle,
                    heartbeat: None,
                    preview: None,
                    child_works: vec![
                        make_work("w-ok", ChildWorkState::Running, 200),
                        foreign,
                    ],
                    own_pending_cards: Vec::new(),
                },
                StudioSessionSnapshot {
                    summary: SessionSummary {
                        id: "r-archived".to_owned(),
                        title: "Archived".to_owned(),
                        updated_at: 50,
                        project_id: None,
                        workspace_root: None,
                        pinned: false,
                        archived: true,
                        permission_mode: flowy_agent::PermissionMode::Auto,
                        effective_permission_mode:
                            flowy_agent::PermissionMode::Auto,
                    },
                    role: SessionRole::Router,
                    status: TurnStatus::Idle,
                    heartbeat: None,
                    preview: None,
                    child_works: vec![archived_work],
                    own_pending_cards: Vec::new(),
                },
            ],
            ..StudioReadSnapshot::default()
        };

        let proj = project_task_drawer_from_read_snapshot(
            &snapshot, None, 739.0, &i18n,
        );
        let counts =
            project_task_drawer_counts_from_read_snapshot(&snapshot, 739.0);
        assert_eq!(proj.rows.len(), 1);
        assert_eq!(proj.rows[0].work_id, "w-ok");
        assert_eq!(proj.counts, counts);
        let mut inactive = snapshot;
        inactive.sessions[1].summary.archived = false;
        let active_only = project_task_drawer_from_read_snapshot(
            &inactive, None, 739., &i18n,
        );
        assert_eq!(active_only, proj);
        inactive.active_session_id = None;
        assert!(
            project_task_drawer_from_read_snapshot(
                &inactive, None, 739., &i18n
            )
            .rows
            .is_empty()
        );
        assert_eq!(
            project_task_drawer_counts_from_read_snapshot(&inactive, 739.),
            TaskDrawerCounts::default()
        );
    }

    #[test]
    fn planned_rows_keep_unassigned_and_reused_workers_without_duplicating_legacy_work()
     {
        use flowy_studio_ports::task_projection::{TaskAssignment, TaskMember};
        let task = |id: &str, assigned: bool| TaskRow {
            task_id: id.to_owned(),
            goal_rev: 1,
            title: Some("same".to_owned()),
            has_assignment: assigned,
            preparing: vec![],
            unavailable: 0,
            assignments: if assigned {
                vec![TaskAssignment {
                    artifacts: vec![],
                    assignment_id: id.to_owned(),
                    receipt_id: format!("receipt-{id}"),
                    attempt_id: None,
                    submission_id: None,
                    origin_message_id: None,
                    contract_revision: None,
                    conclusion: None,
                    member: TaskMember {
                        work_id: "shared".into(),
                        title: None,
                        state: ChildWorkState::Running,
                    },
                }]
            } else {
                vec![]
            },
        };
        let board = TaskBoard {
            root_session_id: "r-main".into(),
            scope_key: "scope".into(),
            access_epoch: 7,
            task_revision: 1,
            turn_scope: flowy_agent::TurnScope::home(),
            tasks: vec![
                task("a", true),
                task("b", true),
                task("a", true),
                task("c", false),
            ],
            ungrouped: vec![],
        };
        let mut snapshot = StudioReadSnapshot {
            active_session_id: Some("r-main".into()),
            sessions: vec![StudioSessionSnapshot {
                summary: SessionSummary {
                    id: "r-main".into(),
                    title: "Main".into(),
                    updated_at: 10,
                    project_id: None,
                    workspace_root: None,
                    pinned: false,
                    archived: false,
                    permission_mode: flowy_agent::PermissionMode::Auto,
                    effective_permission_mode:
                        flowy_agent::PermissionMode::Auto,
                },
                role: SessionRole::Router,
                status: TurnStatus::Idle,
                heartbeat: None,
                preview: None,
                child_works: vec![
                    make_work("shared", ChildWorkState::Running, 2),
                    make_work("legacy", ChildWorkState::Completed, 1),
                ],
                own_pending_cards: vec![],
            }],
            task_versions: Some((board.access_epoch, board.task_revision)),
            task_board: Some(Arc::new(board)),
            ..StudioReadSnapshot::default()
        };
        let project = |snapshot: &StudioReadSnapshot| {
            project_task_drawer_from_read_snapshot(
                snapshot,
                None,
                740.,
                &I18n::embedded("Flowy"),
            )
        };
        let projection = project(&snapshot);
        assert_eq!(projection.rows.len(), 4);
        assert_eq!(
            projection.counts,
            project_task_drawer_counts_from_read_snapshot(&snapshot, 740.)
        );
        assert_eq!(projection.counts.running_count, 2);
        let board = snapshot.task_board.as_deref().unwrap();
        let cache = TaskDrawerCache::default();
        let versions = (board.access_epoch, board.task_revision);
        let cached = |versions| {
            cache.projection(
                1,
                &snapshot,
                versions,
                None,
                TaskDrawerHeightTier::Tall,
                &I18n::embedded("Flowy"),
            )
        };
        for stale in
            [(versions.0 + 1, versions.1), (versions.0, versions.1 + 1)]
        {
            assert_eq!(cached(versions).rows.len(), 4);
            assert_eq!(cache.badge_counts(1, &snapshot, versions), (2, 0, 2));
            assert_eq!(cache.badge_counts(1, &snapshot, stale), (0, 0, 0));
            assert!(cached(stale).rows.is_empty());
        }
        let targets: Vec<_> = projection
            .rows
            .iter()
            .filter_map(|row| row.task.as_ref())
            .collect();
        assert_eq!(
            targets
                .iter()
                .map(|target| target.resolve(board).unwrap().task_id.as_str())
                .collect::<Vec<_>>(),
            ["a", "b", "c"]
        );
        assert!(
            projection
                .rows
                .iter()
                .any(|r| r.task.is_none() && r.work_id == "legacy")
        );
        let board =
            Arc::get_mut(snapshot.task_board.as_mut().unwrap()).unwrap();
        board.access_epoch += 1;
        assert!(targets[0].resolve(board).is_none());
        board.root_session_id = "foreign".into();
        assert!(project(&snapshot).rows.iter().all(|row| row.task.is_none()));
    }

    #[test]
    fn ten_thousand_works_window_stays_bounded_and_overflow_exact() {
        let i18n = I18n::embedded("Flowy");
        let works: Vec<ChildWorkSummary> = (0_usize..10_000)
            .map(|idx| {
                let state = if idx < 120 {
                    ChildWorkState::Running
                } else {
                    ChildWorkState::Completed
                };
                make_work(&format!("w-{idx:05}"), state, idx as u64)
            })
            .collect();

        let proj = project_task_drawer_filtered(
            works.iter(),
            None,
            739.0,
            &i18n,
            |_| true,
        );
        assert_eq!(proj.counts.total_count, 10_000);
        assert_eq!(proj.counts.active_total, 120);
        assert_eq!(proj.counts.overflow_active, 116);

        let collapsed = proj.window(false, TASK_DRAWER_DEFAULT_PAGE_SIZE);
        assert_eq!(collapsed.rows.len(), 4);
        assert!(collapsed.has_more);
        assert_eq!(collapsed.remaining, 9_996);

        let page1 = proj.window(true, 0);
        assert_eq!(page1.rows.len(), TASK_DRAWER_DEFAULT_PAGE_SIZE);
        assert!(page1.has_more);
        assert_eq!(page1.remaining, 9_950);
        assert_eq!(page1.rows[0].work_id, "w-00119");

        let page2 = proj.window(true, 100);
        assert_eq!(page2.rows.len(), 100);
        assert_eq!(page2.remaining, 9_900);
    }

    #[test]
    fn task_drawer_cache_hits_same_rev_and_invalidates_on_key_changes() {
        let mut i18n = I18n::embedded("Flowy");
        i18n.set_locale(Locale::ZhCn);
        let cache = TaskDrawerCache::default();
        let versions = (5, 12);
        let make_snapshot = |works: Vec<ChildWorkSummary>| StudioReadSnapshot {
            task_versions: Some(versions),
            active_session_id: Some("r-main".to_owned()),
            sessions: vec![StudioSessionSnapshot {
                summary: SessionSummary {
                    id: "r-main".to_owned(),
                    title: "Main".to_owned(),
                    updated_at: 100,
                    project_id: None,
                    workspace_root: None,
                    pinned: false,
                    archived: false,
                    permission_mode: flowy_agent::PermissionMode::Auto,
                    effective_permission_mode:
                        flowy_agent::PermissionMode::Auto,
                },
                role: SessionRole::Router,
                status: TurnStatus::Idle,
                heartbeat: None,
                preview: None,
                child_works: works,
                own_pending_cards: Vec::new(),
            }],
            ..StudioReadSnapshot::default()
        };

        let snap1 = make_snapshot(vec![
            make_work("w-1", ChildWorkState::Running, 200),
            make_work("w-2", ChildWorkState::AwaitingApproval, 150),
        ]);
        let snap2 = make_snapshot(vec![
            make_work("w-1", ChildWorkState::Completed, 300),
            make_work("w-2", ChildWorkState::Running, 250),
            make_work("w-3", ChildWorkState::Running, 260),
        ]);

        assert_eq!(snapshot_works_capacity_hint(&snap1), 2);
        assert_eq!(cache.badge_counts(1, &snap1, versions), (1, 1, 2));
        // Same snapshot_rev hits cache without recomputing even if a different
        // snapshot reference is supplied.
        assert_eq!(cache.badge_counts(1, &snap2, versions), (1, 1, 2));
        assert_eq!(cache.recompute_counts(), (1, 0));

        assert_eq!(cache.badge_counts(2, &snap2, versions), (2, 0, 2));
        assert_eq!(cache.recompute_counts(), (2, 0));

        assert_eq!(
            TaskDrawerHeightTier::from_viewport_height(739.0),
            TaskDrawerHeightTier::Compact
        );
        assert_eq!(
            TaskDrawerHeightTier::from_viewport_height(740.0),
            TaskDrawerHeightTier::Medium
        );
        assert_eq!(
            TaskDrawerHeightTier::from_viewport_height(880.0),
            TaskDrawerHeightTier::Tall
        );

        let p1 = cache.projection(
            1,
            &snap1,
            versions,
            None,
            TaskDrawerHeightTier::Compact,
            &i18n,
        );
        let p2 = cache.projection(
            1,
            &snap1,
            versions,
            None,
            TaskDrawerHeightTier::Compact,
            &i18n,
        );
        assert!(Arc::ptr_eq(&p1.rows, &p2.rows));
        assert_eq!(cache.recompute_counts(), (2, 1));

        let p_selected = cache.projection(
            1,
            &snap1,
            versions,
            Some("w-1"),
            TaskDrawerHeightTier::Compact,
            &i18n,
        );
        assert_eq!(cache.recompute_counts(), (2, 2));
        assert!(
            p_selected
                .rows
                .iter()
                .any(|r| r.work_id == "w-1" && r.is_selected)
        );

        let p_tall = cache.projection(
            1,
            &snap1,
            versions,
            Some("w-1"),
            TaskDrawerHeightTier::Tall,
            &i18n,
        );
        assert_eq!(p_tall.visible_limit, 6);
        assert_eq!(cache.recompute_counts(), (2, 3));

        let p_rev2 = cache.projection(
            2,
            &snap2,
            versions,
            Some("w-1"),
            TaskDrawerHeightTier::Tall,
            &i18n,
        );
        assert_eq!(p_rev2.counts.total_count, 3);
        assert_eq!(cache.recompute_counts(), (2, 4));

        i18n.set_locale(Locale::En);
        let _ = cache.projection(
            2,
            &snap2,
            versions,
            Some("w-1"),
            TaskDrawerHeightTier::Tall,
            &i18n,
        );
        assert_eq!(cache.recompute_counts(), (2, 5));

        for stale in
            [(versions.0 + 1, versions.1), (versions.0, versions.1 + 1)]
        {
            assert_eq!(cache.badge_counts(2, &snap2, versions), (2, 0, 2));
            assert_eq!(
                cache
                    .projection(
                        2,
                        &snap2,
                        versions,
                        None,
                        TaskDrawerHeightTier::Tall,
                        &i18n
                    )
                    .rows
                    .len(),
                3
            );
            assert!(
                cache
                    .projection(
                        2,
                        &snap2,
                        stale,
                        None,
                        TaskDrawerHeightTier::Tall,
                        &i18n
                    )
                    .rows
                    .is_empty()
            );
            assert_eq!(cache.badge_counts(2, &snap2, stale), (0, 0, 0));
            assert!(cache.inner.borrow().projection.is_none());
            assert!(cache.inner.borrow().badge.is_none());
        }
    }
}
