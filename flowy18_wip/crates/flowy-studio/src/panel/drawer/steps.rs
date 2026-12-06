//! Execution Steps drawer tab state machine and collapse/copy coordinators.
//!
//! Owns per-session turn toggle overrides, expanded step detail cards,
//! transient collapse-animation guards, and epoch-guarded clipboard copy
//! feedback (`ExecutionStepsDrawerState`). Does not render GPUI step trees or
//! manage drawer tab deck navigation.

use std::collections::{HashMap, HashSet};

use gpui::{Context, Task};

use super::super::StudioPanel;

/// Encapsulated state for the right-hand Execution Steps drawer tab.
#[derive(Default)]
pub struct ExecutionStepsDrawerState {
    /// Per-session overrides flipping default expand state for step turn groups.
    pub(crate) turn_toggled: HashMap<String, HashSet<usize>>,
    /// Most recently collapsed `(session_id, turn_ix)` kept mounted solely while
    /// its collapse animation runs so collapsed historical turns stay O(1).
    pub(crate) closing_turn: Option<(String, usize)>,
    closing_turn_task: Option<Task<()>>,
    /// Expanded individual step detail cards inside the Steps tab.
    pub(crate) expanded_items: HashSet<String>,
    /// Most recently collapsed step `item_id` kept mounted solely while its
    /// collapse animation runs so collapsed steps skip detail construction.
    pub(crate) closing_item: Option<String>,
    closing_item_task: Option<Task<()>>,
    pub(crate) copied: Option<(String, u64)>,
    copy_epoch: u64,
    copy_task: Option<Task<()>>,
}

impl ExecutionStepsDrawerState {
    /// Clears only transient collapse-animation guards and their pending tasks
    /// on drawer reset, preserving user turn/item expansion preferences
    /// (`turn_toggled`, `expanded_items`) and active copy feedback (`copied`).
    pub(super) fn reset_transient(&mut self) {
        self.closing_turn = None;
        self.closing_turn_task = None;
        self.closing_item = None;
        self.closing_item_task = None;
    }

    fn toggle_turn_state(
        &mut self,
        session_id: &str,
        turn_ix: usize,
        was_expanded: bool,
    ) -> bool {
        let entry = self.turn_toggled.entry(session_id.to_owned()).or_default();
        if !entry.remove(&turn_ix) {
            entry.insert(turn_ix);
        }
        if was_expanded {
            self.closing_turn = Some((session_id.to_owned(), turn_ix));
            self.closing_turn_task = None;
            true
        } else {
            if self
                .closing_turn
                .as_ref()
                .is_some_and(|(sid, ix)| sid == session_id && *ix == turn_ix)
            {
                self.closing_turn = None;
                self.closing_turn_task = None;
            }
            false
        }
    }

    fn toggle_item_state(&mut self, item_id: String) -> Option<String> {
        if self.expanded_items.remove(&item_id) {
            self.closing_item = Some(item_id.clone());
            self.closing_item_task = None;
            Some(item_id)
        } else {
            if self.closing_item.as_deref() == Some(item_id.as_str()) {
                self.closing_item = None;
                self.closing_item_task = None;
            }
            self.expanded_items.insert(item_id);
            None
        }
    }

    fn clear_closing_turn_if(&mut self, key: &(String, usize)) -> bool {
        if self.closing_turn.as_ref() == Some(key) {
            self.closing_turn = None;
            self.closing_turn_task = None;
            true
        } else {
            false
        }
    }

    fn clear_closing_item_if(&mut self, item_id: &str) -> bool {
        if self.closing_item.as_deref() == Some(item_id) {
            self.closing_item = None;
            self.closing_item_task = None;
            true
        } else {
            false
        }
    }

    fn begin_copy(&mut self, item_id: String) -> u64 {
        self.copy_epoch = self.copy_epoch.wrapping_add(1);
        let epoch = self.copy_epoch;
        self.copied = Some((item_id, epoch));
        epoch
    }

    fn clear_copy_if(&mut self, item_id: &str, epoch: u64) -> bool {
        if self
            .copied
            .as_ref()
            .is_some_and(|(id, ep)| id == item_id && *ep == epoch)
        {
            self.copied = None;
            self.copy_task = None;
            true
        } else {
            false
        }
    }
}

impl StudioPanel {
    fn arm_closing_step_turn(
        &mut self,
        key: (String, usize),
        cx: &Context<'_, Self>,
    ) {
        self.steps_drawer.closing_turn_task =
            Some(cx.spawn(async move |weak, cx| {
                cx.background_executor()
                    .timer(crate::motion::SLOW * 2)
                    .await;
                let _ = weak.update(cx, |panel, cx| {
                    if panel.steps_drawer.clear_closing_turn_if(&key) {
                        cx.notify();
                    }
                });
            }));
    }

    fn arm_closing_step_item(
        &mut self,
        item_id: String,
        cx: &Context<'_, Self>,
    ) {
        self.steps_drawer.closing_item_task =
            Some(cx.spawn(async move |weak, cx| {
                cx.background_executor()
                    .timer(crate::motion::SLOW * 2)
                    .await;
                let _ = weak.update(cx, |panel, cx| {
                    if panel.steps_drawer.clear_closing_item_if(&item_id) {
                        cx.notify();
                    }
                });
            }));
    }

    pub(crate) fn toggle_step_turn(
        &mut self,
        session_id: &str,
        turn_ix: usize,
        was_expanded: bool,
        cx: &mut Context<'_, Self>,
    ) {
        if self.steps_drawer.toggle_turn_state(
            session_id,
            turn_ix,
            was_expanded,
        ) {
            self.arm_closing_step_turn((session_id.to_owned(), turn_ix), cx);
        }
        cx.notify();
    }

    pub(crate) fn toggle_step_item(
        &mut self,
        item_id: String,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(closing_id) = self.steps_drawer.toggle_item_state(item_id) {
            self.arm_closing_step_item(closing_id, cx);
        }
        cx.notify();
    }

    pub(crate) fn copy_drawer_step_text(
        &mut self,
        item_id: String,
        text: String,
        cx: &mut Context<'_, Self>,
    ) {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
        let epoch = self.steps_drawer.begin_copy(item_id.clone());
        self.steps_drawer.copy_task = Some(cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(crate::motion::DRAWER_COPY_FEEDBACK)
                .await;
            let _ = weak.update(cx, |panel, cx| {
                if panel.steps_drawer.clear_copy_if(&item_id, epoch) {
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::ExecutionStepsDrawerState;

    #[test]
    fn reset_transient_clears_closing_guards_and_preserves_toggles_and_copy() {
        let mut state = ExecutionStepsDrawerState::default();
        assert!(state.toggle_turn_state("session-a", 3, true));
        assert!(state.toggle_item_state("t3-s0".into()).is_none());
        assert!(state.toggle_item_state("t3-s1".into()).is_none());
        assert_eq!(
            state.toggle_item_state("t3-s1".into()).as_deref(),
            Some("t3-s1")
        );
        let epoch = state.begin_copy("t3-s0".into());

        assert_eq!(state.closing_turn, Some(("session-a".to_owned(), 3)));
        assert_eq!(state.closing_item.as_deref(), Some("t3-s1"));

        state.reset_transient();

        assert!(state.closing_turn.is_none());
        assert!(state.closing_item.is_none());
        assert!(
            state
                .turn_toggled
                .get("session-a")
                .is_some_and(|turns| turns.contains(&3)),
            "reset_transient must preserve turn_toggled overrides"
        );
        assert!(
            state.expanded_items.contains("t3-s0"),
            "reset_transient must preserve expanded_items"
        );
        assert_eq!(
            state.copied,
            Some(("t3-s0".to_owned(), epoch)),
            "reset_transient must preserve active copy feedback"
        );
    }

    #[test]
    fn toggle_turn_state_collapse_and_reopen_manage_closing_guard() {
        let mut state = ExecutionStepsDrawerState::default();
        assert!(state.toggle_turn_state("s1", 2, true));
        assert_eq!(state.closing_turn, Some(("s1".to_owned(), 2)));
        assert!(
            state
                .turn_toggled
                .get("s1")
                .is_some_and(|turns| turns.contains(&2))
        );

        // Re-opening a different turn must not cancel turn 2's closing guard.
        assert!(!state.toggle_turn_state("s1", 1, false));
        assert_eq!(state.closing_turn, Some(("s1".to_owned(), 2)));

        // Re-opening the same turn immediately cancels its closing guard.
        assert!(!state.toggle_turn_state("s1", 2, false));
        assert!(state.closing_turn.is_none());
        assert!(
            state
                .turn_toggled
                .get("s1")
                .is_some_and(|turns| !turns.contains(&2))
        );

        // Stale timer callback must not clear a newer closing turn.
        assert!(state.toggle_turn_state("s1", 4, true));
        assert!(!state.clear_closing_turn_if(&("s1".to_owned(), 2)));
        assert_eq!(state.closing_turn, Some(("s1".to_owned(), 4)));
        assert!(state.clear_closing_turn_if(&("s1".to_owned(), 4)));
        assert!(state.closing_turn.is_none());
    }

    #[test]
    fn toggle_item_state_collapse_reopen_and_stale_guard() {
        let mut state = ExecutionStepsDrawerState::default();
        assert!(state.toggle_item_state("t1-s0".into()).is_none());
        assert!(state.expanded_items.contains("t1-s0"));

        assert_eq!(
            state.toggle_item_state("t1-s0".into()).as_deref(),
            Some("t1-s0")
        );
        assert!(!state.expanded_items.contains("t1-s0"));
        assert_eq!(state.closing_item.as_deref(), Some("t1-s0"));

        // Expanding another item keeps the active closing guard intact.
        assert!(state.toggle_item_state("t1-s1".into()).is_none());
        assert_eq!(state.closing_item.as_deref(), Some("t1-s0"));

        // Re-expanding the closing item cancels its closing guard.
        assert!(state.toggle_item_state("t1-s0".into()).is_none());
        assert!(state.closing_item.is_none());
        assert!(state.expanded_items.contains("t1-s0"));

        // Stale timer callback does not clear a newer closing item.
        assert_eq!(
            state.toggle_item_state("t1-s1".into()).as_deref(),
            Some("t1-s1")
        );
        assert!(!state.clear_closing_item_if("t1-s0"));
        assert_eq!(state.closing_item.as_deref(), Some("t1-s1"));
        assert!(state.clear_closing_item_if("t1-s1"));
        assert!(state.closing_item.is_none());
    }

    #[test]
    fn copy_epoch_rejects_stale_timer_and_clears_matching_feedback() {
        let mut state = ExecutionStepsDrawerState::default();
        let first_epoch = state.begin_copy("t1-s0".into());
        let second_epoch = state.begin_copy("t1-s0".into());
        assert_ne!(first_epoch, second_epoch);

        assert!(!state.clear_copy_if("t1-s0", first_epoch));
        assert!(!state.clear_copy_if("t1-s1", second_epoch));
        assert_eq!(state.copied, Some(("t1-s0".to_owned(), second_epoch)));

        assert!(state.clear_copy_if("t1-s0", second_epoch));
        assert!(state.copied.is_none());
    }
}
