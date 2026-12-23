use gpui::{Context, Entity, SharedString, Window};
use gpui_kit::base::input::{InputState, TextareaState};
use std::cell::RefCell;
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

/// Exact conversation snapshot captured when opening 「管理记忆」 from Studio
/// so `← 返回` verifies exact `(root_session_id, matter_id)` identity and never
/// guesses a deleted or archived session by title.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct MemoryReturnContext {
    pub(super) root_session_id: Option<String>,
    pub(super) matter_id: Option<String>,
    pub(super) was_chat: bool,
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
    OpusDelete,
    QuickSearch,
    Import,
    Knowledge,
    MemoryEditor,
    MemoryDetail,
    MemoryForgetConfirm,
    MemorySubjectEditor,
    MemoryDiscardConfirm,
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
            Self::OpusDelete => Some("opus-delete"),
            Self::QuickSearch => Some("quick-search"),
            Self::Import => Some("import"),
            Self::Knowledge => Some("knowledge"),
            Self::MemoryEditor => Some("memory-editor"),
            Self::MemoryDetail => Some("memory-detail"),
            Self::MemoryForgetConfirm => Some("memory-forget-confirm"),
            Self::MemorySubjectEditor => Some("memory-subject-editor"),
            Self::MemoryDiscardConfirm => Some("memory-discard-confirm"),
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
