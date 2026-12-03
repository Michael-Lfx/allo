//! Pure drawer tab-deck state machine and co-planar 44px drawer top bar.

use std::path::PathBuf;

use flowy_ui as theme;
use gpui::{
    AnyElement, Context, ElementId, FontWeight, IntoElement, SharedString,
    Window, div, prelude::*, px,
};

use crate::drawer::InspectedWork;
use crate::panel::{ActivePopover, StudioPanel};

/// Drawer width threshold below which an inactive pinned tab compacts to
/// icon + badge to preserve space for the active dynamic tab.
const DRAWER_COMPACT_PINNED_W: f32 = 340.0;

/// Maximum width when the drawer is toggled into expanded mode on wide windows.
pub const DRAWER_EXPANDED_MAX_W: f32 = 840.0;

/// Identity of a tab hosted inside the right-hand workbench drawer.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum DrawerTabId {
    Deliverables,
    Steps,
    Trace,
    FilePreview(PathBuf),
    WorkInspector(String),
}

impl DrawerTabId {
    #[must_use]
    const fn is_pinned(&self) -> bool {
        matches!(self, Self::Deliverables)
    }
}

/// Pure GPUI-independent state machine for the drawer's unified tab strip.
///
/// Invariants:
/// - `DrawerTabId::Deliverables` is always pinned at index `0` and cannot be
///   closed.
/// - Dynamic tabs (`Steps`, `Trace`, `FilePreview`, `WorkInspector`) open on
///   demand without duplicates and close with deterministic fallback to the
///   nearest left tab (always `>= Deliverables`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DrawerTabDeck {
    tabs: Vec<DrawerTabId>,
    active_ix: usize,
}

impl Default for DrawerTabDeck {
    fn default() -> Self {
        Self::new()
    }
}

impl DrawerTabDeck {
    #[must_use]
    pub(crate) fn new() -> Self {
        Self {
            tabs: vec![DrawerTabId::Deliverables],
            active_ix: 0,
        }
    }

    pub(crate) fn open_or_focus(&mut self, id: DrawerTabId) {
        if let Some(pos) = self.tabs.iter().position(|tab| tab == &id) {
            self.active_ix = pos;
            return;
        }
        self.tabs.push(id);
        self.active_ix = self.tabs.len().saturating_sub(1);
    }

    /// Closes a dynamic tab and falls back deterministically to the nearest
    /// left tab. Closing the pinned `Deliverables` tab is always a no-op.
    pub(crate) fn close(&mut self, id: &DrawerTabId) -> bool {
        if self.is_pinned(id) {
            return false;
        }
        let Some(pos) = self.tabs.iter().position(|tab| tab == id) else {
            return false;
        };
        if pos == 0 {
            return false;
        }
        self.tabs.remove(pos);
        if self.active_ix == pos {
            self.active_ix = pos.saturating_sub(1);
        } else if self.active_ix > pos {
            self.active_ix = self.active_ix.saturating_sub(1);
        }
        true
    }

    pub(crate) fn set_active(&mut self, id: &DrawerTabId) -> bool {
        let Some(pos) = self.tabs.iter().position(|tab| tab == id) else {
            return false;
        };
        self.active_ix = pos;
        true
    }

    #[must_use]
    pub(crate) fn active(&self) -> &DrawerTabId {
        self.tabs
            .get(self.active_ix)
            .unwrap_or(&DrawerTabId::Deliverables)
    }

    #[must_use]
    pub(crate) fn tabs(&self) -> &[DrawerTabId] {
        &self.tabs
    }

    #[must_use]
    pub(crate) fn contains(&self, id: &DrawerTabId) -> bool {
        self.tabs.iter().any(|tab| tab == id)
    }

    /// Prunes all session-scoped dynamic tabs and resets focus to pinned
    /// `Deliverables`.
    pub(crate) fn on_session_changed(&mut self) {
        self.tabs.retain(DrawerTabId::is_pinned);
        if self.tabs.first() != Some(&DrawerTabId::Deliverables) {
            self.tabs.clear();
            self.tabs.push(DrawerTabId::Deliverables);
        }
        self.active_ix = 0;
    }

    #[must_use]
    fn is_pinned(&self, id: &DrawerTabId) -> bool {
        self.tabs
            .first()
            .is_some_and(|first| first == id && first.is_pinned())
    }

    /// Returns `true` when the drawer is narrow enough that an inactive pinned
    /// tab should compact down to icon + optional badge while dynamic tabs are
    /// present.
    #[must_use]
    fn should_compact_pinned(&self, drawer_w: f32) -> bool {
        self.tabs.len() > 1
            && drawer_w.is_finite()
            && drawer_w > 0.0
            && drawer_w < DRAWER_COMPACT_PINNED_W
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

impl StudioPanel {
    fn drawer_tab_label(&self, tab: &DrawerTabId) -> String {
        match tab {
            DrawerTabId::Deliverables => self.t("chat.deliverables"),
            DrawerTabId::Steps => self.t("drawer.tab_steps"),
            DrawerTabId::Trace => self.t("drawer.toggle_trace"),
            DrawerTabId::FilePreview(path) => {
                let raw = path.to_string_lossy();
                let name = crate::ports::basename(raw.as_ref());
                if name.trim().is_empty() {
                    self.t("chat.deliverables")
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

    fn drawer_tab_element_id(tab: &DrawerTabId) -> ElementId {
        match tab {
            DrawerTabId::Deliverables => "drawer-tab-deliverables".into(),
            DrawerTabId::Steps => "drawer-tab-steps".into(),
            DrawerTabId::Trace => "drawer-tab-trace".into(),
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
    /// `TopBarTabStrip`, and `TopBarTab`.
    pub(crate) fn drawer_top_bar(
        &self,
        drawer_w: f32,
        deliverable_badge_count: usize,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> AnyElement {
        let active_tab = self.drawer_deck.active();
        let compact_pinned = self.drawer_deck.should_compact_pinned(drawer_w);
        let trace_attention = self.feed.read(cx).has_trace_attention();
        let close_label = self.t("ui.close");
        let rtl = self.i18n.locale().is_rtl();

        let tabs: Vec<theme::TopBarTab> = self
            .drawer_deck
            .tabs()
            .iter()
            .map(|tab_id| {
                let active = active_tab == tab_id;
                let pinned = self.drawer_deck.is_pinned(tab_id);
                let label = self.drawer_tab_label(tab_id);
                let icon = match tab_id {
                    DrawerTabId::Deliverables => theme::icons::folder(),
                    DrawerTabId::Steps => theme::icons::list_check(),
                    DrawerTabId::Trace => theme::icons::sliders_horizontal(),
                    DrawerTabId::FilePreview(_) => theme::icons::file_text(),
                    DrawerTabId::WorkInspector(_) => theme::icons::workflow(),
                };
                let select_id = tab_id.clone();
                let mut tab = theme::TopBarTab::new(
                    Self::drawer_tab_element_id(tab_id),
                    label,
                )
                .icon(icon)
                .pinned(pinned)
                .active(active)
                .compact(pinned && compact_pinned)
                .attention_dot(
                    matches!(tab_id, DrawerTabId::Trace)
                        && !active
                        && trace_attention,
                )
                .on_select(cx.listener(
                    move |panel, _, _, cx| {
                        panel.close_all_popovers();
                        panel.select_drawer_tab(&select_id, cx);
                    },
                ));
                if matches!(tab_id, DrawerTabId::Deliverables)
                    && deliverable_badge_count > 0
                {
                    tab = tab.badge(deliverable_badge_count.to_string());
                }
                if !pinned {
                    let close_id = tab_id.clone();
                    tab = tab.on_close(
                        close_label.clone(),
                        cx.listener(move |panel, _, _, cx| {
                            panel.close_all_popovers();
                            panel.close_drawer_tab(&close_id, cx);
                        }),
                    );
                }
                tab
            })
            .collect();

        let strip = theme::TopBarTabStrip::new(
            "drawer-tab-strip",
            self.t("chat.deliverables"),
        )
        .scroll_a11y_label(self.t("a11y.scroll_deliverables_drawer"))
        .track_scroll(&self.drawer_tab_scroll)
        .tabs(tabs)
        .on_add(
            "drawer-add-tab",
            self.t("composer.add_label"),
            cx.listener(|panel, _, _, cx| {
                panel.toggle_popover(ActivePopover::DrawerAddTab);
                cx.notify();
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
        let expand_btn = theme::IconButton::new(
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
        .render_interactive(
            &self.theme,
            cx.listener(|panel, _, _, cx| {
                panel.toggle_drawer_expanded(cx);
            }),
        );
        let expand_trigger = theme::tooltip_trigger(
            "drawer-expand-toggle-tip",
            expand_btn,
            expand_label,
            &self.ui,
            window,
            cx,
            rtl,
        );

        let collapse_label =
            self.tf("dock.collapse", &[("name", &self.t("chat.deliverables"))]);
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
        .on_click(cx.listener(|panel, _, _, cx| {
            panel.close_drawer(cx);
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
            .leading(strip.render(&self.theme))
            .trailing(trailing);
        #[cfg(target_os = "macos")]
        let bar = bar.draggable(true);
        bar.render(&self.theme)
            .debug_selector(|| "drawer-top-bar".to_owned())
            .into_any_element()
    }

    /// Popover menu opened by the drawer's `+` button, listing only real
    /// existing dynamic views (`Steps` and `Trace`).
    pub(crate) fn drawer_add_tab_menu(
        &self,
        cx: &Context<'_, Self>,
    ) -> impl IntoElement {
        let trace_attention = self.feed.read(cx).has_trace_attention();
        let steps_open = self.drawer_deck.contains(&DrawerTabId::Steps);
        let trace_open = self.drawer_deck.contains(&DrawerTabId::Trace);
        let steps_label = self.t("drawer.tab_steps");
        let trace_label = if trace_attention {
            self.t("drawer.trace_attention_label")
        } else {
            self.t("drawer.toggle_trace")
        };

        let row = |id: &'static str,
                   label: String,
                   icon: theme::icons::Icon,
                   checked: bool,
                   attention: bool,
                   tab: DrawerTabId| {
            theme::interactive(id, label.clone(), &self.theme)
                .w_full()
                .px(self.theme.space(10.))
                .py(px(6.))
                .rounded(self.theme.radius_control())
                .cursor_pointer()
                .hover(|style| style.bg(self.theme.soft()))
                .flex()
                .items_center()
                .justify_between()
                .gap(self.theme.space(8.))
                .child(
                    div()
                        .min_w_0()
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
                                .min_w_0()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .truncate()
                                .font(theme::ui_font())
                                .text_size(self.theme.body_size())
                                .font_weight(FontWeight::NORMAL)
                                .text_color(self.theme.ink())
                                .child(label),
                        )
                        .when(attention, |el| {
                            el.child(
                                div()
                                    .size(px(6.))
                                    .flex_none()
                                    .rounded(self.theme.radius_pill())
                                    .bg(self.theme.status_attention()),
                            )
                        }),
                )
                .when(checked, |el| {
                    el.child(
                        theme::icons::check()
                            .size(px(13.))
                            .flex_none()
                            .text_color(self.theme.muted()),
                    )
                })
                .on_click(cx.listener(move |panel, _, _, cx| {
                    panel.open_drawer_tab(tab.clone(), cx);
                    panel.close_all_popovers();
                }))
        };

        theme::menu(
            "drawer-add-tab-content",
            self.t("composer.add_label"),
            &self.theme,
            &self.ui,
            cx,
        )
        .occlude()
        .w(px(220.))
        .p(self.theme.space(6.))
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(row(
            "drawer-add-steps",
            steps_label,
            theme::icons::list_check(),
            steps_open,
            false,
            DrawerTabId::Steps,
        ))
        .child(row(
            "drawer-add-trace",
            trace_label,
            theme::icons::sliders_horizontal(),
            trace_open,
            trace_attention,
            DrawerTabId::Trace,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::{DrawerTabDeck, DrawerTabId};
    use std::path::PathBuf;

    #[test]
    fn closing_pinned_deliverables_is_noop() {
        let mut deck = DrawerTabDeck::new();
        assert!(deck.is_pinned(&DrawerTabId::Deliverables));
        assert_eq!(deck.tabs(), &[DrawerTabId::Deliverables]);
        assert_eq!(deck.active(), &DrawerTabId::Deliverables);

        assert!(!deck.close(&DrawerTabId::Deliverables));
        assert_eq!(deck.tabs(), &[DrawerTabId::Deliverables]);
        assert_eq!(deck.active(), &DrawerTabId::Deliverables);

        deck.open_or_focus(DrawerTabId::Steps);
        assert!(!deck.is_pinned(&DrawerTabId::Steps));
        assert!(!deck.close(&DrawerTabId::Deliverables));
        assert_eq!(
            deck.tabs(),
            &[DrawerTabId::Deliverables, DrawerTabId::Steps]
        );
        assert_eq!(deck.active(), &DrawerTabId::Steps);
    }

    #[test]
    fn closing_last_dynamic_tab_falls_back_to_nearest_left_and_deliverables() {
        let mut deck = DrawerTabDeck::new();
        let file = DrawerTabId::FilePreview(PathBuf::from("report.md"));
        let work = DrawerTabId::WorkInspector("work-1".into());
        deck.open_or_focus(DrawerTabId::Steps);
        deck.open_or_focus(file.clone());
        deck.open_or_focus(work.clone());
        assert_eq!(deck.active(), &work);

        // Closing active rightmost tab falls back to nearest left (`file`).
        assert!(deck.close(&work));
        assert_eq!(deck.active(), &file);

        // Closing non-active left tab keeps active (`file`) focused.
        assert!(deck.close(&DrawerTabId::Steps));
        assert_eq!(deck.active(), &file);

        // Closing last dynamic tab falls back to pinned `Deliverables`.
        assert!(deck.close(&file));
        assert_eq!(deck.tabs(), &[DrawerTabId::Deliverables]);
        assert_eq!(deck.active(), &DrawerTabId::Deliverables);
    }

    #[test]
    fn duplicate_open_or_focus_deduplicates_and_focuses_existing_tab() {
        let mut deck = DrawerTabDeck::new();
        let file = DrawerTabId::FilePreview(PathBuf::from("notes.md"));
        deck.open_or_focus(DrawerTabId::Steps);
        deck.open_or_focus(file.clone());
        deck.open_or_focus(DrawerTabId::Trace);
        assert_eq!(deck.tabs().len(), 4);
        assert_eq!(deck.active(), &DrawerTabId::Trace);

        deck.open_or_focus(file.clone());
        assert_eq!(deck.tabs().len(), 4);
        assert_eq!(deck.active(), &file);

        deck.open_or_focus(DrawerTabId::Deliverables);
        assert_eq!(deck.tabs().len(), 4);
        assert_eq!(deck.active(), &DrawerTabId::Deliverables);
    }

    #[test]
    fn on_session_changed_prunes_dynamic_tabs_and_resets_to_deliverables() {
        let mut deck = DrawerTabDeck::new();
        deck.open_or_focus(DrawerTabId::Steps);
        deck.open_or_focus(DrawerTabId::Trace);
        deck.open_or_focus(DrawerTabId::FilePreview(PathBuf::from("a.csv")));
        deck.open_or_focus(DrawerTabId::WorkInspector("w-42".into()));
        assert_eq!(deck.tabs().len(), 5);

        deck.on_session_changed();
        assert_eq!(deck.tabs(), &[DrawerTabId::Deliverables]);
        assert_eq!(deck.active(), &DrawerTabId::Deliverables);
    }

    #[test]
    fn narrow_280px_compacts_pinned_tab_only_when_dynamic_tabs_open() {
        let mut deck = DrawerTabDeck::new();
        assert!(!deck.should_compact_pinned(280.0));

        deck.open_or_focus(DrawerTabId::Steps);
        assert!(deck.should_compact_pinned(280.0));
        assert!(deck.should_compact_pinned(320.0));
        assert!(!deck.should_compact_pinned(360.0));
        assert!(!deck.should_compact_pinned(0.0));
        assert!(!deck.should_compact_pinned(f32::NAN));
    }

    #[test]
    fn set_active_rejects_unopened_tab_and_switches_open_tabs() {
        let mut deck = DrawerTabDeck::new();
        assert!(!deck.set_active(&DrawerTabId::Trace));
        assert_eq!(deck.active(), &DrawerTabId::Deliverables);

        deck.open_or_focus(DrawerTabId::Trace);
        assert!(deck.set_active(&DrawerTabId::Deliverables));
        assert_eq!(deck.active(), &DrawerTabId::Deliverables);
        assert!(deck.set_active(&DrawerTabId::Trace));
        assert_eq!(deck.active(), &DrawerTabId::Trace);
    }
}
