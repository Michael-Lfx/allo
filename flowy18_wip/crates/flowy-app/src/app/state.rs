use super::personalization;
use super::skills;
use gpui::{Context, Entity, ScrollHandle, SharedString, Task, Window};
use gpui_kit::base::input::{InputState, TextareaState};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// One field's programmatic text, waiting for the window that `set_value` needs.
enum QueuedInputText {
    Single(Entity<InputState>, SharedString),
    Multi(Entity<TextareaState>, SharedString),
}

/// Shared UI-thread queue of programmatic `InputState`/`TextareaState` text
/// updates drained at the top of `FlowyApp::render`.
#[derive(Clone, Default)]
pub(in crate::app) struct PendingInputQueue(Rc<RefCell<Vec<QueuedInputText>>>);

impl PendingInputQueue {
    pub(in crate::app) fn set_input<E: 'static>(
        &self,
        state: &Entity<InputState>,
        text: impl Into<SharedString>,
        cx: &mut Context<'_, E>,
    ) {
        self.0
            .borrow_mut()
            .push(QueuedInputText::Single(state.clone(), text.into()));
        cx.notify();
    }

    pub(in crate::app) fn set_textarea<E: 'static>(
        &self,
        state: &Entity<TextareaState>,
        text: impl Into<SharedString>,
        cx: &mut Context<'_, E>,
    ) {
        self.0
            .borrow_mut()
            .push(QueuedInputText::Multi(state.clone(), text.into()));
        cx.notify();
    }

    pub(in crate::app) fn drain<E: 'static>(
        &self,
        window: &mut Window,
        cx: &mut Context<'_, E>,
    ) {
        let pending = std::mem::take(&mut *self.0.borrow_mut());
        for queued in pending {
            match queued {
                QueuedInputText::Single(state, text) => {
                    state.update(cx, |state, cx| {
                        state.set_value(text, window, cx);
                    });
                }
                QueuedInputText::Multi(state, text) => {
                    state.update(cx, |state, cx| {
                        state.set_value(text, window, cx);
                    });
                }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginStep {
    Email,
    Otp,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginPhase {
    Idle,
    Sending,
    Verifying,
    Success,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LegalDoc {
    Privacy,
    Terms,
}

impl LegalDoc {
    #[must_use]
    pub(super) const fn title_key(self) -> &'static str {
        match self {
            Self::Privacy => "login.legal_privacy",
            Self::Terms => "login.legal_terms",
        }
    }

    #[must_use]
    pub(super) const fn body(self) -> &'static str {
        match self {
            Self::Privacy => include_str!("../../res/legal/privacy.txt"),
            Self::Terms => include_str!("../../res/legal/terms.txt"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum MySkillsTab {
    #[default]
    Installed,
    Saved,
}

pub(super) struct SkillsState {
    pub(super) create_menu: bool,
    pub(super) importing: bool,
    pub(super) import_error: Option<&'static str>,
    /// Selected market category slug. `None` is the trending shelf.
    pub(super) category: Option<String>,
    pub(super) query: Entity<InputState>,
    pub(super) cards: Vec<skills::ShelfCard>,
    pub(super) cursor: Option<String>,
    pub(super) loading: bool,
    pub(super) unavailable: bool,
    pub(super) exhausted: bool,
    pub(super) generation: u64,
    pub(super) task: Option<Task<()>>,
    pub(super) search_task: Option<Task<()>>,
    pub(super) opened: Option<skills::ShelfCard>,
    pub(super) scroll: ScrollHandle,
    pub(super) auto_pages: u8,
    pub(super) follow_armed: Cell<bool>,
    pub(super) empty_follows: u8,
    pub(super) follow_mark: usize,
    pub(super) installed: Vec<flowy_agent::InstalledSkill>,
    pub(super) mine_query: Entity<InputState>,
    pub(super) mine_tab: MySkillsTab,
    pub(super) mine_selected: Option<(String, String)>,
    pub(super) install: Option<skills::InstallUi>,
    pub(super) install_task: Option<Task<()>>,
    pub(super) catalog_task: Option<Task<()>>,
    pub(super) script_confirm: Option<flowy_skills::SkillId>,
}

pub struct PersonaState {
    pub(super) tab: personalization::Tab,
    pub(super) status: Option<&'static str>,
    pub(super) knowledge: Vec<crate::persona::Knowledge>,
    pub(super) nickname: Entity<InputState>,
    pub(super) occupation: Entity<InputState>,
    pub(super) about: Entity<TextareaState>,
    pub(super) instructions: Entity<TextareaState>,
    pub(super) import_paste: Entity<TextareaState>,
    pub(super) knowledge_name: Entity<InputState>,
    pub(super) knowledge_usage: Entity<InputState>,
    pub(super) knowledge_body: Entity<TextareaState>,
}

/// The sole business owner of the window's main dialog.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum ActiveDialog {
    #[default]
    None,
    Settings,
    Skill(&'static str),
    SkillUnlock(&'static str),
    SkillDocs(&'static str),
    SkillScriptConfirm,
    RemoteSkill,
    Invite,
    ArtifactPreview,
    ConversationDelete,
    ConversationRename,
    QuickSearch,
    Import,
    Knowledge,
    Legal(LegalDoc),
}

impl ActiveDialog {
    pub(super) const fn scope(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::Settings => Some("settings"),
            Self::Skill(_) => Some("skill"),
            Self::SkillUnlock(_) => Some("skill-unlock"),
            Self::SkillDocs(_) => Some("skill-docs"),
            Self::SkillScriptConfirm => Some("skill-script-confirm"),
            Self::RemoteSkill => Some("skill-shelf"),
            Self::Invite => Some("invite"),
            Self::ArtifactPreview => Some("artifact-preview"),
            Self::ConversationDelete => Some("conversation-delete"),
            Self::ConversationRename => Some("conversation-rename"),
            Self::QuickSearch => Some("quick-search"),
            Self::Import => Some("import"),
            Self::Knowledge => Some("knowledge"),
            Self::Legal(_) => Some("legal"),
        }
    }
    pub(super) const fn skill(self) -> Option<&'static str> {
        match self {
            Self::Skill(id) | Self::SkillUnlock(id) | Self::SkillDocs(id) => {
                Some(id)
            }
            _ => None,
        }
    }
}
