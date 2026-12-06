//! Conversation context menu, archive-undo banner, rename modal, and delete
//! confirmation controller (`Entity<ConversationActionController>`).
//!
//! Does not own top-level dialog arbitration, dock layout, or automation
//! storage; host side effects are returned synchronously on host-driven calls
//! (via `sync_event_sink`) and emitted via `EventEmitter` on UI clicks or async
//! completions.

mod dialogs;
mod menu;

use std::fmt;

use flowy_agent::AgentHandle;
use flowy_ui as ui;
use gpui::{
    Context, Entity, EventEmitter, Pixels, Point, Subscription, Task, Window,
    prelude::*,
};
use gpui_kit::base::input::{InputEvent, InputState};

use crate::app::state::{ActiveDialog, PendingInputQueue};
use dialogs::SessionDeleteState;

pub(in crate::app) use dialogs::{
    render_conversation_delete_layer, render_conversation_rename_layer,
};
pub(in crate::app) use menu::{
    SessionMenuProps, render_archive_undo_banner, render_session_menu,
};

struct ArchiveUndoEntry {
    session_id: String,
    title: String,
    paused_automations: usize,
    was_viewing_active: bool,
    _timer: Task<()>,
}

/// Minimal single-slot undo state for the 5-second post-archive banner.
#[derive(Default)]
struct ArchiveUndoController {
    generation: u64,
    active: Option<ArchiveUndoEntry>,
}

impl ArchiveUndoController {
    const fn bump(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }

    fn clear(&mut self) {
        self.bump();
        self.active = None;
    }

    fn clear_if_session(&mut self, session_id: &str) {
        if self
            .active
            .as_ref()
            .is_some_and(|entry| entry.session_id == session_id)
        {
            self.clear();
        }
    }

    #[cfg(test)]
    fn paused_automations(&self) -> Option<usize> {
        self.active.as_ref().map(|entry| entry.paused_automations)
    }
}

/// Active anchor target for the unified session context menu (shared between
/// sidebar `...` button, sidebar right-click, and Progress Board rows).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::app) struct SessionMenuState {
    pub(in crate::app) session_id: String,
    pub(in crate::app) anchor_id: String,
}

#[derive(Default)]
struct SessionRenameState {
    id: Option<String>,
    error: Option<&'static str>,
}

/// Host snapshot supplied when archiving or unarchiving a session.
#[derive(Clone, Copy, Debug)]
pub(in crate::app) struct ArchiveSessionContext<'a> {
    pub(in crate::app) in_studio: bool,
    pub(in crate::app) in_chat_surface: bool,
    pub(in crate::app) fallback_title: &'a str,
}

/// Host-level side effects emitted by [`ConversationActionController`].
#[derive(Clone, Debug, PartialEq)]
pub(in crate::app) enum ConversationActionEvent {
    /// Dismiss dock/studio popovers and update the `OverlayHost` point anchor.
    PrepareSessionMenu {
        point_anchor: Option<(String, Point<Pixels>)>,
    },
    /// UI click requested opening a dialog (never emitted from host calls).
    OpenDialog(ActiveDialog),
    /// UI click requested closing a specific dialog if still active.
    CloseDialog(ActiveDialog),
    /// Surface a transient notice inside the Studio panel.
    StudioNotice(&'static str),
    /// Refresh the Progress Board projection immediately.
    RefreshBoard,
    /// Menu click requested toggling archive state with host context.
    ArchiveToggleRequested { session_id: String, archived: bool },
    /// Archive state saved; host updates Studio, board, automations, notices.
    SessionArchiveChanged {
        session_id: String,
        archived: bool,
        was_active: bool,
        in_studio: bool,
    },
    /// Archive undone; host restores automations and optionally reopens chat.
    ArchiveUndone {
        session_id: String,
        should_reopen: bool,
    },
    /// Rename succeeded; host closes dialog, refreshes board, reloads library.
    Renamed,
    /// Delete succeeded; host refreshes automations, notices, and library.
    SessionDeleted {
        session_id: String,
        close_delete_dialog: bool,
    },
}

/// Standalone GPUI controller owning session menu state, 5-second archive undo
/// banner state, and conversation rename/delete dialog state.
pub(in crate::app) struct ConversationActionController {
    agent: AgentHandle,
    session_menu: Option<SessionMenuState>,
    archive_undo: ArchiveUndoController,
    delete_state: SessionDeleteState,
    rename_state: SessionRenameState,
    rename_input: Entity<InputState>,
    pending_inputs: PendingInputQueue,
    sign_out_generation: u64,
    sync_event_sink: Option<Vec<ConversationActionEvent>>,
    _rename_input_subscription: Subscription,
}

impl EventEmitter<ConversationActionEvent> for ConversationActionController {}

impl fmt::Debug for ConversationActionController {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConversationActionController")
            .field("session_menu", &self.session_menu)
            .field("delete_busy", &self.delete_state.busy)
            .field("delete_id", &self.delete_state.id)
            .field("rename_id", &self.rename_state.id)
            .field("sign_out_generation", &self.sign_out_generation)
            .finish_non_exhaustive()
    }
}

impl ConversationActionController {
    pub(in crate::app) fn new(
        agent: AgentHandle,
        pending_inputs: PendingInputQueue,
        window: &mut Window,
        cx: &mut Context<'_, Self>,
    ) -> Self {
        let rename_input = cx.new(|cx| InputState::new(window, cx));
        let rename_input_subscription =
            cx.subscribe(&rename_input, |this, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    this.rename_state.error = None;
                    cx.notify();
                }
            });
        Self {
            agent,
            session_menu: None,
            archive_undo: ArchiveUndoController::default(),
            delete_state: SessionDeleteState::default(),
            rename_state: SessionRenameState::default(),
            rename_input,
            pending_inputs,
            sign_out_generation: 0,
            sync_event_sink: None,
            _rename_input_subscription: rename_input_subscription,
        }
    }

    /// Cancels transient menus, timers, pending dialogs, and bumps generation
    /// fencing so stale in-flight deletes from the prior account cannot apply.
    pub(in crate::app) fn reset_for_sign_out(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.sign_out_generation = self.sign_out_generation.wrapping_add(1);
        self.session_menu = None;
        self.archive_undo.clear();
        self.delete_state.reset();
        self.rename_state.id = None;
        self.rename_state.error = None;
        self.pending_inputs.set_input(&self.rename_input, "", cx);
        cx.notify();
    }

    pub(in crate::app) const fn session_menu(
        &self,
    ) -> Option<&SessionMenuState> {
        self.session_menu.as_ref()
    }

    pub(in crate::app) const fn rename_input(&self) -> &Entity<InputState> {
        &self.rename_input
    }

    #[cfg(test)]
    pub(in crate::app) fn archive_undo_paused_automations(
        &self,
    ) -> Option<usize> {
        self.archive_undo.paused_automations()
    }

    pub(in crate::app) fn close_session_menu(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        if self.session_menu.take().is_some() {
            cx.notify();
        }
    }

    pub(in crate::app) fn dismiss_archive_undo(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) {
        self.archive_undo.clear();
        cx.notify();
    }

    #[cfg(test)]
    pub(in crate::app) fn toggle_session_pinned(
        &mut self,
        session_id: &str,
        pinned: bool,
        cx: &mut Context<'_, Self>,
    ) -> Vec<ConversationActionEvent> {
        self.with_sync_events(|ctrl| {
            ctrl.toggle_session_pinned_inner(session_id, pinned, cx);
        })
    }

    pub(in crate::app) fn toggle_session_archived(
        &mut self,
        session_id: &str,
        archived: bool,
        ctx: &ArchiveSessionContext<'_>,
        archive_automations: impl FnOnce(&str, bool, &gpui::App) -> usize,
        cx: &mut Context<'_, Self>,
    ) -> Vec<ConversationActionEvent> {
        self.with_sync_events(|ctrl| {
            ctrl.session_menu = None;
            let was_active =
                ctrl.agent.active_session_id().as_deref() == Some(session_id);
            let was_viewing_active =
                ctx.in_studio && ctx.in_chat_surface && was_active;
            let raw_title = ctrl
                .agent
                .list_sessions()
                .into_iter()
                .find(|s| s.id == session_id)
                .map(|s| s.title.trim().to_owned())
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| ctx.fallback_title.to_owned());
            let title = flowy_studio::ports::redact_trace_text(&raw_title);
            if let Err(key) =
                ctrl.agent.set_session_archived(session_id, archived)
            {
                ctrl.emit_or_collect(
                    ConversationActionEvent::StudioNotice(key),
                    cx,
                );
            } else {
                let paused_automations =
                    archive_automations(session_id, archived, cx);
                ctrl.emit_or_collect(
                    ConversationActionEvent::SessionArchiveChanged {
                        session_id: session_id.to_owned(),
                        archived,
                        was_active,
                        in_studio: ctx.in_studio,
                    },
                    cx,
                );
                if archived {
                    ctrl.start_archive_undo_timer(
                        session_id,
                        title,
                        paused_automations,
                        was_viewing_active,
                        cx,
                    );
                } else {
                    ctrl.archive_undo.clear_if_session(session_id);
                }
            }
            cx.notify();
        })
    }

    #[cfg(test)]
    pub(in crate::app) fn undo_last_archive(
        &mut self,
        cx: &mut Context<'_, Self>,
    ) -> Vec<ConversationActionEvent> {
        self.with_sync_events(|ctrl| {
            ctrl.undo_last_archive_inner(cx);
        })
    }

    /// Prepares the rename modal synchronously and returns the dialog to open
    /// so the host activates it without a deferred event race.
    pub(in crate::app) fn open_rename(
        &mut self,
        session_id: &str,
        cx: &mut Context<'_, Self>,
    ) -> ActiveDialog {
        let current_title = self
            .agent
            .list_sessions()
            .into_iter()
            .find(|s| s.id == session_id)
            .map_or_default(|s| s.title);
        self.rename_state.id = Some(session_id.to_owned());
        self.rename_state.error = None;
        self.pending_inputs
            .set_input(&self.rename_input, current_title, cx);
        self.session_menu = None;
        ActiveDialog::ConversationRename
    }

    pub(in crate::app) fn clear_rename(&mut self, cx: &mut Context<'_, Self>) {
        if self.rename_state.id.is_some() || self.rename_state.error.is_some() {
            self.rename_state.id = None;
            self.rename_state.error = None;
            cx.notify();
        }
    }

    fn toggle_session_pinned_inner(
        &mut self,
        session_id: &str,
        pinned: bool,
        cx: &mut Context<'_, Self>,
    ) {
        self.session_menu = None;
        if let Err(key) = self.agent.set_session_pinned(session_id, pinned) {
            self.emit_or_collect(
                ConversationActionEvent::StudioNotice(key),
                cx,
            );
        } else {
            self.emit_or_collect(ConversationActionEvent::RefreshBoard, cx);
        }
        cx.notify();
    }

    fn start_archive_undo_timer(
        &mut self,
        session_id: &str,
        title: String,
        paused_automations: usize,
        was_viewing_active: bool,
        cx: &Context<'_, Self>,
    ) {
        let generation = self.archive_undo.bump();
        let timer = cx.spawn(async move |weak, cx| {
            cx.background_executor()
                .timer(ui::motion::ARCHIVE_UNDO_TIMEOUT)
                .await;
            let _ = weak.update(cx, |ctrl, cx| {
                if ctrl.archive_undo.generation == generation
                    && ctrl.archive_undo.active.take().is_some()
                {
                    cx.notify();
                }
            });
        });
        self.archive_undo.active = Some(ArchiveUndoEntry {
            session_id: session_id.to_owned(),
            title,
            paused_automations,
            was_viewing_active,
            _timer: timer,
        });
    }

    fn undo_last_archive_inner(&mut self, cx: &mut Context<'_, Self>) {
        self.archive_undo.bump();
        let Some(entry) = self.archive_undo.active.take() else {
            return;
        };
        if let Err(key) =
            self.agent.set_session_archived(&entry.session_id, false)
        {
            self.emit_or_collect(
                ConversationActionEvent::StudioNotice(key),
                cx,
            );
        } else {
            let should_reopen = entry.was_viewing_active
                && self.agent.active_session_id().is_none();
            self.emit_or_collect(
                ConversationActionEvent::ArchiveUndone {
                    session_id: entry.session_id,
                    should_reopen,
                },
                cx,
            );
        }
        cx.notify();
    }

    fn with_sync_events(
        &mut self,
        f: impl FnOnce(&mut Self),
    ) -> Vec<ConversationActionEvent> {
        let is_outer = self.sync_event_sink.is_none();
        if is_outer {
            self.sync_event_sink = Some(Vec::new());
        }
        f(self);
        if is_outer {
            self.sync_event_sink.take().unwrap_or_default()
        } else {
            Vec::new()
        }
    }

    fn emit_or_collect(
        &mut self,
        event: ConversationActionEvent,
        cx: &mut Context<'_, Self>,
    ) {
        if let Some(sink) = self.sync_event_sink.as_mut() {
            sink.push(event);
        } else {
            cx.emit(event);
        }
    }
}

#[cfg(test)]
mod tests;
