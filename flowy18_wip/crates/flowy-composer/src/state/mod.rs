//! Composer input-domain state machine: surface mode, completion trigger +
//! search lifecycle, inline token catalog delegation, draft persistence, and
//! submit transaction / rollback.

mod completion;
mod transactions;

use std::ops::Range;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Instant, SystemTime};

use flowy_agent::Model;
use flowy_studio_ports::context_report::AgentContextReport;
use flowy_studio_ports::{ContextAccuracy, LocalFilePreviewRequest, SkillChip};
use flowy_ui::{InputContent, ResolvedTheme};
use gpui::{App, Entity, Rgba, SharedString, Window};
use gpui_kit::base::input::TextareaState;

use crate::attachment_tray::AttachmentTrayState;
use crate::banners::{
    ActiveRevisionTarget, DraftRecoveryBannerSpec, QueuedFollowupBannerItem,
};
use crate::completion::mention_search::{
    BuiltinSlashAction, DeliverableMentionSeed, KnowledgeMentionSeed,
    MentionSearchMachine, ThreadMentionSeed,
};
use crate::completion::trigger_machine::{TriggerMatch, TriggerStateMachine};
use crate::context_chips::ContextChipAction;
use crate::input::inline_tokens::{
    ComposerTokenCatalog, ComposerTokenMetadata,
    remove_byte_range_preserving_tokens,
};
use crate::memory_preview::{MemoryPreviewState, MemoryPreviewToken};
use crate::persistence::draft_staging::gc_orphan_staged_files;
use crate::persistence::draft_store::{
    ComposerDraftStore, DraftAttachmentRecord, DraftLoadStatus, HOME_DRAFT_KEY,
};
use crate::quote::ActiveQuote;

/// Explicit composer surface presentation mode shared across Home and Chat.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ComposerSurfaceMode {
    /// Fresh Desk mode: workspace picker visible, starters below, clean launch
    /// while retaining prior Home draft snapshot for Slice 4 recovery.
    #[default]
    HomeDraft,
    /// Active conversation mode: quote/revision banners, stop control, and
    /// per-session auto-restored drafts.
    ActiveChat,
}

/// Outward events emitted by `ComposerView` to `StudioPanel`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ComposerEvent {
    Send,
    Stop,
    ContinueInNewChat,
    ModelMenu,
    AddMenu,
    WorkspaceMenu,
    ClearWorkspace,
    ClearQuote,
    ClearRevisionTarget,
    CloudNotReady,
    SkillLimitReached,
    Notice(&'static str),
    HomeDraftRestored(Option<ActiveQuote>),
    HomeDraftDismissed,
    /// Built-in `/new` slash command triggered from the completion popover.
    NewTask,
    /// Inline token clicked inside `RichTextarea`.
    TokenActivated(ContextChipAction),
    /// User clicked an image attachment thumbnail in the tray to open the modal
    /// local-file lightbox.
    PreviewLocalFile(LocalFilePreviewRequest),
    /// User clicked the 16px context circular gauge to open read-only
    /// `Diagnostics -> Context` in the right drawer.
    OpenContextDiagnostics,
    /// User clicked Cancel on a queued Router follow-up in the composer banner.
    CancelQueuedFollowup(String),
    /// User clicked Edit / Pull-back on a queued Router follow-up to restore it
    /// into an empty composer for editing.
    PullBackQueuedFollowup(String),
    /// User clicked the scope reconfirmation button on a paused queued Router
    /// follow-up to explicitly reconfirm its target workspace (or Home) scope.
    ReconfirmQueuedFollowup(String),
    /// User toggled the local dialogue memory picker popover (`选择记忆`).
    MemoryPicker,
    /// User removed one selected memory item from the local preview strip.
    RemoveMemoryPreview(String),
    /// User dismissed the inline local memory preview notice.
    DismissMemoryPreviewNotice,
    /// User clicked the explicit isolated one-shot Q&A action (`本次附带并发送`).
    SendWithMemory,
    /// User opened the session permission-mode capsule.
    PermissionMenu,
}

/// Compact read-only context utilization snapshot rendered as a 16px circular
/// gauge next to the composer send button.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ContextRingSnapshot {
    pub usage_pct: u8,
    pub used_tokens: u64,
    pub window_tokens: u64,
    pub accuracy: ContextAccuracy,
}

impl ContextRingSnapshot {
    #[must_use]
    pub const fn from_report(report: &AgentContextReport) -> Self {
        Self {
            usage_pct: report.usage_pct,
            used_tokens: report.used_tokens,
            window_tokens: report.context_window_tokens,
            accuracy: report.accuracy,
        }
    }

    /// Fractional sweep (`0.0..=1.0`), ensuring non-empty usage renders at
    /// least a faint visible sliver on 16×16 pixels.
    #[must_use]
    pub fn fill_fraction(self) -> f32 {
        let denom = self.window_tokens.max(1) as f32;
        let raw = (self.used_tokens as f32 / denom).clamp(0.0, 1.0);
        if self.used_tokens > 0 {
            raw.max(0.03)
        } else {
            0.0
        }
    }

    /// Semantic pressure tier for the composer gauge (`<75%` neutral,
    /// `75..=89%` amber warning, `>=90%` danger).
    #[must_use]
    pub fn ring_color(self, palette: ResolvedTheme) -> Rgba {
        if self.usage_pct >= 90 {
            palette.viz_danger()
        } else if self.usage_pct >= 75 {
            palette.viz_warn()
        } else {
            palette.viz_ctx_normal()
        }
    }
}

/// Pushed read-only snapshot from `StudioPanel` so `ComposerView` stays
/// decoupled without positional boolean flags.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComposerViewState {
    pub surface_mode: ComposerSurfaceMode,
    pub active_session_id: Option<String>,
    pub model: Model,
    pub model_menu_open: bool,
    pub running: bool,
    pub stopping: bool,
    pub legacy_standard_session: bool,
    pub model_label: SharedString,
    pub cloud_ready: bool,
    pub active_model_supports_vision: bool,
    pub context_ring: Option<ContextRingSnapshot>,
    pub show_workspace_picker: bool,
    pub workspace_menu_open: bool,
    pub workspace_label: SharedString,
    pub workspace_full_path: Option<SharedString>,
    pub workspace_bound: bool,
    pub mention_workspace_root: Option<PathBuf>,
    pub installed_skills: Vec<SkillChip>,
    pub deliverables: Vec<DeliverableMentionSeed>,
    pub threads: Vec<ThreadMentionSeed>,
    pub knowledge: Arc<[KnowledgeMentionSeed]>,
    pub opuses: Arc<[crate::completion::OpusMentionSeed]>,
    pub sent_prompt_history: Arc<[String]>,
    pub active_quote: Option<ActiveQuote>,
    pub revision_target: Option<ActiveRevisionTarget>,
    pub draft_recovery: Option<DraftRecoveryBannerSpec>,
    pub queued_followups: Arc<[QueuedFollowupBannerItem]>,
    pub submission_pending: bool,
    pub add_menu_open: bool,
    pub show_memory_picker_button: bool,
    pub show_send_with_memory: bool,
    pub memory_picker_open: bool,
    pub memory_preview_notice: Option<&'static str>,
    pub permission_menu_open: bool,
    pub effective_permission_mode: flowy_agent::PermissionMode,
    /// Persisted history says full access, but this process is back on auto.
    pub permission_fell_back: bool,
}

impl ComposerViewState {
    #[must_use]
    pub fn initial(model: Model) -> Self {
        Self {
            surface_mode: ComposerSurfaceMode::HomeDraft,
            active_session_id: None,
            model,
            model_menu_open: false,
            running: false,
            stopping: false,
            legacy_standard_session: false,
            model_label: SharedString::default(),
            cloud_ready: false,
            active_model_supports_vision: true,
            context_ring: None,
            show_workspace_picker: true,
            workspace_menu_open: false,
            workspace_label: SharedString::default(),
            workspace_full_path: None,
            workspace_bound: false,
            mention_workspace_root: None,
            installed_skills: Vec::new(),
            deliverables: Vec::new(),
            threads: Vec::new(),
            knowledge: Arc::from([]),
            opuses: Arc::from([]),
            sent_prompt_history: Arc::from([]),
            active_quote: None,
            revision_target: None,
            draft_recovery: None,
            queued_followups: Arc::from([]),
            submission_pending: false,
            add_menu_open: false,
            show_memory_picker_button: false,
            show_send_with_memory: false,
            memory_picker_open: false,
            memory_preview_notice: None,
            permission_menu_open: false,
            effective_permission_mode: flowy_agent::PermissionMode::Auto,
            permission_fell_back: false,
        }
    }
}

/// Captured pre-submit input snapshot allowing atomic rollback if a submission
/// fails before handoff.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingSubmitTransaction {
    pub content: InputContent,
    pub active_quote: Option<ActiveQuote>,
    pub attachments: Vec<DraftAttachmentRecord>,
    pub memory_tokens: Vec<MemoryPreviewToken>,
    pub draft_key: String,
}

/// How to finalize an in-flight submission transaction once accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubmitCommitDisposition<'a> {
    /// Still on the submitted session (including Home -> newly created session)
    /// and the user has not edited the submitted prompt text.
    ClearActiveSession,
    /// Still on the submitted session, but the user already typed a follow-up
    /// draft while send was in flight: preserve follow-up text while removing
    /// consumed attachments from both live tray and persisted draft.
    PreserveFollowUp,
    /// User switched to another session mid-send: remove the submitted origin
    /// draft on disk without touching the destination session's live tray,
    /// popup, or trigger state.
    ClearBackgroundSession {
        submitted_session_id: &'a str,
        active_session_id: Option<&'a str>,
    },
}

/// Outcome of accepting the currently highlighted `@` or `/` completion row.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum CompletionAcceptOutcome {
    InsertedToken,
    FocusedExistingSkill(String),
    SkillLimitReached,
    DeferredByEditor,
    BuiltinAction(BuiltinSlashAction),
}

/// Domain state machine owned by `ComposerView` for triggers, mention search,
/// inline token metadata, draft persistence, and submit rollback.
#[derive(Debug)]
pub struct ComposerHost {
    surface_mode: ComposerSurfaceMode,
    token_catalog: ComposerTokenCatalog,
    trigger_machine: TriggerStateMachine,
    mention_search: MentionSearchMachine,
    draft_store: ComposerDraftStore,
    attachment_tray: AttachmentTrayState,
    memory_preview: MemoryPreviewState,
    active_draft_key: String,
    edited_under_active_key: bool,
    active_trigger: Option<TriggerMatch>,
    transaction: Option<PendingSubmitTransaction>,
    send_launch_epoch: u64,
    surface_flip_epoch: u64,
    last_sent_at: Option<Instant>,
    draft_dirty: bool,
}

impl ComposerHost {
    #[must_use]
    pub fn new(store_root: Option<&std::path::Path>) -> Self {
        let (draft_store, load_status) = store_root.map_or_else(
            || (ComposerDraftStore::in_memory(), DraftLoadStatus::NotFound),
            ComposerDraftStore::load,
        );
        if let Some(root) = store_root
            && load_status != DraftLoadStatus::CorruptRecovered
        {
            let (ref_ids, ref_paths) =
                draft_store.referenced_staging_ids_and_paths();
            let _ = gc_orphan_staged_files(
                root,
                &ref_ids,
                &ref_paths,
                SystemTime::now(),
            );
        }
        Self {
            surface_mode: ComposerSurfaceMode::HomeDraft,
            token_catalog: ComposerTokenCatalog::new(),
            trigger_machine: TriggerStateMachine::new(),
            mention_search: MentionSearchMachine::new(),
            draft_store,
            attachment_tray: AttachmentTrayState::default(),
            memory_preview: MemoryPreviewState::default(),
            active_draft_key: HOME_DRAFT_KEY.to_owned(),
            edited_under_active_key: false,
            active_trigger: None,
            transaction: None,
            send_launch_epoch: 0,
            surface_flip_epoch: 0,
            last_sent_at: None,
            draft_dirty: false,
        }
    }

    #[must_use]
    pub fn store_root(&self) -> Option<&std::path::Path> {
        self.draft_store.root()
    }

    #[must_use]
    pub const fn attachment_tray(&self) -> &AttachmentTrayState {
        &self.attachment_tray
    }

    pub const fn attachment_tray_mut(&mut self) -> &mut AttachmentTrayState {
        &mut self.attachment_tray
    }

    #[must_use]
    pub const fn memory_preview(&self) -> &MemoryPreviewState {
        &self.memory_preview
    }

    pub const fn memory_preview_mut(&mut self) -> &mut MemoryPreviewState {
        &mut self.memory_preview
    }

    #[must_use]
    pub const fn surface_mode(&self) -> ComposerSurfaceMode {
        self.surface_mode
    }

    #[must_use]
    pub const fn token_catalog(&self) -> &ComposerTokenCatalog {
        &self.token_catalog
    }

    #[cfg(any(test, feature = "test-support"))]
    pub const fn token_catalog_mut(&mut self) -> &mut ComposerTokenCatalog {
        &mut self.token_catalog
    }

    #[must_use]
    pub const fn mention_search(&self) -> &MentionSearchMachine {
        &self.mention_search
    }

    #[must_use]
    pub const fn send_launch_epoch(&self) -> u64 {
        self.send_launch_epoch
    }

    #[must_use]
    pub const fn surface_flip_epoch(&self) -> u64 {
        self.surface_flip_epoch
    }

    /// Transitions between `HomeDraft` and `ActiveChat`, bumping the bounded
    /// `home_to_chat_flip` epoch on `HomeDraft -> ActiveChat`.
    pub fn sync_surface_mode(
        &mut self,
        next_mode: ComposerSurfaceMode,
        active_session_id: Option<&str>,
    ) {
        if self.surface_mode == ComposerSurfaceMode::HomeDraft
            && next_mode == ComposerSurfaceMode::ActiveChat
        {
            self.surface_flip_epoch = self.surface_flip_epoch.wrapping_add(1);
        }
        self.surface_mode = next_mode;
        let next_key = active_session_id
            .filter(|id| !id.is_empty())
            .map_or_else(|| HOME_DRAFT_KEY.to_owned(), str::to_owned);
        if next_key != self.active_draft_key {
            self.active_draft_key = next_key;
            self.edited_under_active_key = false;
        }
    }

    /// Registers newly auto-detected inline token metadata (e.g. L1 link pills).
    pub fn register_token_entries(
        &mut self,
        entries: Vec<(String, ComposerTokenMetadata)>,
    ) {
        for (id, meta) in entries {
            self.token_catalog.register(id, meta);
        }
    }

    pub fn remove_token_range(
        prompt: &Entity<TextareaState>,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut App,
    ) {
        remove_byte_range_preserving_tokens(prompt, range, None, window, cx);
    }
}
